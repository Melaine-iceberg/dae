//! Whole-volume filename indexing through the USN journal — the Windows
//! half of `fs::file_index`, Everything-style: the MFT is read once at
//! startup, and every later change is answered from the journal instead of
//! a directory walk.
//!
//! Two entry points, both engine-free and both owned by the orchestrator in
//! `mod.rs`:
//!
//! * [`capable`] — a cheap probe that this process may read a fixed volume's
//!   journal at all. Journal-less volumes and non-elevated machines answer
//!   `false`, which is what routes them to the feeder crawl instead.
//! * [`start`] — sweeps every fixed NTFS/ReFS volume, hands its incremental
//!   watcher to a background thread, and answers with the volume roots that
//!   got covered. A volume the sweep cannot finish is logged and omitted
//!   from that list, so the orchestrator can hand exactly those to the
//!   feeder; being on the list means the watcher thread is already running.
//!
//! The sweep speaks file reference numbers (FRN), not paths. The canonical
//! spelling of a record therefore comes from the store: every row the sweep
//! writes carries its FRN, so the watcher resolves a record by asking for the
//! path of that FRN and falls back to `OpenFileById` — then
//! `GetFinalPathNameByHandleW` for the parent — only when no row has it yet.
//! This is what lets the watcher run without an in-memory FRN tree: the same
//! table the search reads is the name resolver, and a restart resumes from
//! the persisted journal position instead of re-reading the MFT.
//!
//! The initial sweep itself is staged and resumable: pass 1 streams directory
//! records into `sweep_dirs` (only directories stay in memory for path
//! resolution), and pass 2 streams file records straight into batched upserts
//! without building a second whole-volume tree. Each completed page advances a
//! persisted `StartFileReferenceNumber` continuation and keeps the journal
//! position captured before the scan, so an interrupted sweep resumes where it
//! stopped and the watcher still replays every change made during it.
//!
//! ReFS volumes whose `FSCTL_ENUM_USN_DATA` is unsupported (the local build
//! answers `ERROR_INVALID_FUNCTION`) still have a readable journal, so they
//! are crawled breadth-first instead of being handed to the feeder; from
//! then on the journal keeps them current, with the `OpenFileById` fallback
//! carrying the path resolution the missing rows would otherwise answer.
//!
//! Nothing propagates errors into a caller: every failure is a `log::warn!`
//! and, for a whole volume, an omission from [`start`]'s list. Journal
//! positions are persisted in the store's `volumes` table, once per second
//! and before the reader blocks, so a graceful or an abrupt stop resumes
//! incrementally.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use std::{mem::size_of, ptr, slice, thread};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA,
    ERROR_INVALID_FUNCTION, ERROR_JOURNAL_ENTRY_DELETED, GENERIC_READ, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ExtendedFileIdType, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_INFO, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo,
    FileIdType, GetDriveTypeW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    GetLogicalDrives, OPEN_EXISTING, OpenFileById,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_QUERY_USN_JOURNAL,
    FSCTL_READ_USN_JOURNAL, MFT_ENUM_DATA_V1, NTFS_VOLUME_DATA_BUFFER, READ_USN_JOURNAL_DATA_V1,
    USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V2, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
    USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, USN_RECORD_V2, USN_RECORD_V3,
};
use windows::core::{HRESULT, HSTRING, PCWSTR};

use crate::fs::file_index::store::{
    Entry, Store, SweepDir, SweepPhase, SweepScan, VolumeCursor, same_path,
};
use crate::fs::local::windows_find::{FindEntries, utf16le_bytes_to_string_lossy};

/// One `DeviceIoControl` output buffer. A megabyte amortizes the round trip
/// over thousands of records; the watcher parks on a blocking read, so the
/// extra memory is held by one thread and buys fewer wakeups on a busy disk.
const IO_BUFFER_BYTES: usize = 1024 * 1024;

/// How often the watcher may rewrite its persisted journal position while
/// records keep arriving. The read position is always written before the
/// thread blocks again, so this only coalesces bursts.
const CURSOR_PERSIST_INTERVAL: Duration = Duration::from_secs(1);

/// Store rows per upsert transaction during a sweep — the feeder's batch
/// size, so both population paths cost the same per row on huge volumes.
const UPSERT_BATCH: usize = 5_000;

/// `GetDriveTypeW`'s answer for a volume mounted in the machine. Network
/// shares and card readers are not swept: the journal CTLs would only fail
/// against them, and removable media belongs to the feeder.
const DRIVE_FIXED: u32 = 3;

/// The MFT record number NTFS always assigns its root directory (5), with the
/// 16-bit sequence-number prefix masked off — the fallback for a volume whose
/// root record does not point at itself.
const MFT_INDEX_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const ROOT_RECORD_INDEX: u64 = 5;

/// Below this MFT size a volume is swept on one handle: splitting and opening
/// extra volume handles would cost more than it saves on a small volume.
const PARALLEL_MFT_MIN_RECORDS: u64 = 16_384;

/// Upper bound on range workers for the parallel MFT scan. SQLite upserts
/// still serialize on the store's writer connection, so more threads stop
/// buying decode/enumeration overlap and only add unparked pressure.
const MAX_PARALLEL_MFT_WORKERS: usize = 8;

/// The journal reasons that can move a path: creations, deletions and both
/// halves of a rename. Content writes and metadata churn cannot change a
/// name, so the journal is asked to never even report them.
const WATCHED_REASONS: u32 = USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_RENAME_NEW_NAME;

/// How long the watcher naps when a journal read wakes without a record. The
/// blocking form of the read should never do that; the nap is the cheap
/// insurance that a driver quirk cannot turn into a spin.
const IDLE_RECHECK: Duration = Duration::from_millis(50);

/// One MFT node as the sweep learned it. The FRN is the map key; `parent`,
/// `name` and `is_dir` are everything path resolution needs.
#[derive(Clone, Debug)]
struct Node {
    parent: u128,
    name: String,
    is_dir: bool,
}

/// FRN → node. During the staged sweep it holds only directories (the file
/// pass streams straight to the store); path-resolution tests exercise files
/// through the same map.
type FrnTree = HashMap<u128, Node>;

/// One decoded `USN_RECORD_V2`/`V3`, in the same shape whether it came from
/// the sweep or the incremental journal read.
#[derive(Clone, Debug)]
struct Record {
    frn: u128,
    parent: u128,
    name: String,
    is_dir: bool,
    reason: u32,
}

/// Which record kinds a decode pass keeps. Sweep pass 1 only needs
/// directories and pass 2 only files; records of the other kind still
/// advance the stride but skip name decoding and allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeScope {
    All,
    DirectoriesOnly,
    FilesOnly,
}

impl DecodeScope {
    fn keeps(self, is_dir: bool) -> bool {
        match self {
            Self::All => true,
            Self::DirectoriesOnly => is_dir,
            Self::FilesOnly => !is_dir,
        }
    }
}

/// Where a volume's journal stands: its identity and the ends of its
/// record range. `lowest_valid_usn` is the oldest position still readable,
/// which is what gates a warm resume — a persisted position below it names
/// records the journal already discarded.
struct Journal {
    id: u64,
    next_usn: i64,
    max_usn: i64,
    lowest_valid_usn: i64,
}

/// Everything a successful coverage produced that the watcher thread needs.
struct Covered {
    root_frn: u128,
    journal_id: u64,
    start_usn: i64,
}

/// Whether any fixed volume's journal can be read in this process — the
/// orchestrator's gate between the USN path and the feeder crawl.
///
/// The store is not consulted: the probe is about the process's right to
/// read a volume device, which no amount of indexing can substitute for.
/// Opening a handle and asking for the journal state costs two round trips
/// per fixed volume and reads no records.
pub fn capable(_store: &Store) -> bool {
    for root in fixed_volume_roots() {
        if let Ok(handle) = VolumeHandle::open(&root) {
            if query_journal(handle.0).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Sweeps every fixed NTFS/ReFS volume and starts watching it, blocking until
/// the sweep part is done. Answers with the covered volume roots (`C:\`
/// spellings); a volume whose journal cannot be read — no journal, access
/// denied — is logged and omitted so the orchestrator can hand it to
/// the feeder crawl instead.
///
/// The watcher threads outlive the call and each owns its volume's share of
/// the store. A volume with a usable persisted cursor is resumed in place
/// (no sweep); otherwise `NextUsn` is captured before the sweep, so the
/// watcher replays whatever changed while the MFT was being read. Replayed
/// upserts land on rows the sweep already wrote, which is harmless.
pub fn start(store: Store) -> Vec<String> {
    let mut covered = Vec::new();
    for root in fixed_volume_roots() {
        // Failure logging happens inside `cover_volume`; here an omission
        // simply means the feeder picks the volume up.
        let Some(volume) = cover_volume(&store, &root) else {
            continue;
        };
        let watcher_store = store.clone();
        let watcher_root = root.clone();
        let spawn = thread::Builder::new()
            .name(format!("usn-journal-{}", root.trim_end_matches('\\')))
            .spawn(move || {
                crate::fs::local::thread_qos::begin_background_work();
                watch_volume(
                    watcher_store,
                    watcher_root,
                    volume.root_frn,
                    volume.journal_id,
                    volume.start_usn,
                )
            });
        if let Err(error) = spawn {
            // The sweep data still answers searches; only the live updates
            // are lost until the next start.
            log::warn!("Could not start the USN watcher for {root}: {error}");
        }
        covered.push(root);
    }
    covered
}

/// Fixed volumes (`C:\`; not network shares or card readers). The drive
/// bitmap read costs no device round trip, so an unreachable drive cannot
/// stall the enumeration.
fn fixed_volume_roots() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();

    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let root = format!("{}:\\", char::from(b'A' + index as u8));
        let mut wide: Vec<u16> = root.encode_utf16().collect();
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated and `GetDriveTypeW` only reads it.
        if unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } == DRIVE_FIXED {
            roots.push(root);
        }
    }
    roots
}

/// An open `\\.\C:` device handle, closed on drop: every path through a
/// volume ends here, and a leaked handle would pin a volume the user is
/// trying to eject.
struct VolumeHandle(HANDLE);

impl VolumeHandle {
    /// Opens the volume behind `root` for the journal CTLs. `GENERIC_READ` is
    /// what they demand; read/write sharing is what lets the system keep
    /// using the disk while it is indexed.
    fn open(root: &str) -> windows::core::Result<Self> {
        // `\\.\C:` addresses the volume device, not a directory on it.
        let device = HSTRING::from(format!(r"\\.\{}", root.trim_end_matches('\\')));
        let handle = unsafe {
            CreateFileW(
                &device,
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }?;
        crate::fs::local::thread_qos::mark_handle_low_io_priority(handle);
        Ok(Self(handle))
    }
}

impl Drop for VolumeHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateFileW` and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// The volume root's 128-bit file ID, read through a directory handle.
///
/// `GetFileInformationByHandle` (and every V2 USN record) only carries the low
/// 64 bits. `FileIdInfo` is the full identity ReFS assigns and the one a V3
/// record names, so opening the root is the only way to learn the same number
/// the swept tree is keyed by without guessing an MFT record.
fn root_file_id(root: &str) -> Option<u128> {
    let path = HSTRING::from(root);
    // `FILE_FLAG_BACKUP_SEMANTICS` is what lets the open name a directory.
    let handle = unsafe {
        CreateFileW(
            &path,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;
    let mut info = FILE_ID_INFO::default();
    let read = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    // SAFETY: the handle came from `CreateFileW` and is closed exactly once.
    unsafe {
        let _ = CloseHandle(handle);
    }
    read.ok()?;
    Some(u128::from_le_bytes(info.FileId.Identifier))
}

/// Covers one volume: journal query, warm resume or fresh population, cursor
/// persistence, `mark_root`. Each failure is logged with its reason and
/// answered with `None`, which is what routes the volume to the feeder.
///
/// A **warm resume** is the fast path: when the store already says this root
/// is covered and holds a cursor for the same journal, inside the journal's
/// still-readable range, the MFT is not read at all — the watcher simply
/// starts replaying from the persisted position. Anything unexpected falls
/// through to the cold path, whose sweep repairs whatever the cursor could
/// not vouch for.
fn cover_volume(store: &Store, root: &str) -> Option<Covered> {
    let handle = match VolumeHandle::open(root) {
        Ok(handle) => handle,
        Err(error) => {
            log::warn!("USN index skipped {root}: {error}; the crawl fallback covers it");
            return None;
        }
    };
    let journal = match query_journal(handle.0) {
        Ok(journal) => journal,
        Err(error) => {
            log::warn!("USN index skipped {root}: {error}; the crawl fallback covers it");
            return None;
        }
    };

    if let Some(cursor) = warm_cursor(store, root, &journal) {
        log::info!(
            "USN index resuming {root} at {}/{} without a sweep",
            cursor.next_usn,
            journal.next_usn
        );
        // A completed scan clears its staging; anything left belongs to a
        // scan that was superseded while the root stayed covered.
        if store.sweep_scan(root).is_some() {
            if let Err(error) = store.clear_sweep(root) {
                log::warn!("Could not clear stale sweep staging for {root}: {error}");
            }
        }
        return Some(Covered {
            root_frn: cursor.root_frn,
            journal_id: journal.id,
            start_usn: cursor.next_usn,
        });
    }

    // The journal position captured before the populate (or by the first
    // interrupted run) is at or before the sweep's own start: replaying from
    // it repeats the changes made during the sweep, which is harmless
    // (upserts and removes are idempotent) and never skips one.
    let Some((root_frn, replay_from)) = populate_volume(store, root, handle.0, &journal) else {
        // No rows to trust, so a cursor from an earlier life would resume
        // into a half-empty table. Drop it; the next start resumes the sweep
        // or sweeps again.
        store.clear_volume_cursor(root);
        return None;
    };
    if let Err(error) = store.set_volume_cursor(root, journal.id, replay_from, root_frn) {
        // The rows are queryable; only the restart is slower.
        log::warn!("Could not persist the USN position for {root}: {error}");
    }
    if let Err(error) = store.mark_root(root, true) {
        log::warn!("USN index could not mark {root} covered: {error}");
        return None;
    }
    if let Err(error) = store.clear_sweep(root) {
        log::warn!("Could not clear sweep staging for {root}: {error}");
    }
    Some(Covered {
        root_frn,
        journal_id: journal.id,
        start_usn: replay_from,
    })
}

/// The persisted position, if replaying from it is provably safe: same
/// journal, inside `[LowestValidUsn, NextUsn]`, and the root still covered.
/// Any miss costs a sweep, never a wrong index.
fn warm_cursor(store: &Store, root: &str, journal: &Journal) -> Option<VolumeCursor> {
    let cursor = store.volume_cursor(root)?;
    let resumable = cursor.journal_id == journal.id
        && cursor.next_usn >= journal.lowest_valid_usn
        && cursor.next_usn <= journal.next_usn
        && store.covered_roots().iter().any(|covered| covered == root);
    resumable.then_some(cursor)
}

/// Fills the store for one volume and answers its root FRN plus the journal
/// position from which the watcher must replay.
///
/// The MFT sweep is the normal path and is resumable across interruptions;
/// `replay_from` is the original pre-scan `NextUsn`, which for a resumed
/// multi-run scan can be older than the journal's current end. A volume whose
/// file system refuses `FSCTL_ENUM_USN_DATA` (`ERROR_INVALID_FUNCTION`, which
/// ReFS on the local build answers) still has a readable journal, so it gets
/// the parallel breadth-first crawl instead of the feeder: the journal then
/// keeps it current, and rows without an FRN are resolved through
/// `OpenFileById`.
fn populate_volume(
    store: &Store,
    root: &str,
    handle: HANDLE,
    journal: &Journal,
) -> Option<(u128, i64)> {
    let root_hint = root_file_id(root);
    match sweep_volume(store, root, handle, journal, root_hint) {
        Ok((root_frn, replay_from)) => Some((root_frn, replay_from)),
        Err(SweepError::Device(error)) if error.code() == HRESULT::from(ERROR_INVALID_FUNCTION) => {
            // ReFS hybrid: the enumeration is unsupported, but the journal is
            // not. No feeder here, because the journal can keep this volume
            // fresh — the crawl only has to supply the initial names.
            log::info!("USN sweep unsupported on {root}; using the ReFS crawl hybrid");
            if let Err(error) = store.clear_sweep(root) {
                log::warn!("Could not clear sweep staging for {root}: {error}");
            }
            if let Err(error) = crawl_volume(store, root) {
                log::warn!("ReFS crawl of {root} failed: {error}");
                return None;
            }
            // Without a swept root ID, 0 means "unknown": the watcher then
            // resolves every parent through `OpenFileById`, which is slower
            // but always correct.
            let root_frn = root_hint.unwrap_or_else(|| {
                log::warn!(
                    "Could not read the root file id of {root}; journal paths use OpenFileById"
                );
                0
            });
            Some((root_frn, journal.next_usn))
        }
        Err(SweepError::Device(error)) => {
            log::warn!("USN index skipped {root}: {error}; the crawl fallback covers it");
            None
        }
        Err(SweepError::Store(error)) => {
            log::warn!("Could not populate the USN index for {root}: {error}");
            None
        }
        Err(SweepError::MissingRoot) => {
            log::warn!("Could not find the root file id for {root}; the crawl fallback covers it");
            if let Err(error) = store.clear_sweep(root) {
                log::warn!("Could not clear sweep staging for {root}: {error}");
            }
            None
        }
    }
}

/// Shared work queue for the parallel ReFS crawl.
struct DirQueue {
    state: Mutex<DirQueueState>,
    ready: Condvar,
}

struct DirQueueState {
    pending: VecDeque<String>,
    active: usize,
    failed: bool,
}

impl DirQueue {
    fn new(first: String) -> Self {
        let mut pending = VecDeque::new();
        pending.push_back(first);
        Self {
            state: Mutex::new(DirQueueState {
                pending,
                active: 0,
                failed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn pop(&self) -> Option<String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.failed {
                return None;
            }
            if let Some(directory) = state.pending.pop_front() {
                state.active += 1;
                return Some(directory);
            }
            if state.active == 0 {
                return None;
            }
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish(&self, subdirs: Vec<String>, failed: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if failed {
            state.failed = true;
            state.pending.clear();
        } else if !state.failed {
            state.pending.extend(subdirs);
        }
        state.active -= 1;
        self.ready.notify_all();
    }
}

/// Parallel breadth-first crawl for a journal-capable volume whose MFT cannot
/// be enumerated. Rows carry no FRN — the `FindFirstFileExW` API does not
/// report one — so the watcher's `OpenFileById` fallback resolves them.
/// Unreadable directories are skipped, matching the feeder's behaviour; a
/// partially readable volume is still worth indexing.
fn crawl_volume(store: &Store, root: &str) -> rusqlite::Result<()> {
    let mut initial: Vec<Entry> = Vec::with_capacity(UPSERT_BATCH);
    initial.push(Entry {
        path: root.to_owned(),
        name: root.trim_end_matches('\\').to_owned(),
        parent: String::new(),
        is_dir: true,
        frn: None,
    });
    let queue = DirQueue::new(root.to_owned());
    let batch = Mutex::new(initial);
    let failed = AtomicBool::new(false);
    let threads = thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(12);

    let outcome: rusqlite::Result<()> = thread::scope(|scope| {
        let mut workers = Vec::with_capacity(threads);
        for _ in 0..threads {
            workers.push(scope.spawn(|| -> rusqlite::Result<()> {
                crate::fs::local::thread_qos::begin_background_work();
                while let Some(directory) = queue.pop() {
                    if failed.load(Ordering::Relaxed) {
                        queue.finish(Vec::new(), true);
                        return Ok(());
                    }
                    let mut subdirs = Vec::new();
                    let result = (|| -> rusqlite::Result<()> {
                        let Ok(mut entries) = FindEntries::open(Path::new(&directory)) else {
                            return Ok(());
                        };
                        while let Some(found) = entries.next_entry() {
                            // Following a reparse point could revisit a directory and never
                            // terminate; the sweep omits them by never having a child edge.
                            if found.is_symlink() {
                                continue;
                            }
                            let name = found.name().to_string_lossy().into_owned();
                            let path = join_component(&directory, &name);
                            let is_dir = found.is_directory();
                            if is_dir {
                                subdirs.push(path.clone());
                            }
                            let flush = {
                                let mut buffer = batch.lock().unwrap_or_else(|e| e.into_inner());
                                buffer.push(Entry {
                                    path,
                                    name,
                                    parent: directory.clone(),
                                    is_dir,
                                    frn: None,
                                });
                                if buffer.len() >= UPSERT_BATCH {
                                    Some(std::mem::take(&mut *buffer))
                                } else {
                                    None
                                }
                            };
                            if let Some(chunk) = flush {
                                store.upsert(&chunk)?;
                            }
                        }
                        Ok(())
                    })();
                    match result {
                        Ok(()) => queue.finish(subdirs, false),
                        Err(error) => {
                            failed.store(true, Ordering::Relaxed);
                            queue.finish(Vec::new(), true);
                            return Err(error);
                        }
                    }
                }
                Ok(())
            }));
        }
        let mut first_error = None;
        for worker in workers {
            match worker.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
                Err(_) => {
                    first_error.get_or_insert(rusqlite::Error::InvalidQuery);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    });
    outcome?;

    let remaining = std::mem::take(&mut *batch.lock().unwrap_or_else(|e| e.into_inner()));
    if !remaining.is_empty() {
        store.upsert(&remaining)?;
    }
    Ok(())
}

/// `FSCTL_QUERY_USN_JOURNAL`: whether this volume keeps a journal at all,
/// and where its records end. Journal-less volumes and volumes this process
/// may not open fail here, which is what routes them to the feeder.
fn query_journal(handle: HANDLE) -> windows::core::Result<Journal> {
    let mut buffer = vec![0u8; size_of::<USN_JOURNAL_DATA_V2>()];
    let mut bytes = 0u32;
    // SAFETY: `buffer` is owned output storage; `USN_JOURNAL_DATA_V2` is the
    // largest shape the CTL answers with, and every field read below sits in
    // the version-independent prefix.
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(buffer.as_mut_ptr().cast()),
            buffer.len() as u32,
            Some(&mut bytes),
            None,
        )?;
    }
    if (bytes as usize) < size_of::<USN_JOURNAL_DATA_V1>() {
        return Err(windows::core::Error::from(ERROR_INSUFFICIENT_BUFFER));
    }
    // SAFETY: the bounds check above covers the whole prefix; the read is
    // unaligned because the buffer is a byte vector.
    let state = unsafe { ptr::read_unaligned(buffer.as_ptr() as *const USN_JOURNAL_DATA_V1) };
    Ok(Journal {
        id: state.UsnJournalID,
        next_usn: state.NextUsn,
        max_usn: state.MaxUsn,
        lowest_valid_usn: state.LowestValidUsn,
    })
}

/// One `FSCTL_ENUM_USN_DATA` page: the continuation to pass as the next
/// `StartFileReferenceNumber`, plus the records that fit in the buffer.
struct MftEnumerator {
    handle: HANDLE,
    buffer: Vec<u8>,
}

impl MftEnumerator {
    fn new(handle: HANDLE) -> Self {
        Self {
            handle,
            buffer: vec![0u8; IO_BUFFER_BYTES],
        }
    }

    fn page(
        &mut self,
        start_frn: u64,
        high_usn: i64,
        scope: DecodeScope,
    ) -> windows::core::Result<Option<(u64, Vec<Record>)>> {
        let input = MFT_ENUM_DATA_V1 {
            StartFileReferenceNumber: start_frn,
            LowUsn: 0,
            HighUsn: high_usn,
            MinMajorVersion: 2,
            MaxMajorVersion: 3,
        };
        let mut bytes = 0u32;
        // SAFETY: `input` is an owned CTL input, `buffer` is output storage
        // sized for a batch of records, and `bytes` receives the count.
        let result = unsafe {
            DeviceIoControl(
                self.handle,
                FSCTL_ENUM_USN_DATA,
                Some(ptr::from_ref(&input).cast()),
                size_of::<MFT_ENUM_DATA_V1>() as u32,
                Some(self.buffer.as_mut_ptr().cast()),
                self.buffer.len() as u32,
                Some(&mut bytes),
                None,
            )
        };
        match result {
            Err(error) if error.code() == HRESULT::from(ERROR_HANDLE_EOF) => Ok(None),
            Err(error) => Err(error),
            Ok(()) => {
                if (bytes as usize) < 8 {
                    return Ok(None);
                }
                // The first 8 bytes name the record to continue from.
                let next = u64::from_le_bytes(self.buffer[..8].try_into().unwrap());
                let records = decode_records(&self.buffer[8..bytes as usize], scope);
                Ok(Some((next, records)))
            }
        }
    }
}

/// One page source over the MFT, implemented by the real volume enumerator
/// and by test fixtures. A range worker owns its own pager (and therefore its
/// own volume handle/query buffer).
trait MftPager {
    fn page(
        &mut self,
        start_frn: u64,
        high_usn: i64,
        scope: DecodeScope,
    ) -> windows::core::Result<Option<(u64, Vec<Record>)>>;
}

impl MftPager for MftEnumerator {
    fn page(
        &mut self,
        start_frn: u64,
        high_usn: i64,
        scope: DecodeScope,
    ) -> windows::core::Result<Option<(u64, Vec<Record>)>> {
        MftEnumerator::page(self, start_frn, high_usn, scope)
    }
}

/// One range worker's own volume handle plus its MFT enumerator. `VolumeHandle`
/// is declared second so the enumerator (which only borrows the raw handle
/// value) is dropped first.
struct VolumePager {
    enumerator: MftEnumerator,
    _volume: VolumeHandle,
}

impl VolumePager {
    fn open(root: &str) -> Result<Self, SweepError> {
        let volume = VolumeHandle::open(root)?;
        Ok(Self {
            enumerator: MftEnumerator::new(volume.0),
            _volume: volume,
        })
    }
}

impl MftPager for VolumePager {
    fn page(
        &mut self,
        start_frn: u64,
        high_usn: i64,
        scope: DecodeScope,
    ) -> windows::core::Result<Option<(u64, Vec<Record>)>> {
        self.enumerator.page(start_frn, high_usn, scope)
    }
}

/// One inclusive-start / exclusive-end slice of MFT record indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MftRange {
    start_index: u64,
    end_index: u64,
}

/// The 48-bit MFT record index inside an FRN (the high 16 bits are the NTFS
/// sequence number and are not part of the ordering).
fn frn_index(frn: u128) -> u64 {
    (frn as u64) & MFT_INDEX_MASK
}

/// `MftValidDataLength / BytesPerFileRecordSegment` — an upper bound on the
/// record indices the pre-scan MFT holds. `None` on a filesystem that does
/// not answer the NTFS geometry ioctl (ReFS, where enumeration is unsupported
/// anyway) or when the geometry is degenerate.
fn query_mft_record_count(handle: HANDLE) -> Option<u64> {
    let mut data = NTFS_VOLUME_DATA_BUFFER::default();
    let mut bytes = 0u32;
    // SAFETY: `data` is a correctly-sized output buffer for the CTL.
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some((&mut data as *mut NTFS_VOLUME_DATA_BUFFER).cast()),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut bytes),
            None,
        )
    }
    .ok()?;
    let record_bytes = data.BytesPerFileRecordSegment as u64;
    let valid_bytes = u64::try_from(data.MftValidDataLength).ok()?;
    if record_bytes == 0 || valid_bytes == 0 {
        return None;
    }
    Some(valid_bytes.div_ceil(record_bytes))
}

/// How many range workers a sweep may use. Defaults to one: real C: profiling
/// showed DeviceIoControl+decode at ~1 s per pass while the serialized SQLite
/// upsert is ~60 s, so range parallelism adds handles and contention without
/// a wall-clock win. `DAE_USN_SWEEP_WORKERS=N` opts in for A/B measurement.
fn parallel_mft_workers() -> usize {
    if let Ok(text) = std::env::var("DAE_USN_SWEEP_WORKERS")
        && let Ok(count) = text.parse::<usize>()
    {
        return count.min(MAX_PARALLEL_MFT_WORKERS);
    }
    1
}

/// Splits `[start_index, ..)` over `workers` ranges. The last range has no
/// upper bound: the MFT can grow after the geometry query, and those records
/// should still be seen rather than silently dropped. A start already past
/// the geometry still yields one unbounded range.
fn split_mft_ranges(start_index: u64, record_count: u64, workers: usize) -> Vec<MftRange> {
    let workers = workers.max(1);
    if start_index >= record_count {
        return vec![MftRange {
            start_index,
            end_index: u64::MAX,
        }];
    }
    let span = record_count - start_index;
    let chunk = span.div_ceil(workers as u64).max(1);
    let mut ranges = Vec::new();
    let mut start = start_index;
    while start < record_count {
        let end = start.saturating_add(chunk);
        if end >= record_count {
            ranges.push(MftRange {
                start_index: start,
                end_index: u64::MAX,
            });
            break;
        }
        ranges.push(MftRange {
            start_index: start,
            end_index: end,
        });
        start = end;
    }
    ranges
}

/// The lowest cursor among all ranges, returned as the full FRN that belongs
/// to it. Every record index below the returned cursor has been staged or
/// committed, so persisting this cursor is a safe sequential resume point
/// even when the ranges finish out of order.
fn min_progress_frn(cursors: &[u64]) -> u64 {
    let mut best = cursors[0];
    let mut best_index = frn_index(u128::from(best));
    for &cursor in &cursors[1..] {
        let index = frn_index(u128::from(cursor));
        if index < best_index {
            best = cursor;
            best_index = index;
        }
    }
    best
}

/// Walks one MFT range page by page, keeping only records inside the range.
/// `on_page` receives the range's new progress cursor and whether the range
/// is complete; completion uses `record_count` as the "range done" sentinel
/// so the min-cursor calculation never stalls on a finished lower range.
fn walk_mft_range(
    pager: &mut dyn MftPager,
    range: MftRange,
    record_count: u64,
    high_usn: i64,
    scope: DecodeScope,
    failed: &AtomicBool,
    mut on_page: impl FnMut(u64, Vec<Record>, bool) -> Result<(), SweepError>,
) -> Result<(), SweepError> {
    let mut cursor = range.start_index;
    loop {
        if failed.load(Ordering::Relaxed) {
            return Ok(());
        }
        match pager.page(cursor, high_usn, scope) {
            Ok(None) => {
                on_page(record_count, Vec::new(), true)?;
                return Ok(());
            }
            Ok(Some((next, records))) => {
                let next_index = frn_index(u128::from(next));
                let current_index = frn_index(u128::from(cursor));
                if next_index <= current_index {
                    return Err(SweepError::Device(windows::core::Error::from(
                        ERROR_INVALID_DATA,
                    )));
                }
                let done = next_index >= range.end_index;
                let records = records
                    .into_iter()
                    .filter(|record| {
                        let index = frn_index(record.frn);
                        index >= range.start_index && index < range.end_index
                    })
                    .collect::<Vec<_>>();
                let cursor_value = if done { record_count } else { next };
                on_page(cursor_value, records, done)?;
                if done || failed.load(Ordering::Relaxed) {
                    return Ok(());
                }
                cursor = next;
            }
            Err(error) => return Err(SweepError::Device(error)),
        }
    }
}

fn record_worker_error(slot: &Mutex<Option<SweepError>>, failed: &AtomicBool, error: SweepError) {
    failed.store(true, Ordering::Relaxed);
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = Some(error);
    }
}

fn take_worker_error(slot: Mutex<Option<SweepError>>) -> Result<(), SweepError> {
    match slot.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Parallel pass 1: range workers enumerate directories concurrently and
/// stage each page through the same `append_sweep_dirs` transaction the
/// sequential path uses, advancing the persisted cursor to the min progress
/// across ranges after every page.
fn sweep_dirs_parallel(
    store: &Store,
    root: &str,
    ranges: &[MftRange],
    record_count: u64,
    high_usn: i64,
    open_pager: &(dyn Fn() -> Result<Box<dyn MftPager>, SweepError> + Sync),
) -> Result<(), SweepError> {
    let progress = Mutex::new(
        ranges
            .iter()
            .map(|range| range.start_index)
            .collect::<Vec<u64>>(),
    );
    let failed = AtomicBool::new(false);
    let first_error = Mutex::new(None);
    thread::scope(|scope| {
        for (index, range) in ranges.iter().enumerate() {
            let progress = &progress;
            let failed = &failed;
            let first_error = &first_error;
            let _ = scope.spawn(move || {
                crate::fs::local::thread_qos::begin_background_work();
                let mut pager = match open_pager() {
                    Ok(pager) => pager,
                    Err(error) => {
                        record_worker_error(first_error, failed, error);
                        return;
                    }
                };
                let result = walk_mft_range(
                    pager.as_mut(),
                    *range,
                    record_count,
                    high_usn,
                    DecodeScope::DirectoriesOnly,
                    failed,
                    |cursor, records, _done| {
                        let mut page_dirs = Vec::new();
                        for record in records {
                            if record.is_dir {
                                page_dirs.push(SweepDir {
                                    frn: record.frn,
                                    parent: record.parent,
                                    name: record.name,
                                });
                            }
                        }
                        let mut cursors = progress.lock().unwrap_or_else(|e| e.into_inner());
                        cursors[index] = cursor;
                        let next = min_progress_frn(&cursors);
                        store.append_sweep_dirs(root, &page_dirs, next)?;
                        Ok(())
                    },
                );
                if let Err(error) = result {
                    record_worker_error(first_error, failed, error);
                }
            });
        }
    });
    take_worker_error(first_error)
}

/// Parallel pass 2: range workers enumerate files concurrently, resolve their
/// parents through the shared directory map, and upsert batches. The store's
/// writer connection still serializes transactions; the parallel win is
/// DeviceIoControl + decoding + path construction outside that lock.
#[allow(clippy::too_many_arguments)]
fn sweep_files_parallel(
    store: &Store,
    root: &str,
    root_frn: u128,
    paths: &HashMap<u128, String>,
    ranges: &[MftRange],
    record_count: u64,
    high_usn: i64,
    open_pager: &(dyn Fn() -> Result<Box<dyn MftPager>, SweepError> + Sync),
) -> Result<(), SweepError> {
    let progress = Mutex::new(
        ranges
            .iter()
            .map(|range| range.start_index)
            .collect::<Vec<u64>>(),
    );
    let failed = AtomicBool::new(false);
    let first_error = Mutex::new(None);
    thread::scope(|scope| {
        for (index, range) in ranges.iter().enumerate() {
            let progress = &progress;
            let failed = &failed;
            let first_error = &first_error;
            let _ = scope.spawn(move || {
                crate::fs::local::thread_qos::begin_background_work();
                let mut pager = match open_pager() {
                    Ok(pager) => pager,
                    Err(error) => {
                        record_worker_error(first_error, failed, error);
                        return;
                    }
                };
                let result = walk_mft_range(
                    pager.as_mut(),
                    *range,
                    record_count,
                    high_usn,
                    DecodeScope::FilesOnly,
                    failed,
                    |cursor, records, _done| {
                        commit_file_page(store, root_frn, paths, records)?;
                        let mut cursors = progress.lock().unwrap_or_else(|e| e.into_inner());
                        cursors[index] = cursor;
                        let next = min_progress_frn(&cursors);
                        store.advance_sweep(root, next)?;
                        Ok(())
                    },
                );
                if let Err(error) = result {
                    record_worker_error(first_error, failed, error);
                }
            });
        }
    });
    take_worker_error(first_error)
}

/// One pass 2 page: resolve each file through `paths` and commit it in batches.
fn commit_file_page(
    store: &Store,
    root_frn: u128,
    paths: &HashMap<u128, String>,
    records: Vec<Record>,
) -> Result<(), SweepError> {
    let mut batch: Vec<Entry> = Vec::with_capacity(UPSERT_BATCH);
    for record in records {
        if record.is_dir || record.frn == root_frn {
            continue;
        }
        let Some(parent) = paths.get(&record.parent) else {
            continue;
        };
        let path = join_component(parent, &record.name);
        batch.push(Entry {
            path,
            name: record.name,
            parent: parent.clone(),
            is_dir: false,
            frn: Some(record.frn),
        });
        if batch.len() >= UPSERT_BATCH {
            store.upsert(&batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        store.upsert(&batch)?;
    }
    Ok(())
}

/// Creates or resumes the persisted sweep row for `root` and answers the
/// replay anchor (`next_usn` captured before the scan). Kept separate so the
/// sequential and parallel sweeps share one resume policy.
fn begin_sweep(
    store: &Store,
    root: &str,
    journal: &Journal,
) -> Result<(SweepScan, i64), SweepError> {
    let scan = match store.sweep_scan(root) {
        Some(existing) if resumable_scan(&existing, journal) => existing,
        existing => {
            if existing.is_some() {
                // Partial rows from an abandoned scan must not outlive the
                // restart: the fresh pass rewrites the volume cleanly.
                store.forget_root(root)?;
            }
            store.clear_sweep(root)?;
            let fresh = SweepScan {
                journal_id: journal.id,
                max_usn: journal.max_usn,
                next_usn: journal.next_usn,
                phase: SweepPhase::Dirs,
                next_frn: 0,
                root_frn: None,
            };
            store.set_sweep_scan(root, &fresh)?;
            fresh
        }
    };
    let replay_from = scan.next_usn;
    Ok((scan, replay_from))
}

/// Finishes pass 1: resolves the root, upserts the directory tree, and moves
/// the persisted scan to pass 2.
fn finish_dir_pass(
    store: &Store,
    root: &str,
    root_hint: Option<u128>,
    dirs: &FrnTree,
    scan: &mut SweepScan,
) -> Result<(u128, HashMap<u128, String>), SweepError> {
    // The real 128-bit root ID is what ReFS V3 records name. NTFS's
    // enumeration omits the root record itself on some builds, so the
    // root is also usable when the directory tree only names it as a
    // parent; the tree-shape fallback covers a missing `FileIdInfo`.
    let root_frn = root_hint
        .filter(|frn| tree_names_root(dirs, *frn))
        .or_else(|| find_root_frn(dirs))
        .ok_or(SweepError::MissingRoot)?;
    let paths = upsert_tree(store, root, root_frn, dirs)?;
    scan.phase = SweepPhase::Files;
    scan.next_frn = 0;
    scan.root_frn = Some(root_frn);
    store.set_sweep_scan(root, scan)?;
    Ok((root_frn, paths))
}

/// Sequential pass 1, one page at a time, staging each page and advancing
/// the persisted cursor atomically.
fn run_dir_pages(
    store: &Store,
    root: &str,
    scan: &mut SweepScan,
    page: &mut impl FnMut(u64, i64, DecodeScope) -> windows::core::Result<Option<(u64, Vec<Record>)>>,
) -> Result<(), SweepError> {
    loop {
        match page(scan.next_frn, scan.max_usn, DecodeScope::DirectoriesOnly) {
            Ok(None) => return Ok(()),
            Ok(Some((next, records))) => {
                let mut page_dirs = Vec::new();
                for record in records {
                    if !record.is_dir {
                        continue;
                    }
                    page_dirs.push(SweepDir {
                        frn: record.frn,
                        parent: record.parent,
                        name: record.name,
                    });
                }
                store.append_sweep_dirs(root, &page_dirs, next)?;
                scan.next_frn = next;
            }
            Err(error) => return Err(SweepError::Device(error)),
        }
    }
}

/// Sequential pass 2, streaming pages straight into batched upserts.
fn run_file_pages(
    store: &Store,
    root: &str,
    root_frn: u128,
    paths: &HashMap<u128, String>,
    scan: &mut SweepScan,
    page: &mut impl FnMut(u64, i64, DecodeScope) -> windows::core::Result<Option<(u64, Vec<Record>)>>,
) -> Result<(), SweepError> {
    loop {
        match page(scan.next_frn, scan.max_usn, DecodeScope::FilesOnly) {
            Ok(None) => return Ok(()),
            Ok(Some((next, records))) => {
                commit_file_page(store, root_frn, paths, records)?;
                store.advance_sweep(root, next)?;
                scan.next_frn = next;
            }
            Err(error) => return Err(SweepError::Device(error)),
        }
    }
}

#[derive(Debug)]
enum SweepError {
    Device(windows::core::Error),
    Store(rusqlite::Error),
    MissingRoot,
}

impl From<windows::core::Error> for SweepError {
    fn from(error: windows::core::Error) -> Self {
        Self::Device(error)
    }
}

impl From<rusqlite::Error> for SweepError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error)
    }
}

/// Whether an interrupted scan can still be continued safely: same journal,
/// still inside its readable range, and the journal position captured before
/// the scan has not been deleted yet.
fn resumable_scan(scan: &SweepScan, journal: &Journal) -> bool {
    scan.journal_id == journal.id
        && scan.max_usn <= journal.max_usn
        && scan.next_usn >= journal.lowest_valid_usn
        && scan.next_usn <= journal.next_usn
        && match scan.phase {
            SweepPhase::Dirs => scan.root_frn.is_none(),
            SweepPhase::Files => scan.root_frn.is_some(),
        }
}

fn staged_dirs(store: &Store, root: &str) -> rusqlite::Result<FrnTree> {
    let mut dirs = FrnTree::new();
    for dir in store.load_sweep_dirs(root)? {
        dirs.insert(
            dir.frn,
            Node {
                parent: dir.parent,
                name: dir.name,
                is_dir: true,
            },
        );
    }
    Ok(dirs)
}

fn sweep_volume(
    store: &Store,
    root: &str,
    handle: HANDLE,
    journal: &Journal,
    root_hint: Option<u128>,
) -> Result<(u128, i64), SweepError> {
    let mut enumerator = MftEnumerator::new(handle);
    let workers = parallel_mft_workers();
    if let Some(record_count) = query_mft_record_count(handle)
        && workers > 1
        && record_count >= PARALLEL_MFT_MIN_RECORDS
    {
        let open_pager =
            || -> Result<Box<dyn MftPager>, SweepError> { Ok(Box::new(VolumePager::open(root)?)) };
        return sweep_with_parallel_ranges(
            store,
            root,
            root_hint,
            journal,
            record_count,
            workers,
            &open_pager,
            |start_frn, high_usn, scope| enumerator.page(start_frn, high_usn, scope),
        );
    }
    sweep_with_pages(
        store,
        root,
        root_hint,
        journal,
        |start_frn, high_usn, scope| enumerator.page(start_frn, high_usn, scope),
    )
}

/// Two-pass, resumable MFT sweep.
///
/// Pass 1 enumerates directories only and stages them in `sweep_dirs` one
/// page at a time (the cursor and staged rows share a transaction), then
/// resolves and upserts the directory rows. Pass 2 enumerates again and
/// streams files straight into batched upserts, resolving each file's parent
/// through the resolved directory map instead of keeping every node and path
/// in memory. Each pass decodes only the names it keeps (directories in pass
/// 1, files in pass 2), so the other kind skips UTF-16 decoding and its
/// allocation while still advancing the record stride. Every completed page
/// advances the persisted continuation; an interrupted run resumes from it
/// with the original pre-scan journal position, so the watcher replays all
/// changes made while the scan was in progress.
fn sweep_with_pages(
    store: &Store,
    root: &str,
    root_hint: Option<u128>,
    journal: &Journal,
    mut page: impl FnMut(u64, i64, DecodeScope) -> windows::core::Result<Option<(u64, Vec<Record>)>>,
) -> Result<(u128, i64), SweepError> {
    let (mut scan, replay_from) = begin_sweep(store, root, journal)?;

    let (root_frn, paths) = if scan.phase == SweepPhase::Dirs {
        run_dir_pages(store, root, &mut scan, &mut page)?;
        let dirs = staged_dirs(store, root)?;
        finish_dir_pass(store, root, root_hint, &dirs, &mut scan)?
    } else {
        let root_frn = scan.root_frn.ok_or(SweepError::MissingRoot)?;
        let dirs = staged_dirs(store, root)?;
        // Another populator (the feeder fallback after a failed sweep, or a
        // watcher rescan) may have replaced directory rows with FRN-less
        // copies while this scan was interrupted; re-upsert them so the file
        // pass still leaves every directory carrying its FRN.
        let paths = upsert_tree(store, root, root_frn, &dirs)?;
        (root_frn, paths)
    };

    run_file_pages(store, root, root_frn, &paths, &mut scan, &mut page)?;
    Ok((root_frn, replay_from))
}

/// The parallel counterpart to [`sweep_with_pages`]: same staged two-pass
/// state machine and resumability, but each pass splits the remaining MFT
/// record-index span into ranges that workers enumerate concurrently on their
/// own volume handles. Progress is persisted as the min cursor across ranges,
/// so an interrupted run resumes safely from the lowest not-yet-covered
/// record; any worker error falls back to the sequential page closure on the
/// caller's already-open handle, keeping a provider quirk from losing data.
#[allow(clippy::too_many_arguments)]
fn sweep_with_parallel_ranges(
    store: &Store,
    root: &str,
    root_hint: Option<u128>,
    journal: &Journal,
    record_count: u64,
    workers: usize,
    open_pager: &(dyn Fn() -> Result<Box<dyn MftPager>, SweepError> + Sync),
    mut page: impl FnMut(u64, i64, DecodeScope) -> windows::core::Result<Option<(u64, Vec<Record>)>>,
) -> Result<(u128, i64), SweepError> {
    let (mut scan, replay_from) = begin_sweep(store, root, journal)?;

    let (root_frn, paths) = if scan.phase == SweepPhase::Dirs {
        let ranges = split_mft_ranges(frn_index(u128::from(scan.next_frn)), record_count, workers);
        if let Err(error) =
            sweep_dirs_parallel(store, root, &ranges, record_count, scan.max_usn, open_pager)
        {
            log::info!("Parallel MFT directory scan fell back to sequential: {error:?}");
            if let Some(progress) = store.sweep_scan(root) {
                scan.next_frn = progress.next_frn;
            }
            run_dir_pages(store, root, &mut scan, &mut page)?;
        }
        let dirs = staged_dirs(store, root)?;
        finish_dir_pass(store, root, root_hint, &dirs, &mut scan)?
    } else {
        let root_frn = scan.root_frn.ok_or(SweepError::MissingRoot)?;
        let dirs = staged_dirs(store, root)?;
        let paths = upsert_tree(store, root, root_frn, &dirs)?;
        (root_frn, paths)
    };

    let ranges = split_mft_ranges(frn_index(u128::from(scan.next_frn)), record_count, workers);
    if let Err(error) = sweep_files_parallel(
        store,
        root,
        root_frn,
        &paths,
        &ranges,
        record_count,
        scan.max_usn,
        open_pager,
    ) {
        log::info!("Parallel MFT file scan fell back to sequential: {error:?}");
        if let Some(progress) = store.sweep_scan(root) {
            scan.next_frn = progress.next_frn;
        }
        run_file_pages(store, root, root_frn, &paths, &mut scan, &mut page)?;
    }
    Ok((root_frn, replay_from))
}

/// Whether `root_frn` is the root the swept tree is keyed by.
///
/// Some NTFS builds omit the root record from `FSCTL_ENUM_USN_DATA` while its
/// children still name it as their parent, so a parent edge is as conclusive
/// as the record itself. An empty tree has no conflicting evidence and loses
/// nothing by accepting the handle's answer.
fn tree_names_root(tree: &FrnTree, root_frn: u128) -> bool {
    tree.is_empty()
        || tree.contains_key(&root_frn)
        || tree.values().any(|node| node.parent == root_frn)
}

/// The volume root's FRN. On NTFS the root directory record points at itself;
/// the MFT-record-5 convention is the fallback. Either answer is
/// deterministic (lowest FRN wins), so two sweeps of one volume agree.
fn find_root_frn(tree: &FrnTree) -> Option<u128> {
    let mut self_parented: Option<u128> = None;
    for (&frn, node) in tree.iter() {
        if node.parent == frn {
            self_parented = Some(match self_parented {
                Some(found) => found.min(frn),
                None => frn,
            });
        }
    }
    if let Some(frn) = self_parented {
        return Some(frn);
    }
    // The MFT-record-5 convention is NTFS-only; a ReFS ID that happens to end
    // in 5 must not be mistaken for the root, so the high 64 bits stay zero.
    tree.iter().find_map(|(&frn, node)| {
        (node.is_dir && frn <= u64::MAX as u128 && frn as u64 & MFT_INDEX_MASK == ROOT_RECORD_INDEX)
            .then_some(frn)
    })
}

/// Every reachable path in one pass: each unresolved node's parents are
/// walked until one already has a path, then the walked chain resolves in a
/// single unwind. Every node is walked at most once, so a sweep of five
/// million records stays linear instead of re-walking each file's ancestry.
fn resolve_tree(root_path: &str, root_frn: u128, tree: &FrnTree) -> HashMap<u128, String> {
    let mut paths: HashMap<u128, String> = HashMap::with_capacity(tree.len());
    paths.insert(root_frn, root_path.to_owned());
    let mut dead: HashSet<u128> = HashSet::new();

    for (&start, _) in tree.iter() {
        if paths.contains_key(&start) || dead.contains(&start) {
            continue;
        }
        // Walk until a node with a known path, a node known unreachable, or
        // a step off the tree (a revisit means the chain loops).
        let mut chain: Vec<u128> = Vec::new();
        let mut current = start;
        while !paths.contains_key(&current)
            && !dead.contains(&current)
            && !chain.contains(&current)
            && tree.contains_key(&current)
        {
            chain.push(current);
            current = tree[&current].parent;
        }
        if let Some(base) = paths.get(&current).cloned() {
            let mut path = base;
            for &frn in chain.iter().rev() {
                let node = &tree[&frn];
                if !path.ends_with('\\') {
                    path.push('\\');
                }
                path.push_str(&node.name);
                paths.insert(frn, path.clone());
            }
        } else {
            // Cycles, missing parents and chains through other unreachable
            // nodes all land here together.
            dead.extend(chain);
        }
    }
    paths
}

/// One name under a resolved directory path, native separator between.
fn join_component(base: &str, name: &str) -> String {
    let mut path = String::with_capacity(base.len() + name.len() + 1);
    path.push_str(base);
    if !path.ends_with('\\') {
        path.push('\\');
    }
    path.push_str(name);
    path
}

/// What one journal record means for the index. A delete outranks its
/// companion reasons; a rename splits into the old spelling (row removal)
/// and the new one (row insert, or a subtree move).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Plan {
    delete: bool,
    remove_old: bool,
    upsert: bool,
}

/// Classifies a record by its reason bits. A `USN_REASON_FILE_DELETE` wins
/// over anything else on the same record, so a file created and deleted
/// before its close still classifies as gone.
fn classify_record(reason: u32) -> Plan {
    if reason & USN_REASON_FILE_DELETE != 0 {
        return Plan {
            delete: true,
            ..Plan::default()
        };
    }
    Plan {
        delete: false,
        remove_old: reason & USN_REASON_RENAME_OLD_NAME != 0,
        upsert: reason & (USN_REASON_RENAME_NEW_NAME | USN_REASON_FILE_CREATE) != 0,
    }
}

/// Follows one volume's journal until the journal dies. Never returns while
/// the volume stays readable: `ReadUsnJournal` with `BytesToWaitFor: 1` parks
/// the thread until the system writes the next record, so an idle disk costs
/// nothing.
///
/// Paths are resolved through the store rather than a tree held here: a
/// record's FRN names its row, and a parent the index has not seen yet is
/// opened by ID. The recorded journal position is persisted as it advances
/// (rate-limited, and always before the thread sleeps on an empty read), so a
/// restart resumes instead of re-sweeping.
fn watch_volume(store: Store, root: String, mut root_frn: u128, journal_id: u64, start_usn: i64) {
    let handle = match VolumeHandle::open(&root) {
        Ok(handle) => handle,
        Err(error) => {
            log::warn!("USN watcher for {root} could not reopen the volume: {error}");
            return;
        }
    };
    let mut read = READ_USN_JOURNAL_DATA_V1 {
        StartUsn: start_usn,
        ReasonMask: WATCHED_REASONS,
        ReturnOnlyOnClose: 0,
        // The blocking form: no records yet means wait, not poll.
        Timeout: 0,
        BytesToWaitFor: 1,
        UsnJournalID: journal_id,
        MinMajorVersion: 2,
        MaxMajorVersion: 3,
    };
    let mut buffer = vec![0u8; IO_BUFFER_BYTES];
    // Renames arrive as two records. A directory's old spelling is kept here
    // until its new-name record turns it into one subtree move; memory-only,
    // because a lost pair degrades to two independent row operations, which
    // the next sweep repairs.
    let mut pending_renames: HashMap<u128, String> = HashMap::new();
    let mut dirty = false;
    let mut last_persist = Instant::now();

    loop {
        // The read below may park until the next change arrives, so a
        // position the throttle is still holding must reach disk before it:
        // otherwise an idle volume keeps the newest position in memory only.
        if dirty {
            persist_cursor(&store, &root, journal_id, read.StartUsn, root_frn);
            dirty = false;
            last_persist = Instant::now();
        }
        let mut bytes = 0u32;
        // SAFETY: `read` is an owned CTL input, `buffer` is output storage
        // sized for a batch of records, and `bytes` receives the count.
        let result = unsafe {
            DeviceIoControl(
                handle.0,
                FSCTL_READ_USN_JOURNAL,
                Some(ptr::from_ref(&read).cast()),
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                Some(&mut bytes),
                None,
            )
        };
        match result {
            Ok(()) => {
                if (bytes as usize) <= 8 {
                    thread::sleep(IDLE_RECHECK);
                    continue;
                }
                // The first 8 bytes are where the next read continues.
                read.StartUsn = i64::from_le_bytes(buffer[..8].try_into().unwrap());
                for record in decode_records(&buffer[8..bytes as usize], DecodeScope::All) {
                    apply_record(&store, &root, handle.0, &mut pending_renames, record);
                }
                dirty = true;
                if last_persist.elapsed() >= CURSOR_PERSIST_INTERVAL {
                    persist_cursor(&store, &root, journal_id, read.StartUsn, root_frn);
                    dirty = false;
                    last_persist = Instant::now();
                }
            }
            Err(error) if error.code() == HRESULT::from(ERROR_JOURNAL_ENTRY_DELETED) => {
                // The journal wrapped past the read position: the replay
                // window is gone, so rebuild from a fresh sweep instead of
                // trusting a partial history.
                log::warn!("USN journal for {root} wrapped past the reader; re-sweeping");
                if !resweep(&store, &root, handle.0, &mut read, &mut root_frn) {
                    return;
                }
                pending_renames.clear();
                dirty = false;
                last_persist = Instant::now();
            }
            Err(error) => {
                // A deleted or disabled journal, or the volume went away:
                // this volume's index goes stale until the next start.
                log::warn!("USN watcher for {root} stopped: {error}");
                return;
            }
        }
    }
}

/// Persists the reader's next position, logging a failure. Losing the write
/// only means the next start replays a little history.
fn persist_cursor(store: &Store, root: &str, journal_id: u64, next_usn: i64, root_frn: u128) {
    if let Err(error) = store.set_volume_cursor(root, journal_id, next_usn, root_frn) {
        log::warn!("Could not persist the USN position for {root}: {error}");
    }
}

/// Rebuild after the journal wrapped: fresh coverage, stale rows dropped with
/// `forget_root`, journal position re-anchored. `false` means give up on
/// this volume; the caller then lets the index go stale until the next
/// start, which is the only honest answer once neither the replay window
/// nor the rebuild survived.
fn resweep(
    store: &Store,
    root: &str,
    handle: HANDLE,
    read: &mut READ_USN_JOURNAL_DATA_V1,
    root_frn: &mut u128,
) -> bool {
    let journal = match query_journal(handle) {
        Ok(journal) => journal,
        Err(error) => {
            log::warn!("USN journal for {root} is no longer readable: {error}");
            return false;
        }
    };
    // A fresh rebuild must not resume an older staged scan: `forget_root`
    // below removes the directory rows pass 1 had already written.
    if let Err(error) = store.clear_sweep(root) {
        log::warn!("Could not clear sweep staging for {root}: {error}");
        return false;
    }
    if let Err(error) = store.forget_root(root) {
        log::warn!("Could not drop stale rows for {root}: {error}");
        return false;
    }
    // `populate_volume` can take minutes; the journal bounds were captured
    // first, so the watcher replays everything that changed during the rebuild.
    let Some((swept_root, replay_from)) = populate_volume(store, root, handle, &journal) else {
        store.clear_volume_cursor(root);
        return false;
    };
    *root_frn = swept_root;
    if let Err(error) = store.mark_root(root, true) {
        log::warn!("Could not re-mark {root} covered: {error}");
    }
    persist_cursor(store, root, journal.id, replay_from, swept_root);
    if let Err(error) = store.clear_sweep(root) {
        log::warn!("Could not clear sweep staging for {root}: {error}");
    }
    // A recreated journal gets a new id; either way the read re-anchors.
    read.UsnJournalID = journal.id;
    read.StartUsn = replay_from;
    true
}

/// Applies one journal record to the store. Records arrive in journal order,
/// so the rows still describe the pre-event state the record names — which
/// is what makes an old-path resolution possible at all.
///
/// `pending_renames` holds a directory's old spelling between its two rename
/// records: the old-name record cannot remove a subtree, because the same
/// rows must be moved to the new name a moment later.
fn apply_record(
    store: &Store,
    root: &str,
    volume: HANDLE,
    pending_renames: &mut HashMap<u128, String>,
    record: Record,
) {
    let plan = classify_record(record.reason);
    if plan.delete {
        // A delete names the object, not its spelling: its own row is the
        // answer, and the record's parent+name covers one the index missed.
        let path = store
            .path_of_frn(record.frn)
            .or_else(|| path_of_record(store, volume, &record));
        if let Some(path) = path {
            if let Err(error) = store.remove_path(&path, record.is_dir) {
                log::warn!("Could not drop deleted rows for {root}: {error}");
            }
        }
        return;
    }

    let parent_path = path_of_frn(store, volume, record.parent);
    if plan.remove_old {
        // The old spelling of a rename. A directory's subtree waits for the
        // new-name record; a file has no subtree and can go immediately.
        if let Some(parent) = parent_path.as_deref() {
            let old_path = join_component(parent, &record.name);
            if record.is_dir {
                pending_renames.insert(record.frn, old_path);
            } else if let Err(error) = store.remove_path(&old_path, false) {
                log::warn!("Could not drop a renamed-away row for {root}: {error}");
            }
        }
    }
    if plan.upsert {
        let Some(parent) = parent_path else {
            return;
        };
        let new_path = join_component(&parent, &record.name);
        // The old spelling comes from the paired old-name record, or from
        // the row itself when the pair straddled a restart.
        let old_path = pending_renames
            .remove(&record.frn)
            .or_else(|| store.path_of_frn(record.frn));
        if let Some(old_path) = old_path {
            if !same_path(&old_path, &new_path) {
                // One rename moves a directory's whole subtree; a file's
                // subtree is just its row.
                if let Err(error) = store.rename(&old_path, &new_path) {
                    log::warn!("Could not move {old_path} to {new_path} in the index: {error}");
                }
                return;
            }
            // A case-only rename: the row exists under the old spelling, so
            // replace it (and its FRN) instead of a no-op move.
        }
        let entry = Entry {
            path: new_path,
            name: record.name,
            parent,
            is_dir: record.is_dir,
            frn: Some(record.frn),
        };
        if let Err(error) = store.upsert(&[entry]) {
            log::warn!("Could not index a change on {root}: {error}");
        }
    }
}

/// The path of `frn`, from its row or, for something the index has not seen
/// yet, by opening the file ID.
fn path_of_frn(store: &Store, volume: HANDLE, frn: u128) -> Option<String> {
    store.path_of_frn(frn).or_else(|| path_by_id(volume, frn))
}

/// The path a record spells: its own name under its resolved parent.
fn path_of_record(store: &Store, volume: HANDLE, record: &Record) -> Option<String> {
    let parent = path_of_frn(store, volume, record.parent)?;
    Some(join_component(&parent, &record.name))
}

/// Resolves a file ID to its full path through `OpenFileById`, for records
/// whose parent the store has never indexed. The handle is opened with
/// backup semantics so a directory works, and the answer is the DOS path the
/// shell would show; `\\?\` is stripped because the store's contract is the
/// plain spelling.
fn path_by_id(volume: HANDLE, frn: u128) -> Option<String> {
    let mut descriptor = FILE_ID_DESCRIPTOR::default();
    descriptor.dwSize = size_of::<FILE_ID_DESCRIPTOR>() as u32;
    // The union carries a 64-bit ID and a 128-bit ID under different `Type`
    // discriminants; ReFS V3 records use the latter and NTFS the former.
    if let Ok(id) = u64::try_from(frn) {
        descriptor.Type = FileIdType;
        descriptor.Anonymous.FileId = id as i64;
    } else {
        descriptor.Type = ExtendedFileIdType;
        descriptor.Anonymous.ExtendedFileId = FILE_ID_128 {
            Identifier: frn.to_le_bytes(),
        };
    }
    let file = unsafe {
        OpenFileById(
            volume,
            &descriptor,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    }
    .ok()?;

    let mut capacity = 512usize;
    let path = loop {
        let mut buffer = vec![0u16; capacity];
        // SAFETY: `buffer` is writable storage for `capacity` UTF-16 units
        // and the file handle is open for the call.
        let written =
            unsafe { GetFinalPathNameByHandleW(file, &mut buffer, FILE_NAME_NORMALIZED) } as usize;
        if written == 0 {
            break None;
        }
        if written < capacity {
            break Some(String::from_utf16_lossy(&buffer[..written]));
        }
        // The API answers the required size when the buffer was too small.
        capacity = written;
    };
    // SAFETY: the handle came from `OpenFileById` and is closed exactly once.
    unsafe {
        let _ = CloseHandle(file);
    }
    path.map(|path| strip_verbatim(&path))
}

/// The plain spelling of a `GetFinalPathNameByHandleW` answer: the `\\?\`
/// verbatim prefix removed, and `\\?\UNC\server` turned back into the
/// `\\server` form the store indexes.
fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

/// Resolves a directory tree to paths and upserts it in batches, volume root
/// entry included (`C:\` itself, the one row whose parent is empty). Orphans
/// — `$MFT` and friends, whose parent never reaches the root — have no path
/// and are left out, which is also what keeps system metadata out of the
/// index. The resolved path map is returned so the file pass can reuse it
/// without resolving or loading the directory rows twice.
fn upsert_tree(
    store: &Store,
    root: &str,
    root_frn: u128,
    tree: &FrnTree,
) -> rusqlite::Result<HashMap<u128, String>> {
    let paths = resolve_tree(root, root_frn, tree);
    let mut batch: Vec<Entry> = Vec::with_capacity(UPSERT_BATCH);
    batch.push(Entry {
        path: root.to_owned(),
        name: root.trim_end_matches('\\').to_owned(),
        parent: String::new(),
        is_dir: true,
        frn: Some(root_frn),
    });
    for (&frn, node) in tree.iter() {
        if frn == root_frn {
            continue;
        }
        // A resolved node's parent is resolved by construction; the guard
        // only covers a tree mutated under the sweep, which cannot happen.
        let (Some(path), Some(parent)) = (paths.get(&frn), paths.get(&node.parent)) else {
            continue;
        };
        batch.push(Entry {
            path: path.clone(),
            name: node.name.clone(),
            parent: parent.clone(),
            is_dir: node.is_dir,
            frn: Some(frn),
        });
        if batch.len() >= UPSERT_BATCH {
            store.upsert(&batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        store.upsert(&batch)?;
    }
    Ok(paths)
}

/// Decodes the packed record run that follows a CTL's 8-byte position field.
/// Stops at the first record it cannot vouch for — a zero length, a truncated
/// tail, an unknown version — rather than guessing the stride. Records the
/// scope does not keep still validate and advance, but skip the name decode.
fn decode_records(payload: &[u8], scope: DecodeScope) -> Vec<Record> {
    let mut records = Vec::new();
    let mut offset = 0;
    while payload.len() - offset >= size_of::<USN_RECORD_V2>() {
        let length = u32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap()) as usize;
        if length == 0 || payload.len() - offset < length {
            break;
        }
        let major = u16::from_le_bytes(payload[offset + 4..offset + 6].try_into().unwrap());
        let decoded = match major {
            3 => decode_v3(payload, offset, length, scope),
            2 => decode_v2(payload, offset, length, scope),
            _ => Decoded::Invalid,
        };
        match decoded {
            Decoded::Record(record) => records.push(record),
            Decoded::Skipped => {}
            Decoded::Invalid => break,
        }
        offset += length;
    }
    records
}

enum Decoded {
    Record(Record),
    Skipped,
    Invalid,
}

/// One V2 record: 64-bit FRNs, the shape NTFS answers with.
fn decode_v2(payload: &[u8], offset: usize, length: usize, scope: DecodeScope) -> Decoded {
    if length < size_of::<USN_RECORD_V2>() {
        return Decoded::Invalid;
    }
    // SAFETY: `offset` was bounds-checked against the payload, and the
    // reads are unaligned because records are byte-packed.
    let base = unsafe { payload.as_ptr().add(offset) };
    let record = unsafe { ptr::read_unaligned(base as *const USN_RECORD_V2) };
    let name_offset = record.FileNameOffset as usize;
    let name_length = record.FileNameLength as usize;
    if name_offset + name_length > length {
        return Decoded::Invalid;
    }
    let is_dir = record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    if !scope.keeps(is_dir) {
        return Decoded::Skipped;
    }
    let name = decode_name(unsafe { base.add(name_offset) }, name_length);
    Decoded::Record(Record {
        // NTFS only uses the low 64 bits; ReFS V2 never appears, and the zero
        // extension keeps both spellings in one key space.
        frn: u128::from(record.FileReferenceNumber),
        parent: u128::from(record.ParentFileReferenceNumber),
        name,
        is_dir,
        reason: record.Reason,
    })
}

/// One V3 record: the full 128-bit file ID ReFS assigns. NTFS may answer V3
/// too, with the high half zero, which reads the same as V2's number.
fn decode_v3(payload: &[u8], offset: usize, length: usize, scope: DecodeScope) -> Decoded {
    if length < size_of::<USN_RECORD_V3>() {
        return Decoded::Invalid;
    }
    // SAFETY: `offset` was bounds-checked against the payload; the read is
    // unaligned because records are byte-packed.
    let base = unsafe { payload.as_ptr().add(offset) };
    let record = unsafe { ptr::read_unaligned(base as *const USN_RECORD_V3) };
    let name_offset = record.FileNameOffset as usize;
    let name_length = record.FileNameLength as usize;
    if name_offset + name_length > length {
        return Decoded::Invalid;
    }
    let is_dir = record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    if !scope.keeps(is_dir) {
        return Decoded::Skipped;
    }
    let name = decode_name(unsafe { base.add(name_offset) }, name_length);
    Decoded::Record(Record {
        frn: u128::from_le_bytes(record.FileReferenceNumber.Identifier),
        parent: u128::from_le_bytes(record.ParentFileReferenceNumber.Identifier),
        name,
        is_dir,
        reason: record.Reason,
    })
}

/// The record's name as UTF-16, decoded lossily: a filename the volume
/// accepted is decoded the same way the shell would show it.
fn decode_name(base: *const u8, length: usize) -> String {
    // SAFETY: `length` bytes at `base` were bounds-checked by the caller.
    let bytes = unsafe { slice::from_raw_parts(base, length) };
    utf16le_bytes_to_string_lossy(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape a real NTFS root record has: MFT record 5 with its
    /// sequence-number prefix. The high 64 bits stay zero on NTFS; ReFS uses
    /// them and is exercised separately.
    const ROOT: u128 = 0x5000_0000_0000_0005;
    /// A ReFS root's ID as it appears in V3 records: the high 64 bits are in
    /// use, so truncating to `u64` would lose the identity. This is the shape
    /// the K: volume reports (`0x600` in the high half, zero low half).
    const REFS_ROOT: u128 = 0x0000_0000_0000_0600_0000_0000_0000_0000;

    fn node(parent: u128, name: &str, is_dir: bool) -> Node {
        Node {
            parent,
            name: name.to_owned(),
            is_dir,
        }
    }

    fn tree_of(entries: &[(u128, u128, &str, bool)]) -> FrnTree {
        entries
            .iter()
            .map(|&(frn, parent, name, is_dir)| (frn, node(parent, name, is_dir)))
            .collect()
    }

    fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u128(bytes: &mut [u8], at: usize, value: u128) {
        bytes[at..at + 16].copy_from_slice(&value.to_le_bytes());
    }

    /// A V2 record packed the way NTFS lays it out: fixed 60-byte head, name
    /// at the end, length padded to 8.
    fn pack_v2(frn: u128, parent: u128, attributes: u32, reason: u32, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let length = (60 + units.len() * 2 + 7) & !7;
        let mut bytes = vec![0u8; length];
        put_u32(&mut bytes, 0, length as u32);
        put_u16(&mut bytes, 4, 2);
        put_u64(
            &mut bytes,
            8,
            u64::try_from(frn).expect("a V2 record carries 64 bits"),
        );
        put_u64(
            &mut bytes,
            16,
            u64::try_from(parent).expect("a V2 record carries 64 bits"),
        );
        put_u32(&mut bytes, 40, reason);
        put_u32(&mut bytes, 52, attributes);
        put_u16(&mut bytes, 56, (units.len() * 2) as u16);
        put_u16(&mut bytes, 58, 60);
        for (at, unit) in units.iter().enumerate() {
            put_u16(&mut bytes, 60 + at * 2, *unit);
        }
        bytes
    }

    /// A V3 record: same fields, but the 128-bit reference numbers push
    /// everything after them by 16 bytes.
    fn pack_v3(frn: u128, parent: u128, attributes: u32, reason: u32, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let length = (76 + units.len() * 2 + 7) & !7;
        let mut bytes = vec![0u8; length];
        put_u32(&mut bytes, 0, length as u32);
        put_u16(&mut bytes, 4, 3);
        put_u128(&mut bytes, 8, frn);
        put_u128(&mut bytes, 24, parent);
        put_u32(&mut bytes, 56, reason);
        put_u32(&mut bytes, 68, attributes);
        put_u16(&mut bytes, 72, (units.len() * 2) as u16);
        put_u16(&mut bytes, 74, 76);
        for (at, unit) in units.iter().enumerate() {
            put_u16(&mut bytes, 76 + at * 2, *unit);
        }
        bytes
    }

    #[test]
    fn resolve_tree_answers_every_reachable_node() {
        let orphan = 0x5000_0000_0000_0000;
        let tree = tree_of(&[
            (ROOT, ROOT, "", true),
            (0x5000_0000_0000_0011, ROOT, "Users", true),
            (0x5000_0000_0000_0012, 0x5000_0000_0000_0011, "me", true),
            (
                0x5000_0000_0000_0013,
                0x5000_0000_0000_0012,
                "notes.txt",
                false,
            ),
            (orphan, 0, "$MFT", false),
        ]);
        let paths = resolve_tree("C:\\", ROOT, &tree);
        assert_eq!(paths[&ROOT], "C:\\");
        assert_eq!(paths[&0x5000_0000_0000_0011], "C:\\Users");
        assert_eq!(paths[&0x5000_0000_0000_0012], "C:\\Users\\me");
        assert_eq!(paths[&0x5000_0000_0000_0013], "C:\\Users\\me\\notes.txt");
        assert!(!paths.contains_key(&orphan));
    }

    #[test]
    fn resolve_tree_poisons_only_a_loop_s_own_chain() {
        let healthy = 0x5000_0000_0000_0013;
        let tree = tree_of(&[
            (ROOT, ROOT, "", true),
            (0x5000_0000_0000_0021, 0x5000_0000_0000_0022, "a", true),
            (0x5000_0000_0000_0022, 0x5000_0000_0000_0021, "b", true),
            (healthy, ROOT, "notes.txt", false),
        ]);
        let paths = resolve_tree("C:\\", ROOT, &tree);
        assert_eq!(paths[&healthy], "C:\\notes.txt");
        assert!(!paths.contains_key(&0x5000_0000_0000_0021));
        assert!(!paths.contains_key(&0x5000_0000_0000_0022));
    }

    #[test]
    fn finds_the_record_that_points_at_itself() {
        let other_root = 0x6000_0000_0000_0005;
        let tree = tree_of(&[
            (other_root, other_root, "second", true),
            (ROOT, ROOT, "", true),
        ]);
        assert_eq!(find_root_frn(&tree), Some(ROOT));
    }

    /// This Windows build's NTFS enumeration omits the root record itself,
    /// but its children still name it. The handle ID must remain usable.
    #[test]
    fn a_root_the_sweep_omitted_is_still_usable_through_its_children() {
        let child = 0x0005_0000_0000_0011;
        let tree = tree_of(&[(child, ROOT, "Users", true)]);
        assert!(!tree.contains_key(&ROOT));
        assert!(tree_names_root(&tree, ROOT));
        assert!(tree_names_root(&FrnTree::new(), ROOT));
        assert!(!tree_names_root(&tree, ROOT + 1));
    }

    /// The MFT-5 fallback must stay NTFS-only: a ReFS ID whose low bits end in
    /// record 5 is not the root.
    #[test]
    fn a_refs_id_ending_in_five_is_not_the_mft_root() {
        let refs_lookalike = 0x0000_0000_0000_0600_0000_0000_0000_0005;
        let tree = tree_of(&[(
            refs_lookalike,
            0x0000_0000_0000_0600_0000_0000_0000_0009,
            "Volume",
            true,
        )]);
        assert_eq!(find_root_frn(&tree), None);
    }

    #[test]
    fn falls_back_to_mft_record_five_without_a_self_parent() {
        // A volume whose root record carries some other parent still names
        // itself by its MFT record number.
        let record_five = 0x7000_0000_0000_0005;
        let tree = tree_of(&[
            (record_five, 0x7000_0000_0000_0009, "Volume", true),
            (0x5000_0000_0000_0042, 0, "$MFT", false),
        ]);
        assert_eq!(find_root_frn(&tree), Some(record_five));
    }

    #[test]
    fn gives_up_when_no_root_shape_exists() {
        let tree = tree_of(&[(0x5000_0000_0000_0042, 0, "$MFT", false)]);
        assert_eq!(find_root_frn(&tree), None);
    }

    #[test]
    fn a_delete_outranks_its_companion_reasons() {
        use windows::Win32::System::Ioctl::USN_REASON_CLOSE;

        // Created and deleted before its close: still gone.
        let reason = USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_CLOSE;
        assert_eq!(
            classify_record(reason),
            Plan {
                delete: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn the_old_half_of_a_rename_only_removes() {
        assert_eq!(
            classify_record(USN_REASON_RENAME_OLD_NAME),
            Plan {
                remove_old: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn the_new_half_and_a_creation_upsert() {
        assert_eq!(
            classify_record(USN_REASON_RENAME_NEW_NAME),
            Plan {
                upsert: true,
                ..Plan::default()
            }
        );
        assert_eq!(
            classify_record(USN_REASON_FILE_CREATE),
            Plan {
                upsert: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn a_rename_that_reports_both_halves_at_once_does_each() {
        let plan = classify_record(USN_REASON_RENAME_OLD_NAME | USN_REASON_RENAME_NEW_NAME);
        assert_eq!(plan.remove_old, true);
        assert_eq!(plan.upsert, true);
        assert_eq!(plan.delete, false);
    }

    #[test]
    fn content_churn_is_ignored() {
        use windows::Win32::System::Ioctl::{
            USN_REASON_BASIC_INFO_CHANGE, USN_REASON_CLOSE, USN_REASON_DATA_OVERWRITE,
        };
        let reason = USN_REASON_DATA_OVERWRITE | USN_REASON_BASIC_INFO_CHANGE | USN_REASON_CLOSE;
        assert_eq!(classify_record(reason), Plan::default());
    }

    #[test]
    fn decodes_a_run_of_v2_records() {
        let first = pack_v2(
            0x5000_0000_0000_0011,
            ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_FILE_CREATE,
            "Users",
        );
        let second = pack_v2(
            0x5000_0000_0000_0013,
            0x5000_0000_0000_0011,
            0,
            USN_REASON_FILE_CREATE,
            "notes.txt",
        );
        let mut payload = first;
        payload.extend_from_slice(&second);

        let records = decode_records(&payload, DecodeScope::All);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].frn, 0x5000_0000_0000_0011);
        assert_eq!(records[0].parent, ROOT);
        assert_eq!(records[0].name, "Users");
        assert!(records[0].is_dir);
        assert_eq!(records[0].reason, USN_REASON_FILE_CREATE);
        assert_eq!(records[1].name, "notes.txt");
        assert!(!records[1].is_dir);
    }

    #[test]
    fn decodes_v3_records() {
        let payload = pack_v3(
            0x5000_0000_0000_0011,
            ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_RENAME_NEW_NAME,
            "moved.txt",
        );
        let records = decode_records(&payload, DecodeScope::All);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].frn, 0x5000_0000_0000_0011);
        assert_eq!(records[0].parent, ROOT);
        assert_eq!(records[0].name, "moved.txt");
        assert_eq!(records[0].reason, USN_REASON_RENAME_NEW_NAME);
    }

    /// ReFS uses all 128 bits. Two records whose low halves are identical
    /// must stay distinct, and the root record must come back as the same
    /// 128-bit value the root handle reports.
    #[test]
    fn decodes_a_refs_v3_record_without_truncating_the_high_bits() {
        let first = pack_v3(
            0x0000_0000_0000_0600_0000_0000_0000_0011,
            REFS_ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_FILE_CREATE,
            "first",
        );
        let second = pack_v3(
            0x0000_0000_0000_0700_0000_0000_0000_0011,
            REFS_ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "second",
        );
        let mut payload = first;
        payload.extend_from_slice(&second);

        let records = decode_records(&payload, DecodeScope::All);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].frn, 0x0000_0000_0000_0600_0000_0000_0000_0011,);
        assert_eq!(records[1].frn, 0x0000_0000_0000_0700_0000_0000_0000_0011,);
        assert_ne!(records[0].frn, records[1].frn);
        assert_eq!(records[0].parent, REFS_ROOT);
        assert_eq!(records[1].parent, REFS_ROOT);
    }

    #[test]
    fn finds_a_refs_root_from_its_128_bit_self_parent() {
        let users = 0x0000_0000_0000_0600_0000_0000_0000_0011;
        let tree = tree_of(&[
            (REFS_ROOT, REFS_ROOT, "", true),
            (users, REFS_ROOT, "Users", true),
        ]);
        assert_eq!(find_root_frn(&tree), Some(REFS_ROOT));
    }

    #[test]
    fn stops_on_a_truncated_tail() {
        let mut payload = pack_v2(
            0x5000_0000_0000_0011,
            ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "notes.txt",
        );
        payload.truncate(payload.len() - 1);
        assert!(decode_records(&payload, DecodeScope::All).is_empty());
        assert!(decode_records(&payload, DecodeScope::DirectoriesOnly).is_empty());
        assert!(decode_records(&payload, DecodeScope::FilesOnly).is_empty());
    }

    #[test]
    fn ignores_an_unknown_version() {
        let mut payload = pack_v2(
            0x5000_0000_0000_0011,
            ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "notes.txt",
        );
        put_u16(&mut payload, 4, 9);
        assert!(decode_records(&payload, DecodeScope::All).is_empty());
        assert!(decode_records(&payload, DecodeScope::DirectoriesOnly).is_empty());
    }

    #[test]
    fn scopes_keep_only_their_record_kind_without_losing_the_stride() {
        let mut payload = pack_v2(
            0x5000_0000_0000_0011,
            ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_FILE_CREATE,
            "Users",
        );
        payload.extend_from_slice(&pack_v2(
            0x5000_0000_0000_0012,
            ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "notes.txt",
        ));
        payload.extend_from_slice(&pack_v3(
            0x0000_0000_0000_0600_0000_0000_0000_0021,
            REFS_ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_FILE_CREATE,
            "文档",
        ));
        payload.extend_from_slice(&pack_v3(
            0x0000_0000_0000_0600_0000_0000_0000_0022,
            REFS_ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "😀.txt",
        ));

        let all = decode_records(&payload, DecodeScope::All);
        assert_eq!(
            all.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["Users", "notes.txt", "文档", "😀.txt"]
        );
        let dirs = decode_records(&payload, DecodeScope::DirectoriesOnly);
        assert_eq!(
            dirs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["Users", "文档"]
        );
        assert!(dirs.iter().all(|r| r.is_dir));
        let files = decode_records(&payload, DecodeScope::FilesOnly);
        assert_eq!(
            files.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["notes.txt", "😀.txt"]
        );
        assert!(files.iter().all(|r| !r.is_dir));
    }

    #[test]
    fn a_skipped_record_still_has_to_be_well_formed() {
        let dir = pack_v2(
            0x5000_0000_0000_0011,
            ROOT,
            FILE_ATTRIBUTE_DIRECTORY.0,
            USN_REASON_FILE_CREATE,
            "Users",
        );
        let mut file = pack_v2(
            0x5000_0000_0000_0012,
            ROOT,
            0,
            USN_REASON_FILE_CREATE,
            "notes.txt",
        );
        // The name runs past the record: even a pass that does not want file
        // names must stop here instead of trusting the stride.
        put_u16(&mut file, 56, 0xFFFF);
        let mut payload = dir;
        payload.extend_from_slice(&file);

        for scope in [DecodeScope::All, DecodeScope::DirectoriesOnly] {
            assert_eq!(
                decode_records(&payload, scope)
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>(),
                ["Users"],
                "{scope:?} must stop before the malformed record"
            );
        }
    }

    #[test]
    fn decode_name_matches_std_lossy_for_unicode_and_unpaired_surrogates() {
        let units = [
            0xD83D, 0xDE00, // 😀 surrogate pair
            0x4E2D, 0x6587, // 文档
            0xD800, // lone high surrogate
            0x0062, // 'b'
            0xDC00, // lone low surrogate
        ];
        let expected: String = char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        assert_eq!(
            expected,
            String::from_utf16_lossy(&units),
            "the test reference itself agrees with std"
        );
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let decoded = decode_name(bytes.as_ptr(), bytes.len());
        assert_eq!(decoded, expected);
    }

    #[test]
    fn joins_without_doubling_the_root_separator() {
        assert_eq!(join_component("C:\\", "Users"), "C:\\Users");
        assert_eq!(join_component("C:\\Users", "me"), "C:\\Users\\me");
    }

    #[test]
    fn sweep_stages_directories_and_resumes_files_from_the_saved_cursor() {
        let dir = tempfile::TempDir::new().expect("create a temp store dir");
        let store = Store::open(dir.path()).expect("open the store");
        let root = "C:\\";
        let journal = Journal {
            id: 77,
            next_usn: 1000,
            max_usn: 2000,
            lowest_valid_usn: 0,
        };
        let a = 0x5000_0000_0000_0011u128;
        let b = 0x5000_0000_0000_0012u128;
        let f1 = 0x5000_0000_0000_0021u128;
        let f2 = 0x5000_0000_0000_0022u128;
        let f3 = 0x5000_0000_0000_0023u128;
        let orphan = 0x5000_0000_0000_0031u128;
        let record = |frn, parent, name: &str, is_dir| Record {
            frn,
            parent,
            name: name.to_owned(),
            is_dir,
            reason: USN_REASON_FILE_CREATE,
        };

        // Pass 1 is interrupted after its first directory page; pass 2 is
        // interrupted after its first file page.
        let mut pass = 0;
        let interrupted =
            sweep_with_pages(&store, root, Some(ROOT), &journal, |start, _, scope| {
                assert_eq!(
                    scope,
                    DecodeScope::DirectoriesOnly,
                    "pass 1 keeps directories"
                );
                pass += 1;
                match pass {
                    1 => {
                        assert_eq!(start, 0, "first pass starts at the MFT beginning");
                        Ok(Some((
                            100,
                            vec![
                                record(ROOT, ROOT, "", true),
                                record(a, ROOT, "A", true),
                                record(f2, ROOT, "root.txt", false),
                            ],
                        )))
                    }
                    2 => Err(windows::core::Error::from(ERROR_HANDLE_EOF)),
                    _ => unreachable!("no page after the simulated interruption"),
                }
            });
        assert!(matches!(interrupted, Err(SweepError::Device(_))));
        let half = store.sweep_scan(root).expect("pass-1 progress");
        assert_eq!(half.phase, SweepPhase::Dirs);
        assert_eq!(half.next_frn, 100);
        assert_eq!(half.next_usn, 1000, "replay anchor is the pre-scan USN");
        assert_eq!(store.count_entries(), 0, "no entries written in pass 1 yet");

        // A new process continues pass 1 from the saved continuation, then
        // pass 2 from its own saved continuation.
        let mut pass = 0;
        let interrupted =
            sweep_with_pages(&store, root, Some(ROOT), &journal, |start, _, scope| {
                pass += 1;
                match pass {
                    1 => {
                        assert_eq!(start, 100, "resumed pass 1 must not reread page 1");
                        assert_eq!(scope, DecodeScope::DirectoriesOnly);
                        Ok(Some((
                            200,
                            vec![record(b, a, "B", true), record(f1, b, "deep.txt", false)],
                        )))
                    }
                    2 => Ok(None),
                    3 => {
                        assert_eq!(start, 0, "fresh pass 2 rewinds to the MFT start");
                        assert_eq!(scope, DecodeScope::FilesOnly, "pass 2 keeps files");
                        Ok(Some((
                            300,
                            vec![
                                record(ROOT, ROOT, "", true),
                                record(a, ROOT, "A", true),
                                record(b, a, "B", true),
                                record(f1, b, "deep.txt", false),
                                record(f2, ROOT, "root.txt", false),
                                record(orphan, 0x5000_0000_0000_9999, "ghost.txt", false),
                            ],
                        )))
                    }
                    4 => Err(windows::core::Error::from(ERROR_HANDLE_EOF)),
                    _ => unreachable!("no page after the simulated interruption"),
                }
            });
        assert!(matches!(interrupted, Err(SweepError::Device(_))));
        let files = store.sweep_scan(root).expect("pass-2 progress");
        assert_eq!(files.phase, SweepPhase::Files);
        assert_eq!(files.next_frn, 300);
        assert_eq!(files.root_frn, Some(ROOT));
        assert_eq!(files.next_usn, 1000);
        for name in ["deep.txt", "root.txt"] {
            assert!(
                !store.query(name, &[root.to_owned()], 10).is_empty(),
                "{name} from the completed page must be committed before the interruption"
            );
        }

        // Third process resumes pass 2 at start 300 and finishes.
        let mut calls = Vec::new();
        let (root_frn, replay_from) =
            sweep_with_pages(&store, root, Some(ROOT), &journal, |start, high, scope| {
                assert_eq!(scope, DecodeScope::FilesOnly);
                calls.push((start, high));
                match start {
                    300 => Ok(Some((400, vec![record(f3, b, "last.txt", false)]))),
                    400 => Ok(None),
                    other => panic!("unexpected resume cursor {other}"),
                }
            })
            .expect("resumed sweep completes");
        assert_eq!(root_frn, ROOT);
        assert_eq!(replay_from, 1000);
        assert_eq!(calls, vec![(300, 2000), (400, 2000)]);
        for (name, expected) in [
            ("deep.txt", "C:\\A\\B\\deep.txt"),
            ("root.txt", "C:\\root.txt"),
            ("last.txt", "C:\\A\\B\\last.txt"),
        ] {
            assert_eq!(
                store.query(name, &[root.to_owned()], 10),
                vec![expected.to_owned()],
                "{name} path"
            );
        }
        assert!(store.query("ghost.txt", &[root.to_owned()], 10).is_empty());
    }

    struct FakeMftPager {
        records: std::sync::Arc<Vec<Record>>,
        page_size: usize,
        fail_at: Option<u64>,
    }

    impl MftPager for FakeMftPager {
        fn page(
            &mut self,
            start_frn: u64,
            _high_usn: i64,
            scope: DecodeScope,
        ) -> windows::core::Result<Option<(u64, Vec<Record>)>> {
            if self.fail_at == Some(start_frn) {
                return Err(windows::core::Error::from(ERROR_INVALID_FUNCTION));
            }
            let start = frn_index(u128::from(start_frn));
            let position = self
                .records
                .partition_point(|record| frn_index(record.frn) < start);
            if position >= self.records.len() {
                return Ok(None);
            }
            let end = (position + self.page_size).min(self.records.len());
            let page = self.records[position..end]
                .iter()
                .filter(|record| scope.keeps(record.is_dir))
                .cloned()
                .collect();
            let next = if end < self.records.len() {
                frn_index(self.records[end].frn)
            } else {
                frn_index(self.records[end - 1].frn) + 1
            };
            Ok(Some((next, page)))
        }
    }

    fn synthetic_mft(dirs: usize, files: usize) -> (std::sync::Arc<Vec<Record>>, u64) {
        let dir_frn = |index: usize| -> u128 {
            if index == 0 {
                ROOT
            } else {
                0x5000_0000_0000_0000u128 | (5 + index as u64) as u128
            }
        };
        let mut records = Vec::with_capacity(dirs + files);
        records.push(Record {
            frn: ROOT,
            parent: ROOT,
            name: String::new(),
            is_dir: true,
            reason: USN_REASON_FILE_CREATE,
        });
        for index in 1..dirs {
            records.push(Record {
                frn: dir_frn(index),
                parent: dir_frn((index - 1) / 3),
                name: format!("dir-{index}"),
                is_dir: true,
                reason: USN_REASON_FILE_CREATE,
            });
        }
        let first_file = 5 + dirs as u64;
        for index in 0..files {
            let frn = 0x5000_0000_0000_0000u128 | (first_file + index as u64) as u128;
            records.push(Record {
                frn,
                parent: dir_frn(index % dirs),
                name: format!("file-{index}.txt"),
                is_dir: false,
                reason: USN_REASON_FILE_CREATE,
            });
        }
        let record_count = first_file + files as u64 + 4;
        (std::sync::Arc::new(records), record_count)
    }

    #[test]
    fn parallel_ranges_index_every_record() {
        let (records, record_count) = synthetic_mft(3_000, 27_000);
        let dir = tempfile::TempDir::new().expect("create a temp store dir");
        let store = Store::open(dir.path()).expect("open the store");
        let root = "C:\\";
        let journal = Journal {
            id: 5,
            next_usn: 10,
            max_usn: 20,
            lowest_valid_usn: 0,
        };
        let open = {
            let records = std::sync::Arc::clone(&records);
            move || -> Result<Box<dyn MftPager>, SweepError> {
                Ok(Box::new(FakeMftPager {
                    records: std::sync::Arc::clone(&records),
                    page_size: 700,
                    fail_at: None,
                }))
            }
        };
        let mut fallback_calls = 0usize;
        let (root_frn, replay_from) = sweep_with_parallel_ranges(
            &store,
            root,
            Some(ROOT),
            &journal,
            record_count,
            4,
            &open,
            |start_frn, high_usn, scope| {
                fallback_calls += 1;
                FakeMftPager {
                    records: std::sync::Arc::clone(&records),
                    page_size: 700,
                    fail_at: None,
                }
                .page(start_frn, high_usn, scope)
            },
        )
        .expect("parallel sweep completes");
        assert_eq!(fallback_calls, 0, "every range worker must have succeeded");
        assert_eq!(root_frn, ROOT);
        assert_eq!(replay_from, 10);
        assert_eq!(store.count_entries(), 30_000);
        let found = store.query("file-26999.txt", &[root.to_owned()], 10);
        assert_eq!(found.len(), 1, "the last file must be indexed");
        assert!(found[0].starts_with("C:\\dir-"));
        assert_eq!(
            store.sweep_scan(root).expect("scan row").phase,
            SweepPhase::Files
        );
    }

    #[test]
    fn a_failed_range_falls_back_to_the_sequential_pager() {
        let (records, record_count) = synthetic_mft(600, 5_400);
        let dir = tempfile::TempDir::new().expect("create a temp store dir");
        let store = Store::open(dir.path()).expect("open the store");
        let root = "C:\\";
        let journal = Journal {
            id: 9,
            next_usn: 10,
            max_usn: 20,
            lowest_valid_usn: 0,
        };
        let ranges = split_mft_ranges(0, record_count, 4);
        let fail_at = ranges[1].start_index;
        let open = {
            let records = std::sync::Arc::clone(&records);
            move || -> Result<Box<dyn MftPager>, SweepError> {
                Ok(Box::new(FakeMftPager {
                    records: std::sync::Arc::clone(&records),
                    page_size: 500,
                    fail_at: Some(fail_at),
                }))
            }
        };
        let mut fallback_calls = 0usize;
        let (root_frn, _) = sweep_with_parallel_ranges(
            &store,
            root,
            Some(ROOT),
            &journal,
            record_count,
            4,
            &open,
            |start_frn, high_usn, scope| {
                fallback_calls += 1;
                FakeMftPager {
                    records: std::sync::Arc::clone(&records),
                    page_size: 500,
                    fail_at: None,
                }
                .page(start_frn, high_usn, scope)
            },
        )
        .expect("fallback sweep completes");
        assert_eq!(root_frn, ROOT);
        assert!(fallback_calls > 0, "the sequential fallback must have run");
        assert_eq!(store.count_entries(), 6_000);
    }

    #[test]
    fn an_invalidated_journal_discards_staged_sweep_progress() {
        let dir = tempfile::TempDir::new().expect("create a temp store dir");
        let store = Store::open(dir.path()).expect("open the store");
        let root = "C:\\";
        let first = Journal {
            id: 1,
            next_usn: 100,
            max_usn: 200,
            lowest_valid_usn: 0,
        };
        let record = |frn, parent, name: &str, is_dir| Record {
            frn,
            parent,
            name: name.to_owned(),
            is_dir,
            reason: USN_REASON_FILE_CREATE,
        };
        let stale = 0x5000_0000_0000_0011u128;
        let fresh = 0x5000_0000_0000_0012u128;
        let interrupted = sweep_with_pages(&store, root, Some(ROOT), &first, |start, _, scope| {
            assert_eq!(scope, DecodeScope::DirectoriesOnly);
            if start == 0 {
                Ok(Some((
                    50,
                    vec![
                        record(ROOT, ROOT, "", true),
                        record(stale, ROOT, "stale", true),
                    ],
                )))
            } else {
                Err(windows::core::Error::from(ERROR_HANDLE_EOF))
            }
        });
        assert!(matches!(interrupted, Err(SweepError::Device(_))));
        assert_eq!(store.load_sweep_dirs(root).expect("staged dirs").len(), 2);

        // The journal wrapped past the saved pre-scan position: the staged
        // directories cannot be trusted and the sweep restarts from zero.
        let wrapped = Journal {
            id: 1,
            next_usn: 500,
            max_usn: 600,
            lowest_valid_usn: 400,
        };
        let mut call = 0;
        let (root_frn, replay_from) =
            sweep_with_pages(&store, root, Some(ROOT), &wrapped, |start, _, scope| {
                call += 1;
                match call {
                    1 => {
                        assert_eq!(scope, DecodeScope::DirectoriesOnly);
                        assert_eq!(
                            start, 0,
                            "invalidated staging restarts at the MFT beginning"
                        );
                        Ok(Some((
                            50,
                            vec![
                                record(ROOT, ROOT, "", true),
                                record(fresh, ROOT, "fresh", true),
                            ],
                        )))
                    }
                    2 => {
                        assert_eq!(start, 50);
                        Ok(None)
                    }
                    3 => {
                        assert_eq!(start, 0, "file pass rewinds to the MFT beginning");
                        assert_eq!(scope, DecodeScope::FilesOnly);
                        Ok(None)
                    }
                    _ => unreachable!("no page after pass 2 EOF"),
                }
            })
            .expect("restarted sweep completes");
        assert_eq!(root_frn, ROOT);
        assert_eq!(replay_from, 500);
        assert_eq!(
            store.sweep_scan(root).expect("fresh scan").next_usn,
            500,
            "progress restarts from the wrapped journal's pre-scan position"
        );
        assert_eq!(
            store.load_sweep_dirs(root).expect("fresh dirs"),
            vec![
                SweepDir {
                    frn: ROOT,
                    parent: ROOT,
                    name: String::new(),
                },
                SweepDir {
                    frn: fresh,
                    parent: ROOT,
                    name: "fresh".to_owned(),
                },
            ],
            "stale staged directories were dropped"
        );
        assert!(store.query("stale", &[root.to_owned()], 10).is_empty());
        assert_eq!(
            store.query("fresh", &[root.to_owned()], 10),
            vec!["C:\\fresh".to_owned()]
        );
    }

    /// End-to-end parallel crawl of a directory tree on a real ReFS volume,
    /// the path `populate_volume` takes when `FSCTL_ENUM_USN_DATA` refuses a
    /// ReFS volume. Needs no elevation and does not touch the journal: the
    /// crawl uses `FindFirstFileExW`, so it exercises the non-admin half of
    /// ReFS coverage on the real file system.
    ///
    /// ```text
    /// DAE_USN_TEST_ROOT=K:\\ cargo test -p dae-core crawls_a_real_refs_volume_with_parallel_workers -- --ignored --nocapture
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "requires DAE_USN_TEST_ROOT pointing at a directory on a ReFS volume"]
    fn crawls_a_real_refs_volume_with_parallel_workers() {
        use std::time::{Instant, SystemTime, UNIX_EPOCH};

        let Some(root) = std::env::var_os("DAE_USN_TEST_ROOT") else {
            eprintln!("DAE_USN_TEST_ROOT is not set; skipping");
            return;
        };
        let root = std::path::PathBuf::from(root);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let tree = root.join(format!("dae-refs-crawl-{}-{stamp}", std::process::id()));
        let mut files = Vec::new();
        for outer in 0..4 {
            let directory = tree.join(format!("dir{outer}"));
            for inner in 0..4 {
                let sub = directory.join(format!("sub{inner}"));
                std::fs::create_dir_all(&sub).expect("create probe directory");
                let file = sub.join(format!("file{inner}.txt"));
                std::fs::write(&file, b"probe").expect("write probe file");
                files.push(file.to_string_lossy().into_owned());
            }
        }

        let store_dir = tempfile::TempDir::new().expect("temp store dir");
        let store = Store::open(store_dir.path()).expect("open store");
        let root_string = tree.to_string_lossy().into_owned();
        let started = Instant::now();
        crawl_volume(&store, &root_string).expect("crawl the ReFS tree");
        eprintln!(
            "ReFS crawl: indexed {} probe files under {root_string} in {:?}",
            files.len(),
            started.elapsed()
        );

        let roots = [root_string];
        for file in &files {
            let name = std::path::Path::new(file)
                .file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned();
            assert!(
                store.query(&name, &roots, 10).contains(file),
                "the crawl missed {file}"
            );
        }
        assert_eq!(
            store.query("dir0", &roots, 10),
            vec![
                std::path::Path::new(&files[0])
                    .ancestors()
                    .nth(2)
                    .expect("dir0 path")
                    .to_string_lossy()
                    .into_owned()
            ]
        );

        std::fs::remove_dir_all(&tree).expect("remove probe tree");
    }

    #[cfg(windows)]
    #[test]
    fn crawl_volume_indexes_a_nested_tree_with_parallel_workers() {
        let store_dir = tempfile::TempDir::new().expect("temp store dir");
        let store = Store::open(store_dir.path()).expect("open store");
        let tree = tempfile::TempDir::new().expect("temp tree");
        let sub = tree.path().join("sub");
        let deep = sub.join("deep");
        std::fs::create_dir_all(&deep).expect("create nested dirs");
        std::fs::write(deep.join("nested.txt"), b"nested").expect("write nested file");
        std::fs::write(tree.path().join("top.txt"), b"top").expect("write top file");
        let root = tree.path().to_string_lossy().into_owned();

        crawl_volume(&store, &root).expect("crawl the tree");
        let roots = [root.clone()];
        assert_eq!(
            store.query("nested.txt", &roots, 10),
            vec![deep.join("nested.txt").to_string_lossy().into_owned()]
        );
        assert_eq!(
            store.query("top.txt", &roots, 10),
            vec![tree.path().join("top.txt").to_string_lossy().into_owned()]
        );
        assert_eq!(
            store.query("deep", &roots, 10),
            vec![deep.to_string_lossy().into_owned()]
        );
    }

    /// The watcher's record application against a real store in a tempdir:
    /// rows stand in for the volume, so every path is resolved through
    /// `path_of_frn` and no system call is made. Pins the two-handle rename
    /// pairing, the file rename's remove-then-insert, and the directory
    /// delete's subtree removal.
    #[test]
    fn applies_rename_and_delete_records_through_the_store() {
        let dir = tempfile::TempDir::new().expect("create a temp store dir");
        let store = Store::open(dir.path()).expect("open the store");
        let root = "C:\\";
        let root_frn = ROOT;
        let dir_frn = 0x5000_0000_0000_0011;
        let file_frn = 0x5000_0000_0000_0012;
        store
            .upsert(&[
                Entry {
                    path: root.to_owned(),
                    name: "C:".to_owned(),
                    parent: String::new(),
                    is_dir: true,
                    frn: Some(root_frn),
                },
                Entry {
                    path: "C:\\dir".to_owned(),
                    name: "dir".to_owned(),
                    parent: root.to_owned(),
                    is_dir: true,
                    frn: Some(dir_frn),
                },
                Entry {
                    path: "C:\\dir\\a.txt".to_owned(),
                    name: "a.txt".to_owned(),
                    parent: "C:\\dir".to_owned(),
                    is_dir: false,
                    frn: Some(file_frn),
                },
            ])
            .expect("seed the tree");

        // The store answers every parent lookup here, so a null volume
        // handle is never dereferenced.
        let volume = HANDLE(std::ptr::null_mut());
        let mut pending = HashMap::new();
        let record = |frn, parent, name: &str, is_dir, reason| Record {
            frn,
            parent,
            name: name.to_owned(),
            is_dir,
            reason,
        };

        // A directory rename arrives as an old-name and a new-name record.
        apply_record(
            &store,
            root,
            volume,
            &mut pending,
            record(dir_frn, root_frn, "dir", true, USN_REASON_RENAME_OLD_NAME),
        );
        apply_record(
            &store,
            root,
            volume,
            &mut pending,
            record(
                dir_frn,
                root_frn,
                "renamed",
                true,
                USN_REASON_RENAME_NEW_NAME,
            ),
        );
        assert!(pending.is_empty(), "the pair consumed the remembered path");
        let roots = [root.to_owned()];
        assert_eq!(
            store.query("a.txt", &roots, 10),
            vec!["C:\\renamed\\a.txt".to_owned()]
        );
        assert!(
            store.query("a.txt", &["C:\\dir".to_owned()], 10).is_empty(),
            "the old spelling is gone"
        );

        // A file rename removes the old row and inserts the new one.
        apply_record(
            &store,
            root,
            volume,
            &mut pending,
            record(
                file_frn,
                dir_frn,
                "a.txt",
                false,
                USN_REASON_RENAME_OLD_NAME,
            ),
        );
        apply_record(
            &store,
            root,
            volume,
            &mut pending,
            record(
                file_frn,
                dir_frn,
                "b.txt",
                false,
                USN_REASON_RENAME_NEW_NAME,
            ),
        );
        assert!(store.query("a.txt", &roots, 10).is_empty());
        assert_eq!(
            store.query("b.txt", &roots, 10),
            vec!["C:\\renamed\\b.txt".to_owned()]
        );

        // A directory delete carries no children; the store removes the
        // whole subtree under the resolved path.
        apply_record(
            &store,
            root,
            volume,
            &mut pending,
            record(dir_frn, root_frn, "renamed", true, USN_REASON_FILE_DELETE),
        );
        assert!(store.query("b.txt", &roots, 10).is_empty());
    }

    /// End-to-end sweep on an NTFS volume (the enumeration path ReFS refuses
    /// on the local build). Creates a nested probe before the sweep and asks
    /// the store for it afterwards, so path resolution and the `u128` key
    /// conversion are both exercised against real V2 records.
    ///
    /// Run elevated with `DAE_USN_SWEEP_ROOT=C:\`.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires elevation and DAE_USN_SWEEP_ROOT pointing at an NTFS volume with a USN journal"]
    fn sweeps_a_real_ntfs_journal() {
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_USN_SWEEP_ROOT") else {
            eprintln!("DAE_USN_SWEEP_ROOT is not set; skipping");
            return;
        };
        let root = root.to_string_lossy().into_owned();
        let root = if root.ends_with('\\') {
            root
        } else {
            format!("{root}\\")
        };

        if std::env::var_os("DAE_USN_TEST_QOS").is_some() {
            crate::fs::local::thread_qos::begin_background_work();
        }
        init_test_logger();
        let store_dir = tempfile::tempdir().expect("temp store directory");
        let store = Store::open(store_dir.path()).expect("open store");

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let unique = format!("dae-usn-sweep-{}-{stamp}", std::process::id());
        let probe_dir = std::path::Path::new(&root).join(&unique);
        std::fs::create_dir(&probe_dir).expect("create probe directory");
        let probe = probe_dir.join("probe.txt");
        std::fs::write(&probe, b"probe").expect("write probe");

        let started = Instant::now();
        let covered = cover_volume(&store, &root).expect("the NTFS journal must be readable");
        eprintln!("USN sweep: covered {root} in {:?}", started.elapsed());
        assert_eq!(covered.root_frn, root_file_id(&root).expect("root file id"));
        // The sweep writes the root row with its FRN, which is what the
        // watcher resolves records through.
        assert_eq!(
            store.path_of_frn(covered.root_frn).as_deref(),
            Some(root.as_str())
        );
        // A successful coverage persists the journal position for the next
        // start; a warm resume would then skip this sweep entirely.
        let cursor = store
            .volume_cursor(&root)
            .expect("persisted journal position");
        assert_eq!(cursor.root_frn, covered.root_frn);
        assert_eq!(cursor.next_usn, covered.start_usn);

        // The process this test runs in holds the volume handle the journal
        // needs; `ensure` would therefore take the USN path rather than the
        // feeder.
        assert!(capable(&store), "the elevated probe must read the journal");
        let rows = store.count_entries();
        eprintln!("USN sweep: {rows} rows indexed");
        assert!(rows > 0, "the sweep indexed nothing");

        // Warm restart: the second coverage must resume from the cursor
        // without reading the MFT again.
        let warm_started = Instant::now();
        let warm = cover_volume(&store, &root).expect("warm resume");
        let warm_ms = warm_started.elapsed().as_millis();
        eprintln!("USN warm resume: {warm_ms} ms");
        assert_eq!(warm.root_frn, covered.root_frn);
        assert_eq!(warm.start_usn, cursor.next_usn);
        assert!(
            warm_ms < 1_000,
            "warm resume took {warm_ms} ms; it must skip the sweep"
        );

        let probe_path = probe.to_string_lossy().into_owned();
        assert!(
            store
                .query("probe.txt", std::slice::from_ref(&root), 10)
                .contains(&probe_path),
            "the sweep missed the nested probe file"
        );

        std::fs::remove_dir_all(&probe_dir).expect("remove probe directory");
    }
    #[cfg(windows)]
    fn init_test_logger() {
        struct StderrLogger;
        impl log::Log for StderrLogger {
            fn enabled(&self, _metadata: &log::Metadata) -> bool {
                true
            }
            fn log(&self, record: &log::Record) {
                if self.enabled(record.metadata()) {
                    eprintln!("[{}] {}", record.level(), record.args());
                }
            }
            fn flush(&self) {}
        }
        static LOGGER: StderrLogger = StderrLogger;
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Warn);
    }

    /// End-to-end ReFS coverage of the path the sweep cannot reach on this
    /// Windows build: `FSCTL_ENUM_USN_DATA` answers `ERROR_INVALID_FUNCTION`
    /// on the local ReFS volume, but `FSCTL_READ_USN_JOURNAL` still returns
    /// full `USN_RECORD_V3` identifiers. The test reads one raw batch to pin
    /// the 128-bit IDs, then runs the incremental watcher over a seeded root
    /// through create, rename and delete.
    ///
    /// Run elevated against a ReFS volume with a USN journal:
    ///
    /// ```text
    /// DAE_USN_TEST_ROOT=K:\\ cargo test -p dae-core watches_a_real_refs_journal_with_128_bit_ids -- --ignored
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "requires elevation and DAE_USN_TEST_ROOT pointing at a ReFS volume with a USN journal"]
    fn watches_a_real_refs_journal_with_128_bit_ids() {
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let Some(root) = std::env::var_os("DAE_USN_TEST_ROOT") else {
            eprintln!("DAE_USN_TEST_ROOT is not set; skipping");
            return;
        };
        let root = root.to_string_lossy().into_owned();
        let root = if root.ends_with('\\') {
            root
        } else {
            format!("{root}\\")
        };

        init_test_logger();
        let store_dir = tempfile::tempdir().expect("temp store directory");
        let store = Store::open(store_dir.path()).expect("open store");

        let handle = VolumeHandle::open(&root).expect("elevated volume handle");
        let journal = query_journal(handle.0).expect("ReFS journal");
        let root_frn = root_file_id(&root).expect("root file id");
        assert!(
            root_frn > u128::from(u64::MAX),
            "expected a 128-bit ReFS root, got {root_frn:032x}"
        );

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let unique = format!("dae-usn-probe-{}-{stamp}", std::process::id());
        let probe = std::path::Path::new(&root).join(format!("{unique}.txt"));
        let probe_name = probe
            .file_name()
            .expect("probe name")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&probe, b"probe").expect("write probe");

        let mut read = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: journal.next_usn,
            ReasonMask: WATCHED_REASONS,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 1,
            UsnJournalID: journal.id,
            MinMajorVersion: 2,
            MaxMajorVersion: 3,
        };
        let mut buffer = vec![0u8; IO_BUFFER_BYTES];
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = None;
        while Instant::now() < deadline {
            let mut bytes = 0u32;
            // SAFETY: `read` and `buffer` are live for the call and `bytes`
            // receives the returned length.
            unsafe {
                DeviceIoControl(
                    handle.0,
                    FSCTL_READ_USN_JOURNAL,
                    Some(ptr::from_ref(&read).cast()),
                    size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                    Some(buffer.as_mut_ptr().cast()),
                    buffer.len() as u32,
                    Some(&mut bytes),
                    None,
                )
            }
            .expect("read journal");
            if (bytes as usize) > 8 {
                read.StartUsn = i64::from_le_bytes(buffer[..8].try_into().unwrap());
                if let Some(record) = decode_records(&buffer[8..bytes as usize], DecodeScope::All)
                    .into_iter()
                    .find(|record| record.name == probe_name)
                {
                    seen = Some(record);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let record = seen.expect("the journal must surface the probe record");
        assert!(
            record.frn > u128::from(u64::MAX),
            "the file FRN was truncated to {:032x}",
            record.frn
        );
        assert!(
            record.parent > u128::from(u64::MAX),
            "the parent FRN was truncated to {:032x}",
            record.parent
        );
        assert_eq!(record.parent, root_frn);
        eprintln!(
            "USN test: V3 record frn={:032x} parent={:032x}",
            record.frn, record.parent
        );
        std::fs::remove_file(&probe).expect("remove probe");

        // The sweep is unavailable on this ReFS build, so seed the root row
        // and let the real journal deliver every later record. The parent of
        // each file record is the 128-bit root, which is what would break if
        // `decode_v3` still kept only the low 64 bits.
        let journal = query_journal(handle.0).expect("journal after probe");
        store
            .upsert(&[Entry {
                path: root.clone(),
                name: root.trim_end_matches('\\').to_owned(),
                parent: String::new(),
                is_dir: true,
                frn: Some(root_frn),
            }])
            .expect("seed the root row");
        let watcher_store = store.clone();
        let watcher_root = root.clone();
        std::thread::Builder::new()
            .name("usn-refs-test".into())
            .spawn(move || {
                watch_volume(
                    watcher_store,
                    watcher_root,
                    root_frn,
                    journal.id,
                    journal.next_usn,
                )
            })
            .expect("spawn USN watcher");

        fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if condition() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("the USN watcher did not deliver {what}");
        }

        let created = std::path::Path::new(&root).join(format!("{unique}-created.txt"));
        let created_name = created
            .file_name()
            .expect("created name")
            .to_string_lossy()
            .into_owned();
        let created_path = created.to_string_lossy().into_owned();
        std::fs::write(&created, b"created").expect("create watched file");
        wait_until(
            || {
                store
                    .query(&created_name, std::slice::from_ref(&root), 10)
                    .contains(&created_path)
            },
            "the create record",
        );
        eprintln!("USN test: create seen");

        let renamed = std::path::Path::new(&root).join(format!("{unique}-renamed.txt"));
        let renamed_name = renamed
            .file_name()
            .expect("renamed name")
            .to_string_lossy()
            .into_owned();
        let renamed_path = renamed.to_string_lossy().into_owned();
        std::fs::rename(&created, &renamed).expect("rename watched file");
        wait_until(
            || {
                store
                    .query(&renamed_name, std::slice::from_ref(&root), 10)
                    .contains(&renamed_path)
                    && !store
                        .query(&created_name, std::slice::from_ref(&root), 10)
                        .contains(&created_path)
            },
            "the rename records",
        );
        eprintln!("USN test: rename seen");

        std::fs::remove_file(&renamed).expect("delete watched file");
        wait_until(
            || {
                store
                    .query(&renamed_name, std::slice::from_ref(&root), 10)
                    .is_empty()
            },
            "the delete record",
        );
        eprintln!("USN test: delete seen");
    }

    fn bench_working_set() -> (u64, u64) {
        let pid = std::process::id();
        let script = format!(
            "$p = Get-Process -Id {pid}; Write-Output \"$($p.WorkingSet64) $($p.PeakWorkingSet64)\""
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .expect("powershell");
        let text = String::from_utf8_lossy(&out.stdout);
        let mut parts = text.split_whitespace();
        let current = parts.next().unwrap_or("0").parse().unwrap_or(0);
        let peak = parts.next().unwrap_or("0").parse().unwrap_or(0);
        (current, peak)
    }

    /// Synthetic sweep benchmark, runnable without elevation:
    ///
    /// ```text
    /// DAE_SWEEP_BENCH_MODE=tree|staged DAE_SWEEP_BENCH_N=300000 \
    ///   cargo test -p dae-core reports_synthetic_sweep_cost -- --ignored --nocapture
    /// ```
    ///
    /// `tree` replays the old shape (one full FRN tree plus every resolved
    /// path in memory) through `upsert_tree`; `staged` runs the staged
    /// two-pass `sweep_with_pages` over the same synthetic directory-heavy
    /// records. Both write the same rows into a temporary store, so the
    /// difference is the sweep structure itself (no real volume I/O).
    #[test]
    #[ignore = "manual synthetic sweep benchmark; set DAE_SWEEP_BENCH_MODE=tree|staged"]
    fn reports_synthetic_sweep_cost() {
        let mode = std::env::var("DAE_SWEEP_BENCH_MODE").unwrap_or_else(|_| "staged".to_owned());
        let total: usize = std::env::var("DAE_SWEEP_BENCH_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(80_000);
        let dirs = (total / 10).max(1);
        let files = total.saturating_sub(dirs);
        let root = "C:\\";
        let store_dir = tempfile::TempDir::new().unwrap();
        let store = Store::open(store_dir.path()).unwrap();
        let dir_frn = |idx: usize| -> u128 {
            if idx == 0 {
                ROOT
            } else {
                0x5000_0000_0000_1000u128 + (idx as u128 - 1)
            }
        };
        let file_frn = |idx: usize| -> u128 { 0x5000_0000_1000_0000u128 + idx as u128 };
        let dir_parent = |idx: usize| -> u128 {
            if idx == 0 {
                ROOT
            } else {
                dir_frn((idx - 1) / 4)
            }
        };
        let (before_ws, _) = bench_working_set();
        let started = Instant::now();
        match mode.as_str() {
            "tree" => {
                let mut tree = FrnTree::new();
                for idx in 0..dirs {
                    tree.insert(
                        dir_frn(idx),
                        Node {
                            parent: dir_parent(idx),
                            name: if idx == 0 {
                                String::new()
                            } else {
                                format!("dir{idx}")
                            },
                            is_dir: true,
                        },
                    );
                }
                for idx in 0..files {
                    tree.insert(
                        file_frn(idx),
                        Node {
                            parent: dir_frn(idx % dirs),
                            name: format!("file{idx}.txt"),
                            is_dir: false,
                        },
                    );
                }
                let paths = upsert_tree(&store, root, ROOT, &tree).expect("upsert tree");
                let (ws, peak) = bench_working_set();
                eprintln!(
                    "mode=tree nodes={total} rows={} inc={:.1}MB ws={:.1}MB peak={:.1}MB elapsed={:?}",
                    store.count_entries(),
                    (ws.saturating_sub(before_ws)) as f64 / 1e6,
                    ws as f64 / 1e6,
                    peak as f64 / 1e6,
                    started.elapsed()
                );
                drop(paths);
            }
            "staged" => {
                let page_size = 4096usize;
                let journal = Journal {
                    id: 1,
                    next_usn: 10,
                    max_usn: 20,
                    lowest_valid_usn: 0,
                };
                let result = sweep_with_pages(&store, root, Some(ROOT), &journal, |start, _, _| {
                    let page_start = start as usize;
                    if page_start >= total {
                        return Ok(None);
                    }
                    let end = (page_start + page_size).min(total);
                    let mut records = Vec::with_capacity(end - page_start);
                    for idx in page_start..end {
                        if idx < dirs {
                            records.push(Record {
                                frn: dir_frn(idx),
                                parent: dir_parent(idx),
                                name: if idx == 0 {
                                    String::new()
                                } else {
                                    format!("dir{idx}")
                                },
                                is_dir: true,
                                reason: 0,
                            });
                        } else {
                            records.push(Record {
                                frn: file_frn(idx - dirs),
                                parent: dir_frn((idx - dirs) % dirs),
                                name: format!("file{}.txt", idx - dirs),
                                is_dir: false,
                                reason: 0,
                            });
                        }
                    }
                    Ok(Some((end as u64, records)))
                });
                let (root_frn, _) = result.expect("staged sweep");
                let (ws, peak) = bench_working_set();
                eprintln!(
                    "mode=staged nodes={total} root={root_frn:032x} rows={} inc={:.1}MB ws={:.1}MB peak={:.1}MB elapsed={:?}",
                    store.count_entries(),
                    (ws.saturating_sub(before_ws)) as f64 / 1e6,
                    ws as f64 / 1e6,
                    peak as f64 / 1e6,
                    started.elapsed()
                );
            }
            other => panic!("unknown mode {other}"),
        }
    }

    /// Decode cost of a synthetic whole-volume MFT sweep: 10% directories,
    /// 90% files, v2 records, ~1 MiB pages.
    ///
    /// ```text
    /// cargo test -p dae-core --lib --release reports_the_cost_of_decoding_sweep_pages -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "manual decode benchmark"]
    fn reports_the_cost_of_decoding_sweep_pages() {
        let total: usize = std::env::var("DAE_SWEEP_DECODE_BENCH_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200_000);
        let dirs = (total / 10).max(1);
        let page_records = 8_000usize;
        let mut pages: Vec<Vec<u8>> = Vec::new();
        let mut payload = Vec::new();
        let mut in_page = 0usize;
        for idx in 0..total {
            let is_dir = idx < dirs;
            let frn = 0x5000_0000_0000_1000u128 + idx as u128;
            let name = if is_dir {
                format!("directory-{idx}")
            } else {
                format!("file-{idx}.txt")
            };
            let attributes = if is_dir {
                FILE_ATTRIBUTE_DIRECTORY.0
            } else {
                0
            };
            let record = pack_v2(frn, ROOT, attributes, USN_REASON_FILE_CREATE, &name);
            payload.extend_from_slice(&record);
            in_page += 1;
            if in_page == page_records {
                pages.push(std::mem::take(&mut payload));
                in_page = 0;
            }
        }
        if !payload.is_empty() {
            pages.push(payload);
        }
        let pass = |scope: DecodeScope| -> usize {
            let mut count = 0;
            for page in &pages {
                count += decode_records(page, scope).len();
            }
            count
        };
        let mut all_samples = Vec::new();
        let mut scoped_samples = Vec::new();
        let mut dir_only_samples = Vec::new();
        let mut file_only_samples = Vec::new();
        std::hint::black_box(pass(DecodeScope::All));
        for _ in 0..7 {
            let started = Instant::now();
            let decoded = pass(DecodeScope::All) + pass(DecodeScope::All);
            all_samples.push(started.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(decoded);
            let started = Instant::now();
            let decoded = pass(DecodeScope::DirectoriesOnly) + pass(DecodeScope::FilesOnly);
            scoped_samples.push(started.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(decoded);
            let started = Instant::now();
            let decoded = pass(DecodeScope::DirectoriesOnly);
            dir_only_samples.push(started.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(decoded);
            let started = Instant::now();
            let decoded = pass(DecodeScope::FilesOnly);
            file_only_samples.push(started.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(decoded);
        }
        for samples in [
            &mut all_samples,
            &mut scoped_samples,
            &mut dir_only_samples,
            &mut file_only_samples,
        ] {
            samples.sort_by(f64::total_cmp);
        }
        eprintln!(
            "decode sweep: records={total} pages={} all_x2_median={:.2}ms scoped_median={:.2}ms dir_only_median={:.2}ms file_only_median={:.2}ms",
            pages.len(),
            all_samples[all_samples.len() / 2],
            scoped_samples[scoped_samples.len() / 2],
            dir_only_samples[dir_only_samples.len() / 2],
            file_only_samples[file_only_samples.len() / 2],
        );
    }
}
