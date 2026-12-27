//! dae's own filename index — the answer to "searching a big disk walks it",
//! the way Everything answers it: the disk is enumerated once into a small
//! SQLite state file, kept fresh by the file system's own change feed, and the
//! name search reads the table instead of the tree.
//!
//! Two change feeds exist, chosen per platform and per volume:
//!
//! * **Windows** — the USN journal ([`usn`]). One `FSCTL_ENUM_USN_DATA` sweep
//!   enumerates a volume (it walks the MFT, not the directory tree, so a full
//!   disk costs seconds), and `ReadUsnJournal` turns every later change into a
//!   row update. The journal needs a volume handle not every user holds
//!   (typically admin); such volumes fall through to the feeder below and
//!   search on them is no worse than today.
//! * **Everything else, and any volume the journal could not cover** — a
//!   parallel crawl ([`feeder`]) plus a recursive `notify` watcher, the same
//!   library the directory views already trust for live changes.
//!
//! Coverage is per root and *sticky in the store*, not in memory: a root the
//! feeder finished crawling stays covered across restarts, and a search only
//! pays for warming once. [`ensure`] is called from the search itself, so no
//! shell wiring is needed — the first search on a volume starts the workers,
//! and while they are still filling the table the search walks, exactly as it
//! does today.
//!
//! The index answers *name contains* and nothing else. Every candidate row is
//! still stat-ed by `fs::search`'s `index_entry`, which holds the result to the
//! same filters (kind, size, date, depth) the walk applies, so the index can
//! never show an entry the walk would have refused.

pub mod feeder;
pub mod store;
#[cfg(windows)]
pub mod usn;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{LazyLock, Mutex};

use crate::paths;

/// One shared store; the workers below are its only writers.
///
/// A user whose config directory does not resolve gets no index — their
/// searches keep walking, which is the status quo, not a failure the UI owes
/// them a dialog for.
fn store() -> Option<&'static store::Store> {
    static STORE: LazyLock<Option<store::Store>> = LazyLock::new(|| {
        // Tests point the store at a temp dir: touching the developer's real
        // index (and its change workers) from a unit test is a side effect
        // no test should be allowed to have.
        #[cfg(test)]
        if let Some(dir) = test_dir() {
            return store::Store::open(&dir).ok();
        }
        let dir: PathBuf = paths::config_dir().ok()?;
        match store::Store::open(&dir) {
            Ok(store) => {
                #[cfg(target_os = "linux")]
                prune_non_data_roots(&store);
                Some(store)
            }
            // One warning per process: every search would repeat it, and
            // the walk's results still answer the query.
            Err(error) => {
                log::warn!(target: "dae::file_index", "index unavailable: {error}");
                None
            }
        }
    });
    STORE.as_ref()
}

/// Drops index roots from an older version that are not user data roots
/// (`/`, `/usr`, a whole `/home` mount, ...). An old root that contains a
/// current valid root had its rows deleted with the subtree, so remaining
/// roots under it are marked uncovered and re-crawled on the next search.
#[cfg(target_os = "linux")]
fn prune_non_data_roots(store: &store::Store) {
    let invalid: Vec<String> = store
        .covered_roots()
        .into_iter()
        .filter(|root| {
            crate::fs::search_roots::index_root_for(root).as_deref() != Some(root.as_str())
        })
        .collect();
    if invalid.is_empty() {
        return;
    }
    for root in &invalid {
        log::info!(target: "dae::file_index", "dropping non-data index root {root}");
        if let Err(error) = store.forget_root(root) {
            log::warn!(target: "dae::file_index", "unable to drop index root {root}: {error}");
        }
    }
    for root in store.covered_roots() {
        if invalid
            .iter()
            .any(|dropped| store::is_under(&root, dropped))
            && let Err(error) = store.mark_root(&root, false)
        {
            log::warn!(target: "dae::file_index", "unable to uncover {root}: {error}");
        }
    }
}

/// Where tests want the store, taking precedence over the real config dir.
/// One slot: the store opens once, so the first directory a test sets wins.
#[cfg(test)]
static TEST_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

#[cfg(test)]
fn test_dir() -> Option<PathBuf> {
    TEST_DIR.lock().ok()?.clone()
}

#[cfg(test)]
pub(crate) fn use_test_dir(dir: PathBuf) {
    if let Ok(mut slot) = TEST_DIR.lock() {
        slot.get_or_insert(dir);
    }
}

/// Roots a worker has already been started for, in canonical spelling.
///
/// `ensure` runs per root per search, so this is the cheap gate that keeps it
/// from spawning a crawler per keystroke.
static STARTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Whether the USN sweep already claimed this process. A plain atomic claim:
/// the losers fall through to the feeder immediately, and a lost claim on an
/// uncovered root still gets that root indexed.
#[cfg(windows)]
static USN_CLAIMED: AtomicBool = AtomicBool::new(false);

/// Why a root's background indexer stopped in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexFailure {
    /// The OS watch limit (`MaxFilesWatch`) was hit; the worker stopped and
    /// removed the partial rows. Searches fall back to walking until the
    /// mount table changes or the failure is explicitly cleared.
    WatchLimit,
}

/// What the filename index currently knows about one root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexStatus {
    /// A finished crawl covers the root.
    Covered,
    /// A feeder worker was started and is still running.
    Indexing,
    /// The worker gave up; see [`IndexFailure`].
    Failed(IndexFailure),
    /// No worker has been started for this root.
    Unindexed,
}

/// Roots whose feeder gave up, keyed by canonical root spelling.
static FAILED: LazyLock<Mutex<HashMap<String, IndexFailure>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Whether the index can answer queries under `root` right now.
///
/// A covered root is one the sweep or a finished crawl populated; case is
/// folded on the platforms whose file systems fold it. Cheap: one `SELECT`
/// over the (tiny) roots table per search call, no refresh thread needed.
pub fn covered(root: &str) -> bool {
    let Some(store) = store() else {
        return false;
    };
    store
        .covered_roots()
        .iter()
        .any(|covered| store::is_under(root, covered))
}

/// Paths under `root` whose name contains `text`, at most `limit` of them.
///
/// Order is the store's; ranking is the caller's. An unavailable store is an
/// empty answer, never an error.
pub fn query(root: &str, text: &str, limit: usize) -> Vec<String> {
    let Some(store) = store() else {
        return Vec::new();
    };
    store.query(text, &[root.to_owned()], limit)
}

/// [`query`] with each row's directory bit, for the search fast path that
/// ranks and cuts candidates before statting them.
pub fn query_with_kind(root: &str, text: &str, limit: usize) -> Vec<(String, bool)> {
    let Some(store) = store() else {
        return Vec::new();
    };
    store.query_with_kind(text, &[root.to_owned()], limit)
}

/// Streams indexed paths under `root` matching the coarse SQLite filter plan
/// extracted from `parsed` until `accept` returns [`std::ops::ControlFlow::Break(())`].
pub fn query_advanced(
    root: &str,
    parsed: &crate::fs::search_query::SearchQuery,
    accept: impl FnMut(&str) -> std::ops::ControlFlow<()>,
) {
    let Some(store) = store() else {
        return;
    };
    store.query_advanced(parsed, &[root.to_owned()], accept);
}

/// Starts (once) the workers that turn `root`'s subtree into index rows.
///
/// Never blocking, never failing: the call site is the search the user is
/// waiting on. On Windows the USN sweep is tried first and covers whole
/// volumes; a root that sweep cannot serve — journal unreadable, or a
/// FAT/exFAT/removable drive that has no journal at all — gets the feeder
/// instead. A root the sweep already covered needs no worker at all.
pub fn ensure(root: &str) {
    let Some(store) = store() else {
        return;
    };

    #[cfg(windows)]
    ensure_windows(store, root);
    #[cfg(target_os = "linux")]
    {
        let Some(index_root) = crate::fs::search_roots::index_root_for(root) else {
            log::debug!(target: "dae::file_index", "not indexing non-data path {root}");
            return;
        };
        spawn_feeder_if_uncovered(store, &index_root);
    }
    #[cfg(all(not(windows), not(target_os = "linux")))]
    spawn_feeder_if_uncovered(store, root);
}

/// What the filename index currently knows about `root`.
pub fn index_status(root: &str) -> IndexStatus {
    if covered(root) {
        return IndexStatus::Covered;
    }
    let root = canonical_key(root);
    if let Some(failure) = FAILED
        .lock()
        .ok()
        .and_then(|failures| failures.get(&root).copied())
    {
        return IndexStatus::Failed(failure);
    }
    if STARTED
        .lock()
        .ok()
        .is_some_and(|roots| roots.contains(&root))
    {
        return IndexStatus::Indexing;
    }
    IndexStatus::Unindexed
}

/// Clears watch-limit failures (and their attempt latches) after the mount
/// table changes, so the next [`ensure`] retries a root once.
pub fn note_mount_change() {
    let failed: Vec<String> = match FAILED.lock() {
        Ok(mut failures) => failures.drain().map(|(root, _)| root).collect(),
        Err(_) => Vec::new(),
    };
    if failed.is_empty() {
        return;
    }
    if let Ok(mut started) = STARTED.lock() {
        for root in failed {
            started.remove(&root);
        }
    }
}

/// Clears one recorded failure (and its attempt latch) so the next [`ensure`]
/// retries `root`. Returns whether anything was cleared.
pub fn retry_failed(root: &str) -> bool {
    let root = canonical_key(root);
    let cleared = FAILED
        .lock()
        .ok()
        .is_some_and(|mut failures| failures.remove(&root).is_some());
    if cleared {
        clear_started(&root);
    }
    cleared
}

fn canonical_key(root: &str) -> String {
    dunce::canonicalize(root)
        .map(|path| crate::types::path_to_string(&path))
        .unwrap_or_else(|_| root.to_owned())
}

fn claim_started(root: &str) -> bool {
    STARTED
        .lock()
        .map(|mut roots| roots.insert(root.to_owned()))
        .unwrap_or(false)
}

pub(crate) fn record_failure(root: &str, failure: IndexFailure) {
    if let Ok(mut failures) = FAILED.lock() {
        failures.insert(root.to_owned(), failure);
    }
}

/// The Windows arm of [`ensure`]: claim the USN sweep once per process, and
/// hand anything the sweep cannot cover to the feeder.
#[cfg(windows)]
fn ensure_windows(store: &store::Store, root: &str) {
    if USN_CLAIMED.load(AtomicOrdering::Relaxed) {
        spawn_feeder_if_uncovered(store, root);
        return;
    }
    if USN_CLAIMED.swap(true, AtomicOrdering::Relaxed) {
        // Lost the claim to another thread. Its sweep may not reach this root
        // yet (or at all, if it turns out to be journal-less), so the helper
        // decides: idempotent through `covered()` and `STARTED`, it starts a
        // crawl only for a root nothing else has taken.
        spawn_feeder_if_uncovered(store, root);
        return;
    }
    if !usn::capable(store) {
        // Probed at claim time: a journal-less machine would otherwise hold
        // the claim and never hand any root to the feeder — the first search
        // on a non-elevated process would index nothing.
        spawn_feeder_if_uncovered(store, root);
        return;
    }
    let sweep_store = store.clone();
    let _ = std::thread::Builder::new()
        .name("file-index-usn".into())
        .spawn(move || {
            crate::fs::local::thread_qos::begin_background_work();
            // The sweep enumerates whole volumes, which outlives any one
            // search — so it runs here, not on the search's thread.
            for volume in usn::start(sweep_store) {
                log::info!(target: "dae::file_index", "USN covered {volume}");
                STARTED.lock().map(|mut roots| roots.insert(volume)).ok();
            }
        });
}
fn spawn_feeder_if_uncovered(store: &store::Store, root: &str) {
    if covered(root) {
        return;
    }
    let Ok(canonical) = dunce::canonicalize(root) else {
        return;
    };
    let root = crate::types::path_to_string(&canonical);
    if !claim_started(&root) {
        return;
    }
    feeder::start(store.clone(), root);
}

pub(crate) fn clear_started(root: &str) {
    if let Ok(mut roots) = STARTED.lock() {
        roots.remove(root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_prefix_is_separator_aware() {
        // `is_under` is the coverage test; pin its platform case rule with the
        // spellings a USN sweep (native, `C:\`) and a user-typed root mix.
        #[cfg(windows)]
        assert!(store::is_under("C:\\Users", "c:\\"));
        assert!(!store::is_under("C:\\Users", "C:\\Users2"));
        assert!(store::is_under("/home/user", "/home"));
        assert!(!store::is_under("/home/other", "/home/user"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prunes_old_non_data_index_roots() {
        let db = tempfile::tempdir().expect("create the db dir");
        let store = store::Store::open(db.path()).expect("open the store");
        store.mark_root("/", true).expect("mark the old root");
        store
            .upsert(&[store::Entry {
                path: "/usr/lib/old.txt".to_owned(),
                name: "old.txt".to_owned(),
                parent: "/usr/lib".to_owned(),
                is_dir: false,
                frn: None,
            }])
            .expect("seed an entry under the system tree");
        assert!(store.covered_roots().contains(&"/".to_owned()));

        prune_non_data_roots(&store);

        assert!(
            !store.covered_roots().contains(&"/".to_owned()),
            "an old root filesystem index must be dropped"
        );
        assert!(store.query("old", &["/".to_owned()], 10).is_empty());
    }

    #[test]
    fn watch_limit_failure_clears_on_mount_change_and_retry() {
        let root = "/dae-test/watch-limit-root".to_owned();
        clear_started(&root);
        assert!(claim_started(&root));
        record_failure(&root, IndexFailure::WatchLimit);
        assert_eq!(
            FAILED.lock().unwrap().get(&root).copied(),
            Some(IndexFailure::WatchLimit)
        );

        note_mount_change();
        assert!(!FAILED.lock().unwrap().contains_key(&root));
        assert!(
            claim_started(&root),
            "a mount change must clear the latch so ensure can retry"
        );

        record_failure(&root, IndexFailure::WatchLimit);
        assert!(retry_failed(&root));
        assert!(!FAILED.lock().unwrap().contains_key(&root));
        assert!(claim_started(&root), "an explicit retry clears the latch");
        clear_started(&root);
    }
}
