//! Watcher-backed shared directory snapshot cache (inspired by Nautilus's
//! `NautilusDirectory`).
//!
//! Snapshots are only reused while at least one view actively watches the
//! directory and the watch epoch recorded before reading matches the current
//! epoch. Any watcher event, explicit invalidation, remote mutation, or release
//! of the last watcher drops the snapshot immediately.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use super::entry_codec::ListingRow;
use crate::types::Breadcrumb;

/// Maximum number of directories kept cached simultaneously.
pub const MAX_CACHED_DIRS: usize = 32;
/// Entries above this threshold skip caching so one massive folder cannot
/// crowd out smaller frequently revisited directories.
pub const MAX_CACHED_ENTRIES_PER_DIR: usize = 50_000;
/// Process-wide cap on total cached rows across all directories.
pub const MAX_TOTAL_CACHED_ROWS: usize = 150_000;

/// Immutable snapshot of one directory listing shared across views.
pub struct CachedDirectory {
    pub path: String,
    pub base: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub rows: Arc<[ListingRow]>,
    pub cached_at: Instant,
}

/// Point-in-time counters for observability and testing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectoryCacheMetrics {
    pub hits: u64,
    pub misses: u64,
    pub invalidations: u64,
    pub evictions: u64,
    pub cached_dirs: usize,
    pub cached_rows: usize,
    pub watched_dirs: usize,
}

/// RAII token representing one active watcher subscription on a directory.
/// Dropping the last guard for a directory immediately drops its cached snapshot.
pub struct WatchGuard {
    cache: Arc<DirectoryCache>,
    key: String,
}

impl WatchGuard {
    /// The normalized directory key guarded by this handle.
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.cache.release_watch(&self.key);
    }
}

struct DirEntry {
    active_watchers: usize,
    epoch: u64,
    last_access: u64,
    snapshot: Option<Arc<CachedDirectory>>,
}

struct CacheState {
    next_epoch: u64,
    access_clock: u64,
    total_cached_rows: usize,
    cached_dirs: usize,
    hits: u64,
    misses: u64,
    invalidations: u64,
    evictions: u64,
    entries: HashMap<String, DirEntry>,
}

impl Default for CacheState {
    fn default() -> Self {
        Self {
            next_epoch: 1,
            access_clock: 1,
            total_cached_rows: 0,
            cached_dirs: 0,
            hits: 0,
            misses: 0,
            invalidations: 0,
            evictions: 0,
            entries: HashMap::new(),
        }
    }
}

impl CacheState {
    fn bump_epoch(&mut self) -> u64 {
        let epoch = self.next_epoch;
        self.next_epoch = self.next_epoch.wrapping_add(1).max(1);
        epoch
    }

    fn tick(&mut self) -> u64 {
        let now = self.access_clock;
        self.access_clock = self.access_clock.wrapping_add(1).max(1);
        now
    }

    fn drop_snapshot(
        entry: &mut DirEntry,
        total_cached_rows: &mut usize,
        cached_dirs: &mut usize,
    ) -> bool {
        if let Some(snapshot) = entry.snapshot.take() {
            *total_cached_rows = total_cached_rows.saturating_sub(snapshot.rows.len());
            *cached_dirs = cached_dirs.saturating_sub(1);
            true
        } else {
            false
        }
    }
}

/// Returns the process-wide shared directory cache.
pub fn global() -> &'static Arc<DirectoryCache> {
    DirectoryCache::global()
}

/// Thread-safe watcher-backed directory snapshot cache.
pub struct DirectoryCache {
    max_dirs: usize,
    max_entries_per_dir: usize,
    max_total_rows: usize,
    state: Mutex<CacheState>,
}

impl DirectoryCache {
    /// Returns the process-wide shared directory cache.
    pub fn global() -> &'static Arc<DirectoryCache> {
        static GLOBAL: OnceLock<Arc<DirectoryCache>> = OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    /// Creates a new cache using default bounds.
    pub fn new() -> Arc<Self> {
        Self::with_limits(
            MAX_CACHED_DIRS,
            MAX_CACHED_ENTRIES_PER_DIR,
            MAX_TOTAL_CACHED_ROWS,
        )
    }

    /// Creates a cache with custom memory bounds (primarily for unit tests).
    pub fn with_limits(
        max_dirs: usize,
        max_entries_per_dir: usize,
        max_total_rows: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            max_dirs,
            max_entries_per_dir,
            max_total_rows,
            state: Mutex::new(CacheState::default()),
        })
    }

    /// Normalizes a local path, remote URL, or archive URL into a stable cache key.
    pub fn normalize_dir_key(path: &str) -> String {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let mut normalized = if cfg!(windows) {
            trimmed.replace('\\', "/")
        } else {
            trimmed.to_owned()
        };

        if let Some(bang) = normalized.find('!') {
            let prefix = &normalized[..=bang];
            let inner = normalized[bang + 1..].trim_end_matches('/');
            if inner.is_empty() {
                return prefix.to_owned();
            }
            if inner.starts_with('/') {
                return format!("{prefix}{inner}");
            }
            return format!("{prefix}/{inner}");
        }

        if let Some(scheme_end) = normalized.find("://") {
            let min_len = scheme_end + 3;
            while normalized.len() > min_len && normalized.ends_with('/') {
                normalized.pop();
            }
            return normalized;
        }

        while normalized.len() > 1 && normalized.ends_with('/') {
            if normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
                break;
            }
            normalized.pop();
        }
        normalized
    }

    /// Extracts the normalized parent directory key for a file or subdirectory.
    pub fn parent_dir_key(path: &str) -> Option<String> {
        let normalized = if cfg!(windows) {
            path.trim().replace('\\', "/")
        } else {
            path.trim().to_owned()
        };
        if normalized.is_empty() {
            return None;
        }

        if let Some(bang) = normalized.find('!') {
            let prefix = &normalized[..=bang];
            let inner = normalized[bang + 1..].trim_end_matches('/');
            if inner.is_empty() {
                return None;
            }
            return match inner.rfind('/') {
                Some(0) | None => Some(prefix.to_owned()),
                Some(pos) => Some(format!("{prefix}{}", &inner[..pos])),
            };
        }

        if let Some(scheme_end) = normalized.find("://") {
            let min_len = scheme_end + 3;
            let trimmed = normalized.trim_end_matches('/');
            if trimmed.len() <= min_len {
                return None;
            }
            let pos = trimmed.rfind('/')?;
            if pos < min_len {
                return Some(trimmed[..min_len].to_owned());
            }
            return Some(trimmed[..pos].to_owned());
        }

        let trimmed = normalized.trim_end_matches('/');
        if trimmed.is_empty() || trimmed == "/" {
            return None;
        }
        let pos = trimmed.rfind('/')?;
        if pos == 0 {
            return Some("/".to_owned());
        }
        if pos == 2 && trimmed.as_bytes().get(1) == Some(&b':') {
            return Some(format!("{}/", &trimmed[..2]));
        }
        Some(trimmed[..pos].to_owned())
    }

    /// Registers an active watcher on `path` and returns an RAII guard.
    pub fn register_watch(self: &Arc<Self>, path: &str) -> WatchGuard {
        let key = Self::normalize_dir_key(path);
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let next_epoch = state.bump_epoch();
            let now = state.tick();
            let entry = state.entries.entry(key.clone()).or_insert_with(|| DirEntry {
                active_watchers: 0,
                epoch: next_epoch,
                last_access: now,
                snapshot: None,
            });
            entry.active_watchers += 1;
            entry.last_access = now;
        }
        WatchGuard {
            cache: Arc::clone(self),
            key,
        }
    }

    fn release_watch(&self, key: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let remove = if let Some(entry) = state.entries.get_mut(key) {
            entry.active_watchers = entry.active_watchers.saturating_sub(1);
            entry.active_watchers == 0
        } else {
            false
        };
        if remove && let Some(mut entry) = state.entries.remove(key) {
            CacheState::drop_snapshot(
                &mut entry,
                &mut state.total_cached_rows,
                &mut state.cached_dirs,
            );
        }
    }

    /// Returns the number of active watcher guards currently registered for `path`.
    pub fn active_watcher_count(&self, path: &str) -> usize {
        let key = Self::normalize_dir_key(path);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .get(&key)
            .map_or(0, |entry| entry.active_watchers)
    }

    /// Returns the current watch epoch for `path` if at least one watcher is active.
    pub fn active_watch_epoch(&self, path: &str) -> Option<u64> {
        let key = Self::normalize_dir_key(path);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .get(&key)
            .filter(|entry| entry.active_watchers > 0)
            .map(|entry| entry.epoch)
    }

    /// Marks `path` as changed, bumping its epoch and dropping any cached snapshot.
    pub fn note_change(&self, path: &str) {
        self.invalidate(path);
    }

    /// Bumps `path`'s watch epoch and evicts any cached snapshot for it.
    pub fn invalidate(&self, path: &str) {
        let key = Self::normalize_dir_key(path);
        if key.is_empty() {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let next_epoch = state.bump_epoch();
        if let Some(entry) = state.entries.get_mut(&key) {
            entry.epoch = next_epoch;
            if CacheState::drop_snapshot(
                entry,
                &mut state.total_cached_rows,
                &mut state.cached_dirs,
            ) {
                state.invalidations += 1;
            }
        }
    }

    /// Invalidates the parent directory of `entry_path`.
    pub fn invalidate_parent(&self, entry_path: &str) {
        if let Some(parent) = Self::parent_dir_key(entry_path) {
            self.invalidate(&parent);
        }
    }

    /// Invalidates every cached or watched directory matching `prefix`
    /// (e.g. `archive:/path/to/file.zip!`).
    pub fn invalidate_prefix(&self, prefix: &str) {
        let key_prefix = Self::normalize_dir_key(prefix);
        if key_prefix.is_empty() {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let matching_keys: Vec<String> = state
            .entries
            .keys()
            .filter(|key| key.starts_with(&key_prefix))
            .cloned()
            .collect();
        for key in matching_keys {
            let next_epoch = state.bump_epoch();
            if let Some(entry) = state.entries.get_mut(&key) {
                entry.epoch = next_epoch;
                if CacheState::drop_snapshot(
                    entry,
                    &mut state.total_cached_rows,
                    &mut state.cached_dirs,
                ) {
                    state.invalidations += 1;
                }
            }
        }
    }

    /// Looks up a cached snapshot for `path`, returning `(epoch, snapshot)`
    /// only when at least one watcher is active on `path`.
    pub fn get(&self, path: &str) -> Option<(u64, Arc<CachedDirectory>)> {
        let key = Self::normalize_dir_key(path);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = state.tick();
        if let Some(entry) = state.entries.get_mut(&key)
            && entry.active_watchers > 0
            && let Some(snapshot) = entry.snapshot.as_ref()
        {
            entry.last_access = now;
            let result = (entry.epoch, Arc::clone(snapshot));
            state.hits += 1;
            return Some(result);
        }
        state.misses += 1;
        None
    }

    /// Stores `snapshot` under `path` only if a watcher is active and its
    /// epoch still matches `expected_epoch`. Returns `true` when stored.
    pub fn put(&self, path: &str, expected_epoch: u64, snapshot: CachedDirectory) -> bool {
        let row_count = snapshot.rows.len();
        if row_count > self.max_entries_per_dir || row_count > self.max_total_rows {
            return false;
        }
        let key = Self::normalize_dir_key(path);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *guard;
        let now = state.tick();
        let Some(entry) = state.entries.get_mut(&key) else {
            return false;
        };
        if entry.active_watchers == 0 || entry.epoch != expected_epoch {
            return false;
        }
        let was_cached = CacheState::drop_snapshot(
            entry,
            &mut state.total_cached_rows,
            &mut state.cached_dirs,
        );
        let _ = was_cached;
        entry.last_access = now;
        entry.snapshot = Some(Arc::new(snapshot));
        state.total_cached_rows += row_count;
        state.cached_dirs += 1;

        while state.cached_dirs > self.max_dirs || state.total_cached_rows > self.max_total_rows {
            let victim = state
                .entries
                .iter()
                .filter(|(candidate_key, candidate)| {
                    candidate.snapshot.is_some() && candidate_key.as_str() != key.as_str()
                })
                .min_by_key(|(_, candidate)| candidate.last_access)
                .map(|(candidate_key, _)| candidate_key.clone());
            let Some(victim_key) = victim else {
                break;
            };
            if let Some(victim_entry) = state.entries.get_mut(&victim_key)
                && CacheState::drop_snapshot(
                    victim_entry,
                    &mut state.total_cached_rows,
                    &mut state.cached_dirs,
                )
            {
                state.evictions += 1;
            }
        }
        true
    }

    /// Returns a snapshot of cache counters and occupancy.
    pub fn metrics(&self) -> DirectoryCacheMetrics {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        DirectoryCacheMetrics {
            hits: state.hits,
            misses: state.misses,
            invalidations: state.invalidations,
            evictions: state.evictions,
            cached_dirs: state.cached_dirs,
            cached_rows: state.total_cached_rows,
            watched_dirs: state.entries.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EntryKind;

    fn sample_rows(count: usize) -> Arc<[ListingRow]> {
        (0..count)
            .map(|idx| ListingRow {
                name: format!("file-{idx}.txt"),
                path: None,
                kind: EntryKind::File,
                modified_at: Some(10),
                created_at: None,
                created_fallback: false,
                size: Some(12),
                hidden: false,
                read_only: false,
                executable: false,
                broken_link: Some(false),
                attributes: 0,
                metadata_loaded: true,
                metadata_token: 0,
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn sample_snapshot(path: &str, count: usize) -> CachedDirectory {
        CachedDirectory {
            path: path.to_owned(),
            base: format!("{path}/"),
            breadcrumbs: Vec::new(),
            rows: sample_rows(count),
            cached_at: Instant::now(),
        }
    }

    #[test]
    fn hit_requires_active_watcher_and_matching_epoch() {
        let cache = DirectoryCache::new();
        assert!(cache.active_watch_epoch("/tmp/dir").is_none());
        assert!(!cache.put("/tmp/dir", 1, sample_snapshot("/tmp/dir", 2)));
        assert!(cache.get("/tmp/dir").is_none());

        let guard = cache.register_watch("/tmp/dir");
        let epoch = cache.active_watch_epoch("/tmp/dir").expect("watched");
        assert!(cache.put("/tmp/dir", epoch, sample_snapshot("/tmp/dir", 3)));

        let (hit_epoch, hit) = cache.get("/tmp/dir").expect("cache hit");
        assert_eq!(hit_epoch, epoch);
        assert_eq!(hit.rows.len(), 3);

        // Stale epoch put is rejected after invalidation.
        cache.note_change("/tmp/dir/");
        assert!(cache.get("/tmp/dir").is_none());
        assert!(!cache.put("/tmp/dir", epoch, sample_snapshot("/tmp/dir", 4)));

        let new_epoch = cache.active_watch_epoch("/tmp/dir").expect("still watched");
        assert_ne!(new_epoch, epoch);
        assert!(cache.put("/tmp/dir", new_epoch, sample_snapshot("/tmp/dir", 4)));
        assert_eq!(cache.get("/tmp/dir").unwrap().1.rows.len(), 4);

        drop(guard);
        assert!(cache.get("/tmp/dir").is_none());
        assert_eq!(cache.metrics().watched_dirs, 0);
        assert_eq!(cache.metrics().cached_rows, 0);
    }

    #[test]
    fn dropping_one_of_two_watchers_keeps_snapshot_until_last_leaves() {
        let cache = DirectoryCache::new();
        let first = cache.register_watch("/shared");
        let second = cache.register_watch("/shared/");
        assert_eq!(cache.active_watcher_count("/shared"), 2);

        let epoch = cache.active_watch_epoch("/shared").unwrap();
        assert!(cache.put("/shared", epoch, sample_snapshot("/shared", 5)));

        drop(first);
        assert_eq!(cache.active_watcher_count("/shared"), 1);
        assert_eq!(cache.get("/shared").unwrap().1.rows.len(), 5);

        drop(second);
        assert_eq!(cache.active_watcher_count("/shared"), 0);
        assert!(cache.get("/shared").is_none());
    }

    #[test]
    fn invalidate_parent_and_prefix_support_local_remote_and_archive() {
        let cache = DirectoryCache::new();
        let _g1 = cache.register_watch("/a/b");
        let _g2 = cache.register_watch("smb://nas/share/dir");
        let _g3 = cache.register_watch("archive:/tmp/pack.zip!");
        let _g4 = cache.register_watch("archive:/tmp/pack.zip!/nested");

        for path in [
            "/a/b",
            "smb://nas/share/dir",
            "archive:/tmp/pack.zip!",
            "archive:/tmp/pack.zip!/nested",
        ] {
            let epoch = cache.active_watch_epoch(path).unwrap();
            assert!(cache.put(path, epoch, sample_snapshot(path, 2)));
        }

        cache.invalidate_parent("/a/b/new.txt");
        assert!(cache.get("/a/b").is_none());

        cache.invalidate_parent("smb://nas/share/dir/file.bin");
        assert!(cache.get("smb://nas/share/dir").is_none());

        cache.invalidate_prefix("archive:/tmp/pack.zip!");
        assert!(cache.get("archive:/tmp/pack.zip!").is_none());
        assert!(cache.get("archive:/tmp/pack.zip!/nested").is_none());
    }

    #[test]
    fn lru_eviction_enforces_dir_and_row_budgets_and_per_dir_cap() {
        let cache = DirectoryCache::with_limits(2, 5, 8);
        let _g1 = cache.register_watch("/d1");
        let _g2 = cache.register_watch("/d2");
        let _g3 = cache.register_watch("/d3");

        // Rejects oversized snapshot exceeding max_entries_per_dir.
        let e1 = cache.active_watch_epoch("/d1").unwrap();
        assert!(!cache.put("/d1", e1, sample_snapshot("/d1", 6)));

        assert!(cache.put("/d1", e1, sample_snapshot("/d1", 4)));
        let e2 = cache.active_watch_epoch("/d2").unwrap();
        assert!(cache.put("/d2", e2, sample_snapshot("/d2", 4)));
        // Touch d1 so d2 becomes LRU.
        assert!(cache.get("/d1").is_some());

        // Inserting d3 (4 rows) exceeds both max_dirs (2) and max_total_rows (8) -> evicts d2.
        let e3 = cache.active_watch_epoch("/d3").unwrap();
        assert!(cache.put("/d3", e3, sample_snapshot("/d3", 4)));

        assert!(cache.get("/d1").is_some());
        assert!(cache.get("/d2").is_none());
        assert!(cache.get("/d3").is_some());
        assert_eq!(cache.metrics().cached_dirs, 2);
        assert_eq!(cache.metrics().cached_rows, 8);
        assert_eq!(cache.metrics().evictions, 1);
    }
}
