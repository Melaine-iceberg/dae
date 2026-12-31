//! Directory enumeration on Linux, through `getdents64` and `statx(dirfd, ...)`.
//!
//! `std::fs::read_dir` already reads a directory with `getdents64`, and on
//! Linux glibc a `DirEntry::metadata()` already asks `statx` with the
//! directory's own descriptor instead of resolving the full path again
//! (`library/std/src/sys/fs/unix.rs`). So the system calls being replaced here
//! are the same calls; what this module removes is the work `std` does around
//! them:
//!
//! - glibc's `readdir` fills a 32 KiB buffer, so a large directory costs four
//!   times the `getdents64` calls. This walk reads [`BUFFER_BYTES`] per call.
//! - `std` materialises a `DirEntry` per entry: an `Arc` clone of the directory
//!   plus an owned `CString` copy of the name, both released one entry later.
//!   The name here is decoded straight out of the kernel's buffer into the row
//!   that is kept, so each entry costs one `String` and nothing else.
//! - the row comes from the same `statx` request `std` makes
//!   (`STATX_BASIC_STATS | STATX_BTIME`, `AT_SYMLINK_NOFOLLOW |
//!   AT_STATX_SYNC_AS_STAT`), so kind, size, timestamps, and the read-only bit
//!   are the answers `Metadata` would report, without the `Metadata`
//!   pass-through.
//!
//! A batch wide enough to be worth splitting across threads is split, exactly
//! as the `std` walk's rows are: `statx` takes a descriptor and a name
//! relative to it, so the descriptor can be shared by concurrent calls.
//!
//! The one answer the `std` walk cannot give is whether a symlink's target
//! resolves: it did not keep the directory descriptor, so the model had to
//! re-spell the entry's path and stat it through the full path once per
//! symlink. This walk follows the link relative to the descriptor it already
//! holds and reports the answer in [`ListingRow::broken_link`].
//!
//! # Why the rows are built here
//!
//! [`LinuxDirectoryEntries::take_rows`] returns the same [`ListingRow`]s
//! `local::directory` builds from a `DirEntry`, field for field: the kind from
//! the same `stx_mode` bits `FileType` reads, the size only for files, the same
//! hidden and read-only rules, and the timestamps from the same `statx`
//! timestamp fields — including the `ctime` fallback where the file system does
//! not report `STATX_BTIME`. `the_two_linux_walks_build_the_same_rows` in
//! `directory.rs` pins that down against the `std` walk on a real directory,
//! because nothing else would notice if the two drifted.

use crate::fs::entry_codec::{ListingRow, RowMetadata};
use crate::fs::error::FileSystemError;
use crate::fs::types::EntryKind;
use rayon::prelude::*;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
#[cfg(test)]
use std::thread::JoinHandle;

/// Bytes read per `getdents64`, four times the buffer glibc's `readdir` keeps.
const BUFFER_BYTES: usize = 128 * 1024;

/// Ceiling for the rows one batch reserves up front, so a huge batch size cannot
/// ask the allocator for gigabytes before a single entry has been read. Mirrors
/// the constant the `std` walk reserves against in `local::directory`.
const MAX_BATCH_RESERVE: usize = 8192;

/// `struct linux_dirent64`'s fixed fields, as `getdents64` lays them out in the
/// byte buffer: `d_ino: u64`, `d_off: i64`, `d_reclen: u16`, `d_type: u8`, then
/// the NUL-terminated name.
const DIRENT_HEADER_BYTES: usize = 8 + 8 + 2 + 1;

/// Where `d_reclen` sits inside one record.
const RECLEN_OFFSET: usize = 8 + 8;

/// A live directory iteration: the directory descriptor plus the kernel-buffer
/// window being parsed.
///
/// Owned by the listing's reader thread, which is why this is `Send` by
/// construction (a descriptor and a `Vec<u8>` are both `Send`) rather than by an
/// unsafe impl.
pub struct LinuxDirectoryEntries {
    directory: File,
    buffer: Vec<u8>,
    /// Bytes of `buffer` filled by the last `getdents64`.
    filled: usize,
    /// Where the next record starts inside that window.
    position: usize,
    /// The kernel reported the end of the directory (or an error this walk
    /// treats as one), so no further refill is attempted.
    exhausted: bool,
    /// Offsets of the records in the current window, with the kernel's
    /// `d_type`, reused across `take_rows` calls so a steady listing does not
    /// allocate a small `Vec` per batch.
    names: Vec<(usize, usize, u8, u32)>,
    /// Next lazy-row token; tokens are dense within one listing so the shell
    /// can apply a fill to the row the token names.
    next_metadata_token: u32,
    /// Background metadata fill for the lazy mode; `None` means rows carry
    /// their metadata eagerly, as every other platform's walk does.
    #[cfg(test)]
    metadata: Option<MetadataWorker>,
    /// On-demand lazy mode: rows emit from `d_type` with tokens, and the shell
    /// requests `statx` batches for the visible viewport through
    /// [`LazyMetadataReader`] instead of running a full background fill.
    lazy_on_demand: bool,
}

impl LinuxDirectoryEntries {
    /// Opens `directory`, which must be canonical: the same requirement
    /// [`local::directory::open_canonical_listing`] already documents for its
    /// caller.
    pub fn open(directory: &Path) -> Result<Self, FileSystemError> {
        Self::with_buffer_bytes(directory, BUFFER_BYTES)
    }

    /// The production walk with a deliberately small `getdents64` window, so a
    /// test can cross the refill boundary without creating tens of thousands of
    /// entries. The benchmark keeps the production window: it runs under
    /// `cfg(test)` too, and a smaller window there would measure the wrong path.
    #[cfg(test)]
    pub(super) fn open_with_buffer_bytes(
        directory: &Path,
        buffer_bytes: usize,
    ) -> Result<Self, FileSystemError> {
        Self::with_buffer_bytes(directory, buffer_bytes)
    }

    fn with_buffer_bytes(directory: &Path, buffer_bytes: usize) -> Result<Self, FileSystemError> {
        // `O_DIRECTORY` makes an entry that stopped being a directory between
        // the caller's check and this open fail here rather than read as an
        // empty listing. `std` adds `O_CLOEXEC` to every descriptor it opens.
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(directory)?;

        Ok(Self {
            directory,
            buffer: vec![0; buffer_bytes],
            filled: 0,
            position: 0,
            exhausted: false,
            names: Vec::new(),
            next_metadata_token: 0,
            #[cfg(test)]
            metadata: None,
            lazy_on_demand: false,
        })
    }

    /// Switches the unread remainder of this walk to on-demand lazy metadata:
    /// rows carry only `d_type`, name, and hidden flag with dense tokens, and
    /// no background `statx` worker is started.
    pub(super) fn enable_lazy_on_demand(&mut self) {
        self.lazy_on_demand = true;
    }

    pub(super) fn is_lazy_on_demand(&self) -> bool {
        self.lazy_on_demand
    }

    /// Switches the unread remainder of this walk to lazy metadata: rows carry
    /// only what `getdents64` reported (name, kind, hidden), and a worker
    /// thread `statx`es their names in batches while the reader moves on.
    ///
    /// Returns false when the worker could not be started, in which case the
    /// walk stays eager and every row still carries its metadata.
    #[cfg(test)]
    pub(super) fn enable_lazy(&mut self) -> bool {
        if self.metadata.is_some() {
            return true;
        }
        let Ok(directory) = self.directory.try_clone() else {
            return false;
        };
        let (request_tx, request_rx) = mpsc::sync_channel::<LazyNameBatch>(4);
        let (result_tx, result_rx) = mpsc::channel::<Vec<RowMetadata>>();
        let spawned = std::thread::Builder::new()
            .name("dae-list-metadata".into())
            .spawn(move || metadata_worker(directory, request_rx, result_tx));
        match spawned {
            Ok(handle) => {
                self.metadata = Some(MetadataWorker {
                    requests: Some(request_tx),
                    results: result_rx,
                    handle: Some(handle),
                });
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn has_lazy_metadata(&self) -> bool {
        #[cfg(test)]
        {
            self.metadata.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Metadata batches the worker has already finished, without waiting.
    pub(super) fn drain_metadata(&mut self) -> Vec<Vec<RowMetadata>> {
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut updates = Vec::new();
        #[cfg(test)]
        if let Some(worker) = &self.metadata {
            while let Ok(rows) = worker.results.try_recv() {
                updates.push(rows);
            }
        }
        updates
    }

    /// Closes the work queue so the worker exits after its queued batches.
    pub(super) fn close_metadata(&mut self) {
        #[cfg(test)]
        if let Some(worker) = &mut self.metadata {
            worker.requests.take();
        }
    }

    /// Blocks for the next metadata batch, or `None` once the closed worker
    /// has delivered everything it produced.
    pub(super) fn next_metadata_blocking(&mut self) -> Option<Vec<RowMetadata>> {
        #[cfg(test)]
        {
            match self.metadata.as_mut()?.results.recv() {
                Ok(rows) => Some(rows),
                Err(_) => {
                    if let Some(mut worker) = self.metadata.take()
                        && let Some(handle) = worker.handle.take()
                    {
                        let _ = handle.join();
                    }
                    None
                }
            }
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    /// Closes the work queue, waits for the worker to finish every submitted
    /// batch, and returns what it produced.
    pub(super) fn finish_metadata(&mut self) -> Vec<Vec<RowMetadata>> {
        self.close_metadata();
        let mut updates = Vec::new();
        while let Some(rows) = self.next_metadata_blocking() {
            updates.push(rows);
        }
        updates
    }

    /// Pulls up to `count` entries as rows, and whether the directory ran out.
    ///
    /// Same contract as `DirectoryListingCursor::take_rows`: at most `count`
    /// entries are consumed, an entry whose metadata cannot be read is skipped
    /// rather than failing the listing, and the call after the last entry
    /// reports exhaustion.
    pub fn take_rows(&mut self, count: usize) -> (Vec<ListingRow>, bool) {
        let mut rows = Vec::with_capacity(count.min(MAX_BATCH_RESERVE));

        while rows.len() < count {
            if self.position >= self.filled {
                if self.exhausted {
                    return (rows, true);
                }

                match self.refill() {
                    Ok(0) => {
                        self.exhausted = true;
                        return (rows, true);
                    }
                    Ok(filled) => {
                        self.filled = filled;
                        self.position = 0;
                    }
                    // A mid-listing failure: the entries already read are the
                    // listing. The `std` walk reports the error on one call and
                    // exhaustion on the next, which the listing treats the same
                    // way.
                    Err(_) => {
                        self.exhausted = true;
                        return (rows, true);
                    }
                }
            }

            let mut names = std::mem::take(&mut self.names);
            names.clear();
            self.names_in_window(&mut names, count - rows.len());
            if names.is_empty() {
                // The window held no complete record, and `names_in_window`
                // marked the walk exhausted; the next loop reports it.
                self.names = names;
                continue;
            }

            #[cfg(test)]
            let push_worker = self.metadata.is_some();
            #[cfg(not(test))]
            let push_worker = false;
            let lazy = push_worker || self.lazy_on_demand;
            if lazy {
                let mut next = self.next_metadata_token;
                for record in &mut names {
                    if record.2 != libc::DT_UNKNOWN {
                        record.3 = next;
                        next = next.wrapping_add(1);
                    }
                }
                self.next_metadata_token = next;
            }
            let directory = self.directory.as_raw_fd();
            let buffer = &self.buffer;
            let build = |&(name_start, name_len, d_type, metadata_token): &(usize, usize, u8, u32)| {
                if lazy && d_type != libc::DT_UNKNOWN {
                    Some(row_for_lazy(
                        buffer,
                        name_start,
                        name_len,
                        d_type,
                        metadata_token,
                    ))
                } else {
                    row_for(directory, buffer, name_start, name_len)
                }
            };
            let batch: Vec<ListingRow> = if super::directory::batch_is_worth_splitting(names.len())
            {
                names.par_iter().filter_map(build).collect()
            } else {
                names.iter().filter_map(build).collect()
            };
            if push_worker {
                #[cfg(test)]
                {
                    let mut data = Vec::new();
                    let mut entries = Vec::new();
                    for &(name_start, name_len, d_type, metadata_token) in &names {
                        if d_type == libc::DT_UNKNOWN {
                            continue;
                        }
                        let start = u32::try_from(data.len()).ok();
                        let len = u32::try_from(name_len).ok();
                        if let (Some(start), Some(len)) = (start, len) {
                            data.extend_from_slice(&buffer[name_start..name_start + name_len]);
                            data.push(0);
                            entries.push((start, len, metadata_token));
                        }
                    }
                    if !entries.is_empty()
                        && let Some(sender) =
                            self.metadata.as_ref().and_then(|worker| worker.requests.as_ref())
                    {
                        let _ = sender.send(LazyNameBatch { data, entries });
                    }
                }
            }
            self.names = names;
            rows.extend(batch);
        }

        (rows, false)
    }

    /// One `getdents64` into the buffer; the byte count, zero at end of
    /// directory.
    fn refill(&mut self) -> std::io::Result<usize> {
        loop {
            // SAFETY: `buffer` is a live, writable allocation of `buffer.len()`
            // bytes for the duration of the call, and the descriptor is owned by
            // `self`.
            let filled = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    self.directory.as_raw_fd(),
                    self.buffer.as_mut_ptr(),
                    self.buffer.len(),
                )
            };

            if filled >= 0 {
                return Ok(filled as usize);
            }

            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// Records the names of up to `limit` complete records at the current
    /// position, as `(name start, name length)` into `buffer`, and advances past
    /// them.
    ///
    /// A record is complete by construction — the kernel never splits one across
    /// two `getdents64` results — so a short or malformed record means the buffer
    /// is not what `getdents64` wrote. Ending the walk there keeps that from
    /// spinning over the same bytes.
    fn names_in_window(&mut self, names: &mut Vec<(usize, usize, u8, u32)>, limit: usize) {
        while self.position < self.filled && names.len() < limit {
            let start = self.position;
            let remaining = self.filled - start;

            if remaining < DIRENT_HEADER_BYTES {
                self.end_walk();
                break;
            }

            let head = &self.buffer[start..];
            let record_len =
                u16::from_ne_bytes([head[RECLEN_OFFSET], head[RECLEN_OFFSET + 1]]) as usize;
            if record_len < DIRENT_HEADER_BYTES + 1 || record_len > remaining {
                self.end_walk();
                break;
            }

            let name_field = &head[DIRENT_HEADER_BYTES..record_len];
            let Some(name_len) = name_field.iter().position(|&byte| byte == 0) else {
                self.end_walk();
                break;
            };

            self.position = start + record_len;

            // `getdents64` reports the directory itself and its parent; `std`'s
            // walk drops both before they become entries.
            let name = &name_field[..name_len];
            if name == b"." || name == b".." {
                continue;
            }

            let d_type = self.buffer[start + DIRENT_HEADER_BYTES - 1];
            names.push((start + DIRENT_HEADER_BYTES, name_len, d_type, 0));
        }
    }

    fn end_walk(&mut self) {
        self.exhausted = true;
        self.position = self.filled;
    }
}

/// A streaming `getdents64` walk that yields one record at a time with its
/// `d_type`, without building a listing row or calling `statx`. The Linux name
/// search and the file-index crawl use this: an entry a name/ignore filter
/// rejects costs one borrowed slice and no allocation, and metadata is asked
/// for only by the entries that need it.
pub(crate) struct LinuxDirIter {
    directory: File,
    buffer: Vec<u8>,
    filled: usize,
    position: usize,
    exhausted: bool,
}

impl LinuxDirIter {
    pub(crate) fn open(directory: &Path) -> std::io::Result<Self> {
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(directory)?;
        Ok(Self {
            directory,
            buffer: vec![0; BUFFER_BYTES],
            filled: 0,
            position: 0,
            exhausted: false,
        })
    }

    /// The next record, or `None` at the end of the directory (or on the same
    /// malformed/partial window the batched listing treats as the end).
    pub(crate) fn next(&mut self) -> Option<LinuxDirRecord> {
        loop {
            if self.position >= self.filled {
                if self.exhausted {
                    return None;
                }
                match self.refill() {
                    Ok(0) => {
                        self.exhausted = true;
                        return None;
                    }
                    Ok(filled) => {
                        self.filled = filled;
                        self.position = 0;
                    }
                    Err(_) => {
                        self.exhausted = true;
                        return None;
                    }
                }
            }

            let start = self.position;
            let remaining = self.filled - start;
            if remaining < DIRENT_HEADER_BYTES {
                self.end_walk();
                return None;
            }

            let head = &self.buffer[start..];
            let record_len =
                u16::from_ne_bytes([head[RECLEN_OFFSET], head[RECLEN_OFFSET + 1]]) as usize;
            if record_len < DIRENT_HEADER_BYTES + 1 || record_len > remaining {
                self.end_walk();
                return None;
            }
            let d_type = head[DIRENT_HEADER_BYTES - 1];
            let name_field = &head[DIRENT_HEADER_BYTES..record_len];
            let Some(name_len) = name_field.iter().position(|&byte| byte == 0) else {
                self.end_walk();
                return None;
            };

            self.position = start + record_len;
            let name_start = start + DIRENT_HEADER_BYTES;
            let name_bytes = &self.buffer[name_start..name_start + name_len];
            if name_bytes == b"." || name_bytes == b".." {
                continue;
            }
            return Some(LinuxDirRecord {
                name_start,
                name_len,
                d_type,
            });
        }
    }

    /// Borrows one record [`Self::next`] returned from the live window.
    pub(crate) fn entry(&self, record: LinuxDirRecord) -> LinuxDirEntry<'_> {
        let name_start = record.name_start;
        let name_len = record.name_len;
        let name_bytes = &self.buffer[name_start..name_start + name_len];
        let name_cstr = CStr::from_bytes_with_nul(&self.buffer[name_start..=name_start + name_len])
            .expect("next found the record's NUL terminator");
        LinuxDirEntry {
            directory: self.directory.as_raw_fd(),
            name_bytes,
            name_cstr,
            d_type: record.d_type,
        }
    }

    fn refill(&mut self) -> std::io::Result<usize> {
        loop {
            // SAFETY: `buffer` is a live, writable allocation of `buffer.len()`
            // bytes for the duration of the call, and the descriptor is owned by
            // `self`.
            let filled = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    self.directory.as_raw_fd(),
                    self.buffer.as_mut_ptr(),
                    self.buffer.len(),
                )
            };

            if filled >= 0 {
                return Ok(filled as usize);
            }

            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn end_walk(&mut self) {
        self.exhausted = true;
        self.position = self.filled;
    }
}

/// Where one entry lives inside the iterator's live `getdents64` window.
#[derive(Clone, Copy)]
pub(crate) struct LinuxDirRecord {
    name_start: usize,
    name_len: usize,
    d_type: u8,
}

/// One record borrowed from [`LinuxDirIter`]. The directory descriptor stays
/// owned by the iterator, so `statx` reads the name relative to it without
/// respelling the path.
pub(crate) struct LinuxDirEntry<'a> {
    directory: RawFd,
    name_bytes: &'a [u8],
    name_cstr: &'a CStr,
    d_type: u8,
}

impl<'a> LinuxDirEntry<'a> {
    pub(crate) fn name(&self) -> &'a [u8] {
        self.name_bytes
    }

    /// The entry's kind from `d_type`, or `None` for `DT_UNKNOWN` (the file
    /// system did not report one, so the caller must `statx`).
    pub(crate) fn kind_hint(&self) -> Option<EntryKind> {
        match self.d_type {
            libc::DT_UNKNOWN => None,
            d_type => Some(kind_from_dtype(d_type)),
        }
    }

    pub(crate) fn statx(&self) -> std::io::Result<libc::statx> {
        statx_named(self.directory, self.name_cstr)
    }
}

/// The row a lazy listing emits before its metadata arrives: the name decoded
/// from the window and the kind, hidden bit and nothing that needs `statx`.
fn row_for_lazy(
    buffer: &[u8],
    name_start: usize,
    name_len: usize,
    d_type: u8,
    metadata_token: u32,
) -> ListingRow {
    let name_bytes = &buffer[name_start..name_start + name_len];
    ListingRow {
        name: String::from_utf8_lossy(name_bytes).into_owned(),
        path: None,
        kind: kind_from_dtype(d_type),
        modified_at: None,
        created_at: None,
        created_fallback: false,
        size: None,
        hidden: name_bytes.first() == Some(&b'.'),
        read_only: false,
        executable: false,
        broken_link: None,
        attributes: 0,
        metadata_loaded: false,
        metadata_token,
    }
}

fn kind_from_dtype(d_type: u8) -> EntryKind {
    match d_type {
        libc::DT_DIR => EntryKind::Directory,
        libc::DT_REG => EntryKind::File,
        libc::DT_LNK => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
}

/// The row for one record: the name decoded from the window, and the metadata
/// from a `statx` relative to the directory descriptor.
fn row_for(
    directory: RawFd,
    buffer: &[u8],
    name_start: usize,
    name_len: usize,
) -> Option<ListingRow> {
    let name_bytes = &buffer[name_start..name_start + name_len];
    // `names_in_window` found this record's terminator, so the NUL is part of
    // the window; `statx` reads the name through it.
    let name = CStr::from_bytes_with_nul(&buffer[name_start..=name_start + name_len]).ok()?;
    let stat = statx_named(directory, name).ok()?;
    let broken_link = (kind_of_mode(stat.stx_mode) == EntryKind::Symlink)
        .then(|| !link_target_resolves(directory, name));
    Some(row_from_stat(name_bytes, &stat, broken_link))
}

/// `statx` for one child of an open directory: the same request `std`'s
/// `DirEntry::metadata` makes on Linux/glibc.
pub(super) fn statx_named(directory: RawFd, name: &CStr) -> std::io::Result<libc::statx> {
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is NUL-terminated and outlives the call; `stat` is a
    // correctly-sized out-parameter.
    let status = unsafe {
        libc::statx(
            directory,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW | libc::AT_STATX_SYNC_AS_STAT,
            libc::STATX_BASIC_STATS | libc::STATX_BTIME,
            &mut stat,
        )
    };
    if status == 0 {
        Ok(stat)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Builds the listing row shared by the directory walk and the watcher patch,
/// so the two cannot disagree about a field.
pub(super) fn row_from_stat(
    name_bytes: &[u8],
    stat: &libc::statx,
    broken_link: Option<bool>,
) -> ListingRow {
    let kind = kind_of_mode(stat.stx_mode);
    let metadata = metadata_from_stat(0, stat, broken_link);

    ListingRow {
        name: String::from_utf8_lossy(name_bytes).into_owned(),
        // A child of the directory being listed: the packet names the base once.
        path: None,
        kind,
        modified_at: metadata.modified_at,
        created_at: metadata.created_at,
        created_fallback: metadata.created_fallback,
        size: metadata.size,
        hidden: name_bytes.first() == Some(&b'.'),
        read_only: metadata.read_only,
        executable: metadata.executable,
        broken_link: metadata.broken_link,
        attributes: 0,
        metadata_loaded: true,
        metadata_token: 0,
    }
}

/// The metadata fields of one `statx`, shared by the eager row builder, the
/// watcher patch and the lazy worker so the three cannot disagree.
pub(super) fn metadata_from_stat(
    metadata_token: u32,
    stat: &libc::statx,
    broken_link: Option<bool>,
) -> RowMetadata {
    let kind = kind_of_mode(stat.stx_mode);
    let size = (kind == EntryKind::File).then_some(stat.stx_size);
    let modified_at = if stat.stx_mask & libc::STATX_MTIME != 0 {
        timestamp_millis(&stat.stx_mtime)
    } else {
        None
    };
    let (created_at, created_fallback) = created_fields(stat);
    let read_only = stat.stx_mask & libc::STATX_MODE != 0 && u32::from(stat.stx_mode) & 0o200 == 0;
    let executable = kind == EntryKind::File
        && stat.stx_mask & libc::STATX_MODE != 0
        && u32::from(stat.stx_mode) & 0o111 != 0;

    RowMetadata {
        metadata_token,
        size,
        modified_at,
        created_at,
        created_fallback,
        read_only,
        executable,
        broken_link,
    }
}

/// Whether a symlink's target resolves — the answer `link_is_broken` computed by
/// spelling the entry's path and calling `fs::metadata` on it, asked here of the
/// descriptor the listing already holds.
///
/// Any error counts as broken, exactly as `.is_err()` did: a target that cannot
/// be reached is not a link the UI should present as working.
pub(super) fn link_target_resolves(directory: RawFd, name: &CStr) -> bool {
    let mut target: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: same contract as the `statx` above; no `AT_SYMLINK_NOFOLLOW`, so
    // the link itself is followed.
    unsafe {
        libc::statx(
            directory,
            name.as_ptr(),
            libc::AT_STATX_SYNC_AS_STAT,
            libc::STATX_BASIC_STATS,
            &mut target,
        ) == 0
    }
}

pub(crate) fn kind_of_mode(mode: u16) -> EntryKind {
    match u32::from(mode) & libc::S_IFMT {
        libc::S_IFDIR => EntryKind::Directory,
        libc::S_IFREG => EntryKind::File,
        libc::S_IFLNK => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
}

/// A `statx` timestamp as milliseconds since the Unix epoch, and `None` for a
/// timestamp before it — the same answer `Metadata::modified` and `created`
/// give once `duration_since(UNIX_EPOCH)` fails.
pub(crate) fn timestamp_millis(stamp: &libc::statx_timestamp) -> Option<u64> {
    let millis = i128::from(stamp.tv_sec) * 1_000 + i128::from(stamp.tv_nsec) / 1_000_000;
    u64::try_from(millis).ok()
}

/// The creation time, and whether it is the `ctime` fallback rather than a real
/// birth time.
///
/// `STATX_BTIME` is only set when the file system reports one; where it is
/// absent, `Metadata::created()` fails and `local::directory::created_at_millis`
/// falls back to `ctime`. This mirrors that rule, including the `None` for a
/// `ctime` before the epoch.
fn created_fields(stat: &libc::statx) -> (Option<u64>, bool) {
    if stat.stx_mask & libc::STATX_BTIME != 0
        && let Some(created) = timestamp_millis(&stat.stx_btime)
    {
        return (Some(created), false);
    }

    match timestamp_millis(&stat.stx_ctime) {
        Some(changed) => (Some(changed), true),
        None => (None, false),
    }
}

/// One batch of names for the lazy metadata worker. Names are packed into one
/// buffer with a NUL after each, so a batch costs two allocations rather than
/// one per entry; the buffer stays alive until the worker's `statx` calls
/// finish.
#[cfg(test)]
struct LazyNameBatch {
    data: Vec<u8>,
    entries: Vec<(u32, u32, u32)>,
}

#[cfg(test)]
impl LazyNameBatch {
    fn resolve(&self, directory: RawFd) -> Vec<RowMetadata> {
        let data = &self.data;
        self.entries
            .par_iter()
            .filter_map(|&(start, name_len, metadata_token)| {
                let start = start as usize;
                let name_len = name_len as usize;
                let name = CStr::from_bytes_with_nul(&data[start..=start + name_len]).ok()?;
                let stat = statx_named(directory, name).ok()?;
                let broken_link = (kind_of_mode(stat.stx_mode) == EntryKind::Symlink)
                    .then(|| !link_target_resolves(directory, name));
                Some(metadata_from_stat(metadata_token, &stat, broken_link))
            })
            .collect()
    }
}

/// The background half of lazy metadata: pulls name batches off the request
/// channel, stats each one across rayon, and hands the filled rows back.
#[cfg(test)]
fn metadata_worker(
    directory: File,
    requests: Receiver<LazyNameBatch>,
    results: Sender<Vec<RowMetadata>>,
) {
    let fd = directory.as_raw_fd();
    for batch in requests {
        let rows = batch.resolve(fd);
        if results.send(rows).is_err() {
            break;
        }
    }
}

/// On-demand `statx(dirfd, ...)` reader used by viewport-prioritized lazy
/// metadata loading. Holds a single open directory descriptor so scrolling
/// back and forth across a large directory avoids reopening or re-walking it.
pub struct LazyMetadataReader {
    directory: File,
}

impl LazyMetadataReader {
    pub fn open(directory: &Path) -> Result<Self, FileSystemError> {
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(directory)?;
        Ok(Self { directory })
    }

    pub fn stat_batch(&self, items: &[(u32, String)], cancelled: &AtomicBool) -> Vec<RowMetadata> {
        let fd = self.directory.as_raw_fd();
        let resolve = |(token, name): &(u32, String)| -> Option<RowMetadata> {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let cname = CString::new(name.as_bytes()).ok()?;
            let stat = statx_named(fd, &cname).ok()?;
            let broken_link = (kind_of_mode(stat.stx_mode) == EntryKind::Symlink)
                .then(|| !link_target_resolves(fd, &cname));
            Some(metadata_from_stat(*token, &stat, broken_link))
        };
        if super::directory::batch_is_worth_splitting(items.len()) {
            items.par_iter().filter_map(resolve).collect()
        } else {
            items.iter().filter_map(resolve).collect()
        }
    }
}

/// The worker's channels and thread, owned by a lazy [`LinuxDirectoryEntries`].
/// Dropping it closes the request queue and waits for the batch in flight so a
/// cancelled listing does not leave a thread behind.
#[cfg(test)]
struct MetadataWorker {
    requests: Option<SyncSender<LazyNameBatch>>,
    results: Receiver<Vec<RowMetadata>>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(test)]
impl Drop for MetadataWorker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
