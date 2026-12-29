//! Streamed directory listings and their delivery seam.
//!
//! A large directory used to cost the explorer three serial steps before it
//! could paint a single row: the whole `read_dir` walk, a sort over every
//! entry, and one large message serialized on the runtime thread.
//! `read_directory` answers with a first batch right away and hands the unread
//! remainder to this module, which pumps it out in batches while the explorer
//! is already usable.
//!
//! Reading and delivery deliberately live on separate threads. The reader
//! owns nothing but the OS directory iterator, so packing batch *n* overlaps
//! with the disk walk for batch *n + 1* instead of delaying it.
//!
//! How a batch reaches the UI is the one part that differs per shell: an event
//! carrying [`crate::types::DirectoryEntry`] objects, a columnar packet over an
//! IPC channel, or (later) a model insert. [`Batch`] and [`BatchTarget`] are
//! that seam; everything above them is domain logic.

use super::directory_cache::{self, CachedDirectory, MAX_CACHED_ENTRIES_PER_DIR};
use super::entry_codec::{self, ListingRow, RowMetadata};
use super::error::FileSystemError;
use super::local::{self, DirectoryListing, DirectoryListingCursor};
use super::types::{Breadcrumb, DirectoryEntry, DirectoryView, canonical_path, path_to_string};
use super::vfs::{CancellationToken, ListStreamHeader, ListStreamSink, SharedBackend, VecListSink};
use super::watch;
use crate::host::{Event as UiEvent, Host};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

/// Controls whether a watched listing may reuse a fresh snapshot from
/// [`directory_cache`] or must re-enumerate and refresh it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingCachePolicy {
    ReuseIfFresh,
    BypassAndRefresh,
}

/// Entries in the batch `read_directory` answers with. Small enough that a
/// large directory paints long before its walk has finished.
pub const FIRST_BATCH_SIZE: usize = 512;

/// Ceiling for the batches that follow. A directory with 50_000 entries then
/// costs a handful of messages instead of a hundred, while no single message
/// grows large enough to stall the IPC.
pub const MAX_BATCH_SIZE: usize = 8192;

/// A batch of already-read listing rows, ready for delivery.
pub struct Batch {
    pub stream_id: String,
    pub path: String,
    pub rows: Vec<ListingRow>,
    /// True on the final batch: the listing is complete.
    pub done: bool,
}

/// Metadata filled in after a lazy listing has already delivered its rows.
pub struct MetadataBatch {
    pub stream_id: String,
    pub rows: Vec<RowMetadata>,
    /// True once the background fill has finished; no more metadata follows.
    pub done: bool,
}

/// Where the batches of a streamed listing go.
///
/// Delivery is decided by the shell: Tauri picks an event or a packet channel,
/// a Qt shell would insert into its model. Returning `false` means the receiver
/// is gone and the emitter thread should stop instead of packing batches
/// nobody would read.
pub trait BatchTarget: Send + Sync + 'static {
    fn deliver(&self, batch: Batch) -> bool;

    /// Delivers metadata for rows already sent through [`Self::deliver`].
    /// Only a lazy listing sends these; targets that never opt into lazy rows
    /// simply never see one.
    fn deliver_metadata(&self, _batch: MetadataBatch) -> bool {
        true
    }
}

/// Delivers batches as `DirectoryEntries` events through the [`Host`] seam.
///
/// Every row is spelled into a full path before it is handed over, because the
/// event consumer has no packet decoder to do that for it. Delivery always
/// reports success: `Host::emit` has no failure channel by design (a `Result`
/// there would make every OS watcher invent a policy for "nobody is
/// listening"), and Tauri's `emit` did not report a missing listener either.
pub struct EventsTarget {
    host: Arc<dyn Host>,
}

impl EventsTarget {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self { host }
    }
}

impl BatchTarget for EventsTarget {
    fn deliver(&self, batch: Batch) -> bool {
        let base = entry_codec::base_of(&batch.path);
        self.host.emit(UiEvent::DirectoryEntries {
            stream_id: batch.stream_id,
            path: batch.path,
            entries: batch
                .rows
                .into_iter()
                .map(|row| row.into_entry(&base))
                .collect(),
            done: batch.done,
        });
        true
    }
}

/// Batches that may sit between the reader and the emitter. Bounded so the
/// reader cannot run ahead and hold a whole huge directory in memory.
const PIPELINE_DEPTH: usize = 2;

/// Live listings keyed by stream id, so navigating away stops the read
/// instead of walking a directory nobody is looking at any more.
#[derive(Default)]
pub struct DirectoryListingState {
    listings: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl DirectoryListingState {
    fn register(&self, stream_id: &str) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.listings
            .lock()
            .expect("directory listing state lock poisoned")
            .insert(stream_id.to_owned(), Arc::clone(&cancelled));
        cancelled
    }

    fn forget(&self, stream_id: &str) {
        self.listings
            .lock()
            .expect("directory listing state lock poisoned")
            .remove(stream_id);
    }

    fn cancel(&self, stream_id: &str) {
        if let Some(cancelled) = self
            .listings
            .lock()
            .expect("directory listing state lock poisoned")
            .remove(stream_id)
        {
            cancelled.store(true, AtomicOrdering::Release);
        }
    }
}

/// See `commands::cancel_directory_listing` for the contract; this half is engine-free.
pub fn cancel_directory_listing(stream_id: String) {
    state().cancel(&stream_id);
}

pub(crate) fn register_stream(stream_id: &str) -> Arc<AtomicBool> {
    state().register(stream_id)
}

pub(crate) fn forget_stream(stream_id: &str) {
    state().forget(stream_id);
}

/// The process-wide registry of live listings.
///
/// One app per process, so this is the lifetime Tauri's managed state had. The
/// type stays constructible per test.
fn state() -> &'static DirectoryListingState {
    static STATE: OnceLock<DirectoryListingState> = OnceLock::new();
    STATE.get_or_init(DirectoryListingState::default)
}

fn deliver_cached_snapshot(
    snapshot: Arc<CachedDirectory>,
    stream_id: String,
    cancelled: Arc<AtomicBool>,
    target: Arc<dyn BatchTarget>,
    lazy_requested: bool,
) -> DirectoryView {
    let base = snapshot.base.clone();
    let total = snapshot.rows.len();
    let head_len = total.min(FIRST_BATCH_SIZE);
    let head_entries: Vec<DirectoryEntry> = snapshot.rows[..head_len]
        .iter()
        .cloned()
        .map(|row| row.into_entry(&base))
        .collect();

    if total <= FIRST_BATCH_SIZE {
        state().forget(&stream_id);
        return DirectoryView {
            path: snapshot.path.clone(),
            breadcrumbs: snapshot.breadcrumbs.clone(),
            entries: head_entries,
            stream_id: None,
        };
    }

    let path = snapshot.path.clone();
    let breadcrumbs = snapshot.breadcrumbs.clone();
    let stream_id_worker = stream_id.clone();
    thread::spawn(move || {
        let mut offset = FIRST_BATCH_SIZE;
        while offset < snapshot.rows.len() {
            if cancelled.load(AtomicOrdering::Acquire) {
                state().forget(&stream_id_worker);
                return;
            }
            let end = (offset + MAX_BATCH_SIZE).min(snapshot.rows.len());
            let done = end == snapshot.rows.len();
            let rows = snapshot.rows[offset..end].to_vec();
            offset = end;
            if !target.deliver(Batch {
                stream_id: stream_id_worker.clone(),
                path: path_for_batch(&snapshot.path),
                rows,
                done,
            }) {
                state().forget(&stream_id_worker);
                return;
            }
        }
        if lazy_requested && !cancelled.load(AtomicOrdering::Acquire) {
            let _ = target.deliver_metadata(MetadataBatch {
                stream_id: stream_id_worker.clone(),
                rows: Vec::new(),
                done: true,
            });
        }
        state().forget(&stream_id_worker);
    });

    DirectoryView {
        path,
        breadcrumbs,
        entries: head_entries,
        stream_id: Some(stream_id),
    }
}

fn path_for_batch(path: &str) -> String {
    path.to_owned()
}

struct CacheCapture {
    cache_key: String,
    expected_epoch: u64,
    path: String,
    base: String,
    breadcrumbs: Vec<Breadcrumb>,
    rows: Vec<ListingRow>,
    token_index: HashMap<u32, usize>,
    expect_metadata: bool,
    rows_done: bool,
    metadata_done: bool,
    overflowed: bool,
    committed: bool,
}

impl CacheCapture {
    fn maybe_commit(&mut self, cancelled: &AtomicBool) {
        if self.committed
            || self.overflowed
            || !self.rows_done
            || (self.expect_metadata && !self.metadata_done)
            || cancelled.load(AtomicOrdering::Acquire)
        {
            return;
        }
        self.committed = true;
        let rows: Arc<[ListingRow]> = std::mem::take(&mut self.rows).into();
        self.token_index.clear();
        let snapshot = CachedDirectory {
            path: std::mem::take(&mut self.path),
            base: std::mem::take(&mut self.base),
            breadcrumbs: std::mem::take(&mut self.breadcrumbs),
            rows,
            cached_at: Instant::now(),
        };
        directory_cache::global().put(&self.cache_key, self.expected_epoch, snapshot);
    }
}

struct CachingBatchTarget {
    inner: Arc<dyn BatchTarget>,
    cancelled: Arc<AtomicBool>,
    capture: Mutex<CacheCapture>,
}

impl CachingBatchTarget {
    #[allow(clippy::too_many_arguments)]
    fn new(
        inner: Arc<dyn BatchTarget>,
        cancelled: Arc<AtomicBool>,
        cache_key: String,
        expected_epoch: u64,
        path: String,
        base: String,
        breadcrumbs: Vec<Breadcrumb>,
        head_entries: &[DirectoryEntry],
        expect_metadata: bool,
    ) -> Self {
        let mut rows = Vec::with_capacity(head_entries.len());
        for entry in head_entries {
            rows.push(ListingRow::from_entry_with_base(entry, &base));
        }
        let overflowed = rows.len() > MAX_CACHED_ENTRIES_PER_DIR;
        if overflowed {
            rows.clear();
        }
        Self {
            inner,
            cancelled,
            capture: Mutex::new(CacheCapture {
                cache_key,
                expected_epoch,
                path,
                base,
                breadcrumbs,
                rows,
                token_index: HashMap::new(),
                expect_metadata,
                rows_done: false,
                metadata_done: false,
                overflowed,
                committed: false,
            }),
        }
    }
}

impl BatchTarget for CachingBatchTarget {
    fn deliver(&self, batch: Batch) -> bool {
        {
            let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
            if !capture.overflowed && !capture.committed {
                if capture.rows.len().saturating_add(batch.rows.len()) > MAX_CACHED_ENTRIES_PER_DIR
                {
                    capture.overflowed = true;
                    capture.rows.clear();
                    capture.token_index.clear();
                } else {
                    for row in &batch.rows {
                        let idx = capture.rows.len();
                        if capture.expect_metadata && !row.metadata_loaded {
                            capture.token_index.insert(row.metadata_token, idx);
                        }
                        capture.rows.push(row.clone());
                    }
                }
            }
            if batch.done {
                capture.rows_done = true;
                capture.maybe_commit(&self.cancelled);
            }
        }
        self.inner.deliver(batch)
    }

    fn deliver_metadata(&self, batch: MetadataBatch) -> bool {
        {
            let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
            if !capture.overflowed && !capture.committed && capture.expect_metadata {
                for meta in &batch.rows {
                    if let Some(&idx) = capture.token_index.get(&meta.metadata_token)
                        && let Some(row) = capture.rows.get_mut(idx)
                    {
                        row.apply_metadata(*meta);
                    }
                }
            }
            if batch.done {
                capture.metadata_done = true;
                capture.maybe_commit(&self.cancelled);
            }
        }
        self.inner.deliver_metadata(batch)
    }
}

/// Opens a listing against any [`SharedBackend`], using `list_stream` so
/// incremental backends (S3 pagination, archives) deliver their first batch
/// immediately and honor [`cancel_directory_listing`] between batches.
///
/// Backends whose `capabilities().stream_list` is `false` run synchronously on
/// the caller's thread and return a complete view (`stream_id: None`) without
/// spawning an extra reader thread.
pub fn open_backend_streamed_listing(
    host: Arc<dyn Host>,
    backend: SharedBackend,
    requested_path: String,
    stream_id: String,
    watcher_id: Option<String>,
    target: Arc<dyn BatchTarget>,
) -> Result<DirectoryView, FileSystemError> {
    open_backend_streamed_listing_with_policy(
        host,
        backend,
        requested_path,
        stream_id,
        watcher_id,
        target,
        ListingCachePolicy::ReuseIfFresh,
    )
}

/// Like [`open_backend_streamed_listing`], with explicit cache reuse policy.
pub fn open_backend_streamed_listing_with_policy(
    host: Arc<dyn Host>,
    backend: SharedBackend,
    requested_path: String,
    stream_id: String,
    watcher_id: Option<String>,
    target: Arc<dyn BatchTarget>,
    cache_policy: ListingCachePolicy,
) -> Result<DirectoryView, FileSystemError> {
    let caps = backend.capabilities();
    let cancelled = state().register(&stream_id);
    let cancel = CancellationToken::from_flag(Arc::clone(&cancelled));

    if let Some(watcher_id) = &watcher_id
        && !caps.native_watch
    {
        watch::arm_polling_watcher(
            host,
            &requested_path,
            SharedBackend::clone(&backend),
            watcher_id,
        );
    }

    let cache_key = directory_cache::DirectoryCache::normalize_dir_key(&requested_path);
    let watch_epoch = watcher_id
        .as_ref()
        .and_then(|_| directory_cache::global().active_watch_epoch(&cache_key));
    if cache_policy == ListingCachePolicy::ReuseIfFresh
        && let Some(epoch) = watch_epoch
        && let Some((cached_epoch, snapshot)) = directory_cache::global().get(&cache_key)
        && cached_epoch == epoch
    {
        return Ok(deliver_cached_snapshot(
            snapshot,
            stream_id,
            cancelled,
            target,
            false,
        ));
    }

    if !caps.stream_list {
        let mut sink = VecListSink::default();
        let outcome = backend.list_stream(&requested_path, &cancel, &mut sink);
        state().forget(&stream_id);
        outcome?;
        let view = sink.into_view().unwrap_or(DirectoryView {
            path: requested_path,
            breadcrumbs: Vec::new(),
            entries: Vec::new(),
            stream_id: None,
        });
        if let Some(epoch) = watch_epoch
            && view.entries.len() <= MAX_CACHED_ENTRIES_PER_DIR
        {
            let base = entry_codec::base_of(&view.path);
            let rows: Arc<[ListingRow]> = view
                .entries
                .iter()
                .map(|entry| ListingRow::from_entry_with_base(entry, &base))
                .collect::<Vec<_>>()
                .into();
            directory_cache::global().put(
                &cache_key,
                epoch,
                CachedDirectory {
                    path: view.path.clone(),
                    base,
                    breadcrumbs: view.breadcrumbs.clone(),
                    rows,
                    cached_at: Instant::now(),
                },
            );
        }
        return Ok(view);
    }

    let (head_tx, head_rx) = sync_channel::<Result<DirectoryView, FileSystemError>>(1);
    let stream_id_worker = stream_id.clone();
    let requested_worker = requested_path.clone();

    struct StreamingBackendSink {
        stream_id: String,
        requested_path: String,
        header: Option<ListStreamHeader>,
        head_tx: Option<SyncSender<Result<DirectoryView, FileSystemError>>>,
        target: Arc<dyn BatchTarget>,
        cancelled: Arc<AtomicBool>,
        stopped_by_target: bool,
        capture: Option<CacheCapture>,
    }

    impl StreamingBackendSink {
        fn send_head(&mut self, entries: Vec<DirectoryEntry>, complete: bool) -> bool {
            let Some(head_tx) = self.head_tx.take() else {
                return true;
            };
            let (path, breadcrumbs) = match &self.header {
                Some(header) => (header.path.clone(), header.breadcrumbs.clone()),
                None => (self.requested_path.clone(), Vec::new()),
            };
            if let Some(capture) = self.capture.as_mut() {
                capture.path = path.clone();
                capture.base = entry_codec::base_of(&path);
                capture.breadcrumbs = breadcrumbs.clone();
                if entries.len() > MAX_CACHED_ENTRIES_PER_DIR {
                    capture.overflowed = true;
                } else {
                    for entry in &entries {
                        capture
                            .rows
                            .push(ListingRow::from_entry_with_base(entry, &capture.base));
                    }
                }
                if complete {
                    capture.rows_done = true;
                    capture.maybe_commit(&self.cancelled);
                }
            }
            let view = DirectoryView {
                path,
                breadcrumbs,
                entries,
                stream_id: (!complete).then(|| self.stream_id.clone()),
            };
            head_tx.send(Ok(view)).is_ok()
        }

        fn resolved_path(&self) -> String {
            self.header
                .as_ref()
                .map(|header| header.path.clone())
                .unwrap_or_else(|| self.requested_path.clone())
        }
    }

    impl ListStreamSink for StreamingBackendSink {
        fn on_header(&mut self, header: ListStreamHeader) -> bool {
            self.header = Some(header);
            !self.cancelled.load(AtomicOrdering::Acquire)
        }

        fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
            if self.cancelled.load(AtomicOrdering::Acquire) {
                return false;
            }
            if self.head_tx.is_some() {
                return self.send_head(entries, false);
            }
            let rows: Vec<ListingRow> = entries.iter().map(ListingRow::from).collect();
            if let Some(capture) = self.capture.as_mut()
                && !capture.overflowed
            {
                if capture.rows.len().saturating_add(entries.len()) > MAX_CACHED_ENTRIES_PER_DIR {
                    capture.overflowed = true;
                    capture.rows.clear();
                } else {
                    for entry in &entries {
                        capture
                            .rows
                            .push(ListingRow::from_entry_with_base(entry, &capture.base));
                    }
                }
            }
            let delivered = self.target.deliver(Batch {
                stream_id: self.stream_id.clone(),
                path: self.resolved_path(),
                rows,
                done: false,
            });
            if !delivered {
                self.stopped_by_target = true;
            }
            delivered
        }
    }

    let initial_capture = watch_epoch.map(|epoch| CacheCapture {
        cache_key: cache_key.clone(),
        expected_epoch: epoch,
        path: String::new(),
        base: String::new(),
        breadcrumbs: Vec::new(),
        rows: Vec::new(),
        token_index: HashMap::new(),
        expect_metadata: false,
        rows_done: false,
        metadata_done: false,
        overflowed: false,
        committed: false,
    });

    thread::spawn(move || {
        let mut sink = StreamingBackendSink {
            stream_id: stream_id_worker.clone(),
            requested_path: requested_worker,
            header: None,
            head_tx: Some(head_tx),
            target,
            cancelled: Arc::clone(&cancelled),
            stopped_by_target: false,
            capture: initial_capture,
        };

        let result = backend.list_stream(&sink.requested_path.clone(), &cancel, &mut sink);
        let head_pending = sink.head_tx.is_some();

        match result {
            Ok(()) if head_pending => {
                // Empty directory (or cancelled before any batch arrived).
                let _ = sink.send_head(Vec::new(), true);
            }
            Ok(()) => {
                if !sink.stopped_by_target && !cancelled.load(AtomicOrdering::Acquire) {
                    if let Some(capture) = sink.capture.as_mut() {
                        capture.rows_done = true;
                        capture.maybe_commit(&cancelled);
                    }
                    let _ = sink.target.deliver(Batch {
                        stream_id: sink.stream_id.clone(),
                        path: sink.resolved_path(),
                        rows: Vec::new(),
                        done: true,
                    });
                }
            }
            Err(error) if head_pending => {
                if let Some(head_tx) = sink.head_tx.take() {
                    let _ = head_tx.send(Err(error));
                }
            }
            Err(error) => {
                if !cancelled.load(AtomicOrdering::Acquire) {
                    log::warn!(
                        "Streamed backend listing interrupted for {}: {error}",
                        sink.resolved_path()
                    );
                }
                if !sink.stopped_by_target && !cancelled.load(AtomicOrdering::Acquire) {
                    let _ = sink.target.deliver(Batch {
                        stream_id: sink.stream_id.clone(),
                        path: sink.resolved_path(),
                        rows: Vec::new(),
                        done: true,
                    });
                }
            }
        }

        state().forget(&stream_id_worker);
    });

    match head_rx.recv() {
        Ok(result) => result,
        Err(_) => {
            state().forget(&stream_id);
            Err(FileSystemError::Internal(format!(
                "Streamed listing worker exited unexpectedly: {requested_path}"
            )))
        }
    }
}

/// Opens a streamed listing with lazy metadata: the head batch is eager, and
/// the streamed remainder emits rows from `d_type` immediately while a worker
/// fills their metadata in batches through [`BatchTarget::deliver_metadata`].
pub fn open_streamed_listing_lazy(
    host: Arc<dyn Host>,
    requested_path: PathBuf,
    stream_id: String,
    watcher_id: Option<String>,
    target: Arc<dyn BatchTarget>,
) -> Result<DirectoryView, FileSystemError> {
    open_streamed_listing_with_policy(
        host,
        requested_path,
        stream_id,
        watcher_id,
        target,
        true,
        ListingCachePolicy::ReuseIfFresh,
    )
}

/// Opens a streamed listing: reserves `stream_id`, reads the first batch, and
/// hands the unread remainder to a reader thread.
///
/// `watcher_id` names the view this listing belongs to; when present, the
/// directory watcher for `requested_path` is armed under it *before* the first
/// entry is read, so a change landing while the listing runs is either already
/// in the listing or reported as an event. Arming it afterwards — which is how
/// the explorer used to do it, from a separate command — left a window in
/// which a change was invisible to both, and the only way to close it was to
/// re-read the whole directory; that re-read also cancelled the stream, so a
/// large directory snapped back to its first batch until the re-read finished.
/// Reads that do not display a directory (sidebar tree, Miller columns) pass
/// `None` and stay unobserved.
///
/// Blocking — it opens the directory — so callers run it on the blocking pool.
/// A directory that fits in one batch comes back complete, with its
/// reservation already released, and streams nothing.
pub fn open_streamed_listing(
    host: Arc<dyn Host>,
    requested_path: PathBuf,
    stream_id: String,
    watcher_id: Option<String>,
    target: Arc<dyn BatchTarget>,
) -> Result<DirectoryView, FileSystemError> {
    open_streamed_listing_with_policy(
        host,
        requested_path,
        stream_id,
        watcher_id,
        target,
        false,
        ListingCachePolicy::ReuseIfFresh,
    )
}

/// Opens a streamed local listing with explicit lazy-metadata and cache reuse options.
pub fn open_streamed_listing_with_policy(
    host: Arc<dyn Host>,
    requested_path: PathBuf,
    stream_id: String,
    watcher_id: Option<String>,
    target: Arc<dyn BatchTarget>,
    lazy_metadata: bool,
    cache_policy: ListingCachePolicy,
) -> Result<DirectoryView, FileSystemError> {
    // Reserved before the directory is opened so that a cancellation arriving
    // while the head is still being read takes effect instead of being
    // ignored as an unknown id.
    let cancelled = state().register(&stream_id);

    // Canonicalized once, so the watcher that may be armed below names the
    // same directory the view reports; the frontend matches events against the
    // displayed path.
    let path = match canonical_path(&requested_path) {
        Ok(path) => path,
        Err(error) => {
            state().forget(&stream_id);
            return Err(error.into());
        }
    };

    if let Some(watcher_id) = &watcher_id {
        watch::arm_local_watcher(Arc::clone(&host), path.clone(), watcher_id);
    }

    let cache_key = path_to_string(&path);
    let watch_epoch = watcher_id
        .as_ref()
        .and_then(|_| directory_cache::global().active_watch_epoch(&cache_key));
    if cache_policy == ListingCachePolicy::ReuseIfFresh
        && let Some(epoch) = watch_epoch
        && let Some((cached_epoch, snapshot)) = directory_cache::global().get(&cache_key)
        && cached_epoch == epoch
    {
        return Ok(deliver_cached_snapshot(
            snapshot,
            stream_id,
            cancelled,
            target,
            lazy_metadata,
        ));
    }

    let head = match local::open_canonical_listing_with(
        path,
        FIRST_BATCH_SIZE,
        lazy_metadata,
    ) {
        Ok(head) => head,
        Err(error) => {
            state().forget(&stream_id);
            return Err(error);
        }
    };

    let DirectoryListing { mut view, cursor } = head;
    let Some(cursor) = cursor else {
        if let Some(epoch) = watch_epoch
            && view.entries.len() <= MAX_CACHED_ENTRIES_PER_DIR
        {
            let base = entry_codec::base_of(&view.path);
            let rows: Arc<[ListingRow]> = view
                .entries
                .iter()
                .map(|entry| ListingRow::from_entry_with_base(entry, &base))
                .collect::<Vec<_>>()
                .into();
            directory_cache::global().put(
                &cache_key,
                epoch,
                CachedDirectory {
                    path: view.path.clone(),
                    base,
                    breadcrumbs: view.breadcrumbs.clone(),
                    rows,
                    cached_at: Instant::now(),
                },
            );
        }
        state().forget(&stream_id);
        return Ok(view);
    };

    let target: Arc<dyn BatchTarget> = if let Some(epoch) = watch_epoch
        && view.entries.len() <= MAX_CACHED_ENTRIES_PER_DIR
    {
        let base = entry_codec::base_of(&view.path);
        Arc::new(CachingBatchTarget::new(
            target,
            Arc::clone(&cancelled),
            cache_key,
            epoch,
            view.path.clone(),
            base,
            view.breadcrumbs.clone(),
            &view.entries,
            lazy_metadata && cursor.has_lazy_metadata(),
        ))
    } else {
        target
    };

    view.stream_id = Some(stream_id.clone());
    spawn_listing_reader(
        stream_id,
        view.path.clone(),
        cursor,
        cancelled,
        target,
        lazy_metadata,
    );
    Ok(view)
}

/// One message from the listing reader to its emitter: rows stay in order,
/// with lazy metadata batches following the rows they describe.
enum ListingMessage {
    Rows(Vec<ListingRow>, bool),
    Metadata(Vec<RowMetadata>, bool),
}

/// Streams the unread remainder of a listing to `target`, then stops.
///
/// `cancelled` is the flag [`open_streamed_listing`] reserved: the reader
/// checks it before every batch, and the emitter drops queued batches as soon
/// as it is set.
fn spawn_listing_reader(
    stream_id: String,
    path: String,
    cursor: DirectoryListingCursor,
    cancelled: Arc<AtomicBool>,
    target: Arc<dyn BatchTarget>,
    lazy_requested: bool,
) {
    let (batch_tx, batch_rx) = sync_channel::<ListingMessage>(PIPELINE_DEPTH);

    // The serialization half: one thread that does nothing but turn batches
    // into deliveries, so the reader never waits on the IPC while it could be
    // reading the next batch off the disk.
    spawn_batch_emitter(
        stream_id.clone(),
        path,
        Arc::clone(&cancelled),
        target,
        batch_rx,
    );

    // The I/O half: owns the directory iterator until it is exhausted.
    thread::spawn(move || {
        read_remaining_batches(cursor, batch_tx, &cancelled, lazy_requested);
        // Releasing the sender ends the emitter once it drained the batches
        // that were already in flight.
        state().forget(&stream_id);
    });
}

fn spawn_batch_emitter(
    stream_id: String,
    path: String,
    cancelled: Arc<AtomicBool>,
    target: Arc<dyn BatchTarget>,
    batches: Receiver<ListingMessage>,
) {
    thread::spawn(move || {
        while let Ok(message) = batches.recv() {
            // A cancelled listing is one nobody is displaying any more: its
            // remaining batches are dropped instead of serialized.
            if cancelled.load(AtomicOrdering::Acquire) {
                return;
            }

            match message {
                // A delivery that fails ends the stream: the reader thread
                // would otherwise keep packing batches into a channel nobody
                // holds.
                ListingMessage::Rows(rows, done) => {
                    if !target.deliver(Batch {
                        stream_id: stream_id.clone(),
                        path: path.clone(),
                        rows,
                        done,
                    }) {
                        return;
                    }
                }
                ListingMessage::Metadata(rows, done) => {
                    if !target.deliver_metadata(MetadataBatch {
                        stream_id: stream_id.clone(),
                        rows,
                        done,
                    }) {
                        return;
                    }
                }
            }
        }
    });
}

/// Walks the rest of the directory in growing batches. The final batch is
/// always sent, even when empty, so the frontend learns the listing ended.
fn read_remaining_batches(
    mut cursor: DirectoryListingCursor,
    batches: SyncSender<ListingMessage>,
    cancelled: &AtomicBool,
    lazy_requested: bool,
) {
    let mut batch_size = FIRST_BATCH_SIZE;
    let lazy = cursor.has_lazy_metadata();

    loop {
        if cancelled.load(AtomicOrdering::Acquire) {
            return;
        }

        let (rows, exhausted) = cursor.take_rows(batch_size);

        if !lazy {
            // A failed send means the emitter is gone (the app is shutting
            // down); an exhausted directory means the listing is complete.
            if batches
                .send(ListingMessage::Rows(rows, exhausted))
                .is_err()
            {
                return;
            }
            if exhausted {
                if lazy_requested {
                    // The worker could not start (or this platform has no lazy
                    // walk): still close the shell's pending-metadata state.
                    let _ = batches.send(ListingMessage::Metadata(Vec::new(), true));
                }
                return;
            }
            batch_size = next_batch_size(batch_size);
            continue;
        }

        // Rows first, then any metadata the worker already finished for rows
        // sent before this batch: the target must never be asked to patch a
        // row it has not received. Exhaustion reports `done` right away so the
        // UI can finish sorting and bound its state while the remaining fill
        // runs concurrently.
        if batches
            .send(ListingMessage::Rows(rows, exhausted))
            .is_err()
        {
            return;
        }
        for update in cursor.drain_metadata() {
            if cancelled.load(AtomicOrdering::Acquire) {
                return;
            }
            if batches
                .send(ListingMessage::Metadata(update, false))
                .is_err()
            {
                return;
            }
        }

        if exhausted {
            cursor.close_metadata();
            while let Some(update) = cursor.next_metadata_blocking() {
                if cancelled.load(AtomicOrdering::Acquire) {
                    return;
                }
                if batches
                    .send(ListingMessage::Metadata(update, false))
                    .is_err()
                {
                    return;
                }
            }
            if cancelled.load(AtomicOrdering::Acquire) {
                return;
            }
            let _ = batches.send(ListingMessage::Metadata(Vec::new(), true));
            return;
        }

        batch_size = next_batch_size(batch_size);
    }
}

/// Size of the batch after one of `current` entries. Growing the batches keeps
/// the total message count small for huge directories, while the early small
/// batches keep the frontend's per-batch work (sorting, rendering) cheap.
fn next_batch_size(current: usize) -> usize {
    (current * 2).min(MAX_BATCH_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::RecordingHost;
    use crate::types::EntryKind;
    use std::fs;

    /// The events target feeds the sidebar and the Miller columns. It has to
    /// spell every row against the directory before handing it over: only the
    /// packet target is allowed to leave that to the webview, because only it
    /// has a decoder on the other end.
    #[test]
    fn an_events_target_spells_the_rows_and_hands_the_batch_to_the_seam() {
        let recorder = Arc::new(RecordingHost::default());
        let host: Arc<dyn Host> = recorder.clone();
        let row = ListingRow {
            name: "a.txt".to_owned(),
            path: None,
            kind: EntryKind::File,
            modified_at: Some(1),
            created_at: Some(1),
            created_fallback: false,
            size: Some(2),
            hidden: false,
            read_only: false,
            executable: false,
            broken_link: None,
            attributes: 0,
            metadata_loaded: true,
            metadata_token: 0,
        };

        let target = EventsTarget::new(host);
        assert!(target.deliver(Batch {
            stream_id: "s-1".to_owned(),
            path: "remote:/dir/".to_owned(),
            rows: vec![row],
            done: true,
        }));

        let events = recorder.take();
        let [
            UiEvent::DirectoryEntries {
                stream_id,
                path,
                entries,
                done,
            },
        ] = events.as_slice()
        else {
            panic!("expected one listing event, got {events:?}");
        };
        assert_eq!(stream_id, "s-1");
        assert_eq!(path, "remote:/dir/");
        assert!(done);
        assert_eq!(entries[0].path, "remote:/dir/a.txt");
        assert_eq!(entries[0].name, "a.txt");
    }

    #[test]
    fn collects_the_unread_remainder_across_batches() {
        let directory =
            std::env::temp_dir().join(format!("dae-listing-split-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        for index in 0..7 {
            fs::write(directory.join(format!("entry-{index}.txt")), "content").expect("write file");
        }

        let listing = super::super::local::open_canonical_listing(
            canonical_path(&directory).expect("canonicalize the test directory"),
            2,
        )
        .expect("read head");
        assert_eq!(listing.view.entries.len(), 2, "the head holds one batch");

        let mut cursor = listing
            .cursor
            .expect("a directory of 7 entries has a remainder");
        let mut names: Vec<String> = listing
            .view
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect();

        // Drain the way the reader thread does: `take` reports exhaustion only
        // on the call after the last entry, so the final pass is empty.
        let mut exhausted = false;
        while !exhausted {
            let (entries, is_last) = cursor.take(3);
            names.extend(entries.into_iter().map(|entry| entry.name));
            exhausted = is_last;
        }

        names.sort();
        assert_eq!(
            names,
            (0..7)
                .map(|index| format!("entry-{index}.txt"))
                .collect::<Vec<_>>()
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn treats_a_directory_that_fits_in_one_batch_as_complete() {
        let directory =
            std::env::temp_dir().join(format!("dae-listing-head-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(directory.join("only.txt"), "content").expect("write file");

        let listing = super::super::local::open_canonical_listing(
            canonical_path(&directory).expect("canonicalize the test directory"),
            512,
        )
        .expect("read head");
        assert_eq!(listing.view.entries.len(), 1);
        assert!(
            listing.cursor.is_none(),
            "an exhausted directory streams nothing"
        );
        assert!(
            listing.view.stream_id.is_none(),
            "a complete view has no id"
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_lazy_stream_reports_done_before_the_metadata_fill_lands() {
        let directory =
            std::env::temp_dir().join(format!("dae-lazy-listing-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create test directory");
        for index in 0..40 {
            fs::write(directory.join(format!("entry-{index:02}.txt")), "content")
                .expect("write a fixture file");
        }

        let path = canonical_path(&directory).expect("canonicalize the test directory");
        let listing =
            super::super::local::open_canonical_listing_with(path, 5, true).expect("read head");
        assert_eq!(listing.view.entries.len(), 5);
        let cursor = listing.cursor.expect("a 40-entry directory streams");
        assert!(cursor.has_lazy_metadata());

        let (sender, receiver) = sync_channel(64);
        read_remaining_batches(cursor, sender, &AtomicBool::new(false), true);
        let messages: Vec<ListingMessage> = receiver.try_iter().collect();
        assert!(
            matches!(messages.last(), Some(ListingMessage::Metadata(rows, true)) if rows.is_empty()),
            "the fill ends with an explicit done marker"
        );

        let mut delivered: std::collections::HashSet<u32> =
            std::collections::HashSet::new();
        let mut row_count = 0usize;
        let mut metadata_count = 0usize;
        let mut saw_done = false;
        for message in &messages {
            match message {
                ListingMessage::Rows(rows, done) => {
                    assert!(!saw_done, "no row arrives after the done batch");
                    assert!(
                        rows.iter().all(|row| !row.metadata_loaded),
                        "streamed rows are emitted before their metadata"
                    );
                    row_count += rows.len();
                    delivered.extend(rows.iter().map(|row| row.metadata_token));
                    saw_done |= *done;
                }
                ListingMessage::Metadata(rows, done) => {
                    metadata_count += rows.len();
                    assert!(
                        rows.iter()
                            .all(|row| delivered.contains(&row.metadata_token)),
                        "metadata never arrives before its row"
                    );
                    if *done {
                        assert!(rows.is_empty());
                    }
                }
            }
        }
        assert!(saw_done, "the stream ends");
        assert_eq!(row_count, 35, "the head held 5 of 40 entries");
        assert_eq!(metadata_count, 35, "every streamed row receives metadata");

        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    #[test]
    fn grows_batches_up_to_the_ceiling() {
        assert_eq!(next_batch_size(FIRST_BATCH_SIZE), FIRST_BATCH_SIZE * 2);
        assert_eq!(next_batch_size(MAX_BATCH_SIZE), MAX_BATCH_SIZE);
        assert_eq!(next_batch_size(MAX_BATCH_SIZE * 4), MAX_BATCH_SIZE);
    }

    struct StreamMockBackend {
        batches: Vec<Vec<DirectoryEntry>>,
        fail_before_head: bool,
        delay: std::time::Duration,
    }

    impl super::super::vfs::FileSystemBackend for StreamMockBackend {
        fn capabilities(&self) -> super::super::vfs::Capabilities {
            super::super::vfs::Capabilities {
                stream_list: true,
                native_watch: true,
                ..super::super::vfs::Capabilities::remote_default()
            }
        }
        fn read_dir(&self, _path: &str) -> Result<DirectoryView, FileSystemError> {
            Err(FileSystemError::Unsupported("use list_stream".into()))
        }
        fn list_stream(
            &self,
            path: &str,
            cancel: &CancellationToken,
            sink: &mut dyn ListStreamSink,
        ) -> Result<(), FileSystemError> {
            cancel.check()?;
            if self.fail_before_head {
                return Err(FileSystemError::NotFound(path.to_owned()));
            }
            if !sink.on_header(ListStreamHeader {
                path: path.to_owned(),
                breadcrumbs: Vec::new(),
            }) {
                return Ok(());
            }
            for batch in &self.batches {
                cancel.check()?;
                if !self.delay.is_zero() {
                    std::thread::sleep(self.delay);
                }
                if !sink.on_batch(batch.clone()) {
                    return Ok(());
                }
            }
            Ok(())
        }
        fn create_entry(
            &self,
            _d: &str,
            _n: &str,
            _k: crate::types::NewEntryKind,
        ) -> Result<String, FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn rename_entry(&self, _p: &str, _n: &str) -> Result<(), FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn stat(&self, _p: &str) -> Result<crate::types::EntryStat, FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn mkdir(&self, _p: &str) -> Result<(), FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn open_read(&self, _p: &str) -> Result<Box<dyn std::io::Read + Send>, FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn open_write(&self, _p: &str) -> Result<Box<dyn std::io::Write + Send>, FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn remove(&self, _p: &str) -> Result<(), FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
        fn rename_to(&self, _s: &str, _d: &str) -> Result<(), FileSystemError> {
            Err(FileSystemError::Unsupported("mock".into()))
        }
    }

    struct CollectingTarget {
        batches: Mutex<Vec<(usize, bool)>>,
        done_tx: SyncSender<()>,
    }

    impl BatchTarget for CollectingTarget {
        fn deliver(&self, batch: Batch) -> bool {
            let done = batch.done;
            self.batches.lock().unwrap().push((batch.rows.len(), done));
            if done {
                let _ = self.done_tx.send(());
            }
            true
        }
    }

    fn mock_entry(name: &str) -> DirectoryEntry {
        DirectoryEntry {
            name: name.to_owned(),
            path: format!("s3://host/bucket/{name}"),
            kind: EntryKind::File,
            modified_at: None,
            created_at: None,
            created_fallback: false,
            size: Some(1),
            hidden: false,
            read_only: false,
            broken_link: None,
            attributes: 0,
        }
    }

    #[test]
    fn backend_streamed_listing_delivers_head_batches_empty_and_errors() {
        let host: Arc<dyn Host> = Arc::new(RecordingHost::default());

        // Multi-batch stream
        let backend: SharedBackend = Arc::new(StreamMockBackend {
            batches: vec![
                vec![mock_entry("a"), mock_entry("b")],
                vec![mock_entry("c")],
            ],
            fail_before_head: false,
            delay: std::time::Duration::ZERO,
        });
        let (done_tx, done_rx) = sync_channel(1);
        let target = Arc::new(CollectingTarget {
            batches: Mutex::new(Vec::new()),
            done_tx,
        });
        let view = open_backend_streamed_listing(
            Arc::clone(&host),
            backend,
            "s3://host/bucket".into(),
            "test-stream-multi".into(),
            None,
            target.clone(),
        )
        .expect("head view");
        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.stream_id.as_deref(), Some("test-stream-multi"));
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("done batch");
        assert_eq!(*target.batches.lock().unwrap(), vec![(1, false), (0, true)]);

        // Empty directory completes in head
        let empty: SharedBackend = Arc::new(StreamMockBackend {
            batches: Vec::new(),
            fail_before_head: false,
            delay: std::time::Duration::ZERO,
        });
        let (done_tx2, _done_rx2) = sync_channel(1);
        let view = open_backend_streamed_listing(
            Arc::clone(&host),
            empty,
            "s3://host/empty".into(),
            "test-stream-empty".into(),
            None,
            Arc::new(CollectingTarget {
                batches: Mutex::new(Vec::new()),
                done_tx: done_tx2,
            }),
        )
        .expect("empty view");
        assert!(view.entries.is_empty());
        assert!(view.stream_id.is_none());

        // Pre-head error returns directly and releases registration
        let failing: SharedBackend = Arc::new(StreamMockBackend {
            batches: Vec::new(),
            fail_before_head: true,
            delay: std::time::Duration::ZERO,
        });
        let (done_tx3, _done_rx3) = sync_channel(1);
        let err = open_backend_streamed_listing(
            Arc::clone(&host),
            failing,
            "s3://host/missing".into(),
            "test-stream-err".into(),
            None,
            Arc::new(CollectingTarget {
                batches: Mutex::new(Vec::new()),
                done_tx: done_tx3,
            }),
        )
        .expect_err("missing error");
        assert!(matches!(err, FileSystemError::NotFound(_)));
        assert!(
            !state()
                .listings
                .lock()
                .unwrap()
                .contains_key("test-stream-err")
        );

        // Cancellation stops remaining batches
        let slow: SharedBackend = Arc::new(StreamMockBackend {
            batches: vec![
                vec![mock_entry("1")],
                vec![mock_entry("2")],
                vec![mock_entry("3")],
            ],
            fail_before_head: false,
            delay: std::time::Duration::from_millis(60),
        });
        let (done_tx4, _done_rx4) = sync_channel(1);
        let target4 = Arc::new(CollectingTarget {
            batches: Mutex::new(Vec::new()),
            done_tx: done_tx4,
        });
        let _view = open_backend_streamed_listing(
            host,
            slow,
            "s3://host/slow".into(),
            "test-stream-cancel".into(),
            None,
            target4.clone(),
        )
        .expect("slow head");
        cancel_directory_listing("test-stream-cancel".into());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(target4.batches.lock().unwrap().len() <= 1);
    }

    #[test]
    fn watched_local_listing_reuses_cache_bypass_refreshes_and_invalidates_on_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical");
        fs::write(root.join("alpha.txt"), b"hello").expect("write alpha");

        let host: Arc<dyn Host> = Arc::new(RecordingHost::default());
        let target: Arc<dyn BatchTarget> = Arc::new(EventsTarget::new(Arc::clone(&host)));
        let watcher_a = format!("cache-local-a-{}", std::process::id());
        let watcher_b = format!("cache-local-b-{}", std::process::id());

        let before = directory_cache::global().metrics().hits;
        let first = open_streamed_listing_with_policy(
            Arc::clone(&host),
            root.clone(),
            format!("cache-s1-{}", std::process::id()),
            Some(watcher_a.clone()),
            Arc::clone(&target),
            false,
            ListingCachePolicy::ReuseIfFresh,
        )
        .expect("first view");
        assert_eq!(first.entries.len(), 1);

        let second = open_streamed_listing_with_policy(
            Arc::clone(&host),
            root.clone(),
            format!("cache-s2-{}", std::process::id()),
            Some(watcher_b.clone()),
            Arc::clone(&target),
            false,
            ListingCachePolicy::ReuseIfFresh,
        )
        .expect("second view");
        assert_eq!(second.entries.len(), 1);
        assert!(
            directory_cache::global().metrics().hits > before,
            "second watched view must hit the shared directory cache"
        );

        // External write + explicit invalidation forces fresh read on bypass.
        fs::write(root.join("beta.txt"), b"world").expect("write beta");
        let refreshed = open_streamed_listing_with_policy(
            Arc::clone(&host),
            root.clone(),
            format!("cache-s3-{}", std::process::id()),
            Some(watcher_b.clone()),
            Arc::clone(&target),
            false,
            ListingCachePolicy::BypassAndRefresh,
        )
        .expect("bypass refresh");
        assert_eq!(refreshed.entries.len(), 2);

        let third = open_streamed_listing_with_policy(
            Arc::clone(&host),
            root,
            format!("cache-s4-{}", std::process::id()),
            Some(watcher_a.clone()),
            target,
            false,
            ListingCachePolicy::ReuseIfFresh,
        )
        .expect("third view sees refreshed snapshot");
        assert_eq!(third.entries.len(), 2);

        watch::unwatch_directory(watcher_a);
        watch::unwatch_directory(watcher_b);
    }

    #[test]
    fn watched_backend_stream_reuses_cached_snapshot_without_relisting() {
        use std::sync::atomic::AtomicUsize;

        struct CountingStreamBackend {
            calls: AtomicUsize,
            entries: Vec<DirectoryEntry>,
        }

        impl super::super::vfs::FileSystemBackend for CountingStreamBackend {
            fn capabilities(&self) -> super::super::vfs::Capabilities {
                super::super::vfs::Capabilities {
                    stream_list: true,
                    ..super::super::vfs::Capabilities::remote_default()
                }
            }
            fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
                Ok(DirectoryView {
                    path: path.to_owned(),
                    breadcrumbs: Vec::new(),
                    entries: self.entries.clone(),
                    stream_id: None,
                })
            }
            fn list_stream(
                &self,
                path: &str,
                _cancel: &CancellationToken,
                sink: &mut dyn ListStreamSink,
            ) -> Result<(), FileSystemError> {
                self.calls.fetch_add(1, AtomicOrdering::AcqRel);
                if !sink.on_header(ListStreamHeader {
                    path: path.to_owned(),
                    breadcrumbs: Vec::new(),
                }) {
                    return Ok(());
                }
                let _ = sink.on_batch(self.entries.clone());
                Ok(())
            }
            fn create_entry(
                &self,
                _: &str,
                _: &str,
                _: crate::types::NewEntryKind,
            ) -> Result<String, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn rename_entry(&self, _: &str, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn stat(&self, _: &str) -> Result<crate::types::EntryStat, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn mkdir(&self, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn open_read(&self, _: &str) -> Result<Box<dyn std::io::Read + Send>, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn open_write(
                &self,
                _: &str,
            ) -> Result<Box<dyn std::io::Write + Send>, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn remove(&self, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn rename_to(&self, _: &str, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
        }

        let path = format!("s3://bucket/shared-cache-test-{}", std::process::id());
        let backend = Arc::new(CountingStreamBackend {
            calls: AtomicUsize::new(0),
            entries: vec![DirectoryEntry {
                name: "one.bin".into(),
                path: format!("{path}/one.bin"),
                kind: crate::types::EntryKind::File,
                modified_at: Some(1),
                created_at: None,
                created_fallback: false,
                size: Some(4),
                hidden: false,
                read_only: false,
                broken_link: None,
                attributes: 0,
            }],
        });
        let backend_dyn: SharedBackend = backend.clone();
        let host: Arc<dyn Host> = Arc::new(RecordingHost::default());
        let (done_tx, done_rx) = sync_channel(1);
        let target: Arc<dyn BatchTarget> = Arc::new(CollectingTarget {
            batches: Mutex::new(Vec::new()),
            done_tx,
        });
        let watcher_a = format!("cache-remote-a-{}", std::process::id());
        let watcher_b = format!("cache-remote-b-{}", std::process::id());

        let first = open_backend_streamed_listing_with_policy(
            Arc::clone(&host),
            Arc::clone(&backend_dyn),
            path.clone(),
            format!("cache-rs1-{}", std::process::id()),
            Some(watcher_a.clone()),
            Arc::clone(&target),
            ListingCachePolicy::ReuseIfFresh,
        )
        .expect("first remote view");
        assert_eq!(first.entries.len(), 1);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("first stream finishes and commits cache");
        let calls_after_first = backend.calls.load(AtomicOrdering::Acquire);

        let (done_tx2, done_rx2) = sync_channel(1);
        let target2: Arc<dyn BatchTarget> = Arc::new(CollectingTarget {
            batches: Mutex::new(Vec::new()),
            done_tx: done_tx2,
        });
        let second = open_backend_streamed_listing_with_policy(
            host,
            backend_dyn,
            path,
            format!("cache-rs2-{}", std::process::id()),
            Some(watcher_b.clone()),
            target2,
            ListingCachePolicy::ReuseIfFresh,
        )
        .expect("second remote view");
        assert_eq!(second.entries.len(), 1);
        let _ = done_rx2.try_recv();
        assert_eq!(
            backend.calls.load(AtomicOrdering::Acquire),
            calls_after_first,
            "second watched view must reuse cached remote snapshot"
        );

        watch::unwatch_directory(watcher_a);
        watch::unwatch_directory(watcher_b);
    }
}
