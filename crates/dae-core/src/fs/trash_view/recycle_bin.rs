//! Direct reader and operator for the Windows recycle bin.
//!
//! The `trash` crate lists the recycle bin through the shell: enumerating it
//! costs ~0.3 ms per entry, and the per-entry size lookup `list_trash` used to
//! layer on top re-creates a shell item and opens its property store for
//! another ~1.6 ms — 32 s for a 17,900-entry bin, all of it inside the blocking
//! command the trash view waits on before it can paint anything.
//!
//! `$Recycle.Bin\<SID>\` holds one `$I<id>` file per deleted item, whose fixed
//! header carries the payload size, the deletion time, and the absolute path
//! the item had before it was deleted, next to a `$R<id>` payload holding the
//! data itself. Reading those directories is a plain filesystem walk: measured
//! at 0.84 s for the same 17,945 entries, with byte-identical ids and identical
//! name / original-location / deletion-time fields.
//!
//! Restore and purge therefore work on the pair directly instead of asking the
//! shell to resolve the whole bin again: restore renames the payload back to the
//! path recorded in its `$I` file (or copies it back when the payload sits on a
//! different volume), purge removes both halves. Both are still
//! user-initiated, confirmed, and progress-reported, but their cost no longer
//! scales with the size of the bin.
//!
//! Moving items *into* the bin is one `IFileOperation` transaction — one COM
//! initialization and one shell operation for the whole batch, with the
//! standard undo record so Explorer's own Ctrl+Z keeps working.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_RECYCLEONDELETE,
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
};
use windows::core::{HRESULT, HSTRING, PCWSTR};

use crate::fs::local::windows_find::FindEntries;

use super::super::error::FileSystemError;
use super::super::progress::FileOperationProgressReporterTrait;
use super::super::types::path_to_string;
use super::TrashEntry;

/// `$I<id>` header: format version, payload size, then the deletion time.
const METADATA_HEADER_LEN: usize = 24;

/// Version 2 writes the original path's length (UTF-16 code units, terminator
/// included) between the header and the path. Version 1 has no such field.
const METADATA_PATH_LENGTH_LEN: usize = 4;

/// `GetDriveTypeW` results worth walking: fixed disks and removable media.
/// Remote drives answer to a server instead of a local `$Recycle.Bin`, and
/// optical drives are usually empty, so both would cost a failed round trip
/// on every visit. See the `DRIVE_*` return values of `GetDriveTypeW`.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// The error every operation reports when an id does not name a live
/// `$Recycle.Bin` pair. It is the same code the shell-backed selection flow
/// reported for entries that had already been restored or purged elsewhere.
fn missing_entry() -> FileSystemError {
    FileSystemError::InvalidInput("fs.trash_entries_missing".into())
}

/// Whether an error is the "this id no longer names a live pair" answer, which
/// a batch skips instead of failing on.
fn is_missing(error: &FileSystemError) -> bool {
    matches!(error, FileSystemError::InvalidInput(code) if code == "fs.trash_entries_missing")
}

/// Every entry in every local recycle bin, newest deletion first, unsorted
/// aside from the caller's sort.
///
/// Failures are per volume and per entry: an unreadable bin or a `$I` file
/// that cannot be decoded is skipped so one bad item cannot hide the rest of
/// the trash — the same best-effort contract the shell-backed listing had. A
/// bin that exists but cannot be opened at all is reported instead of being
/// presented as an empty trash.
pub(super) fn scan() -> Result<Vec<TrashEntry>, FileSystemError> {
    let mut entries = Vec::new();
    let mut bin_found = false;
    let mut bin_opened = false;

    for volume in local_volumes() {
        let Some(bin_root) = find_child(&volume, "$Recycle.Bin") else {
            continue;
        };
        bin_found = true;
        let Ok(mut sid_dirs) = FindEntries::open(&bin_root) else {
            continue;
        };
        bin_opened = true;

        // Each SID directory is one user's bin. Enumerating all of them matches
        // what the shell's recycle-bin folder reports, measured field-for-field
        // against the shell's own listing.
        while let Some(entry) = sid_dirs.next_entry() {
            if !entry.is_directory() {
                continue;
            }
            collect_bin(&bin_root.join(entry.name()), &mut entries);
        }
    }

    if bin_found && !bin_opened {
        return Err(FileSystemError::Internal("fs.trash_unavailable".into()));
    }
    Ok(entries)
}

/// Collects one `$Recycle.Bin\<SID>` directory into `out`.
fn collect_bin(sid_dir: &Path, out: &mut Vec<TrashEntry>) {
    let Ok(mut entries) = FindEntries::open(sid_dir) else {
        return;
    };

    // A deleted item is a `$I<id>` metadata file plus a `$R<id>` payload that
    // share the id, and the ids only pair up once both halves are known, so
    // the whole directory is read before anything is decoded. `desktop.ini`
    // and any other stray file is not an item and is ignored.
    let mut payloads: HashMap<String, Payload> = HashMap::new();
    let mut metadata_files: Vec<(String, PathBuf)> = Vec::new();

    while let Some(entry) = entries.next_entry() {
        let file_name = entry.name();
        let rendered = file_name.to_string_lossy();
        let Some(tag) = rendered.get(..2) else {
            continue;
        };
        let id = rendered[2..].to_ascii_lowercase();

        if tag.eq_ignore_ascii_case("$I") {
            metadata_files.push((id, sid_dir.join(&file_name)));
        } else if tag.eq_ignore_ascii_case("$R") {
            payloads.insert(
                id,
                Payload {
                    path: sid_dir.join(&file_name),
                    is_directory: entry.is_directory(),
                },
            );
        }
    }

    for (id, metadata_path) in metadata_files {
        let Ok(bytes) = fs::read(&metadata_path) else {
            continue;
        };
        let Some(metadata) = decode_metadata(&bytes) else {
            continue;
        };
        // Without its payload there is nothing left to restore or purge, and
        // no id the caller would recognise.
        let Some(payload) = payloads.get(&id) else {
            continue;
        };

        out.push(TrashEntry {
            // The payload's own path is the trash id: it is what the view
            // hands back for restore and purge, and it needs no lookup
            // through the shell. It is deliberately not run through
            // `path_to_string`: the shell-side id was not normalized either.
            id: payload.path.to_string_lossy().into_owned(),
            name: metadata.name,
            original_parent: metadata.original_parent,
            time_deleted: metadata.time_deleted,
            is_directory: payload.is_directory,
            size_bytes: (!payload.is_directory).then_some(metadata.size_bytes),
        });
    }
}

/// A `$R<id>` payload: where it sits and whether it is a directory.
struct Payload {
    path: PathBuf,
    is_directory: bool,
}

/// What a `$I<id>` file says about the item it was split off from.
struct Metadata {
    size_bytes: u64,
    time_deleted: i64,
    name: String,
    /// The absolute path the item had before deletion, restored verbatim.
    original: PathBuf,
    original_parent: String,
}

/// Decodes a `$I<id>` file: payload size, deletion time, and the absolute path
/// the item had before it was deleted.
fn decode_metadata(bytes: &[u8]) -> Option<Metadata> {
    let header = bytes.get(..METADATA_HEADER_LEN)?;
    let version = u64::from_le_bytes(header[0..8].try_into().ok()?);
    let size_bytes = u64::from_le_bytes(header[8..16].try_into().ok()?);
    let deleted = u64::from_le_bytes(header[16..24].try_into().ok()?);

    let length_prefix = if version >= 2 {
        METADATA_PATH_LENGTH_LEN
    } else {
        0
    };
    let path_bytes = bytes.get(METADATA_HEADER_LEN + length_prefix..)?;
    let units: Vec<u16> = path_bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    if units.is_empty() {
        return None;
    }

    // The path is UTF-16 and NTFS allows unpaired surrogates, so it is kept as
    // an `OsString` instead of going through `String`.
    let original = PathBuf::from(OsString::from_wide(&units));

    Some(Metadata {
        size_bytes,
        time_deleted: filetime_to_unix(deleted),
        name: original.file_name()?.to_string_lossy().into_owned(),
        // An entry with no parent is still listed, showing an unknown original
        // location — the same shape the shell-backed listing produced.
        original_parent: original.parent().map(path_to_string).unwrap_or_default(),
        original,
    })
}

/// Windows FILETIME (100 ns ticks since 1601-01-01) to unix seconds.
fn filetime_to_unix(filetime: u64) -> i64 {
    const EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;
    const TICKS_PER_SECOND: u64 = 10_000_000;

    if filetime < EPOCH_AS_FILETIME {
        return 0;
    }
    ((filetime - EPOCH_AS_FILETIME) / TICKS_PER_SECOND) as i64
}

/// Drive roots worth scanning, from the logical-drive bitmap. The bitmap is
/// read without touching any device, so an unreachable mapped drive cannot
/// stall the scan.
fn local_volumes() -> Vec<PathBuf> {
    let mask = unsafe { GetLogicalDrives() };
    let mut volumes = Vec::new();

    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let root = format!("{}:\\", char::from(b'A' + index as u8));
        let mut wide: Vec<u16> = root.encode_utf16().collect();
        wide.push(0);

        let kind = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if kind == DRIVE_FIXED || kind == DRIVE_REMOVABLE {
            volumes.push(PathBuf::from(root));
        }
    }
    volumes
}

/// Case-insensitive child lookup that keeps the directory's on-disk casing, so
/// ids built from the result compare equal to the shell's.
fn find_child(parent: &Path, wanted: &str) -> Option<PathBuf> {
    let mut entries = FindEntries::open(parent).ok()?;
    while let Some(entry) = entries.next_entry() {
        let name = entry.name();
        if name.to_string_lossy().eq_ignore_ascii_case(wanted) {
            return Some(parent.join(name));
        }
    }
    None
}

/// Accepts only an id that names a `$R<id>` payload directly inside a
/// `$Recycle.Bin` directory or inside one of its SID children.
///
/// The view passes ids it just scanned back to restore and purge, but a
/// command caller can send anything. Restricting the spelling to the standard
/// bin layout keeps a crafted id from naming an arbitrary file the process can
/// delete or move.
fn validate_id(id: &str) -> Result<PathBuf, FileSystemError> {
    let payload = PathBuf::from(id);
    if !payload.is_absolute() {
        return Err(missing_entry());
    }

    let name = payload.file_name().and_then(OsStr::to_str);
    let Some(name) = name else {
        return Err(missing_entry());
    };
    if !name
        .get(..2)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("$R"))
    {
        return Err(missing_entry());
    }

    let is_bin_dir = |directory: &Path| {
        directory
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("$Recycle.Bin"))
    };
    let Some(parent) = payload.parent() else {
        return Err(missing_entry());
    };
    if !is_bin_dir(parent) && !parent.parent().is_some_and(is_bin_dir) {
        return Err(missing_entry());
    }

    Ok(payload)
}

/// The sibling `$I<id>` file that carries a payload's metadata.
fn info_path(payload: &Path) -> Result<PathBuf, FileSystemError> {
    let name = payload.file_name().ok_or_else(missing_entry)?;
    let mut wide: Vec<u16> = name.encode_wide().collect();
    if wide.len() < 2 {
        return Err(missing_entry());
    }
    wide[0] = u16::from(b'$');
    wide[1] = u16::from(b'I');
    Ok(payload.with_file_name(OsString::from_wide(&wide)))
}

/// Reads and decodes the `$I` half of a validated payload.
fn read_metadata(payload: &Path) -> Result<Metadata, FileSystemError> {
    let info = info_path(payload)?;
    let bytes = fs::read(&info).map_err(|_| missing_entry())?;
    decode_metadata(&bytes).ok_or_else(missing_entry)
}

/// Moves one validated payload back to the path its `$I` file recorded.
///
/// A rename is the normal case (the payload and its original location share a
/// volume). `copy_entry_unreported` covers the rare case where the bin was
/// reached through a different volume root, and the payload is removed only
/// after the copy succeeded. A destination that already exists gets the same
/// duplicate-name suffix the copy and move pipelines use, so a restore never
/// overwrites what is there now.
pub(crate) fn restore_one(
    id: &str,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<PathBuf, FileSystemError> {
    restore_one_to(id, None, progress)
}

fn restore_one_to(
    id: &str,
    destination_dir: Option<&Path>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<PathBuf, FileSystemError> {
    let payload = validate_id(id)?;
    let metadata = read_metadata(&payload)?;
    let original = metadata.original;
    let name = original
        .file_name()
        .ok_or_else(missing_entry)?
        .to_string_lossy()
        .into_owned();
    let (target, parent) = match destination_dir {
        Some(dir) => (dir.join(&name), dir.to_path_buf()),
        None => {
            let parent = original.parent().ok_or_else(missing_entry)?.to_path_buf();
            (original, parent)
        }
    };
    progress.begin_entry(&target);

    if destination_dir.is_none() && !parent.try_exists()? {
        fs::create_dir_all(&parent)?;
    }

    let mut destination = target;
    let mut attempt = 0u32;
    while destination.try_exists()? {
        destination = parent.join(crate::fs::transfer::duplicate_name(&name, attempt));
        attempt += 1;
    }

    if fs::rename(&payload, &destination).is_err() {
        crate::fs::local::copy_entry_unreported(&payload, &destination)?;
        remove_payload(&payload)?;
    }

    // The payload is gone from the bin, so the metadata half is stale; drop it
    // only once the restore really happened. A shell cleanup that removed it
    // first is not a restore failure.
    match fs::remove_file(info_path(&payload)?) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    progress.advance(&destination);
    Ok(destination)
}

/// Restores every id in `ids`, returning how many were moved back.
pub(super) fn restore(
    ids: &[String],
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    restore_batch(ids, None, progress)
}

/// Restores every id in `ids` into `destination_dir`, returning how many moved.
pub(super) fn restore_to(
    ids: &[String],
    destination_dir: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    restore_batch(ids, Some(destination_dir), progress)
}

fn restore_batch(
    ids: &[String],
    destination_dir: Option<&Path>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    if ids.is_empty() {
        return Ok(0);
    }
    progress.start(ids.len() as u64);

    let mut restored = 0u64;
    for id in ids {
        // An entry restored or purged elsewhere since the view was read is
        // dropped, exactly as the shell-backed flow dropped it; only a real
        // failure aborts the batch.
        match restore_one_to(id, destination_dir, progress) {
            Ok(_) => restored += 1,
            Err(error) if is_missing(&error) => {
                // The bar counts processed ids, not successes: a skipped id
                // must not leave the operation stuck below its total.
                progress.advance(Path::new(id));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(restored)
}

/// Removes both halves of one validated payload and returns the original path
/// for the caller's progress report.
fn purge_payload(
    id: &str,
    progress: Option<&dyn FileOperationProgressReporterTrait>,
) -> Result<PathBuf, FileSystemError> {
    let payload = validate_id(id)?;
    let original = read_metadata(&payload)
        .map(|metadata| metadata.original)
        .unwrap_or_else(|_| payload.clone());

    if let Some(progress) = progress {
        progress.begin_entry(&original);
    }

    remove_payload(&payload)?;

    // A missing metadata half is not an error: a previous purge or a shell
    // cleanup can leave the payload without its `$I`.
    match fs::remove_file(info_path(&payload)?) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    Ok(original)
}

/// Permanently deletes one payload and its metadata half.
pub(crate) fn purge_one(id: &str) -> Result<(), FileSystemError> {
    purge_payload(id, None).map(|_| ())
}

/// Purges every id in `ids`, returning how many pairs were removed.
pub(super) fn purge(
    ids: &[String],
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    if ids.is_empty() {
        return Ok(0);
    }
    progress.start(ids.len() as u64);

    let mut purged = 0u64;
    for id in ids {
        match purge_payload(id, Some(progress)) {
            Ok(original) => {
                purged += 1;
                progress.advance(&original);
            }
            Err(error) if is_missing(&error) => progress.advance(Path::new(id)),
            Err(error) => return Err(error),
        }
    }
    Ok(purged)
}

/// Permanently deletes everything currently in the local bins.
pub(super) fn empty(
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    let entries = scan()?;
    if entries.is_empty() {
        return Ok(0);
    }
    progress.start(entries.len() as u64);

    let mut purged = 0u64;
    for entry in &entries {
        // The scan already decoded the original location; reporting it avoids
        // reading the `$I` file a second time just for progress.
        let display = Path::new(&entry.original_parent).join(&entry.name);
        progress.begin_entry(&display);
        purge_one(&entry.id)?;
        purged += 1;
        progress.advance(&display);
    }
    Ok(purged)
}

/// Finds the newest trashed entry whose original location matches `parent` and
/// whose name matches `name`.
///
/// Undo keeps `(parent, name)` records instead of trash ids, so a Ctrl+Z after
/// the bin was emptied and refilled has to pick the entry that still belongs to
/// that record. `scan` decodes the `$I` files it walks, so the comparison uses
/// the same normalized spelling on both sides.
pub(crate) fn find_entry(parent: &str, name: &str) -> Option<TrashEntry> {
    scan()
        .ok()?
        .into_iter()
        .filter(|entry| entry.name == name && same_location(&entry.original_parent, parent))
        .max_by_key(|entry| entry.time_deleted)
}

/// The payload ids of entries moved to the bin at or after `since`, keyed by
/// their normalized original path.
///
/// The undo journal records the payload id beside `(parent, name)`, so a Ctrl+Z
/// restores the exact `$R`/`$I` pair without scanning the whole bin. Only `$I`
/// files whose own timestamp says they were written by this batch are decoded,
/// which keeps the lookup proportional to the batch rather than to the bin.
/// A missing answer is normal (a clock skew, a provider that backdates the
/// metadata); the caller then falls back to the full `find_entry` match.
pub(crate) fn ids_since(since: std::time::SystemTime) -> HashMap<String, String> {
    let since_ms = since
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        // A clock before 1970 cannot order anything; take the whole bin.
        .unwrap_or(0)
        .saturating_sub(2_000);

    let mut found: HashMap<String, String> = HashMap::new();
    for volume in local_volumes() {
        let Some(bin_root) = find_child(&volume, "$Recycle.Bin") else {
            continue;
        };
        let Ok(mut sid_dirs) = FindEntries::open(&bin_root) else {
            continue;
        };
        while let Some(sid) = sid_dirs.next_entry() {
            if !sid.is_directory() {
                continue;
            }
            let sid_dir = bin_root.join(sid.name());
            let Ok(mut entries) = FindEntries::open(&sid_dir) else {
                continue;
            };
            while let Some(entry) = entries.next_entry() {
                let name = entry.name();
                if !name
                    .to_string_lossy()
                    .get(..2)
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("$I"))
                {
                    continue;
                }
                let written = entry.modified_millis().unwrap_or(0);
                if written < since_ms {
                    continue;
                }
                let Ok(bytes) = fs::read(sid_dir.join(&name)) else {
                    continue;
                };
                let Some(metadata) = decode_metadata(&bytes) else {
                    continue;
                };
                let Some(payload) = payload_of_info(&sid_dir, &name) else {
                    continue;
                };
                found.insert(
                    normalize_location(&metadata.original.to_string_lossy()),
                    payload.to_string_lossy().into_owned(),
                );
            }
        }
    }
    found
}

/// The `$R<id>` payload that pairs with a `$I<id>` metadata file name.
fn payload_of_info(sid_dir: &Path, info_name: &OsStr) -> Option<PathBuf> {
    let mut wide: Vec<u16> = info_name.encode_wide().collect();
    if wide.len() < 2 {
        return None;
    }
    wide[0] = u16::from(b'$');
    wide[1] = u16::from(b'R');
    Some(sid_dir.join(OsString::from_wide(&wide)))
}

/// The normalized spelling of a path that may no longer exist.
pub(crate) fn normalized_location(path: &str) -> String {
    normalize_location(path)
}

/// Whether two recorded trash locations name the same directory after removing
/// the spelling differences Windows tolerates: a verbatim prefix, mixed
/// separators, a trailing separator, and letter case.
pub(crate) fn same_location(left: &str, right: &str) -> bool {
    normalize_location(left) == normalize_location(right)
}

fn normalize_location(path: &str) -> String {
    let path = path
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| path.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| path.to_owned());

    path.trim_end_matches(['\\', '/'])
        .replace('/', r"\")
        .to_lowercase()
}

/// Moves `paths` into the recycle bin as one shell transaction.
///
/// The shell operation gives the batch a single undo record (`FOF_ALLOWUNDO`)
/// and recycles instead of deleting (`FOFX_RECYCLEONDELETE`), matching what
/// `trash::delete` did per path but without re-initializing COM and paying the
/// shell setup for every item. `FOF_NOCONFIRMATION` and `FOF_SILENT` are
/// required because the call runs on a background thread with its own progress
/// reporter and no window to own a prompt.
pub(crate) fn move_to_trash(paths: &[String]) -> Result<(), FileSystemError> {
    if paths.is_empty() {
        return Ok(());
    }

    /// An apartment this call initialized itself; `S_FALSE` means the thread
    /// already had one and must not uninitialize it.
    struct CoApartment {
        owned: bool,
    }

    impl CoApartment {
        fn enter() -> Result<Self, FileSystemError> {
            let result: HRESULT = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            match result.0 {
                0 => Ok(Self { owned: true }),
                1 => Ok(Self { owned: false }),
                code => Err(FileSystemError::Internal(format!(
                    "CoInitializeEx failed with HRESULT {code:#010x}"
                ))),
            }
        }
    }

    impl Drop for CoApartment {
        fn drop(&mut self) {
            if self.owned {
                unsafe { CoUninitialize() };
            }
        }
    }

    let _apartment = CoApartment::enter()?;

    // SAFETY: the apartment is initialized above, every item is created from a
    // valid path, and the operation object owns the items it was handed until
    // `PerformOperations` returns.
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        // Silent because the batch runs on a blocking thread with its own
        // progress reporter: a shell progress dialog would outlive the view.
        operation
            .SetOperationFlags(
                FOF_ALLOWUNDO
                    | FOFX_RECYCLEONDELETE
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_SILENT,
            )
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;

        for path in paths {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_str()), None)
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
            operation
                .DeleteItem(&item, None)
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        }

        operation
            .PerformOperations()
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;

        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| FileSystemError::Internal(error.to_string()))?
            .as_bool()
        {
            return Err(FileSystemError::Internal(
                "fs.trash_operation_aborted".into(),
            ));
        }
    }

    Ok(())
}

/// Removes a payload according to its own type, following no links.
fn remove_payload(payload: &Path) -> Result<(), FileSystemError> {
    let metadata = match fs::symlink_metadata(payload) {
        Ok(metadata) => metadata,
        // The pair can be half-gone already; a missing payload leaves nothing
        // to remove, and the caller still drops the metadata half.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if metadata.is_dir() {
        fs::remove_dir_all(payload)?;
    } else {
        fs::remove_file(payload)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::progress::FileOperationProgressReporterTrait;
    use crate::fs::test_support::TestProgress;

    /// Unix seconds as a FILETIME.
    fn filetime(unix_seconds: u64) -> u64 {
        116_444_736_000_000_000 + unix_seconds * 10_000_000
    }

    /// The bytes of a version 2 `$I` file.
    fn version_2_file(size_bytes: u64, deleted: u64, original: &str) -> Vec<u8> {
        let units: Vec<u16> = original.encode_utf16().chain(std::iter::once(0)).collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u64.to_le_bytes());
        bytes.extend_from_slice(&size_bytes.to_le_bytes());
        bytes.extend_from_slice(&deleted.to_le_bytes());
        bytes.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn decodes_a_version_2_metadata_file() {
        let bytes = version_2_file(320, filetime(1_600_000_000), r"K:\code\dae\dist\razor.svg");
        let metadata = decode_metadata(&bytes).expect("decoded");
        assert_eq!(metadata.size_bytes, 320);
        assert_eq!(metadata.time_deleted, 1_600_000_000);
        assert_eq!(metadata.name, "razor.svg");
        assert_eq!(metadata.original_parent, r"K:\code\dae\dist");
        assert_eq!(
            metadata.original,
            PathBuf::from(r"K:\code\dae\dist\razor.svg")
        );
    }

    #[test]
    fn decodes_a_version_1_metadata_file() {
        // Version 1 writes the path straight after the header, with no length.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&7u64.to_le_bytes());
        bytes.extend_from_slice(&filetime(42).to_le_bytes());
        for unit in r"C:\tmp\notes.txt".encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }

        let metadata = decode_metadata(&bytes).expect("decoded");
        assert_eq!(metadata.size_bytes, 7);
        assert_eq!(metadata.time_deleted, 42);
        assert_eq!(metadata.name, "notes.txt");
        assert_eq!(metadata.original_parent, r"C:\tmp");
        assert_eq!(metadata.original, PathBuf::from(r"C:\tmp\notes.txt"));
    }

    #[test]
    fn rejects_metadata_files_without_a_path() {
        assert!(decode_metadata(&[]).is_none());
        assert!(decode_metadata(&[0u8; METADATA_HEADER_LEN]).is_none());

        let mut truncated = version_2_file(1, 0, r"C:\a.txt");
        truncated.truncate(METADATA_HEADER_LEN + METADATA_PATH_LENGTH_LEN);
        assert!(decode_metadata(&truncated).is_none());
    }

    #[test]
    fn converts_filetime_to_unix_seconds() {
        assert_eq!(filetime_to_unix(0), 0);
        assert_eq!(filetime_to_unix(filetime(0)), 0);
        assert_eq!(filetime_to_unix(filetime(1_600_000_000)), 1_600_000_000);
    }

    /// Writes a `$I`/`$R` pair into a standard bin layout and returns the
    /// payload path (the trash id).
    fn write_pair(root: &Path, original: &Path, bytes: &[u8]) -> PathBuf {
        let sid = root.join("$Recycle.Bin").join("S-1-5-21-1");
        fs::create_dir_all(&sid).expect("sid directory");
        let original = original.to_str().expect("utf-8 test path");
        fs::write(
            sid.join("$IXXXXXXXX"),
            version_2_file(bytes.len() as u64, filetime(100), original),
        )
        .expect("metadata file");
        let payload = sid.join("$RXXXXXXXX");
        fs::write(&payload, bytes).expect("payload");
        payload
    }

    #[test]
    fn restores_a_pair_recreates_the_parent_and_drops_the_metadata() {
        let root = tempfile::tempdir().expect("temp dir");
        let original = root.path().join("orig").join("file.txt");
        let payload = write_pair(root.path(), &original, b"payload");

        let progress = TestProgress::new();
        progress.start(1);
        let restored = restore_one(&payload.to_string_lossy(), &progress).expect("restore");

        assert_eq!(restored, original);
        assert_eq!(fs::read(&restored).expect("restored bytes"), b"payload");
        assert!(root.path().join("orig").is_dir(), "parent recreated");
        assert!(!payload.exists(), "payload left the bin");
        assert!(
            !root
                .path()
                .join("$Recycle.Bin")
                .join("S-1-5-21-1")
                .join("$IXXXXXXXX")
                .exists(),
            "metadata half removed"
        );
        progress.finish();
    }

    #[test]
    fn a_restore_collision_uses_the_duplicate_suffix() {
        let root = tempfile::tempdir().expect("temp dir");
        let original = root.path().join("orig").join("report.txt");
        fs::create_dir_all(original.parent().expect("parent")).expect("orig directory");
        fs::write(&original, b"already here").expect("existing file");
        let payload = write_pair(root.path(), &original, b"payload");

        let progress = TestProgress::new();
        progress.start(1);
        let restored = restore_one(&payload.to_string_lossy(), &progress).expect("restore");

        let expected = original
            .parent()
            .expect("parent")
            .join(crate::fs::transfer::duplicate_name("report.txt", 0));
        assert_eq!(restored, expected);
        assert_eq!(
            fs::read(&original).expect("existing bytes"),
            b"already here"
        );
        assert_eq!(fs::read(&restored).expect("restored bytes"), b"payload");
        progress.finish();
    }

    #[test]
    fn purges_both_halves_of_a_pair() {
        let root = tempfile::tempdir().expect("temp dir");
        let original = root.path().join("orig").join("file.txt");
        let payload = write_pair(root.path(), &original, b"payload");
        let info = payload.with_file_name("$IXXXXXXXX");

        let progress = TestProgress::new();
        let purged = purge(&[payload.to_string_lossy().into_owned()], &progress).expect("purge");

        assert_eq!(purged, 1);
        assert!(!payload.exists(), "payload removed");
        assert!(!info.exists(), "metadata removed");
        assert!(!original.exists(), "original never existed");
        progress.finish();
    }

    /// A view can go stale between the scan and the click: an entry restored
    /// or purged in another window must be dropped, not abort the batch.
    #[test]
    fn a_batch_skips_a_pair_that_vanished() {
        let root = tempfile::tempdir().expect("temp dir");
        let original = root.path().join("orig").join("file.txt");
        let payload = write_pair(root.path(), &original, b"payload");
        let vanished = payload.with_file_name("$RZZZZZZZZ");
        let ids = vec![
            vanished.to_string_lossy().into_owned(),
            payload.to_string_lossy().into_owned(),
        ];

        let progress = TestProgress::new();
        let restored = restore(&ids, &progress).expect("batch restore");
        assert_eq!(restored, 1);
        assert_eq!(fs::read(&original).expect("restored bytes"), b"payload");
        progress.finish();
    }

    #[test]
    fn reject_ids_that_do_not_name_a_recycle_bin_payload() {
        let root = tempfile::tempdir().expect("temp dir");
        let outside = root.path().join("evil.txt");
        fs::write(&outside, b"data").expect("outside file");

        let crafted = root
            .path()
            .join("$Recycle.Bin")
            .join("S")
            .join("$Rab")
            .join("..")
            .join("..")
            .join("x");

        for id in [outside.to_string_lossy(), crafted.to_string_lossy()] {
            let progress = TestProgress::new();
            assert!(matches!(
                restore_one(&id, &progress),
                Err(FileSystemError::InvalidInput(code)) if code == "fs.trash_entries_missing"
            ));
            assert!(matches!(
                purge_one(&id),
                Err(FileSystemError::InvalidInput(code)) if code == "fs.trash_entries_missing"
            ));
        }
        assert!(outside.exists(), "a rejected id touched nothing");
    }
}
