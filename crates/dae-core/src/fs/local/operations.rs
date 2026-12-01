use crate::fs::error::FileSystemError;
use crate::fs::progress::FileOperationProgressReporterTrait;
use crate::fs::transfer::{duplicate_name, path_contains};
use crate::fs::transfer_control::TransferControl;
use crate::fs::types::{
    ConflictAction, NewEntryKind, TransferPair, canonical_path, path_to_string,
};
use rayon::prelude::*;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::collections::HashSet;
#[cfg(target_os = "linux")]
use std::ffi::{CStr, CString};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::RawFd;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Buffer used when a rate limit forces the copy through this crate instead of
/// `fs::copy`. Same 256 KiB the cross-backend stream uses.
const THROTTLED_CHUNK_BYTES: usize = 256 * 1024;

/// One `copy_file_range(2)` request. The kernel copies across filesystem
/// extents and may return less; a chunk this size keeps one call comfortably
/// below the usual `/proc/sys/fs/copy_file_range` caps.
#[cfg(target_os = "linux")]
const COPY_RANGE_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Files at least this large report progress by polling the destination while
/// `fs::copy` runs. Smaller files finish between two frames, so an extra
/// thread per file would buy nothing; a large one is where the bar is watched.
/// The Linux fast path above no longer polls — it reports each copied chunk —
/// but the advisory-cache and throttled paths still use the threshold.
const PROGRESS_POLL_MIN_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(not(target_os = "linux"))]
const PROGRESS_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// File-system pairs where `FICLONE` already failed. A copy of a whole
/// directory otherwise pays one doomed ioctl per file; the pair is what
/// decides, because the answer is a property of the two mounts.
#[cfg(target_os = "linux")]
fn clone_cache() -> &'static std::sync::Mutex<HashSet<(u64, u64)>> {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashSet<(u64, u64)>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));
    &CACHE
}

/// One `FICLONE` on two already-open descriptors.
#[cfg(target_os = "linux")]
fn clone_fds(source: &fs::File, destination: &fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    let clone = libc::_IOW::<libc::c_int>(0x94, 9);
    // SAFETY: both descriptors are valid for the call. FICLONE reads the
    // source descriptor and writes the destination file.
    if unsafe { libc::ioctl(destination.as_raw_fd(), clone, source.as_raw_fd()) } == 0 {
        return Ok(());
    }
    Err(std::io::Error::last_os_error())
}

/// Attempts a filesystem-level reflink of `source` into `destination`.
///
/// Btrfs, XFS with reflink and bcachefs answer in one metadata-only ioctl; a
/// filesystem without clone support fails with `EOPNOTSUPP`/`ENOTTY`/`EXDEV`
/// and the caller falls back to the normal copy. The destination is therefore
/// created (and truncated) here, and permissions are copied to match
/// `std::fs::copy`; anything after a failed ioctl is overwritten by the copy.
#[cfg(all(target_os = "linux", test))]
fn try_clone_file(source: &Path, destination: &Path) -> bool {
    let Ok(source_file) = fs::File::open(source) else {
        return false;
    };
    let Ok(destination_file) = fs::File::create(destination) else {
        return false;
    };
    if clone_fds(&source_file, &destination_file).is_err() {
        return false;
    }

    // `fs::copy` copies the source mode; a clone must not silently leave the
    // destination with the process umask instead.
    let Ok(metadata) = source_file.metadata() else {
        return false;
    };
    destination_file
        .set_permissions(metadata.permissions())
        .is_ok()
}

// Test hook: make the clone attempt skip so the `copy_file_range` fallback is
// exercised on a host whose file system happens to support reflinks.
#[cfg(all(target_os = "linux", test))]
thread_local! {
    static FORCE_COPY_RANGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `source` and `destination` hold copies on the same file system and the
/// kernel clone ioctl is not known to be unsupported for that pair.
#[cfg(target_os = "linux")]
fn clone_supported(source_dev: u64, destination: &fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;

    #[cfg(test)]
    if FORCE_COPY_RANGE.with(|force| force.get()) {
        return false;
    }

    let Ok(destination) = destination.metadata() else {
        return false;
    };
    let key = (source_dev, destination.dev());
    if key.0 != key.1 {
        return false;
    }
    !clone_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains(&key)
}

/// The offset type `libc::copy_file_range` takes. glibc's prototype uses
/// `off64_t`; musl's uses `off_t`. Both are 64-bit on the targets this crate
/// builds for, but the pointer types differ, so the alias follows the libc.
#[cfg(all(
    target_os = "linux",
    not(any(target_env = "musl", target_env = "ohos"))
))]
type CopyOffset = libc::off64_t;

#[cfg(all(target_os = "linux", any(target_env = "musl", target_env = "ohos")))]
type CopyOffset = libc::off_t;

/// One advisory cache hint, best effort: `posix_fadvise` reports its failure
/// through the return value instead of errno, and none of these hints are
/// required for correctness.
#[cfg(target_os = "linux")]
fn advise_cache(file: &fs::File, advice: libc::c_int) {
    use std::os::fd::AsRawFd;

    // SAFETY: the descriptor belongs to `file` and the advice is advisory.
    unsafe {
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, advice);
    }
}

/// Copies one regular file through one source and one destination descriptor.
///
/// Every size tries `FICLONE` first — a small file is exactly where a
/// metadata-only clone saves the most, and the negative cache keeps a
/// filesystem that answered "no" from paying the ioctl again. The fallback
/// stays on the same two descriptors and reports each `copy_file_range(2)`
/// chunk, so there is no 50 ms poller thread and no reopen of either file for
/// the final page-cache advice.
#[cfg(target_os = "linux")]
fn copy_file_fast(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileExt, MetadataExt};

    let source_file = fs::File::open(source)?;
    let expected = metadata.len();
    let target = expected.max(1);
    let destination_file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(destination)?;

    if clone_supported(metadata.dev(), &destination_file) {
        match clone_fds(&source_file, &destination_file) {
            Ok(()) => {
                destination_file.set_permissions(metadata.permissions())?;
                progress.advance_by(target, source);
                return Ok(());
            }
            Err(error) => {
                // A transient failure (ENOSPC, EIO) must not poison the pair;
                // a semantic refusal will repeat for every file on the mounts.
                if matches!(
                    error.raw_os_error(),
                    Some(
                        libc::EOPNOTSUPP | libc::ENOTTY | libc::EXDEV | libc::EINVAL | libc::EPERM
                    )
                ) && let Ok(destination_meta) = destination_file.metadata()
                {
                    clone_cache()
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert((metadata.dev(), destination_meta.dev()));
                }
            }
        }
    }
    // The failed ioctl left the destination's contents unspecified; the byte
    // copy starts from an empty file.
    destination_file.set_len(0)?;

    let large = expected >= PROGRESS_POLL_MIN_BYTES;
    if large {
        advise_cache(&source_file, libc::POSIX_FADV_SEQUENTIAL);
    }

    let mut reported = 0u64;
    let mut offset_in: CopyOffset = 0;
    let mut offset_out: CopyOffset = 0;
    let mut fallback = false;
    while reported < target {
        let chunk = usize::try_from((target - reported).min(COPY_RANGE_CHUNK_BYTES as u64))
            .unwrap_or(COPY_RANGE_CHUNK_BYTES);
        // SAFETY: both descriptors are live, the offsets are live out-params,
        // and the length is bounded by the remaining bytes of the source.
        let copied = unsafe {
            libc::copy_file_range(
                source_file.as_raw_fd(),
                &mut offset_in,
                destination_file.as_raw_fd(),
                &mut offset_out,
                chunk,
                0,
            )
        };
        if copied > 0 {
            reported += copied as u64;
            progress.advance_by(copied as u64, source);
            continue;
        }
        if copied == 0 {
            // The source ended before its metadata said it would.
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS | libc::EXDEV | libc::EOPNOTSUPP | libc::EINVAL | libc::EPERM)
        ) {
            // Some file systems implement the syscall but reject the copy
            // (cross-device, sendfile-less FUSE, seccomp). Read/write through
            // the same descriptors, from the offsets already reached.
            fallback = true;
            break;
        }
        return Err(error.into());
    }

    if fallback {
        let mut buffer = vec![0u8; THROTTLED_CHUNK_BYTES];
        loop {
            let remaining = target - reported;
            if remaining == 0 {
                break;
            }
            let want = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let read = source_file.read_at(&mut buffer[..want], offset_in as u64)?;
            if read == 0 {
                break;
            }
            let mut written = 0;
            while written < read {
                let count = destination_file
                    .write_at(&buffer[written..read], offset_out as u64 + written as u64)?;
                if count == 0 {
                    return Err(io::Error::from(io::ErrorKind::WriteZero).into());
                }
                written += count;
            }
            offset_in += read as CopyOffset;
            offset_out += read as CopyOffset;
            reported += read as u64;
            progress.advance_by(read as u64, source);
        }
    }

    if reported < target {
        progress.advance_by(target - reported, source);
    }
    destination_file.set_permissions(metadata.permissions())?;

    if large {
        advise_cache(&source_file, libc::POSIX_FADV_DONTNEED);
        advise_cache(&destination_file, libc::POSIX_FADV_DONTNEED);
    }
    Ok(())
}

/// Pool the bulk local tree operations run on.
///
/// `par_iter` would otherwise use rayon's *global* pool — the pool directory
/// listings read per-entry metadata on, which sits on the critical path to
/// painting the explorer. A copy of a large tree running there would starve
/// the very listing that is trying to render, so bulk transfers get their own
/// bounded pool, sized to leave one core for listings, search, and the UI.
///
/// Blocking I/O keeps the pool's threads busy by design; the pool is what caps
/// how much of it can happen at once.
fn transfer_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();

    POOL.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(4)
            .saturating_sub(1)
            .max(2);

        ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|index| format!("dae-transfer-{index}"))
            .build()
            .expect("build the transfer thread pool")
    })
}

pub fn rename_entry_sync(path: PathBuf, new_name: String) -> Result<(), FileSystemError> {
    validate_entry_name(&new_name)?;
    fs::symlink_metadata(&path)?;

    let parent = path.parent().ok_or_else(|| {
        FileSystemError::InvalidInput("The root of a volume cannot be renamed".into())
    })?;
    let destination = parent.join(new_name);

    if destination == path {
        return Ok(());
    }

    ensure_path_is_available(&destination)?;
    fs::rename(path, destination)?;
    Ok(())
}

pub fn create_entry_sync(
    directory: PathBuf,
    name: String,
    kind: NewEntryKind,
) -> Result<String, FileSystemError> {
    validate_entry_name(&name)?;

    if !fs::metadata(&directory)?.is_dir() {
        return Err(FileSystemError::NotDirectory(path_to_string(&directory)));
    }

    let target = directory.join(&name);
    ensure_path_is_available(&target)?;

    match kind {
        NewEntryKind::File => {
            fs::File::create(&target)?;
        }
        NewEntryKind::Directory => fs::create_dir(&target)?,
    }

    Ok(path_to_string(&target))
}

pub fn copy_entries_with_progress(
    sources: Vec<(PathBuf, ConflictAction)>,
    destination: PathBuf,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
) -> Result<(), FileSystemError> {
    transfer_pool().install(|| {
        let plan = build_transfer_plan(sources, destination)?;
        progress.start(
            plan.iter()
                .map(|entry| entry.source_units + entry.replacement_units)
                .sum(),
        );

        for entry in plan {
            if let Some(control) = progress.control() {
                control.gate()?;
            }
            let pair = TransferPair {
                source: path_to_string(&entry.source),
                destination: path_to_string(&entry.destination),
            };
            let outcome = (|| {
                if entry.replacement_units > 0 {
                    delete_entry(&entry.destination, progress)?;
                }
                copy_entry(&entry.source, &entry.destination, progress, entry.merge)
            })();
            match &outcome {
                Ok(()) => journal.push(pair),
                // Cancelled or failed halfway through a newly created tree:
                // the top-level entry never "finished", but the directory and
                // the files that did land are on disk. Naming the root is what
                // makes Ctrl+Z remove exactly those.
                Err(_) if entry.created && entry.destination.exists() => journal.push(pair),
                Err(_) => {}
            }
            outcome?;
        }

        progress.finish();
        Ok(())
    })
}

pub fn move_entries_with_progress(
    sources: Vec<(PathBuf, ConflictAction)>,
    destination: PathBuf,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
) -> Result<(), FileSystemError> {
    transfer_pool().install(|| {
        let plan = build_transfer_plan(sources, destination)?;
        progress.start(
            plan.iter()
                .map(|entry| entry.source_units + entry.replacement_units)
                .sum(),
        );

        for entry in plan {
            if let Some(control) = progress.control() {
                control.gate()?;
            }
            progress.begin_entry(&entry.source);
            if entry.replacement_units > 0 {
                delete_entry(&entry.destination, progress)?;
            }
            match fs::rename(&entry.source, &entry.destination) {
                Ok(()) => progress.advance_by(entry.source_units, &entry.source),
                Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                    copy_entry(&entry.source, &entry.destination, progress, entry.merge)?;
                    remove_entry(&entry.source)?;
                }
                Err(error) => return Err(error.into()),
            }

            journal.push(TransferPair {
                source: path_to_string(&entry.source),
                destination: path_to_string(&entry.destination),
            });
        }

        progress.finish();
        Ok(())
    })
}

pub fn delete_entries_with_progress(
    paths: Vec<PathBuf>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    transfer_pool().install(|| {
        ensure_unique_paths(paths.iter().map(|path| path.as_path()))?;

        for path in &paths {
            fs::symlink_metadata(path)?;
        }

        let total = paths
            .iter()
            .try_fold(0_u64, |count, path| -> Result<u64, FileSystemError> {
                Ok(count + count_entry_units(path)?)
            })?;
        progress.start(total);

        for path in paths {
            delete_entry(&path, progress)?;
        }

        progress.finish();
        Ok(())
    })
}

#[derive(Debug)]
struct TransferPlanEntry {
    source: PathBuf,
    destination: PathBuf,
    /// Units the transfer of `source` itself advances (copy or rename).
    source_units: u64,
    /// Units for deleting an existing destination entry (`Replace`); zero
    /// when the destination path is free.
    replacement_units: u64,
    /// Continue into an existing destination tree instead of replacing it.
    merge: bool,
    /// The destination did not exist before this operation (or was removed by
    /// a Replace), so whatever is under it when a cancel lands came from this
    /// copy. The journal then names the root even though no top-level entry
    /// finished: that is what lets Ctrl+Z remove a partially copied folder.
    created: bool,
}

fn build_transfer_plan(
    sources: Vec<(PathBuf, ConflictAction)>,
    requested_destination: PathBuf,
) -> Result<Vec<TransferPlanEntry>, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before pasting".into(),
        ));
    }

    ensure_unique_paths(sources.iter().map(|(path, _)| path.as_path()))?;

    // `canonical_path` rather than `canonicalize`: this is the base every entry
    // of a pasted tree is written to (`copy_directory` joins each child onto it),
    // and `PathBuf::push` rebuilds the whole base when it carries the verbatim
    // prefix (see `types::canonical_path`). Measured on 35,817 children:
    // 13.94 -> 4.75 ms for the joins alone, and one join per copied entry.
    let destination = canonical_path(&requested_destination)?;
    if !fs::metadata(&destination)?.is_dir() {
        return Err(FileSystemError::NotDirectory(path_to_string(&destination)));
    }

    let mut planned_destinations = HashSet::new();
    let mut plan = Vec::with_capacity(sources.len());

    for (source, on_conflict) in sources {
        let metadata = fs::symlink_metadata(&source)?;
        let name = source.file_name().ok_or_else(|| {
            FileSystemError::InvalidInput(format!(
                "The root of a volume cannot be copied or moved: {}",
                path_to_string(&source)
            ))
        })?;
        let target = destination.join(name);

        if !planned_destinations.insert(target.clone()) {
            return Err(FileSystemError::AlreadyExists(format!(
                "Multiple selected entries have the same name: {}",
                path_to_string(&target)
            )));
        }

        let (target, replacement_units, created) = match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (target, 0, true),
            Err(error) => return Err(error.into()),
            Ok(_) if paths_refer_to_same_entry(&source, &target) => {
                // Transferring an entry onto itself is a no-op, not a conflict.
                continue;
            }
            Ok(_) => match on_conflict {
                ConflictAction::Fail => {
                    return Err(FileSystemError::AlreadyExists(path_to_string(&target)));
                }
                ConflictAction::Skip => continue,
                ConflictAction::Replace => (target.clone(), count_entry_units(&target)?, true),
                // Merging writes into the existing entry; nothing gets deleted
                // up front, and `copy_entry` decides per file.
                ConflictAction::Merge => (target.clone(), 0, false),
                ConflictAction::KeepBoth => {
                    let kept = unique_sibling_path(&destination, name, &planned_destinations)?;
                    planned_destinations.insert(kept.clone());
                    (kept, 0, true)
                }
            },
        };

        if metadata.is_dir() {
            // `is_within` rather than `Path::starts_with`: `canonical_path` drops
            // the verbatim prefix per path, so a short source and a destination
            // past `MAX_PATH` come back in different spellings, and comparing
            // those literally would answer "outside" for a folder that is plainly
            // inside its own subtree.
            let canonical_source = canonical_path(&source)?;
            if is_within(&canonical_source, &target) {
                return Err(FileSystemError::InvalidInput(format!(
                    "Cannot paste a folder into itself: {}",
                    path_to_string(&source)
                )));
            }
        }

        let source_units = count_transfer_units(&source)?;
        plan.push(TransferPlanEntry {
            source,
            destination: target,
            source_units,
            replacement_units,
            merge: on_conflict == ConflictAction::Merge,
            created,
        });
    }

    Ok(plan)
}

/// True when `candidate` lies strictly beneath `directory`.
///
/// `canonical_path` decides *per path* whether to drop the verbatim prefix — it
/// keeps it for anything long enough to need it, and for names a plain path
/// cannot spell — so the same directory can come back as `\\?\K:\a` while a
/// descendant comes back as `K:\a\b`. `Path::starts_with` compares prefixes
/// literally and calls that "outside", which is why this guard does not use it.
/// Both sides go through `path_to_string`, so either spelling compares equal.
fn is_within(directory: &Path, candidate: &Path) -> bool {
    path_contains(&path_to_string(directory), &path_to_string(candidate))
}

/// True when both paths resolve to the same on-disk entry.
fn paths_refer_to_same_entry(source: &Path, target: &Path) -> bool {
    match (canonical_path(source), canonical_path(target)) {
        (Ok(source), Ok(target)) => source == target,
        _ => false,
    }
}

/// The first sibling of `name` in `directory` that neither exists on disk nor
/// is already claimed by another planned entry ("副本" naming).
fn unique_sibling_path(
    directory: &Path,
    name: &OsStr,
    reserved: &HashSet<PathBuf>,
) -> Result<PathBuf, FileSystemError> {
    let name = name.to_string_lossy();
    let mut attempt = 0_u32;

    loop {
        let candidate = directory.join(duplicate_name(&name, attempt));
        if !reserved.contains(&candidate) && !candidate.try_exists()? {
            return Ok(candidate);
        }
        attempt += 1;
    }
}

pub(crate) fn validate_entry_name(name: &str) -> Result<(), FileSystemError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(FileSystemError::InvalidInput(
            "The name must not be empty, . or ..".into(),
        ));
    }

    if name.contains(['/', '\\', '\0']) || Path::new(name).components().count() != 1 {
        return Err(FileSystemError::InvalidInput(
            "The name must not contain a path separator".into(),
        ));
    }

    Ok(())
}

fn ensure_unique_paths<'a, I>(paths: I) -> Result<(), FileSystemError>
where
    I: IntoIterator<Item = &'a Path>,
{
    let mut unique_paths = HashSet::new();
    for path in paths {
        if !unique_paths.insert(path) {
            return Err(FileSystemError::InvalidInput(format!(
                "The same entry was selected more than once: {}",
                path_to_string(path)
            )));
        }
    }

    Ok(())
}

fn ensure_path_is_available(path: &Path) -> Result<(), FileSystemError> {
    if path.try_exists()? {
        return Err(FileSystemError::AlreadyExists(path_to_string(path)));
    }

    Ok(())
}

/// Units a copy of `path` advances: file bytes, one per directory or symlink.
///
/// Progress used to count entries, which made a single 100 MiB file sit at 0%
/// until it finished. Bytes are what the limit is expressed in and what the
/// speed readout divides by, so a throttled copy now moves the bar per chunk.
/// An empty file still costs one unit so a batch of them can reach 100%.
fn count_transfer_units(path: &Path) -> Result<u64, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;

    if !metadata.is_dir() {
        if metadata.file_type().is_symlink() {
            return Ok(1);
        }
        return Ok(metadata.len().max(1));
    }

    let children = read_child_paths(path)?;
    let child_units: Vec<u64> = children
        .par_iter()
        .map(|(child, _)| count_transfer_units(child))
        .collect::<Result<_, _>>()?;

    Ok(1 + child_units.iter().sum::<u64>())
}

#[cfg(not(target_os = "linux"))]
fn count_entry_units(path: &Path) -> Result<u64, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(1);
    }

    let children = read_child_paths(path)?;
    let child_units: Vec<u64> = children
        .par_iter()
        .map(|(child, _)| count_entry_units(child))
        .collect::<Result<_, _>>()?;

    Ok(1 + child_units.iter().sum::<u64>())
}

/// Linux counts through the directory descriptor the delete will use: one
/// `getdents64` window per directory, `d_type` instead of a `stat` per child,
/// and no full path built for anything but progress.
#[cfg(target_os = "linux")]
fn count_entry_units(path: &Path) -> Result<u64, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(1);
    }

    let directory = super::linux_dir::Dir::open(path)?;
    let mut total = 1u64;
    count_tree_at(directory.fd(), &mut total)?;
    Ok(total)
}

#[cfg(target_os = "linux")]
fn count_tree_at(directory: RawFd, total: &mut u64) -> std::io::Result<()> {
    super::linux_dir::for_each_entry(directory, |name, d_type| {
        *total += 1;
        if super::linux_dir::resolved_kind(directory, name, d_type)?
            == super::linux_dir::Kind::Directory
        {
            let child = super::linux_dir::open_dir_at(directory, name)?;
            count_tree_at(child.fd(), total)?;
        }
        Ok(())
    })
}

fn read_child_paths(directory: &Path) -> Result<Vec<(PathBuf, OsString)>, FileSystemError> {
    fs::read_dir(directory)?
        .map(|child| {
            let child = child?;
            Ok((child.path(), child.file_name()))
        })
        .collect()
}

fn copy_entry(
    source: &Path,
    destination: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
    merge: bool,
) -> Result<(), FileSystemError> {
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    let metadata = fs::symlink_metadata(source)?;
    progress.begin_entry(source);

    if metadata.is_file() {
        // The resume path counts a file it already wrote as done, so a
        // cancelled 90%-complete tree costs only the rest on the next run.
        if merge && destination_holds_copy(source, destination) {
            progress.advance_by(metadata.len().max(1), source);
            return Ok(());
        }

        // A merge picks up an interrupted attempt's own partial, but only
        // when the bytes will pass through this process: `fs::copy` is
        // atomic and always starts from zero, so the offset is worth
        // having exactly on the throttled path.
        let resumed_at = if merge {
            local_resume_offset(destination, &metadata)
        } else {
            0
        };

        // `fs::copy` is CopyFileExW on Windows and copy_file_range on Linux:
        // server-side on a share, reflink where the filesystem supports it. It
        // is also uninterruptible, so a limit — which needs the bytes to pass
        // through this process — is the one case worth giving that up for.
        match progress.control() {
            Some(control) if control.rate_limit().is_some() => {
                copy_file_throttled(source, destination, control, progress, resumed_at)?;
            }
            _ => {
                #[cfg(target_os = "linux")]
                {
                    // One fd pair for the clone, the fallback copy, progress
                    // and the cache advice. Rate-limited copies took the
                    // branch above; they need the bytes through this process.
                    copy_file_fast(source, destination, &metadata, progress)?;
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let large = metadata.len() >= PROGRESS_POLL_MIN_BYTES;
                    if large {
                        copy_file_with_progress(source, destination, progress)?;
                    } else {
                        fs::copy(source, destination)?;
                        progress.advance_by(metadata.len().max(1), source);
                    }
                }
            }
        }
        return Ok(());
    }

    if metadata.is_dir() {
        return copy_directory(source, destination, progress, merge);
    }

    if metadata.file_type().is_symlink() {
        copy_symlink(source, destination)?;
        progress.advance(source);
        return Ok(());
    }

    Err(FileSystemError::InvalidInput(format!(
        "Unsupported entry type: {}",
        path_to_string(source)
    )))
}

/// A no-op reporter for copies nobody watches (a template instantiation).
struct UnreportedCopy;

impl FileOperationProgressReporterTrait for UnreportedCopy {
    fn start(&self, _total: u64) {}
    fn begin_entry(&self, _path: &Path) {}
    fn advance_by(&self, _units: u64, _path: &Path) {}
    fn finish(&self) {}
}

/// Copies a file, folder or symlink tree without a progress sink.
///
/// Same walker as a paste: symlinks are recreated rather than followed,
/// directories are copied in parallel, and `fs::copy` keeps its server-side
/// and reflink behaviour. Used for "new from template", where the tree is a
/// handful of entries and a percent bar would be noise.
pub(crate) fn copy_entry_unreported(
    source: &Path,
    destination: &Path,
) -> Result<(), FileSystemError> {
    transfer_pool().install(|| copy_entry(source, destination, &UnreportedCopy, false))
}

/// `fs::copy` with a progress estimate for the files a user actually watches.
///
/// The OS copy is still the one that runs — server-side and reflink semantics
/// survive. A scoped thread reads the growing destination and reports the
/// delta, which is all a percentage needs; the final size is reported once
/// after the copy returns so a poll that missed the last chunk cannot leave
/// the bar short.
///
/// Linux does not use this: `copy_file_fast` holds the descriptors and reports
/// each `copy_file_range` chunk, so it needs no poller and no reopen.
#[cfg(not(target_os = "linux"))]
fn copy_file_with_progress(
    source: &Path,
    destination: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    let expected = fs::metadata(source)?.len();
    // Truncate before the poller looks: a `Merge` resume may land on an older,
    // larger destination, and reading that size would report 100% before the
    // first byte of this attempt was written.
    fs::File::create(destination)?;
    let reported = AtomicU64::new(0);
    let stop = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let poller = scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(metadata) = fs::metadata(destination) {
                    let size = metadata.len().min(expected);
                    let previous = reported.swap(size, Ordering::Relaxed);
                    if size > previous {
                        progress.advance_by(size - previous, source);
                    }
                }
                std::thread::sleep(PROGRESS_POLL_INTERVAL);
            }
        });

        let result = fs::copy(source, destination);
        stop.store(true, Ordering::Relaxed);
        poller.join().ok();

        if result.is_ok() {
            let done = reported.load(Ordering::Relaxed);
            if expected > done {
                progress.advance_by(expected - done, source);
            }
        }
        result.map(|_| ()).map_err(FileSystemError::from)
    })
}

/// Copies one file through this process so the rate limit can see the bytes.
///
/// Only used when a limit is set: without one the OS copy is faster and
/// keeps server-side and reflink semantics. `resumed_at` is where a merge
/// found the interrupted attempt's own partial; zero means start from zero.
/// A cancellation keeps the partial — the status center's continue answers
/// through Merge and picks the file up at its own end.
fn copy_file_throttled(
    source: &Path,
    destination: &Path,
    control: &TransferControl,
    progress: &dyn FileOperationProgressReporterTrait,
    resumed_at: u64,
) -> Result<(), FileSystemError> {
    use std::io::{Seek, SeekFrom};

    let mut reader = fs::File::open(source)?;
    #[cfg(target_os = "linux")]
    let large = reader
        .metadata()
        .is_ok_and(|metadata| metadata.len() >= PROGRESS_POLL_MIN_BYTES);
    #[cfg(target_os = "linux")]
    if large {
        advise_cache(&reader, libc::POSIX_FADV_SEQUENTIAL);
    }
    reader.seek(SeekFrom::Start(resumed_at))?;
    let mut writer = if resumed_at > 0 {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(destination)?;
        file.seek(SeekFrom::Start(resumed_at))?;
        file
    } else {
        fs::File::create(destination)?
    };
    if resumed_at > 0 {
        // The skipped prefix is already on disk; the bar describes the file.
        progress.advance_by(resumed_at, source);
    }
    let mut buffer = vec![0_u8; THROTTLED_CHUNK_BYTES];

    let outcome = (|| -> Result<(), FileSystemError> {
        loop {
            control.gate()?;

            let read = reader.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }

            // Pay before writing: otherwise every parallel worker gets one
            // chunk through before its first sleep, and a 256 KiB/s copy
            // starts with an N-chunk burst.
            control.advance(read as u64)?;
            writer.write_all(&buffer[..read])?;
            progress.advance_by(read as u64, source);
        }
    })();

    match outcome {
        Ok(()) => {
            writer.flush()?;
            #[cfg(target_os = "linux")]
            if large {
                // The bytes passed through this process, so both files hold
                // copy-owned pages; releasing them keeps a multi-GB transfer
                // from evicting the explorer's dentry/inode cache.
                advise_cache(&reader, libc::POSIX_FADV_DONTNEED);
                advise_cache(&writer, libc::POSIX_FADV_DONTNEED);
            }
            Ok(())
        }
        // A cancelled file is a truncated file, and it stays: the partial
        // is the resume's own input, and an ordinary copy onto the same
        // name meets the conflict dialog or a deliberate Replace.
        Err(error) => Err(error),
    }
}

/// Where a merge continues a partial, on the local fast path. Same rules as
/// `transfer::resume_offset`: a file, non-empty, smaller than the source,
/// and at least as new — a source edited after the interrupted run is
/// re-copied from zero rather than grafted onto stale bytes.
fn local_resume_offset(destination: &Path, source_metadata: &fs::Metadata) -> u64 {
    let Ok(existing) = fs::metadata(destination) else {
        return 0;
    };
    if !existing.is_file() || existing.len() == 0 || existing.len() >= source_metadata.len() {
        return 0;
    }
    let (Some(existing_modified), Some(source_modified)) = (
        super::directory::modified_at_millis(&existing),
        super::directory::modified_at_millis(source_metadata),
    ) else {
        return 0;
    };
    if existing_modified.saturating_add(super::super::transfer::MERGE_TIME_TOLERANCE_MS)
        >= source_modified
    {
        existing.len()
    } else {
        0
    }
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
    merge: bool,
) -> Result<(), FileSystemError> {
    match fs::create_dir(destination) {
        Ok(()) => {}
        // A merge descends into the directory the interrupted run created.
        Err(error) if merge && error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    progress.advance(source);

    let children = read_child_paths(source)?;
    children
        .par_iter()
        .map(|(child, name)| copy_entry(child, &destination.join(name), progress, merge))
        .collect::<Result<(), _>>()
}

/// True when `destination` already holds the same file as `source`.
///
/// Same rule as the generic engine's `destination_matches`: equal length, and a
/// destination that is not older than the source. A copy stamps the destination
/// with its own write time, so equal times are not available here; "not older"
/// is what distinguishes a completed copy from one the source has since
/// outgrown. See `transfer::destination_matches` for why this is only reachable
/// from an explicit "continue".
fn destination_holds_copy(source: &Path, destination: &Path) -> bool {
    let (Ok(source), Ok(destination)) = (fs::metadata(source), fs::metadata(destination)) else {
        return false;
    };

    if !source.is_file() || !destination.is_file() || source.len() != destination.len() {
        return false;
    }

    let (Ok(source), Ok(destination)) = (source.modified(), destination.modified()) else {
        return false;
    };

    is_not_older(destination, source)
}

/// Whether a destination written at `destination` can be a complete copy of a
/// source last written at `source`.
///
/// Two seconds of slack: FAT stores a two-second resolution and most SMB
/// servers round to the second, so a copy that looks older by a fraction is
/// the same write.
fn is_not_older(destination: std::time::SystemTime, source: std::time::SystemTime) -> bool {
    const TOLERANCE: std::time::Duration = std::time::Duration::from_secs(2);

    match destination.duration_since(source) {
        // Written at or after the source: nothing can be missing from it.
        Ok(_) => true,
        // Older, but by no more than a filesystem's own rounding — a FAT or
        // SMB timestamp that lost its sub-second part.
        Err(gap) => gap.duration() <= TOLERANCE,
    }
}

fn copy_symlink(source: &Path, destination: &Path) -> Result<(), FileSystemError> {
    let target = fs::read_link(source)?;
    let points_to_directory = fs::metadata(source)?.is_dir();

    create_symlink(&target, destination, points_to_directory)
}

#[cfg(unix)]
fn create_symlink(
    target: &Path,
    destination: &Path,
    _points_to_directory: bool,
) -> Result<(), FileSystemError> {
    std::os::unix::fs::symlink(target, destination)?;
    Ok(())
}

#[cfg(windows)]
fn create_symlink(
    target: &Path,
    destination: &Path,
    points_to_directory: bool,
) -> Result<(), FileSystemError> {
    if points_to_directory {
        std::os::windows::fs::symlink_dir(target, destination)?;
    } else {
        std::os::windows::fs::symlink_file(target, destination)?;
    }

    Ok(())
}

fn remove_entry(path: &Path) -> Result<(), FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;

    if metadata.is_dir() {
        fs::remove_dir_all(path)?;
        return Ok(());
    }

    if metadata.file_type().is_symlink() {
        return fs::remove_file(path)
            .or_else(|_| fs::remove_dir(path))
            .map_err(FileSystemError::from);
    }

    fs::remove_file(path)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn delete_entry(
    path: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    // The same checkpoint the copy path has: a paused or cancelled delete
    // stops before removing the next entry, so the tree it has already cleared
    // is exactly what happened.
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    let metadata = fs::symlink_metadata(path)?;
    progress.begin_entry(path);

    if metadata.is_dir() {
        let children = read_child_paths(path)?;
        children
            .par_iter()
            .map(|(child, _)| delete_entry(child, progress))
            .collect::<Result<(), _>>()?;
        fs::remove_dir(path)?;
    } else if metadata.file_type().is_symlink() {
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))?;
    } else {
        fs::remove_file(path)?;
    }

    progress.advance(path);
    Ok(())
}

/// Linux deletes through one descriptor per directory: `d_type` decides
/// `unlinkat` without a `stat`, and only `DT_UNKNOWN` asks `statx`. Every
/// child's full path is built for progress reporting, never for a syscall.
#[cfg(target_os = "linux")]
fn delete_entry(
    path: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    let metadata = fs::symlink_metadata(path)?;
    progress.begin_entry(path);

    let parent = path.parent().ok_or_else(|| {
        FileSystemError::InvalidInput("The root of a volume cannot be deleted".into())
    })?;
    let name = path
        .file_name()
        .ok_or_else(|| FileSystemError::InvalidInput("The path has no file name".into()))?;
    let name = CString::new(name.as_bytes())
        .map_err(|_| FileSystemError::InvalidInput("The path contains a NUL byte".into()))?;
    let directory = super::linux_dir::Dir::open(parent)?;

    if metadata.is_dir() {
        delete_directory_at(directory.fd(), &name, path, progress)?;
    } else {
        super::linux_dir::unlink_at(directory.fd(), &name, false)?;
    }

    progress.advance(path);
    Ok(())
}

#[cfg(target_os = "linux")]
fn delete_directory_at(
    parent: RawFd,
    name: &CStr,
    display: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let directory = super::linux_dir::open_dir_at(parent, name)?;
    let entries = super::linux_dir::entries(directory.fd())?;

    entries.par_iter().try_for_each(|entry| {
        let child = super::linux_dir::child_path(display, entry.name());
        progress.begin_entry(&child);

        match entry.kind(directory.fd())? {
            super::linux_dir::Kind::Directory => {
                delete_directory_at(directory.fd(), entry.name(), &child, progress)?;
            }
            _ => {
                super::linux_dir::unlink_at(directory.fd(), entry.name(), false)?;
            }
        }

        progress.advance(&child);
        Ok::<(), FileSystemError>(())
    })?;

    super::linux_dir::unlink_at(parent, name, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_support::TestProgress;
    use std::sync::atomic::Ordering as AtomicOrdering;

    #[test]
    fn performs_file_operations_and_reports_transfer_progress() {
        let directory =
            std::env::temp_dir().join(format!("dae-file-operation-test-{}", std::process::id()));
        let source = directory.join("source");
        let destination = directory.join("destination");
        let nested_file = source.join("nested.txt");

        fs::create_dir_all(&source).expect("create source directory");
        fs::create_dir_all(&destination).expect("create destination directory");
        fs::write(&nested_file, "copied content").expect("create source file");

        let copy_progress = TestProgress::new();
        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &copy_progress,
            &mut Vec::new(),
        )
        .expect("copy directory");
        // "copied content" is 14 bytes, plus the directory's own unit.
        assert_eq!(copy_progress.completed.load(AtomicOrdering::Relaxed), 15);
        assert_eq!(copy_progress.total.load(AtomicOrdering::Relaxed), 15);

        let copied_directory = destination.join("source");
        assert_eq!(
            fs::read_to_string(copied_directory.join("nested.txt")).expect("read copied file"),
            "copied content"
        );
        assert!(source.exists());

        let duplicate_progress = TestProgress::new();
        let duplicate_error = copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &duplicate_progress,
            &mut Vec::new(),
        )
        .expect_err("copying over an existing entry should fail");
        assert!(matches!(duplicate_error, FileSystemError::AlreadyExists(_)));

        let nested_progress = TestProgress::new();
        let nested_error = copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            source.clone(),
            &nested_progress,
            &mut Vec::new(),
        )
        .expect_err("copying a folder into itself should fail");
        assert!(matches!(nested_error, FileSystemError::InvalidInput(_)));

        rename_entry_sync(nested_file.clone(), "renamed.txt".into()).expect("rename file");
        let renamed_file = source.join("renamed.txt");
        assert!(renamed_file.exists());

        let move_progress = TestProgress::new();
        move_entries_with_progress(
            vec![(renamed_file.clone(), ConflictAction::Fail)],
            destination.clone(),
            &move_progress,
            &mut Vec::new(),
        )
        .expect("move file");
        let moved_file = destination.join("renamed.txt");
        assert!(moved_file.exists());
        assert!(!renamed_file.exists());
        assert_eq!(move_progress.completed.load(AtomicOrdering::Relaxed), 14);
        assert_eq!(move_progress.total.load(AtomicOrdering::Relaxed), 14);

        let delete_progress = TestProgress::new();
        delete_entries_with_progress(vec![moved_file.clone()], &delete_progress)
            .expect("delete file");
        assert!(!moved_file.exists());
        assert_eq!(delete_progress.completed.load(AtomicOrdering::Relaxed), 1);
        assert_eq!(delete_progress.total.load(AtomicOrdering::Relaxed), 1);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// A cancelled folder copy used to journal nothing: the one plan entry was
    /// the folder, and it never returned Ok, so Ctrl+Z had no root to remove
    /// even though half the tree had landed.
    #[test]
    fn a_cancelled_new_tree_still_journals_its_root() {
        use std::sync::Arc;
        use std::time::Duration;

        struct Controlled {
            inner: TestProgress,
            control: Arc<TransferControl>,
        }

        impl FileOperationProgressReporterTrait for Controlled {
            fn start(&self, total: u64) {
                self.inner.start(total);
            }
            fn begin_entry(&self, path: &Path) {
                self.inner.begin_entry(path);
            }
            fn advance_by(&self, units: u64, path: &Path) {
                self.inner.advance_by(units, path);
            }
            fn finish(&self) {
                self.inner.finish();
            }
            fn control(&self) -> Option<&TransferControl> {
                Some(self.control.as_ref())
            }
        }

        let directory =
            std::env::temp_dir().join(format!("dae-cancel-journal-{}", std::process::id()));
        let source = directory.join("tree");
        let destination = directory.join("destination");
        fs::create_dir_all(&source).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        for index in 0..4 {
            fs::write(source.join(format!("f{index}.bin")), vec![0_u8; 4096]).expect("write file");
        }

        // One byte per second: the first chunk is written and then the copy
        // sleeps, which leaves the cancel plenty of room to land.
        let control = Arc::new(TransferControl::new(Some(1)));
        let progress = Controlled {
            inner: TestProgress::new(),
            control: Arc::clone(&control),
        };
        let worker = {
            let source = source.clone();
            let destination = destination.clone();
            std::thread::spawn(move || {
                let mut journal = Vec::new();
                let outcome = copy_entries_with_progress(
                    vec![(source, ConflictAction::Fail)],
                    destination,
                    &progress,
                    &mut journal,
                );
                (outcome, journal)
            })
        };

        std::thread::sleep(Duration::from_millis(100));
        control.cancel();
        let (outcome, journal) = worker.join().expect("copy thread");
        assert!(matches!(outcome, Err(FileSystemError::Cancelled(_))));
        assert!(
            journal
                .iter()
                .any(|pair| pair.destination == path_to_string(&destination.join("tree"))),
            "the partially copied root is missing from the journal: {journal:?}"
        );
        assert!(destination.join("tree").exists());

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The bug that made a throttled single-file copy sit at 0%: the chunk
    /// loop wrote the bytes but only the caller advanced, once, after the
    /// whole file. Progress must move while the copy is still running.
    #[test]
    fn a_throttled_copy_reports_bytes_while_it_runs() {
        use std::sync::Arc;
        use std::time::Duration;

        let directory =
            std::env::temp_dir().join(format!("dae-throttled-progress-{}", std::process::id()));
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&source, vec![0_u8; THROTTLED_CHUNK_BYTES * 2]).expect("write source");

        let total = (THROTTLED_CHUNK_BYTES * 2) as u64;
        let progress = Arc::new(TestProgress::new());
        progress.start(total);
        let control = TransferControl::new(Some(THROTTLED_CHUNK_BYTES as u64));

        let worker = {
            let progress = Arc::clone(&progress);
            let source = source.clone();
            let destination = destination.clone();
            std::thread::spawn(move || {
                copy_file_throttled(&source, &destination, &control, progress.as_ref(), 0)
            })
        };

        // The first chunk pays the limit before it is written, so give the
        // copy a full budget window before sampling.
        std::thread::sleep(Duration::from_millis(1200));
        let midway = progress.completed.load(AtomicOrdering::Relaxed);
        assert!(midway > 0, "no progress before the copy finished");
        assert!(midway < total, "the whole file was reported at once");

        worker.join().expect("copy thread").expect("throttled copy");
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), total);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn copies_and_deletes_nested_trees_in_parallel() {
        let directory =
            std::env::temp_dir().join(format!("dae-parallel-tree-test-{}", std::process::id()));
        let source = directory.join("source");
        let destination = directory.join("destination");

        for index in 0..3 {
            let nested = source.join(format!("folder-{index}"));
            fs::create_dir_all(&nested).expect("create nested directory");
            fs::write(nested.join("file.txt"), "parallel").expect("create nested file");
        }
        fs::create_dir_all(&destination).expect("create destination directory");

        let copy_progress = TestProgress::new();
        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &copy_progress,
            &mut Vec::new(),
        )
        .expect("copy nested tree");
        // Four directories (the source plus three nested) and three 8-byte
        // files: units are bytes for files and one per directory.
        assert_eq!(copy_progress.completed.load(AtomicOrdering::Relaxed), 28);
        assert_eq!(copy_progress.total.load(AtomicOrdering::Relaxed), 28);

        let copied_root = destination.join("source");
        for index in 0..3 {
            assert!(
                copied_root
                    .join(format!("folder-{index}"))
                    .join("file.txt")
                    .is_file()
            );
        }

        let delete_progress = TestProgress::new();
        delete_entries_with_progress(vec![copied_root], &delete_progress)
            .expect("delete nested tree");
        assert_eq!(delete_progress.completed.load(AtomicOrdering::Relaxed), 7);
        assert_eq!(delete_progress.total.load(AtomicOrdering::Relaxed), 7);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn creates_files_and_directories_with_validated_names() {
        let directory =
            std::env::temp_dir().join(format!("dae-create-entry-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");

        let file_path =
            create_entry_sync(directory.clone(), "notes.txt".into(), NewEntryKind::File)
                .expect("create file");
        assert_eq!(file_path, path_to_string(&directory.join("notes.txt")));
        assert!(directory.join("notes.txt").is_file());

        let directory_path = create_entry_sync(
            directory.clone(),
            "子文件夹".into(),
            NewEntryKind::Directory,
        )
        .expect("create directory");
        assert_eq!(directory_path, path_to_string(&directory.join("子文件夹")));
        assert!(directory.join("子文件夹").is_dir());

        let duplicate_error =
            create_entry_sync(directory.clone(), "notes.txt".into(), NewEntryKind::File)
                .expect_err("creating over an existing entry should fail");
        assert!(matches!(duplicate_error, FileSystemError::AlreadyExists(_)));

        let separator_error =
            create_entry_sync(directory.clone(), "a/b.txt".into(), NewEntryKind::File)
                .expect_err("names with path separators should fail");
        assert!(matches!(separator_error, FileSystemError::InvalidInput(_)));

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn resolves_local_transfer_conflicts_with_replace_skip_and_keep_both() {
        let root =
            std::env::temp_dir().join(format!("dae-conflict-local-test-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source directory");
        fs::create_dir_all(&destination_dir).expect("create destination directory");

        // Replace: the existing file is deleted, then the source is copied.
        fs::write(source_dir.join("report.txt"), "new content").expect("write source file");
        fs::write(destination_dir.join("report.txt"), "old content").expect("write target file");
        let replace_progress = TestProgress::new();
        copy_entries_with_progress(
            vec![(source_dir.join("report.txt"), ConflictAction::Replace)],
            destination_dir.clone(),
            &replace_progress,
            &mut Vec::new(),
        )
        .expect("copy with replace");
        assert_eq!(
            fs::read_to_string(destination_dir.join("report.txt")).expect("read replaced file"),
            "new content"
        );
        assert_eq!(
            replace_progress.completed.load(AtomicOrdering::Relaxed),
            replace_progress.total.load(AtomicOrdering::Relaxed)
        );
        // "new content" is 11 bytes; replacing adds the old entry's deletion.
        assert_eq!(replace_progress.total.load(AtomicOrdering::Relaxed), 12);

        // Skip: the destination stays untouched and the source survives.
        let skip_progress = TestProgress::new();
        copy_entries_with_progress(
            vec![(source_dir.join("report.txt"), ConflictAction::Skip)],
            destination_dir.clone(),
            &skip_progress,
            &mut Vec::new(),
        )
        .expect("copy with skip");
        assert_eq!(
            fs::read_to_string(destination_dir.join("report.txt")).expect("skipped file unchanged"),
            "new content"
        );
        assert!(source_dir.join("report.txt").is_file());

        // Keep both: the incoming file lands under a "副本" name.
        let keep_progress = TestProgress::new();
        copy_entries_with_progress(
            vec![(source_dir.join("report.txt"), ConflictAction::KeepBoth)],
            destination_dir.clone(),
            &keep_progress,
            &mut Vec::new(),
        )
        .expect("copy keeping both");
        assert_eq!(
            fs::read_to_string(destination_dir.join("report 副本.txt")).expect("kept copy exists"),
            "new content"
        );
        assert_eq!(
            keep_progress.completed.load(AtomicOrdering::Relaxed),
            keep_progress.total.load(AtomicOrdering::Relaxed)
        );

        // Move with replace removes the source once the target is replaced.
        let move_progress = TestProgress::new();
        move_entries_with_progress(
            vec![(source_dir.join("report.txt"), ConflictAction::Replace)],
            destination_dir.clone(),
            &move_progress,
            &mut Vec::new(),
        )
        .expect("move with replace");
        assert!(!source_dir.join("report.txt").exists());
        assert_eq!(
            fs::read_to_string(destination_dir.join("report.txt")).expect("moved file content"),
            "new content"
        );
        assert_eq!(
            move_progress.completed.load(AtomicOrdering::Relaxed),
            move_progress.total.load(AtomicOrdering::Relaxed)
        );

        // Replacing a directory tree with a file works across kinds.
        fs::create_dir_all(destination_dir.join("bundle")).expect("create target directory");
        fs::write(destination_dir.join("bundle/inner.txt"), "inner").expect("write inner file");
        fs::write(source_dir.join("bundle"), "now a file").expect("write source file");
        copy_entries_with_progress(
            vec![(source_dir.join("bundle"), ConflictAction::Replace)],
            destination_dir.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("replace a directory with a file");
        assert_eq!(
            fs::read_to_string(destination_dir.join("bundle")).expect("replaced directory"),
            "now a file"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn moving_an_entry_onto_itself_is_a_no_op() {
        let root = std::env::temp_dir().join(format!("dae-conflict-self-{}", std::process::id()));
        let directory = root.join("folder");
        fs::create_dir_all(&directory).expect("create directory");
        fs::write(directory.join("file.txt"), "content").expect("write file");

        let move_progress = TestProgress::new();
        move_entries_with_progress(
            vec![(directory.join("file.txt"), ConflictAction::Replace)],
            directory.clone(),
            &move_progress,
            &mut Vec::new(),
        )
        .expect("move onto itself is skipped");
        assert_eq!(
            fs::read_to_string(directory.join("file.txt")).expect("file survives"),
            "content"
        );
        assert_eq!(move_progress.total.load(AtomicOrdering::Relaxed), 0);

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn is_within_rejects_paths_that_merely_share_a_prefix() {
        assert!(!is_within(Path::new("/a/b"), Path::new("/a/bc")));
        assert!(!is_within(Path::new("/a/b"), Path::new("/a/b")));
        assert!(is_within(Path::new("/a/b"), Path::new("/a/b/c")));
        // The root of a volume is the one base that ends in a separator.
        assert!(is_within(Path::new("/"), Path::new("/a/b")));
    }

    #[cfg(windows)]
    #[test]
    fn is_within_treats_the_two_canonical_spellings_as_one_path() {
        // `canonical_path` drops `\\?\` per path, so a source short enough to
        // keep the plain spelling and a descendant past `MAX_PATH` really do
        // come back spelled differently.
        assert!(is_within(
            Path::new(r"K:\folder"),
            Path::new(r"\\?\K:\folder\pasted")
        ));
        assert!(is_within(
            Path::new(r"\\?\K:\folder"),
            Path::new(r"K:\folder\pasted")
        ));

        assert!(!is_within(
            Path::new(r"K:\folder"),
            Path::new(r"K:\folder-2")
        ));
        assert!(is_within(Path::new(r"K:\"), Path::new(r"K:\folder\file")));
    }

    #[cfg(windows)]
    #[test]
    fn plans_paste_destinations_without_the_verbatim_prefix() {
        let root =
            std::env::temp_dir().join(format!("dae-transfer-plan-spelling-{}", std::process::id()));
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source).expect("create the source");
        fs::create_dir_all(&destination).expect("create the destination");
        fs::write(source.join("pasted.txt"), "content").expect("write the source file");

        assert!(
            destination
                .canonicalize()
                .expect("canonicalize the fixture")
                .to_string_lossy()
                .starts_with(r"\\?\"),
            "the fixture no longer exercises the prefix this test is about"
        );

        let plan = build_transfer_plan(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
        )
        .expect("plan the paste");

        // Every entry of a pasted tree is joined onto this base, and a verbatim
        // base is rebuilt on every one of those joins (`canonical_path`).
        let planned = plan[0].destination.to_string_lossy().into_owned();
        assert!(
            !planned.starts_with(r"\\?\"),
            "a paste base of {planned} rebuilds that base for every entry"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    /// The shape a cancelled copy leaves behind: the destination directory
    /// exists with part of the tree in it. A merge must fill in what is
    /// missing and leave what is already there alone.
    #[test]
    fn a_merge_fills_in_an_interrupted_tree_without_rewriting_it() {
        let root = std::env::temp_dir().join(format!("dae-merge-{}", std::process::id()));
        let source = root.join("source");
        let destination = root.join("destination");

        fs::create_dir_all(destination.join("source")).expect("create the partial destination");
        fs::create_dir_all(&source).expect("create source");
        fs::write(source.join("done.txt"), "already copied").expect("write the copied file");
        fs::write(source.join("pending.txt"), "not copied yet").expect("write the missing file");
        fs::write(destination.join("source/done.txt"), "already copied")
            .expect("write the landed file");

        let landed = destination.join("source/done.txt");
        let landed_before = fs::metadata(&landed)
            .and_then(|metadata| metadata.modified())
            .expect("read the landed file's time");

        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Merge)],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("continue the copy");

        assert_eq!(
            fs::read_to_string(destination.join("source/pending.txt")).expect("read the new file"),
            "not copied yet"
        );

        let landed_after = fs::metadata(&landed)
            .and_then(|metadata| metadata.modified())
            .expect("read the landed file's time");
        assert_eq!(
            landed_before, landed_after,
            "a merge rewrote a file the interrupted run had already copied"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn a_copy_counts_as_complete_only_when_it_is_not_older_than_its_source() {
        use std::time::{Duration, SystemTime};

        let source = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);

        // Written after the source: nothing can be missing.
        assert!(is_not_older(source + Duration::from_secs(30), source));
        assert!(is_not_older(source, source));
        // A filesystem that rounded the timestamp down by less than a second.
        assert!(is_not_older(source - Duration::from_millis(900), source));
        // Edited since: the copy is stale and has to be written again.
        assert!(!is_not_older(source - Duration::from_secs(30), source));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_reflink_clone_preserves_content_and_mode_when_supported() {
        use std::os::unix::fs::PermissionsExt;

        // `/tmp` is often tmpfs (no reflink); the same env as the measurement
        // test points this at a btrfs/XFS directory when one is available.
        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-reflink-correctness-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let bytes: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
        fs::write(&source, &bytes).expect("write source");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).expect("mode");

        if !try_clone_file(&source, &destination) {
            eprintln!("filesystem does not support FICLONE; skipping");
            return;
        }

        assert_eq!(fs::read(&destination).expect("read clone"), bytes);
        let mode = fs::metadata(&destination)
            .expect("clone metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o640, "the clone keeps the source mode");
    }

    /// A host whose `/tmp` supports reflinks never reaches the fallback in
    /// the other copy tests, so force it once and prove the byte-for-byte
    /// result and the progress accounting of `copy_file_range`.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_copy_file_range_fallback_writes_every_byte() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }

        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory =
            std::env::temp_dir().join(format!("dae-copy-range-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture directory");
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        let bytes: Vec<u8> = (0..5 * 1024 * 1024 + 17)
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(&source, &bytes).expect("write source");

        let progress = TestProgress::new();
        progress.start(bytes.len() as u64);
        let metadata = fs::metadata(&source).expect("source metadata");
        copy_file_fast(&source, &destination, &metadata, &progress).expect("fallback copy");

        assert_eq!(fs::read(&destination).expect("read copy"), bytes);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            bytes.len() as u64,
            "the fallback reports every byte it copied"
        );

        fs::remove_dir_all(directory).expect("remove the fixture");
    }

    /// Measurement entry point for the descriptor-relative delete: a deep,
    /// wide fixture whose count and delete both go through `openat`/
    /// `getdents64`/`unlinkat`. Run the test under
    /// `strace -f -c -e trace=openat,getdents64,unlinkat,newfstatat,statx`
    /// to see that no child is reached by its full path.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "builds a deep/wide tree and prints count/delete timings"]
    fn reports_recursive_delete_costs() {
        use std::time::Instant;

        let directory =
            std::env::temp_dir().join(format!("dae-delete-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture root");
        for top in 0..16 {
            for middle in 0..8 {
                let parent = directory.join(format!("d{top:02}/m{middle:02}"));
                fs::create_dir_all(&parent).expect("create a nested directory");
                for file in 0..8 {
                    fs::write(parent.join(format!("f{file:02}.txt")), b"x").expect("write a file");
                }
            }
        }

        let started = Instant::now();
        let total = count_entry_units(&directory).expect("count the tree");
        let counted = started.elapsed();

        let progress = TestProgress::new();
        progress.start(total);
        let started = Instant::now();
        transfer_pool()
            .install(|| delete_entry(&directory, &progress))
            .expect("delete the tree");
        let deleted = started.elapsed();

        println!("count {total} entries: {counted:?}");
        println!("delete {total} entries: {deleted:?}");
        assert!(!directory.exists());
    }

    /// Measurement entry point for the CoW path. On btrfs/XFS the reflink is
    /// metadata-only; on a filesystem without clone support the test prints
    /// that and stops. The cache-advice calls after the plain copy and the
    /// throttled copy are visible under
    /// `strace -e trace=ioctl,posix_fadvise`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "allocates a 256 MiB file and prints copy timings"]
    fn reports_reflink_and_large_copy_costs() {
        use std::time::Instant;

        // Run this one on a reflink-capable filesystem:
        // `DAE_REFLINK_BENCH_DIR=/home/me cargo test ...`.
        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-reflink-bench-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let source = directory.path().join("source.bin");
        let size = 256_u64 * 1024 * 1024;
        let mut file = fs::File::create(&source).expect("create source");
        // Real extents, not a sparse hole: a reflink still has to be a
        // metadata operation over allocated data to be worth measuring.
        let block = vec![0xa5_u8; 1024 * 1024];
        for _ in 0..size / (1024 * 1024) {
            file.write_all(&block).expect("fill source");
        }
        drop(file);

        let copied = directory.path().join("copied.bin");
        let started = Instant::now();
        fs::copy(&source, &copied).expect("baseline copy");
        println!("fs::copy 256 MiB: {:?}", started.elapsed());
        fs::remove_file(&copied).expect("remove baseline");

        let cloned = directory.path().join("cloned.bin");
        let started = Instant::now();
        let supported = try_clone_file(&source, &cloned);
        println!(
            "FICLONE 256 MiB: {:?} (supported: {supported})",
            started.elapsed()
        );
        if supported {
            assert_eq!(
                fs::metadata(&cloned).expect("clone metadata").len(),
                size,
                "the clone has the source length"
            );
        }

        // The plain large-file path issues DONTNEED for source and destination
        // on the descriptors it already holds.
        let progress = TestProgress::new();
        let metadata = fs::metadata(&source).expect("source metadata");
        let started = Instant::now();
        copy_file_fast(&source, &copied, &metadata, &progress).expect("large copy with progress");
        println!("copy_file_fast 256 MiB: {:?}", started.elapsed());

        // The throttled path owns the source descriptor, so it can set
        // SEQUENTIAL and drop both files' clean pages after the loop.
        let throttled = directory.path().join("throttled.bin");
        let started = Instant::now();
        copy_file_throttled(
            &source,
            &throttled,
            &TransferControl::new(None),
            &TestProgress::new(),
            0,
        )
        .expect("throttled copy");
        println!("copy_file_throttled 256 MiB: {:?}", started.elapsed());
    }
}
