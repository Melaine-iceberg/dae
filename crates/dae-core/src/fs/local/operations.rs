#[cfg(target_os = "linux")]
use super::linux_metadata::{MetadataFallback, MetadataSnapshot};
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
use std::os::fd::{AsRawFd, RawFd};
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
use std::sync::OnceLock;

/// Buffer used when a rate limit forces the copy through this crate instead of
/// `fs::copy`. Same 256 KiB the cross-backend stream uses.
const THROTTLED_CHUNK_BYTES: usize = 256 * 1024;

/// One `copy_file_range(2)` request. The kernel copies across filesystem
/// extents and may return less; a chunk this size keeps one call comfortably
/// below the usual `/proc/sys/fs/copy_file_range` caps.
#[cfg(target_os = "linux")]
const COPY_RANGE_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Files at least this large report progress while the OS copy runs. Smaller
/// files finish between two frames, so the extra callback machinery would buy
/// nothing; a large one is where the bar is watched. Linux reports each
/// `copy_file_range` chunk and Windows gets `CopyFile2` callbacks; only the
/// remaining platforms still poll the destination.
const PROGRESS_POLL_MIN_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(all(not(target_os = "linux"), not(windows)))]
const PROGRESS_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// DOS attributes a copy is expected to carry over from the source. The
/// storage attributes (`SPARSE_FILE`, `COMPRESSED`, `ENCRYPTED`, integrity
/// streams) describe how the source's bytes are stored, not what the caller
/// asked to reproduce, and the block-clone path refuses such sources anyway.
#[cfg(windows)]
const COPIED_FILE_ATTRIBUTES: u32 = 0x0000_0021 // READONLY | ARCHIVE
    | 0x0000_0002 // HIDDEN
    | 0x0000_0004 // SYSTEM
    | 0x0000_2000; // NOT_CONTENT_INDEXED

/// File-system pairs where `FICLONE` already failed. A copy of a whole
/// directory otherwise pays one doomed ioctl per file; the pair is what
/// decides, because the answer is a property of the two mounts.
#[cfg(target_os = "linux")]
fn clone_cache() -> &'static std::sync::Mutex<HashSet<(u64, u64)>> {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashSet<(u64, u64)>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));
    &CACHE
}

/// File-system pairs where `FICLONE` already succeeded. The success twin of
/// [`clone_cache`]: together they let mount-capability display answer from
/// an actual probe on the pair instead of guessing from the fstype name.
#[cfg(target_os = "linux")]
fn clone_success_cache() -> &'static std::sync::Mutex<HashSet<(u64, u64)>> {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashSet<(u64, u64)>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));
    &CACHE
}

/// What real `FICLONE` attempts have shown about a device pair: success
/// registries win over failure ones (a pair that cloned once can clone),
/// and a pair never attempted is `Unknown`, not unsupported.
#[cfg(target_os = "linux")]
pub(crate) fn reflink_capability_for_pair(
    source_dev: u64,
    destination_dev: u64,
) -> crate::fs::mount_info::Capability {
    use crate::fs::mount_info::Capability;
    let key = (source_dev, destination_dev);
    if clone_success_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains(&key)
    {
        return Capability::Supported;
    }
    if clone_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains(&key)
    {
        return Capability::Unsupported;
    }
    Capability::Unknown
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
    static FORCE_UNSUPPORTED_SEEK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FORCE_READ_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FORCE_HOLE_ENXIO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Allocated source ranges, or `None` when the filesystem cannot report holes.
/// `SEEK_DATA` returning ENXIO means the rest of the file is one hole; zero-filled
/// data remains a data extent because no content-based guess is involved.
#[cfg(target_os = "linux")]
fn data_ranges(file: &fs::File, len: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    use std::os::fd::AsRawFd;

    #[cfg(test)]
    if FORCE_UNSUPPORTED_SEEK.with(|force| force.get()) {
        return Ok(None);
    }

    let seek = |offset: u64, whence: libc::c_int| -> io::Result<u64> {
        #[cfg(test)]
        if whence == libc::SEEK_HOLE && FORCE_HOLE_ENXIO.with(|force| force.get()) {
            return Err(io::Error::from_raw_os_error(libc::ENXIO));
        }
        loop {
            // SAFETY: `file` owns a live descriptor and `offset` is a bounded
            // file position requested through lseek's 64-bit libc entry point.
            let result = unsafe { libc::lseek64(file.as_raw_fd(), offset as i64, whence) };
            if result >= 0 {
                return Ok(result as u64);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    };

    let mut ranges = Vec::new();
    let mut offset = 0;
    while offset < len {
        let data = match seek(offset, libc::SEEK_DATA) {
            Ok(data) => data.min(len),
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => break,
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if data >= len {
            break;
        }
        let hole = match seek(data, libc::SEEK_HOLE) {
            Ok(hole) => hole.min(len),
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => len,
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if hole <= data {
            // A broken extent report must not spin forever. Treat it as
            // unsupported rather than silently omitting source bytes.
            return Ok(None);
        }
        ranges.push((data, hole));
        offset = hole;
    }
    Ok(Some(ranges))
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

/// State shared by every entry of one paste or template instantiation.
/// Completed destinations are published only after their bytes and source
/// identity have been verified; each inode has its own lock so unrelated files
/// still copy in parallel.
struct CopyContext {
    #[cfg(target_os = "linux")]
    completed: Mutex<std::collections::HashMap<(u64, u64), Arc<Mutex<Option<CompletedCopy>>>>>,
    #[cfg(target_os = "linux")]
    preserve_hardlinks: bool,
    #[cfg(target_os = "linux")]
    hardlink_fallbacks: std::sync::atomic::AtomicU64,
    #[cfg(target_os = "linux")]
    metadata_fallbacks: super::linux_metadata::MetadataFallback,
    #[cfg(target_os = "linux")]
    preserve_metadata: bool,
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct CompletedCopy {
    path: PathBuf,
    identity: SourceIdentity,
    target_device: u64,
    target_inode: u64,
}

impl CopyContext {
    fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            completed: Mutex::new(std::collections::HashMap::new()),
            #[cfg(target_os = "linux")]
            preserve_hardlinks: true,
            #[cfg(target_os = "linux")]
            hardlink_fallbacks: std::sync::atomic::AtomicU64::new(0),
            #[cfg(target_os = "linux")]
            metadata_fallbacks: super::linux_metadata::MetadataFallback::default(),
            #[cfg(target_os = "linux")]
            preserve_metadata: true,
        }
    }

    fn independent(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.preserve_hardlinks = false;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = self;
    }
}

#[cfg(target_os = "linux")]
impl CopyContext {
    fn inode_lock(&self, key: (u64, u64)) -> Arc<Mutex<Option<CompletedCopy>>> {
        self.completed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(None)))
            .clone()
    }

    fn record_fallback(&self, reason: &str, source: &Path) {
        self.hardlink_fallbacks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        log::warn!(
            "fs.copy_hardlink_fallback: {reason}: {}",
            path_to_string(source)
        );
    }
}

/// The source identity a copy started with. Nanosecond mtime/ctime catch
/// same-size rewrites on file systems that preserve them; inode/device catch
/// atomic replacement of the path.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceIdentity {
    device: u64,
    inode: u64,
    len: u64,
    modified_sec: i64,
    modified_ns: i64,
    changed_sec: i64,
    changed_ns: i64,
}

#[cfg(target_os = "linux")]
impl SourceIdentity {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;

        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified_sec: metadata.mtime(),
            modified_ns: metadata.mtime_nsec(),
            changed_sec: metadata.ctime(),
            changed_ns: metadata.ctime_nsec(),
        }
    }

    fn from_path(path: &Path) -> std::io::Result<Self> {
        fs::symlink_metadata(path).map(|metadata| Self::from_metadata(&metadata))
    }
}

#[cfg(target_os = "linux")]
fn ensure_source_unchanged(source: &Path, expected: SourceIdentity) -> Result<(), FileSystemError> {
    if SourceIdentity::from_path(source).is_ok_and(|actual| actual == expected) {
        return Ok(());
    }

    Err(FileSystemError::Io(format!(
        "fs.copy_source_changed: {}",
        path_to_string(source)
    )))
}

#[cfg(target_os = "linux")]
fn open_source_file(source: &Path, fallback: &MetadataFallback) -> Option<fs::File> {
    fallback.record_attempt();
    match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(source)
    {
        Ok(file) => Some(file),
        Err(error) => {
            fallback.record_failure("open source", &error);
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn capture_source_metadata(source: &Path, fallback: &MetadataFallback) -> Option<MetadataSnapshot> {
    let file = open_source_file(source, fallback)?;
    match MetadataSnapshot::capture_counted(&file, fallback) {
        Ok(snapshot) => Some(snapshot),
        Err(error) => {
            log::warn!(
                "Linux metadata capture failed for {}: {error}",
                path_to_string(source)
            );
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn open_destination_metadata(
    destination: &Path,
    is_directory: bool,
    fallback: &MetadataFallback,
) -> Option<fs::File> {
    fallback.record_attempt();
    let mut options = fs::OpenOptions::new();
    options.read(true);
    if !is_directory {
        options.write(true);
    }
    let flags = libc::O_NOFOLLOW | if is_directory { libc::O_DIRECTORY } else { 0 };
    match options.custom_flags(flags).open(destination) {
        Ok(file) => Some(file),
        Err(error) => {
            fallback.record_failure("open destination metadata", &error);
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn finish_metadata_copy(
    source: &Path,
    target: &fs::File,
    identity: SourceIdentity,
    snapshot: Option<&MetadataSnapshot>,
    context: &CopyContext,
) -> Result<(), FileSystemError> {
    ensure_source_unchanged(source, identity)?;
    if let Some(snapshot) = snapshot {
        snapshot.apply_counted(target, false, &context.metadata_fallbacks);
    }
    ensure_source_unchanged(source, identity)
}

#[cfg(target_os = "linux")]
fn copy_file_independently_with_metadata(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
    progress: &dyn FileOperationProgressReporterTrait,
    context: &CopyContext,
    resumed_at: u64,
) -> Result<(), FileSystemError> {
    if !context.preserve_metadata {
        return copy_file_fast(source, destination, metadata, progress);
    }
    let identity = SourceIdentity::from_metadata(metadata);
    let Some(source_file) = open_source_file(source, &context.metadata_fallbacks) else {
        return copy_file_fast(source, destination, metadata, progress);
    };
    let opened_metadata = match source_file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            context
                .metadata_fallbacks
                .record_failure("fstat source", &error);
            return copy_file_fast(source, destination, metadata, progress);
        }
    };
    if SourceIdentity::from_metadata(&opened_metadata) != identity {
        return Err(FileSystemError::Io(format!(
            "fs.copy_source_changed: {}",
            path_to_string(source)
        )));
    }
    let snapshot = MetadataSnapshot::capture_counted_with_metadata(
        &source_file,
        &opened_metadata,
        &context.metadata_fallbacks,
    );
    let control = progress
        .control()
        .filter(|control| control.rate_limit().is_some());
    let target = if let Some(control) = control {
        copy_file_throttled(source, destination, control, progress, resumed_at)?;
        // Throttling owns its writer internally, so only this path needs to
        // reopen the target for metadata application.
        None
    } else {
        Some(copy_file_fast_with_source(
            source,
            destination,
            source_file,
            metadata,
            progress,
            false,
        )?)
    };
    let target = match target {
        Some(target) => target,
        None => match open_destination_metadata(destination, false, &context.metadata_fallbacks) {
            Some(target) => target,
            None => return Ok(()),
        },
    };
    finish_metadata_copy(source, &target, identity, Some(&snapshot), context)
}

#[cfg(target_os = "linux")]
fn make_new_directory_writable(destination: &Path, context: &CopyContext) -> Option<fs::File> {
    let file = open_destination_metadata(destination, true, &context.metadata_fallbacks)?;
    context.metadata_fallbacks.record_attempt();
    // SAFETY: the descriptor belongs to `file` and remains live for the call.
    if unsafe { libc::fchmod(file.as_raw_fd(), 0o700 as libc::mode_t) } != 0 {
        let error = io::Error::last_os_error();
        context
            .metadata_fallbacks
            .record_failure("fchmod temporary directory mode", &error);
    }
    Some(file)
}

/// Copies one data range, returning false only when the source ends early.
#[cfg(target_os = "linux")]
fn copy_file_range(
    source: &fs::File,
    destination: &fs::File,
    start: u64,
    end: u64,
    source_path: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<bool, FileSystemError> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;

    let mut offset_in = start as CopyOffset;
    let mut offset_out = start as CopyOffset;
    let mut reported = start;
    let mut fallback = false;
    while reported < end {
        let chunk = usize::try_from((end - reported).min(COPY_RANGE_CHUNK_BYTES as u64))
            .unwrap_or(COPY_RANGE_CHUNK_BYTES);
        #[cfg(test)]
        if FORCE_READ_WRITE.with(|force| force.get()) {
            fallback = true;
            break;
        }
        // SAFETY: both descriptors are live, the offsets are live out-params,
        // and the length is bounded by the requested source range.
        let copied = unsafe {
            libc::copy_file_range(
                source.as_raw_fd(),
                &mut offset_in,
                destination.as_raw_fd(),
                &mut offset_out,
                chunk,
                0,
            )
        };
        if copied > 0 {
            reported += copied as u64;
            progress.advance_by(copied as u64, source_path);
            continue;
        }
        if copied == 0 {
            return Ok(false);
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
        while reported < end {
            let want =
                usize::try_from((end - reported).min(buffer.len() as u64)).unwrap_or(buffer.len());
            let read = source.read_at(&mut buffer[..want], offset_in as u64)?;
            if read == 0 {
                return Ok(false);
            }
            let mut written = 0;
            while written < read {
                let count = destination
                    .write_at(&buffer[written..read], offset_out as u64 + written as u64)?;
                if count == 0 {
                    return Err(io::Error::from(io::ErrorKind::WriteZero).into());
                }
                written += count;
            }
            offset_in += read as CopyOffset;
            offset_out += read as CopyOffset;
            reported += read as u64;
            progress.advance_by(read as u64, source_path);
        }
    }
    Ok(true)
}

/// Copies a file whose allocation is smaller than its logical length. Keeping
/// extent walking out of `copy_file_fast` preserves the ordinary dense path's
/// code layout as well as avoiding its probes.
#[cfg(target_os = "linux")]
fn copy_file_sparse(
    source: &Path,
    destination: &fs::File,
    source_file: &fs::File,
    metadata: &fs::Metadata,
    source_identity: SourceIdentity,
    progress: &dyn FileOperationProgressReporterTrait,
    apply_mode: bool,
) -> Result<(), FileSystemError> {
    let expected = metadata.len();
    let target = expected.max(1);
    let large = expected >= PROGRESS_POLL_MIN_BYTES;
    let mut reported = 0;
    let ranges = match data_ranges(source_file, expected)? {
        Some(ranges) => ranges,
        None => {
            if !copy_file_range(source_file, destination, 0, target, source, progress)? {
                ensure_source_unchanged(source, source_identity)?;
                if expected > 0 {
                    return Err(FileSystemError::Io(format!(
                        "fs.copy_incomplete: {}",
                        path_to_string(source)
                    )));
                }
            }
            reported = target;
            Vec::new()
        }
    };
    for (start, end) in ranges {
        if !copy_file_range(source_file, destination, start, end, source, progress)? {
            ensure_source_unchanged(source, source_identity)?;
            return Err(FileSystemError::Io(format!(
                "fs.copy_incomplete: {}",
                path_to_string(source)
            )));
        }
        if start > reported {
            progress.advance_by(start - reported, source);
        }
        reported = end;
    }

    // Any remaining bytes are holes represented by the final length, including
    // a fully sparse file where SEEK_DATA returned ENXIO immediately.
    ensure_source_unchanged(source, source_identity)?;
    destination.set_len(expected)?;
    if reported < target {
        progress.advance_by(target - reported, source);
    }
    if apply_mode {
        destination.set_permissions(metadata.permissions())?;
    }
    if large {
        advise_cache(source_file, libc::POSIX_FADV_DONTNEED);
        advise_cache(destination, libc::POSIX_FADV_DONTNEED);
    }
    Ok(())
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
#[inline]
fn copy_file_fast(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let source_file = fs::File::open(source)?;
    copy_file_fast_with_source(source, destination, source_file, metadata, progress, true)
        .map(|_| ())
}

/// Copies through caller-owned descriptors. The metadata path opens the source
/// once for capture and content, then returns the still-open destination so
/// final metadata application does not reopen or stat either object again.
#[cfg(target_os = "linux")]
fn copy_file_fast_with_source(
    source: &Path,
    destination: &Path,
    source_file: fs::File,
    metadata: &fs::Metadata,
    progress: &dyn FileOperationProgressReporterTrait,
    apply_mode: bool,
) -> Result<fs::File, FileSystemError> {
    use std::os::unix::fs::MetadataExt;

    let source_identity = SourceIdentity::from_metadata(metadata);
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
                if let Ok(destination_meta) = destination_file.metadata() {
                    clone_success_cache()
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert((metadata.dev(), destination_meta.dev()));
                }
                if apply_mode {
                    destination_file.set_permissions(metadata.permissions())?;
                }
                ensure_source_unchanged(source, source_identity)?;
                progress.advance_by(target, source);
                return Ok(destination_file);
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

    // A fully allocated file cannot contain a hole, regardless of its bytes.
    // Avoid extent probing for the common dense case; compressed/inline files
    // whose allocation is below their length still use the filesystem report.
    if expected > 0 && metadata.blocks().saturating_mul(512) < expected {
        copy_file_sparse(
            source,
            &destination_file,
            &source_file,
            metadata,
            source_identity,
            progress,
            apply_mode,
        )?;
        return Ok(destination_file);
    }

    let mut reported = 0;
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::FileExt;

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
                fallback = true;
                break;
            }
            return Err(error.into());
        }

        if fallback {
            let mut buffer = vec![0u8; THROTTLED_CHUNK_BYTES];
            while reported < target {
                let want = usize::try_from((target - reported).min(buffer.len() as u64))
                    .unwrap_or(buffer.len());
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
        if expected > 0 && reported < expected {
            ensure_source_unchanged(source, source_identity)?;
            return Err(FileSystemError::Io(format!(
                "fs.copy_incomplete: {}",
                path_to_string(source)
            )));
        }
    }

    ensure_source_unchanged(source, source_identity)?;
    if reported < target {
        progress.advance_by(target - reported, source);
    }
    if apply_mode {
        destination_file.set_permissions(metadata.permissions())?;
    }

    if large {
        advise_cache(&source_file, libc::POSIX_FADV_DONTNEED);
        advise_cache(&destination_file, libc::POSIX_FADV_DONTNEED);
    }
    Ok(destination_file)
}

/// Copies the first name of an inode and links later names onto it. Merge and
/// cross-device move deliberately bypass this path: the former must not touch
/// user content, and the latter removes the source immediately afterwards.
#[cfg(target_os = "linux")]
fn copy_file_with_hardlinks(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
    progress: &dyn FileOperationProgressReporterTrait,
    context: &CopyContext,
) -> Result<(), FileSystemError> {
    use std::os::unix::fs::MetadataExt;

    let copy_independently = || -> Result<(), FileSystemError> {
        copy_file_independently_with_metadata(source, destination, metadata, progress, context, 0)
    };
    if !context.preserve_hardlinks || metadata.nlink() <= 1 {
        return copy_independently();
    }

    let identity = SourceIdentity::from_metadata(metadata);
    let slot = context.inode_lock((metadata.dev(), metadata.ino()));
    // Keep the per-inode lock across I/O so another name cannot observe a
    // half-written destination. Unrelated inodes use independent locks.
    let mut completed = slot.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    if let Some(primary) = completed.as_ref() {
        ensure_source_unchanged(source, identity)?;
        if completed_target_is_valid(primary) && fs::hard_link(&primary.path, destination).is_ok() {
            progress.advance_by(metadata.len().max(1), source);
            return Ok(());
        }
        context.record_fallback("primary target unavailable or link failed", source);
        // A missing/unrelated primary cannot be repaired without rewriting
        // another name. Keep this name independent instead.
        return copy_independently();
    }

    copy_independently()?;
    ensure_source_unchanged(source, identity)?;
    let target = fs::symlink_metadata(destination)?;
    *completed = Some(CompletedCopy {
        path: destination.to_path_buf(),
        identity,
        target_device: target.dev(),
        target_inode: target.ino(),
    });
    Ok(())
}

#[cfg(target_os = "linux")]
fn completed_target_is_valid(primary: &CompletedCopy) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(target) = fs::symlink_metadata(&primary.path) else {
        return false;
    };
    target.is_file()
        && target.dev() == primary.target_device
        && target.ino() == primary.target_inode
        && target.len() == primary.identity.len
}

/// One probed volume, cached for the process: whether it can share clusters
/// and how large its allocation unit is. The answer is a property of the
/// volume, and a whole-tree copy asks it once per file.
#[cfg(windows)]
#[derive(Clone, Debug)]
struct CloneVolume {
    root: String,
    cluster_bytes: u64,
    block_clone: bool,
}

/// A path's volume root and capability, probed once per volume. `None` means
/// the path could not be resolved to a mounted volume at all.
#[cfg(windows)]
fn clone_volume(path: &Path) -> Option<CloneVolume> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex, MutexGuard};
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumeInformationW};
    use windows::Win32::System::SystemServices::FILE_SUPPORTS_BLOCK_REFCOUNTING;
    use windows::core::PCWSTR;

    static VOLUMES: LazyLock<Mutex<HashMap<String, CloneVolume>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn cache() -> MutexGuard<'static, HashMap<String, CloneVolume>> {
        VOLUMES.lock().unwrap_or_else(|error| error.into_inner())
    }

    let root = volume_root(path)?;
    if let Some(volume) = cache().get(&root) {
        return Some(volume.clone());
    }

    let root_wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    let mut flags = 0u32;
    let mut sectors_per_cluster = 0u32;
    let mut bytes_per_sector = 0u32;
    let probe = unsafe {
        GetVolumeInformationW(
            PCWSTR(root_wide.as_ptr()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
        .is_ok()
            && GetDiskFreeSpaceW(
                PCWSTR(root_wide.as_ptr()),
                Some(&mut sectors_per_cluster),
                Some(&mut bytes_per_sector),
                None,
                None,
            )
            .is_ok()
    };
    let block_clone = probe
        && flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0
        && sectors_per_cluster > 0
        && bytes_per_sector > 0;
    let volume = CloneVolume {
        root: root.clone(),
        cluster_bytes: if block_clone {
            u64::from(sectors_per_cluster) * u64::from(bytes_per_sector)
        } else {
            0
        },
        block_clone,
    };
    cache().insert(root, volume.clone());
    Some(volume)
}

/// The normalized root (`K:\`) of the volume holding `path`.
///
/// A drive-letter path answers without a system call; a volume mounted into a
/// folder needs `GetVolumePathNameW` to find the mount point it belongs to.
#[cfg(windows)]
fn volume_root(path: &Path) -> Option<String> {
    if let Some(text) = path.to_str()
        && let bytes = text.as_bytes()
        && bytes.len() >= 3
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return Some(format!("{}:\\", text[..1].to_ascii_uppercase()));
    }

    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    use windows::core::PCWSTR;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut buffer = [0u16; 261];
    unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut buffer) }.ok()?;
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]).to_ascii_uppercase())
}

/// Whether `path` carries any named data stream besides the default one.
///
/// The block-clone ioctl copies file data only; `CopyFile2` is what preserves
/// ADS (including dae's own `dae.tags` stream), so a source with one must stay
/// on that path. A failed enumeration answers `true`: refusing the clone costs
/// a normal copy, while guessing wrong would lose data.
#[cfg(windows)]
fn has_alternate_streams(path: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::{
        FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
        WIN32_FIND_STREAM_DATA,
    };
    use windows::core::PCWSTR;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: the path is NUL-terminated and `data` is writable storage for
    // the only structure `FindStreamInfoStandard` defines.
    let handle = match unsafe {
        FindFirstStreamW(
            PCWSTR(wide.as_ptr()),
            FindStreamInfoStandard,
            (&mut data as *mut WIN32_FIND_STREAM_DATA).cast(),
            None,
        )
    } {
        Ok(handle) => handle,
        Err(_) => return true,
    };

    loop {
        let length = data
            .cStreamName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.cStreamName.len());
        let name = String::from_utf16_lossy(&data.cStreamName[..length]);
        if !name.eq_ignore_ascii_case("::$DATA") {
            // SAFETY: `handle` came from `FindFirstStreamW` and is closed once.
            unsafe {
                let _ = FindClose(handle);
            }
            return true;
        }
        // SAFETY: same handle, same writable structure; a failure means there
        // are no more entries.
        if unsafe { FindNextStreamW(handle, (&mut data as *mut WIN32_FIND_STREAM_DATA).cast()) }
            .is_err()
        {
            break;
        }
    }
    // SAFETY: `handle` came from `FindFirstStreamW` and is closed once.
    unsafe {
        let _ = FindClose(handle);
    }
    false
}

/// Whether two open handles name the same file on the same volume.
///
/// Comparing `FILE_ID_INFO` rather than paths catches case-only and hard-link
/// spellings, both of which the extent clone must refuse *before* it truncates
/// the destination.
#[cfg(windows)]
fn same_open_file(left: &fs::File, right: &fs::File) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    fn info(file: &fs::File) -> Option<FILE_ID_INFO> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: the handle belongs to `file` and `info` is writable storage
        // for the one structure `FileIdInfo` defines.
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        }
        .ok()?;
        Some(info)
    }

    let (Some(left), Some(right)) = (info(left), info(right)) else {
        return false;
    };
    left.VolumeSerialNumber == right.VolumeSerialNumber
        && left.FileId.Identifier == right.FileId.Identifier
}

/// Clones a regular file's data through `FSCTL_DUPLICATE_EXTENTS_TO_FILE`.
///
/// Only a same-volume ReFS file whose content is plain enough to reproduce
/// exactly is eligible: no sparse/compressed/encrypted/integrity storage, no
/// ADS, and a volume that advertises `FILE_SUPPORTS_BLOCK_REFCOUNTING`. The
/// clone is a metadata operation; the sub-cluster tail (at most one allocation
/// unit) is copied bytewise because the ioctl requires both offsets aligned.
/// Attributes and timestamps are reproduced after the extents, matching what
/// `CopyFile2` does for a normal copy.
///
/// `false` means "not cloned" — not "failed". The caller falls back to
/// `CopyFile2`, which also gets the kernel's own cloning on Windows 11 24H2+.
#[cfg(windows)]
fn try_block_clone_file(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
) -> Result<bool, FileSystemError> {
    use windows::Win32::Foundation::{FILETIME, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_INTEGRITY_STREAM,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_SPARSE_FILE, FILE_FLAGS_AND_ATTRIBUTES, GetFileTime, SetFileAttributesW,
        SetFileTime,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{DUPLICATE_EXTENTS_DATA, FSCTL_DUPLICATE_EXTENTS_TO_FILE};
    use windows::core::PCWSTR;

    let length = metadata.len();
    if length == 0 {
        return Ok(false);
    }
    let Some(source_volume) = clone_volume(source) else {
        return Ok(false);
    };
    if !source_volume.block_clone {
        return Ok(false);
    }
    let Some(destination_volume) = clone_volume(destination) else {
        return Ok(false);
    };
    if !destination_volume.block_clone
        || !source_volume
            .root
            .eq_ignore_ascii_case(&destination_volume.root)
    {
        return Ok(false);
    }

    let unsupported = FILE_ATTRIBUTE_SPARSE_FILE.0
        | FILE_ATTRIBUTE_COMPRESSED.0
        | FILE_ATTRIBUTE_ENCRYPTED.0
        | FILE_ATTRIBUTE_INTEGRITY_STREAM.0
        | FILE_ATTRIBUTE_OFFLINE.0
        | FILE_ATTRIBUTE_REPARSE_POINT.0;
    let attributes = metadata.file_attributes();
    if attributes & unsupported != 0 || has_alternate_streams(source) {
        return Ok(false);
    }

    // `set_len` extends the destination first: a clone may not write past the
    // current end of file.
    let mut source_file = fs::File::open(source)?;
    // The planner normally rejects a transfer onto itself, but a case-only or
    // hard-link spelling can still name the same file. Truncating it here
    // would destroy the source before the ioctl has a chance to fail.
    if let Ok(existing) = fs::File::open(destination)
        && same_open_file(&source_file, &existing)
    {
        return Ok(false);
    }
    let mut destination_file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(destination)?;
    destination_file.set_len(length)?;

    let aligned = length - length % source_volume.cluster_bytes;
    let mut offset = 0u64;
    while offset < aligned {
        // The ioctl refuses a region of 4 GiB or more; keep each request
        // below that and naturally cluster-aligned.
        let bytes = (aligned - offset).min(1 << 30);
        let request = DUPLICATE_EXTENTS_DATA {
            FileHandle: HANDLE(source_file.as_raw_handle()),
            SourceFileOffset: offset as i64,
            TargetFileOffset: offset as i64,
            ByteCount: bytes as i64,
        };
        let mut returned = 0u32;
        // SAFETY: both handles are live, and the request outlives the call.
        let cloned = unsafe {
            DeviceIoControl(
                HANDLE(destination_file.as_raw_handle()),
                FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                Some((&request as *const DUPLICATE_EXTENTS_DATA).cast()),
                size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )
        };
        if cloned.is_err() {
            return Ok(false);
        }
        offset += bytes;
    }

    // The final partial cluster cannot be cloned; copy just those bytes.
    if aligned < length {
        use std::io::{Seek, SeekFrom};

        let mut tail = vec![0u8; (length - aligned) as usize];
        source_file.seek(SeekFrom::Start(aligned))?;
        source_file.read_exact(&mut tail)?;
        destination_file.seek(SeekFrom::Start(aligned))?;
        destination_file.write_all(&tail)?;
    }

    let mut creation = FILETIME::default();
    let mut accessed = FILETIME::default();
    let mut written = FILETIME::default();
    // SAFETY: both handles are live; the FILETIME values are owned storage.
    unsafe {
        GetFileTime(
            HANDLE(source_file.as_raw_handle()),
            Some(&mut creation),
            Some(&mut accessed),
            Some(&mut written),
        )
        .map_err(copy_file_error)?;
        SetFileTime(
            HANDLE(destination_file.as_raw_handle()),
            Some(&creation),
            Some(&accessed),
            Some(&written),
        )
        .map_err(copy_file_error)?;
    }
    drop(destination_file);
    drop(source_file);

    let mut destination_wide: Vec<u16> = destination.as_os_str().encode_wide().collect();
    destination_wide.push(0);
    let attributes = attributes & COPIED_FILE_ATTRIBUTES;
    let attributes = if attributes == 0 {
        FILE_ATTRIBUTE_NORMAL.0
    } else {
        attributes
    };
    // SAFETY: the path is NUL-terminated and the attribute mask is a valid
    // DOS attribute set.
    unsafe {
        SetFileAttributesW(
            PCWSTR(destination_wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(attributes),
        )
        .map_err(copy_file_error)?;
    }
    Ok(true)
}

/// One `CopyFile2` callback context. `CopyFile2` keeps it borrowed for the
/// whole call and invokes the routine sequentially.
#[cfg(windows)]
struct CopyCallbackContext<'a> {
    progress: &'a dyn FileOperationProgressReporterTrait,
    control: Option<&'a TransferControl>,
    source: &'a Path,
    reported: std::sync::atomic::AtomicU64,
    /// Set once the callback has asked `CopyFile2` to pause; the follow-up
    /// callback must not gate on the already-cancelled control again.
    stopping: std::sync::atomic::AtomicBool,
}

/// The `CopyFile2` progress callback: report copied bytes, then let a pause or
/// cancellation stop the copy at a chunk boundary.
#[cfg(windows)]
unsafe extern "system" fn copy_file_callback(
    message: *const windows::Win32::Storage::FileSystem::COPYFILE2_MESSAGE,
    context: *const std::ffi::c_void,
) -> windows::Win32::Storage::FileSystem::COPYFILE2_MESSAGE_ACTION {
    use std::sync::atomic::Ordering;
    use windows::Win32::Storage::FileSystem::{
        COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_PROGRESS_CONTINUE, COPYFILE2_PROGRESS_PAUSE,
    };

    // SAFETY: `CopyFile2` is called with this context alive for the whole
    // copy, and the routine is not re-entered concurrently.
    let context = unsafe { &*(context.cast::<CopyCallbackContext<'_>>()) };
    // SAFETY: the message pointer is valid for the duration of this call.
    let message = unsafe { &*message };
    if context.stopping.load(Ordering::Relaxed) {
        return COPYFILE2_PROGRESS_CONTINUE;
    }
    if message.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        // SAFETY: the union member is selected by `Type`.
        let transferred = unsafe { message.Info.ChunkFinished }.uliTotalBytesTransferred;
        let previous = context.reported.swap(transferred, Ordering::Relaxed);
        if transferred > previous {
            context
                .progress
                .advance_by(transferred - previous, context.source);
        }
    }
    if let Some(control) = context.control {
        // Blocking here is the pause: the copy's own thread is parked on the
        // condvar, and `cancel` wakes it. PAUSE rather than CANCEL/STOP
        // because those either delete the partial or leave a file the next
        // attempt cannot resume; PAUSE writes a restart header, keeps the
        // copied fragments, and `COPY_FILE_RESUME_FROM_PAUSE` picks them up.
        if control.gate().is_err() {
            context.stopping.store(true, Ordering::Relaxed);
            return COPYFILE2_PROGRESS_PAUSE;
        }
    }
    COPYFILE2_PROGRESS_CONTINUE
}

/// The error `CopyFile2` reports after a pause or an abort.
#[cfg(windows)]
fn copy_file_error(error: windows::core::Error) -> FileSystemError {
    use windows::Win32::Foundation::{ERROR_REQUEST_ABORTED, ERROR_REQUEST_PAUSED};

    if error.code() == windows::core::HRESULT::from(ERROR_REQUEST_ABORTED)
        || error.code() == windows::core::HRESULT::from(ERROR_REQUEST_PAUSED)
    {
        return FileSystemError::Cancelled("The transfer was cancelled".to_owned());
    }
    let hresult = error.code().0 as u32;
    if hresult & 0xFFFF_0000 == 0x8007_0000 {
        return io::Error::from_raw_os_error((hresult & 0xFFFF) as i32).into();
    }
    FileSystemError::Io(error.to_string())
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

fn annotate_path_lock(path: &Path, error: FileSystemError) -> FileSystemError {
    crate::fs::occupancy::annotate_lock_error(&[path_to_string(path)], error)
}

fn annotate_paths_lock(paths: &[&Path], error: FileSystemError) -> FileSystemError {
    let strings: Vec<String> = paths.iter().map(|path| path_to_string(path)).collect();
    crate::fs::occupancy::annotate_lock_error(&strings, error)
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
    fs::rename(&path, &destination).map_err(|error| annotate_path_lock(&path, error.into()))?;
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
    copy_entries_with_metadata(sources, destination, progress, journal, true)
}

pub(crate) fn copy_entries_with_metadata(
    sources: Vec<(PathBuf, ConflictAction)>,
    destination: PathBuf,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
    preserve_metadata: bool,
) -> Result<(), FileSystemError> {
    #[cfg(target_os = "linux")]
    let mut context = CopyContext::new();
    #[cfg(not(target_os = "linux"))]
    let context = CopyContext::new();
    #[cfg(target_os = "linux")]
    {
        context.preserve_metadata = preserve_metadata;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = preserve_metadata;
    copy_entries_with_context(sources, destination, progress, journal, context)
}

fn copy_entries_with_context(
    sources: Vec<(PathBuf, ConflictAction)>,
    destination: PathBuf,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
    context: CopyContext,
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
                copy_entry(
                    &entry.source,
                    &entry.destination,
                    progress,
                    entry.merge,
                    &context,
                )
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
    move_entries_with_metadata(sources, destination, progress, journal, true)
}

pub(crate) fn move_entries_with_metadata(
    sources: Vec<(PathBuf, ConflictAction)>,
    destination: PathBuf,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
    preserve_metadata: bool,
) -> Result<(), FileSystemError> {
    transfer_pool().install(|| {
        let plan = build_transfer_plan(sources, destination)?;
        let mut context = CopyContext::new();
        #[cfg(target_os = "linux")]
        {
            context.preserve_metadata = preserve_metadata;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = preserve_metadata;
        // A cross-device move deletes source names right after copying. That
        // changes their ctime and would invalidate other aliases mid-tree.
        context.independent();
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
                    copy_entry(
                        &entry.source,
                        &entry.destination,
                        progress,
                        entry.merge,
                        &context,
                    )?;
                    remove_entry(&entry.source)?;
                }
                Err(error) => {
                    return Err(annotate_paths_lock(
                        &[&entry.source, &entry.destination],
                        error.into(),
                    ));
                }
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
            Ok(target_meta) => match on_conflict {
                ConflictAction::Fail => {
                    return Err(FileSystemError::AlreadyExists(path_to_string(&target)));
                }
                ConflictAction::Skip => continue,
                ConflictAction::Replace => (target.clone(), count_entry_units(&target)?, true),
                ConflictAction::ReplaceIfNewer => {
                    let src_ms = metadata
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    let dst_ms = target_meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    let replace = match (src_ms, dst_ms) {
                        (Some(s), Some(d)) => s > d.saturating_add(2_000),
                        _ => true,
                    };
                    if replace {
                        (target.clone(), count_entry_units(&target)?, true)
                    } else {
                        continue;
                    }
                }
                ConflictAction::ReplaceIfDifferentSize => {
                    let different = metadata.is_dir() != target_meta.is_dir()
                        || (!metadata.is_dir() && metadata.len() != target_meta.len());
                    if different {
                        (target.clone(), count_entry_units(&target)?, true)
                    } else {
                        continue;
                    }
                }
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
#[cfg(windows)]
fn count_transfer_units(path: &Path) -> Result<u64, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;

    if !metadata.is_dir() {
        if metadata.file_type().is_symlink() {
            return Ok(1);
        }
        return Ok(metadata.len().max(1));
    }

    // The find data carries each child's size and attribute bits, so the walk
    // neither stats nor reopens anything below the root.
    let mut total = 1u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(mut entries) = super::windows_find::FindEntries::open(&directory) else {
            continue;
        };
        while let Some(entry) = entries.next_entry() {
            if entry.is_symlink() {
                total += 1;
            } else if entry.is_directory() {
                total += 1;
                stack.push(directory.join(entry.name()));
            } else {
                total += entry.size().max(1);
            }
        }
    }
    Ok(total)
}

#[cfg(not(windows))]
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

/// Windows counts with the same find walk the delete uses: each child's kind
/// comes from `WIN32_FIND_DATAW`, so there is no `stat` per entry.
#[cfg(windows)]
fn count_entry_units(path: &Path) -> Result<u64, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(1);
    }

    let mut total = 1u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(mut entries) = super::windows_find::FindEntries::open(&directory) else {
            continue;
        };
        while let Some(entry) = entries.next_entry() {
            // A link is deleted as one entry and never descended, so it is
            // one progress unit just like a file.
            total += 1;
            if entry.is_directory() && !entry.is_symlink() {
                stack.push(directory.join(entry.name()));
            }
        }
    }
    Ok(total)
}

#[cfg(not(any(target_os = "linux", windows)))]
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

#[cfg(windows)]
fn read_child_paths(directory: &Path) -> Result<Vec<(PathBuf, OsString)>, FileSystemError> {
    let mut entries = super::windows_find::FindEntries::open(directory)?;
    let mut children = Vec::new();

    while let Some(entry) = entries.next_entry() {
        let name = entry.name().to_os_string();
        children.push((directory.join(&name), name));
    }

    Ok(children)
}

#[cfg(not(windows))]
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
    context: &CopyContext,
) -> Result<(), FileSystemError> {
    #[cfg(not(target_os = "linux"))]
    let _ = context;
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    let metadata = fs::symlink_metadata(source)?;
    progress.begin_entry(source);

    if metadata.is_file() {
        // The resume path counts a file it already wrote as done, so a
        // cancelled 90%-complete tree costs only the rest on the next run.
        if merge && destination_holds_copy(source, destination) {
            #[cfg(target_os = "linux")]
            ensure_source_unchanged(source, SourceIdentity::from_metadata(&metadata))?;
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

        // The OS copy stays in charge where it can: server-side on a share,
        // block clone on ReFS, and `CopyFile2` callbacks on Windows for a
        // watched large file. A rate limit is the one case that needs every
        // byte to pass through this process, so only that takes the chunked
        // loop.
        let copied: Result<(), FileSystemError> = (|| match progress.control() {
            Some(control) if merge && control.rate_limit().is_some() => {
                #[cfg(target_os = "linux")]
                {
                    copy_file_independently_with_metadata(
                        source,
                        destination,
                        &metadata,
                        progress,
                        context,
                        resumed_at,
                    )?;
                }
                #[cfg(not(target_os = "linux"))]
                copy_file_throttled(source, destination, control, progress, resumed_at)?;
                Ok(())
            }
            _ => {
                #[cfg(target_os = "linux")]
                {
                    if merge {
                        copy_file_independently_with_metadata(
                            source,
                            destination,
                            &metadata,
                            progress,
                            context,
                            resumed_at,
                        )?;
                    } else {
                        // One fd pair for the clone, the fallback copy, progress
                        // and the cache advice. The hardlink-aware wrapper also
                        // finalizes metadata for the first name only.
                        copy_file_with_hardlinks(
                            source,
                            destination,
                            &metadata,
                            progress,
                            context,
                        )?;
                    }
                }
                #[cfg(windows)]
                {
                    // Same-volume ReFS: a metadata-only clone is cheaper than
                    // any byte copy, including the kernel's own. `CopyFile2`
                    // preserves ADS and falls back to the normal path.
                    if try_block_clone_file(source, destination, &metadata)? {
                        progress.advance_by(metadata.len().max(1), source);
                    } else if metadata.len() >= PROGRESS_POLL_MIN_BYTES {
                        copy_file_with_progress(source, destination, progress)?;
                    } else {
                        fs::copy(source, destination)?;
                        progress.advance_by(metadata.len().max(1), source);
                    }
                }
                #[cfg(all(not(target_os = "linux"), not(windows)))]
                {
                    let large = metadata.len() >= PROGRESS_POLL_MIN_BYTES;
                    if large {
                        copy_file_with_progress(source, destination, progress)?;
                    } else {
                        fs::copy(source, destination)?;
                        progress.advance_by(metadata.len().max(1), source);
                    }
                }
                Ok(())
            }
        })();
        copied.map_err(|error| annotate_paths_lock(&[source, destination], error))?;
        return Ok(());
    }

    if metadata.is_dir() {
        return copy_directory(source, destination, progress, merge, context);
    }

    if metadata.file_type().is_symlink() {
        copy_symlink(source, destination)
            .map_err(|error| annotate_paths_lock(&[source, destination], error))?;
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
    transfer_pool().install(|| {
        copy_entry(
            source,
            destination,
            &UnreportedCopy,
            false,
            &CopyContext::new(),
        )
    })
}

/// Windows: the OS copy with native progress and pause/cancel hooks.
///
/// `CopyFile2` keeps the kernel's own copy path — server-side on a share,
/// block-clone on ReFS — and calls back at every chunk boundary. Reporting the
/// transferred total from that callback replaces the old `File::create` +
/// 50 ms `metadata` poller, and the callback's `TransferControl::gate()` makes
/// pause and cancel land mid-file instead of at the next entry. The final
/// size is reported once after the copy returns so a callback that missed the
/// last chunk cannot leave the bar short.
#[cfg(windows)]
fn copy_file_with_progress(
    source: &Path,
    destination: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Storage::FileSystem::{
        COPY_FILE_RESUME_FROM_PAUSE, COPYFILE_FLAGS, COPYFILE2_EXTENDED_PARAMETERS, CopyFile2,
    };
    use windows::core::PCWSTR;

    let expected = fs::metadata(source)?.len();
    let mut source_wide: Vec<u16> = source.as_os_str().encode_wide().collect();
    source_wide.push(0);
    let mut destination_wide: Vec<u16> = destination.as_os_str().encode_wide().collect();
    destination_wide.push(0);

    let context = CopyCallbackContext {
        progress,
        control: progress.control(),
        source,
        reported: AtomicU64::new(0),
        stopping: std::sync::atomic::AtomicBool::new(false),
    };
    // A cancellable copy writes a restart header when its callback pauses;
    // this flag makes the next attempt (a merge or a retry) pick that partial
    // up instead of starting from zero. Without a valid header CopyFile2
    // copies the file fully, so an ordinary destination is unaffected.
    let flags = if context.control.is_some() {
        COPY_FILE_RESUME_FROM_PAUSE
    } else {
        COPYFILE_FLAGS(0)
    };
    let parameters = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: flags,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(copy_file_callback),
        pvCallbackContext: (&context as *const CopyCallbackContext<'_>)
            .cast_mut()
            .cast(),
    };
    // SAFETY: both paths are NUL-terminated buffers alive for the call, and
    // `context` outlives it too.
    let result = unsafe {
        CopyFile2(
            PCWSTR(source_wide.as_ptr()),
            PCWSTR(destination_wide.as_ptr()),
            Some(&parameters),
        )
    };
    match result {
        Ok(()) => {
            let done = context.reported.load(Ordering::Relaxed).min(expected);
            if expected > done {
                progress.advance_by(expected - done, source);
            }
            Ok(())
        }
        Err(error) => Err(copy_file_error(error)),
    }
}

/// `fs::copy` with a progress estimate for the files a user actually watches.
///
/// The OS copy is still the one that runs — server-side and reflink semantics
/// survive. A scoped thread reads the growing destination and reports the
/// delta, which is all a percentage needs; the final size is reported once
/// after the copy returns so a poll that missed the last chunk cannot leave
/// the bar short.
///
/// Linux and Windows do not use this: their fast paths hold the descriptors
/// or the native callback and report each chunk, so they need no poller and
/// no reopen.
#[cfg(all(not(target_os = "linux"), not(windows)))]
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

    // A throttled copy is one sequential pass by definition. Windows takes
    // the cache hint on the open (`FILE_FLAG_SEQUENTIAL_SCAN` makes the Cache
    // Manager read ahead aggressively and reclaim after the read); Linux gets
    // the same intent through `posix_fadvise` once the descriptor exists.
    #[cfg(windows)]
    let mut reader = {
        use windows::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN;

        fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(source)?
    };
    #[cfg(not(windows))]
    let mut reader = fs::File::open(source)?;
    #[cfg(target_os = "linux")]
    let source_identity = SourceIdentity::from_metadata(&reader.metadata()?);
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
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;

            let metadata = reader.metadata()?;
            let expected = metadata.len();
            let probed = if expected > 0 && metadata.blocks().saturating_mul(512) < expected {
                data_ranges(&reader, expected)?
            } else {
                None
            };
            let dense = [(0, expected)];
            let mut completed = resumed_at;
            for &(start, end) in probed.as_deref().unwrap_or(&dense) {
                let start = start.max(resumed_at);
                if end <= start {
                    continue;
                }
                reader.seek(SeekFrom::Start(start))?;
                writer.seek(SeekFrom::Start(start))?;
                let previous = completed;
                completed = start;
                while completed < end {
                    control.gate()?;
                    let want = usize::try_from((end - completed).min(buffer.len() as u64))
                        .unwrap_or(buffer.len());
                    let read = reader.read(&mut buffer[..want])?;
                    if read == 0 {
                        ensure_source_unchanged(source, source_identity)?;
                        return Err(FileSystemError::Io(format!(
                            "fs.copy_incomplete: {}",
                            path_to_string(source)
                        )));
                    }
                    // Pay before writing: otherwise every parallel worker gets one
                    // chunk through before its first sleep, and a 256 KiB/s copy
                    // starts with an N-chunk burst.
                    control.advance(read as u64)?;
                    writer.write_all(&buffer[..read])?;
                    progress.advance_by(read as u64, source);
                    completed += read as u64;
                }
                if start > previous {
                    progress.advance_by(start - previous, source);
                }
            }
            ensure_source_unchanged(source, source_identity)?;
            writer.set_len(expected)?;
            progress.advance_by(expected.saturating_sub(completed), source);
            Ok(())
        }

        #[cfg(not(target_os = "linux"))]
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
    context: &CopyContext,
) -> Result<(), FileSystemError> {
    #[cfg(target_os = "linux")]
    let source_identity = SourceIdentity::from_path(source)?;

    let created = match fs::create_dir(destination) {
        Ok(()) => true,
        // A merge descends into the directory the interrupted run created.
        Err(error) if merge && error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(annotate_path_lock(destination, error.into())),
    };
    #[cfg(not(target_os = "linux"))]
    let _ = created;
    #[cfg(target_os = "linux")]
    let snapshot = if created && context.preserve_metadata {
        capture_source_metadata(source, &context.metadata_fallbacks)
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let mut directory_file = None;
    #[cfg(target_os = "linux")]
    let mut original_permissions = None;
    #[cfg(target_os = "linux")]
    if created && context.preserve_metadata {
        original_permissions = fs::metadata(destination)
            .ok()
            .map(|metadata| metadata.permissions());
        directory_file = make_new_directory_writable(destination, context);
    }
    progress.advance(source);

    let children = read_child_paths(source).map_err(|error| annotate_path_lock(source, error))?;
    children
        .par_iter()
        .map(|(child, name)| copy_entry(child, &destination.join(name), progress, merge, context))
        .collect::<Result<(), _>>()?;

    #[cfg(target_os = "linux")]
    if created {
        ensure_source_unchanged(source, source_identity)?;
        if !context.preserve_metadata {
            return Ok(());
        }
        if let Some(snapshot) = snapshot.as_ref() {
            if let Some(target) = directory_file.as_ref() {
                snapshot.apply_counted(target, true, &context.metadata_fallbacks);
            } else if let Some(target) =
                open_destination_metadata(destination, true, &context.metadata_fallbacks)
            {
                snapshot.apply_counted(&target, true, &context.metadata_fallbacks);
            }
        } else if let (Some(target), Some(permissions)) =
            (directory_file.as_ref(), original_permissions.clone())
        {
            context.metadata_fallbacks.record_attempt();
            if let Err(error) = target.set_permissions(permissions) {
                context
                    .metadata_fallbacks
                    .record_failure("fchmod restore directory mode", &error);
            }
        }
        ensure_source_unchanged(source, source_identity)?;
    }
    Ok(())
}

/// True when `destination` already holds the same file as `source`.
///
/// Same rule as the generic engine's `destination_matches`: equal length, and a
/// destination that is not older than the source. A copy stamps the destination
/// with its own write time, so equal times are not available here; "not older"
/// is what distinguishes a completed copy from one the source has since
/// outgrown. See `transfer::destination_matches` for why this is only reachable
/// from an explicit "continue".
#[cfg(target_os = "linux")]
fn destination_holds_copy(source: &Path, destination: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let (Ok(source), Ok(destination)) = (
        fs::symlink_metadata(source),
        fs::symlink_metadata(destination),
    ) else {
        return false;
    };
    source.is_file()
        && destination.is_file()
        && source.len() == destination.len()
        && (source.dev(), source.ino()) != (destination.dev(), destination.ino())
        && source.mtime() == destination.mtime()
        && source.mtime_nsec() == destination.mtime_nsec()
        && (destination.ctime(), destination.ctime_nsec()) >= (source.ctime(), source.ctime_nsec())
}

#[cfg(not(target_os = "linux"))]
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
        fs::remove_dir_all(path).map_err(|error| annotate_path_lock(path, error.into()))?;
        return Ok(());
    }

    if metadata.file_type().is_symlink() {
        return fs::remove_file(path)
            .or_else(|_| fs::remove_dir(path))
            .map_err(|error| annotate_path_lock(path, error.into()));
    }

    fs::remove_file(path).map_err(|error| annotate_path_lock(path, error.into()))?;
    Ok(())
}

/// Every other platform deletes through the generic recursive removal
/// above; the descriptor walks are Linux- and Windows-specific.
#[cfg(not(any(windows, target_os = "linux")))]
fn delete_entry(
    path: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    progress.begin_entry(path);
    remove_entry(path)?;
    progress.advance(path);
    Ok(())
}

/// Windows deletes through directory-relative handles: the parent is opened
/// once, every child is opened/listed/unlinked with `NtOpenFile` naming it
/// relative to its parent handle, and the kind of every grandchild comes from
/// the parent's `NtQueryDirectoryFileEx` record so the recursive pass has no
/// `stat` per entry. Full child paths are still built for progress display,
/// never for a syscall.
#[cfg(windows)]
fn delete_entry(
    path: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use std::os::windows::ffi::OsStrExt;

    let metadata = fs::symlink_metadata(path)?;
    let kind = if metadata.file_type().is_symlink() {
        DeleteKind::Link
    } else if metadata.is_dir() {
        DeleteKind::Directory
    } else {
        DeleteKind::File
    };

    let parent = path.parent().ok_or_else(|| {
        FileSystemError::InvalidInput("The root of a volume cannot be deleted".into())
    })?;
    // A bare relative name (`foo`) has an empty parent, which names the
    // current directory for the relative open.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let name = path
        .file_name()
        .ok_or_else(|| FileSystemError::InvalidInput("The path has no file name".into()))?;
    let name: Vec<u16> = name.encode_wide().collect();
    let directory = super::windows_relative::DirHandle::open_root(parent)
        .map_err(|error| annotate_path_lock(path, error.into()))?;
    delete_entry_at(&directory, &name, path, kind, progress)
}

#[cfg(windows)]
#[derive(Clone, Copy)]
enum DeleteKind {
    Directory,
    File,
    /// A reparse point that names a target — removed as a link, never
    /// followed.
    Link,
}

/// Deletes one entry whose kind the parent's enumeration already established,
/// opening and removing it through `parent` rather than by full path.
///
/// The display path is still threaded through recursion so checkpoints and
/// progress report the same spelling as before; only the kernel calls are
/// relative. A read-only file still refuses (no `IGNORE_READONLY_ATTRIBUTE`),
/// links are opened with `FILE_OPEN_REPARSE_POINT` so their targets are never
/// touched, and a held file's error still carries the lock annotation.
#[cfg(windows)]
fn delete_entry_at(
    parent: &super::windows_relative::DirHandle,
    name: &[u16],
    display: &Path,
    kind: DeleteKind,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    // The same checkpoint the copy path has: a paused or cancelled delete
    // stops before removing the next entry, so the tree it has already cleared
    // is exactly what happened.
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    progress.begin_entry(display);

    match kind {
        DeleteKind::Directory => {
            let directory = parent
                .open_dir(name)
                .map_err(|error| annotate_path_lock(display, error.into()))?;
            let entries = directory
                .entries()
                .map_err(|error| annotate_path_lock(display, error.into()))?;
            let children = entries
                .into_iter()
                .map(|entry| {
                    let kind = if entry.is_symlink() {
                        DeleteKind::Link
                    } else if entry.is_directory() {
                        DeleteKind::Directory
                    } else {
                        DeleteKind::File
                    };
                    let child = display.join(OsString::from_wide(&entry.name));
                    (entry.name, kind, child)
                })
                .collect::<Vec<_>>();

            let result = children
                .par_iter()
                .try_for_each(|(child_name, kind, child)| {
                    delete_entry_at(&directory, child_name, child, *kind, progress)
                });
            // Close the directory handle before removing the directory itself.
            drop(directory);
            result?;
            parent
                .delete_child(name, true, false)
                .map_err(|error| annotate_path_lock(display, error.into()))?;
        }
        DeleteKind::Link => {
            parent
                .delete_child(name, false, true)
                .map_err(|error| annotate_path_lock(display, error.into()))?;
        }
        DeleteKind::File => {
            parent
                .delete_child(name, false, false)
                .map_err(|error| annotate_path_lock(display, error.into()))?;
        }
    }

    progress.advance(display);
    Ok(())
}

/// Unlinks a file with `FILE_DISPOSITION_FLAG_POSIX_SEMANTICS`: the name leaves
/// the directory namespace immediately, even while another process holds a
/// share-delete handle, instead of the legacy pending-delete state that keeps
/// the name visible until the last handle closes. The read-only attribute is
/// not ignored, so a file the old `remove_file` refused stays refused with the
/// same error rather than disappearing silently.
#[cfg(all(windows, test))]
fn remove_file_win32(path: &Path) -> std::io::Result<()> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfoEx, SetFileInformationByHandle,
    };

    let file = fs::OpenOptions::new()
        .access_mode(DELETE.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(path)?;

    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
        ),
    };
    // SAFETY: `file` is a live handle, `info` is the correctly-sized
    // out-parameter for `FileDispositionInfoEx`, and both outlive the call.
    let result = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };

    result.map_err(|error| {
        let code = error.code().0 as u32;
        if code & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            io::Error::other(error.to_string())
        }
    })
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
    let directory = super::linux_dir::Dir::open(parent)
        .map_err(|error| annotate_path_lock(path, error.into()))?;

    if metadata.is_dir() {
        delete_directory_at(directory.fd(), &name, path, progress)?;
    } else {
        super::linux_dir::unlink_at(directory.fd(), &name, false)
            .map_err(|error| annotate_path_lock(path, error.into()))?;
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
    let directory = super::linux_dir::open_dir_at(parent, name)
        .map_err(|error| annotate_path_lock(display, error.into()))?;
    let entries = super::linux_dir::entries(directory.fd())
        .map_err(|error| annotate_path_lock(display, error.into()))?;

    entries.par_iter().try_for_each(|entry| {
        let child = super::linux_dir::child_path(display, entry.name());
        progress.begin_entry(&child);

        match entry.kind(directory.fd())? {
            super::linux_dir::Kind::Directory => {
                delete_directory_at(directory.fd(), entry.name(), &child, progress)?;
            }
            _ => {
                super::linux_dir::unlink_at(directory.fd(), entry.name(), false)
                    .map_err(|error| annotate_path_lock(&child, error.into()))?;
            }
        }

        progress.advance(&child);
        Ok::<(), FileSystemError>(())
    })?;

    super::linux_dir::unlink_at(parent, name, true)
        .map_err(|error| annotate_path_lock(display, error.into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_support::TestProgress;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::Ordering as AtomicOrdering;
    #[cfg(target_os = "linux")]
    use std::sync::atomic::{AtomicBool, AtomicU64};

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
        // sleeps, which leaves the cancel plenty of room to land. Merge is
        // what routes every platform through the throttled chunk loop; the
        // non-merge path uses the OS copy and can finish a small tree
        // before the cancel arrives.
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
                    vec![(source, ConflictAction::Merge)],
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
        assert!(matches!(outcome, Err(FileSystemError::Cancelled(_))), "outcome: {outcome:?}");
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

        // ReplaceIfDifferentSize skips same-size content and replaces different size.
        fs::write(source_dir.join("sz.txt"), "aaaa").unwrap();
        fs::write(destination_dir.join("sz.txt"), "bbbb").unwrap();
        copy_entries_with_progress(
            vec![(source_dir.join("sz.txt"), ConflictAction::ReplaceIfDifferentSize)],
            destination_dir.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("sz.txt")).unwrap(), "bbbb");
        fs::write(source_dir.join("sz.txt"), "aaaaaa").unwrap();
        copy_entries_with_progress(
            vec![(source_dir.join("sz.txt"), ConflictAction::ReplaceIfDifferentSize)],
            destination_dir.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("sz.txt")).unwrap(), "aaaaaa");

        // ReplaceIfNewer skips older source and replaces when source is strictly newer.
        let set_times = |path: &Path, secs: u64| {
            let ts = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            let times = fs::FileTimes::new().set_accessed(ts).set_modified(ts);
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(times)
                .unwrap();
        };
        fs::write(source_dir.join("ts.txt"), "src").unwrap();
        fs::write(destination_dir.join("ts.txt"), "dst").unwrap();
        set_times(&source_dir.join("ts.txt"), 1_700_000_000);
        set_times(&destination_dir.join("ts.txt"), 1_700_000_060);
        copy_entries_with_progress(
            vec![(source_dir.join("ts.txt"), ConflictAction::ReplaceIfNewer)],
            destination_dir.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("ts.txt")).unwrap(), "dst");
        set_times(&source_dir.join("ts.txt"), 1_700_000_060);
        set_times(&destination_dir.join("ts.txt"), 1_700_000_000);
        copy_entries_with_progress(
            vec![(source_dir.join("ts.txt"), ConflictAction::ReplaceIfNewer)],
            destination_dir.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("ts.txt")).unwrap(), "src");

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
        let source_modified = fs::metadata(source.join("done.txt"))
            .and_then(|metadata| metadata.modified())
            .expect("read the source file's time");
        fs::OpenOptions::new()
            .write(true)
            .open(&landed)
            .expect("open the landed file")
            .set_times(fs::FileTimes::new().set_modified(source_modified))
            .expect("match the completed file's mtime");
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_merge_rewrites_same_length_unrelated_files_with_a_newer_mtime() {
        let directory = metadata_fixture("merge-rewrite");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, b"source").expect("write source");
        let copied = destination.join("source.bin");
        fs::write(&copied, b"target!").expect("write unrelated target");
        metadata_set_times(
            &source,
            (1_600_001_000, 111_222_333),
            (1_600_001_100, 444_555_666),
        );
        metadata_set_times(
            &copied,
            (1_600_001_000, 111_222_333),
            (1_600_001_105, 444_555_666),
        );

        assert!(!destination_holds_copy(&source, &copied));
        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Merge)],
            destination,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("merge unrelated file");

        assert_eq!(fs::read(&copied).expect("read rewritten file"), b"source");
        let metadata = fs::metadata(&copied).expect("stat rewritten file");
        assert_eq!(metadata.mtime(), 1_600_001_100);
        assert_eq!(metadata.mtime_nsec(), 444_555_666);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn source_identity_distinguishes_seconds_with_the_same_nanoseconds() {
        let directory = metadata_fixture("identity-seconds");
        let source = directory.path().join("source.bin");
        fs::write(&source, b"identity").expect("write source");
        metadata_set_times(
            &source,
            (1_600_002_000, 123_456_789),
            (1_600_002_100, 987_654_321),
        );
        let first = SourceIdentity::from_path(&source).expect("first identity");
        metadata_set_times(
            &source,
            (1_600_002_000, 123_456_789),
            (1_600_002_101, 987_654_321),
        );
        let second = SourceIdentity::from_path(&source).expect("second identity");

        assert_eq!(first.modified_ns, second.modified_ns);
        assert_ne!(first.modified_sec, second.modified_sec);
        assert_ne!(first, second);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn source_identity_from_path_does_not_follow_symlinks() {
        use std::os::unix::fs::MetadataExt;

        let directory = metadata_fixture("identity-symlink");
        let target = directory.path().join("target");
        let link = directory.path().join("link");
        fs::write(&target, b"target").expect("write target");
        std::os::unix::fs::symlink("target", &link).expect("create symlink");

        let identity = SourceIdentity::from_path(&link).expect("symlink identity");
        let link_metadata = fs::symlink_metadata(&link).expect("stat symlink");
        let target_metadata = fs::symlink_metadata(&target).expect("stat target");
        assert_eq!(identity.inode, link_metadata.ino());
        assert_eq!(identity.device, link_metadata.dev());
        assert_ne!(identity.inode, target_metadata.ino());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_preserves_file_xattrs_acl_mode_and_nanosecond_times() {
        use std::os::unix::fs::PermissionsExt;

        let directory = metadata_fixture("file");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let bytes: Vec<u8> = (0..4096).map(|index| (index % 251) as u8).collect();
        fs::write(&source, &bytes).expect("write source");
        let binary = vec![0_u8, 1, 2, 0, 255, 0, 128];
        let large: Vec<u8> = (0..(3 * 1024 + 137))
            .map(|index| ((index * 37 + 11) % 251) as u8)
            .collect();
        let acl = metadata_acl(3);
        metadata_set_xattr(&source, "user.dae.tags", b"alpha\0beta");
        metadata_set_xattr(&source, "user.binary", &binary);
        metadata_set_xattr(&source, "user.large", &large);
        metadata_set_xattr(&source, "system.posix_acl_access", &acl);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o6751)).expect("source mode");
        let acl = metadata_get_xattr(&source, "system.posix_acl_access").expect("source ACL");
        let atime = (1_600_003_000, 123_456_789);
        let mtime = (1_600_003_100, 987_654_321);
        metadata_set_times(&source, atime, mtime);

        copy_entries_with_progress(
            vec![(source, ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy file with metadata");

        let copied = destination.join("source.bin");
        let metadata = fs::symlink_metadata(&copied).expect("stat copy");
        assert_eq!(metadata.mode() & 0o7777, 0o6751);
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
        assert_eq!(
            metadata_get_xattr(&copied, "user.dae.tags").as_deref(),
            Some(b"alpha\0beta".as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&copied, "user.binary").as_deref(),
            Some(binary.as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&copied, "user.large").as_deref(),
            Some(large.as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&copied, "system.posix_acl_access"),
            Some(acl)
        );
        assert_eq!(fs::read(&copied).expect("read copy"), bytes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn metadata_policy_can_trade_extended_metadata_for_the_basic_copy() {
        use crate::fs::undo::{Operation, execute_redo, execute_undo};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = metadata_fixture("metadata-policy");
        let source = directory.path().join("source.bin");
        let fast_destination = directory.path().join("fast");
        let full_destination = directory.path().join("full");
        fs::create_dir(&fast_destination).expect("create fast destination");
        fs::create_dir(&full_destination).expect("create full destination");
        fs::write(&source, b"policy").expect("write source");
        metadata_set_xattr(&source, "user.dae.tags", b"policy-tags");
        metadata_set_xattr(&source, "system.posix_acl_access", &metadata_acl(3));
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).expect("source mode");
        let acl = metadata_get_xattr(&source, "system.posix_acl_access").expect("source ACL");
        let atime = (1_600_012_000, 123_123_123);
        let mtime = (1_600_012_100, 456_456_456);
        metadata_set_times(&source, atime, mtime);

        for (destination, preserve) in [(&fast_destination, false), (&full_destination, true)] {
            copy_entries_with_metadata(
                vec![(source.clone(), ConflictAction::Fail)],
                destination.clone(),
                &TestProgress::new(),
                &mut Vec::new(),
                preserve,
            )
            .expect("copy with metadata policy");
            let copied = destination.join("source.bin");
            let metadata = fs::symlink_metadata(&copied).expect("stat copy");
            assert_eq!(
                metadata.mode() & 0o7777,
                0o640,
                "basic mode is always copied"
            );
            assert_eq!(fs::read(&copied).expect("read copy"), b"policy");
            if preserve {
                assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
                assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
                assert_eq!(
                    metadata_get_xattr(&copied, "user.dae.tags").as_deref(),
                    Some(b"policy-tags".as_slice())
                );
                assert_eq!(
                    metadata_get_xattr(&copied, "system.posix_acl_access"),
                    Some(acl.clone())
                );
            } else {
                assert!(metadata_get_xattr(&copied, "user.dae.tags").is_none());
                assert!(metadata_get_xattr(&copied, "system.posix_acl_access").is_none());
                assert_ne!((metadata.atime(), metadata.atime_nsec()), atime);
                assert_ne!((metadata.mtime(), metadata.mtime_nsec()), mtime);
            }
        }

        let operation = Operation::Copy {
            sources: vec![path_to_string(&source)],
            destination: path_to_string(&fast_destination),
            created: vec![path_to_string(&fast_destination.join("source.bin"))],
            preserve_metadata: false,
        };
        let (_, redo) = execute_undo(operation, &TestProgress::new()).expect("undo fast copy");
        execute_redo(redo.expect("fast copy redo"), &TestProgress::new()).expect("redo fast copy");
        let redone = fast_destination.join("source.bin");
        assert_eq!(
            fs::metadata(&redone).expect("stat redo").mode() & 0o7777,
            0o640
        );
        assert!(metadata_get_xattr(&redone, "user.dae.tags").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_read_only_source_file_keeps_xattrs_acl_and_mode() {
        use std::os::unix::fs::PermissionsExt;

        let directory = metadata_fixture("read-only");
        let source = directory.path().join("readonly.bin");
        let destination = directory.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, b"read only").expect("write source");
        let acl = metadata_acl(2);
        metadata_set_xattr(&source, "user.dae.tags", b"readonly-tags");
        metadata_set_xattr(&source, "system.posix_acl_access", &acl);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o444)).expect("read-only mode");
        let acl = metadata_get_xattr(&source, "system.posix_acl_access").expect("normalized ACL");
        metadata_set_times(
            &source,
            (1_600_004_000, 222_333_444),
            (1_600_004_100, 555_666_777),
        );

        copy_entries_with_progress(
            vec![(source, ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy read-only file");

        let copied = destination.join("readonly.bin");
        let metadata = fs::symlink_metadata(&copied).expect("stat copy");
        assert_eq!(metadata.mode() & 0o7777, 0o444);
        assert_eq!(metadata.atime(), 1_600_004_000);
        assert_eq!(metadata.atime_nsec(), 222_333_444);
        assert_eq!(metadata.mtime(), 1_600_004_100);
        assert_eq!(metadata.mtime_nsec(), 555_666_777);
        assert_eq!(
            metadata_get_xattr(&copied, "user.dae.tags").as_deref(),
            Some(b"readonly-tags".as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&copied, "system.posix_acl_access"),
            Some(acl)
        );
        assert_eq!(fs::read(&copied).expect("read copy"), b"read only");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_preserves_directory_default_acl_and_timestamps() {
        use std::os::unix::fs::PermissionsExt;

        let directory = metadata_fixture("directory");
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::create_dir(&source).expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(source.join("child"), b"child").expect("write child");
        let access = metadata_acl(4);
        let default_acl = metadata_acl(6);
        metadata_set_xattr(&source, "system.posix_acl_access", &access);
        metadata_set_xattr(&source, "system.posix_acl_default", &default_acl);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o750)).expect("directory mode");
        let access = metadata_get_xattr(&source, "system.posix_acl_access").expect("access ACL");
        let default_acl =
            metadata_get_xattr(&source, "system.posix_acl_default").expect("default ACL");
        let atime = (1_600_005_000, 333_444_555);
        let mtime = (1_600_005_100, 666_777_888);
        metadata_set_times(&source, atime, mtime);

        copy_entries_with_progress(
            vec![(source, ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy directory with metadata");

        let copied = destination.join("source");
        let metadata = fs::symlink_metadata(&copied).expect("stat copied directory");
        assert_eq!(metadata.mode() & 0o7777, 0o750);
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
        assert_eq!(
            metadata_get_xattr(&copied, "system.posix_acl_access"),
            Some(access)
        );
        assert_eq!(
            metadata_get_xattr(&copied, "system.posix_acl_default"),
            Some(default_acl)
        );
        assert_eq!(
            fs::read(copied.join("child")).expect("read child"),
            b"child"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_clears_acls_inherited_from_a_parent_when_the_source_has_none() {
        let directory = metadata_fixture("inherited");
        let source_directory = directory.path().join("source-directory");
        let source_file = directory.path().join("source.bin");
        let destination = directory.path().join("destination");
        fs::create_dir(&source_directory).expect("create source directory");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source_file, b"plain").expect("write source file");
        let inherited = metadata_acl(7);
        metadata_set_xattr(&destination, "system.posix_acl_default", &inherited);

        copy_entries_with_progress(
            vec![
                (source_directory, ConflictAction::Fail),
                (source_file, ConflictAction::Fail),
            ],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy into inherited ACL directory");

        assert_eq!(
            metadata_get_xattr(
                &destination.join("source-directory"),
                "system.posix_acl_access"
            ),
            None
        );
        assert_eq!(
            metadata_get_xattr(
                &destination.join("source-directory"),
                "system.posix_acl_default"
            ),
            None
        );
        assert_eq!(
            metadata_get_xattr(&destination.join("source.bin"), "system.posix_acl_access"),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn undo_and_redo_preserve_file_metadata() {
        use crate::fs::undo::{Operation, execute_redo, execute_undo};
        use std::os::unix::fs::PermissionsExt;

        let directory = metadata_fixture("undo-redo");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, b"undo redo").expect("write source");
        let acl = metadata_acl(3);
        metadata_set_xattr(&source, "user.dae.tags", b"history");
        metadata_set_xattr(&source, "system.posix_acl_access", &acl);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).expect("source mode");
        let acl = metadata_get_xattr(&source, "system.posix_acl_access").expect("normalized ACL");
        let atime = (1_600_006_000, 444_555_666);
        let mtime = (1_600_006_100, 777_888_999);
        metadata_set_times(&source, atime, mtime);
        let mut journal = Vec::new();
        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut journal,
        )
        .expect("copy file");
        let operation = Operation::Copy {
            sources: vec![path_to_string(&source)],
            destination: path_to_string(&destination),
            created: journal.into_iter().map(|pair| pair.destination).collect(),
            preserve_metadata: true,
        };
        let (_, redo) = execute_undo(operation, &TestProgress::new()).expect("undo copy");
        execute_redo(redo.expect("copy on redo stack"), &TestProgress::new()).expect("redo copy");

        let copied = destination.join("source.bin");
        let metadata = fs::symlink_metadata(&copied).expect("stat redone copy");
        assert_eq!(metadata.mode() & 0o7777, 0o640);
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
        assert_eq!(
            metadata_get_xattr(&copied, "user.dae.tags").as_deref(),
            Some(b"history".as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&copied, "system.posix_acl_access"),
            Some(acl)
        );
        assert_eq!(fs::read(&copied).expect("read redone copy"), b"undo redo");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hardlink_aliases_share_metadata_without_reapplying_it() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = metadata_fixture("hardlink-metadata");
        let source = directory.path().join("source.bin");
        let alias = directory.path().join("alias.bin");
        let first = directory.path().join("first.bin");
        let second = directory.path().join("second.bin");
        fs::write(&source, b"linked").expect("write source");
        fs::hard_link(&source, &alias).expect("link source");
        let acl = metadata_acl(4);
        metadata_set_xattr(&source, "user.dae.tags", b"linked-tags");
        metadata_set_xattr(&source, "system.posix_acl_access", &acl);
        fs::set_permissions(&source, fs::Permissions::from_mode(0o650)).expect("source mode");
        let acl = metadata_get_xattr(&source, "system.posix_acl_access").expect("normalized ACL");
        let atime = (1_600_007_000, 555_666_777);
        let mtime = (1_600_007_100, 888_999_000);
        metadata_set_times(&source, atime, mtime);
        let metadata = fs::symlink_metadata(&source).expect("stat source");
        let context = CopyContext::new();

        copy_file_with_hardlinks(&source, &first, &metadata, &TestProgress::new(), &context)
            .expect("copy primary");
        let attempted = context.metadata_fallbacks.attempted();
        copy_file_with_hardlinks(&alias, &second, &metadata, &TestProgress::new(), &context)
            .expect("link alias");

        assert_eq!(context.metadata_fallbacks.attempted(), attempted);
        assert_eq!(inode(&first), inode(&second));
        let copied = fs::symlink_metadata(&second).expect("stat alias copy");
        assert_eq!(copied.mode() & 0o7777, 0o650);
        assert_eq!((copied.atime(), copied.atime_nsec()), atime);
        assert_eq!((copied.mtime(), copied.mtime_nsec()), mtime);
        assert_eq!(
            metadata_get_xattr(&second, "user.dae.tags").as_deref(),
            Some(b"linked-tags".as_slice())
        );
        assert_eq!(
            metadata_get_xattr(&second, "system.posix_acl_access"),
            Some(acl)
        );
    }

    #[cfg(target_os = "linux")]
    fn metadata_fixture(label: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("dae-metadata-{label}-"))
            .tempdir()
            .expect("create metadata fixture")
    }

    #[cfg(target_os = "linux")]
    fn metadata_set_xattr(path: &Path, name: &str, value: &[u8]) {
        let file = fs::File::open(path).expect("open xattr fixture");
        let name = CString::new(name).expect("xattr name");
        // SAFETY: the name is NUL-terminated and the value is live for the call.
        assert_eq!(
            unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            },
            0,
            "setxattr {name:?}: {}",
            io::Error::last_os_error()
        );
    }

    #[cfg(target_os = "linux")]
    fn metadata_get_xattr(path: &Path, name: &str) -> Option<Vec<u8>> {
        let file = fs::File::open(path).expect("open xattr fixture");
        let name = CString::new(name).expect("xattr name");
        let mut buffer = vec![0_u8; 1024 * 1024];
        // SAFETY: the name is NUL-terminated and the buffer is live and writable.
        let read = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if read < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENODATA) {
                return None;
            }
            panic!("getxattr {name:?}: {error}");
        }
        Some(buffer[..read as usize].to_vec())
    }

    #[cfg(target_os = "linux")]
    fn metadata_set_times(path: &Path, atime: (i64, i64), mtime: (i64, i64)) {
        let file = fs::File::open(path).expect("open timestamp fixture");
        let times = [
            libc::timespec {
                tv_sec: atime.0 as libc::time_t,
                tv_nsec: atime.1 as libc::c_long,
            },
            libc::timespec {
                tv_sec: mtime.0 as libc::time_t,
                tv_nsec: mtime.1 as libc::c_long,
            },
        ];
        // SAFETY: both timestamps are initialized and live for the call.
        assert_eq!(
            unsafe { libc::futimens(file.as_raw_fd(), times.as_ptr()) },
            0,
            "futimens: {}",
            io::Error::last_os_error()
        );
    }

    #[cfg(target_os = "linux")]
    fn metadata_acl(named_user_permission: u16) -> Vec<u8> {
        // Use an ID mapped into this user namespace so the fixture is valid in
        // containers as well as on a normal host.
        let current_uid = u32::try_from(unsafe { libc::getuid() }).expect("uid fits in u32");
        let entries = [
            (0x01_u16, 7_u16, 0xFFFF_FFFF_u32),
            (0x02, named_user_permission, current_uid),
            (0x04, 5, 0xFFFF_FFFF),
            (0x10, 5, 0xFFFF_FFFF),
            (0x20, 1, 0xFFFF_FFFF),
        ];
        let mut blob = Vec::with_capacity(4 + entries.len() * 8);
        blob.extend_from_slice(&2_u32.to_le_bytes());
        for (tag, permission, id) in entries {
            blob.extend_from_slice(&tag.to_le_bytes());
            blob.extend_from_slice(&permission.to_le_bytes());
            blob.extend_from_slice(&id.to_le_bytes());
        }
        blob
    }

    #[cfg(target_os = "linux")]
    fn hardlink_fixture(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "dae-hardlink-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("create hardlink fixture");
        root
    }

    #[cfg(target_os = "linux")]
    fn inode(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(path).expect("stat fixture").ino()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_preserves_hardlinks_across_subdirectories_and_selected_roots() {
        let root = hardlink_fixture("tree");
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(source.join("a")).expect("create source");
        fs::create_dir_all(source.join("b")).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        fs::write(source.join("a/one"), vec![7_u8; 8192]).expect("write source");
        fs::hard_link(source.join("a/one"), source.join("b/two")).expect("link source");
        fs::hard_link(source.join("a/one"), source.join("top")).expect("link source");
        fs::write(source.join("independent"), vec![7_u8; 8192]).expect("write independent");

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        copy_entries_with_progress(
            vec![
                (source.clone(), ConflictAction::Fail),
                (source.join("top"), ConflictAction::Fail),
            ],
            destination.clone(),
            &progress,
            &mut journal,
        )
        .expect("copy hardlink tree");
        assert_eq!(journal.len(), 2);
        let copied = destination.join("source");
        assert_eq!(inode(&copied.join("a/one")), inode(&copied.join("b/two")));
        assert_eq!(inode(&copied.join("a/one")), inode(&copied.join("top")));
        assert_eq!(
            inode(&copied.join("a/one")),
            inode(&destination.join("top"))
        );
        assert_ne!(
            inode(&copied.join("a/one")),
            inode(&copied.join("independent"))
        );
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_waiting_hardlink_copy_observes_cancellation_without_a_partial_target() {
        use std::os::unix::fs::MetadataExt;
        use std::sync::mpsc;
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
                Some(&self.control)
            }
        }

        let root = hardlink_fixture("wait");
        let source = root.join("one");
        let destination = root.join("two");
        fs::write(&source, "content").expect("write source");
        fs::hard_link(&source, root.join("alias")).expect("link source");
        let metadata = fs::symlink_metadata(&source).expect("stat source");
        // Hold the real per-inode slot, cancel while the worker is queued on
        // it, then release. No bytes may be written before the gate.
        let context = CopyContext::new();
        let slot = context.inode_lock((metadata.dev(), metadata.ino()));
        let held = slot.lock().expect("hold inode lock");
        let control = Arc::new(TransferControl::new(None));
        let progress = Controlled {
            inner: TestProgress::new(),
            control: Arc::clone(&control),
        };
        let (started, waiting) = mpsc::channel();
        let worker = {
            let source = source.clone();
            let destination = destination.clone();
            std::thread::spawn(move || {
                started.send(()).expect("signal start");
                copy_file_with_hardlinks(&source, &destination, &metadata, &progress, &context)
            })
        };
        waiting.recv().expect("worker started");
        std::thread::sleep(Duration::from_millis(30));
        control.cancel();
        drop(held);
        assert!(matches!(
            worker.join().expect("worker"),
            Err(FileSystemError::Cancelled(_))
        ));
        assert!(!destination.exists());

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_hardlink_primary_falls_back_to_an_independent_copy() {
        let root = hardlink_fixture("fallback");
        let source = root.join("one");
        let first = root.join("first");
        let second = root.join("second");
        fs::write(&source, "content").expect("write source");
        fs::hard_link(&source, root.join("alias")).expect("link source");
        let metadata = fs::symlink_metadata(&source).expect("stat source");
        let context = CopyContext::new();
        copy_file_with_hardlinks(&source, &first, &metadata, &TestProgress::new(), &context)
            .expect("copy first name");
        fs::remove_file(&first).expect("remove primary");
        copy_file_with_hardlinks(&source, &second, &metadata, &TestProgress::new(), &context)
            .expect("copy fallback name");
        assert_eq!(
            context
                .hardlink_fallbacks
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(
            fs::read_to_string(&second).expect("read fallback"),
            "content"
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_template_copy_preserves_hardlinks() {
        let root = hardlink_fixture("template");
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source).expect("create source");
        fs::write(source.join("one"), "content").expect("write source");
        fs::hard_link(source.join("one"), source.join("two")).expect("link source");
        copy_entry_unreported(&source, &destination).expect("copy template");
        assert_eq!(
            inode(&destination.join("one")),
            inode(&destination.join("two"))
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_merge_keeps_existing_hardlinks_and_copies_new_names_independently() {
        let root = hardlink_fixture("merge");
        let source = root.join("source");
        let destination = root.join("destination/source");
        fs::create_dir_all(&source).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        fs::write(source.join("one"), "linked content").expect("write source");
        fs::hard_link(source.join("one"), source.join("two")).expect("link source");
        fs::write(destination.join("one"), "user content").expect("write existing");
        fs::hard_link(destination.join("one"), destination.join("existing-alias"))
            .expect("link existing");
        let existing = inode(&destination.join("one"));

        copy_entries_with_progress(
            vec![(source, ConflictAction::Merge)],
            root.join("destination"),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("merge hardlink tree");

        assert_eq!(inode(&destination.join("one")), existing);
        assert_eq!(inode(&destination.join("existing-alias")), existing);
        assert_ne!(inode(&destination.join("two")), existing);
        assert_eq!(
            fs::read_to_string(destination.join("two")).expect("read merged file"),
            "linked content"
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn undo_and_redo_rebuild_the_hardlink_relationship() {
        use crate::fs::undo::{Operation, execute_redo, execute_undo};

        let root = hardlink_fixture("undo");
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(&source).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        fs::write(source.join("one"), "content").expect("write source");
        fs::hard_link(source.join("one"), source.join("two")).expect("link source");

        let mut journal = Vec::new();
        copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut journal,
        )
        .expect("copy tree");
        let operation = Operation::Copy {
            sources: vec![path_to_string(&source)],
            destination: path_to_string(&destination),
            created: journal
                .iter()
                .map(|pair| pair.destination.clone())
                .collect(),
            preserve_metadata: true,
        };
        let (_, redo) = execute_undo(operation.clone(), &TestProgress::new()).expect("undo copy");
        assert!(!destination.join("source").exists());
        execute_redo(redo.expect("copy on redo stack"), &TestProgress::new()).expect("redo copy");
        assert_eq!(
            inode(&destination.join("source/one")),
            inode(&destination.join("source/two"))
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_cross_device_move_copy_does_not_link_then_delete_the_source() {
        let root = hardlink_fixture("cross-device");
        let source = root.join("source");
        let destination = Path::new("/dev/shm").join(root.file_name().expect("fixture name"));
        fs::create_dir_all(&source).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        fs::write(source.join("one"), "cross device").expect("write source");
        fs::hard_link(source.join("one"), source.join("two")).expect("link source");
        use std::os::unix::fs::MetadataExt;
        if fs::metadata(&source).expect("stat source").dev()
            == fs::metadata(&destination).expect("stat destination").dev()
        {
            fs::remove_dir_all(root).expect("remove fixture");
            fs::remove_dir_all(destination).expect("remove fixture");
            return;
        }

        move_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("move tree");
        let copied = destination.join("source");
        assert!(!source.exists());
        assert_eq!(
            fs::read_to_string(copied.join("one")).expect("read moved file"),
            "cross device"
        );
        assert_eq!(
            fs::read_to_string(copied.join("two")).expect("read moved alias"),
            "cross device"
        );

        fs::remove_dir_all(root).expect("remove fixture");
        fs::remove_dir_all(destination).expect("remove cross-device fixture");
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
    fn reflink_capability_answers_from_actual_clone_attempts_only() {
        use crate::fs::mount_info::Capability;

        const UNSUPPORTED_DEV: u64 = u64::MAX - 1;
        const SUPPORTED_DEV: u64 = u64::MAX - 2;
        const BOTH_DEV: u64 = u64::MAX - 3;

        assert_eq!(
            reflink_capability_for_pair(UNSUPPORTED_DEV, UNSUPPORTED_DEV),
            Capability::Unknown,
            "never probed is unknown, not unsupported"
        );
        clone_cache()
            .lock()
            .unwrap()
            .insert((UNSUPPORTED_DEV, UNSUPPORTED_DEV));
        assert_eq!(
            reflink_capability_for_pair(UNSUPPORTED_DEV, UNSUPPORTED_DEV),
            Capability::Unsupported
        );

        clone_success_cache()
            .lock()
            .unwrap()
            .insert((SUPPORTED_DEV, SUPPORTED_DEV));
        clone_cache().lock().unwrap().insert((BOTH_DEV, BOTH_DEV));
        clone_success_cache()
            .lock()
            .unwrap()
            .insert((BOTH_DEV, BOTH_DEV));
        assert_eq!(
            reflink_capability_for_pair(SUPPORTED_DEV, SUPPORTED_DEV),
            Capability::Supported
        );
        assert_eq!(
            reflink_capability_for_pair(BOTH_DEV, BOTH_DEV),
            Capability::Supported,
            "a pair that cloned once can clone; success wins"
        );
        assert_eq!(
            reflink_capability_for_pair(SUPPORTED_DEV, UNSUPPORTED_DEV),
            Capability::Unknown,
            "capability is per device pair, not per device"
        );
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_reflink_clone_preserves_sparse_extents_when_supported() {
        use std::io::Seek;
        use std::os::unix::fs::MetadataExt;

        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-reflink-sparse-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let source = directory.path().join("source.img");
        let probe = directory.path().join("probe.img");
        let destination = directory.path().join("destination.img");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        file.seek(std::io::SeekFrom::Start(1024 * 1024))
            .expect("seek past head hole");
        file.write_all(&vec![0x6d; 4096]).expect("write data");
        file.set_len(8 * 1024 * 1024).expect("tail hole");
        drop(file);
        if !try_clone_file(&source, &probe) {
            eprintln!("filesystem does not support FICLONE; skipping");
            return;
        }
        let metadata = fs::metadata(&source).expect("source metadata");
        copy_file_fast(&source, &destination, &metadata, &TestProgress::new())
            .expect("reflink sparse copy");
        assert_eq!(
            fs::read(&destination).expect("read clone"),
            fs::read(&source).expect("read source")
        );
        let copied = fs::metadata(&destination).expect("clone metadata");
        assert_eq!(copied.len(), metadata.len());
        assert_eq!(copied.blocks(), metadata.blocks());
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_fully_sparse_copy_keeps_its_length_without_allocating_blocks() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let size = 8 * 1024 * 1024 * 1024;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source")
            .set_len(size)
            .expect("extend sparse source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();
        progress.start(size);

        copy_file_fast(&source, &destination, &metadata, &progress).expect("sparse copy");

        let copied = fs::metadata(&destination).expect("copy metadata");
        assert_eq!(copied.len(), size);
        assert_eq!(
            copied.blocks() * 512,
            0,
            "a fully sparse copy allocates blocks"
        );
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), size);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sparse_copy_preserves_real_zero_extents_and_all_hole_positions() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let block = 4096;
        let size = (block * 64 + 123) as u64;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        use std::io::Seek;

        // Real zero-filled data at the start, then head/middle/tail holes.
        file.write_all(&vec![0; block]).expect("write real zeros");
        file.seek(std::io::SeekFrom::Start(block as u64 * 8))
            .expect("seek to middle extent");
        file.write_all(&vec![0x5a; block])
            .expect("write middle extent");
        file.seek(std::io::SeekFrom::Start(block as u64 * 32))
            .expect("seek to later extent");
        file.write_all(&vec![0xa5; block])
            .expect("write later extent");
        file.set_len(size).expect("extend with a tail hole");
        drop(file);
        let expected = fs::read(&source).expect("read sparse source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();
        progress.start(size);

        copy_file_fast(&source, &destination, &metadata, &progress).expect("sparse copy");

        assert_eq!(fs::read(&destination).expect("read copy"), expected);
        let copied = fs::metadata(&destination).expect("copy metadata");
        assert_eq!(copied.len(), size);
        assert!(
            copied.blocks() * 512 <= metadata.blocks() * 512 + 3 * block as u64,
            "copy allocated {} bytes for {} source bytes",
            copied.blocks() * 512,
            metadata.blocks() * 512
        );
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), size);
    }

    #[cfg(target_os = "linux")]
    struct ResetSparseHooks;

    #[cfg(target_os = "linux")]
    impl Drop for ResetSparseHooks {
        fn drop(&mut self) {
            super::FORCE_COPY_RANGE.with(|force| force.set(false));
            super::FORCE_UNSUPPORTED_SEEK.with(|force| force.set(false));
            super::FORCE_READ_WRITE.with(|force| force.set(false));
            super::FORCE_HOLE_ENXIO.with(|force| force.set(false));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sparse_extent_probing_handles_end_of_data_and_unsupported_filesystems() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source")
            .set_len(1024 * 1024)
            .expect("extend sparse source");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&source)
            .expect("open source");

        match super::data_ranges(&file, 1024 * 1024).expect("probe extents") {
            Some(ranges) => assert!(ranges.is_empty(), "all-hole file has no data ranges"),
            None => eprintln!("filesystem does not support sparse seeking; skipping ENXIO check"),
        }

        let _reset = ResetSparseHooks;
        super::FORCE_UNSUPPORTED_SEEK.with(|force| force.set(true));
        assert!(
            super::data_ranges(&file, 1024 * 1024)
                .expect("probe with test hook")
                .is_none()
        );

        super::FORCE_UNSUPPORTED_SEEK.with(|force| force.set(false));
        super::FORCE_HOLE_ENXIO.with(|force| force.set(true));
        use std::os::unix::fs::FileExt;
        file.write_at(&[0x4b; 4096], 0).expect("write real data");
        assert_eq!(
            super::data_ranges(&file, 1024 * 1024).expect("probe with hole ENXIO"),
            Some(vec![(0, 1024 * 1024)]),
            "SEEK_HOLE ENXIO treats the remainder as data"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unsupported_sparse_probe_and_read_write_fallback_preserve_content() {
        let _reset = ResetSparseHooks;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));
        super::FORCE_UNSUPPORTED_SEEK.with(|force| force.set(true));
        super::FORCE_READ_WRITE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let bytes: Vec<u8> = (0..1024 * 1024 + 17)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        file.write_all(&bytes).expect("write data extent");
        file.set_len(2 * 1024 * 1024).expect("tail hole");
        drop(file);
        let mut expected = bytes;
        expected.resize(2 * 1024 * 1024, 0);
        let metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();
        progress.start(expected.len() as u64);

        copy_file_fast(&source, &destination, &metadata, &progress).expect("read/write fallback");

        assert_eq!(fs::read(&destination).expect("read copy"), expected);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            expected.len() as u64
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_throttled_sparse_copy_preserves_holes_length_and_progress() {
        use std::io::Seek;
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let block = 4096;
        let size = (block * 64 + 123) as u64;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        file.seek(std::io::SeekFrom::Start(block as u64 * 4))
            .expect("seek past head hole");
        file.write_all(&vec![0x7b; block]).expect("write data");
        file.set_len(size).expect("extend with tail hole");
        drop(file);
        let expected = fs::read(&source).expect("read sparse source");
        let source_metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();
        progress.start(size);

        copy_file_throttled(
            &source,
            &destination,
            &TransferControl::new(None),
            &progress,
            0,
        )
        .expect("throttled sparse copy");

        assert_eq!(fs::read(&destination).expect("read copy"), expected);
        let copied = fs::metadata(&destination).expect("copy metadata");
        assert_eq!(copied.len(), size);
        assert!(
            copied.blocks() * 512 <= source_metadata.blocks() * 512 + block as u64,
            "copy allocated {} bytes for {} source bytes",
            copied.blocks() * 512,
            source_metadata.blocks() * 512
        );
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), size);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_cancelled_sparse_copy_can_resume_without_filling_holes() {
        use std::io::Seek;
        use std::os::unix::fs::MetadataExt;

        struct CancellingProgress {
            inner: TestProgress,
            control: std::sync::Arc<TransferControl>,
        }
        impl FileOperationProgressReporterTrait for CancellingProgress {
            fn start(&self, total: u64) {
                self.inner.start(total);
            }
            fn begin_entry(&self, path: &Path) {
                self.inner.begin_entry(path);
            }
            fn advance_by(&self, units: u64, path: &Path) {
                self.inner.advance_by(units, path);
                if units == THROTTLED_CHUNK_BYTES as u64 {
                    self.control.cancel();
                }
            }
            fn finish(&self) {
                self.inner.finish();
            }
            fn control(&self) -> Option<&TransferControl> {
                Some(&self.control)
            }
        }

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        file.seek(std::io::SeekFrom::Start(1024 * 1024))
            .expect("seek past head hole");
        file.write_all(&vec![0x3c; 1024 * 1024])
            .expect("write data");
        file.set_len(4 * 1024 * 1024 + 17).expect("tail hole");
        drop(file);
        let expected = fs::read(&source).expect("read source");
        let control = std::sync::Arc::new(TransferControl::new(None));
        let progress = CancellingProgress {
            inner: TestProgress::new(),
            control: control.clone(),
        };
        let error = copy_file_throttled(&source, &destination, &control, &progress, 0)
            .expect_err("first chunk cancels the copy");
        assert!(matches!(error, FileSystemError::Cancelled(_)));
        let resumed_at = fs::metadata(&destination).expect("partial metadata").len();
        assert!(resumed_at > 0 && resumed_at < expected.len() as u64);

        let progress = TestProgress::new();
        copy_file_throttled(
            &source,
            &destination,
            &TransferControl::new(None),
            &progress,
            resumed_at,
        )
        .expect("resume sparse copy");

        assert_eq!(fs::read(&destination).expect("read resumed copy"), expected);
        let copied = fs::metadata(&destination).expect("copy metadata");
        let source_metadata = fs::metadata(&source).expect("source metadata");
        assert!(copied.blocks() * 512 <= source_metadata.blocks() * 512 + 4096);
    }

    #[cfg(target_os = "linux")]
    struct MutatingProgress {
        completed: AtomicU64,
        mutated: AtomicBool,
        mutate: Box<dyn Fn() + Send + Sync>,
    }

    #[cfg(target_os = "linux")]
    impl MutatingProgress {
        fn new(mutate: impl Fn() + Send + Sync + 'static) -> Self {
            Self {
                completed: AtomicU64::new(0),
                mutated: AtomicBool::new(false),
                mutate: Box::new(mutate),
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl FileOperationProgressReporterTrait for MutatingProgress {
        fn start(&self, _total: u64) {}

        fn begin_entry(&self, _path: &Path) {}

        fn advance_by(&self, units: u64, _path: &Path) {
            self.completed.fetch_add(units, AtomicOrdering::Relaxed);
            if !self.mutated.swap(true, AtomicOrdering::Relaxed) {
                (self.mutate)();
            }
        }

        fn finish(&self) {}
    }

    #[cfg(target_os = "linux")]
    fn assert_source_changed(error: FileSystemError) {
        match error {
            FileSystemError::Io(message) => assert!(
                message.starts_with("fs.copy_source_changed:"),
                "expected a source-changed error, got {message}"
            ),
            other => panic!("expected a source-changed error, got {other:?}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_source_truncated_during_copy_is_not_reported_as_complete() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }
        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let bytes = vec![0xa5; 5 * 1024 * 1024 + 17];
        fs::write(&source, &bytes).expect("write source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            fs::OpenOptions::new()
                .write(true)
                .open(&mutation_source)
                .expect("open source for truncation")
                .set_len(0)
                .expect("truncate source after its first copied chunk");
        });

        let error = copy_file_fast(&source, &destination, &metadata, &progress)
            .expect_err("a truncated source must not report a complete copy");
        assert_source_changed(error);
        assert!(
            progress.completed.load(AtomicOrdering::Relaxed) < bytes.len() as u64,
            "the failed copy must not fill in bytes that were never copied"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_source_replaced_during_copy_is_not_reported_as_complete() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }
        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let replacement = directory.path().join("replacement.bin");
        let destination = directory.path().join("destination.bin");
        let bytes = vec![0x11; 5 * 1024 * 1024 + 17];
        fs::write(&source, &bytes).expect("write source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            fs::write(&replacement, vec![0x22; 1024]).expect("write replacement");
            fs::rename(&replacement, &mutation_source).expect("replace source path");
        });

        let error = copy_file_fast(&source, &destination, &metadata, &progress)
            .expect_err("a replaced source must not report a complete copy");
        assert_source_changed(error);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_changed_source_failure_keeps_the_partial_copy_undoable() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }
        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination_dir = directory.path().join("destination");
        fs::create_dir(&destination_dir).expect("create destination directory");
        fs::write(&source, vec![0x66; 5 * 1024 * 1024 + 17]).expect("write source");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            fs::OpenOptions::new()
                .write(true)
                .open(&mutation_source)
                .expect("open source for truncation")
                .set_len(0)
                .expect("truncate source");
        });
        let mut journal = Vec::new();

        let error = copy_entries_with_progress(
            vec![(source.clone(), ConflictAction::Fail)],
            destination_dir.clone(),
            &progress,
            &mut journal,
        )
        .expect_err("a changed source must fail the transfer");
        assert_source_changed(error);
        assert_eq!(
            journal.len(),
            1,
            "the partial top-level copy stays undoable"
        );
        assert_eq!(journal[0].source, path_to_string(&source));
        assert!(Path::new(&journal[0].destination).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_same_size_source_rewrite_is_not_reported_as_complete() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }
        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let bytes = vec![0x44; 5 * 1024 * 1024 + 17];
        fs::write(&source, &bytes).expect("write source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .open(&mutation_source)
                .expect("open source for rewrite");
            file.write_all(&[0x55])
                .expect("rewrite one byte without changing the length");
            file.flush().expect("flush the rewritten byte");
        });

        let error = copy_file_fast(&source, &destination, &metadata, &progress)
            .expect_err("a rewritten source must not report a complete copy");
        assert_source_changed(error);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sparse_source_truncated_during_copy_is_not_reported_as_complete() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                super::FORCE_COPY_RANGE.with(|force| force.set(false));
            }
        }
        // A reflink can finish before the first progress callback; force the
        // chunked path so the mutation is guaranteed to happen mid-copy.
        let _reset = Reset;
        super::FORCE_COPY_RANGE.with(|force| force.set(true));

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        use std::io::Seek;
        file.seek(std::io::SeekFrom::Start(1024 * 1024))
            .expect("seek past head hole");
        file.write_all(&vec![0x19; 2 * 1024 * 1024])
            .expect("write data");
        file.set_len(8 * 1024 * 1024).expect("tail hole");
        drop(file);
        let metadata = fs::metadata(&source).expect("source metadata");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            fs::OpenOptions::new()
                .write(true)
                .open(&mutation_source)
                .expect("open sparse source")
                .set_len(0)
                .expect("truncate sparse source");
        });

        let error = copy_file_fast(&source, &destination, &metadata, &progress)
            .expect_err("a truncated sparse source must fail");
        assert_source_changed(error);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_source_appended_during_throttled_copy_is_not_reported_as_complete() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        fs::write(&source, vec![0x33; 1024 * 1024]).expect("write source");
        let mutation_source = source.clone();
        let progress = MutatingProgress::new(move || {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&mutation_source)
                .expect("open source for append")
                .write_all(b"appended")
                .expect("append after the first copied chunk");
        });

        let error = copy_file_throttled(
            &source,
            &destination,
            &TransferControl::new(None),
            &progress,
            0,
        )
        .expect_err("an appended source must not report a complete copy");
        assert_source_changed(error);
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

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "copies metadata fixtures and prints timings and field-match counts"]
    fn reports_metadata_copy_costs() {
        use std::io::Write;
        use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
        use std::time::Instant;

        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-metadata-bench-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let set_xattr = |path: &Path, name: &str, value: &[u8]| {
            let file = fs::File::open(path).expect("open benchmark xattr");
            let name = CString::new(name).expect("benchmark xattr name");
            assert_eq!(
                unsafe {
                    libc::fsetxattr(
                        file.as_raw_fd(),
                        name.as_ptr(),
                        value.as_ptr().cast(),
                        value.len(),
                        0,
                    )
                },
                0,
                "set benchmark xattr: {}",
                io::Error::last_os_error()
            );
        };
        let get_xattr = |path: &Path, name: &str| -> Option<Vec<u8>> {
            let file = fs::File::open(path).expect("open benchmark xattr");
            let name = CString::new(name).expect("benchmark xattr name");
            let mut buffer = vec![0_u8; 1024 * 1024];
            let read = unsafe {
                libc::fgetxattr(
                    file.as_raw_fd(),
                    name.as_ptr(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if read < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ENODATA) {
                    return None;
                }
                panic!("read benchmark xattr: {error}");
            }
            Some(buffer[..read as usize].to_vec())
        };
        let set_times = |path: &Path, atime: (i64, i64), mtime: (i64, i64)| {
            let file = fs::File::open(path).expect("open benchmark timestamp");
            let times = [
                libc::timespec {
                    tv_sec: atime.0 as libc::time_t,
                    tv_nsec: atime.1 as libc::c_long,
                },
                libc::timespec {
                    tv_sec: mtime.0 as libc::time_t,
                    tv_nsec: mtime.1 as libc::c_long,
                },
            ];
            assert_eq!(
                unsafe { libc::futimens(file.as_raw_fd(), times.as_ptr()) },
                0,
                "set benchmark timestamp: {}",
                io::Error::last_os_error()
            );
        };
        let source_root = directory.path().join("sources");
        let destination_root = directory.path().join("destination");
        fs::create_dir(&source_root).expect("create source root");
        fs::create_dir(&destination_root).expect("create destination root");
        let small_source = source_root.join("small-source");
        fs::create_dir(&small_source).expect("create small source");
        let small_atime = (1_600_010_000_i64, 111_222_333_i64);
        let small_mtime = (1_600_010_100, 444_555_666);
        for index in 0..10_000 {
            let path = small_source.join(format!("f{index:05}.bin"));
            fs::write(&path, vec![0x5a_u8; 4096]).expect("write small source");
            set_xattr(&path, "user.dae.tags", b"benchmark");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("small mode");
            set_times(&path, small_atime, small_mtime);
        }
        let started = Instant::now();
        copy_entries_with_progress(
            vec![(small_source.clone(), ConflictAction::Fail)],
            destination_root.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy 10,000 small files");
        let small_elapsed = started.elapsed();
        let small_copy = destination_root.join("small-source");
        let mut small_matches = 0;
        let mut small_fields = 0;
        for index in 0..10_000 {
            let path = small_copy.join(format!("f{index:05}.bin"));
            let metadata = fs::symlink_metadata(&path).expect("stat small copy");
            small_fields += 4;
            small_matches += u64::from(metadata.mode() & 0o7777 == 0o640);
            small_matches += u64::from((metadata.atime(), metadata.atime_nsec()) == small_atime);
            small_matches += u64::from((metadata.mtime(), metadata.mtime_nsec()) == small_mtime);
            small_matches += u64::from(
                get_xattr(&path, "user.dae.tags").as_deref() == Some(b"benchmark".as_slice()),
            );
        }
        assert_eq!(
            small_matches, small_fields,
            "small-file metadata must all match"
        );
        assert_eq!(
            fs::read(small_copy.join("f00000.bin")).expect("read small copy"),
            vec![0x5a_u8; 4096]
        );
        println!(
            "metadata_copy elapsed_ms={:.3} case=small_10k files=10000 metadata_matches={small_matches}/{small_fields} data_ok=true",
            small_elapsed.as_secs_f64() * 1000.0
        );

        let dense_source = source_root.join("dense.bin");
        let dense_size = 1024_u64 * 1024 * 1024;
        let mut dense = fs::File::create(&dense_source).expect("create dense source");
        let block = vec![0xa5_u8; 1024 * 1024];
        for _ in 0..1024 {
            dense.write_all(&block).expect("write dense source");
        }
        dense.flush().expect("flush dense source");
        drop(dense);
        let started = Instant::now();
        copy_entries_with_progress(
            vec![(dense_source.clone(), ConflictAction::Fail)],
            destination_root.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy 1 GiB dense file");
        let dense_elapsed = started.elapsed();
        let dense_copy = destination_root.join("dense.bin");
        assert_eq!(
            fs::metadata(&dense_copy).expect("stat dense copy").len(),
            dense_size
        );
        let dense_file = fs::File::open(&dense_copy).expect("open dense copy");
        let mut sample = [0_u8; 4096];
        dense_file.read_at(&mut sample, 0).expect("read dense head");
        assert_eq!(sample, [0xa5; 4096]);
        let tail_offset = dense_size - sample.len() as u64;
        dense_file
            .read_at(&mut sample, tail_offset)
            .expect("read dense tail");
        assert_eq!(sample, [0xa5; 4096]);
        println!(
            "metadata_copy elapsed_ms={:.3} case=dense_1g size={dense_size} data_ok=true",
            dense_elapsed.as_secs_f64() * 1000.0
        );

        let metadata_source = source_root.join("metadata.bin");
        fs::write(&metadata_source, vec![0x3c_u8; 4096]).expect("write metadata source");
        let binary = vec![0_u8, 1, 2, 0, 255, 0, 128];
        let large: Vec<u8> = (0..(3 * 1024 + 137))
            .map(|index| ((index * 37 + 11) % 251) as u8)
            .collect();
        set_xattr(&metadata_source, "user.dae.tags", b"metadata-bench");
        set_xattr(&metadata_source, "user.binary", &binary);
        set_xattr(&metadata_source, "user.large", &large);
        set_xattr(
            &metadata_source,
            "system.posix_acl_access",
            &metadata_acl(5),
        );
        fs::set_permissions(&metadata_source, fs::Permissions::from_mode(0o6750))
            .expect("metadata mode");
        // chmod normalizes the ACL's user/group/mask entries; compare the
        // bytes the kernel actually stored, not the pre-chmod fixture.
        let acl = get_xattr(&metadata_source, "system.posix_acl_access").expect("source ACL");
        let metadata_atime = (1_600_011_000_i64, 222_333_444_i64);
        let metadata_mtime = (1_600_011_100, 555_666_777);
        set_times(&metadata_source, metadata_atime, metadata_mtime);
        let started = Instant::now();
        copy_entries_with_progress(
            vec![(metadata_source.clone(), ConflictAction::Fail)],
            destination_root.clone(),
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy metadata file");
        let metadata_elapsed = started.elapsed();
        let metadata_copy = destination_root.join("metadata.bin");
        let copied = fs::symlink_metadata(&metadata_copy).expect("stat metadata copy");
        let checks = [
            copied.mode() & 0o7777 == 0o6750,
            (copied.atime(), copied.atime_nsec()) == metadata_atime,
            (copied.mtime(), copied.mtime_nsec()) == metadata_mtime,
            get_xattr(&metadata_copy, "user.dae.tags").as_deref()
                == Some(b"metadata-bench".as_slice()),
            get_xattr(&metadata_copy, "user.binary").as_deref() == Some(binary.as_slice()),
            get_xattr(&metadata_copy, "user.large").as_deref() == Some(large.as_slice()),
            get_xattr(&metadata_copy, "system.posix_acl_access").as_deref() == Some(acl.as_slice()),
        ];
        let metadata_matches = checks.iter().filter(|matched| **matched).count();
        assert_eq!(
            metadata_matches,
            checks.len(),
            "metadata fields must all match"
        );
        assert_eq!(
            fs::read(&metadata_copy).expect("read metadata copy"),
            vec![0x3c_u8; 4096]
        );
        println!(
            "metadata_copy elapsed_ms={:.3} case=xattr_acl metadata_matches={metadata_matches}/{} data_ok=true",
            metadata_elapsed.as_secs_f64() * 1000.0,
            checks.len()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "runs same-binary metadata on/off A/B rounds and reports median/p95"]
    fn reports_metadata_copy_ab_costs() {
        use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
        use std::time::Instant;

        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-metadata-ab-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let rounds = std::env::var("DAE_METADATA_AB_ROUNDS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value >= 5)
            .unwrap_or(11);
        let source_root = directory.path().join("sources");
        let destination_root = directory.path().join("destination");
        fs::create_dir(&source_root).expect("create source root");
        fs::create_dir(&destination_root).expect("create destination root");
        let percentile = |values: &[f64], percent: f64| -> f64 {
            let mut sorted = values.to_vec();
            sorted.sort_by(f64::total_cmp);
            let index = ((sorted.len() as f64 * percent).ceil() as usize).saturating_sub(1);
            sorted[index.min(sorted.len() - 1)]
        };
        let median = |values: &[f64]| {
            let mut sorted = values.to_vec();
            sorted.sort_by(f64::total_cmp);
            if sorted.len().is_multiple_of(2) {
                (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
            } else {
                sorted[sorted.len() / 2]
            }
        };
        let copy = |source: &Path, preserve_metadata: bool| -> f64 {
            let mut context = CopyContext::new();
            context.preserve_metadata = preserve_metadata;
            let started = Instant::now();
            copy_entries_with_context(
                vec![(source.to_path_buf(), ConflictAction::Fail)],
                destination_root.clone(),
                &TestProgress::new(),
                &mut Vec::new(),
                context,
            )
            .expect("A/B copy");
            started.elapsed().as_secs_f64() * 1000.0
        };
        let report = |case: &str, off: &[f64], on: &[f64], details: &str| {
            let off_median = median(off);
            let on_median = median(on);
            let off_p95 = percentile(off, 0.95);
            let on_p95 = percentile(on, 0.95);
            println!(
                "metadata_ab case={case} rounds={} off_median_ms={off_median:.3} off_p95_ms={off_p95:.3} on_median_ms={on_median:.3} on_p95_ms={on_p95:.3} median_change_pct={:.1} p95_change_pct={:.1} {details}",
                off.len(),
                (on_median - off_median) / off_median * 100.0,
                (on_p95 - off_p95) / off_p95 * 100.0,
            );
        };

        let small_source = source_root.join("small-source");
        fs::create_dir(&small_source).expect("create small source");
        let small_atime = (1_600_010_000_i64, 111_222_333_i64);
        let small_mtime = (1_600_010_100, 444_555_666);
        for index in 0..10_000 {
            let path = small_source.join(format!("f{index:05}.bin"));
            fs::write(&path, vec![0x5a_u8; 4096]).expect("write small source");
            metadata_set_xattr(&path, "user.dae.tags", b"benchmark");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("small mode");
            metadata_set_times(&path, small_atime, small_mtime);
        }
        let mut small_off = Vec::new();
        let mut small_on = Vec::new();
        for round in 0..rounds {
            let mut order = [false, true];
            if round % 2 == 1 {
                order.reverse();
            }
            for preserve_metadata in order {
                let copied = destination_root.join("small-source");
                if copied.exists() {
                    fs::remove_dir_all(&copied).expect("remove previous small copy");
                }
                let elapsed = copy(&small_source, preserve_metadata);
                assert_eq!(
                    fs::read(copied.join("f00000.bin")).expect("read small copy"),
                    vec![0x5a_u8; 4096]
                );
                if preserve_metadata {
                    small_on.push(elapsed);
                } else {
                    small_off.push(elapsed);
                }
            }
        }
        let small_copy = destination_root.join("small-source");
        let mut small_matches = 0;
        for index in 0..10_000 {
            let path = small_copy.join(format!("f{index:05}.bin"));
            let metadata = fs::symlink_metadata(&path).expect("stat small copy");
            small_matches += u64::from(metadata.mode() & 0o7777 == 0o640);
            small_matches += u64::from((metadata.atime(), metadata.atime_nsec()) == small_atime);
            small_matches += u64::from((metadata.mtime(), metadata.mtime_nsec()) == small_mtime);
            small_matches += u64::from(
                metadata_get_xattr(&path, "user.dae.tags").as_deref()
                    == Some(b"benchmark".as_slice()),
            );
        }
        assert_eq!(small_matches, 40_000, "small-file metadata must all match");
        report(
            "small_10k",
            &small_off,
            &small_on,
            "files=10000 on_metadata_matches=40000/40000 data_ok=true",
        );
        fs::remove_dir_all(&small_copy).expect("remove small copy");

        let dense_source = source_root.join("dense.bin");
        let dense_size = 1024_u64 * 1024 * 1024;
        let mut dense = fs::File::create(&dense_source).expect("create dense source");
        let block = vec![0xa5_u8; 1024 * 1024];
        for _ in 0..1024 {
            std::io::Write::write_all(&mut dense, &block).expect("write dense source");
        }
        dense.flush().expect("flush dense source");
        drop(dense);
        let mut dense_off = Vec::new();
        let mut dense_on = Vec::new();
        for round in 0..rounds {
            let mut order = [false, true];
            if round % 2 == 1 {
                order.reverse();
            }
            for preserve_metadata in order {
                let copied = destination_root.join("dense.bin");
                if copied.exists() {
                    fs::remove_file(&copied).expect("remove previous dense copy");
                }
                let elapsed = copy(&dense_source, preserve_metadata);
                assert_eq!(
                    fs::metadata(&copied).expect("stat dense copy").len(),
                    dense_size
                );
                if preserve_metadata {
                    dense_on.push(elapsed);
                } else {
                    dense_off.push(elapsed);
                }
            }
        }
        let dense_copy = destination_root.join("dense.bin");
        let dense_file = fs::File::open(&dense_copy).expect("open dense copy");
        let mut sample = [0_u8; 4096];
        dense_file.read_at(&mut sample, 0).expect("read dense head");
        assert_eq!(sample, [0xa5; 4096]);
        let tail_offset = dense_size - sample.len() as u64;
        dense_file
            .read_at(&mut sample, tail_offset)
            .expect("read dense tail");
        assert_eq!(sample, [0xa5; 4096]);
        report(
            "dense_1g",
            &dense_off,
            &dense_on,
            "size=1073741824 data_ok=true",
        );
        fs::remove_file(&dense_copy).expect("remove dense copy");

        let metadata_source = source_root.join("metadata.bin");
        fs::write(&metadata_source, vec![0x3c_u8; 4096]).expect("write metadata source");
        let binary = vec![0_u8, 1, 2, 0, 255, 0, 128];
        let large: Vec<u8> = (0..(3 * 1024 + 137))
            .map(|index| ((index * 37 + 11) % 251) as u8)
            .collect();
        metadata_set_xattr(&metadata_source, "user.dae.tags", b"metadata-bench");
        metadata_set_xattr(&metadata_source, "user.binary", &binary);
        metadata_set_xattr(&metadata_source, "user.large", &large);
        metadata_set_xattr(
            &metadata_source,
            "system.posix_acl_access",
            &metadata_acl(5),
        );
        fs::set_permissions(&metadata_source, fs::Permissions::from_mode(0o6750))
            .expect("metadata mode");
        let acl = metadata_get_xattr(&metadata_source, "system.posix_acl_access").expect("ACL");
        let metadata_atime = (1_600_011_000_i64, 222_333_444_i64);
        let metadata_mtime = (1_600_011_100, 555_666_777);
        metadata_set_times(&metadata_source, metadata_atime, metadata_mtime);
        let mut metadata_off = Vec::new();
        let mut metadata_on = Vec::new();
        for round in 0..rounds {
            let mut order = [false, true];
            if round % 2 == 1 {
                order.reverse();
            }
            for preserve_metadata in order {
                let copied = destination_root.join("metadata.bin");
                if copied.exists() {
                    fs::remove_file(&copied).expect("remove previous metadata copy");
                }
                let elapsed = copy(&metadata_source, preserve_metadata);
                assert_eq!(
                    fs::read(&copied).expect("read metadata copy"),
                    vec![0x3c_u8; 4096]
                );
                if preserve_metadata {
                    let stat = fs::symlink_metadata(&copied).expect("stat metadata copy");
                    let checks = [
                        stat.mode() & 0o7777 == 0o6750,
                        (stat.atime(), stat.atime_nsec()) == metadata_atime,
                        (stat.mtime(), stat.mtime_nsec()) == metadata_mtime,
                        metadata_get_xattr(&copied, "user.dae.tags").as_deref()
                            == Some(b"metadata-bench".as_slice()),
                        metadata_get_xattr(&copied, "user.binary").as_deref()
                            == Some(binary.as_slice()),
                        metadata_get_xattr(&copied, "user.large").as_deref()
                            == Some(large.as_slice()),
                        metadata_get_xattr(&copied, "system.posix_acl_access").as_deref()
                            == Some(acl.as_slice()),
                    ];
                    assert!(checks.iter().all(|matched| *matched), "metadata must match");
                    metadata_on.push(elapsed);
                } else {
                    metadata_off.push(elapsed);
                }
            }
        }
        report(
            "xattr_acl",
            &metadata_off,
            &metadata_on,
            "on_metadata_matches=7/7 data_ok=true",
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "copies 10,000 small files and prints the elapsed time"]
    fn reports_small_copy_source_verification_cost() {
        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-small-copy-bench-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        eprintln!("benchmark root: {}", directory.path().display());
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("destination.bin");
        let bytes = vec![0x5a; 4096];
        fs::write(&source, &bytes).expect("write source");
        let metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();

        let started = std::time::Instant::now();
        for _ in 0..10_000 {
            copy_file_fast(&source, &destination, &metadata, &progress).expect("small copy");
        }
        println!("copy_file_fast 10,000 x 4 KiB: {:?}", started.elapsed());
        assert_eq!(fs::read(&destination).expect("read copy"), bytes);
    }

    /// Same sparse fixture for the saved before/after release binaries: 8 GiB
    /// logical, sixteen 1 MiB data extents, and a final hole.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "copies an 8 GiB sparse image and prints timing and allocation"]
    fn reports_sparse_copy_costs() {
        use std::io::Seek;
        use std::os::unix::fs::MetadataExt;
        use std::time::Instant;

        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source.img");
        let destination = directory.path().join("destination.img");
        let size = 8 * 1024 * 1024 * 1024_u64;
        let extent = vec![0xa5; 1024 * 1024];
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&source)
            .expect("create sparse source");
        for index in 0..16 {
            file.seek(std::io::SeekFrom::Start(index * 512 * 1024 * 1024))
                .expect("seek to extent");
            file.write_all(&extent).expect("write extent");
        }
        file.set_len(size).expect("tail hole");
        drop(file);
        let metadata = fs::metadata(&source).expect("source metadata");
        let progress = TestProgress::new();
        progress.start(size);

        let started = Instant::now();
        copy_file_fast(&source, &destination, &metadata, &progress).expect("sparse copy");
        let elapsed = started.elapsed();
        let copied = fs::metadata(&destination).expect("copy metadata");
        assert_eq!(copied.len(), size);
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), size);
        println!(
            "sparse_copy elapsed_ms={} source_blocks={} destination_blocks={} size={size}",
            elapsed.as_millis(),
            metadata.blocks(),
            copied.blocks()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "copies 100 four-name hardlink trees and reports allocation and time"]
    fn reports_hardlink_copy_costs() {
        use std::os::unix::fs::MetadataExt;
        use std::time::Instant;

        let directory = match std::env::var_os("DAE_REFLINK_BENCH_DIR") {
            Some(root) => tempfile::Builder::new()
                .prefix("dae-hardlink-bench-")
                .tempdir_in(root)
                .expect("temp dir on the benchmark filesystem"),
            None => tempfile::tempdir().expect("temp dir"),
        };
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::create_dir_all(&source).expect("create source");
        fs::create_dir_all(&destination).expect("create destination");
        fs::write(source.join("one"), vec![0x5a; 4096]).expect("write source");
        for name in ["two", "three", "four"] {
            fs::hard_link(source.join("one"), source.join(name)).expect("link source");
        }
        let mut elapsed = std::time::Duration::ZERO;
        let mut unique_inodes = 0;
        let mut blocks = 0;
        for _ in 0..100 {
            let copied = destination.join("source");
            let started = Instant::now();
            copy_entries_with_progress(
                vec![(source.clone(), ConflictAction::Fail)],
                destination.clone(),
                &TestProgress::new(),
                &mut Vec::new(),
            )
            .expect("copy hardlink tree");
            elapsed += started.elapsed();
            let mut unique = std::collections::HashSet::new();
            for name in ["one", "two", "three", "four"] {
                let metadata = fs::symlink_metadata(copied.join(name)).expect("stat copied name");
                if unique.insert(metadata.ino()) {
                    blocks += metadata.blocks();
                }
            }
            unique_inodes += unique.len();
            fs::remove_dir_all(copied).expect("remove copied tree");
        }
        println!(
            "hardlink_copy elapsed_ms={} unique_inodes={unique_inodes} logical_files=400 blocks={blocks}",
            elapsed.as_millis()
        );
    }

    /// A reporter that carries a control the copy can pause on but which the
    /// test never cancels or throttles.
    #[cfg(windows)]
    struct ControlledProgress {
        inner: TestProgress,
        control: std::sync::Arc<TransferControl>,
    }

    #[cfg(windows)]
    impl FileOperationProgressReporterTrait for ControlledProgress {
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

    /// `COPY_FILE_RESUME_FROM_PAUSE` must be harmless when the destination is
    /// a plain existing file rather than a restartable partial.
    #[cfg(windows)]
    #[test]
    fn a_controlled_copy_over_an_existing_destination_succeeds() {
        let directory =
            std::env::temp_dir().join(format!("dae-copyfile2-resume-{}", std::process::id()));
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        fs::create_dir_all(&directory).expect("create test directory");

        let size = PROGRESS_POLL_MIN_BYTES + 4096;
        let block = vec![0x6e_u8; 1024 * 1024];
        let mut file = fs::File::create(&source).expect("create source");
        let mut written = 0u64;
        while written < size {
            let chunk = usize::try_from((size - written).min(block.len() as u64)).unwrap();
            file.write_all(&block[..chunk]).expect("fill source");
            written += chunk as u64;
        }
        drop(file);
        fs::write(&destination, b"an older and shorter file").expect("write destination");

        let progress = ControlledProgress {
            inner: TestProgress::new(),
            control: std::sync::Arc::new(TransferControl::new(None)),
        };
        progress.start(size);
        copy_file_with_progress(&source, &destination, &progress)
            .expect("copy over an existing destination");

        assert_eq!(
            fs::read(&destination).expect("read copy"),
            fs::read(&source).unwrap()
        );
        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The Windows large-file path must report bytes from the `CopyFile2`
    /// callback rather than a destination poller, and still produce an exact
    /// copy.
    #[cfg(windows)]
    #[test]
    fn a_large_copy_through_copyfile2_reports_every_byte() {
        let directory =
            std::env::temp_dir().join(format!("dae-copyfile2-progress-{}", std::process::id()));
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        fs::create_dir_all(&directory).expect("create test directory");

        let size = PROGRESS_POLL_MIN_BYTES + 4096;
        let block = vec![0x5a_u8; 1024 * 1024];
        let mut file = fs::File::create(&source).expect("create source");
        let mut written = 0u64;
        while written < size {
            let chunk = usize::try_from((size - written).min(block.len() as u64)).unwrap();
            file.write_all(&block[..chunk]).expect("fill source");
            written += chunk as u64;
        }
        drop(file);

        let progress = TestProgress::new();
        progress.start(size);
        copy_file_with_progress(&source, &destination, &progress).expect("copy with callback");

        assert_eq!(fs::metadata(&destination).unwrap().len(), size);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            size,
            "the callback and the final top-up must cover the whole file"
        );
        assert_eq!(fs::read(&destination).unwrap().len(), size as usize);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// Cancelling mid-file must keep the bytes already written: a later Merge
    /// resumes from that partial, so the callback stops with STOP rather than
    /// CANCEL (which deletes the destination).
    #[cfg(windows)]
    #[test]
    fn cancelling_a_large_copy_keeps_the_partial_for_a_resume() {
        use std::sync::Arc;

        struct Cancelling {
            inner: TestProgress,
            control: Arc<TransferControl>,
        }

        impl FileOperationProgressReporterTrait for Cancelling {
            fn start(&self, total: u64) {
                self.inner.start(total);
            }
            fn begin_entry(&self, path: &Path) {
                self.inner.begin_entry(path);
            }
            fn advance_by(&self, units: u64, path: &Path) {
                self.inner.advance_by(units, path);
                self.control.cancel();
            }
            fn finish(&self) {
                self.inner.finish();
            }
            fn control(&self) -> Option<&TransferControl> {
                Some(self.control.as_ref())
            }
        }

        let directory =
            std::env::temp_dir().join(format!("dae-copyfile2-cancel-{}", std::process::id()));
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        fs::create_dir_all(&directory).expect("create test directory");

        let size = 32 * 1024 * 1024;
        let block = vec![0x7b_u8; 1024 * 1024];
        let mut file = fs::File::create(&source).expect("create source");
        for _ in 0..size / block.len() {
            file.write_all(&block).expect("fill source");
        }
        drop(file);

        let progress = Cancelling {
            inner: TestProgress::new(),
            control: Arc::new(TransferControl::new(None)),
        };
        progress.start(size as u64);
        let outcome = copy_file_with_progress(&source, &destination, &progress);
        if outcome.is_ok() {
            // A block-clone volume can finish the whole file in one kernel
            // operation before the first callback's cancel lands; the copy is
            // then simply complete, which needs no resume.
            assert_eq!(fs::metadata(&destination).unwrap().len(), size as u64);
            fs::remove_dir_all(directory).expect("remove test directory");
            return;
        }
        assert!(
            matches!(outcome, Err(FileSystemError::Cancelled(_))),
            "expected cancellation, got {outcome:?}"
        );
        assert!(
            destination.exists(),
            "the partial destination must survive for a merge resume"
        );

        // A merge re-enters this copy with the same names; the resume flag
        // must turn the restart header into a complete destination.
        struct Resuming {
            inner: TestProgress,
            control: Arc<TransferControl>,
        }
        impl FileOperationProgressReporterTrait for Resuming {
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

        let resume = Resuming {
            inner: TestProgress::new(),
            control: Arc::new(TransferControl::new(None)),
        };
        resume.start(size as u64);
        copy_file_with_progress(&source, &destination, &resume).expect("resume the partial");
        assert_eq!(
            fs::read(&destination).expect("read resumed copy"),
            fs::read(&source).unwrap()
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// On a block-refcount-capable volume this file is cloned by metadata, not
    /// bytes; the sub-cluster tail and the attributes still have to match.
    /// `TMP`/`TEMP` can point at a ReFS volume to exercise the clone; on NTFS
    /// the helper declines and the test is a no-op.
    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn clones_a_refs_file_when_the_volume_supports_it() {
        let directory =
            std::env::temp_dir().join(format!("dae-block-clone-{}", std::process::id()));
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        fs::create_dir_all(&directory).expect("create test directory");

        let size = 2 * 1024 * 1024 + 12_345;
        let payload: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        fs::write(&source, &payload).expect("write source");
        let stamp =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&source)
            .expect("open source")
            .set_modified(stamp)
            .expect("stamp source");
        let mut permissions = fs::metadata(&source)
            .expect("source metadata")
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&source, permissions).expect("mark source readonly");
        let metadata = fs::symlink_metadata(&source).expect("source metadata");

        let cloned = try_block_clone_file(&source, &destination, &metadata).expect("clone attempt");
        if !cloned {
            fs::remove_dir_all(directory).expect("remove test directory");
            return;
        }

        assert_eq!(fs::read(&destination).expect("read clone"), payload);
        let destination_metadata = fs::metadata(&destination).expect("destination metadata");
        assert!(
            destination_metadata.permissions().readonly(),
            "the clone must carry the source's DOS attributes"
        );
        assert_eq!(
            destination_metadata.modified().expect("destination mtime"),
            stamp,
            "the clone must carry the source's write time"
        );

        let mut permissions = fs::metadata(&source)
            .expect("source metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&source, permissions).expect("clear source readonly");
        let mut permissions = fs::metadata(&destination)
            .expect("destination metadata")
            .permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&destination, permissions).expect("clear destination readonly");
        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// A case-only or hard-link spelling can make the destination the source;
    /// the clone must decline before its truncating open destroys the file.
    #[cfg(windows)]
    #[test]
    fn the_block_clone_refuses_a_destination_that_is_the_source() {
        let directory =
            std::env::temp_dir().join(format!("dae-block-clone-self-{}", std::process::id()));
        let file = directory.join("same.bin");
        fs::create_dir_all(&directory).expect("create test directory");
        let payload = vec![0x3c_u8; 1024 * 1024 + 17];
        fs::write(&file, &payload).expect("write source");
        let metadata = fs::symlink_metadata(&file).expect("source metadata");

        let cloned = try_block_clone_file(&file, &file, &metadata).expect("clone attempt");
        assert!(!cloned, "a file cannot be block-cloned onto itself");
        assert_eq!(fs::read(&file).expect("source survived"), payload);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// An alternate data stream (dae's own tag stream is one) cannot be
    /// carried by the extent ioctl, so the clone path must decline.
    #[cfg(windows)]
    #[test]
    fn a_named_stream_declines_the_block_clone() {
        let directory =
            std::env::temp_dir().join(format!("dae-block-clone-ads-{}", std::process::id()));
        let source = directory.join("tagged.bin");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&source, b"payload").expect("write source");
        assert!(!has_alternate_streams(&source));

        let stream = format!("{}:dae.tags", source.display());
        if fs::write(&stream, b"tag").is_ok() {
            assert!(
                has_alternate_streams(&source),
                "a named stream must be visible to the clone guard"
            );
        }

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The POSIX-semantics unlink deliberately does not ignore the read-only
    /// attribute: a file the old `DeleteFileW` path refused must still be
    /// refused, not silently removed.
    #[cfg(windows)]
    #[test]
    fn deleting_a_read_only_file_still_fails() {
        let directory =
            std::env::temp_dir().join(format!("dae-delete-read-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture");
        let file = directory.join("locked.txt");
        fs::write(&file, b"keep").expect("write the file");

        let mut permissions = fs::metadata(&file).expect("read metadata").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).expect("mark the file read-only");

        let result = delete_entries_with_progress(vec![file.clone()], &TestProgress::new());
        assert!(result.is_err(), "a read-only file must not be deleted");
        assert!(file.exists(), "the refused file stays on disk");

        let mut permissions = fs::metadata(&file).expect("read metadata").permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&file, permissions).expect("clear the read-only attribute");
        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    /// A/B for the Windows unlink path: the same `FileDispositionInfoEx`
    /// (`POSIX_SEMANTICS`) call the delete walk uses against the
    /// `DeleteFileW`-backed `std::fs::remove_file`, on one flat directory.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_unlinking_files
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "creates 20,000 files and prints the unlink timings"]
    fn reports_the_cost_of_unlinking_files() {
        use std::time::Instant;

        const FILES: usize = 20_000;

        let root;
        loop {
            let candidate =
                std::env::temp_dir().join(format!("dae-unlink-bench-{}", std::process::id()));
            if !candidate.exists() {
                root = candidate;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        fs::create_dir_all(&root).expect("create the fixture");

        let create = |prefix: &str| {
            let directory = root.join(prefix);
            fs::create_dir_all(&directory).expect("create the fixture directory");
            for index in 0..FILES {
                fs::write(directory.join(format!("{index:05}.txt")), b"").expect("create a file");
            }
            directory
        };

        let posix = create("posix");
        let started = Instant::now();
        for index in 0..FILES {
            remove_file_win32(&posix.join(format!("{index:05}.txt"))).expect("posix unlink");
        }
        let posix_time = started.elapsed();
        fs::remove_dir(&posix).expect("remove the empty fixture directory");

        let legacy = create("legacy");
        let started = Instant::now();
        for index in 0..FILES {
            fs::remove_file(legacy.join(format!("{index:05}.txt"))).expect("legacy unlink");
        }
        let legacy_time = started.elapsed();
        fs::remove_dir(&legacy).expect("remove the empty fixture directory");

        fs::remove_dir_all(&root).expect("remove the fixture");
        println!(
            "unlink {FILES}: posix {:?}, DeleteFileW {:?}",
            posix_time, legacy_time
        );
    }

    /// The end-to-end delete walk over a deep/wide tree, against the same tree
    /// removed by `fs::remove_dir_all` (which re-reads every directory and
    /// reopens each file). The dae arm also counts the tree for the progress
    /// denominator, so it is the honest number the UI runs.
    #[cfg(windows)]
    #[test]
    #[ignore = "builds a deep/wide tree and prints delete timings"]
    fn reports_the_cost_of_deleting_a_tree() {
        use std::time::Instant;

        fn build(root: &Path) {
            fs::create_dir_all(root).expect("create the fixture root");
            for top in 0..16 {
                for middle in 0..8 {
                    let parent = root.join(format!("d{top:02}/m{middle:02}"));
                    fs::create_dir_all(&parent).expect("create a nested directory");
                    for file in 0..8 {
                        fs::write(parent.join(format!("f{file:02}.txt")), b"x")
                            .expect("write a file");
                    }
                }
            }
        }

        let root = std::env::temp_dir().join(format!("dae-delete-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create the bench root");

        let dae_tree = root.join("dae");
        build(&dae_tree);
        let progress = TestProgress::new();
        let started = Instant::now();
        delete_entries_with_progress(vec![dae_tree], &progress).expect("dae delete");
        let dae_time = started.elapsed();

        let std_tree = root.join("std");
        build(&std_tree);
        let started = Instant::now();
        fs::remove_dir_all(&std_tree).expect("std delete");
        let std_time = started.elapsed();

        fs::remove_dir_all(&root).expect("remove the fixture");
        println!(
            "delete 128 dirs / 1024 files: dae {:?}, remove_dir_all {:?}",
            dae_time, std_time
        );
    }

    /// The recursive delete reaches entries through parent handles, so a tree
    /// far deeper than the old flat fixtures still removes every level and
    /// reports the same unit count.
    #[cfg(windows)]
    #[test]
    fn deletes_a_deep_tree_through_relative_handles() {
        let root = std::env::temp_dir().join(format!("dae-delete-deep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let top = root.join("deep");
        let mut current = top.clone();
        for level in 0..9 {
            fs::create_dir_all(&current).expect("create nested directory");
            for file in 0..2 {
                fs::write(current.join(format!("f{level}-{file}.txt")), b"x")
                    .expect("write nested file");
            }
            current = current.join(format!("level-{level}"));
        }
        // 9 directories (deep + 8 nested) and 18 files.
        let progress = TestProgress::new();
        delete_entries_with_progress(vec![top], &progress).expect("delete the deep tree");
        assert!(!root.join("deep").exists());
        assert_eq!(progress.completed.load(AtomicOrdering::Relaxed), 27);
        assert_eq!(progress.total.load(AtomicOrdering::Relaxed), 27);
        fs::remove_dir_all(&root).expect("remove the fixture root");
    }

    /// Deleting a symlink removes the link itself; the target outside the tree
    /// must survive. Skipped when the machine cannot create symlinks.
    #[cfg(windows)]
    #[test]
    fn deleting_a_tree_removes_links_without_following_them() {
        let root = std::env::temp_dir().join(format!("dae-delete-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let outside = root.join("outside");
        let tree = root.join("tree");
        fs::create_dir_all(&outside).expect("create outside directory");
        fs::create_dir_all(&tree).expect("create tree directory");
        let target = outside.join("kept.txt");
        fs::write(&target, b"keep").expect("write outside target");
        let link = tree.join("link-to-target.txt");
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let outside_dir = outside.join("kept-dir");
        fs::create_dir_all(&outside_dir).expect("create outside directory");
        let dir_link = tree.join("link-to-dir");
        let _ = std::os::windows::fs::symlink_dir(&outside_dir, &dir_link);

        let progress = TestProgress::new();
        delete_entries_with_progress(vec![tree], &progress).expect("delete tree with link");
        assert!(!root.join("tree").exists());
        assert_eq!(fs::read(&target).expect("target survives"), b"keep");
        assert!(outside_dir.is_dir(), "the linked directory survives");
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );
        fs::remove_dir_all(&root).expect("remove the fixture root");
    }

    #[cfg(windows)]
    #[test]
    fn failed_folder_rename_and_delete_identify_the_holding_app() {
        use std::process::{Command, Stdio};

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("dae-op-lock-test-{}-{}", std::process::id(), stamp));
        let folder = root.join("locked-folder");
        fs::create_dir_all(&folder).expect("create locked folder");

        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .current_dir(&folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn process holding folder CWD");
        let pid = child.id();

        let folder_str = path_to_string(&folder);
        let mut attached = false;
        for _ in 0..100 {
            if crate::fs::occupancy::holders_of(std::slice::from_ref(&folder_str))
                .iter()
                .any(|h| h.pid == pid)
            {
                attached = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            attached,
            "child process {pid} must attach CWD to {folder_str}"
        );

        let rename_err = rename_entry_sync(folder.clone(), "renamed-folder".to_owned())
            .expect_err("renaming a folder held by another process CWD must fail");
        let rename_msg = rename_err.to_string();
        let rename_parsed = crate::fs::occupancy::parse_held_by(&rename_msg)
            .expect("rename failure should carry held-by app info");
        assert!(
            rename_parsed
                .1
                .iter()
                .any(|h| h.pid == pid && !h.name.is_empty()),
            "expected holding pid {pid}, got {rename_parsed:?}"
        );

        let progress = TestProgress::new();
        let delete_err = delete_entries_with_progress(vec![folder.clone()], &progress)
            .expect_err("deleting a folder held by another process CWD must fail");
        let delete_msg = delete_err.to_string();
        let delete_parsed = crate::fs::occupancy::parse_held_by(&delete_msg)
            .expect("delete failure should carry held-by app info");
        assert!(
            delete_parsed
                .1
                .iter()
                .any(|h| h.pid == pid && !h.name.is_empty()),
            "expected holding pid {pid}, got {delete_parsed:?}"
        );

        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&root);
    }
}
