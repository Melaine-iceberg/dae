//! Directory-relative NT operations for the recursive Windows passes.
//!
//! Windows has no `openat`/`unlinkat`, but `NtOpenFile` takes an
//! `OBJECT_ATTRIBUTES.RootDirectory`: naming a child relative to its parent
//! handle skips the full-path reparse `CreateFileW`/`SetFileAttributesW` pay
//! on every entry of a deep tree. The recursive delete and recursive property
//! walk hold each directory's handle while they visit its entries, so these
//! helpers are the ones they use; the main listing stays on the shared path
//! walk in [`super::windows_find`].

use super::windows_find::{OwnedEntry, io_error, list_directory_handle, open_path};
use std::io;
use std::mem::size_of;
use std::path::Path;
use std::ptr;
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FileBasicInfo,
    FileDispositionInfoEx, OPEN_EXISTING, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::PCWSTR;

/// An open directory handle usable as `RootDirectory` for child opens.
///
/// Shared across the rayon workers of a recursive delete: a kernel handle is a
/// value the object manager can take as `RootDirectory` from several threads,
/// and these methods never mutate per-handle state.
pub(crate) struct DirHandle {
    handle: HANDLE,
}

// SAFETY: the handle value is passed to kernel calls from any thread; the
// object manager owns the per-handle state and synchronizes concurrent opens.
unsafe impl Send for DirHandle {}
unsafe impl Sync for DirHandle {}

impl DirHandle {
    /// Opens `directory` for listing with a verbatim path. Errors use the
    /// calling thread's last error, which is the same raw Win32 code the
    /// shared path walk reports for a missing/denied root.
    pub(crate) fn open_root(directory: &Path) -> io::Result<Self> {
        let path = open_path(directory);
        // SAFETY: `path` is NUL-terminated and outlives the call.
        let opened = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        match opened {
            Ok(handle) => Ok(Self { handle }),
            Err(_) => {
                // SAFETY: reading the calling thread's last error is always sound.
                let code = unsafe { GetLastError() };
                Err(io_error(code.0))
            }
        }
    }

    /// Opens a child directory relative to this handle, with
    /// `FILE_OPEN_REPARSE_POINT` so a link is never followed.
    pub(crate) fn open_dir(&self, name: &[u16]) -> io::Result<Self> {
        let handle = open_at(
            self.handle,
            name,
            FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
            FILE_OPEN_REPARSE_POINT.0 | FILE_DIRECTORY_FILE.0 | FILE_SYNCHRONOUS_IO_NONALERT.0,
        )?;
        Ok(Self { handle })
    }

    /// Every entry of this directory, owned so the query buffer is returned
    /// before the walk descends.
    pub(crate) fn entries(&self) -> io::Result<Vec<OwnedEntry>> {
        list_directory_handle(self.handle)
    }

    /// Unlinks a child with POSIX semantics (`FileDispositionInfoEx`): the
    /// name leaves the namespace immediately, and a read-only file still
    /// refuses because `IGNORE_READONLY_ATTRIBUTE` is not set. `is_link`
    /// opens the reparse point itself rather than its target.
    pub(crate) fn delete_child(&self, name: &[u16], is_dir: bool, is_link: bool) -> io::Result<()> {
        let mut options = FILE_OPEN_REPARSE_POINT.0 | FILE_SYNCHRONOUS_IO_NONALERT.0;
        if !is_link {
            options |= if is_dir {
                FILE_DIRECTORY_FILE.0
            } else {
                FILE_NON_DIRECTORY_FILE.0
            };
        }
        let handle = open_at(self.handle, name, DELETE.0 | SYNCHRONIZE.0, options)?;
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
            ),
        };
        // SAFETY: `handle` is a live handle, `info` is the correctly-sized
        // out-parameter for `FileDispositionInfoEx`, and both outlive the call.
        let result = unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfoEx,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        // SAFETY: the handle came from NtOpenFile and is closed exactly once.
        unsafe {
            let _ = CloseHandle(handle);
        }
        result.map_err(map_win32_error)
    }

    /// Replaces a child's DOS attributes through a handle opened relative to
    /// this directory. Timestamps stay zero, which `FileBasicInfo` treats as
    /// "leave unchanged"; only `FileAttributes` is written.
    pub(crate) fn set_child_attributes(
        &self,
        name: &[u16],
        is_dir: bool,
        flags: u32,
    ) -> io::Result<()> {
        let options = FILE_OPEN_REPARSE_POINT.0
            | FILE_SYNCHRONOUS_IO_NONALERT.0
            | if is_dir {
                FILE_DIRECTORY_FILE.0
            } else {
                FILE_NON_DIRECTORY_FILE.0
            };
        let handle = open_at(
            self.handle,
            name,
            FILE_WRITE_ATTRIBUTES.0 | SYNCHRONIZE.0,
            options,
        )?;
        let info = FILE_BASIC_INFO {
            FileAttributes: flags,
            ..Default::default()
        };
        // SAFETY: `handle` is a live handle opened for FILE_WRITE_ATTRIBUTES,
        // and `info` is the correctly-sized FileBasicInfo input.
        let result = unsafe {
            SetFileInformationByHandle(
                handle,
                FileBasicInfo,
                (&raw const info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        // SAFETY: the handle came from NtOpenFile and is closed exactly once.
        unsafe {
            let _ = CloseHandle(handle);
        }
        result.map_err(map_win32_error)
    }
}

impl Drop for DirHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW/NtOpenFile and is closed once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

fn share_all() -> u32 {
    (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0
}

fn open_at(root: HANDLE, name: &[u16], access: u32, options: u32) -> io::Result<HANDLE> {
    let length = name
        .len()
        .checked_mul(2)
        .and_then(|bytes| u16::try_from(bytes).ok())
        .filter(|bytes| *bytes > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid relative name"))?;
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: windows::core::PWSTR(name.as_ptr() as *mut u16),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root,
        ObjectName: &raw const unicode,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let mut handle = HANDLE::default();
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: `root` is a live directory handle, `unicode`/`attributes` and
    // the name bytes outlive the call, and `handle`/`io_status` are valid
    // out-parameters.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            access,
            &attributes,
            &mut io_status,
            share_all(),
            options,
        )
    };
    if status.0 < 0 {
        // SAFETY: `status` is the NTSTATUS returned by NtOpenFile.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io_error(code));
    }
    Ok(handle)
}

fn map_win32_error(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    if code & 0xFFFF_0000 == 0x8007_0000 {
        io_error(code & 0xFFFF)
    } else {
        io::Error::other(error.to_string())
    }
}
