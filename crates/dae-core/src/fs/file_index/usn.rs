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
use std::time::{Duration, Instant};
use std::{mem::size_of, ptr, slice, thread};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION,
    ERROR_JOURNAL_ENTRY_DELETED, GENERIC_READ, HANDLE,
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
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, MFT_ENUM_DATA_V1,
    READ_USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V2, USN_REASON_FILE_CREATE,
    USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, USN_RECORD_V2,
    USN_RECORD_V3,
};
use windows::core::{HRESULT, HSTRING, PCWSTR};

use crate::fs::file_index::store::{Entry, Store, VolumeCursor, same_path};
use crate::fs::local::windows_find::FindEntries;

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

/// FRN → node. One per volume: the sweep fills it, the watcher keeps it
/// current, and every record the watcher applies is answered against it.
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
        return Some(Covered {
            root_frn: cursor.root_frn,
            journal_id: journal.id,
            start_usn: cursor.next_usn,
        });
    }

    // `journal.next_usn` was captured before the populate below, so the
    // persisted position is at or before the sweep's own start: replaying
    // from it repeats the changes made during the sweep, which is harmless
    // (upserts and removes are idempotent) and never skips one.
    let Some(root_frn) = populate_volume(store, root, handle.0, journal.max_usn) else {
        // No rows to trust, so a cursor from an earlier life would resume
        // into a half-empty table. Drop it; the next start sweeps again.
        store.clear_volume_cursor(root);
        return None;
    };
    if let Err(error) = store.set_volume_cursor(root, journal.id, journal.next_usn, root_frn) {
        // The rows are queryable; only the restart is slower.
        log::warn!("Could not persist the USN position for {root}: {error}");
    }
    if let Err(error) = store.mark_root(root, true) {
        log::warn!("USN index could not mark {root} covered: {error}");
        return None;
    }
    Some(Covered {
        root_frn,
        journal_id: journal.id,
        start_usn: journal.next_usn,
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

/// Fills the store for one volume and answers its root FRN.
///
/// The MFT sweep is the normal path. A volume whose file system refuses
/// `FSCTL_ENUM_USN_DATA` (`ERROR_INVALID_FUNCTION`, which ReFS on the local
/// build answers) still has a readable journal, so it gets the breadth-first
/// crawl instead of the feeder: the journal then keeps it current, and rows
/// without an FRN are resolved through `OpenFileById`.
fn populate_volume(store: &Store, root: &str, handle: HANDLE, max_usn: i64) -> Option<u128> {
    match sweep(handle, max_usn) {
        Ok(tree) => {
            // The real 128-bit root ID is what ReFS V3 records name. NTFS's
            // enumeration omits the root record itself on some builds, so the
            // root is also usable when the tree only names it as a parent. Keep
            // the tree-shape fallback for a volume whose `FileIdInfo` read
            // failed or whose 128-bit encoding disagrees with the journal.
            let root_frn = root_file_id(root)
                .filter(|frn| tree_names_root(&tree, *frn))
                .or_else(|| find_root_frn(&tree))?;
            if let Err(error) = upsert_tree(store, root, root_frn, &tree) {
                log::warn!("Could not populate the USN index for {root}: {error}");
                return None;
            }
            Some(root_frn)
        }
        Err(error) if error.code() == HRESULT::from_win32(ERROR_INVALID_FUNCTION.0) => {
            // ReFS hybrid: the enumeration is unsupported, but the journal is
            // not. No feeder here, because the journal can keep this volume
            // fresh — the crawl only has to supply the initial names.
            log::info!("USN sweep unsupported on {root}; using the ReFS crawl hybrid");
            if let Err(error) = crawl_volume(store, root) {
                log::warn!("ReFS crawl of {root} failed: {error}");
                return None;
            }
            // Without a swept root ID, 0 means "unknown": the watcher then
            // resolves every parent through `OpenFileById`, which is slower
            // but always correct.
            let root_frn = root_file_id(root).unwrap_or_else(|| {
                log::warn!(
                    "Could not read the root file id of {root}; journal paths use OpenFileById"
                );
                0
            });
            Some(root_frn)
        }
        Err(error) => {
            log::warn!("USN index skipped {root}: {error}; the crawl fallback covers it");
            None
        }
    }
}

/// Breadth-first crawl for a journal-capable volume whose MFT cannot be
/// enumerated. Rows carry no FRN — the `FindFirstFileExW` API does not
/// report one — so the watcher's `OpenFileById` fallback resolves them.
/// Unreadable directories are skipped, matching the feeder's behaviour; a
/// partially readable volume is still worth indexing.
fn crawl_volume(store: &Store, root: &str) -> rusqlite::Result<()> {
    let mut batch: Vec<Entry> = Vec::with_capacity(UPSERT_BATCH);
    batch.push(Entry {
        path: root.to_owned(),
        name: root.trim_end_matches('\\').to_owned(),
        parent: String::new(),
        is_dir: true,
        frn: None,
    });
    let mut pending: VecDeque<String> = VecDeque::new();
    pending.push_back(root.to_owned());
    while let Some(directory) = pending.pop_front() {
        let Ok(mut entries) = FindEntries::open(Path::new(&directory)) else {
            continue;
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
            batch.push(Entry {
                path: path.clone(),
                name,
                parent: directory.clone(),
                is_dir,
                frn: None,
            });
            if is_dir {
                pending.push_back(path);
            }
            if batch.len() >= UPSERT_BATCH {
                store.upsert(&batch)?;
                batch.clear();
            }
        }
    }
    if !batch.is_empty() {
        store.upsert(&batch)?;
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
        return Err(windows::core::Error::from_hresult(HRESULT::from_win32(
            ERROR_INSUFFICIENT_BUFFER.0,
        )));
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

/// Whole-MFT sweep via `FSCTL_ENUM_USN_DATA`: every record contributes one
/// FRN → (parent, name, kind) node, until the CTL reports
/// `ERROR_HANDLE_EOF` — which is how it says the walk ran off the end of the
/// file record table.
fn sweep(handle: HANDLE, max_usn: i64) -> windows::core::Result<FrnTree> {
    let mut input = MFT_ENUM_DATA_V1 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: max_usn,
        MinMajorVersion: 2,
        MaxMajorVersion: 3,
    };
    let mut buffer = vec![0u8; IO_BUFFER_BYTES];
    let mut tree = FrnTree::new();

    loop {
        let mut bytes = 0u32;
        // SAFETY: `input` is an owned CTL input, `buffer` is output storage
        // sized for a batch of records, and `bytes` receives the count.
        let result = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                Some(ptr::from_ref(&input).cast()),
                size_of::<MFT_ENUM_DATA_V1>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                Some(&mut bytes),
                None,
            )
        };
        match result {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_HANDLE_EOF.0) => break,
            Err(error) => return Err(error),
            Ok(()) => {
                if (bytes as usize) < 8 {
                    break;
                }
                // The first 8 bytes name the record to continue from.
                input.StartFileReferenceNumber =
                    u64::from_le_bytes(buffer[..8].try_into().unwrap());
                for record in decode_records(&buffer[8..bytes as usize]) {
                    tree.insert(
                        record.frn,
                        Node {
                            parent: record.parent,
                            name: record.name,
                            is_dir: record.is_dir,
                        },
                    );
                }
            }
        }
    }
    Ok(tree)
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
                for record in decode_records(&buffer[8..bytes as usize]) {
                    apply_record(&store, &root, handle.0, &mut pending_renames, record);
                }
                dirty = true;
                if last_persist.elapsed() >= CURSOR_PERSIST_INTERVAL {
                    persist_cursor(&store, &root, journal_id, read.StartUsn, root_frn);
                    dirty = false;
                    last_persist = Instant::now();
                }
            }
            Err(error) if error.code() == HRESULT::from_win32(ERROR_JOURNAL_ENTRY_DELETED.0) => {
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
    if let Err(error) = store.forget_root(root) {
        log::warn!("Could not drop stale rows for {root}: {error}");
        return false;
    }
    // `populate_volume` can take minutes; the position was captured first,
    // so the watcher replays everything that changed during the rebuild.
    let Some(swept_root) = populate_volume(store, root, handle, journal.max_usn) else {
        store.clear_volume_cursor(root);
        return false;
    };
    *root_frn = swept_root;
    if let Err(error) = store.mark_root(root, true) {
        log::warn!("Could not re-mark {root} covered: {error}");
    }
    persist_cursor(store, root, journal.id, journal.next_usn, swept_root);
    // A recreated journal gets a new id; either way the read re-anchors.
    read.UsnJournalID = journal.id;
    read.StartUsn = journal.next_usn;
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

/// Resolves the whole FRN tree to paths and upserts it in batches, volume
/// root entry included (`C:\` itself, the one row whose parent is empty).
/// Orphans — `$MFT` and friends, whose parent never reaches the root — have
/// no path and are left out, which is also what keeps system metadata out
/// of the index.
fn upsert_tree(store: &Store, root: &str, root_frn: u128, tree: &FrnTree) -> rusqlite::Result<()> {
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
    Ok(())
}

/// Decodes the packed record run that follows a CTL's 8-byte position field.
/// Stops at the first record it cannot vouch for — a zero length, a truncated
/// tail, an unknown version — rather than guessing the stride.
fn decode_records(payload: &[u8]) -> Vec<Record> {
    let mut records = Vec::new();
    let mut offset = 0;
    while payload.len() - offset >= size_of::<USN_RECORD_V2>() {
        let length = u32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap()) as usize;
        if length == 0 || payload.len() - offset < length {
            break;
        }
        let major = u16::from_le_bytes(payload[offset + 4..offset + 6].try_into().unwrap());
        let decoded = match major {
            3 => decode_v3(payload, offset, length),
            2 => decode_v2(payload, offset, length),
            _ => None,
        };
        let Some(record) = decoded else {
            break;
        };
        records.push(record);
        offset += length;
    }
    records
}

/// One V2 record: 64-bit FRNs, the shape NTFS answers with.
fn decode_v2(payload: &[u8], offset: usize, length: usize) -> Option<Record> {
    if length < size_of::<USN_RECORD_V2>() {
        return None;
    }
    // SAFETY: `offset` was bounds-checked against the payload, and the
    // reads are unaligned because records are byte-packed.
    let base = unsafe { payload.as_ptr().add(offset) };
    let record = unsafe { ptr::read_unaligned(base as *const USN_RECORD_V2) };
    let name_offset = record.FileNameOffset as usize;
    let name_length = record.FileNameLength as usize;
    if name_offset + name_length > length {
        return None;
    }
    let name = decode_name(unsafe { base.add(name_offset) }, name_length);
    Some(Record {
        // NTFS only uses the low 64 bits; ReFS V2 never appears, and the zero
        // extension keeps both spellings in one key space.
        frn: u128::from(record.FileReferenceNumber),
        parent: u128::from(record.ParentFileReferenceNumber),
        name,
        is_dir: record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        reason: record.Reason,
    })
}

/// One V3 record: the full 128-bit file ID ReFS assigns. NTFS may answer V3
/// too, with the high half zero, which reads the same as V2's number.
fn decode_v3(payload: &[u8], offset: usize, length: usize) -> Option<Record> {
    if length < size_of::<USN_RECORD_V3>() {
        return None;
    }
    // SAFETY: `offset` was bounds-checked against the payload; the read is
    // unaligned because records are byte-packed.
    let base = unsafe { payload.as_ptr().add(offset) };
    let record = unsafe { ptr::read_unaligned(base as *const USN_RECORD_V3) };
    let name_offset = record.FileNameOffset as usize;
    let name_length = record.FileNameLength as usize;
    if name_offset + name_length > length {
        return None;
    }
    let name = decode_name(unsafe { base.add(name_offset) }, name_length);
    Some(Record {
        frn: u128::from_le_bytes(record.FileReferenceNumber.Identifier),
        parent: u128::from_le_bytes(record.ParentFileReferenceNumber.Identifier),
        name,
        is_dir: record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        reason: record.Reason,
    })
}

/// The record's name as UTF-16, decoded lossily: a filename the volume
/// accepted is decoded the same way the shell would show it.
fn decode_name(base: *const u8, length: usize) -> String {
    // SAFETY: `length` bytes at `base` were bounds-checked by the caller.
    let bytes = unsafe { slice::from_raw_parts(base, length) };
    String::from_utf16_lossy(
        &bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<u16>>(),
    )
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

        let records = decode_records(&payload);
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
        let records = decode_records(&payload);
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

        let records = decode_records(&payload);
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
        assert!(decode_records(&payload).is_empty());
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
        assert!(decode_records(&payload).is_empty());
    }

    #[test]
    fn joins_without_doubling_the_root_separator() {
        assert_eq!(join_component("C:\\", "Users"), "C:\\Users");
        assert_eq!(join_component("C:\\Users", "me"), "C:\\Users\\me");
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
                if let Some(record) = decode_records(&buffer[8..bytes as usize])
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
}
