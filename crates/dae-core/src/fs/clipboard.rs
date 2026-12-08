//! The system clipboard's file list.
//!
//! Explorer, chat apps and browser upload fields exchange files through
//! `CF_HDROP` plus the registered `Preferred DropEffect` format, not through a
//! window toolkit's own clipboard object. This module is the engine-free half
//! of that contract: it writes a path list in those two formats and reads it
//! back with the copy/cut/link marker resolved.
//!
//! Remote paths never reach the system clipboard — a `smb://` URL means
//! nothing to Explorer — so callers filter to local paths before writing and
//! keep their own mirror for the rest.

use super::error::FileSystemError;

/// What the copy source asked the paste target to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardEffect {
    Copy,
    Move,
    /// `DROPEFFECT_LINK`: the target should create shortcuts instead of
    /// transferring the files.
    Link,
}

/// A file list on the system clipboard, with the drop effect resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemClipboardFiles {
    pub paths: Vec<String>,
    pub effect: ClipboardEffect,
}

// Plain `DROPEFFECT_*` values so the mapping tests run on every host. The
// Windows module is the only non-test caller; other hosts compile the map out.
#[cfg(any(windows, test))]
const DROPEFFECT_COPY_VALUE: u32 = 1;
#[cfg(any(windows, test))]
const DROPEFFECT_MOVE_VALUE: u32 = 2;
#[cfg(any(windows, test))]
const DROPEFFECT_LINK_VALUE: u32 = 4;

#[cfg(any(windows, test))]
fn effect_from_drop_effect(value: u32) -> ClipboardEffect {
    match value {
        DROPEFFECT_MOVE_VALUE => ClipboardEffect::Move,
        DROPEFFECT_LINK_VALUE => ClipboardEffect::Link,
        _ => ClipboardEffect::Copy,
    }
}

#[cfg(any(windows, test))]
fn drop_effect_value(effect: ClipboardEffect) -> u32 {
    match effect {
        ClipboardEffect::Copy => DROPEFFECT_COPY_VALUE,
        ClipboardEffect::Move => DROPEFFECT_MOVE_VALUE,
        ClipboardEffect::Link => DROPEFFECT_LINK_VALUE,
    }
}

/// Places `paths` on the system clipboard as a file list carrying `effect`.
#[cfg(windows)]
pub fn write_files_to_clipboard(
    paths: &[String],
    effect: ClipboardEffect,
) -> Result<(), FileSystemError> {
    platform::write_files_to_clipboard(paths, effect)
}

/// Reads the file list the system clipboard holds, if it holds one.
#[cfg(windows)]
pub fn read_files_from_clipboard() -> Result<Option<SystemClipboardFiles>, FileSystemError> {
    platform::read_files_from_clipboard()
}

/// Materializes the virtual files another app put on the clipboard.
///
/// Outlook attachments, compressed-archive explorers and the shell's own
/// "copy as virtual file" providers publish `FileGroupDescriptorW` +
/// `FileContents` instead of `CF_HDROP`: there is no path to read, only a
/// promise of bytes. This drains that promise into a private temp directory and
/// answers with the files that now exist, so the normal paste engine can carry
/// them. Callers ask for it only when a paste is actually being attempted —
/// materializing an attachment on clipboard focus would download it for free.
#[cfg(windows)]
pub fn read_virtual_files_from_clipboard(
) -> Result<Option<SystemClipboardFiles>, FileSystemError> {
    platform::read_virtual_files_from_clipboard()
}

#[cfg(not(windows))]
pub fn read_virtual_files_from_clipboard(
) -> Result<Option<SystemClipboardFiles>, FileSystemError> {
    Ok(None)
}

/// The Qt shell is Windows-first; the other platforms still keep their
/// in-app clipboard, so a missing system integration only narrows paste.
#[cfg(not(windows))]
pub fn write_files_to_clipboard(
    _paths: &[String],
    _effect: ClipboardEffect,
) -> Result<(), FileSystemError> {
    Err(FileSystemError::Unsupported(
        "The system file clipboard is only implemented on Windows".into(),
    ))
}

#[cfg(not(windows))]
pub fn read_files_from_clipboard() -> Result<Option<SystemClipboardFiles>, FileSystemError> {
    Ok(None)
}

/// Windows' clipboard change counter. A paste compares it with the value
/// recorded when the in-app mirror was written to tell "the clipboard still
/// holds what this shell put there" from "another app changed it".
#[cfg(windows)]
pub fn clipboard_sequence() -> u32 {
    unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
pub fn clipboard_sequence() -> u32 {
    0
}

#[cfg(windows)]
mod platform {
    use std::time::Duration;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows::Win32::System::Com::{
        DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL, TYMED_ISTREAM,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
    use windows::core::{BOOL, PCWSTR};

    use super::{
        ClipboardEffect, SystemClipboardFiles, drop_effect_value, effect_from_drop_effect,
    };
    use crate::error::FileSystemError;

    const CLIPBOARD_OPEN_ATTEMPTS: usize = 10;
    const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(10);

    fn handle_from_global(global: HGLOBAL) -> HANDLE {
        HANDLE(global.0)
    }

    fn global_from_handle(handle: HANDLE) -> HGLOBAL {
        HGLOBAL(handle.0)
    }

    fn drop_from_handle(handle: HANDLE) -> HDROP {
        HDROP(handle.0)
    }

    /// Closes the clipboard when dropped, even on early returns.
    struct ClipboardSession;

    impl ClipboardSession {
        fn open() -> Result<Self, FileSystemError> {
            for _ in 0..CLIPBOARD_OPEN_ATTEMPTS {
                // Other apps can hold the clipboard briefly; retry a few times.
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Ok(Self);
                }
                std::thread::sleep(CLIPBOARD_RETRY_DELAY);
            }

            Err(FileSystemError::Internal(
                "Unable to open the system clipboard".into(),
            ))
        }
    }

    impl Drop for ClipboardSession {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    /// Allocates a movable global block and fills it. `GMEM_MOVEABLE` blocks
    /// must stay locked while writing, which this handles.
    fn alloc_filled(size: usize, fill: impl FnOnce(*mut u8)) -> Result<HGLOBAL, FileSystemError> {
        // `GMEM_ZEROINIT` keeps the `DROPFILES` fields this code does not set
        // (`pt`, `fNC`) at zero instead of whatever the heap last held.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size) }
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        let base = unsafe { GlobalLock(handle) }.cast::<u8>();
        if base.is_null() {
            unsafe {
                let _ = GlobalFree(Some(handle));
            }
            return Err(FileSystemError::Internal(
                "Unable to lock clipboard memory".into(),
            ));
        }

        fill(base);
        unsafe {
            let _ = GlobalUnlock(handle);
        }
        Ok(handle)
    }

    /// Builds a `CF_HDROP` block: a `DROPFILES` header followed by a
    /// double-null-terminated UTF-16 path list.
    fn build_file_drop_handle(paths: &[String]) -> Result<HGLOBAL, FileSystemError> {
        let mut wide: Vec<u16> = Vec::new();
        for path in paths {
            wide.extend(path.encode_utf16());
            wide.push(0);
        }
        wide.push(0);

        let header_size = std::mem::size_of::<DROPFILES>();
        let size = header_size + wide.len() * 2;
        alloc_filled(size, |base| unsafe {
            let header = base as *mut DROPFILES;
            (*header).pFiles = header_size as u32;
            (*header).fWide = BOOL(1);
            std::ptr::copy_nonoverlapping(
                wide.as_ptr().cast(),
                base.add(header_size),
                wide.len() * 2,
            );
        })
    }

    /// Reads the path list back out of a `CF_HDROP` handle. The handle belongs
    /// to the clipboard, so it is queried but not freed here.
    fn file_paths_from_drop_handle(drop: HDROP) -> Vec<String> {
        unsafe {
            let count = DragQueryFileW(drop, u32::MAX, None);
            let mut paths = Vec::with_capacity(count as usize);
            for index in 0..count {
                let length = DragQueryFileW(drop, index, None);
                let mut buffer = vec![0u16; length as usize + 1];
                let copied = DragQueryFileW(drop, index, Some(&mut buffer));
                paths.push(String::from_utf16_lossy(&buffer[..copied as usize]));
            }
            paths
        }
    }

    fn wide_null_terminated(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Explorer communicates the effect through a registered clipboard format
    /// holding a `DROPEFFECT` value.
    fn preferred_drop_effect_format() -> u32 {
        unsafe {
            RegisterClipboardFormatW(PCWSTR(
                wide_null_terminated("Preferred DropEffect").as_ptr(),
            ))
        }
    }

    pub(super) fn write_files_to_clipboard(
        paths: &[String],
        effect: ClipboardEffect,
    ) -> Result<(), FileSystemError> {
        if paths.is_empty() {
            return Err(FileSystemError::InvalidInput(
                "Choose at least one entry before copying".into(),
            ));
        }

        let files = build_file_drop_handle(paths)?;
        let effect_handle = alloc_filled(std::mem::size_of::<u32>(), |base| unsafe {
            (base as *mut u32).write(drop_effect_value(effect));
        })?;

        let session = ClipboardSession::open();
        if session.is_err() {
            unsafe {
                let _ = GlobalFree(Some(files));
                let _ = GlobalFree(Some(effect_handle));
            }
            return session.map(|_| ());
        }

        unsafe {
            if let Err(error) = EmptyClipboard() {
                let _ = GlobalFree(Some(files));
                let _ = GlobalFree(Some(effect_handle));
                return Err(FileSystemError::Internal(error.to_string()));
            }

            // Once SetClipboardData succeeds the system owns the handle.
            if let Err(error) = SetClipboardData(CF_HDROP.0 as u32, Some(handle_from_global(files)))
            {
                let _ = GlobalFree(Some(files));
                let _ = GlobalFree(Some(effect_handle));
                return Err(FileSystemError::Internal(error.to_string()));
            }

            let format = preferred_drop_effect_format();
            if format != 0
                && let Err(error) =
                    SetClipboardData(format, Some(handle_from_global(effect_handle)))
            {
                // The file list is already on the clipboard; a missing effect
                // marker only downgrades the paste to a copy.
                let _ = GlobalFree(Some(effect_handle));
                return Err(FileSystemError::Internal(error.to_string()));
            }
        }

        Ok(())
    }

    /// Registered names are the only stable identity for these formats.
    fn registered_format(name: &str) -> u32 {
        unsafe {
            RegisterClipboardFormatW(PCWSTR(
                wide_null_terminated(name).as_ptr(),
            ))
        }
    }

    /// One descriptor out of `FileGroupDescriptorW`, in the subset a paste
    /// needs.
    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct VirtualDescriptor {
        pub(super) name: String,
        pub(super) directory: bool,
    }

    /// Parses a `FILEGROUPDESCRIPTORW` block. Split from the clipboard call so
    /// the packed layout is testable without another application placing the
    /// format.
    pub(super) fn parse_virtual_descriptors(bytes: &[u8]) -> Vec<VirtualDescriptor> {
        use windows::Win32::UI::Shell::FILEDESCRIPTORW;

        let header = std::mem::size_of::<u32>();
        let stride = std::mem::size_of::<FILEDESCRIPTORW>();
        if bytes.len() < header {
            return Vec::new();
        }
        // SAFETY: the length check above guarantees the count reads inside the
        // block; each descriptor is length-checked before it is read.
        let count = unsafe { bytes.as_ptr().cast::<u32>().read_unaligned() };
        let mut descriptors = Vec::with_capacity(count.min(4096) as usize);
        for index in 0..count.min(4096) {
            let start = header + index as usize * stride;
            if start + stride > bytes.len() {
                break;
            }
            // SAFETY: the descriptor fits inside `bytes`.
            let descriptor = unsafe {
                bytes
                    .as_ptr()
                    .add(start)
                    .cast::<FILEDESCRIPTORW>()
                    .read_unaligned()
            };
            let name_units: [u16; 260] = descriptor.cFileName;
            let end = name_units
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(name_units.len());
            let name = String::from_utf16_lossy(&name_units[..end])
                .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
            if name.trim().is_empty() {
                continue;
            }
            descriptors.push(VirtualDescriptor {
                name,
                directory: descriptor.dwFileAttributes
                    & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY.0
                    != 0,
            });
        }
        descriptors
    }

    /// `cItems` descriptors the clipboard's file group carries, or `None` when
    /// that format is absent.
    fn virtual_descriptors(data: &IDataObject) -> Option<Vec<VirtualDescriptor>> {
        use windows::Win32::System::Ole::ReleaseStgMedium;

        let format = registered_format("FileGroupDescriptorW");
        if format == 0 {
            return None;
        }
        let format_etc = FORMATETC {
            cfFormat: format as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        // SAFETY: `format_etc` is a live local; the medium is released below.
        let mut medium: STGMEDIUM = unsafe { data.GetData(&format_etc) }.ok()?;

        let descriptors = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            // SAFETY: the medium holds an HGLOBAL owned by it, locked only
            // here and unlocked before the medium is released.
            unsafe {
                let base = GlobalLock(medium.u.hGlobal) as *const u8;
                if base.is_null() {
                    None
                } else {
                    let size = GlobalSize(medium.u.hGlobal);
                    let bytes = std::slice::from_raw_parts(base, size);
                    let descriptors = parse_virtual_descriptors(bytes);
                    let _ = GlobalUnlock(medium.u.hGlobal);
                    Some(descriptors)
                }
            }
        } else {
            None
        };
        // SAFETY: the medium came from `GetData` and is released once.
        unsafe { ReleaseStgMedium(&mut medium) };
        descriptors
    }

    /// Writes one descriptor's contents from `FileContents` at `index`. A
    /// provider may answer with a stream; a global block is the fallback the
    /// shell allows.
    fn write_virtual_content(
        data: &IDataObject,
        index: i64,
        destination: &std::path::Path,
    ) -> Result<(), FileSystemError> {
        use windows::Win32::System::Com::IStream;
        use windows::Win32::System::Ole::ReleaseStgMedium;

        let format = registered_format("FileContents");
        if format == 0 {
            return Err(FileSystemError::Unsupported(
                "fs.clipboard.virtual_format".into(),
            ));
        }
        let format_etc = FORMATETC {
            cfFormat: format as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index as i32,
            tymed: (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0) as u32,
        };
        // SAFETY: the format is a live local; the medium is released below.
        let mut medium = unsafe { data.GetData(&format_etc) }.map_err(|error| {
            FileSystemError::Internal(format!("fs.clipboard.virtual_contents: {error}"))
        })?;

        let mut sink = std::fs::File::create(destination).map_err(FileSystemError::from)?;
        if medium.tymed & TYMED_ISTREAM.0 as u32 != 0 {
            // SAFETY: the union arm matches `tymed`, and the stream is cloned
            // so the medium stays releasable below.
            let stream: IStream = unsafe { medium.u.pstm.as_ref().cloned() }
                .ok_or_else(|| FileSystemError::Internal("fs.clipboard.virtual_stream".into()))?;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let mut read = 0u32;
                // SAFETY: the buffer is 64 KiB and `read` is a valid out-pointer.
                let status = unsafe {
                    stream.Read(buffer.as_mut_ptr().cast(), buffer.len() as u32, Some(&mut read))
                };
                if status.is_err() || read == 0 {
                    break;
                }
                std::io::Write::write_all(&mut sink, &buffer[..read as usize])
                    .map_err(FileSystemError::from)?;
            }
        } else if medium.tymed & TYMED_HGLOBAL.0 as u32 != 0 {
            // SAFETY: the union arm matches `tymed`; the block is locked only
            // here and unlocked before the medium is released.
            unsafe {
                let size = GlobalSize(medium.u.hGlobal);
                let base = GlobalLock(medium.u.hGlobal) as *const u8;
                if !base.is_null() && size != 0 {
                    let bytes = std::slice::from_raw_parts(base, size);
                    std::io::Write::write_all(&mut sink, bytes)
                        .map_err(FileSystemError::from)?;
                    let _ = GlobalUnlock(medium.u.hGlobal);
                }
            }
        }

        // SAFETY: the medium came from `GetData` and is released once.
        unsafe { ReleaseStgMedium(&mut medium) };
        Ok(())
    }

    pub(super) fn read_virtual_files_from_clipboard(
    ) -> Result<Option<SystemClipboardFiles>, FileSystemError> {
        use windows::Win32::System::Ole::{OleGetClipboard, OleInitialize, OleUninitialize};

        /// Balances an `OleInitialize` on a blocking-pool thread, which is
        /// reused: leaving it in an STA would hand the next job a surprise.
        struct OleScope(bool);
        impl Drop for OleScope {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: balances the successful `OleInitialize` below.
                    unsafe { OleUninitialize() };
                }
            }
        }

        // `OleGetClipboard` is the only way to reach a data object's formats;
        // it needs OLE on this thread. Pasting runs off the GUI thread.
        // `OleInitialize` reports an already-initialized thread as S_FALSE,
        // which is still a success and still balanced by the scope.
        let _scope = OleScope(unsafe { OleInitialize(None) }.is_ok());
        let Ok(data) = (unsafe { OleGetClipboard() }) else {
            return Ok(None);
        };
        let Some(descriptors) = virtual_descriptors(&data) else {
            return Ok(None);
        };
        if descriptors.is_empty() {
            return Ok(None);
        }

        let directory = std::env::temp_dir().join("dae-clipboard").join(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_millis())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).map_err(FileSystemError::from)?;

        let mut paths = Vec::with_capacity(descriptors.len());
        for (index, descriptor) in descriptors.iter().enumerate() {
            // Two descriptors may name the same file (a provider can offer a
            // file and a folder of that name). Keep both rather than one
            // silently overwriting the other.
            let mut destination = directory.join(&descriptor.name);
            let mut suffix = 1;
            while destination.exists() {
                destination = directory.join(format!("{} ({suffix})", descriptor.name));
                suffix += 1;
            }
            if descriptor.directory {
                std::fs::create_dir_all(&destination).map_err(FileSystemError::from)?;
            } else {
                // SAFETY: the data object outlives the call, and the medium it
                // returns is released inside the helper.
                write_virtual_content(&data, index as i64, &destination)?;
            }
            paths.push(destination.to_string_lossy().into_owned());
        }

        Ok(Some(SystemClipboardFiles {
            paths,
            effect: ClipboardEffect::Copy,
        }))
    }

    pub(super) fn read_files_from_clipboard()
    -> Result<Option<SystemClipboardFiles>, FileSystemError> {
        let _session = ClipboardSession::open()?;

        unsafe {
            let Ok(data) = GetClipboardData(CF_HDROP.0 as u32) else {
                return Ok(None);
            };
            if data.is_invalid() {
                return Ok(None);
            }

            let paths = file_paths_from_drop_handle(drop_from_handle(data));
            if paths.is_empty() {
                return Ok(None);
            }

            let mut effect = ClipboardEffect::Copy;
            let format = preferred_drop_effect_format();
            if format != 0
                && let Ok(effect_handle) = GetClipboardData(format)
                && !effect_handle.is_invalid()
            {
                let effect_global = global_from_handle(effect_handle);
                let value = GlobalLock(effect_global).cast::<u32>();
                if !value.is_null() {
                    effect = effect_from_drop_effect(*value);
                    let _ = GlobalUnlock(effect_global);
                }
            }

            Ok(Some(SystemClipboardFiles { paths, effect }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_effect_values_round_trip() {
        for effect in [
            ClipboardEffect::Copy,
            ClipboardEffect::Move,
            ClipboardEffect::Link,
        ] {
            assert_eq!(effect_from_drop_effect(drop_effect_value(effect)), effect);
        }
    }

    #[cfg(windows)]
    #[test]
    fn parses_the_packed_file_group_descriptor() {
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        use windows::Win32::UI::Shell::FILEDESCRIPTORW;

        let mut bytes = vec![0u8; std::mem::size_of::<u32>() + 2 * std::mem::size_of::<FILEDESCRIPTORW>()];
        bytes[..4].copy_from_slice(&2u32.to_le_bytes());
        let stride = std::mem::size_of::<FILEDESCRIPTORW>();
        for (index, (name, directory)) in [("notes.txt", false), ("folder", true)]
            .into_iter()
            .enumerate()
        {
            let mut descriptor = FILEDESCRIPTORW::default();
            if directory {
                descriptor.dwFileAttributes = FILE_ATTRIBUTE_DIRECTORY.0;
            }
            let units: Vec<u16> = name.encode_utf16().collect();
            let mut file_name = [0u16; 260];
            file_name[..units.len()].copy_from_slice(&units);
            descriptor.cFileName = file_name;
            // SAFETY: the destination slot is inside `bytes` and the struct is
            // `packed(1)`, which is what `write_unaligned` is for.
            unsafe {
                std::ptr::write_unaligned(
                    bytes.as_mut_ptr().add(4 + index * stride).cast::<FILEDESCRIPTORW>(),
                    descriptor,
                );
            }
        }

        let descriptors = platform::parse_virtual_descriptors(&bytes);
        assert_eq!(
            descriptors,
            vec![
                platform::VirtualDescriptor {
                    name: "notes.txt".into(),
                    directory: false,
                },
                platform::VirtualDescriptor {
                    name: "folder".into(),
                    directory: true,
                },
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn rejects_a_block_that_is_too_short() {
        assert!(platform::parse_virtual_descriptors(&[]).is_empty());
        let mut bytes = vec![0u8; 4 + 8];
        bytes[..4].copy_from_slice(&1u32.to_le_bytes());
        // A truncated descriptor is dropped rather than read past the block.
        assert!(platform::parse_virtual_descriptors(&bytes).is_empty());
    }

    #[test]
    fn unknown_effects_fall_back_to_copy() {
        assert_eq!(effect_from_drop_effect(0), ClipboardEffect::Copy);
        assert_eq!(effect_from_drop_effect(0x4004), ClipboardEffect::Copy);
    }
}
