#[cfg(target_os = "linux")]
use super::linux_watch;
use crate::fs::entry_codec::{self, ListingRow, RowMetadata};
use crate::fs::error::FileSystemError;
use crate::fs::types::{
    Breadcrumb, DirectoryEntry, DirectoryView, EntryKind, canonical_path, entry_sort_key,
    name_order, path_to_string,
};
#[cfg(not(target_os = "linux"))]
use crate::host::Event as UiEvent;
use crate::host::Host;
#[cfg(any(not(target_os = "linux"), test))]
use notify::EventKind;
#[cfg(not(target_os = "linux"))]
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rayon::prelude::*;
#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY};

/// Installs an OS watcher on `path`.
///
/// `path` must already be canonical (see [`canonical_path`]): the watcher
/// names the directory it watches in every event it emits, and the caller
/// reports the listing under that same spelling, so the frontend can match an
/// event against the directory on screen — and match the event's *children*
/// against the rows it holds.
///
/// Windows deliberately keeps `ReadDirectoryChangesW` (through notify) rather
/// than `ReadDirectoryChangesExW`: the extended variant is NTFS-only, and the
/// metadata it returns would remove at most one `stat` per changed name — a
/// burst is capped at the model's 64-name patch limit, measured at 0.6 ms
/// (ReFS) / 1.5 ms (NTFS) against a 15 ms full re-read behind a 150 ms
/// debounce. That is not worth a second watcher implementation and a richer
/// event payload; ReFS would need the fallback anyway.
#[cfg(target_os = "linux")]
pub(crate) fn create_directory_watcher(
    path: PathBuf,
    host: Arc<dyn Host>,
) -> Result<linux_watch::LocalWatchSubscription, FileSystemError> {
    linux_watch::subscribe_directory(path, host)
}

#[cfg(not(target_os = "linux"))]
pub fn create_directory_watcher(
    path: PathBuf,
    host: Arc<dyn Host>,
) -> Result<RecommendedWatcher, FileSystemError> {
    let event_path = path_to_string(&path);
    let watched = path.clone();
    let mut watcher =
        notify::recommended_watcher(move |result: Result<notify::Event, notify::Error>| {
            let names = match result {
                // An access event is a read bumping an atime; nothing a listing
                // shows has changed.
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
                // A watcher error (e.g. ReadDirectoryChangesW buffer overflow on
                // network shares) means changes were dropped, so what is left is
                // "possibly dirty" — re-read, because a patch built from a
                // partial report would silently keep a stale row.
                Err(_) => Vec::new(),
                Ok(event) => changed_children(&watched, &event),
            };

            // A change on disk can move a Git badge, and the watcher's report is
            // the only freshness signal a badge has: a new file touches nothing
            // in the index, so the cached worktree scan has to be dropped here
            // or it would keep answering with the badges from before
            // (`git::GitStatusCache`). Sent before the event, so the refresh the
            // event triggers finds the cache already invalidated.
            crate::fs::git::status_cache().note_change();

            host.emit(UiEvent::DirectoryChanged {
                path: event_path.clone(),
                names,
            });
        })
        .map_err(|error| FileSystemError::Io(error.to_string()))?;

    watcher
        .watch(&path, RecursiveMode::NonRecursive)
        .map_err(|error| FileSystemError::Io(error.to_string()))?;

    Ok(watcher)
}

/// The children `event` accounts for, or an empty list when it accounts for
/// nothing that maps to a single row.
///
/// The empty list is the re-read signal, and every branch that returns it is the
/// safe way to be wrong: a listing gets re-read when a change could not be
/// pinned to a row. `Any` and `Other` make no promise about what changed, and an
/// event naming the watched directory itself — a delete of it, a rename reported
/// against it — has no child to name.
#[cfg(any(not(target_os = "linux"), test))]
fn changed_children(directory: &Path, event: &notify::Event) -> Vec<String> {
    if matches!(event.kind, EventKind::Any | EventKind::Other) {
        return Vec::new();
    }

    let mut names = Vec::with_capacity(event.paths.len());

    for path in &event.paths {
        // Non-recursive watching should report children only, but "should" is
        // not something to patch a listing against.
        if path.parent() != Some(directory) {
            return Vec::new();
        }

        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Vec::new();
        };

        names.push(name.to_owned());
    }

    names
}

/// The beginning of a directory listing: the entries that were read, plus a
/// cursor onto the entries that are still unread.
///
/// The split is what makes large directories streamable: the head renders
/// immediately while [`DirectoryListingCursor`] keeps the OS directory
/// iterator alive on the thread that streams the rest (see
/// [`super::super::listing`]).
pub struct DirectoryListing {
    pub view: DirectoryView,
    /// `None` once the directory turned out to fit in the batch, which makes
    /// `view` complete.
    pub cursor: Option<DirectoryListingCursor>,
}

/// The unread remainder of a directory listing: the live OS iterator.
///
/// Windows reads through [`windows_directory::WindowsDirectoryEntries`] rather
/// than `std::fs::ReadDir`, which is the same enumeration with
/// `FIND_FIRST_EX_LARGE_FETCH` set and the row built from the find data instead
/// of through a `DirEntry` — see that module for the measurements. Linux reads
/// through [`linux_directory::LinuxDirectoryEntries`], `getdents64` with a
/// larger buffer and the row built from `statx(dirfd, ...)` — see that module
/// for why those are the same system calls `std` makes and which per-entry work
/// it removes. Every iterator is `Send`, because the reader thread that streams
/// the remaining batches owns it. Entries whose metadata cannot be read are
/// skipped rather than failing the whole listing — WSL's `/proc` and `/run`
/// over the `\\wsl$` 9P share behave that way.
pub struct DirectoryListingCursor {
    #[cfg(windows)]
    iterator: super::windows_directory::WindowsDirectoryEntries,
    #[cfg(target_os = "linux")]
    iterator: super::linux_directory::LinuxDirectoryEntries,
    #[cfg(all(not(windows), not(target_os = "linux")))]
    iterator: fs::ReadDir,
    /// What a child path is made of: the directory's display spelling plus the
    /// separator `PathBuf::push` would have added. The iterator builds the same
    /// string per entry out of the path this cursor was opened with, so a row
    /// can carry its name alone and let the reader of it — a packet, or the
    /// `into_entry` call below — put the two back together.
    base: String,
}

impl DirectoryListingCursor {
    /// Pulls up to `count` entries, sorted for display. The boolean reports
    /// that the directory is exhausted, so the caller can close the stream.
    pub fn take(&mut self, count: usize) -> (Vec<DirectoryEntry>, bool) {
        let base = self.base.clone();
        let (rows, exhausted) = self.take_rows(count);
        (
            rows.into_iter().map(|row| row.into_entry(&base)).collect(),
            exhausted,
        )
    }

    /// The same listing as [`Self::take`], without a path per entry: what a
    /// packed batch is made of. A 35,803 entry directory pays for one `String`
    /// per row here rather than a `PathBuf` and a second `String`, which
    /// measured ~4 ms of a serial batch.
    pub fn take_rows(&mut self, count: usize) -> (Vec<ListingRow>, bool) {
        let (mut rows, exhausted) = self.take_rows_unsorted(count);
        sort_rows(&mut rows);
        (rows, exhausted)
    }

    /// [`Self::take_rows`] without the ordering, which is where the platforms
    /// differ: the `std` walk hands back `DirEntry`s that `collect_rows` turns
    /// into rows, while the Windows and Linux walks already have the rows and
    /// skip that step entirely.
    #[cfg(any(windows, target_os = "linux"))]
    fn take_rows_unsorted(&mut self, count: usize) -> (Vec<ListingRow>, bool) {
        self.iterator.take_rows(count)
    }

    /// Whether this cursor is streaming rows whose metadata is still being
    /// filled in the background.
    pub fn has_lazy_metadata(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.iterator.has_lazy_metadata()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// Metadata batches the background fill has finished, without waiting.
    pub fn drain_metadata(&mut self) -> Vec<Vec<RowMetadata>> {
        #[cfg(target_os = "linux")]
        {
            self.iterator.drain_metadata()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    /// Stops accepting new metadata work; the worker exits after its queue.
    pub fn close_metadata(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.iterator.close_metadata();
        }
    }

    /// Blocks for the next metadata batch, or `None` once the fill is done.
    pub fn next_metadata_blocking(&mut self) -> Option<Vec<RowMetadata>> {
        #[cfg(target_os = "linux")]
        {
            self.iterator.next_metadata_blocking()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Waits for the background metadata fill to finish and returns every
    /// remaining batch. Empty when the cursor is not in lazy mode.
    pub fn finish_metadata(&mut self) -> Vec<Vec<RowMetadata>> {
        #[cfg(target_os = "linux")]
        {
            self.iterator.finish_metadata()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    pub fn is_lazy_on_demand(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.iterator.is_lazy_on_demand()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    #[cfg(all(not(windows), not(target_os = "linux")))]
    fn take_rows_unsorted(&mut self, count: usize) -> (Vec<ListingRow>, bool) {
        // `count` may be `usize::MAX` when a caller wants everything at once;
        // never reserve that much up front.
        let mut raw_entries = Vec::with_capacity(count.min(MAX_BATCH_RESERVE));
        let mut exhausted = false;

        for _ in 0..count {
            match self.iterator.next() {
                Some(Ok(entry)) => raw_entries.push(entry),
                // A failing entry is skipped; iteration continues (or ends)
                // on the next call.
                Some(Err(_)) => continue,
                None => {
                    exhausted = true;
                    break;
                }
            }
        }

        (collect_rows(raw_entries), exhausted)
    }
}

/// Ceiling for the pre-allocation above, so a huge `count` cannot ask the
/// allocator for gigabytes before a single entry has been read.
#[cfg(all(not(windows), not(target_os = "linux")))]
const MAX_BATCH_RESERVE: usize = 8192;

/// Batches at least this large get their metadata reads split across threads.
/// Reading one entry's metadata is a `lstat`/`statx` on Unix, and that single
/// system call per entry *is* what a large listing spends its time on, so
/// concurrency pays off from a fairly low entry count. Below the threshold the
/// work-stealing dance would cost more than the reads it replaces, and small
/// directories — the common case when navigating — stay serial.
#[cfg(unix)]
const PARALLEL_ENTRY_THRESHOLD: Option<usize> = Some(128);

/// Windows serves `DirEntry::metadata()` out of the `WIN32_FIND_DATA` the
/// enumeration already returned, so a batch there costs no system call per
/// entry: it is allocation-bound, and splitting it across threads would only
/// add scheduling overhead.
#[cfg(not(unix))]
const PARALLEL_ENTRY_THRESHOLD: Option<usize> = None;

/// Whether a batch of `len` raw entries is worth splitting across threads.
pub(super) fn batch_is_worth_splitting(len: usize) -> bool {
    PARALLEL_ENTRY_THRESHOLD.is_some_and(|threshold| len >= threshold)
}

/// Orders rows for display. Both walks funnel through here, so a listing comes
/// back in the same order whichever one produced it.
fn sort_rows(rows: &mut [ListingRow]) {
    rows.sort_unstable_by(|left, right| name_order(left.kind, &left.name, right.kind, &right.name));
}

/// Turns raw directory entries into display rows.
///
/// The parallel arm runs on rayon's *global* pool — the one shared with the
/// rest of the UI's work, deliberately kept free of bulk transfers (see the
/// dedicated transfer pool in [`super::super::local::operations`]), because a
/// listing is on the critical path to painting the explorer.
///
/// The order entries arrive in does not affect the result: the caller sorts them
/// by a total order (see [`sort_rows`]).
///
/// On Windows and Linux this is the definition of the rows rather than the
/// producer of them — `windows_directory` and `linux_directory` build the same
/// rows from their own enumeration data, and only
/// `the_two_walks_build_the_same_rows` / `the_two_linux_walks_build_the_same_rows`
/// below reach this one — which is exactly why it is kept here rather than
/// compiled away.
#[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
fn collect_rows(raw_entries: Vec<fs::DirEntry>) -> Vec<ListingRow> {
    if batch_is_worth_splitting(raw_entries.len()) {
        raw_entries
            .into_par_iter()
            .filter_map(listing_row)
            .collect()
    } else {
        raw_entries.into_iter().filter_map(listing_row).collect()
    }
}

/// Reads the first `first_batch` entries of an already-canonical directory.
///
/// The read path canonicalizes once and shares the result with the directory
/// watcher it arms before calling this (see
/// [`super::super::listing::open_streamed_listing`]), so the watcher and the
/// listing cannot disagree about which directory they describe.
pub fn open_canonical_listing(
    path: PathBuf,
    first_batch: usize,
) -> Result<DirectoryListing, FileSystemError> {
    open_canonical_listing_with(path, first_batch, false)
}

/// [`open_canonical_listing`] with an option to leave the streamed remainder on
/// lazy metadata. The head batch is always eager: it is returned as
/// `DirectoryEntry`s, which do not carry the pending marker, and its statx
/// cost is a small fraction of a directory that streams at all.
pub(crate) fn open_canonical_listing_with(
    path: PathBuf,
    first_batch: usize,
    lazy_metadata: bool,
) -> Result<DirectoryListing, FileSystemError> {
    let metadata = fs::metadata(&path)?;
    let display = path_to_string(&path);

    if !metadata.is_dir() {
        return Err(FileSystemError::NotDirectory(display));
    }

    let mut cursor = DirectoryListingCursor {
        #[cfg(windows)]
        iterator: crate::fs::local::windows_directory::WindowsDirectoryEntries::open(&path)?,
        #[cfg(target_os = "linux")]
        iterator: crate::fs::local::linux_directory::LinuxDirectoryEntries::open(&path)?,
        #[cfg(all(not(windows), not(target_os = "linux")))]
        iterator: fs::read_dir(&path)?,
        base: entry_codec::base_of(&display),
    };
    let (entries, exhausted) = cursor.take(first_batch);

    #[cfg(target_os = "linux")]
    if !exhausted && lazy_metadata {
        // On-demand lazy mode emits `d_type` rows immediately and lets the
        // shell fetch metadata for the visible viewport via
        // `LazyMetadataReader` instead of statx-ing all entries up front.
        cursor.iterator.enable_lazy_on_demand();
    }

    Ok(DirectoryListing {
        view: DirectoryView {
            path: display,
            breadcrumbs: build_breadcrumbs(&path),
            entries,
            stream_id: None,
        },
        cursor: (!exhausted).then_some(cursor),
    })
}

/// Reads a directory as one complete, sorted snapshot.
pub fn read_directory_sync(requested_path: PathBuf) -> Result<DirectoryView, FileSystemError> {
    let DirectoryListing { mut view, cursor } =
        open_canonical_listing(canonical_path(&requested_path)?, usize::MAX)?;

    if let Some(mut cursor) = cursor {
        // Unreachable with a `usize::MAX` batch size, but draining keeps the
        // two entry points equivalent if that ever changes.
        let (rest, _) = cursor.take(usize::MAX);
        view.entries.extend(rest);
        view.entries.sort_by_cached_key(entry_sort_key);
    }

    Ok(view)
}

/// Turns one raw directory entry into a listing row, or `None` when its metadata
/// cannot be read.
///
/// The kind is derived from the metadata that was read anyway rather than from
/// `DirEntry::file_type()`, so one entry costs exactly one metadata read: on
/// Unix `file_type()` is only free while the filesystem reports a usable
/// `d_type`, and falls back to the very same `lstat` otherwise.
///
/// No path: the row is a child of the directory being listed, so the base says
/// where it lives and `DirEntry::path()` never has to be called.
///
/// On Windows and Linux this is reached only by the parity tests: the walks
/// there build rows from their own enumeration data, without materialising a
/// `DirEntry`.
#[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
fn listing_row(entry: fs::DirEntry) -> Option<ListingRow> {
    let metadata = entry.metadata().ok()?;
    Some(row_from(
        entry.file_name().to_string_lossy().into_owned(),
        metadata,
    ))
}

/// The row for a child whose name and metadata are in hand.
pub(crate) fn row_from(name: String, metadata: fs::Metadata) -> ListingRow {
    let kind = entry_kind(metadata.file_type());
    let size = matches!(kind, EntryKind::File).then_some(metadata.len());
    let (hidden, read_only) = entry_state_flags(&metadata, &name);
    let executable = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            kind == EntryKind::File && (metadata.permissions().mode() & 0o111) != 0
        }
        #[cfg(not(unix))]
        {
            false
        }
    };
    let (created_at, created_fallback) = created_at_millis(&metadata);
    // The same DOS mask `FindFirstFileExW` returns; the std walk on Windows
    // reads it from the `Metadata` it already built, so the two row
    // constructors agree field for field.
    #[cfg(windows)]
    let attributes = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes()
    };
    #[cfg(not(windows))]
    let attributes = 0;

    ListingRow {
        name,
        path: None,
        kind,
        modified_at: modified_at_millis(&metadata),
        created_at,
        created_fallback,
        size,
        hidden,
        read_only,
        executable,
        // The path is not in hand here, and only the Linux walk keeps the
        // directory descriptor that makes the check cheap. The model checks
        // rows that leave it unset.
        broken_link: None,
        attributes,
        metadata_loaded: true,
        metadata_token: 0,
    }
}

/// The display entry for a child whose metadata is already in hand.
///
/// Both read paths build entries through here — the listing from a `DirEntry`, a
/// patch from the name a watcher reported — so a patched row is spelled exactly
/// like the row it replaces. That is what lets the frontend match the two up by
/// name instead of re-reading the directory to find out.
#[cfg(not(target_os = "linux"))]
fn entry_from(name: String, path: PathBuf, metadata: fs::Metadata) -> DirectoryEntry {
    // The row carries its whole spelling rather than hanging off a base: this is
    // one child whose path the caller already built, and a patch has no packet
    // to be spelled against until the frontend packs it.
    let mut row = row_from(name, metadata);
    row.path = Some(path_to_string(&path));
    row.into_entry("")
}

/// Stats exactly the named children of an already-canonical directory, one
/// answer per requested name, in the order requested.
///
/// A watcher reports a handful of names out of a listing of tens of thousands,
/// and re-reading the whole directory for them is the cost this exists to avoid.
/// `Ok(None)` is a name that no longer exists, which is the one answer that tells
/// the caller to drop its row. Any other failure fails the whole call: a listing
/// patched from a report the backend is unsure of would be wrong in a way nobody
/// would ever notice, so the caller re-reads instead.
pub fn stat_named_children(
    directory: &Path,
    names: Vec<String>,
) -> Result<Vec<Option<DirectoryEntry>>, FileSystemError> {
    #[cfg(target_os = "linux")]
    {
        stat_named_children_linux(directory, names)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let stat_one = |name: &str| -> Result<Option<DirectoryEntry>, FileSystemError> {
            let path = directory.join(name);

            // `symlink_metadata`, not `metadata`: the listing this patches was read
            // through `DirEntry::metadata()`, which does not follow the link either,
            // so a symlink has to keep reporting as one.
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(FileSystemError::Io(error.to_string())),
            };

            Ok(Some(entry_from(name.to_owned(), path, metadata)))
        };

        // The same split the listing uses: a burst that touches thousands of
        // names is exactly the batch worth spreading over threads.
        let results: Vec<Result<Option<DirectoryEntry>, FileSystemError>> =
            if batch_is_worth_splitting(names.len()) {
                names.into_par_iter().map(|name| stat_one(&name)).collect()
            } else {
                names.iter().map(|name| stat_one(name)).collect()
            };

        results.into_iter().collect()
    }
}

/// Linux stats the requested names through one directory descriptor.
///
/// The watcher patch path used to spell `directory.join(name)` and call
/// `symlink_metadata` for every name, then the Qt model statted each symlink
/// again by full path to decide whether it was broken. One `openat` plus one
/// `statx(dirfd, name)` per name answers both questions, and the row carries
/// the `broken_link` answer so the model does not repeat it.
#[cfg(target_os = "linux")]
fn stat_named_children_linux(
    directory: &Path,
    names: Vec<String>,
) -> Result<Vec<Option<DirectoryEntry>>, FileSystemError> {
    let directory_handle = super::linux_dir::Dir::open(directory)?;
    let raw = directory_handle.fd();

    let stat_one = |name: &str| -> Result<Option<DirectoryEntry>, FileSystemError> {
        let cname = CString::new(name.as_bytes())
            .map_err(|_| FileSystemError::InvalidInput("The name contains a NUL byte".into()))?;
        let stat = match super::linux_directory::statx_named(raw, &cname) {
            Ok(stat) => stat,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(FileSystemError::Io(error.to_string())),
        };

        let is_symlink = u32::from(stat.stx_mode) & libc::S_IFMT == libc::S_IFLNK;
        let broken_link =
            is_symlink.then(|| !super::linux_directory::link_target_resolves(raw, &cname));
        let mut row = super::linux_directory::row_from_stat(name.as_bytes(), &stat, broken_link);
        row.path = Some(path_to_string(&directory.join(name)));
        Ok(Some(row.into_entry("")))
    };

    let results: Vec<Result<Option<DirectoryEntry>, FileSystemError>> =
        if batch_is_worth_splitting(names.len()) {
            names.into_par_iter().map(|name| stat_one(&name)).collect()
        } else {
            names.iter().map(|name| stat_one(name)).collect()
        };

    results.into_iter().collect()
}

pub fn modified_at_millis(metadata: &fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

/// The creation time as milliseconds since the Unix epoch, and whether it is
/// the `ctime` fallback rather than a real birth time.
///
/// Windows and macOS report a birth time directly. On Linux the answer depends
/// on the file system: `statx` exposes `STATX_BTIME` on ext4/xfs/btrfs, and
/// where it is absent the inode change time is the closest thing the kernel
/// keeps. The caller gets the flag so the UI can label the fallback instead of
/// claiming the file was created when its metadata last changed.
pub fn created_at_millis(metadata: &fs::Metadata) -> (Option<u64>, bool) {
    if let Ok(created) = metadata.created()
        && let Ok(elapsed) = created.duration_since(std::time::UNIX_EPOCH)
        && let Ok(millis) = u64::try_from(elapsed.as_millis())
    {
        return (Some(millis), false);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let millis =
            i128::from(metadata.ctime()) * 1_000 + i128::from(metadata.ctime_nsec()) / 1_000_000;
        if millis >= 0 {
            return (u64::try_from(millis).ok(), true);
        }
    }

    (None, false)
}

pub fn entry_kind(file_type: fs::FileType) -> EntryKind {
    if file_type.is_dir() {
        EntryKind::Directory
    } else if file_type.is_file() {
        EntryKind::File
    } else if file_type.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    }
}

/// `(hidden, read_only)` derived from metadata already fetched during
/// listing — no extra system calls. Windows reads the DOS attribute bits;
/// Unix approximates with the dot prefix and the owner write bit.
#[cfg(windows)]
pub fn entry_state_flags(metadata: &fs::Metadata, _name: &str) -> (bool, bool) {
    use std::os::windows::fs::MetadataExt;

    let attributes = metadata.file_attributes();
    (
        attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0,
        attributes & FILE_ATTRIBUTE_READONLY.0 != 0,
    )
}

#[cfg(unix)]
pub fn entry_state_flags(metadata: &fs::Metadata, name: &str) -> (bool, bool) {
    use std::os::unix::fs::PermissionsExt;

    (
        name.starts_with('.'),
        metadata.permissions().mode() & 0o200 == 0,
    )
}

#[cfg(not(any(windows, unix)))]
pub fn entry_state_flags(_metadata: &fs::Metadata, _name: &str) -> (bool, bool) {
    (false, false)
}

pub fn build_breadcrumbs(path: &Path) -> Vec<Breadcrumb> {
    let mut ancestors = path.ancestors().collect::<Vec<_>>();
    ancestors.reverse();

    ancestors
        .into_iter()
        .map(|ancestor| Breadcrumb {
            name: ancestor
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path_to_string(ancestor)),
            path: path_to_string(ancestor),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    use super::super::properties::update_properties;
    #[cfg(windows)]
    use crate::fs::types::PropertyChanges;

    #[test]
    fn builds_clickable_breadcrumbs_from_a_path() {
        let path = std::env::temp_dir().join("dae").join("nested");
        let breadcrumbs = build_breadcrumbs(&path);

        assert_eq!(
            breadcrumbs.last().map(|item| item.path.as_str()),
            Some(path.to_string_lossy().as_ref())
        );
        assert_eq!(
            breadcrumbs.last().map(|item| item.name.as_str()),
            Some("nested")
        );
    }

    #[test]
    fn reads_entries_from_a_directory() {
        let directory =
            std::env::temp_dir().join(format!("dae-file-system-test-{}", std::process::id()));
        let nested_directory = directory.join("folder");
        let file = directory.join("file.txt");

        fs::create_dir_all(&nested_directory).expect("create test directory");
        fs::write(&file, "test").expect("create test file");

        let view = read_directory_sync(directory.clone()).expect("read test directory");
        let names = view
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["folder", "file.txt"]);

        let folder_entry = &view.entries[0];
        let file_entry = &view.entries[1];
        assert!(folder_entry.modified_at.is_some());
        assert_eq!(folder_entry.size, None);
        assert!(file_entry.modified_at.is_some());
        assert_eq!(file_entry.size, Some(4));

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)] // temp fixture, deleted right after
    fn reports_read_only_and_hidden_entry_flags() {
        let directory =
            std::env::temp_dir().join(format!("dae-entry-flags-test-{}", std::process::id()));
        let plain_file = directory.join("plain.txt");
        let read_only_file = directory.join("locked.txt");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&plain_file, "plain").expect("create plain file");
        fs::write(&read_only_file, "locked").expect("create read-only file");

        let mut permissions = fs::metadata(&read_only_file)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only_file, permissions).expect("mark file read-only");

        #[cfg(unix)]
        let hidden_file = {
            let hidden_file = directory.join(".hidden.txt");
            fs::write(&hidden_file, "hidden").expect("create hidden file");
            hidden_file
        };
        #[cfg(windows)]
        let hidden_file = {
            let hidden_file = directory.join("hidden.txt");
            fs::write(&hidden_file, "hidden").expect("create hidden file");
            update_properties(
                &hidden_file,
                &PropertyChanges {
                    hidden: Some(true),
                    ..Default::default()
                },
            )
            .expect("mark file hidden");
            hidden_file
        };

        let view = read_directory_sync(directory.clone()).expect("read test directory");
        let by_name = |name: &str| {
            view.entries
                .iter()
                .find(|entry| entry.name == name)
                .unwrap_or_else(|| panic!("entry {name} is missing from the listing"))
        };

        assert!(!by_name("plain.txt").hidden);
        assert!(!by_name("plain.txt").read_only);
        assert!(by_name("locked.txt").read_only);
        let hidden_name = hidden_file
            .file_name()
            .expect("hidden file has a name")
            .to_string_lossy()
            .into_owned();
        assert!(by_name(&hidden_name).hidden);

        // Restore writability so cleanup succeeds on every platform.
        let mut permissions = fs::metadata(&read_only_file)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&read_only_file, permissions).expect("clear read-only");

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn lists_a_batch_wide_enough_for_the_parallel_metadata_read() {
        let directory =
            std::env::temp_dir().join(format!("dae-wide-listing-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");

        // One past the parallel threshold where there is one; a wide batch
        // either way on Windows, whose threshold is deliberately absent.
        let count = PARALLEL_ENTRY_THRESHOLD.map_or(256, |threshold| threshold + 1);
        for index in 0..count {
            fs::write(directory.join(format!("entry-{index:04}.txt")), "content")
                .expect("write file");
        }

        let view = read_directory_sync(directory.clone()).expect("read wide directory");

        assert_eq!(view.entries.len(), count);
        let names = view
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "a wide batch is still sorted for display");
        assert!(
            view.entries
                .iter()
                .all(|entry| entry.size == Some(7) && entry.modified_at.is_some()),
            "every entry carries the metadata its batch read"
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The event a watcher hands over, with the fields the attribution reads.
    fn event(kind: EventKind, paths: Vec<PathBuf>) -> notify::Event {
        notify::Event {
            kind,
            paths,
            attrs: Default::default(),
        }
    }

    #[test]
    fn attributes_a_change_to_the_children_it_names() {
        let directory = Path::new("/watched/dir");

        let created = event(
            EventKind::Create(notify::event::CreateKind::File),
            vec![directory.join("new.txt")],
        );
        assert_eq!(
            changed_children(directory, &created),
            vec!["new.txt".to_owned()],
            "a new child is one row the listing can add"
        );

        // A rename arrives as both halves: the name that went away and the name
        // that appeared. Patching both is what keeps a move from leaving a row
        // that points at nothing.
        let moved = event(
            EventKind::Modify(notify::event::ModifyKind::Name(
                notify::event::RenameMode::From,
            )),
            vec![directory.join("old.txt"), directory.join("new.txt")],
        );
        assert_eq!(
            changed_children(directory, &moved),
            vec!["old.txt".to_owned(), "new.txt".to_owned()]
        );
    }

    /// Every branch that answers nothing is a branch the listing is re-read on,
    /// so the test is that none of them *pretends* to know a child.
    #[test]
    fn refuses_to_attribute_what_is_not_plainly_a_child() {
        let directory = Path::new("/watched/dir");

        let self_deleted = event(
            EventKind::Remove(notify::event::RemoveKind::Folder),
            vec![directory.to_path_buf()],
        );
        assert!(
            changed_children(directory, &self_deleted).is_empty(),
            "the watched directory itself is not a row in it"
        );

        let nested = event(
            EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Any,
            )),
            vec![directory.join("sub").join("deep.txt")],
        );
        assert!(
            changed_children(directory, &nested).is_empty(),
            "a grandchild is not attributable to one row"
        );

        for kind in [EventKind::Any, EventKind::Other] {
            let vague = event(kind.clone(), vec![directory.join("a.txt")]);
            assert!(
                changed_children(directory, &vague).is_empty(),
                "{kind:?} says nothing about what changed"
            );
        }

        let nameless = event(
            EventKind::Create(notify::event::CreateKind::File),
            Vec::new(),
        );
        assert!(
            changed_children(directory, &nameless).is_empty(),
            "an event with no path cannot name a row to keep"
        );
    }

    /// A patched row replaces the row it matches, so the two must be spelled
    /// identically — the paths are what the frontend compares, and a difference
    /// of prefix or separator would show the same file twice.
    #[test]
    fn a_patched_entry_is_spelled_exactly_like_the_listed_one() {
        let directory =
            std::env::temp_dir().join(format!("dae-entry-patch-test-{}", std::process::id()));
        let nested = directory.join("folder");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::write(directory.join("plain.txt"), "plain").expect("create file");
        fs::write(directory.join("改名的.txt"), "unicode name").expect("create unicode file");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("plain.txt", directory.join("link.txt"))
                .expect("create a working link");
            std::os::unix::fs::symlink("gone.txt", directory.join("broken.txt"))
                .expect("create a broken link");
        }

        let canonical = canonical_path(&directory).expect("canonicalize the test directory");
        let listed = read_directory_sync(canonical.clone())
            .expect("read the directory")
            .entries;

        let names: Vec<String> = listed.iter().map(|entry| entry.name.clone()).collect();
        let patched = stat_named_children(&canonical, names.clone()).expect("stat the children");

        assert_eq!(patched.len(), names.len(), "one answer per name asked for");

        for (position, name) in names.iter().enumerate() {
            let entry = patched[position].as_ref().unwrap_or_else(|| {
                panic!("{name} exists in the listing, so it must exist in the patch")
            });
            let original = listed
                .iter()
                .find(|entry| &entry.name == name)
                .expect("listed entry");

            assert_eq!(
                &entry.path, &original.path,
                "path spelling is the match key"
            );
            assert_eq!(&entry.kind, &original.kind, "a directory stays a directory");
            assert_eq!(&entry.name, &original.name);
            assert_eq!(entry.size, original.size);
            assert_eq!(entry.modified_at, original.modified_at);
            assert_eq!(entry.hidden, original.hidden);
            assert_eq!(entry.read_only, original.read_only);
            #[cfg(unix)]
            assert_eq!(
                entry.broken_link,
                (name == "link.txt")
                    .then_some(false)
                    .or_else(|| { (name == "broken.txt").then_some(true) }),
                "the patch carries the link answer instead of making the model stat again"
            );
        }

        // The name that is gone answers `None`, which is the one answer that
        // tells the caller to drop its row rather than to wait for a re-read.
        let mut with_gone = names;
        with_gone.push("no-such-file.txt".to_owned());
        let patched = stat_named_children(&canonical, with_gone).expect("stat with a missing name");
        assert!(
            patched
                .last()
                .expect("an answer for the missing name")
                .is_none(),
            "a name that is not on disk is reported as gone"
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// Prices the watcher patch half of a live refresh: `stat_named_children`
    /// for the names a burst reports against a full re-read of the same
    /// directory.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_WATCH_PATCH_BENCH=K:/dae-bench/wide \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_patching_watched_children
    /// ```
    ///
    /// The Qt model's `PATCH_LIMIT` caps a burst at 64 names — anything wider
    /// re-reads — so 64 stats is the most the current patch path can save a
    /// single event. Compare that row against `re-read`: the gap is the whole
    /// benefit a watcher returning metadata with its events could remove, minus
    /// the model's 150 ms debounce.
    #[test]
    #[ignore = "prints a watcher-patch measurement for the directory in DAE_WATCH_PATCH_BENCH"]
    fn reports_the_cost_of_patching_watched_children() {
        let Some(directory) = std::env::var_os("DAE_WATCH_PATCH_BENCH") else {
            panic!("set DAE_WATCH_PATCH_BENCH to a directory to measure");
        };
        let directory = canonical_path(Path::new(&directory)).expect("canonicalize the dataset");
        let listed = read_directory_sync(directory.clone())
            .expect("read the dataset")
            .entries;
        assert!(
            listed.len() >= 64,
            "the dataset needs at least 64 entries for the 64-name row"
        );
        let all_names: Vec<String> = listed.iter().map(|entry| entry.name.clone()).collect();

        // Spread each sample across the listing instead of taking the first N:
        // names are sorted, and the first N of a directory written in one pass
        // share everything about their location.
        let sample = |count: usize| -> Vec<String> {
            (0..count)
                .map(|index| all_names[index * all_names.len() / count].clone())
                .collect()
        };

        let median = |body: &dyn Fn()| -> u128 {
            let mut samples: Vec<u128> = Vec::new();
            for _ in 0..7 {
                let started = std::time::Instant::now();
                body();
                samples.push(started.elapsed().as_nanos());
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };
        let patch = |count: usize| {
            let names = sample(count);
            median(&|| {
                let patched =
                    stat_named_children(&directory, names.clone()).expect("stat the sample");
                std::hint::black_box(patched);
            })
        };

        let one = patch(1);
        let eight = patch(8);
        let sixty_four = patch(64);
        let re_read = median(&|| {
            std::hint::black_box(read_directory_sync(directory.clone()).expect("re-read"));
        });

        let us = |nanos: u128| nanos as f64 / 1e3;
        println!("root      {}", directory.display());
        println!("entries   {}", listed.len());
        println!("patch 1   {:>9.1} us  (1 stat + row)", us(one));
        println!("patch 8   {:>9.1} us  (8 stats + rows)", us(eight));
        println!(
            "patch 64  {:>9.1} us  (PATCH_LIMIT, 64 stats + rows)",
            us(sixty_four)
        );
        println!("re-read   {:>9.1} us  (full listing)", us(re_read));
        println!(
            "share     {:.2}%  (patch 64 / re-read, the most one event can save)",
            sixty_four as f64 / re_read as f64 * 100.0
        );
        assert!(one <= eight && eight <= sixty_four, "cost grows with names");
    }

    /// Prints what a large local listing costs, and what the enumeration under it
    /// costs on its own.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_LISTING_BENCH=<directory> \
    ///   cargo test --lib --release -- --ignored --nocapture reports_where_a_large_listing_spends_its_time
    /// ```
    ///
    /// The dataset is whatever directory the variable names;
    /// `bench/listing-pipeline prepare` writes one (35,803 entries and 120,000 are
    /// the sizes the notes here and in
    /// `docs/decisions/windows-directory-enumeration.md` are written against).
    ///
    /// The rows. `std walk` and `std rows` are the reference the metadata
    /// question is answered with: `fs::read_dir` with nothing built, then with each
    /// entry's row built from it (its metadata, its name, the row). On Windows a
    /// metadata read there is **not** a system call per entry —
    /// `DirEntry::metadata()` is served from the `WIN32_FIND_DATA` the enumeration
    /// already returned — which is why that row is a small share of the walk and
    /// why [`PARALLEL_ENTRY_THRESHOLD`] is `None` on Windows. On Linux
    /// `DirEntry::metadata()` is already `statx(dirfd, ...)` (the same request
    /// `linux_directory` makes), so `linux rows` isolates what that walk removes:
    /// the per-entry `DirEntry` allocations and the larger `getdents64` window.
    /// This `std rows` body is serial while `linux rows` splits wide batches over
    /// rayon, exactly like the shipped cursor does; compare `std streamed` against
    /// `streamed` for the shape the explorer actually calls. `std streamed` is that
    /// same shape through `fs::read_dir` (the pre-`linux_directory` path), and
    /// `streamed` is the `open_streamed_listing` plus `read_remaining_batches`
    /// shape: one `FIRST_BATCH_SIZE` head and then batches doubling to
    /// `MAX_BATCH_SIZE`. `listing` is `read_directory_sync`, the same walk read in
    /// one shot — it answers with `DirectoryEntry`s rather than packed rows, so it
    /// also carries a path per row and is the heavier of the two by design.
    ///
    /// Numbers from here and numbers from `bench/listing-pipeline` are not
    /// directly comparable: a `cargo test --lib` binary has no `main.rs`, so it
    /// runs on the system heap, while the harness (and the shipped binary)
    /// installs mimalloc, which this crate's notes measure at ~31% on a large
    /// listing. That inflates every row that allocates — `std rows` and
    /// `listing`'s paths — so the mirror harness is where the walk and ordering
    /// shapes are compared, and the `std walk`/`std rows` split is what this test
    /// is for. Compare each row against itself, before and after a change; the
    /// absolute milliseconds follow the volume's state.
    #[test]
    #[ignore = "prints measurements for the directory in DAE_LISTING_BENCH"]
    fn reports_where_a_large_listing_spends_its_time() {
        use crate::fs::listing::{FIRST_BATCH_SIZE, MAX_BATCH_SIZE};
        use std::time::Instant;

        let Some(directory) = std::env::var_os("DAE_LISTING_BENCH") else {
            panic!("set DAE_LISTING_BENCH to a directory to measure");
        };
        let path = canonical_path(Path::new(&directory)).expect("canonicalize the dataset");
        let entries = fs::read_dir(&path).expect("read the dataset").count() as u64;

        let walk = || {
            for entry in fs::read_dir(&path).expect("read the dataset") {
                std::hint::black_box(entry.expect("entry"));
            }
        };
        let rows = || {
            let mut built: Vec<ListingRow> = Vec::new();
            for entry in fs::read_dir(&path).expect("read the dataset") {
                if let Some(row) = listing_row(entry.expect("entry")) {
                    built.push(row);
                }
            }
            std::hint::black_box(built);
        };
        // The walk this build ships on Linux: one `getdents64` window at a time,
        // rows built by `statx` relative to the directory descriptor. Its batches
        // are split across threads once they are wide enough, unlike the serial
        // `std rows` body above.
        #[cfg(target_os = "linux")]
        let linux_rows = || {
            let built = super::super::linux_directory::LinuxDirectoryEntries::open(&path)
                .expect("open the dataset")
                .take_rows(usize::MAX)
                .0;
            std::hint::black_box(built);
        };
        // The lazy variant, split into the two numbers the UI sees: when the
        // rows are all out (the listing can finish and sort) and how long the
        // trailing metadata fill still has to be waited for. Joining the worker
        // after the timer keeps the next sample on an idle machine.
        #[cfg(target_os = "linux")]
        let linux_lazy_done = || -> u128 {
            let started = Instant::now();
            let mut walker = super::super::linux_directory::LinuxDirectoryEntries::open(&path)
                .expect("open the dataset");
            assert!(walker.enable_lazy(), "start the metadata worker");
            let rows = walker.take_rows(usize::MAX).0;
            let elapsed = started.elapsed().as_nanos();
            std::hint::black_box(rows);
            let updates = walker.finish_metadata();
            std::hint::black_box(updates);
            elapsed
        };
        #[cfg(target_os = "linux")]
        let linux_lazy_fill = || -> u128 {
            let mut walker = super::super::linux_directory::LinuxDirectoryEntries::open(&path)
                .expect("open the dataset");
            assert!(walker.enable_lazy(), "start the metadata worker");
            let rows = walker.take_rows(usize::MAX).0;
            std::hint::black_box(rows);
            let started = Instant::now();
            let updates = walker.finish_metadata();
            let elapsed = started.elapsed().as_nanos();
            std::hint::black_box(updates);
            elapsed
        };
        let listing = || {
            std::hint::black_box(read_directory_sync(path.clone()).expect("list the dataset"));
        };
        // One listing, walked the way `open_streamed_listing` plus
        // `read_remaining_batches` walk it.
        let drain = || -> usize {
            let listing =
                open_canonical_listing(path.clone(), FIRST_BATCH_SIZE).expect("open the listing");
            let mut rows = listing.view.entries.len();

            let Some(mut cursor) = listing.cursor else {
                return rows;
            };
            let mut batch_size = FIRST_BATCH_SIZE;
            loop {
                let (batch, exhausted) = cursor.take_rows(batch_size);
                rows += batch.len();
                if exhausted {
                    return rows;
                }
                batch_size = (batch_size * 2).min(MAX_BATCH_SIZE);
            }
        };
        // The same shape through the `std` walk, which is what `drain` did
        // before the Linux walker landed — including the per-batch ordering
        // `DirectoryListingCursor::take_rows` applies. Kept side by side so the
        // two shipped shapes can be compared in one run rather than across
        // builds.
        let drain_std = || -> usize {
            let mut iterator = fs::read_dir(&path).expect("read the dataset");
            let raw: Vec<_> = iterator
                .by_ref()
                .take(FIRST_BATCH_SIZE)
                .filter_map(Result::ok)
                .collect();
            let mut first_batch = collect_rows(raw);
            sort_rows(&mut first_batch);
            let mut rows = first_batch.len();
            let mut batch_size = FIRST_BATCH_SIZE;

            loop {
                let raw: Vec<_> = iterator
                    .by_ref()
                    .take(batch_size)
                    .filter_map(Result::ok)
                    .collect();
                if raw.is_empty() {
                    return rows;
                }
                let mut batch = collect_rows(raw);
                sort_rows(&mut batch);
                rows += batch.len();
                batch_size = (batch_size * 2).min(MAX_BATCH_SIZE);
            }
        };

        // The same shipped shape with the streamed remainder on lazy
        // metadata; the worker's output is drained after each batch, as the
        // reader does.
        #[cfg(target_os = "linux")]
        let drain_lazy = || -> usize {
            let listing = open_canonical_listing_with(path.clone(), FIRST_BATCH_SIZE, true)
                .expect("open the lazy listing");
            let mut rows = listing.view.entries.len();

            let Some(mut cursor) = listing.cursor else {
                return rows;
            };
            let mut batch_size = FIRST_BATCH_SIZE;
            loop {
                let (batch, exhausted) = cursor.take_rows(batch_size);
                rows += batch.len();
                for update in cursor.drain_metadata() {
                    std::hint::black_box(update);
                }
                if exhausted {
                    cursor.close_metadata();
                    while let Some(update) = cursor.next_metadata_blocking() {
                        std::hint::black_box(update);
                    }
                    return rows;
                }
                batch_size = (batch_size * 2).min(MAX_BATCH_SIZE);
            }
        };

        // Two warm passes, and every timed pass checked: a listing that dropped
        // rows would time faster for the wrong reason.
        for _ in 0..2 {
            assert_eq!(drain(), entries as usize);
            assert_eq!(drain_std(), entries as usize);
            #[cfg(target_os = "linux")]
            assert_eq!(drain_lazy(), entries as usize);
        }

        let median_ns = |body: &dyn Fn()| -> u128 {
            let mut samples: Vec<u128> = Vec::new();
            for _ in 0..7 {
                let started = Instant::now();
                body();
                samples.push(started.elapsed().as_nanos());
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };
        let median_returned_ns = |body: &dyn Fn() -> u128| -> u128 {
            let mut samples: Vec<u128> = Vec::new();
            for _ in 0..7 {
                samples.push(body());
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };

        let walk_ns = median_ns(&walk);
        let rows_ns = median_ns(&rows);
        #[cfg(target_os = "linux")]
        let linux_rows_ns = median_ns(&linux_rows);
        #[cfg(target_os = "linux")]
        let linux_lazy_done_ns = median_returned_ns(&linux_lazy_done);
        #[cfg(target_os = "linux")]
        let linux_lazy_fill_ns = median_returned_ns(&linux_lazy_fill);
        let listing_ns = median_ns(&listing);
        let streamed_ns = median_ns(&|| {
            assert_eq!(drain(), entries as usize);
        });
        let std_streamed_ns = median_ns(&|| {
            assert_eq!(drain_std(), entries as usize);
        });
        #[cfg(target_os = "linux")]
        let lazy_streamed_ns = median_ns(&|| {
            assert_eq!(drain_lazy(), entries as usize);
        });

        // Signed, because an ordering that costs nothing (the comparator, which
        // allocates nothing) can leave the one-shot listing under the rows it was
        // built from — the two runs are separate medians.
        let ms = |nanos: u128| nanos as f64 / 1e6;
        let walk_ms = ms(walk_ns);
        let rows_ms = ms(rows_ns);
        let listing_ms = ms(listing_ns);
        let streamed_ms = ms(streamed_ns);
        let std_streamed_ms = ms(std_streamed_ns);
        #[cfg(target_os = "linux")]
        let (linux_rows_cpu_ms, linux_lazy_cpu_ms) = {
            let cpu_ns = || -> u128 {
                let mut stamp: libc::timespec = unsafe { std::mem::zeroed() };
                unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut stamp) };
                u128::from(stamp.tv_sec as u64) * 1_000_000_000 + stamp.tv_nsec as u128
            };
            let mut eager = u128::MAX;
            let mut lazy = u128::MAX;
            for _ in 0..3 {
                let started = cpu_ns();
                linux_rows();
                eager = eager.min(cpu_ns() - started);
                let started = cpu_ns();
                let _ = linux_lazy_done();
                lazy = lazy.min(cpu_ns() - started);
            }
            (ms(eager), ms(lazy))
        };

        println!();
        println!("{entries} entries in {}", path.display());
        println!("  std walk        {walk_ms:>8.2} ms (fs::read_dir only: no rows built)");
        println!(
            "  std rows        {rows_ms:>8.2} ms (+{:.2} ms: metadata + name + row through std, {:.3} us/entry)",
            rows_ms - walk_ms,
            (rows_ms - walk_ms) * 1_000.0 / entries as f64
        );
        #[cfg(target_os = "linux")]
        println!(
            "  linux rows      {:>8.2} ms ({:.3} us/entry: getdents64 + statx(dirfd), rows built in the walk)",
            ms(linux_rows_ns),
            ms(linux_rows_ns) * 1_000.0 / entries as f64
        );
        #[cfg(target_os = "linux")]
        println!(
            "  linux lazy rows {:>8.2} ms ({:.3} us/entry: d_type rows out, metadata worker still running)",
            ms(linux_lazy_done_ns),
            ms(linux_lazy_done_ns) * 1_000.0 / entries as f64
        );
        #[cfg(target_os = "linux")]
        println!(
            "  linux lazy fill {:>8.2} ms (wait after rows for the trailing metadata batches)",
            ms(linux_lazy_fill_ns)
        );
        #[cfg(target_os = "linux")]
        println!(
            "  linux cpu       rows {linux_rows_cpu_ms:.2} ms / lazy {linux_lazy_cpu_ms:.2} ms (process CPU, metadata worker included)"
        );
        println!(
            "  std streamed    {std_streamed_ms:>8.2} ms ({:.0} entries/s: the same shape through fs::read_dir)",
            entries as f64 / (std_streamed_ms / 1e3)
        );
        println!(
            "  streamed        {streamed_ms:>8.2} ms ({:.0} entries/s: the shipped shape, {FIRST_BATCH_SIZE} head then doubling batches)",
            entries as f64 / (streamed_ms / 1e3)
        );
        #[cfg(target_os = "linux")]
        println!(
            "  streamed lazy   {:>8.2} ms ({:.0} entries/s: same shape, lazy rows + background statx)",
            ms(lazy_streamed_ns),
            entries as f64 / (ms(lazy_streamed_ns) / 1e3)
        );
        println!(
            "  listing         {listing_ms:>8.2} ms (read_directory_sync: the same walk one-shot, a path per row)"
        );
    }

    /// An empty directory is the one case where `FindFirstFileExW` fails and the
    /// listing is still correct: the pattern matches nothing, so the walk opens
    /// with no handle and reports exhaustion on its first call. Both entry points
    /// are checked, because the streaming head asks for 512 entries and the
    /// one-shot read asks for everything, and only the second would be reached by
    /// `read_directory_sync` alone.
    #[test]
    fn lists_an_empty_directory_without_a_stream() {
        let directory =
            std::env::temp_dir().join(format!("dae-empty-listing-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create an empty directory");

        let view = read_directory_sync(directory.clone()).expect("list an empty directory");
        assert!(view.entries.is_empty());
        assert!(view.stream_id.is_none());

        let listing = open_canonical_listing(
            canonical_path(&directory).expect("canonicalize the empty directory"),
            crate::fs::listing::FIRST_BATCH_SIZE,
        )
        .expect("open an empty listing");
        assert!(listing.view.entries.is_empty());
        assert!(
            listing.cursor.is_none(),
            "an empty directory has nothing left to stream"
        );

        fs::remove_dir_all(directory).expect("remove the empty directory");
    }

    #[test]
    fn returns_not_directory_for_a_file_path() {
        let file =
            std::env::temp_dir().join(format!("dae-file-system-test-{}.txt", std::process::id()));
        fs::write(&file, "test").expect("create test file");

        let error = read_directory_sync(file.clone()).expect_err("a file is not a directory");

        fs::remove_file(file).expect("remove test file");

        assert!(matches!(error, FileSystemError::NotDirectory(_)));
    }

    /// The Windows walk builds its rows from the find data instead of from a
    /// `DirEntry`, so this is the only thing that would notice the two spellings
    /// drifting apart: same kind (symlinks included, which is the part with the
    /// most rules), same size, same timestamp, same two attribute flags, same
    /// name.
    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)] // temp fixture, deleted right after
    fn the_two_walks_build_the_same_rows() {
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let directory =
            std::env::temp_dir().join(format!("dae-walk-parity-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("folder")).expect("create a nested folder");
        fs::write(directory.join("plain.txt"), "content").expect("write a file");
        fs::write(directory.join("报告 2024.txt"), "内容").expect("write a non-ASCII file");
        fs::write(directory.join("empty"), "").expect("write an empty file");
        symlink_file(directory.join("plain.txt"), directory.join("link-to-file"))
            .expect("link to a file");
        symlink_dir(directory.join("folder"), directory.join("link-to-folder"))
            .expect("link to a folder");

        let read_only = directory.join("locked.txt");
        fs::write(&read_only, "locked").expect("write a read-only file");
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions).expect("mark the file read-only");

        // Bulk, so the comparison covers ordering as well as fields: mixed case,
        // digits and a repeated prefix, which is what makes the two orderings
        // comparable over more than one pair.
        for index in 0..300 {
            let name = match index % 4 {
                0 => format!("entry-{index:03}.txt"),
                1 => format!("Entry-{index:03}.TXT"),
                2 => format!("ENTRY_{index:03}.log"),
                _ => format!("entry.{index:03}.json"),
            };
            fs::write(directory.join(name), "").expect("write a bulk file");
        }

        let canonical = canonical_path(&directory).expect("canonicalize the fixture");

        let mut std_rows = collect_rows(
            fs::read_dir(&canonical)
                .expect("read the fixture")
                .collect::<Result<Vec<_>, _>>()
                .expect("collect the fixture entries"),
        );
        sort_rows(&mut std_rows);

        let mut windows_rows =
            super::super::windows_directory::WindowsDirectoryEntries::open(&canonical)
                .expect("open the fixture")
                .take_rows(usize::MAX)
                .0;
        sort_rows(&mut windows_rows);

        let describe = |rows: &[ListingRow]| {
            rows.iter()
                .map(|row| {
                    (
                        row.name.clone(),
                        row.kind,
                        row.size,
                        row.modified_at,
                        row.hidden,
                        row.read_only,
                        row.path.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };

        let std_rows = describe(&std_rows);
        let windows_rows = describe(&windows_rows);
        assert_eq!(std_rows, windows_rows);
        // A fixture where both walks agree because both found nothing would pass
        // the comparison above for the wrong reason.
        assert_eq!(std_rows.len(), 307, "the fixture holds 307 entries");
        assert!(
            std_rows.iter().any(|row| row.1 == EntryKind::Symlink),
            "the fixture keeps a symlink for the kind rule to disagree about"
        );
        assert!(std_rows.iter().any(|row| row.5), "and a read-only flag");

        // Restore writability so cleanup succeeds.
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&read_only, permissions).expect("restore the file's permissions");
        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    /// The Linux walk builds its rows from `getdents64` records and `statx`
    /// instead of from a `DirEntry`, so this is the only thing that would
    /// notice the two spellings drifting apart: same kind (symlinks included),
    /// size, all three timestamps and the fallback flag, the two attribute
    /// flags, and the name.
    ///
    /// The two walks cannot agree on `broken_link`: `std` did not keep the
    /// directory descriptor, so the Linux answer is asserted separately below
    /// and blanked before the rows are compared.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)] // temp fixture, deleted right after
    fn the_two_linux_walks_build_the_same_rows() {
        use std::os::unix::fs::symlink;

        let directory =
            std::env::temp_dir().join(format!("dae-linux-walk-parity-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("folder")).expect("create a nested folder");
        fs::write(directory.join("plain.txt"), "content").expect("write a file");
        fs::write(directory.join("报告 2024.txt"), "内容").expect("write a non-ASCII file");
        fs::write(directory.join("empty"), "").expect("write an empty file");
        symlink("plain.txt", directory.join("link-to-file")).expect("link to a file");
        symlink("folder", directory.join("link-to-folder")).expect("link to a folder");
        symlink("missing-target", directory.join("broken")).expect("link to nothing");

        let read_only = directory.join("locked.txt");
        fs::write(&read_only, "locked").expect("write a read-only file");
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions).expect("mark the file read-only");

        fs::write(directory.join(".hidden.txt"), "hidden").expect("write a hidden file");
        let runnable = directory.join("run-tool");
        fs::write(&runnable, "#!/bin/sh\n").expect("write an executable script");
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&runnable, fs::Permissions::from_mode(0o755))
                .expect("mark the script executable");
        }

        // Bulk, so the comparison covers ordering as well as fields: mixed case,
        // digits and a repeated prefix, which is what makes the two orderings
        // comparable over more than one pair.
        for index in 0..300 {
            let name = match index % 4 {
                0 => format!("entry-{index:03}.txt"),
                1 => format!("Entry-{index:03}.TXT"),
                2 => format!("ENTRY_{index:03}.log"),
                _ => format!("entry.{index:03}.json"),
            };
            fs::write(directory.join(name), "").expect("write a bulk file");
        }

        let canonical = canonical_path(&directory).expect("canonicalize the fixture");

        let mut std_rows = collect_rows(
            fs::read_dir(&canonical)
                .expect("read the fixture")
                .collect::<Result<Vec<_>, _>>()
                .expect("collect the fixture entries"),
        );
        sort_rows(&mut std_rows);

        let mut linux_rows = super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
            .expect("open the fixture")
            .take_rows(usize::MAX)
            .0;
        sort_rows(&mut linux_rows);

        // A fixture where the walk answered nothing would pass a comparison
        // against an empty listing for the wrong reason.
        assert_eq!(std_rows.len(), 310, "the fixture holds 310 entries");
        assert!(
            std_rows.iter().any(|row| row.kind == EntryKind::Symlink),
            "the fixture keeps symlinks for the kind rule to disagree about"
        );
        assert!(
            std_rows.iter().any(|row| row.read_only),
            "and a read-only flag"
        );

        fn by_name<'a>(rows: &'a [ListingRow], name: &str) -> &'a ListingRow {
            rows.iter()
                .find(|row| row.name == name)
                .unwrap_or_else(|| panic!("{name} is missing from the listing"))
        }
        assert_eq!(
            by_name(&linux_rows, "link-to-file").broken_link,
            Some(false),
            "a link to an existing file resolves"
        );
        assert_eq!(
            by_name(&linux_rows, "link-to-folder").broken_link,
            Some(false),
            "a link to an existing folder resolves"
        );
        assert_eq!(
            by_name(&linux_rows, "broken").broken_link,
            Some(true),
            "a link to nothing is broken"
        );
        assert!(
            linux_rows
                .iter()
                .filter(|row| row.kind != EntryKind::Symlink)
                .all(|row| row.broken_link.is_none()),
            "the link question is only answered where it applies"
        );

        assert!(
            by_name(&linux_rows, "run-tool").executable,
            "an executable script sets the executable flag"
        );
        assert!(
            !by_name(&linux_rows, "plain.txt").executable,
            "a regular non-executable file does not"
        );
        assert!(
            !by_name(&linux_rows, "folder").executable,
            "a directory with +x is not marked as an executable file"
        );

        for row in &mut linux_rows {
            row.broken_link = None;
        }
        assert_eq!(std_rows, linux_rows);

        // Restore writability so cleanup succeeds.
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&read_only, permissions).expect("restore the file's permissions");
        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    /// The lazy Linux walk emits rows from `d_type` and fills their metadata
    /// asynchronously. Applying that fill to the rows must produce the same
    /// listing the eager walk builds, field for field, including symlinks.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn the_lazy_linux_walk_metadata_matches_the_eager_rows() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let directory =
            std::env::temp_dir().join(format!("dae-linux-lazy-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("folder")).expect("create a nested folder");
        fs::write(directory.join("plain.txt"), "content").expect("write a file");
        fs::write(directory.join("报告 2024.txt"), "内容").expect("write a non-ASCII file");
        fs::write(directory.join(".hidden.txt"), "hidden").expect("write a hidden file");
        symlink("plain.txt", directory.join("link-to-file")).expect("link to a file");
        symlink("folder", directory.join("link-to-folder")).expect("link to a folder");
        symlink("missing-target", directory.join("broken")).expect("link to nothing");

        let read_only = directory.join("locked.txt");
        fs::write(&read_only, "locked").expect("write a read-only file");
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions).expect("mark the file read-only");

        let runnable = directory.join("run-tool");
        fs::write(&runnable, "#!/bin/sh\n").expect("write an executable script");
        fs::set_permissions(&runnable, fs::Permissions::from_mode(0o755))
            .expect("mark the script executable");

        for index in 0..40 {
            fs::write(
                directory.join(format!("entry-{index:03}.txt")),
                if index % 2 == 0 { "even" } else { "odd!" },
            )
            .expect("write a bulk file");
        }

        let canonical = canonical_path(&directory).expect("canonicalize the fixture");
        let mut eager = super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
            .expect("open the fixture")
            .take_rows(usize::MAX)
            .0;
        sort_rows(&mut eager);

        let mut lazy = super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
            .expect("open the fixture");
        assert!(lazy.enable_lazy(), "start the metadata worker");
        let mut rows = Vec::new();
        let mut updates = Vec::new();
        loop {
            let (batch, exhausted) = lazy.take_rows(7);
            rows.extend(batch);
            updates.extend(lazy.drain_metadata().into_iter().flatten());
            if exhausted {
                updates.extend(lazy.finish_metadata().into_iter().flatten());
                break;
            }
        }

        let lazy_count = rows.len();
        assert!(rows.iter().all(|row| !row.metadata_loaded));
        let mut remaining = lazy_count;
        for update in updates {
            let Some(slot) = rows
                .iter_mut()
                .find(|row| row.metadata_token == update.metadata_token)
            else {
                panic!("metadata for an unknown token: {}", update.metadata_token);
            };
            assert!(!slot.metadata_loaded);
            slot.metadata_loaded = true;
            slot.size = update.size;
            slot.modified_at = update.modified_at;
            slot.created_at = update.created_at;
            slot.created_fallback = update.created_fallback;
            slot.read_only = update.read_only;
            slot.executable = update.executable;
            slot.broken_link = update.broken_link;
            remaining -= 1;
        }
        assert_eq!(remaining, 0, "every lazy row receives its metadata");
        for row in &mut rows {
            row.metadata_token = 0;
        }

        sort_rows(&mut rows);
        assert_eq!(rows, eager);
        assert_eq!(rows.len(), 49, "the fixture holds 49 entries");
        let broken = rows
            .iter()
            .find(|row| row.name == "broken")
            .expect("the broken symlink is listed");
        assert_eq!(broken.broken_link, Some(true));
        assert!(
            rows.iter()
                .find(|row| row.name == "run-tool")
                .is_some_and(|row| row.executable)
        );

        // Restore writability so cleanup succeeds.
        let mut permissions = fs::metadata(&read_only)
            .expect("read file metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&read_only, permissions).expect("restore the file's permissions");
        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    /// `getdents64` may return a short window, and the next call continues where
    /// the last one stopped. A fixture large enough to cross the production
    /// 128 KiB window would mean tens of thousands of files, so the walk is
    /// given a 512-byte window instead: the refill, record parsing across
    /// windows, and the tiny-batch exhaustion contract are the same code.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_small_window_enumerates_every_entry_across_refills() {
        let directory =
            std::env::temp_dir().join(format!("dae-linux-window-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture");
        for index in 0..300 {
            fs::write(directory.join(format!("entry-{index:03}.txt")), "")
                .expect("write a fixture file");
        }

        let canonical = canonical_path(&directory).expect("canonicalize the fixture");
        let (mut expected, _) =
            super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
                .expect("open the fixture")
                .take_rows(usize::MAX);
        sort_rows(&mut expected);

        let mut walker =
            super::super::linux_directory::LinuxDirectoryEntries::open_with_buffer_bytes(
                &canonical, 512,
            )
            .expect("open the fixture with a small window");
        let mut rows = Vec::new();
        loop {
            // Deliberately smaller than one window's record count, so batching
            // and refilling interleave rather than each being tested alone.
            let (batch, exhausted) = walker.take_rows(7);
            rows.extend(batch);
            if exhausted {
                break;
            }
        }
        sort_rows(&mut rows);

        assert_eq!(rows.len(), 300, "every entry survives the refills");
        assert_eq!(rows, expected);

        fs::remove_dir_all(directory).expect("remove the fixture");
    }

    /// The window the verbatim spelling in `windows_directory::search_pattern`
    /// exists for: a path long enough that `std` converts it to `\\?\...` before
    /// calling `FindFirstFileExW`, but not long enough that
    /// `types::canonical_path` keeps the prefix — so the walk is handed a legacy
    /// spelling the OS refuses past `MAX_PATH`.
    #[cfg(windows)]
    #[test]
    fn lists_a_directory_whose_path_is_at_the_max_path_boundary() {
        use std::os::windows::ffi::OsStrExt;

        let root = std::env::temp_dir().join(format!("dae-max-path-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        // Deep enough that the path lands in `248..=260` UTF-16 units, which is
        // the window where `dunce::simplified` still strips the verbatim prefix
        // and `std::fs::read_dir` would put it back on its own. The length is
        // built rather than hardcoded because the temp root and the process id
        // are not fixed.
        let mut deep = root.clone();
        while deep.as_os_str().encode_wide().count() < 230 {
            let step = deep.iter().count();
            deep.push(format!("segment-{step:04}"));
        }
        let have = deep.as_os_str().encode_wide().count();
        let last = deep
            .file_name()
            .expect("the loop pushed a segment")
            .to_string_lossy()
            .into_owned();
        let parent = deep.parent().expect("a nested path has a parent");
        deep = parent.join(format!("{last}{}", "p".repeat(250 - have)));

        let verbatim = PathBuf::from(format!(r"\\?\{}", deep.display()));
        // Creating it needs the verbatim spelling for the same reason reading it
        // does; the assertion below is about the reading.
        fs::create_dir_all(&verbatim).expect("create the deep directory");
        fs::write(verbatim.join("found.txt"), "content").expect("write a file in it");

        let canonical = canonical_path(&verbatim).expect("canonicalize the deep directory");
        let units: Vec<u16> = canonical.as_os_str().encode_wide().collect();
        assert!(
            !canonical.to_string_lossy().starts_with(r"\\?\"),
            "the fixture no longer exercises the boundary: {} units, still verbatim",
            units.len()
        );
        assert!(
            (248..=260).contains(&units.len()),
            "the fixture is {} units long, outside the boundary this test is about",
            units.len()
        );

        let view = read_directory_sync(canonical).expect("list the deep directory");
        assert_eq!(
            view.entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["found.txt"]
        );

        fs::remove_dir_all(&verbatim).expect("remove the deep directory");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn on_demand_lazy_reader_matches_eager_and_respects_cancellation() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("alpha.txt"), b"hello").expect("alpha");
        let script = dir.path().join("run.sh");
        fs::write(&script, b"#!/bin/sh\n").expect("script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        symlink("alpha.txt", dir.path().join("ok-link")).expect("ok link");
        symlink("missing", dir.path().join("bad-link")).expect("bad link");

        let canonical = canonical_path(dir.path()).expect("canonical");
        let mut eager = super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
            .expect("open eager")
            .take_rows(usize::MAX)
            .0;
        sort_rows(&mut eager);

        let mut lazy = super::super::linux_directory::LinuxDirectoryEntries::open(&canonical)
            .expect("open lazy");
        lazy.enable_lazy_on_demand();
        assert!(lazy.is_lazy_on_demand());
        assert!(!lazy.has_lazy_metadata());
        let (rows, exhausted) = lazy.take_rows(usize::MAX);
        assert!(exhausted);
        assert!(rows.iter().all(|row| !row.metadata_loaded));

        let reader = super::super::linux_directory::LazyMetadataReader::open(&canonical)
            .expect("open reader");
        let items: Vec<(u32, String)> = rows
            .iter()
            .map(|row| (row.metadata_token, row.name.clone()))
            .collect();
        let cancel = AtomicBool::new(false);
        let updates = reader.stat_batch(&items, &cancel);
        assert_eq!(updates.len(), rows.len());

        let mut filled = rows;
        for update in updates {
            let slot = filled
                .iter_mut()
                .find(|row| row.metadata_token == update.metadata_token)
                .expect("token match");
            slot.apply_metadata(update);
        }
        sort_rows(&mut filled);
        assert_eq!(filled.len(), eager.len());
        for (a, b) in filled.iter().zip(eager.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.size, b.size);
            assert_eq!(a.modified_at, b.modified_at);
            assert_eq!(a.read_only, b.read_only);
            assert_eq!(a.executable, b.executable);
            assert_eq!(a.broken_link, b.broken_link);
        }

        cancel.store(true, Ordering::Relaxed);
        assert!(reader.stat_batch(&items, &cancel).is_empty());
    }
}
