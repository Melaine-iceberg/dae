//! The directory walk every Windows traversal shares.
//!
//! [`WindowsDirectoryEntries`](super::windows_directory) was the first caller:
//! the explorer listing needs every entry's name, attributes, size and
//! timestamps without a `DirEntry` allocation or a `stat` per entry. That is
//! true of every other tree walk in the app — the file-index crawl, the
//! recursive attribute apply, the folder-size scan, the delete/count passes —
//! so this module hands back a borrow of the buffer the OS wrote.
//!
//! The primary walk is `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation)`
//! into a thread-local 1 MiB buffer: compact records (88-byte header + name,
//! not the 592-byte `WIN32_FIND_DATAW`), one syscall per buffer instead of one
//! per entry, and the reparse tag and 128-bit file ID are in the same record.
//! A directory handle or first query that NT cannot serve — FAT/exFAT, an
//! unsupported provider, a query error, or an open error whose historical
//! mapping callers rely on — falls back to `FindFirstFileExW` with
//! `FIND_FIRST_EX_LARGE_FETCH`, which is also what carries the old
//! empty/missing/denied error spelling.
//!
//! The spelling rules are `std`'s: the same `.`/`..` skipping, the same
//! verbatim `\\?\` mapping so a directory past `MAX_PATH` stays readable, and
//! the same reparse-tag rule that decides whether a point is a symlink. A walk
//! that cannot read a directory stops there; callers that treat that as an
//! error (a property walk rooted at an unreadable directory) ask
//! [`FindEntries::open`] for the root separately.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::{mem::size_of, ptr, slice};
use windows::Wdk::Storage::FileSystem::{
    FILE_FULL_DIR_INFORMATION, FILE_ID_EXTD_DIR_INFORMATION, FileFullDirectoryInformation,
    FileIdExtdDirectoryInformation, NtQueryDirectoryFileEx,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, FILETIME, GetLastError, HANDLE, NTSTATUS,
    RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NO_MORE_FILES, STATUS_NO_SUCH_FILE, STATUS_NOT_SUPPORTED,
    STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic, FindExSearchNameMatch,
    FindFirstFileExW, FindNextFileW, OPEN_EXISTING, SYNCHRONIZE, WIN32_FIND_DATAW,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::{PCWSTR, PWSTR};

/// `IO_REPARSE_TAG_*` values with this bit set name what the point redirects
/// to; `std`'s `FileType::new` reports those as symlinks. A reparse point
/// without it (a deduplication stub, say) is an ordinary file or directory.
pub(crate) const IO_REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

/// 100 ns intervals between 1601-01-01 (`FILETIME`'s epoch) and the Unix epoch,
/// which is what `SystemTime::duration_since(UNIX_EPOCH)` subtracts on Windows.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// A live directory iteration shared by every Windows traversal.
///
/// Owned by one thread at a time; the `Send` impl is load-bearing for the
/// listing, which moves its cursor to a reader thread — `std` makes the same
/// claim for `FindNextFileHandle`.
pub(crate) struct FindEntries {
    backend: Backend,
}

// SAFETY: both backends own their kernel handle exclusively and hand out no
// borrowed view of the handle; a directory handle may be used from any thread.
unsafe impl Send for FindEntries {}

impl FindEntries {
    /// Opens `directory` for iteration.
    ///
    /// The `NtQueryDirectoryFileEx` backend is tried first; when the volume
    /// cannot serve `FileIdExtdDirectoryInformation` (or opening its handle
    /// fails) this falls back to the `FindFirstFileExW` walk, which keeps the
    /// historical empty/missing/denied error mapping.
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        if let Some(nt) = NtDirectory::open(directory) {
            return Ok(Self {
                backend: Backend::Nt(nt),
            });
        }
        Ok(Self {
            backend: Backend::Find(FindDirectory::open(directory)?),
        })
    }

    /// The next entry, or `None` when the directory is exhausted or the call
    /// that would produce it failed. A mid-listing failure ends the walk rather
    /// than failing it; traversal callers skip unreadable trees by design.
    pub(crate) fn next_entry(&mut self) -> Option<FindEntry<'_>> {
        match &mut self.backend {
            Backend::Nt(directory) => directory.next_entry(),
            Backend::Find(directory) => directory.next_entry(),
        }
    }
}

enum Backend {
    Nt(NtDirectory),
    Find(FindDirectory),
}

const NT_QUERY_BUFFER_BYTES: usize = 1024 * 1024;
const NT_QUERY_BUFFER_WORDS: usize = NT_QUERY_BUFFER_BYTES / size_of::<u64>();
/// `SL_RESTART_SCAN` from the `NtQueryDirectoryFileEx` query flags.
const NT_RESTART_SCAN: u32 = 0x1;
const NT_FILE_NAME_OFFSET: usize =
    std::mem::offset_of!(FILE_ID_EXTD_DIR_INFORMATION, FileName);
const NT_FULL_DIR_NAME_OFFSET: usize = std::mem::offset_of!(FILE_FULL_DIR_INFORMATION, FileName);

std::thread_local! {
    /// One buffer per thread is kept for the next directory walk: tree
    /// traversals open `FindEntries` per directory, and allocating or zeroing
    /// a megabyte for every small folder would cost more than the walk.
    static NT_QUERY_BUFFERS: RefCell<Vec<Vec<u64>>> = const { RefCell::new(Vec::new()) };
}

fn take_nt_buffer() -> Vec<u64> {
    NT_QUERY_BUFFERS
        .with(|pool| pool.borrow_mut().pop())
        .unwrap_or_else(|| vec![0u64; NT_QUERY_BUFFER_WORDS])
}

fn recycle_nt_buffer(buffer: Vec<u64>) {
    if buffer.is_empty() {
        return;
    }
    NT_QUERY_BUFFERS.with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.is_empty() {
            pool.push(buffer);
        }
    });
}

/// `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation)` iteration over a
/// directory handle, with records decoded in place from a pooled 1 MiB buffer.
struct NtDirectory {
    handle: Option<HANDLE>,
    buffer: Vec<u64>,
    bytes: usize,
    offset: usize,
    first_query: bool,
    exhausted: bool,
}

impl NtDirectory {
    fn open(directory: &Path) -> Option<Self> {
        let path = open_path(directory);
        // `FILE_LIST_DIRECTORY` is what the directory query needs;
        // `FILE_FLAG_BACKUP_SEMANTICS` is what lets CreateFileW open a
        // directory at all.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .ok()?;
        super::thread_qos::mark_handle_low_io_priority(handle);

        let mut directory = Self {
            handle: Some(handle),
            buffer: take_nt_buffer(),
            bytes: 0,
            offset: 0,
            first_query: true,
            exhausted: false,
        };
        // Fetch the first page now so an unsupported filesystem/provider or
        // query failure falls back to FindFirstFileExW before the walk starts,
        // and an empty directory releases its handle immediately.
        match directory.query_page() {
            Ok(()) => Some(directory),
            Err(_) => None,
        }
    }

    fn next_entry(&mut self) -> Option<FindEntry<'_>> {
        loop {
            if self.offset >= self.bytes {
                if self.exhausted {
                    return None;
                }
                if self.query_page().is_err() {
                    self.exhausted = true;
                    self.close();
                    return None;
                }
                continue;
            }

            let offset = self.offset;
            if offset + NT_FILE_NAME_OFFSET > self.bytes {
                self.exhausted = true;
                self.close();
                return None;
            }
            let base = self.buffer.as_ptr().cast::<u8>();
            let header = unsafe { base.add(offset).cast::<FILE_ID_EXTD_DIR_INFORMATION>() };
            // The filesystem naturally aligns its records, but reading each
            // field through an unaligned load keeps this sound for any
            // provider that packs the buffer.
            let next_entry_offset =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).NextEntryOffset)) };
            let creation_time =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).CreationTime)) };
            let last_write_time =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).LastWriteTime)) };
            let end_of_file =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).EndOfFile)) };
            let attributes =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileAttributes)) };
            let file_name_length =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileNameLength)) };
            let reparse_point_tag =
                unsafe { ptr::read_unaligned(ptr::addr_of!((*header).ReparsePointTag)) };

            let name_start = offset + NT_FILE_NAME_OFFSET;
            let name_bytes = file_name_length as usize;
            let name_end = name_start.checked_add(name_bytes);
            if name_bytes % 2 != 0
                || name_start % 2 != 0
                || name_end.is_none_or(|end| end > self.bytes)
            {
                self.exhausted = true;
                self.close();
                return None;
            }

            let next = if next_entry_offset == 0 {
                self.bytes
            } else {
                let step = next_entry_offset as usize;
                match offset.checked_add(step) {
                    Some(next) if step >= NT_FILE_NAME_OFFSET && next <= self.bytes => next,
                    _ => {
                        self.exhausted = true;
                        self.close();
                        return None;
                    }
                }
            };
            self.offset = next;

            let name_len = name_bytes / 2;
            // SAFETY: the name range was bounds-checked above, the base is
            // 8-byte aligned and the start offset is checked even.
            let name = unsafe {
                slice::from_raw_parts(base.add(name_start).cast::<u16>(), name_len)
            };
            if is_dot_name(name) {
                continue;
            }

            let reparse_tag = if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                reparse_point_tag
            } else {
                0
            };
            return Some(FindEntry {
                name,
                attributes,
                reparse_tag,
                size: end_of_file as u64,
                modified: filetime_from_intervals(last_write_time),
                created: filetime_from_intervals(creation_time),
            });
        }
    }

    /// Fetches the next buffer page. `Ok(())` with no entries marks the walk
    /// exhausted; an error is a failed query (the first one triggers fallback).
    fn query_page(&mut self) -> Result<(), NTSTATUS> {
        let Some(handle) = self.handle else {
            self.exhausted = true;
            return Ok(());
        };
        let mut star = [b'*' as u16];
        let pattern = UNICODE_STRING {
            Length: 2,
            MaximumLength: 2,
            Buffer: PWSTR(star.as_mut_ptr()),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        let restart = self.first_query;
        self.first_query = false;
        // SAFETY: `handle` is a live directory handle; `pattern` outlives the
        // call; `buffer` is a writable, 8-byte-aligned 1 MiB allocation; and
        // `io_status` is a valid out-parameter.
        let status = unsafe {
            NtQueryDirectoryFileEx(
                handle,
                None,
                None,
                None,
                &mut io_status,
                self.buffer.as_mut_ptr().cast(),
                NT_QUERY_BUFFER_BYTES as u32,
                FileIdExtdDirectoryInformation,
                if restart { NT_RESTART_SCAN } else { 0 },
                Some(&pattern),
            )
        };
        if status == STATUS_NO_MORE_FILES || status == STATUS_NO_SUCH_FILE {
            self.exhausted = true;
            self.bytes = 0;
            self.offset = 0;
            self.close();
            return Ok(());
        }
        if status != STATUS_BUFFER_OVERFLOW && status.0 < 0 {
            return Err(status);
        }
        let bytes = io_status.Information;
        if bytes > NT_QUERY_BUFFER_BYTES {
            return Err(STATUS_UNSUCCESSFUL);
        }
        self.bytes = bytes;
        self.offset = 0;
        if bytes < NT_FILE_NAME_OFFSET {
            self.exhausted = true;
            self.close();
        }
        Ok(())
    }

    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: the handle came from CreateFileW and is closed once here.
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

impl Drop for NtDirectory {
    fn drop(&mut self) {
        self.close();
        recycle_nt_buffer(std::mem::take(&mut self.buffer));
    }
}

/// One entry of an already-open directory handle. Owned so the shared query
/// buffer returns to the thread-local pool before the caller walks the list.
pub(crate) struct OwnedEntry {
    pub(crate) name: Vec<u16>,
    pub(crate) attributes: u32,
    pub(crate) reparse_tag: u32,
}

impl OwnedEntry {
    pub(crate) fn is_directory(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    /// Same reparse-tag rule as [`FindEntry::is_symlink`].
    pub(crate) fn is_symlink(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            && self.reparse_tag & IO_REPARSE_TAG_NAME_SURROGATE != 0
    }
}

/// Lists every entry of a directory handle opened for `FILE_LIST_DIRECTORY`.
///
/// The recursive delete / property passes open each child relative to its
/// parent handle, so they cannot use [`FindEntries::open`] (which takes a
/// path): this is the same `NtQueryDirectoryFileEx` walk over the handle they
/// already hold, returning owned names and attributes.
///
/// `FileIdExtdDirectoryInformation` is tried first; a provider that refuses
/// that class on the first query (FAT/exFAT lack the 128-bit file ID) retries
/// with `FileFullDirectoryInformation`. That record has no reparse tag, so a
/// reparse point met there is treated as a link rather than followed.
pub(crate) fn list_directory_handle(handle: HANDLE) -> io::Result<Vec<OwnedEntry>> {
    let mut buffer = take_nt_buffer();
    let result = list_directory_handle_with(handle, &mut buffer);
    recycle_nt_buffer(buffer);
    result
}

fn list_directory_handle_with(handle: HANDLE, buffer: &mut [u64]) -> io::Result<Vec<OwnedEntry>> {
    let mut entries = Vec::new();
    let mut first = true;
    let mut use_full = false;
    loop {
        let mut star = [b'*' as u16];
        let pattern = UNICODE_STRING {
            Length: 2,
            MaximumLength: 2,
            Buffer: PWSTR(star.as_mut_ptr()),
        };
        let mut io_status = IO_STATUS_BLOCK::default();
        // SAFETY: `handle` is a live directory handle; `pattern` outlives the
        // call; `buffer` is a writable, 8-byte-aligned allocation; and
        // `io_status` is a valid out-parameter.
        let status = unsafe {
            NtQueryDirectoryFileEx(
                handle,
                None,
                None,
                None,
                &mut io_status,
                buffer.as_mut_ptr().cast(),
                NT_QUERY_BUFFER_BYTES as u32,
                if use_full {
                    FileFullDirectoryInformation
                } else {
                    FileIdExtdDirectoryInformation
                },
                if first { NT_RESTART_SCAN } else { 0 },
                Some(&pattern),
            )
        };
        if !use_full
            && first
            && matches!(
                status,
                STATUS_INVALID_PARAMETER | STATUS_INVALID_INFO_CLASS | STATUS_NOT_SUPPORTED
            )
        {
            use_full = true;
            continue;
        }
        if status == STATUS_NO_MORE_FILES || status == STATUS_NO_SUCH_FILE {
            break;
        }
        if status != STATUS_BUFFER_OVERFLOW && status.0 < 0 {
            // SAFETY: `status` is an NTSTATUS returned by the query.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(io_error(code));
        }
        let bytes = io_status.Information;
        if bytes as usize > NT_QUERY_BUFFER_BYTES {
            return Err(io_error(windows::Win32::Foundation::ERROR_INVALID_DATA.0));
        }
        let bytes = bytes as usize;
        if bytes == 0 {
            break;
        }
        let base = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        while offset < bytes {
            let parsed = if use_full {
                parse_full_dir_record(base, offset, bytes)
            } else {
                parse_extd_dir_record(base, offset, bytes)
            };
            let Some((next, entry)) = parsed else {
                break;
            };
            if let Some(entry) = entry {
                entries.push(entry);
            }
            if next <= offset || next >= bytes {
                break;
            }
            offset = next;
        }
        first = false;
    }
    Ok(entries)
}

fn parse_extd_dir_record(
    base: *const u8,
    offset: usize,
    bytes: usize,
) -> Option<(usize, Option<OwnedEntry>)> {
    if offset + NT_FILE_NAME_OFFSET > bytes {
        return None;
    }
    // SAFETY: the header range was bounds-checked above; fields are read
    // unaligned because the buffer is a byte view.
    let header = unsafe { base.add(offset).cast::<FILE_ID_EXTD_DIR_INFORMATION>() };
    let next_entry_offset =
        unsafe { ptr::read_unaligned(ptr::addr_of!((*header).NextEntryOffset)) } as usize;
    let attributes = unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileAttributes)) };
    let name_length =
        unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileNameLength)) } as usize;
    let tag = unsafe { ptr::read_unaligned(ptr::addr_of!((*header).ReparsePointTag)) };
    let name_start = offset + NT_FILE_NAME_OFFSET;
    // SAFETY: the name range is bounds-checked below before slicing.
    let name_end = name_start.checked_add(name_length)?;
    if name_length % 2 != 0 || name_start % 2 != 0 || name_end > bytes {
        return None;
    }
    let next = if next_entry_offset == 0 {
        bytes
    } else {
        let candidate = offset.checked_add(next_entry_offset)?;
        if next_entry_offset < NT_FILE_NAME_OFFSET || candidate > bytes {
            return None;
        }
        candidate
    };
    // SAFETY: the name slice is in bounds, aligned, and even-length.
    let name =
        unsafe { slice::from_raw_parts(base.add(name_start).cast::<u16>(), name_length / 2) };
    let entry = (!is_dot_name(name)).then(|| {
        let reparse_tag = if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            tag
        } else {
            0
        };
        OwnedEntry {
            name: name.to_vec(),
            attributes,
            reparse_tag,
        }
    });
    Some((next, entry))
}

fn parse_full_dir_record(
    base: *const u8,
    offset: usize,
    bytes: usize,
) -> Option<(usize, Option<OwnedEntry>)> {
    if offset + NT_FULL_DIR_NAME_OFFSET > bytes {
        return None;
    }
    // SAFETY: the header range was bounds-checked above; fields are read
    // unaligned because the buffer is a byte view.
    let header = unsafe { base.add(offset).cast::<FILE_FULL_DIR_INFORMATION>() };
    let next_entry_offset =
        unsafe { ptr::read_unaligned(ptr::addr_of!((*header).NextEntryOffset)) } as usize;
    let attributes = unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileAttributes)) };
    let name_length =
        unsafe { ptr::read_unaligned(ptr::addr_of!((*header).FileNameLength)) } as usize;
    let name_start = offset + NT_FULL_DIR_NAME_OFFSET;
    let name_end = name_start.checked_add(name_length)?;
    if name_length % 2 != 0 || name_start % 2 != 0 || name_end > bytes {
        return None;
    }
    let next = if next_entry_offset == 0 {
        bytes
    } else {
        let candidate = offset.checked_add(next_entry_offset)?;
        if next_entry_offset < NT_FULL_DIR_NAME_OFFSET || candidate > bytes {
            return None;
        }
        candidate
    };
    // SAFETY: the name slice is in bounds, aligned, and even-length.
    let name =
        unsafe { slice::from_raw_parts(base.add(name_start).cast::<u16>(), name_length / 2) };
    let entry = (!is_dot_name(name)).then(|| OwnedEntry {
        name: name.to_vec(),
        attributes,
        // No reparse tag in this record: a reparse point is treated as a link
        // so a walk never follows it on a filesystem that answered here.
        reparse_tag: if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            IO_REPARSE_TAG_NAME_SURROGATE
        } else {
            0
        },
    });
    Some((next, entry))
}

/// The original `FindFirstFileExW(LARGE_FETCH)` walk, used when the NT query
/// cannot open the directory or the volume refuses the information class.
struct FindDirectory {
    handle: Option<HANDLE>,
    data: WIN32_FIND_DATAW,
    first: bool,
}

impl FindDirectory {
    fn open(directory: &Path) -> io::Result<Self> {
        let pattern = search_pattern(directory);
        let mut first = WIN32_FIND_DATAW::default();

        // SAFETY: `pattern` is NUL-terminated and outlives the call; `first` is
        // a correctly-sized out-parameter; `FindExSearchNameMatch` documents
        // that no search filter is read.
        let opened = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                (&raw mut first).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };

        match opened {
            Ok(handle) => {
                super::thread_qos::mark_handle_low_io_priority(handle);
                Ok(Self {
                    handle: Some(handle),
                    data: first,
                    first: true,
                })
            }
            Err(_) => {
                // SAFETY: reading the calling thread's last error is always sound.
                let code = unsafe { GetLastError() };
                if code == ERROR_FILE_NOT_FOUND {
                    // The wildcard matched nothing: an empty directory, not a
                    // failure. A nonexistent path answers `ERROR_PATH_NOT_FOUND`
                    // instead and keeps its error.
                    Ok(Self {
                        handle: None,
                        data: WIN32_FIND_DATAW::default(),
                        first: false,
                    })
                } else {
                    Err(io_error(code.0))
                }
            }
        }
    }

    fn next_entry(&mut self) -> Option<FindEntry<'_>> {
        if self.first {
            self.first = false;
            if !is_dot_entry(&self.data) {
                return Some(FindEntry::from_win32(&self.data));
            }
        }

        let handle = self.handle?;
        loop {
            // SAFETY: `handle` came from `FindFirstFileExW` and is open until
            // `close`; `data` is a correctly-sized out-parameter.
            match unsafe { FindNextFileW(handle, &raw mut self.data) } {
                Ok(()) => {
                    if !is_dot_entry(&self.data) {
                        return Some(FindEntry::from_win32(&self.data));
                    }
                }
                Err(_) => {
                    // `ERROR_NO_MORE_FILES` is exhaustion; any other code is a
                    // mid-walk failure. Both end the iteration.
                    self.close();
                    return None;
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: the handle is ours and this is the only place it is
            // closed — `Drop` closes whatever is left.
            unsafe {
                let _ = FindClose(handle);
            }
        }
    }
}

impl Drop for FindDirectory {
    fn drop(&mut self) {
        self.close();
    }
}

/// One entry, normalized from either `FILE_ID_EXTD_DIR_INFORMATION` or
/// `WIN32_FIND_DATAW`. The name is the raw UTF-16 units without a terminator.
pub(crate) struct FindEntry<'a> {
    name: &'a [u16],
    attributes: u32,
    reparse_tag: u32,
    size: u64,
    modified: FILETIME,
    created: FILETIME,
}

impl<'a> FindEntry<'a> {
    fn from_win32(data: &'a WIN32_FIND_DATAW) -> Self {
        let end = data
            .cFileName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.cFileName.len());
        let attributes = data.dwFileAttributes;
        Self {
            name: &data.cFileName[..end],
            attributes,
            reparse_tag: if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                data.dwReserved0
            } else {
                0
            },
            size: ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64,
            modified: data.ftLastWriteTime,
            created: data.ftCreationTime,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_entry(
        name: &'a [u16],
        attributes: u32,
        reparse_tag: u32,
        size: u64,
    ) -> Self {
        Self {
            name,
            attributes,
            reparse_tag: if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                reparse_tag
            } else {
                0
            },
            size,
            modified: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            created: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
        }
    }

    pub(crate) fn name_units(&self) -> &[u16] {
        self.name
    }

    /// The entry's name as an OS string. Owned because Windows has no borrowed
    /// `&OsStr` view of a `[u16]`.
    pub(crate) fn name(&self) -> OsString {
        OsString::from_wide(self.name)
    }

    pub(crate) fn attributes(&self) -> u32 {
        self.attributes
    }

    pub(crate) fn is_directory(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    /// Whether this is a reparse point, without deciding whether it redirects.
    pub(crate) fn is_reparse_point(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }

    /// Whether `std`'s `FileType::is_symlink` would answer true: a reparse
    /// point whose tag is a name surrogate.
    pub(crate) fn is_symlink(&self) -> bool {
        self.is_reparse_point() && self.reparse_tag & IO_REPARSE_TAG_NAME_SURROGATE != 0
    }

    /// Bytes for a file; the field is zero for a directory, which callers that
    /// sum sizes ignore anyway.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn modified_millis(&self) -> Option<u64> {
        filetime_millis(&self.modified)
    }

    pub(crate) fn created_millis(&self) -> Option<u64> {
        filetime_millis(&self.created)
    }
}

fn filetime_from_intervals(intervals: i64) -> FILETIME {
    let intervals = u64::try_from(intervals).unwrap_or(0);
    FILETIME {
        dwLowDateTime: intervals as u32,
        dwHighDateTime: (intervals >> 32) as u32,
    }
}

fn is_dot_name(name: &[u16]) -> bool {
    name == [0x2E] || name == [0x2E, 0x2E]
}

/// A `FILETIME` as milliseconds since the Unix epoch — the same answer
/// `local::directory::modified_at_millis` computes from `Metadata`, including
/// the `None` for a timestamp before the epoch.
pub(crate) fn filetime_millis(written: &FILETIME) -> Option<u64> {
    let intervals = ((written.dwHighDateTime as u64) << 32) | written.dwLowDateTime as u64;

    intervals
        .checked_sub(FILETIME_UNIX_EPOCH)
        .map(|since_epoch| since_epoch / 10_000)
}

/// Reads UTF-16 code units from either a native `[u16]` slice or a little-endian
/// byte buffer, so the lossy decoder below exists once for both directory
/// records and USN journal records.
trait Utf16Source {
    fn len(&self) -> usize;
    fn unit(&self, index: usize) -> u16;
}

impl Utf16Source for &[u16] {
    #[inline(always)]
    fn len(&self) -> usize {
        <[u16]>::len(self)
    }

    #[inline(always)]
    fn unit(&self, index: usize) -> u16 {
        self[index]
    }
}

struct Utf16LeBytes<'a>(&'a [u8]);

impl Utf16Source for Utf16LeBytes<'_> {
    #[inline(always)]
    fn len(&self) -> usize {
        self.0.len() / 2
    }

    #[inline(always)]
    fn unit(&self, index: usize) -> u16 {
        let offset = index * 2;
        u16::from_le_bytes([self.0[offset], self.0[offset + 1]])
    }
}

/// Decodes UTF-16 code units exactly like `String::from_utf16_lossy`, with a
/// single pass that writes ASCII runs straight to bytes and encodes surrogate
/// pairs / BMP scalars without going through `char::decode_utf16`.
///
/// Directory listings on Windows allocate one name per entry; the standard
/// decoder's per-code-unit iterator and `String::push` checks showed up as
/// ~10% of the walk on mixed-name directories (and ~3% on all-CJK names).
pub(crate) fn utf16_to_string_lossy(units: &[u16]) -> String {
    decode_utf16_lossy(units)
}

/// The little-endian byte form USN records carry. An odd trailing byte is
/// ignored, matching the `chunks_exact(2)` decoding `decode_name` used before.
pub(crate) fn utf16le_bytes_to_string_lossy(bytes: &[u8]) -> String {
    decode_utf16_lossy(Utf16LeBytes(bytes))
}

fn decode_utf16_lossy<S: Utf16Source>(units: S) -> String {
    let len = units.len();
    // One byte per ASCII unit covers the common case; the small extra room
    // avoids the first growth when a name contains non-ASCII characters.
    let mut bytes = Vec::with_capacity(len + len / 8);
    let mut index = 0;

    while index < len {
        let unit = units.unit(index);
        if unit < 0x80 {
            bytes.push(unit as u8);
            index += 1;
            while index < len {
                let next = units.unit(index);
                if next >= 0x80 {
                    break;
                }
                bytes.push(next as u8);
                index += 1;
            }
        } else if unit < 0x800 {
            bytes.push(0xC0 | (unit >> 6) as u8);
            bytes.push(0x80 | (unit & 0x3F) as u8);
            index += 1;
        } else if (0xD800..=0xDBFF).contains(&unit) {
            let low = if index + 1 < len {
                units.unit(index + 1)
            } else {
                0
            };
            if (0xDC00..=0xDFFF).contains(&low) {
                let codepoint =
                    0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                bytes.push(0xF0 | (codepoint >> 18) as u8);
                bytes.push(0x80 | ((codepoint >> 12) & 0x3F) as u8);
                bytes.push(0x80 | ((codepoint >> 6) & 0x3F) as u8);
                bytes.push(0x80 | (codepoint & 0x3F) as u8);
                index += 2;
            } else {
                bytes.extend_from_slice(b"\xEF\xBF\xBD");
                index += 1;
            }
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            bytes.extend_from_slice(b"\xEF\xBF\xBD");
            index += 1;
        } else {
            bytes.push(0xE0 | (unit >> 12) as u8);
            bytes.push(0x80 | ((unit >> 6) & 0x3F) as u8);
            bytes.push(0x80 | (unit & 0x3F) as u8);
            index += 1;
        }
    }

    // SAFETY: every branch above writes only a valid UTF-8 encoding: ASCII
    // (< 0x80), 2-byte (< 0x800), 3-byte excluding surrogates, valid surrogate
    // pairs, or the 3-byte U+FFFD replacement character.
    unsafe { String::from_utf8_unchecked(bytes) }
}

/// `std` skips the `.` and `..` entries `FindFirstFileExW` reports, by looking at
/// the first three UTF-16 units of the name.
fn is_dot_entry(data: &WIN32_FIND_DATAW) -> bool {
    matches!(&data.cFileName[0..3], [0x2E, 0, ..] | [0x2E, 0x2E, 0, ..])
}

/// The `directory\*` pattern to search, in a verbatim spelling.
///
/// The mapping is `std`'s own (`get_long_path`, the `prefer_verbatim` branch): a
/// drive path gets `\\?\`, a UNC path becomes `\\?\UNC\`, a device path
/// (`\\.\`) is dereferenced to `\\?\`, and something already verbatim is left
/// alone. `std` only takes that branch for long paths because it has to call
/// `GetFullPathNameW` first; here a path that is already absolute can take the
/// prefix unconditionally — which is also what keeps a directory past `MAX_PATH`
/// readable through this walk. A relative path cannot be verbatim and is passed
/// through as the OS expects it.
fn verbatim_path(directory: &Path) -> Vec<u16> {
    const SEPARATOR: u16 = b'\\' as u16;
    const ALT_SEPARATOR: u16 = b'/' as u16;
    const COLON: u16 = b':' as u16;
    const QUERY: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;

    let units: Vec<u16> = directory.as_os_str().encode_wide().collect();
    let mut path = Vec::with_capacity(units.len() + 8);

    match units.as_slice() {
        // Already verbatim, or in the NT namespace.
        [SEPARATOR, SEPARATOR, QUERY, SEPARATOR, ..] | [SEPARATOR, QUERY, QUERY, SEPARATOR, ..] => {
            path.extend_from_slice(&units)
        }
        // `\\.\C:\...` names the volume directly, which `\\?\` also does.
        [SEPARATOR, SEPARATOR, DOT, SEPARATOR, rest @ ..] => {
            path.extend_from_slice(&[SEPARATOR, SEPARATOR, QUERY, SEPARATOR]);
            path.extend_from_slice(rest);
        }
        // `\\server\share` is `\\?\UNC\server\share`.
        [SEPARATOR, SEPARATOR, rest @ ..] => {
            path.extend(b"\\\\?\\UNC\\".iter().map(|&byte| u16::from(byte)));
            path.extend_from_slice(rest);
        }
        // `C:\...`: the drive-absolute spelling, which is the one a verbatim
        // prefix applies to.
        [drive, COLON, SEPARATOR, ..] if *drive != SEPARATOR && *drive != ALT_SEPARATOR => {
            path.extend_from_slice(&[SEPARATOR, SEPARATOR, QUERY, SEPARATOR]);
            path.extend_from_slice(&units);
        }
        // Anything else is relative and cannot be verbatim; it is passed through
        // as the OS expects it.
        _ => path.extend_from_slice(&units),
    }

    path
}

/// The `directory\*` pattern for the `FindFirstFileExW` fallback.
fn search_pattern(directory: &Path) -> Vec<u16> {
    let mut pattern = verbatim_path(directory);
    if !matches!(pattern.last(), Some(&unit) if unit == b'\\' as u16 || unit == b'/' as u16) {
        pattern.push(b'\\' as u16);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);
    pattern
}

/// The NUL-terminated directory path `CreateFileW` opens for the NT walk.
/// `\\.\C:` becomes `\\?\C:` above; the root needs its separator or
/// `CreateFileW` refuses the bare volume spelling.
pub(crate) fn open_path(directory: &Path) -> Vec<u16> {
    let mut path = verbatim_path(directory);
    if path.last() == Some(&(b':' as u16))
        && path.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])
    {
        path.push(b'\\' as u16);
    }
    path.push(0);
    path
}

pub(crate) fn io_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(spelling: &str) -> Vec<u16> {
        let mut units: Vec<u16> = spelling.encode_utf16().collect();
        units.push(0);
        units
    }

    /// The mapping has to be `std`'s, or a traversal would look in a different
    /// place than the rest of the app does.
    #[test]
    fn spells_the_search_pattern_the_way_std_does() {
        let pattern = |spelling: &str| search_pattern(Path::new(spelling));

        assert_eq!(pattern(r"C:\dir"), wide(r"\\?\C:\dir\*"));
        assert_eq!(pattern(r"C:\"), wide(r"\\?\C:\*"));
        assert_eq!(pattern(r"C:\dir\nested"), wide(r"\\?\C:\dir\nested\*"));

        // Already verbatim, and the NT namespace, are left alone.
        assert_eq!(pattern(r"\\?\C:\dir"), wide(r"\\?\C:\dir\*"));
        assert_eq!(pattern(r"\??\C:\dir"), wide(r"\??\C:\dir\*"));

        // A UNC share cannot carry a drive prefix.
        assert_eq!(pattern(r"\\server\share"), wide(r"\\?\UNC\server\share\*"));
        assert_eq!(
            pattern(r"\\server\share\dir"),
            wide(r"\\?\UNC\server\share\dir\*")
        );

        // A device path names the volume directly, which `\\?\` also does.
        assert_eq!(pattern(r"\\.\C:"), wide(r"\\?\C:\*"));

        // Relative, which cannot be verbatim, is passed through as the OS wants.
        assert_eq!(pattern(r"dir\sub"), wide(r"dir\sub\*"));
        assert_eq!(pattern("dir"), wide(r"dir\*"));
    }

    #[test]
    fn skips_the_dot_entries_the_os_reports() {
        let named = |name: &str| {
            let mut data = WIN32_FIND_DATAW::default();
            for (slot, unit) in data.cFileName.iter_mut().zip(name.encode_utf16()) {
                *slot = unit;
            }
            data
        };

        assert!(is_dot_entry(&named(".")));
        assert!(is_dot_entry(&named("..")));
        assert!(!is_dot_entry(&named(".hidden")));
        assert!(!is_dot_entry(&named("name")));
    }

    /// A timestamp before the Unix epoch is `None`, not a wrapped number: `std`
    /// reports `duration_since(UNIX_EPOCH)` failing, and the row keeps that.
    #[test]
    fn reads_modification_times_like_the_std_walk() {
        let at = |intervals: u64| FILETIME {
            dwLowDateTime: intervals as u32,
            dwHighDateTime: (intervals >> 32) as u32,
        };

        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH)), Some(0));
        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH + 12_345)), Some(1));
        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH - 1)), None);
        assert_eq!(filetime_millis(&at(0)), None);
    }

    /// Opening and walking a real directory agrees with `read_dir`, including
    /// the dot entries the OS reports.
    #[test]
    fn walks_a_real_directory_against_the_std_iterator() {
        let directory = std::env::temp_dir().join(format!("dae-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("sub")).expect("create fixture");
        std::fs::write(directory.join("file.txt"), b"hello").expect("write fixture");

        let mut found = Vec::new();
        let mut entries = FindEntries::open(&directory).expect("open the fixture");
        while let Some(entry) = entries.next_entry() {
            found.push((
                entry.name().to_string_lossy().into_owned(),
                entry.is_directory(),
                entry.size(),
            ));
        }
        found.sort();

        assert_eq!(
            found,
            vec![
                ("file.txt".to_owned(), false, 5),
                ("sub".to_owned(), true, 0),
            ]
        );

        std::fs::remove_dir_all(directory).expect("remove fixture");
    }

    /// The primary walk must really be the NT query, not a silent fallback to
    /// `FindFirstFileExW`: open a normal directory through `NtDirectory` and
    /// read its entries.
    #[test]
    fn the_nt_query_walk_opens_and_reads_a_directory() {
        let directory =
            std::env::temp_dir().join(format!("dae-find-nt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create fixture");
        std::fs::write(directory.join("file.txt"), b"hello").expect("write fixture");

        let mut entries =
            NtDirectory::open(&directory).expect("the NT directory query opens a normal directory");
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry() {
            names.push(entry.name().to_string_lossy().into_owned());
        }
        assert_eq!(names, vec!["file.txt".to_owned()]);

        drop(entries);
        std::fs::remove_dir_all(directory).expect("remove fixture");
    }

    /// The fallback must spell every field exactly like the NT walk; it is what
    /// FAT/exFAT, unsupported providers and error paths still use.
    #[test]
    fn the_find_fallback_matches_the_nt_walk() {
        let directory =
            std::env::temp_dir().join(format!("dae-find-parity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("sub")).expect("create fixture");
        std::fs::write(directory.join("报告.txt"), b"hello").expect("write fixture");

        let describe = |entries: &mut FindEntries| {
            let mut rows = Vec::new();
            while let Some(entry) = entries.next_entry() {
                rows.push((
                    entry.name().to_string_lossy().into_owned(),
                    entry.attributes(),
                    entry.size(),
                    entry.modified_millis(),
                    entry.created_millis(),
                ));
            }
            rows.sort();
            rows
        };

        let mut nt = FindEntries {
            backend: Backend::Nt(
                NtDirectory::open(&directory).expect("the NT walk opens the fixture"),
            ),
        };
        let nt_rows = describe(&mut nt);
        let mut find = FindEntries {
            backend: Backend::Find(
                FindDirectory::open(&directory).expect("the find fallback opens the fixture"),
            ),
        };
        let find_rows = describe(&mut find);
        assert_eq!(nt_rows, find_rows);

        drop(nt);
        drop(find);
        std::fs::remove_dir_all(directory).expect("remove fixture");
    }

    /// The shared decoder must agree byte-for-byte with `String::from_utf16_lossy`
    /// on every BMP unit, surrogate boundary pairs, and mixed text — including
    /// the little-endian byte path USN records take.
    #[test]
    fn utf16_decoding_matches_std_lossy_for_every_single_unit_and_surrogate_pair() {
        for unit in 0..=u16::MAX {
            assert_eq!(
                utf16_to_string_lossy(&[unit]),
                String::from_utf16_lossy(&[unit]),
                "single unit {unit:#06X}"
            );
        }

        let boundaries = [
            0x0000, 0x007F, 0x0080, 0x07FF, 0x0800, 0xD7FF, 0xD800, 0xDBFF, 0xDC00, 0xDFFF,
            0xE000, 0xFFFF,
        ];
        for &first in &boundaries {
            for &second in &boundaries {
                assert_eq!(
                    utf16_to_string_lossy(&[first, second]),
                    String::from_utf16_lossy(&[first, second]),
                    "pair {first:#06X} {second:#06X}"
                );
            }
        }

        let mixed: &[&[u16]] = &[
            &[],
            &[0xD83D, 0xDE00],         // 😀
            &[0xD800, 0xD83D, 0xDE00], // lone high then a valid pair
            &[0xDC00, 0xD800],         // lone low then a lone high
            &[0x6587, 0x4EF6, 0x2D, 0x31, 0x32, 0x33, 0x2E, 0x74, 0x78, 0x74], // 文件-123.txt
            &[0x00E9, 0x00E8, 0x20AC, 0x0000],
        ];
        for units in mixed {
            let expected = String::from_utf16_lossy(units);
            assert_eq!(utf16_to_string_lossy(units), expected, "units {units:?}");

            let mut bytes = Vec::with_capacity(units.len() * 2 + 1);
            for &unit in *units {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(utf16le_bytes_to_string_lossy(&bytes), expected);
            // A stray trailing byte is ignored, as `chunks_exact(2)` did.
            bytes.push(0xFF);
            assert_eq!(utf16le_bytes_to_string_lossy(&bytes), expected);
        }
    }
}
