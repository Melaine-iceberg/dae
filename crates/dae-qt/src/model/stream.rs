//! Streamed listing batch target, watcher host coalescing, Git helpers, and tag paths.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use dae_core::fs::entry_codec::RowMetadata;
use dae_core::fs::git::GitEntryStatusKind;
use dae_core::fs::listing::{self, Batch, BatchTarget};
use dae_core::host::{Event, Host};
use dae_core::types::Breadcrumb;
use qtbridge::QThreadHandle;

use super::DirectoryListModel;
use super::patch::Change;
use super::row::StoredRow;

/// A Git command the branch panel or status chip can start. Kept as one enum
/// so the busy flag, failure relay and post-success refresh live in one place.
pub(super) enum GitOperation {
    Checkout { name: String, remote: bool },
    Create { name: String, checkout: bool },
    Fetch,
    Pull,
    Push,
    Sync,
}

impl GitOperation {
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Checkout { .. } => "checkout",
            Self::Create { .. } => "create",
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Sync => "sync",
        }
    }

    pub(super) fn success_message(&self) -> String {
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

/// Forwards the directory watcher's events into the model's Qt thread.
///
/// The core arms a watcher for the directory this listing displays (see
/// `dae_core::fs::listing::open_streamed_listing`), and the watcher reports
/// changes here. A burst — a copy, an extraction — is coalesced: the reload is
/// delivered once the burst has been quiet for [`CHANGE_DEBOUNCE`], so a
/// directory being written into is not reset once per file.
pub(super) struct ListingHost {
    pub(super) thread: Arc<QThreadHandle<DirectoryListModel>>,
    /// Created on the first event, so a load whose watcher was already armed
    /// (the steady-state refresh) costs nothing.
    pub(super) changes: Mutex<Option<mpsc::Sender<Change>>>,
}

impl ListingHost {
    pub(super) fn new(thread: QThreadHandle<DirectoryListModel>) -> Self {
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
pub(super) const CHANGE_DEBOUNCE: Duration = Duration::from_millis(150);

pub(super) fn forward_changes(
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
pub(super) struct QtBatchTarget {
    pub(super) thread: QThreadHandle<DirectoryListModel>,
    pub(super) generation: u64,
    pub(super) lazy: bool,
    pub(super) state: Mutex<TargetState>,
}

pub(super) enum PendingDelivery {
    Rows(Batch),
    Metadata(Vec<RowMetadata>, bool),
}

#[derive(Default)]
pub(super) struct TargetState {
    pub(super) head_ready: bool,
    pub(super) pending: Vec<PendingDelivery>,
}

impl QtBatchTarget {
    pub(super) fn new(thread: QThreadHandle<DirectoryListModel>, generation: u64, lazy: bool) -> Self {
        Self {
            thread,
            generation,
            lazy,
            state: Mutex::new(TargetState::default()),
        }
    }

    pub(super) fn queue_rows(&self, rows: Vec<StoredRow>, done: bool) -> bool {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.append_rows(generation, rows, done));
        true
    }

    pub(super) fn queue_batch(&self, batch: Batch) -> bool {
        let done = batch.done;
        let rows = batch
            .rows
            .into_iter()
            .map(StoredRow::from_listing)
            .collect();
        self.queue_rows(rows, done)
    }

    pub(super) fn queue_metadata(&self, rows: Vec<RowMetadata>, done: bool) -> bool {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.apply_metadata(generation, rows, done));
        true
    }

    pub(super) fn deliver_head(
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

    pub(super) fn fail(&self, message: String) {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.mark_failed(generation, message));
    }

    pub(super) fn need_archive_password(&self, requested_path: String, wrong_password: bool) {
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

pub(super) fn next_stream_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("qt-{}", NEXT.fetch_add(1, AtomicOrdering::Relaxed))
}

/// A distinct registry key per model, so two tabs showing the same directory
/// each keep their own observation (one arm must not steal the other's).
pub(super) fn next_watcher_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("qt-view-{}", NEXT.fetch_add(1, AtomicOrdering::Relaxed))
}

/// The paths a full tag load asks for, one per distinct spelling. Dedup runs
/// on a borrowed key: a `paths.contains` per row is O(rows²) string
/// comparisons on the Qt thread. A row's key is its stored path when it has
/// one, else its name — names are unique within the base, and a stored path
/// always carries separators a name cannot contain.
pub(super) fn tag_load_paths(rows: &[StoredRow], base: &str) -> Vec<String> {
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

/// The coarse Git state QML paints for one direct child.
///
/// The core keys entries by the spelling Git reported. On a case-insensitive
/// filesystem the directory listing can disagree about case, so fall back to a
/// lookup in `folded` — the same entries keyed by ASCII-lowercased name —
/// before treating the row as clean. `data()` runs per visible cell, so the
/// fallback must not scan `entries`: a clean row is the common case, and the
/// old linear scan made every one of them pay for the directory's dirty tail.
pub(super) fn git_badge(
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
