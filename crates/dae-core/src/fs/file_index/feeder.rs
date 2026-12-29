//! Populates the persistent filename index and keeps it current.
//!
//! [`start`] is the whole story for one root: a parallel crawl backfills the
//! store with the same walk a name search of that root would make, then a
//! recursive `notify` watcher applies single events as they arrive. The two
//! halves share one store (cheap clones of one connection, WAL), so queries
//! answer while the crawl's batches commit.
//!
//! Nothing here may fail loudly. The index is an accelerator: every error —
//! a path that will not canonicalize, a batch that does not commit, a stat
//! that raced a delete — is logged and skipped, and a watcher that dies
//! just leaves the index stale until the next crawl rewrites the truth.
//! A removal the OS reports names the *directory*, never each child, so
//! deletes go by subtree (see [`remove_paths`]) rather than by exact path —
//! otherwise deleting one folder would leave every row under it pointing
//! at nothing until the next crawl.

use super::store::{Entry, Store};
use crate::fs::local::ALWAYS_IGNORED;
#[cfg(target_os = "linux")]
use crate::fs::local::{LinuxDirIter, kind_of_mode};
use crate::types::{display_name_from_path, path_to_string};
#[cfg(target_os = "linux")]
use ignore::WalkBuilder;
use ignore::overrides::{Override, OverrideBuilder};
#[cfg(target_os = "linux")]
use notify::event::CreateKind;
use notify::event::{EventKind, ModifyKind, RenameMode};
#[cfg(target_os = "linux")]
use notify::{Config, EventKindMask, RecommendedWatcher};
use notify::{Event, RecursiveMode, Watcher};
#[cfg(target_os = "linux")]
use std::collections::HashSet;
#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Rows buffered by a crawl worker before it commits one transaction.
///
/// Thousands of rows per commit is where SQLite stops being the bottleneck
/// of a volume-sized walk; a larger buffer only delays the first commits
/// and holds more rows hostage to one failure.
const UPSERT_BATCH: usize = 5_000;

/// Events drained per wakeup, so a burst (a checkout, a build) costs one
/// thread wakeup plus one store call per event instead of a wakeup per
/// event. The cap keeps a runaway producer from pinning the thread; what is
/// left in the queue is picked up by the next `recv`.
const COALESCE_LIMIT: usize = 1_024;

/// Crawl-then-watch on one thread: the whole index lifetime for `root`.
///
/// The crawl arms each directory immediately before reading it, so the
/// watcher and the index see one tree in one pass: a change is in the snapshot
/// or in the event queue, never in the gap between two traversals.
pub fn start(store: Store, root: String) -> JoinHandle<()> {
    std::thread::spawn(move || {
        crate::fs::local::thread_qos::begin_background_work();
        let should_clear = watch(&store, &root);
        if should_clear {
            super::clear_started(&root);
        } else {
            super::record_failure(&root, super::IndexFailure::WatchLimit);
            log::warn!(
                target: "dae::file_index",
                "watch limit reached for {root}; searches will walk it until the mount table changes"
            );
        }
    })
}

/// One-shot parallel crawl of an already-canonicalized `root`.
///
/// `armer` makes the crawl the *only* traversal of the tree: each directory is
/// handed to the watcher immediately before its entries are read, so a change
/// is either in the listing (before the read) or in the event queue (after the
/// watch) and no window can miss both. The old shape walked the whole tree once
/// to mount watches and again to fill the index, the first pass single-threaded.
///
/// The walk itself is deliberately small: `ignore`'s parallel walker reads a
/// directory before yielding its entry to the visitor, so arming there would
/// leave exactly the race above. This reproduces the walk it replaced —
/// `standard_filters(false)`, no symlink following, only [`ALWAYS_IGNORED`] —
/// while keeping the arm-before-read order.
fn crawl(store: &Store, root: &str, armer: Option<&Mutex<WatchBackend>>) -> Option<notify::Error> {
    // Serialize background index crawls through the scheduler; the permit drops
    // before `watch_loop` enters its steady-state notify listener.
    let _crawl_permit = crate::scheduler::global().acquire_blocking(
        crate::scheduler::TaskLane::FileIndex,
        crate::scheduler::Priority::Background,
        &crate::fs::vfs::CancellationToken::new(),
    );
    let root_path = match dunce::canonicalize(root) {
        Ok(path) => path,
        Err(error) => {
            log::warn!("Unable to canonicalize {root} for the file index: {error}");
            return None;
        }
    };
    let root = path_to_string(&root_path);
    #[cfg(not(target_os = "linux"))]
    let overrides = crawl_overrides(&root_path);

    let buffered = Arc::new(Mutex::new(Vec::with_capacity(UPSERT_BATCH)));
    let work = CrawlWork::new(root_path);
    let aborted = AtomicBool::new(false);
    let abort_error: Mutex<Option<notify::Error>> = Mutex::new(None);
    let threads = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(12);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                crate::fs::local::thread_qos::begin_background_work();
                while let Some(directory) = work.next() {
                    if aborted.load(Ordering::Relaxed) {
                        work.finish();
                        continue;
                    }

                    // Watch first, then read: the one ordering that makes the
                    // crawl's snapshot and the event queue overlap instead of
                    // leaving a gap.
                    if let Some(armer) = armer {
                        let mut backend = armer.lock().unwrap_or_else(|error| error.into_inner());
                        if let Err(error) = backend.arm_directory(&directory)
                            && matches!(error.kind, notify::ErrorKind::MaxFilesWatch)
                        {
                            aborted.store(true, Ordering::Relaxed);
                            *abort_error
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                            work.clear();
                        }
                    }
                    if aborted.load(Ordering::Relaxed) {
                        work.finish();
                        continue;
                    }

                    let mut subdirectories = Vec::new();
                    #[cfg(target_os = "linux")]
                    let opened = {
                        let directory_text = path_to_string(&directory);
                        for_each_child(&directory, |name_bytes, is_dir| {
                            let name = String::from_utf8_lossy(name_bytes).into_owned();
                            let path_string = join_child_path(&directory_text, &name);
                            let entry =
                                entry_from_parts(path_string, name, directory_text.clone(), is_dir);
                            let batch = {
                                let mut buffered =
                                    buffered.lock().expect("file index batch lock poisoned");
                                buffered.push(entry);
                                if buffered.len() >= UPSERT_BATCH {
                                    std::mem::take(&mut *buffered)
                                } else {
                                    Vec::new()
                                }
                            };
                            upsert_batch(store, &root, batch);

                            if is_dir {
                                subdirectories.push(directory.join(OsStr::from_bytes(name_bytes)));
                            }
                        })
                    };
                    #[cfg(not(target_os = "linux"))]
                    let opened = for_each_child(&directory, |path, is_dir| {
                        if overrides
                            .as_ref()
                            .is_some_and(|overrides| overrides.matched(&path, is_dir).is_ignore())
                        {
                            return;
                        }

                        // The root itself is the `roots` row, not an entry: it
                        // has no containing directory and `covered_roots`
                        // already answers "is this root usable". This walker
                        // starts at the root's children, so every row here is
                        // a real entry.
                        let path_string = path_to_string(&path);
                        let batch = {
                            let mut buffered =
                                buffered.lock().expect("file index batch lock poisoned");
                            buffered.push(entry_from_path(&path_string, is_dir));
                            if buffered.len() >= UPSERT_BATCH {
                                std::mem::take(&mut *buffered)
                            } else {
                                Vec::new()
                            }
                        };
                        upsert_batch(store, &root, batch);

                        if is_dir {
                            subdirectories.push(path);
                        }
                    });
                    if !opened {
                        work.finish();
                        continue;
                    }

                    work.push(subdirectories);
                    work.finish();
                }
            });
        }
    });

    if let Some(error) = abort_error
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return Some(error);
    }

    let remaining = std::mem::take(&mut *buffered.lock().expect("file index batch lock poisoned"));
    upsert_batch(store, &root, remaining);

    if let Err(error) = store.mark_root(&root, true) {
        log::warn!("Unable to mark {root} covered in the file index: {error}");
    }
    None
}

/// Calls `visit` for every child of `directory` with its name and whether it
/// is a directory. Returns `false` when the directory itself could not be
/// opened; a child whose type cannot be read is skipped, as before.
///
/// Windows walks through the shared `FindFirstFileExW` primitive: the find
/// buffer already carries each child's attributes, so no `DirEntry` is built.
/// Linux walks `getdents64` + `d_type` through [`LinuxDirIter`], and filters
/// the ignored basenames before any path is built, so a skipped entry costs
/// one borrowed slice. Other platforms keep `std::fs::read_dir` streaming.
#[cfg(any(windows, not(target_os = "linux")))]
fn for_each_child(directory: &Path, mut visit: impl FnMut(PathBuf, bool)) -> bool {
    #[cfg(windows)]
    {
        let Ok(mut entries) = crate::fs::local::windows_find::FindEntries::open(directory) else {
            return false;
        };
        while let Some(entry) = entries.next_entry() {
            // `FileType::is_dir` is false for a name-surrogate reparse point,
            // whatever it points at — the crawl must not descend a link.
            visit(
                directory.join(entry.name()),
                entry.is_directory() && !entry.is_symlink(),
            );
        }
        true
    }

    #[cfg(all(not(windows), not(target_os = "linux")))]
    {
        let Ok(entries) = fs::read_dir(directory) else {
            return false;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            visit(entry.path(), file_type.is_dir());
        }
        true
    }
}

/// Linux's child walk: the shared `getdents64`/`d_type` iterator, with the
/// crawl's ignore rules applied to the bare name before the visitor sees it.
#[cfg(target_os = "linux")]
fn for_each_child(directory: &Path, mut visit: impl FnMut(&[u8], bool)) -> bool {
    let Ok(mut entries) = LinuxDirIter::open(directory) else {
        return false;
    };
    while let Some(record) = entries.next() {
        let entry = entries.entry(record);
        let name = entry.name();
        if crate::fs::local::is_always_ignored_name(name) {
            continue;
        }
        let is_dir = match entry.kind_hint() {
            Some(kind) => kind == crate::types::EntryKind::Directory,
            None => match entry.statx() {
                Ok(stat) => kind_of_mode(stat.stx_mode) == crate::types::EntryKind::Directory,
                Err(_) => continue,
            },
        };
        visit(name, is_dir);
    }
    true
}

/// Work-stealing-free directory queue for the crawl: directories popped in
/// LIFO order by whichever worker is free, and the walk is finished when no
/// worker is active and no directory is queued.
struct CrawlWork {
    queue: Mutex<CrawlQueue>,
    wake: Condvar,
}

struct CrawlQueue {
    directories: Vec<PathBuf>,
    active: usize,
    done: bool,
}

impl CrawlWork {
    fn new(root: PathBuf) -> Self {
        Self {
            queue: Mutex::new(CrawlQueue {
                directories: vec![root],
                active: 0,
                done: false,
            }),
            wake: Condvar::new(),
        }
    }

    fn next(&self) -> Option<PathBuf> {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            if queue.done {
                return None;
            }
            if let Some(directory) = queue.directories.pop() {
                queue.active += 1;
                return Some(directory);
            }
            if queue.active == 0 {
                queue.done = true;
                self.wake.notify_all();
                return None;
            }
            queue = self
                .wake
                .wait(queue)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn push(&self, directories: Vec<PathBuf>) {
        if directories.is_empty() {
            return;
        }
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        queue.directories.extend(directories);
        self.wake.notify_all();
    }

    fn finish(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        queue.active = queue.active.saturating_sub(1);
        if queue.active == 0 && queue.directories.is_empty() {
            queue.done = true;
        }
        self.wake.notify_all();
    }

    /// Drops queued work after the OS watch limit makes the crawl pointless.
    fn clear(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        queue.directories.clear();
        self.wake.notify_all();
    }
}

/// [`ALWAYS_IGNORED`] as a matcher for a walk rooted at `root`, or `None`
/// (logged) when the rules do not build. Without them the crawl simply
/// visits the dependency trees too — slow, not wrong.
fn crawl_overrides(root: &Path) -> Option<Override> {
    let mut overrides = OverrideBuilder::new(root);
    for pattern in ALWAYS_IGNORED {
        if let Err(error) = overrides.add(pattern) {
            log::warn!("Unable to register the crawl rule {pattern}: {error}");
            return None;
        }
    }

    match overrides.build() {
        Ok(overrides) => Some(overrides),
        Err(error) => {
            log::warn!("Unable to build the crawl's rules: {error}");
            None
        }
    }
}

/// Outcome of handling one watcher delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStatus {
    Healthy,
    /// The OS dropped events (e.g. `IN_Q_OVERFLOW`); rebuild watches and
    /// rescan from disk so deletions and new directories cannot drift.
    RescanNeeded,
    /// Watch limit reached (`MaxFilesWatch`); coverage is incomplete.
    Exhausted,
}

fn uncover_root(store: &Store, root: &str) {
    if let Err(error) = store.mark_root(root, false) {
        log::warn!("Unable to mark {root} uncovered in the file index: {error}");
    }
}

fn arm_backend(
    root_path: &Path,
) -> Result<
    (
        WatchBackend,
        std::sync::mpsc::Receiver<notify::Result<Event>>,
    ),
    notify::Error,
> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let handler = move |result| {
        // The send fails only when the reading end is gone, which cannot
        // happen while this watcher is alive; a dropped report is cheaper
        // than a panicking watcher thread.
        let _ = sender.send(result);
    };
    // The index only stores path/name/parent/kind. Content writes and
    // attribute changes cannot alter those, so Linux subscribes only to the
    // three event families that can: create, delete and rename. `notify`'s
    // default also asks the kernel for IN_OPEN/IN_CLOSE_WRITE, which would
    // turn every file open under an indexed root into a wasted wakeup.
    #[cfg(target_os = "linux")]
    let watcher = RecommendedWatcher::new(
        handler,
        Config::default().with_event_kinds(
            EventKindMask::CREATE | EventKindMask::REMOVE | EventKindMask::MODIFY_NAME,
        ),
    )?;
    #[cfg(not(target_os = "linux"))]
    let watcher = notify::recommended_watcher(handler)?;
    // The Linux tree is mounted by `crawl` as it visits directories, so this
    // does not walk the tree. The other platforms mount their recursive watch
    // here, which is a single call and no traversal.
    let backend = WatchBackend::new(watcher, root_path)?;
    Ok((backend, receiver))
}

/// Arms the watcher on `root`, performs the initial crawl, and applies
/// subsequent filesystem events. Returns `true` when `STARTED` may be cleared
/// (transient setup failure or channel disconnect) and `false` when the OS
/// watch limit was hit; [`start`] records that as a visible index failure so
/// repeated searches walk until the mount table changes or a retry clears it.
fn watch(store: &Store, root: &str) -> bool {
    let root_path = match dunce::canonicalize(root) {
        Ok(path) => path,
        Err(error) => {
            uncover_root(store, root);
            log::warn!("Unable to canonicalize {root} for the file index: {error}");
            return true;
        }
    };
    let root = path_to_string(&root_path);
    watch_loop(store, &root, &root_path, arm_backend)
}

fn watch_loop<F>(store: &Store, root: &str, root_path: &Path, mut arm: F) -> bool
where
    F: FnMut(
        &Path,
    ) -> Result<
        (
            WatchBackend,
            std::sync::mpsc::Receiver<notify::Result<Event>>,
        ),
        notify::Error,
    >,
{
    // The backend is created unarmed on Linux; `crawl` mounts each directory
    // immediately before reading it, so this thread blocks on the crawl and
    // every directory change is either in the snapshot or in the event queue.
    let (initial, mut receiver) = match arm(root_path) {
        Ok(armed) => armed,
        Err(error) => {
            uncover_root(store, root);
            log::warn!("Unable to watch {root} for index updates: {error}");
            return !matches!(error.kind, notify::ErrorKind::MaxFilesWatch);
        }
    };
    let armer = Mutex::new(initial);
    if let Some(error) = crawl(store, root, Some(&armer)) {
        // The partial index is unusable without complete watch coverage, and
        // leaving its rows behind would let a later crawl inherit stale names.
        let _ = store.forget_root(root);
        uncover_root(store, root);
        log::warn!("Unable to watch {root} for index updates: {error}");
        return false;
    }
    let mut backend = armer
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    loop {
        let mut rename_from = None;
        let mut rescan = false;

        for result in &receiver {
            // Drain whatever queued in the same wakeup, in arrival order, and
            // hand the whole burst to the backend so consecutive creates or
            // removes share one SQLite transaction.
            let mut events = Vec::with_capacity(COALESCE_LIMIT + 1);
            events.push(result);
            for _ in 0..COALESCE_LIMIT {
                match receiver.try_recv() {
                    Ok(result) => events.push(result),
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                }
            }
            let status = backend.handle_burst(store, root, events, &mut rename_from);

            match status {
                WatchStatus::Healthy => {
                    // A rename's two halves always arrive adjacently, so a `From` still
                    // pending once the burst is drained has no `To` coming: the move
                    // left the tree, and its row is dropped rather than left pointing
                    // at nothing.
                    flush_rename(store, root, &mut rename_from);
                }
                WatchStatus::RescanNeeded => {
                    rescan = true;
                    break;
                }
                WatchStatus::Exhausted => {
                    uncover_root(store, root);
                    return false;
                }
            }
        }

        if !rescan {
            // Watcher thread disconnected unexpectedly; do not claim coverage.
            uncover_root(store, root);
            return true;
        }

        // Drop the overflowed watcher before clearing stale entries and
        // re-arming so events during the rescan accumulate cleanly.
        drop(backend);
        drop(receiver);
        if let Err(error) = store.forget_root(root) {
            log::warn!("Unable to clear {root} before rescanning the file index: {error}");
            uncover_root(store, root);
        }
        match arm(root_path) {
            Ok((next_backend, next_receiver)) => {
                let next_armer = Mutex::new(next_backend);
                if let Some(error) = crawl(store, root, Some(&next_armer)) {
                    let _ = store.forget_root(root);
                    uncover_root(store, root);
                    log::warn!("Unable to re-arm watcher on {root} after overflow: {error}");
                    return false;
                }
                backend = next_armer
                    .into_inner()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                receiver = next_receiver;
            }
            Err(error) => {
                uncover_root(store, root);
                log::warn!("Unable to re-arm watcher on {root} after overflow: {error}");
                return !matches!(error.kind, notify::ErrorKind::MaxFilesWatch);
            }
        }
    }
}

/// The live watcher plus whatever it needs to keep the index's event feed
/// complete.
struct WatchBackend {
    /// Dropping this disarms the feed. Only the Linux arm reads it again, to
    /// mount a directory that arrived after the initial walk.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    watcher: notify::RecommendedWatcher,
    /// On Linux `RecursiveMode::Recursive` would mount an `inotify` watch on
    /// every directory including the crawl's ignored trees; the tree below
    /// mounts them itself, so the watcher stays non-recursive.
    #[cfg(target_os = "linux")]
    tree: LinuxWatchTree,
}

impl WatchBackend {
    /// A backend that owns the watcher but has not mounted the Linux tree yet.
    ///
    /// [`crawl`] mounts each directory immediately before reading it, so the
    /// initial walk is also the only walk. The other platforms have no tree to
    /// mount: their watcher is recursive and arms the root in one call.
    fn new(watcher: notify::RecommendedWatcher, root: &Path) -> notify::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self {
                watcher,
                tree: LinuxWatchTree {
                    watched: HashSet::new(),
                    overrides: crawl_overrides(root),
                },
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let mut watcher = watcher;
            watcher.watch(root, RecursiveMode::Recursive)?;
            Ok(Self { watcher })
        }
    }

    /// A fully mounted backend, for tests and callers that are not running the
    /// crawl. Production uses [`Self::new`] plus `crawl`.
    #[cfg(test)]
    fn arm(watcher: notify::RecommendedWatcher, root: &Path) -> notify::Result<Self> {
        let mut backend = Self::new(watcher, root)?;
        #[cfg(target_os = "linux")]
        backend.tree.mount(&mut backend.watcher, root)?;
        Ok(backend)
    }

    /// Mounts one directory the crawl is about to read.
    fn arm_directory(&mut self, directory: &Path) -> notify::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.tree.mount_one(&mut self.watcher, directory)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = directory;
            Ok(())
        }
    }

    /// One watcher report: an event, an overflow/rescan notice, or a watcher error.
    #[cfg(test)]
    fn handle(
        &mut self,
        store: &Store,
        root: &str,
        result: Result<Event, notify::Error>,
        rename_from: &mut Option<String>,
    ) -> WatchStatus {
        self.handle_burst(store, root, vec![result], rename_from)
    }

    /// Applies one drained watcher burst, batching the rows touched by its
    /// create/remove events into one store transaction each.
    ///
    /// Ordering is preserved against removes and renames: a pending upsert is
    /// flushed before such an event, and pending removes before an upsert, so
    /// a deferred create can never resurrect a row a later removal deleted.
    fn handle_burst(
        &mut self,
        store: &Store,
        root: &str,
        events: Vec<Result<Event, notify::Error>>,
        rename_from: &mut Option<String>,
    ) -> WatchStatus {
        let mut pending = PendingIndexChanges::default();
        for result in events {
            match result {
                Ok(event) => {
                    if event.need_rescan() {
                        log::warn!("The watcher on {root} reported an event overflow; rescanning");
                        pending.flush(store, root);
                        return WatchStatus::RescanNeeded;
                    }
                    #[cfg(target_os = "linux")]
                    if let Err(error) = self.tree.follow(&mut self.watcher, &event) {
                        if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) {
                            log::warn!("The watcher on {root} hit the OS watch limit: {error}");
                            pending.flush(store, root);
                            return WatchStatus::Exhausted;
                        }
                    }
                    apply_event_into(store, root, event, rename_from, &mut pending);
                }
                Err(error) => {
                    log::warn!("The watcher on {root} reported: {error}");
                    if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) {
                        pending.flush(store, root);
                        return WatchStatus::Exhausted;
                    }
                }
            }
        }
        pending.flush(store, root);
        WatchStatus::Healthy
    }
}

/// The directory tree the Linux watcher keeps mounted, one non-recursive
/// `inotify` watch per non-ignored directory.
///
/// The set also keeps us from re-walking a directory whose watch is already
/// installed when notify re-delivers the two halves of a rename.
#[cfg(target_os = "linux")]
struct LinuxWatchTree {
    watched: HashSet<PathBuf>,
    overrides: Option<Override>,
}

#[cfg(target_os = "linux")]
impl LinuxWatchTree {
    /// Watches `target` and every non-ignored directory under it. A failure
    /// above the watch limit stops the walk: the rest of the tree would fail
    /// the same way, and one warning is more useful than thousands.
    fn mount(
        &mut self,
        watcher: &mut notify::RecommendedWatcher,
        target: &Path,
    ) -> notify::Result<()> {
        if self.watched.contains(target) {
            return Ok(());
        }

        for directory in directories_to_watch(target, self.overrides.as_ref()) {
            if let Err(error) = self.mount_one(watcher, &directory)
                && matches!(error.kind, notify::ErrorKind::MaxFilesWatch)
            {
                return Err(error);
            }
        }

        Ok(())
    }

    /// Mounts one directory and records it in the watch set.
    fn mount_one(
        &mut self,
        watcher: &mut notify::RecommendedWatcher,
        directory: &Path,
    ) -> notify::Result<()> {
        if !self.watched.insert(directory.to_owned()) {
            return Ok(());
        }
        if let Err(error) = watcher.watch(directory, RecursiveMode::NonRecursive) {
            self.watched.remove(directory);
            log::warn!(
                "Unable to watch {} for index updates: {error}",
                directory.display()
            );
            return Err(error);
        }
        Ok(())
    }

    /// Keeps the watch set aligned with a change that can add or remove a
    /// directory subtree. Runs before the event reaches the store, so a
    /// directory that arrived is watched before its next change is reported.
    fn follow(
        &mut self,
        watcher: &mut notify::RecommendedWatcher,
        event: &Event,
    ) -> notify::Result<()> {
        match &event.kind {
            EventKind::Create(CreateKind::Folder) => {
                for path in &event.paths {
                    self.mount_if_directory(watcher, path)?;
                }
            }
            EventKind::Remove(_) => {
                for path in &event.paths {
                    self.forget_subtree(path);
                }
            }
            EventKind::Modify(ModifyKind::Name(mode)) => match mode {
                RenameMode::From => {
                    for path in &event.paths {
                        self.forget_subtree(path);
                    }
                }
                RenameMode::To => {
                    for path in &event.paths {
                        self.mount_if_directory(watcher, path)?;
                    }
                }
                RenameMode::Both => {
                    if let Some(from) = event.paths.first() {
                        self.forget_subtree(from);
                    }
                    if let Some(to) = event.paths.get(1) {
                        self.mount_if_directory(watcher, to)?;
                    }
                }
                // No platform that reaches this module emits these for a
                // rename, but a path is still a path: mount it if it is a
                // directory now, forget a subtree that is gone.
                RenameMode::Any | RenameMode::Other => {
                    for path in &event.paths {
                        match fs::symlink_metadata(path) {
                            Ok(metadata) if metadata.is_dir() => {
                                self.mount_if_directory(watcher, path)?;
                            }
                            Ok(_) => {}
                            Err(_) => self.forget_subtree(path),
                        }
                    }
                }
            },
            _ => {}
        }
        Ok(())
    }

    fn mount_if_directory(
        &mut self,
        watcher: &mut notify::RecommendedWatcher,
        path: &Path,
    ) -> notify::Result<()> {
        if self.is_ignored(path) {
            return Ok(());
        }
        let is_directory = fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir());
        if !is_directory {
            return Ok(());
        }
        self.mount(watcher, path)
    }

    fn forget_subtree(&mut self, path: &Path) {
        self.watched.retain(|watched| !watched.starts_with(path));
    }

    fn is_ignored(&self, path: &Path) -> bool {
        self.overrides
            .as_ref()
            .is_some_and(|overrides| overrides.matched(path, true).is_ignore())
    }
}

/// The directories to mount for `target`: `target` itself and every directory
/// under it the crawl would have visited. The overrides are the same
/// [`ALWAYS_IGNORED`] rules the crawl uses, so a `.git` or `node_modules`
/// subtree costs no `inotify` watches at all.
#[cfg(target_os = "linux")]
fn directories_to_watch(target: &Path, overrides: Option<&Override>) -> Vec<PathBuf> {
    let mut builder = WalkBuilder::new(target);
    builder.standard_filters(false).follow_links(false);
    if let Some(overrides) = overrides {
        builder.overrides(overrides.clone());
    }

    let mut directories = Vec::new();
    for entry in builder.build() {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_some_and(|kind| kind.is_dir()) {
            directories.push(entry.into_path());
        }
    }

    // `ignore` may filter the walk's root through an override; watching it is
    // what makes the first level's events arrive, so it is always in.
    if !directories.iter().any(|directory| directory == target) {
        directories.insert(0, target.to_owned());
    }

    directories
}

/// Applies one event to the index, committing its batch immediately.
fn apply_event(store: &Store, root: &str, event: Event, rename_from: &mut Option<String>) {
    let mut pending = PendingIndexChanges::default();
    apply_event_into(store, root, event, rename_from, &mut pending);
    pending.flush(store, root);
}

/// Pending store work for one burst of watcher events.
#[derive(Default)]
struct PendingIndexChanges {
    entries: Vec<Entry>,
    removals: Vec<String>,
}

impl PendingIndexChanges {
    fn flush(&mut self, store: &Store, root: &str) {
        if !self.entries.is_empty() {
            upsert_batch(store, root, std::mem::take(&mut self.entries));
        }
        if !self.removals.is_empty() {
            let removals = std::mem::take(&mut self.removals);
            remove_paths(store, root, &removals);
        }
    }

    fn upsert(&mut self, store: &Store, root: &str, path: &Path) {
        if !self.removals.is_empty() {
            let removals = std::mem::take(&mut self.removals);
            remove_paths(store, root, &removals);
        }
        if let Some(entry) = entry_for_path(root, path) {
            self.entries.push(entry);
        }
    }

    fn remove(&mut self, store: &Store, root: &str, path: String) {
        if !self.entries.is_empty() {
            upsert_batch(store, root, std::mem::take(&mut self.entries));
        }
        self.removals.push(path);
    }
}

/// Applies one event to the index.
///
/// A rename arrives as two halves — `From`, then `To` — and only the pair
/// means "moved within the tree": [`Store::rename`] re-paths the moved row
/// *and* its descendants, which is why the halves are paired rather than
/// each translated on its own. A `From` that no `To` follows (this burst's
/// drain, then [`flush_rename`]) left the tree; a lone `To` is an arrival
/// into it. Reads (`Access`) change no path and index nothing.
fn apply_event_into(
    store: &Store,
    root: &str,
    event: Event,
    rename_from: &mut Option<String>,
    pending: &mut PendingIndexChanges,
) {
    match event.kind {
        EventKind::Create(_) => {
            for path in &event.paths {
                pending.upsert(store, root, path);
            }
        }
        EventKind::Remove(_) => {
            for path in &event.paths {
                let path = path_to_string(path);
                if path != root {
                    pending.remove(store, root, path);
                }
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            if let Some(from) = event.paths.first() {
                *rename_from = Some(path_to_string(from));
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => match rename_from.take() {
            Some(from) => {
                if let Some(to) = event.paths.first() {
                    pending.flush(store, root);
                    rename_path(store, root, &from, &path_to_string(to));
                }
            }
            None => {
                for path in &event.paths {
                    pending.upsert(store, root, path);
                }
            }
        },
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            if let (Some(from), Some(to)) = (event.paths.first(), event.paths.get(1)) {
                pending.flush(store, root);
                rename_path(store, root, &path_to_string(from), &path_to_string(to));
            }
        }
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => {
            // Content writes and attribute changes do not alter any field the
            // index stores. On Linux the watcher mask already excludes them;
            // other backends keep indexing them in case their event kinds are
            // the only notice of a file that appeared.
            #[cfg(not(target_os = "linux"))]
            for path in &event.paths {
                pending.upsert(store, root, path);
            }
        }
        EventKind::Modify(_) => {
            for path in &event.paths {
                pending.upsert(store, root, path);
            }
        }
        _ => {}
    }
}

/// Resolves a pending rename `From` that nothing followed.
fn flush_rename(store: &Store, root: &str, rename_from: &mut Option<String>) {
    if let Some(from) = rename_from.take() {
        // The watched root itself is the orchestrator's row, never an
        // entry; a `From` naming it is noise, not a move.
        if from != root {
            remove_paths(store, root, &[from]);
        }
    }
}

/// Builds the row for `path` as it is right now — the stat decides
/// directory-ness, so a create and a modify of the same path need no
/// distinction here.
fn entry_for_path(root: &str, path: &Path) -> Option<Entry> {
    let path = path_to_string(path);
    if path == root {
        return None;
    }
    match fs::symlink_metadata(&path) {
        Ok(metadata) => Some(entry_from_path(&path, metadata.is_dir())),
        Err(error) => {
            // A create/modify reported for a path that will not stat was
            // outrun by its own deletion; the removal event is behind it.
            log::warn!("Unable to stat {path} for the file index: {error}");
            None
        }
    }
}

/// Drops each path's subtree from the index, logged on failure.
///
/// A removal the OS reports names the directory, not its children, so the
/// delete has to be by subtree: [`Store::forget_root`] is the store's one
/// primitive that drops everything under a path — and its flag half is a
/// no-op for a path that is not an indexed root. For a file, whose subtree
/// is its own row, this is the exact-path delete the contract's `remove`
/// case asks for.
fn remove_paths(store: &Store, root: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    if let Err(error) = store.forget_paths(paths) {
        log::warn!("Unable to drop paths from the file index under {root}: {error}");
    }
}

/// Re-paths `from`'s subtree to `to`, logged on failure.
fn rename_path(store: &Store, root: &str, from: &str, to: &str) {
    if from == root || to == root {
        return;
    }
    if let Err(error) = store.rename(from, to) {
        log::warn!("Unable to move {from} to {to} in the file index: {error}");
    }
}

/// Commits one batch of rows, logged on failure — a crawl's later batches
/// and the next crawl both cover what one failure loses.
fn upsert_batch(store: &Store, root: &str, batch: Vec<Entry>) {
    if batch.is_empty() {
        return;
    }
    if let Err(error) = store.upsert(&batch) {
        log::warn!("Unable to index a batch under {root}: {error}");
    }
}

/// Builds a row from components the walk already has in hand, so the crawl
/// does not split a path it just joined.
#[cfg(target_os = "linux")]
fn entry_from_parts(path: String, name: String, parent: String, is_dir: bool) -> Entry {
    Entry {
        path,
        name,
        parent,
        is_dir,
        // A directory walk cannot see file reference numbers; the USN path
        // supplies those on the volumes it covers.
        frn: None,
    }
}

/// Joins a child's name onto its directory's text without building a `Path`.
#[cfg(target_os = "linux")]
fn join_child_path(parent: &str, name: &str) -> String {
    let mut path = String::with_capacity(parent.len() + 1 + name.len());
    path.push_str(parent);
    if !parent.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
    path
}

/// The row for `path`, whose kind the caller has already established.
///
/// `name` and `parent` are derived here rather than trusted, so the crawl
/// and the watcher — the only two producers of rows — cannot disagree.
/// The derivation matches the store's own splitting convention
/// (`split_last`): the separator belongs to a volume-root parent, so
/// `C:\Users` sits in `C:\`, and a volume root itself (`C:\`, `/`) has
/// no parent — a row the feeder never produces, since roots are `roots`.
fn entry_from_path(path: &str, is_dir: bool) -> Entry {
    Entry {
        path: path.to_owned(),
        name: display_name_from_path(path),
        parent: parent_of(path),
        is_dir,
        // A directory walk cannot see file reference numbers; the USN path
        // supplies those on the volumes it covers.
        frn: None,
    }
}

/// The directory containing `path`, or `""` when `path` is itself a volume
/// root (`C:\`, `/`).
///
/// Mirrors the store's `split_last`: the separator belongs to a volume-root
/// parent (`C:\Users` lives in `C:\`, `/home` lives in `/`) and to no other.
fn parent_of(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(index) => {
            let before = &trimmed[..index];
            if before.is_empty() || (cfg!(windows) && before.len() == 2 && before.ends_with(':')) {
                trimmed[..index + 1].to_owned()
            } else {
                before.to_owned()
            }
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, apply_event, crawl, entry_from_path, flush_rename, parent_of};
    use crate::types::path_to_string;
    use notify::Event;
    use notify::event::{CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};
    use std::fs;
    use std::path::Path;

    /// `kind` + one path, the shape every single-path event arrives in.
    fn event(kind: EventKind, path: &Path) -> Event {
        Event::new(kind).add_path(path.to_path_buf())
    }

    #[test]
    fn parent_of_derives_the_containing_directory() {
        assert_eq!(parent_of("C:\\Users\\ada"), "C:\\Users");
        assert_eq!(parent_of("C:\\Users\\ada\\notes.txt"), "C:\\Users\\ada");
        assert_eq!(parent_of("/home/ada"), "/home");
        assert_eq!(parent_of("/home/ada/notes.txt"), "/home/ada");
        // The separator belongs to a volume-root parent only.
        #[cfg(windows)]
        assert_eq!(parent_of("C:\\Users"), "C:\\");
        assert_eq!(parent_of("/home"), "/");
        // A trailing separator is folded away before the split: the path
        // still denotes the directory, so its parent sits one level up.
        assert_eq!(parent_of("C:\\Users\\ada\\"), "C:\\Users");
        assert_eq!(parent_of("/home/ada/"), "/home");
        // A volume root has no containing directory.
        assert_eq!(parent_of("C:\\"), "");
        assert_eq!(parent_of("/"), "");
    }

    #[test]
    fn entry_from_path_derives_name_and_parent() {
        let entry = entry_from_path("C:\\Users\\ada\\notes.txt", false);
        assert_eq!(
            entry,
            Entry {
                path: "C:\\Users\\ada\\notes.txt".to_owned(),
                name: "notes.txt".to_owned(),
                parent: "C:\\Users\\ada".to_owned(),
                is_dir: false,
                frn: None,
            }
        );

        let entry = entry_from_path("/home/ada", true);
        assert_eq!(entry.name, "ada");
        assert_eq!(entry.parent, "/home");
        assert!(entry.is_dir);
    }

    /// The enumeration the crawl now uses against the `read_dir` walk it
    /// replaced: same tree, same entries, counted once each.
    ///
    /// ```bash
    /// DAE_CRAWL_BENCH=K:/dae-bench/deep \
    ///   cargo test -p dae-core --lib -- --ignored --nocapture reports_the_cost_of_enumerating_children
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "prints the read_dir vs find-walk enumeration cost for DAE_CRAWL_BENCH"]
    fn reports_the_cost_of_enumerating_children() {
        use std::path::PathBuf;
        use std::time::Instant;

        fn count_find(directory: &Path, count: &mut u64) {
            super::for_each_child(directory, |path, is_dir| {
                *count += 1;
                if is_dir {
                    count_find(&path, count);
                }
            });
        }

        fn count_std(directory: &Path, count: &mut u64) {
            let Ok(entries) = fs::read_dir(directory) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                // The crawl builds a path for every entry; the comparison must
                // pay the same cost on both sides.
                let path = entry.path();
                *count += 1;
                if file_type.is_dir() {
                    count_std(&path, count);
                }
            }
        }

        let Some(root) = std::env::var_os("DAE_CRAWL_BENCH") else {
            panic!("set DAE_CRAWL_BENCH to a directory to measure");
        };
        let root = PathBuf::from(root);

        let find = || {
            let mut count = 0u64;
            let started = Instant::now();
            count_find(&root, &mut count);
            (started.elapsed(), count)
        };
        let std_walk = || {
            let mut count = 0u64;
            let started = Instant::now();
            count_std(&root, &mut count);
            (started.elapsed(), count)
        };

        let (_, expected) = find();
        for _ in 0..2 {
            assert_eq!(find().1, expected);
            assert_eq!(std_walk().1, expected);
        }
        let mut find_samples = Vec::new();
        let mut std_samples = Vec::new();
        for _ in 0..5 {
            find_samples.push(find().0);
            std_samples.push(std_walk().0);
        }
        find_samples.sort_unstable();
        std_samples.sort_unstable();
        println!(
            "{}: {} entries, find {:?}, read_dir {:?}",
            root.display(),
            expected,
            find_samples[2],
            std_samples[2]
        );
    }

    /// The end-to-end crawl over a real tree, into a temporary index.
    ///
    /// ```bash
    /// DAE_CRAWL_BENCH=K:/dae-bench/deep \
    ///   cargo test -p dae-core --lib -- --ignored --nocapture reports_the_cost_of_crawling_a_tree
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "crawls DAE_CRAWL_BENCH into a temporary index and prints the cost"]
    fn reports_the_cost_of_crawling_a_tree() {
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_CRAWL_BENCH") else {
            panic!("set DAE_CRAWL_BENCH to a directory to measure");
        };
        let root_path = dunce::canonicalize(&root).expect("canonicalize the benchmark root");
        let root = path_to_string(&root_path);

        let db = tempfile::tempdir().expect("create the db dir");
        let store = super::Store::open(db.path()).expect("open the store");

        let started = Instant::now();
        let aborted = crawl(&store, &root, None);
        let elapsed = started.elapsed();
        assert!(aborted.is_none(), "the crawl aborted: {aborted:?}");
        assert!(store.covered_roots().contains(&root));

        println!("crawl {root}: {elapsed:?}");
    }

    /// The non-elevated fallback for a ReFS volume without a readable USN
    /// journal: the feeder's parallel crawl over a real ReFS subtree. No
    /// elevation is involved; `FindFirstFileExW` reads the tree and the root
    /// is marked covered like any other feeder run.
    ///
    /// ```text
    /// DAE_USN_TEST_ROOT=K:\\ cargo test -p dae-core feeder_crawl_indexes_a_real_refs_subtree -- --ignored --nocapture
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "requires DAE_USN_TEST_ROOT pointing at a directory on a ReFS volume"]
    fn feeder_crawl_indexes_a_real_refs_subtree() {
        use std::time::{Instant, SystemTime, UNIX_EPOCH};

        let Some(root) = std::env::var_os("DAE_USN_TEST_ROOT") else {
            eprintln!("DAE_USN_TEST_ROOT is not set; skipping");
            return;
        };
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let tree = std::path::PathBuf::from(root)
            .join(format!("dae-feeder-refs-{}-{stamp}", std::process::id()));
        let sub = tree.join("sub");
        fs::create_dir_all(&sub).expect("create probe directory");
        let probe = sub.join("probe.txt");
        fs::write(&probe, b"probe").expect("write probe file");

        let root_path = dunce::canonicalize(&tree).expect("canonicalize the ReFS probe tree");
        let root = path_to_string(&root_path);
        let db = tempfile::tempdir().expect("create the db dir");
        let store = super::Store::open(db.path()).expect("open the store");
        let started = Instant::now();
        assert!(
            crawl(&store, &root, None).is_none(),
            "the feeder crawl aborted"
        );
        eprintln!("ReFS feeder crawl: {root} in {:?}", started.elapsed());
        assert!(store.covered_roots().contains(&root));
        assert_eq!(
            store.query("probe.txt", std::slice::from_ref(&root), 10),
            vec![path_to_string(&root_path.join("sub").join("probe.txt"))]
        );

        fs::remove_dir_all(&tree).expect("remove probe tree");
    }

    #[test]
    fn crawl_populates_entries_and_marks_the_root_covered() {
        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        fs::write(root_path.join("readme.md"), b"").expect("write readme.md");
        fs::create_dir(root_path.join("sub")).expect("create sub");
        fs::write(root_path.join("sub").join("note.txt"), b"").expect("write note.txt");
        fs::create_dir(root_path.join("node_modules")).expect("create node_modules");
        fs::write(root_path.join("node_modules").join("dep.js"), b"")
            .expect("write node_modules/dep.js");

        let store = super::Store::open(db.path()).expect("open the store");
        let reader = store.clone();
        crawl(&store, &root, None);

        let note = path_to_string(&root_path.join("sub").join("note.txt"));
        assert_eq!(reader.query("note", &[root.clone()], 10), vec![note]);
        assert_eq!(reader.query("readme", &[root.clone()], 10).len(), 1);
        assert_eq!(reader.query("sub", &[root.clone()], 10).len(), 1);
        // Skipped by the walk, exactly as a name search would skip it.
        assert!(reader.query("dep", &[root.clone()], 10).is_empty());
        // The crawl's whole point: the root is now usable without a walk.
        assert!(reader.covered_roots().contains(&root));
    }

    /// The crawl is the only walk now: every directory it reads is watched
    /// first, and the ignored trees are neither read nor watched. If the old
    /// pre-walk were still running, the watch set would be the same — what
    /// this pins is that `crawl` itself populated it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_crawl_mounts_watches_as_it_walks() {
        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        fs::create_dir_all(root_path.join("keep/nested")).expect("create kept directories");
        fs::create_dir_all(root_path.join(".git/objects")).expect("create ignored .git");
        fs::create_dir_all(root_path.join("node_modules/deep")).expect("create ignored modules");
        fs::write(root_path.join("keep/nested/note.txt"), b"x").expect("write a kept file");
        fs::write(root_path.join("node_modules/deep/dep.js"), b"x").expect("write an ignored file");

        let store = super::Store::open(db.path()).expect("open the store");
        let watcher = notify::recommended_watcher(|_| {}).expect("create a watcher");
        let armer = std::sync::Mutex::new(
            super::WatchBackend::new(watcher, &root_path).expect("prepare the backend"),
        );

        assert!(super::crawl(&store, &root, Some(&armer)).is_none());
        let backend = armer
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        assert!(backend.tree.watched.contains(&root_path));
        assert!(backend.tree.watched.contains(&root_path.join("keep")));
        assert!(
            backend
                .tree
                .watched
                .contains(&root_path.join("keep/nested"))
        );
        assert!(
            !backend
                .tree
                .watched
                .iter()
                .any(|path| path.starts_with(root_path.join(".git")))
        );
        assert!(
            !backend
                .tree
                .watched
                .iter()
                .any(|path| path.starts_with(root_path.join("node_modules")))
        );

        assert_eq!(store.query("note", &[root.clone()], 10).len(), 1);
        assert!(store.query("dep", &[root], 10).is_empty());
    }

    #[test]
    fn watcher_events_upsert_remove_and_rename() {
        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        fs::create_dir_all(root_path.join("dir")).expect("create dir");
        fs::write(root_path.join("dir").join("file.txt"), b"").expect("write dir/file.txt");

        let store = super::Store::open(db.path()).expect("open the store");
        crawl(&store, &root, None);

        let mut rename_from = None;

        // Create: a new file lands, with the components derived from its path.
        let created = root_path.join("new.txt");
        fs::write(&created, b"").expect("write new.txt");
        apply_event(
            &store,
            &root,
            event(EventKind::Create(CreateKind::Any), &created),
            &mut rename_from,
        );
        assert_eq!(
            store.query("new", &[root.clone()], 10),
            vec![path_to_string(&created)]
        );

        // Remove: the row goes with the file.
        fs::remove_file(&created).expect("remove new.txt");
        apply_event(
            &store,
            &root,
            event(EventKind::Remove(RemoveKind::Any), &created),
            &mut rename_from,
        );
        assert!(store.query("new", &[root.clone()], 10).is_empty());

        // Modify: a file the crawl never saw is indexed on first sight.
        let modified = root_path.join("modded.txt");
        fs::write(&modified, b"").expect("write modded.txt");
        apply_event(
            &store,
            &root,
            event(EventKind::Modify(ModifyKind::Any), &modified),
            &mut rename_from,
        );
        assert_eq!(
            store.query("modded", &[root.clone()], 10),
            vec![path_to_string(&modified)]
        );

        // Rename: the From/To pair re-paths the subtree, not just its root.
        let from = root_path.join("dir");
        let to = root_path.join("renamed");
        fs::rename(&from, &to).expect("rename dir");
        apply_event(
            &store,
            &root,
            event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &from),
            &mut rename_from,
        );
        apply_event(
            &store,
            &root,
            event(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &to),
            &mut rename_from,
        );
        let moved = path_to_string(&to.join("file.txt"));
        assert_eq!(store.query("file", &[root.clone()], 10), vec![moved]);
        assert_eq!(store.query("renamed", &[root.clone()], 10).len(), 1);
        assert!(store.query("dir", &[root.clone()], 10).is_empty());

        // A From that no To follows left the tree: its rows are dropped.
        apply_event(
            &store,
            &root,
            event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &to),
            &mut rename_from,
        );
        flush_rename(&store, &root, &mut rename_from);
        assert!(store.query("file", &[root.clone()], 10).is_empty());
        assert!(store.query("renamed", &[root.clone()], 10).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_index_watcher_ignores_file_accesses_and_content_writes() {
        use std::io::Read;
        use std::time::{Duration, Instant};

        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let existing = root_path.join("existing.txt");
        fs::write(&existing, b"hello").expect("write existing file");

        let (mut backend, receiver) =
            super::arm_backend(&root_path).expect("create the production watcher");
        backend
            .tree
            .mount(&mut backend.watcher, &root_path)
            .expect("mount the root directory");

        for _ in 0..50 {
            let mut file = std::fs::File::open(&existing).expect("open existing file");
            let mut byte = [0u8; 1];
            file.read_exact(&mut byte).expect("read existing file");
        }
        for _ in 0..20 {
            fs::write(&existing, b"updated contents").expect("write existing file");
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            receiver.try_recv().is_err(),
            "file opens and content writes must not reach the index watcher"
        );

        // The mask still has to let path changes through.
        let created = root_path.join("created.txt");
        fs::write(&created, b"").expect("create a file");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_create = false;
        while Instant::now() < deadline {
            match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(event)) if event.paths.iter().any(|path| path == &created) => {
                    saw_create = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert!(saw_create, "a create event must still be delivered");
    }

    #[test]
    fn a_batch_preserves_order_across_creates_removes_and_renames() {
        use super::{WatchBackend, WatchStatus};

        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);
        fs::create_dir_all(root_path.join("dir")).expect("create directory");
        let moved_file = root_path.join("dir").join("inside.txt");
        fs::write(&moved_file, b"").expect("write file");
        let keep = root_path.join("keep.txt");
        fs::write(&keep, b"").expect("write keep file");

        let store = super::Store::open(db.path()).expect("open the store");
        crawl(&store, &root, None);
        assert!(
            !store
                .query("inside", std::slice::from_ref(&root), 10)
                .is_empty()
        );

        let mut backend =
            WatchBackend::new(notify::recommended_watcher(|_| {}).unwrap(), &root_path)
                .expect("create the backend");
        let mut rename_from = None;

        // Create then remove the same path in one burst: the row must not
        // survive the deferred upsert.
        let transient = root_path.join("transient.txt");
        fs::write(&transient, b"").expect("write transient file");
        let status = backend.handle_burst(
            &store,
            &root,
            vec![
                Ok(event(EventKind::Create(CreateKind::Any), &transient)),
                Ok(event(EventKind::Remove(RemoveKind::Any), &transient)),
            ],
            &mut rename_from,
        );
        assert_eq!(status, WatchStatus::Healthy);
        assert!(
            store
                .query("transient", std::slice::from_ref(&root), 10)
                .is_empty()
        );

        // Remove then create the same path in one burst: the final row exists.
        fs::remove_file(&transient).expect("remove transient file");
        fs::write(&transient, b"").expect("recreate transient file");
        let status = backend.handle_burst(
            &store,
            &root,
            vec![
                Ok(event(EventKind::Remove(RemoveKind::Any), &transient)),
                Ok(event(EventKind::Create(CreateKind::Any), &transient)),
            ],
            &mut rename_from,
        );
        assert_eq!(status, WatchStatus::Healthy);
        assert_eq!(
            store.query("transient", std::slice::from_ref(&root), 10),
            vec![path_to_string(&transient)]
        );

        // A pending create before a rename flushes before the move, and the
        // From/To pair re-paths the existing subtree.
        let from = root_path.join("dir");
        let to = root_path.join("moved");
        fs::rename(&from, &to).expect("rename directory");
        let new_file = root_path.join("keep-created.txt");
        fs::write(&new_file, b"").expect("write new file");
        let status = backend.handle_burst(
            &store,
            &root,
            vec![
                Ok(event(EventKind::Create(CreateKind::Any), &new_file)),
                Ok(event(
                    EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                    &from,
                )),
                Ok(event(
                    EventKind::Modify(ModifyKind::Name(RenameMode::To)),
                    &to,
                )),
            ],
            &mut rename_from,
        );
        assert_eq!(status, WatchStatus::Healthy);
        assert_eq!(
            store.query("keep-created", std::slice::from_ref(&root), 10),
            vec![path_to_string(&new_file)]
        );
        assert_eq!(
            store.query("inside", std::slice::from_ref(&root), 10),
            vec![path_to_string(&to.join("inside.txt"))]
        );
        assert_eq!(
            store.query("moved", std::slice::from_ref(&root), 10).len(),
            1
        );
    }

    /// Measures the per-event transaction cost the round 4 batching removes.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture \
    ///   reports_event_batch_apply_cost
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints per-event vs batched index apply cost"]
    fn reports_event_batch_apply_cost() {
        use super::{WatchBackend, WatchStatus};
        use std::path::PathBuf;
        use std::time::Instant;

        const N: usize = 2_000;
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);
        let files: Vec<PathBuf> = (0..N)
            .map(|index| {
                let path = root_path.join(format!("file-{index:05}.txt"));
                fs::write(&path, b"x").expect("write fixture file");
                path
            })
            .collect();
        let create_events: Vec<Event> = files
            .iter()
            .map(|path| event(EventKind::Create(CreateKind::Any), path))
            .collect();
        let paths: Vec<String> = files.iter().map(|path| path_to_string(path)).collect();

        let mut create_single = Vec::new();
        let mut create_batch = Vec::new();
        let mut remove_single = Vec::new();
        let mut remove_batch = Vec::new();

        for round in 0..3 {
            let db_single = tempfile::tempdir().expect("create the single db dir");
            let db_batch = tempfile::tempdir().expect("create the batch db dir");
            let store_single = super::Store::open(db_single.path()).expect("open single store");
            let store_batch = super::Store::open(db_batch.path()).expect("open batch store");
            let mut backend =
                WatchBackend::new(notify::recommended_watcher(|_| {}).unwrap(), &root_path)
                    .expect("create the backend");

            let run_create_single = || {
                let started = Instant::now();
                for event in &create_events {
                    let mut rename_from = None;
                    apply_event(&store_single, &root, event.clone(), &mut rename_from);
                }
                started.elapsed()
            };
            let mut run_create_batch = || {
                let mut rename_from = None;
                let started = Instant::now();
                assert_eq!(
                    backend.handle_burst(
                        &store_batch,
                        &root,
                        create_events.iter().cloned().map(Ok).collect(),
                        &mut rename_from,
                    ),
                    WatchStatus::Healthy
                );
                started.elapsed()
            };
            let run_remove_single = || {
                let started = Instant::now();
                for path in &paths {
                    store_single.forget_root(path).expect("forget single path");
                }
                started.elapsed()
            };
            let run_remove_batch = || {
                let started = Instant::now();
                super::remove_paths(&store_batch, &root, &paths);
                started.elapsed()
            };

            if round % 2 == 0 {
                create_single.push(run_create_single());
                create_batch.push(run_create_batch());
                remove_single.push(run_remove_single());
                remove_batch.push(run_remove_batch());
            } else {
                create_batch.push(run_create_batch());
                create_single.push(run_create_single());
                remove_batch.push(run_remove_batch());
                remove_single.push(run_remove_single());
            }
        }
        let median = |mut samples: Vec<std::time::Duration>| {
            samples.sort_unstable();
            samples[samples.len() / 2]
        };
        let (cs, cb) = (median(create_single), median(create_batch));
        let (rs, rb) = (median(remove_single), median(remove_batch));
        println!(
            "events={N} create: per_event={cs:?} batched={cb:?} speedup={:.1}x",
            cs.as_secs_f64() / cb.as_secs_f64()
        );
        println!(
            "events={N} remove: per_event={rs:?} batched={rb:?} speedup={:.1}x",
            rs.as_secs_f64() / rb.as_secs_f64()
        );
    }

    /// A directory created after the watcher armed must be mounted, or every
    /// later change inside it would be invisible until the next crawl. The
    /// file write is the proof: it can only arrive through the new watch.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_watch_tree_mounts_a_new_directory_and_its_events() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        let store = super::Store::open(db.path()).expect("open the store");
        crawl(&store, &root, None);

        let (sender, receiver) = mpsc::channel();
        let watcher = notify::recommended_watcher(move |result| {
            let _ = sender.send(result);
        })
        .expect("create a watcher");
        let mut backend = super::WatchBackend::arm(watcher, &root_path).expect("arm the watcher");
        let mut rename_from = None;

        let new_dir = root_path.join("fresh");
        fs::create_dir(&new_dir).expect("create a directory after arming");

        let deadline = Instant::now() + Duration::from_secs(5);
        while !backend.tree.watched.contains(&new_dir) {
            let result = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a watcher report for the new directory");
            backend.handle(&store, &root, result, &mut rename_from);
        }
        assert_eq!(
            store.query("fresh", &[root.clone()], 10),
            vec![path_to_string(&new_dir)]
        );

        let file = new_dir.join("inside.txt");
        fs::write(&file, b"").expect("write inside the new directory");

        let deadline = Instant::now() + Duration::from_secs(5);
        while store.query("inside", &[root.clone()], 10).is_empty() {
            let result = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a watcher report from the new directory's watch");
            backend.handle(&store, &root, result, &mut rename_from);
        }
        assert_eq!(
            store.query("inside", &[root.clone()], 10),
            vec![path_to_string(&file)]
        );

        // A rename makes notify drop the old subtree's watches; the new path
        // must be mounted again, or the moved directory goes stale.
        let renamed = root_path.join("renamed");
        fs::rename(&new_dir, &renamed).expect("rename the watched directory");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !backend.tree.watched.contains(&renamed) {
            let result = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a watcher report for the rename");
            backend.handle(&store, &root, result, &mut rename_from);
        }
        assert_eq!(
            store.query("inside", &[root.clone()], 10),
            vec![path_to_string(&renamed.join("inside.txt"))],
            "the store re-paths the subtree the rename moved"
        );

        let after_rename = renamed.join("after-rename.txt");
        fs::write(&after_rename, b"").expect("write after the rename");
        let deadline = Instant::now() + Duration::from_secs(5);
        while store.query("after-rename", &[root.clone()], 10).is_empty() {
            let result = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("a watcher report from the re-mounted directory");
            backend.handle(&store, &root, result, &mut rename_from);
        }
    }

    /// The point of the Linux watch tree: ignored subtrees get no `inotify`
    /// watch. The fixture gives each ignored name a nested tree and asserts
    /// the planned set is exactly the root plus the normal directories.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_watch_tree_skips_the_crawl_ignores() {
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");

        for directory in ["keep", "keep/nested"] {
            fs::create_dir_all(root_path.join(directory)).expect("create a kept directory");
        }
        for ignored in [".git/objects", "node_modules/deep/dep", "target/debug"] {
            fs::create_dir_all(root_path.join(ignored)).expect("create an ignored directory");
        }

        let overrides = super::crawl_overrides(&root_path);
        let watched = super::directories_to_watch(&root_path, overrides.as_ref());

        assert_eq!(
            watched.len(),
            3,
            "the root and the two kept directories are the only watches: {watched:?}"
        );
        assert!(watched.contains(&root_path));
        assert!(watched.contains(&root_path.join("keep")));
        assert!(watched.contains(&root_path.join("keep/nested")));
        for ignored in [".git", "node_modules", "target"] {
            assert!(
                !watched
                    .iter()
                    .any(|path| path.starts_with(root_path.join(ignored))),
                "{ignored} must not be watched"
            );
        }
    }

    /// A path component boundary matters: forgetting `/root/a` must not take
    /// `/root/ab` with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn forgetting_a_removed_subtree_keeps_its_siblings() {
        let root = std::path::PathBuf::from("/watch");
        let mut tree = super::LinuxWatchTree {
            watched: std::collections::HashSet::from([
                root.clone(),
                root.join("a"),
                root.join("a/b"),
                root.join("ab"),
            ]),
            overrides: None,
        };

        tree.forget_subtree(&root.join("a"));

        assert!(tree.watched.contains(&root));
        assert!(tree.watched.contains(&root.join("ab")));
        assert!(!tree.watched.contains(&root.join("a")));
        assert!(!tree.watched.contains(&root.join("a/b")));
    }

    /// Manual measurement of what the change saves: the watches notify's
    /// recursive mode mounts against the watches this tree mounts, for a
    /// checkout-shaped fixture. Ignored so the suite does not spawn watchers.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture --test-threads=1 reports_watch_counts
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints inotify watch counts for a synthetic tree"]
    fn reports_watch_counts_with_and_without_the_ignore_tree() {
        use notify::Watcher as _;
        use std::collections::HashSet;

        fn inotify_fds() -> HashSet<String> {
            let mut fds = HashSet::new();
            let Ok(entries) = fs::read_dir("/proc/self/fd") else {
                return fds;
            };
            for entry in entries.flatten() {
                let Ok(target) = fs::read_link(entry.path()) else {
                    continue;
                };
                if target.to_string_lossy() == "anon_inode:inotify" {
                    fds.insert(entry.file_name().to_string_lossy().into_owned());
                }
            }
            fds
        }

        fn watches_on(fd: &str) -> usize {
            fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
                .map(|text| {
                    text.lines()
                        .filter(|line| line.starts_with("inotify wd:"))
                        .count()
                })
                .unwrap_or(0)
        }

        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");

        const NORMAL_TOP: usize = 20;
        const NORMAL_NESTED: usize = 5;
        const IGNORED_PACKAGES: usize = 200;

        // The directories a search would visit: 20 top-level, 5 each.
        for index in 0..NORMAL_TOP {
            for nested in 0..NORMAL_NESTED {
                fs::create_dir_all(root_path.join(format!("src-{index:02}/sub-{nested}")))
                    .expect("create a normal directory");
            }
        }
        // The directories the crawl skips, in the names a checkout actually
        // has: `.git`, `node_modules`, `target`.
        for index in 0..IGNORED_PACKAGES {
            for ignored in [
                format!(".git/objects/{index:03}"),
                format!("node_modules/pkg-{index:03}/dist"),
                format!("target/debug/deps-{index:03}"),
            ] {
                fs::create_dir_all(root_path.join(ignored)).expect("create an ignored directory");
            }
        }

        let visited = 1 + NORMAL_TOP * (1 + NORMAL_NESTED);
        let ignored = (2 + IGNORED_PACKAGES)      // .git and its objects
            + (1 + 2 * IGNORED_PACKAGES)          // node_modules, packages, dist
            + (2 + IGNORED_PACKAGES); // target/debug and its deps

        let before = inotify_fds();
        let mut recursive = notify::recommended_watcher(|_| {}).expect("create a watcher");
        recursive
            .watch(&root_path, notify::RecursiveMode::Recursive)
            .expect("watch the tree recursively");
        let after = inotify_fds();
        let recursive_fd = after
            .difference(&before)
            .next()
            .expect("the recursive watcher opened an inotify descriptor");
        let recursive_count = watches_on(recursive_fd);
        drop(recursive);

        let before = inotify_fds();
        let mut watcher = notify::recommended_watcher(|_| {}).expect("create a watcher");
        let overrides = super::crawl_overrides(&root_path);
        let mut tree = super::LinuxWatchTree {
            watched: HashSet::new(),
            overrides,
        };
        tree.mount(&mut watcher, &root_path)
            .expect("mount the ignore-aware tree");
        let after = inotify_fds();
        let tree_fd = after
            .difference(&before)
            .next()
            .expect("the tree watcher opened an inotify descriptor");
        let tree_count = watches_on(tree_fd);

        println!();
        println!("inotify watches for {visited} visited and {ignored} ignored directories");
        println!("  recursive mode   {recursive_count:>4}");
        println!("  ignore-aware     {tree_count:>4}");
        println!("  saved            {:>4}", recursive_count - tree_count);

        assert_eq!(
            tree_count, visited,
            "one watch per directory the crawl visits"
        );
        assert_eq!(
            recursive_count,
            visited + ignored,
            "recursive mode watches the ignored trees too"
        );
    }

    /// Measures what deleting the separate watch walk removes: the single-pass
    /// crawl does the full tree once, where the old shape first walked every
    /// directory just to mount watches.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture --test-threads=1 reports_single_pass_crawl
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints cold-crawl timings for a synthetic tree"]
    fn reports_single_pass_crawl() {
        use std::time::Instant;

        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        for directory in 0..40 {
            for nested in 0..5 {
                let directory = root_path.join(format!("src-{directory:02}/sub-{nested}"));
                fs::create_dir_all(&directory).expect("create a directory");
                for file in 0..10 {
                    fs::write(directory.join(format!("file-{file:02}.txt")), b"x")
                        .expect("write a file");
                }
            }
        }
        for ignored in 0..2_000 {
            fs::create_dir_all(root_path.join(format!("node_modules/dep-{ignored:04}/dist")))
                .expect("create an ignored directory");
        }

        let overrides = super::crawl_overrides(&root_path);
        let started = Instant::now();
        let watched = super::directories_to_watch(&root_path, overrides.as_ref());
        let watch_walk = started.elapsed();

        let store = super::Store::open(db.path()).expect("open the store");
        let started = Instant::now();
        assert!(super::crawl(&store, &root, None).is_none());
        let crawl = started.elapsed();

        let db2 = tempfile::tempdir().expect("create the second db dir");
        let store2 = super::Store::open(db2.path()).expect("open the second store");
        let watcher = notify::recommended_watcher(|_| {}).expect("create a watcher");
        let armer = std::sync::Mutex::new(
            super::WatchBackend::new(watcher, &root_path).expect("prepare the backend"),
        );
        let started = Instant::now();
        assert!(super::crawl(&store2, &root, Some(&armer)).is_none());
        let armed = started.elapsed();

        println!(
            "removed watch walk: {watch_walk:?} ({} directories)",
            watched.len()
        );
        println!("single-pass crawl (index only): {crawl:?}");
        println!("single-pass crawl (inline watches): {armed:?}");
    }

    /// Measures what the Linux crawl's row construction removes: the old
    /// `read_dir` walk built a `PathBuf`, a path string, a second owned path,
    /// a name and a parent (`entry_from_path`) and the store made two folded
    /// copies, while the new walk keeps the parent string per directory and
    /// borrows the folded columns.
    ///
    /// ```bash
    /// DAE_CRAWL_BENCH=/tmp/dae-p1-tree cargo test -p dae-core --lib --release -- \
    ///   --ignored --nocapture reports_crawl_row_building_cost
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints old vs new crawl row-building cost for DAE_CRAWL_BENCH"]
    fn reports_crawl_row_building_cost() {
        use std::hint::black_box;
        use std::os::unix::ffi::OsStrExt;
        use std::time::{Duration, Instant};

        let Some(root) = std::env::var_os("DAE_CRAWL_BENCH") else {
            panic!("set DAE_CRAWL_BENCH to a directory to measure");
        };
        let root_path = dunce::canonicalize(&root).expect("canonicalize the benchmark root");

        fn old_walk(directory: &Path, rows: &mut Vec<Entry>) {
            let Ok(entries) = fs::read_dir(directory) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let is_dir = file_type.is_dir();
                if crate::fs::local::is_always_ignored_name(entry.file_name().as_bytes()) {
                    continue;
                }
                let path = entry.path();
                let path_string = path_to_string(&path);
                let row = entry_from_path(&path_string, is_dir);
                // The old upsert bound `fold(&name)`/`fold(&path)`, which on
                // Linux allocated both columns instead of borrowing.
                black_box((row.name.clone(), row.path.clone()));
                rows.push(row);
                if is_dir {
                    old_walk(&path, rows);
                }
            }
        }

        fn new_walk(directory: &Path, rows: &mut Vec<Entry>) {
            let directory_text = path_to_string(directory);
            let mut children = Vec::new();
            super::for_each_child(directory, |name_bytes, is_dir| {
                let name = String::from_utf8_lossy(name_bytes).into_owned();
                let path_string = super::join_child_path(&directory_text, &name);
                rows.push(super::entry_from_parts(
                    path_string,
                    name,
                    directory_text.clone(),
                    is_dir,
                ));
                if is_dir {
                    children.push(directory.join(std::ffi::OsStr::from_bytes(name_bytes)));
                }
            });
            for child in children {
                new_walk(&child, rows);
            }
        }

        let mut old = Vec::new();
        old_walk(&root_path, &mut old);
        let mut new = Vec::new();
        new_walk(&root_path, &mut new);
        old.sort_by(|left, right| left.path.cmp(&right.path));
        new.sort_by(|left, right| left.path.cmp(&right.path));
        assert_eq!(old, new, "the new walk must build identical rows");

        let mut old_samples: Vec<Duration> = Vec::new();
        let mut new_samples: Vec<Duration> = Vec::new();
        for round in 0..5 {
            let run_old = || {
                let mut rows = Vec::with_capacity(old.len());
                let started = Instant::now();
                old_walk(&root_path, &mut rows);
                (started.elapsed(), rows)
            };
            let run_new = || {
                let mut rows = Vec::with_capacity(new.len());
                let started = Instant::now();
                new_walk(&root_path, &mut rows);
                (started.elapsed(), rows)
            };
            if round % 2 == 0 {
                let (time, rows) = run_old();
                black_box(rows);
                old_samples.push(time);
                let (time, rows) = run_new();
                black_box(rows);
                new_samples.push(time);
            } else {
                let (time, rows) = run_new();
                black_box(rows);
                new_samples.push(time);
                let (time, rows) = run_old();
                black_box(rows);
                old_samples.push(time);
            }
        }
        old_samples.sort_unstable();
        new_samples.sort_unstable();
        let old_median = old_samples[old_samples.len() / 2];
        let new_median = new_samples[new_samples.len() / 2];
        println!(
            "rows={} old={old_median:?} new={new_median:?} speedup={:.1}x",
            old.len(),
            old_median.as_secs_f64() / new_median.as_secs_f64()
        );
    }

    #[test]
    fn handle_detects_rescan_overflow_and_max_files_watch() {
        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);
        let store = super::Store::open(db.path()).expect("open the store");

        let watcher = notify::recommended_watcher(|_| {}).expect("create watcher");
        let mut backend = super::WatchBackend::arm(watcher, &root_path).expect("arm watcher");
        let mut rename_from = None;

        let overflow = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert_eq!(
            backend.handle(&store, &root, Ok(overflow), &mut rename_from),
            super::WatchStatus::RescanNeeded
        );

        let exhausted = notify::Error::new(notify::ErrorKind::MaxFilesWatch);
        assert_eq!(
            backend.handle(&store, &root, Err(exhausted), &mut rename_from),
            super::WatchStatus::Exhausted
        );
    }

    #[test]
    fn watch_loop_rescans_on_overflow_and_uncovers_on_watch_limit() {
        use std::sync::mpsc;

        let db = tempfile::tempdir().expect("create the db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);
        let store = super::Store::open(db.path()).expect("open the store");

        let stale = root_path.join("stale.txt");
        fs::write(&stale, b"").expect("write stale.txt");
        let fresh = root_path.join("fresh.txt");

        let (tx1, rx1) = mpsc::channel();
        let (tx2, rx2) = mpsc::channel();
        let mut receivers = vec![rx1, rx2].into_iter();
        let mut arm_calls = 0usize;

        tx1.send(Ok(
            Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)
        ))
        .unwrap();
        tx2.send(Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)))
            .unwrap();

        let should_clear = super::watch_loop(&store, &root, &root_path, |p| {
            arm_calls += 1;
            if arm_calls == 2 {
                // Simulate unnotified filesystem drift that occurred during overflow.
                fs::remove_file(&stale).expect("remove stale.txt before rescan");
                fs::write(&fresh, b"").expect("write fresh.txt before rescan");
            }
            let rx = receivers
                .next()
                .ok_or_else(|| notify::Error::new(notify::ErrorKind::MaxFilesWatch))?;
            let watcher = notify::recommended_watcher(|_| {})?;
            let backend = super::WatchBackend::arm(watcher, p)?;
            Ok((backend, rx))
        });

        assert_eq!(arm_calls, 2);

        assert!(
            !should_clear,
            "MaxFilesWatch should keep STARTED latched so searches do not re-crawl endlessly"
        );
        assert!(
            !store.covered_roots().contains(&root),
            "MaxFilesWatch must mark the root uncovered"
        );
        assert!(
            store.query("stale", &[root.clone()], 10).is_empty(),
            "overflow rescan must prune entries deleted before/during overflow"
        );
        assert_eq!(
            store.query("fresh", &[root.clone()], 10),
            vec![path_to_string(&fresh)],
            "overflow rescan must pick up entries created during overflow"
        );
    }
}
