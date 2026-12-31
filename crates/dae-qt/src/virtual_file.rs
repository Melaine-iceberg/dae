//! Dragging entries that have no local file behind them.
//!
//! A drag built from `QMimeData::setUrls` can only carry paths the drop target
//! can open. Entries browsed inside an archive, or over SFTP/WebDAV/SMB, have
//! no such path: the only thing that exists is dae's own stream
//! (`vfs::resolve(..).open_read()`).
//!
//! * On **Windows**, OLE models this with a virtual file:
//!   `FileGroupDescriptorW` (names, sizes, attributes) and `FileContents` (one
//!   stream per descriptor), materialized into the temp directory on first drop.
//! * On **Linux**, `LazyVirtualMimeData` (in `cpp/drag.cpp`) overrides
//!   `QMimeData::retrieveData` and calls [`materialize_drag`] only when a drop
//!   target actually requests `text/uri-list` or
//!   `application/vnd.portal.filetransfer`, staging files into a `0700`
//!   `$XDG_RUNTIME_DIR/dae-drag/<pid>-<gen>/` directory (falling back to cache
//!   when large or low on space). Cancelling a drag extracts/downloads nothing.

use dae_core::fs::vfs;

/// Whether any of `paths` has no local file behind it.
pub fn needs_virtual_data_object(paths: &[String]) -> bool {
    paths.iter().any(|path| !vfs::is_local_path(path))
}

/// The entry's display name, as the backend reports it, else its last segment.
fn entry_name(path: &str, backend: &dyn vfs::FileSystemBackend) -> String {
    if let Ok(name) = backend.entry_name(path)
        && !name.is_empty()
    {
        return name;
    }
    path.rsplit(['/', '\\', '!'])
        .find(|segment| !segment.is_empty())
        .unwrap_or("entry")
        .to_owned()
}

#[cfg(windows)]
mod win {
    use super::{entry_name, vfs};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex};

    use windows::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
        E_NOTIMPL, E_OUTOFMEMORY, GlobalFree, HGLOBAL, S_OK,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IDataObject, IDataObject_Impl, IEnumFORMATETC,
        IEnumFORMATETC_Impl, STGM_READ, STGM_SHARE_DENY_WRITE, STGMEDIUM, STGMEDIUM_0,
        TYMED_HGLOBAL, TYMED_ISTREAM,
    };
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GLOBAL_ALLOC_FLAGS, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows::Win32::System::Ole::{
        DoDragDrop, IDropSource, IDropSource_Impl, OleDuplicateData, OleInitialize,
        ReleaseStgMedium,
    };
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Shell::{
        CLSID_DragDropHelper, FD_ATTRIBUTES, FD_FILESIZE, FD_UNICODE, FILEDESCRIPTORW,
        IDragSourceHelper, SHCreateStreamOnFileW, SHDRAGIMAGE,
    };
    use windows::core::{BOOL, Error, HSTRING, PCWSTR, Result};

    /// Names of the two formats a virtual file is advertised through. They are
    /// registered rather than built into the shell's ATOM table, which is why the
    /// lookups are cached.
    fn file_group_descriptor_format() -> u16 {
        static FORMAT: LazyLock<u16> = LazyLock::new(|| register("FileGroupDescriptorW"));
        *FORMAT
    }

    fn file_contents_format() -> u16 {
        static FORMAT: LazyLock<u16> = LazyLock::new(|| register("FileContents"));
        *FORMAT
    }

    fn register(name: &str) -> u16 {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a null-terminated wide string.
        unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) as u16 }
    }

    /// Everything the descriptor needs to know about one entry.
    struct Entry {
        path: String,
        name: String,
        size: u64,
        directory: bool,
    }

    /// Where one entry's bytes were unpacked to, and how large they are.
    struct Materialized {
        file: PathBuf,
    }

    /// Materialized entries by virtual path, cleared at the start of every drag so
    /// a cancelled gesture leaves nothing behind.
    static FILES: LazyLock<Mutex<HashMap<String, Materialized>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static GENERATION: AtomicUsize = AtomicUsize::new(0);

    /// Clears what the previous drag unpacked. Called when a new drag starts, so
    /// the temp directory holds at most the current gesture's files.
    fn reset() {
        let _generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let mut files = FILES.lock().expect("virtual file cache poisoned");
        files.clear();
        // The next materialization recreates what it needs; dropping the tree here
        // is what keeps abandoned gestures from filling the temp directory.
        let _ = std::fs::remove_dir_all(temp_root());
    }

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join("dae-drag")
    }

    /// A name safe for a temp file: the directory listing may legally contain
    /// separators, colon or characters Windows rejects.
    fn temp_name(name: &str, index: usize) -> String {
        let mut safe: String = name
            .chars()
            .map(|character| match character {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                character => character,
            })
            .take(96)
            .collect();
        if safe.is_empty() {
            safe.push_str("entry");
        }
        format!("{index}-{safe}")
    }

    fn entries(paths: &[String]) -> std::result::Result<Vec<Entry>, String> {
        let mut entries = Vec::with_capacity(paths.len());
        for (index, path) in paths.iter().enumerate() {
            let backend = vfs::resolve(path).map_err(|error| error.to_string())?;
            let stat = backend.stat(path).map_err(|error| error.to_string())?;
            let name = entry_name(path, backend.as_ref());
            entries.push(Entry {
                path: path.clone(),
                name: temp_name(&name, index),
                size: stat.size,
                directory: matches!(stat.kind, dae_core::fs::types::EntryKind::Directory),
            });
        }
        Ok(entries)
    }

    /// Unpacks one entry into the temp tree, once. Returns the file to stream.
    fn materialize(entry: &Entry) -> std::result::Result<PathBuf, String> {
        if entry.directory {
            return Err("directories have no content".to_owned());
        }
        let mut files = FILES.lock().expect("virtual file cache poisoned");
        if let Some(materialized) = files.get(&entry.path) {
            return Ok(materialized.file.clone());
        }

        let backend = vfs::resolve(&entry.path).map_err(|error| error.to_string())?;
        let mut source = backend
            .open_read(&entry.path)
            .map_err(|error| error.to_string())?;
        let directory = temp_root().join(GENERATION.load(Ordering::Relaxed).to_string());
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let file = directory.join(&entry.name);
        let mut sink = std::fs::File::create(&file).map_err(|error| error.to_string())?;
        std::io::copy(&mut source, &mut sink).map_err(|error| error.to_string())?;
        drop(sink);

        files.insert(entry.path.clone(), Materialized { file: file.clone() });
        Ok(file)
    }

    fn format_etc(format: u16, index: i32, tymed: u32) -> FORMATETC {
        FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index,
            tymed,
        }
    }

    fn allocate_hglobal(size: usize) -> Result<HGLOBAL> {
        // SAFETY: `size` bytes of movable, zero-initialized memory; the caller
        // takes ownership through a `STGMEDIUM`.
        unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size) }
    }

    fn descriptor_medium(entries: &[Entry]) -> Result<STGMEDIUM> {
        let descriptor = std::mem::size_of::<FILEDESCRIPTORW>();
        let size = std::mem::size_of::<u32>() + entries.len() * descriptor;
        let global = allocate_hglobal(size)?;
        // SAFETY: the block is `size` bytes; the descriptor array fits inside it.
        unsafe {
            let base = GlobalLock(global) as *mut u8;
            if base.is_null() {
                let _ = GlobalFree(Some(global));
                return Err(Error::from(E_OUTOFMEMORY));
            }
            (base as *mut u32).write(entries.len() as u32);
            for (index, entry) in entries.iter().enumerate() {
                let target = base.add(std::mem::size_of::<u32>() + index * descriptor)
                    as *mut FILEDESCRIPTORW;
                let mut value = FILEDESCRIPTORW::default();
                value.dwFlags = FD_ATTRIBUTES.0 as u32 | FD_FILESIZE.0 as u32 | FD_UNICODE.0 as u32;
                value.dwFileAttributes = if entry.directory {
                    windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL.0
                };
                value.nFileSizeHigh = (entry.size >> 32) as u32;
                value.nFileSizeLow = entry.size as u32;
                let name: Vec<u16> = entry.name.encode_utf16().collect();
                let copied = name.len().min(259);
                // The descriptor is `packed(1)`: naming its array field directly
                // would take a reference to an unaligned field, so the whole array
                // is built beside it and moved in.
                let mut file_name = [0u16; 260];
                file_name[..copied].copy_from_slice(&name[..copied]);
                value.cFileName = file_name;
                target.write(value);
            }
            let _ = GlobalUnlock(global);
        }

        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: global },
            pUnkForRelease: core::mem::ManuallyDrop::new(None),
        })
    }

    fn stream_medium(entry: &Entry) -> Result<STGMEDIUM> {
        let file = materialize(entry).map_err(|_| Error::from(E_NOTIMPL))?;
        let wide = HSTRING::from(file.to_string_lossy().as_ref());
        // SAFETY: `wide` is a null-terminated path; the stream owns the file.
        let stream = unsafe { SHCreateStreamOnFileW(&wide, (STGM_READ | STGM_SHARE_DENY_WRITE).0) }?;
        Ok(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: core::mem::ManuallyDrop::new(Some(stream)),
            },
            pUnkForRelease: core::mem::ManuallyDrop::new(None),
        })
    }

    #[windows::core::implement(IDataObject)]
    struct VirtualFiles {
        entries: Vec<Entry>,
        extras: Mutex<Vec<(u16, STGMEDIUM)>>,
    }

    // SAFETY: `entries` is immutable after construction; `extras` is only reached
    // through its `Mutex`, and the stored `STGMEDIUM` handles are owned by this
    // object and duplicated/released under the OLE contract.
    unsafe impl Send for VirtualFiles {}
    // SAFETY: see `Send`.
    unsafe impl Sync for VirtualFiles {}

    impl VirtualFiles {
        fn formats(&self) -> [FORMATETC; 2] {
            [
                format_etc(file_group_descriptor_format(), -1, TYMED_HGLOBAL.0 as u32),
                format_etc(file_contents_format(), -1, TYMED_ISTREAM.0 as u32),
            ]
        }
    }

    impl Drop for VirtualFiles {
        fn drop(&mut self) {
            let extras = self
                .extras
                .get_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            for (_, mut medium) in extras {
                // SAFETY: each medium was produced by `OleDuplicateData` or a
                // successful `SetData`, and is released exactly once.
                unsafe { ReleaseStgMedium(&mut medium) };
            }
        }
    }

    impl IDataObject_Impl for VirtualFiles_Impl {
        fn GetData(&self, format: *const FORMATETC) -> Result<STGMEDIUM> {
            let format = unsafe { format.as_ref() }.ok_or_else(|| Error::from(DV_E_FORMATETC))?;

            if let Some((_, medium)) = self
                .extras
                .lock()
                .expect("drag extras poisoned")
                .iter()
                .find(|(stored, _)| *stored == format.cfFormat)
            {
                let duplicate = unsafe {
                    OleDuplicateData(
                        windows::Win32::Foundation::HANDLE(medium.u.hGlobal.0),
                        windows::Win32::System::Ole::CLIPBOARD_FORMAT(format.cfFormat),
                        GLOBAL_ALLOC_FLAGS(0),
                    )
                };
                if duplicate.is_invalid() {
                    return Err(Error::from(E_OUTOFMEMORY));
                }
                return Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 {
                        hGlobal: HGLOBAL(duplicate.0),
                    },
                    pUnkForRelease: core::mem::ManuallyDrop::new(None),
                });
            }

            if format.cfFormat == file_group_descriptor_format() {
                return descriptor_medium(&self.entries);
            }
            if format.cfFormat == file_contents_format() {
                let index = format.lindex;
                if index < 0 {
                    return Err(Error::from(DV_E_FORMATETC));
                }
                let entry = self
                    .entries
                    .get(index as usize)
                    .ok_or_else(|| Error::from(DV_E_FORMATETC))?;
                return stream_medium(entry);
            }

            Err(Error::from(DV_E_FORMATETC))
        }

        fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> Result<()> {
            Err(Error::from(E_NOTIMPL))
        }

        fn QueryGetData(&self, format: *const FORMATETC) -> windows::core::HRESULT {
            let Some(format) = (unsafe { format.as_ref() }) else {
                return DV_E_FORMATETC;
            };
            if format.cfFormat == file_group_descriptor_format()
                || format.cfFormat == file_contents_format()
                || self
                    .extras
                    .lock()
                    .expect("drag extras poisoned")
                    .iter()
                    .any(|(stored, _)| *stored == format.cfFormat)
            {
                return S_OK;
            }
            DV_E_FORMATETC
        }

        fn GetCanonicalFormatEtc(
            &self,
            _format: *const FORMATETC,
            _output: *mut FORMATETC,
        ) -> windows::core::HRESULT {
            E_NOTIMPL
        }

        fn SetData(
            &self,
            format: *const FORMATETC,
            medium: *const STGMEDIUM,
            _release: BOOL,
        ) -> Result<()> {
            let Some(format) = (unsafe { format.as_ref() }) else {
                return Err(Error::from(DV_E_FORMATETC));
            };
            let Some(medium) = (unsafe { medium.as_ref() }) else {
                return Err(Error::from(DV_E_FORMATETC));
            };
            if medium.tymed != TYMED_HGLOBAL.0 as u32 {
                return Err(Error::from(E_NOTIMPL));
            }
            let duplicate = unsafe {
                OleDuplicateData(
                    windows::Win32::Foundation::HANDLE(medium.u.hGlobal.0),
                    windows::Win32::System::Ole::CLIPBOARD_FORMAT(format.cfFormat),
                    GLOBAL_ALLOC_FLAGS(0),
                )
            };
            if duplicate.is_invalid() {
                return Err(Error::from(E_OUTOFMEMORY));
            }
            self.extras.lock().expect("drag extras poisoned").push((
                format.cfFormat,
                STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 {
                        hGlobal: HGLOBAL(duplicate.0),
                    },
                    pUnkForRelease: core::mem::ManuallyDrop::new(None),
                },
            ));
            Ok(())
        }

        fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
            if direction != DATADIR_GET.0 as u32 {
                return Err(Error::from(E_NOTIMPL));
            }
            let formats = self.formats();
            Ok(VirtualFormats {
                formats,
                cursor: AtomicUsize::new(0),
            }
            .into())
        }

        fn DAdvise(
            &self,
            _format: *const FORMATETC,
            _flags: u32,
            _sink: windows::core::Ref<windows::Win32::System::Com::IAdviseSink>,
        ) -> Result<u32> {
            Err(Error::from(E_NOTIMPL))
        }

        fn DUnadvise(&self, _connection: u32) -> Result<()> {
            Err(Error::from(E_NOTIMPL))
        }

        fn EnumDAdvise(&self) -> Result<windows::Win32::System::Com::IEnumSTATDATA> {
            Err(Error::from(E_NOTIMPL))
        }
    }

    #[windows::core::implement(IEnumFORMATETC)]
    struct VirtualFormats {
        formats: [FORMATETC; 2],
        cursor: AtomicUsize,
    }

    unsafe impl Send for VirtualFormats {}
    unsafe impl Sync for VirtualFormats {}

    impl IEnumFORMATETC_Impl for VirtualFormats_Impl {
        fn Next(
            &self,
            count: u32,
            output: *mut FORMATETC,
            fetched: *mut u32,
        ) -> windows::core::HRESULT {
            let mut written = 0;
            let mut index = self.cursor.load(Ordering::Relaxed);
            while written < count && (index as usize) < self.formats.len() {
                unsafe { output.add(written as usize).write(self.formats[index]) };
                index += 1;
                written += 1;
            }
            self.cursor.store(index, Ordering::Relaxed);
            if !fetched.is_null() {
                unsafe { fetched.write(written) };
            }
            if written == count {
                S_OK
            } else {
                windows::Win32::Foundation::S_FALSE
            }
        }

        fn Skip(&self, count: u32) -> Result<()> {
            let next = (self.cursor.load(Ordering::Relaxed) + count as usize)
                .min(self.formats.len());
            self.cursor.store(next, Ordering::Relaxed);
            Ok(())
        }

        fn Reset(&self) -> Result<()> {
            self.cursor.store(0, Ordering::Relaxed);
            Ok(())
        }

        fn Clone(&self) -> Result<IEnumFORMATETC> {
            Ok(VirtualFormats {
                formats: self.formats,
                cursor: AtomicUsize::new(self.cursor.load(Ordering::Relaxed)),
            }
            .into())
        }
    }

    #[windows::core::implement(IDropSource)]
    struct DropSource;

    impl IDropSource_Impl for DropSource_Impl {
        fn QueryContinueDrag(
            &self,
            escape_pressed: BOOL,
            keys: MODIFIERKEYS_FLAGS,
        ) -> windows::core::HRESULT {
            if escape_pressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            const DRAG_BUTTONS: u32 = 0x0001 | 0x0002;
            let button = keys.0 & DRAG_BUTTONS;
            if button == 0 {
                return DRAGDROP_S_DROP;
            }
            S_OK
        }

        fn GiveFeedback(
            &self,
            _effect: windows::Win32::System::Ole::DROPEFFECT,
        ) -> windows::core::HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    pub fn start_drag(
        paths: &[String],
        actions: i32,
        bitmap: u64,
        offset_x: i32,
        offset_y: i32,
        width: i32,
        height: i32,
    ) -> i32 {
        if paths.is_empty() {
            return 0;
        }
        reset();

        let Ok(entries) = entries(paths) else {
            log::warn!("dae-drag: could not describe the selection");
            return 0;
        };

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let _ = OleInitialize(None);
        }

        let object: IDataObject = VirtualFiles {
            entries,
            extras: Mutex::new(Vec::new()),
        }
        .into();

        if bitmap != 0 {
            unsafe {
                if let Ok(helper) = CoCreateInstance::<_, IDragSourceHelper>(
                    &CLSID_DragDropHelper,
                    None,
                    CLSCTX_INPROC_SERVER,
                ) {
                    let image = SHDRAGIMAGE {
                        sizeDragImage: windows::Win32::Foundation::SIZE {
                            cx: width.max(1),
                            cy: height.max(1),
                        },
                        ptOffset: windows::Win32::Foundation::POINT {
                            x: offset_x,
                            y: offset_y,
                        },
                        hbmpDragImage: windows::Win32::Graphics::Gdi::HBITMAP(
                            bitmap as *mut core::ffi::c_void,
                        ),
                        crColorKey: windows::Win32::Foundation::COLORREF(0x00FF_00FF),
                    };
                    let _ = helper.InitializeFromBitmap(&image, &object);
                }
            }
        }

        let source: IDropSource = DropSource.into();
        let mut effect = windows::Win32::System::Ole::DROPEFFECT(0);
        let _ = unsafe {
            DoDragDrop(
                &object,
                &source,
                windows::Win32::System::Ole::DROPEFFECT(actions as u32),
                &mut effect,
            )
        };
        effect.0 as i32
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Ole::ReleaseStgMedium;

        fn local_dir() -> tempfile::TempDir {
            tempfile::Builder::new()
                .prefix("dae-virtual-drag")
                .tempdir()
                .expect("temp dir")
        }

        #[test]
        fn only_paths_without_a_local_file_need_the_virtual_object() {
            let dir = local_dir();
            let local = dir.path().join("a.txt");
            std::fs::write(&local, b"a").expect("write");
            assert!(!super::super::needs_virtual_data_object(&[local
                .to_string_lossy()
                .into_owned()]));
            assert!(super::super::needs_virtual_data_object(&[
                "sftp://host/a.txt".to_owned()
            ]));
            assert!(super::super::needs_virtual_data_object(&[
                "archive:file:///a.zip!/a.txt".to_owned()
            ]));
        }

        #[test]
        fn the_data_object_answers_with_a_descriptor_and_the_contents() {
            let dir = local_dir();
            let file = dir.path().join("notes.txt");
            std::fs::write(&file, b"hello").expect("write");
            let paths = vec![file.to_string_lossy().into_owned()];

            reset();
            let entries = entries(&paths).expect("entries");
            assert_eq!(entries[0].size, 5);
            let object: IDataObject = VirtualFiles {
                entries,
                extras: Mutex::new(Vec::new()),
            }
            .into();

            let descriptor_etc =
                format_etc(file_group_descriptor_format(), -1, TYMED_HGLOBAL.0 as u32);
            let mut medium = unsafe { object.GetData(&descriptor_etc) }.expect("descriptor");
            unsafe {
                let base = GlobalLock(medium.u.hGlobal) as *const u8;
                assert!(!base.is_null());
                assert_eq!(base.cast::<u32>().read_unaligned(), 1);
                let descriptor = base
                    .add(std::mem::size_of::<u32>())
                    .cast::<FILEDESCRIPTORW>()
                    .read_unaligned();
                let size_low = descriptor.nFileSizeLow;
                assert_eq!(size_low, 5);
                let name: [u16; 260] = descriptor.cFileName;
                let end = name.iter().position(|unit| *unit == 0).unwrap_or(name.len());
                assert!(String::from_utf16_lossy(&name[..end]).ends_with("notes.txt"));
                let _ = GlobalUnlock(medium.u.hGlobal);
                ReleaseStgMedium(&mut medium);
            }

            let contents_etc = format_etc(file_contents_format(), 0, TYMED_ISTREAM.0 as u32);
            let mut medium = unsafe { object.GetData(&contents_etc) }.expect("contents");
            unsafe {
                let stream = medium.u.pstm.as_ref().expect("stream").clone();
                let mut buffer = [0u8; 16];
                let mut read = 0u32;
                let status = stream.Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut read),
                );
                assert!(status.is_ok());
                assert_eq!(&buffer[..read as usize], b"hello");
                ReleaseStgMedium(&mut medium);
            }

            let missing = format_etc(file_contents_format(), 3, TYMED_ISTREAM.0 as u32);
            assert!(unsafe { object.GetData(&missing) }.is_err());

            reset();
        }
    }
}

#[cfg(windows)]
pub use win::start_drag;

#[cfg(target_os = "linux")]
mod linux {
    use super::{entry_name, vfs};
    use std::collections::HashSet;
    use std::ffi::CString;
    use std::fs::{self, DirBuilder, OpenOptions, Permissions};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex, OnceLock};

    use dae_core::fs::types::EntryKind;

    const RUNTIME_STAGE_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_RECURSION_DEPTH: usize = 32;
    const MAX_STAGED_ENTRIES: usize = 10_000;

    static GENERATION: AtomicUsize = AtomicUsize::new(0);
    static ACTIVE_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
    static PORTAL_AVAILABLE: OnceLock<bool> = OnceLock::new();

    fn runtime_stage_root() -> Option<PathBuf> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
        let path = PathBuf::from(dir);
        (!path.as_os_str().is_empty() && path.is_absolute()).then(|| path.join("dae-drag"))
    }

    fn cache_stage_root() -> PathBuf {
        if let Some(cache) = std::env::var_os("XDG_CACHE_HOME") {
            let path = PathBuf::from(cache);
            if !path.as_os_str().is_empty() && path.is_absolute() {
                return path.join("dae-drag");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let path = PathBuf::from(home);
            if !path.as_os_str().is_empty() && path.is_absolute() {
                return path.join(".cache").join("dae-drag");
            }
        }
        std::env::temp_dir().join("dae-drag")
    }

    fn available_bytes(path: &Path) -> Option<u64> {
        let probe = if path.exists() {
            path
        } else {
            path.parent()?
        };
        let cpath = CString::new(probe.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) } != 0 {
            return None;
        }
        let block_size = if stat.f_frsize > 0 {
            stat.f_frsize
        } else {
            stat.f_bsize
        };
        Some(stat.f_bavail.saturating_mul(block_size))
    }

    fn pick_stage_root(estimated_bytes: u64) -> PathBuf {
        choose_stage_root(
            runtime_stage_root(),
            cache_stage_root(),
            estimated_bytes,
            available_bytes,
        )
    }

    fn choose_stage_root(
        runtime: Option<PathBuf>,
        cache: PathBuf,
        estimated_bytes: u64,
        free_bytes: impl Fn(&Path) -> Option<u64>,
    ) -> PathBuf {
        let Some(runtime) = runtime else {
            return cache;
        };
        if estimated_bytes > RUNTIME_STAGE_LIMIT_BYTES {
            return cache;
        }
        let required = estimated_bytes.saturating_add(RUNTIME_STAGE_LIMIT_BYTES);
        match free_bytes(&runtime) {
            Some(avail) if avail >= required => runtime,
            _ => cache,
        }
    }

    fn ensure_private_dir(path: &Path) -> Result<(), String> {
        if !path.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .map_err(|error| error.to_string())?;
        }
        fs::set_permissions(path, Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())
    }

    fn sanitize_segment(name: &str) -> String {
        let mut safe: String = name
            .chars()
            .filter(|ch| *ch != '\0')
            .map(|ch| match ch {
                '/' | '\\' => '_',
                other => other,
            })
            .take(240)
            .collect();
        if safe.is_empty() || safe == "." || safe == ".." {
            safe.clear();
            safe.push_str("entry");
        }
        safe
    }

    /// Prepares for a new drag by dropping the previous drag's staged tree.
    /// Does not create any files yet, so cancelling a drag with Escape leaves
    /// nothing on disk.
    pub fn prepare_drag() {
        GENERATION.fetch_add(1, Ordering::Relaxed);
        cleanup_drag();
    }

    /// Removes the staging directory created by this process's most recent
    /// drag, if any.
    pub fn cleanup_drag() {
        let previous = ACTIVE_DIR
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(dir) = previous {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn create_stage_dir(estimated_bytes: u64) -> Result<PathBuf, String> {
        let root = pick_stage_root(estimated_bytes);
        ensure_private_dir(&root)?;
        let generation = GENERATION.load(Ordering::Relaxed);
        let dir = root.join(format!("{}-{generation}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        ensure_private_dir(&dir)?;
        *ACTIVE_DIR
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(dir.clone());
        Ok(dir)
    }

    fn materialize_file(
        backend: &dyn vfs::FileSystemBackend,
        remote_path: &str,
        target: &Path,
    ) -> Result<(), String> {
        let mut source = backend
            .open_read(remote_path)
            .map_err(|error| error.to_string())?;
        let mut sink = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(target)
            .map_err(|error| error.to_string())?;
        std::io::copy(&mut source, &mut sink).map_err(|error| error.to_string())?;
        Ok(())
    }

    fn materialize_directory(
        backend: &dyn vfs::FileSystemBackend,
        remote_path: &str,
        target: &Path,
        depth: usize,
        count: &mut usize,
    ) -> Result<(), String> {
        if depth > MAX_RECURSION_DEPTH {
            return Err("directory nesting limit exceeded".to_owned());
        }
        ensure_private_dir(target)?;
        let view = backend
            .read_dir(remote_path)
            .map_err(|error| error.to_string())?;
        let mut used_names = HashSet::new();
        for entry in view.entries {
            if *count >= MAX_STAGED_ENTRIES {
                return Err("drag staging entry limit exceeded".to_owned());
            }
            *count += 1;
            let base = sanitize_segment(&entry.name);
            let child = if used_names.insert(base.clone()) {
                target.join(&base)
            } else {
                let unique_dir = target.join(format!("dup-{}", *count));
                ensure_private_dir(&unique_dir)?;
                unique_dir.join(&base)
            };
            match entry.kind {
                EntryKind::Directory => {
                    materialize_directory(backend, &entry.path, &child, depth + 1, count)?;
                }
                EntryKind::File => {
                    materialize_file(backend, &entry.path, &child)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Materializes every non-local path in `paths` into a private staging
    /// directory while passing local paths through untouched.
    pub fn materialize_drag(paths: &[String]) -> Vec<String> {
        let Ok(result) = materialize_drag_impl(paths, None) else {
            return Vec::new();
        };
        result
    }

    fn materialize_drag_impl(
        paths: &[String],
        stage_dir_override: Option<PathBuf>,
    ) -> Result<Vec<String>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }

        // Probe virtual entries first so we can pick runtime vs cache storage
        // from the estimated size before writing bytes.
        struct Planned {
            source: String,
            is_local: bool,
            safe_name: String,
            is_dir: bool,
        }

        let mut planned = Vec::with_capacity(paths.len());
        let mut estimated_bytes = 0u64;
        for path in paths {
            if vfs::is_local_path(path) {
                planned.push(Planned {
                    source: path.clone(),
                    is_local: true,
                    safe_name: String::new(),
                    is_dir: false,
                });
                continue;
            }
            let backend = match vfs::resolve(path) {
                Ok(backend) => backend,
                Err(error) => {
                    log::warn!(target: "dae::drag", "resolve failed for {path}: {error}");
                    return Err(error.to_string());
                }
            };
            let stat = match backend.stat(path) {
                Ok(stat) => stat,
                Err(error) => {
                    log::warn!(target: "dae::drag", "stat failed for {path}: {error}");
                    return Err(error.to_string());
                }
            };
            let is_dir = matches!(stat.kind, EntryKind::Directory);
            if !is_dir {
                estimated_bytes = estimated_bytes.saturating_add(stat.size);
            }
            let safe_name = sanitize_segment(&entry_name(path, backend.as_ref()));
            planned.push(Planned {
                source: path.clone(),
                is_local: false,
                safe_name,
                is_dir,
            });
        }

        let stage_dir = if let Some(dir) = stage_dir_override {
            ensure_private_dir(&dir)?;
            dir
        } else if planned.iter().any(|item| !item.is_local) {
            create_stage_dir(estimated_bytes)?
        } else {
            return Ok(paths.to_vec());
        };

        let mut results = Vec::with_capacity(planned.len());
        let mut used_names = HashSet::new();
        let mut entry_count = 0usize;

        for (index, item) in planned.into_iter().enumerate() {
            if item.is_local {
                results.push(item.source);
                continue;
            }
            if entry_count >= MAX_STAGED_ENTRIES {
                break;
            }
            entry_count += 1;
            let target = if used_names.insert(item.safe_name.clone()) {
                stage_dir.join(&item.safe_name)
            } else {
                let unique_dir = stage_dir.join(index.to_string());
                ensure_private_dir(&unique_dir)?;
                unique_dir.join(&item.safe_name)
            };

            let backend = vfs::resolve(&item.source).map_err(|error| error.to_string())?;
            let result = if item.is_dir {
                materialize_directory(
                    backend.as_ref(),
                    &item.source,
                    &target,
                    0,
                    &mut entry_count,
                )
            } else {
                materialize_file(backend.as_ref(), &item.source, &target)
            };
            if let Err(error) = result {
                log::warn!(target: "dae::drag", "materialize failed for {}: {error}", item.source);
                continue;
            }
            results.push(target.to_string_lossy().into_owned());
        }

        Ok(results)
    }

    /// True when the session bus exposes `org.freedesktop.portal.FileTransfer`.
    pub fn portal_file_transfer_available() -> bool {
        *PORTAL_AVAILABLE.get_or_init(|| {
            let Ok(connection) = zbus::block_on(zbus::Connection::session()) else {
                return false;
            };
            let reply = zbus::block_on(connection.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.portal.FileTransfer", "version"),
            ));
            reply.is_ok()
        })
    }

    /// Registers materialized local paths with `org.freedesktop.portal.FileTransfer`
    /// and returns the transfer key for `application/vnd.portal.filetransfer`.
    pub fn start_portal_file_transfer(local_paths: &[String]) -> Option<String> {
        use std::collections::HashMap;
        use std::os::fd::{AsFd, FromRawFd};
        use zbus::{OwnedFd, Variant};

        if local_paths.is_empty() || !portal_file_transfer_available() {
            return None;
        }
        let connection = zbus::block_on(zbus::Connection::session()).ok()?;
        let mut options: HashMap<&str, Variant<'_>> = HashMap::new();
        options.insert("autostop", Variant::from(true));
        options.insert("writable", Variant::from(false));
        let start_reply = zbus::block_on(connection.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileTransfer"),
            "StartTransfer",
            &(options,),
        ))
        .ok()?;
        let key: String = start_reply.body().deserialize().ok()?;

        let mut fds: Vec<OwnedFd> = Vec::with_capacity(local_paths.len());
        for path in local_paths {
            let cpath = CString::new(path.as_bytes()).ok()?;
            let raw = unsafe { libc::open(cpath.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if raw < 0 {
                let raw_rd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
                if raw_rd < 0 {
                    return None;
                }
                let file = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw_rd) };
                fds.push(OwnedFd::from(file));
            } else {
                let file = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
                fds.push(OwnedFd::from(file));
            }
        }
        let _ = fds.iter().map(|fd| fd.as_fd()).count();
        let add_options: HashMap<&str, Variant<'_>> = HashMap::new();
        zbus::block_on(connection.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileTransfer"),
            "AddFiles",
            &(&key, fds, add_options),
        ))
        .ok()?;
        Some(key)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn only_non_local_paths_need_virtual_drag() {
            let dir = tempfile::tempdir().unwrap();
            let local = dir.path().join("a.txt");
            fs::write(&local, b"ok").unwrap();
            assert!(!super::super::needs_virtual_data_object(&[local
                .to_string_lossy()
                .into_owned()]));
            assert!(super::super::needs_virtual_data_object(&[
                "sftp://host/file.txt".to_owned()
            ]));
            assert!(super::super::needs_virtual_data_object(&[
                "archive:file:///tmp/test.zip!/inner.txt".to_owned()
            ]));
        }

        #[test]
        fn prepare_drag_without_materialize_leaves_no_staging_files() {
            prepare_drag();
            assert!(
                ACTIVE_DIR
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .is_none()
            );
        }

        #[test]
        fn stage_root_falls_back_to_cache_when_large_or_low_space() {
            let runtime = PathBuf::from("/run/user/1000/dae-drag");
            let cache = PathBuf::from("/home/ada/.cache/dae-drag");

            assert_eq!(
                choose_stage_root(Some(runtime.clone()), cache.clone(), 1024, |_| Some(
                    256 * 1024 * 1024
                )),
                runtime
            );
            assert_eq!(
                choose_stage_root(
                    Some(runtime.clone()),
                    cache.clone(),
                    RUNTIME_STAGE_LIMIT_BYTES + 1,
                    |_| Some(1024 * 1024 * 1024)
                ),
                cache
            );
            assert_eq!(
                choose_stage_root(Some(runtime.clone()), cache.clone(), 1024, |_| Some(
                    16 * 1024 * 1024
                )),
                cache
            );
            assert_eq!(
                choose_stage_root(None, cache.clone(), 1024, |_| Some(1024 * 1024 * 1024)),
                cache
            );
        }

        #[test]
        fn materializes_archive_files_and_dirs_with_private_modes_and_special_names() {
            struct NoopHost;
            impl dae_core::host::Host for NoopHost {
                fn emit(&self, _: dae_core::host::Event) {}
            }

            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("src");
            let dest = tmp.path().join("out");
            let stage = tmp.path().join("stage");
            fs::create_dir_all(src.join("nested")).unwrap();
            fs::create_dir_all(src.join("a")).unwrap();
            fs::create_dir_all(src.join("b")).unwrap();
            fs::create_dir_all(&dest).unwrap();
            fs::write(src.join("report #1?%.txt"), b"special").unwrap();
            fs::write(src.join("nested/hello 世界.txt"), b"nested-body").unwrap();
            fs::write(src.join("a/dup.txt"), b"first").unwrap();
            fs::write(src.join("b/dup.txt"), b"second").unwrap();

            let sources = vec![
                src.join("report #1?%.txt").to_string_lossy().into_owned(),
                src.join("nested").to_string_lossy().into_owned(),
                src.join("a").to_string_lossy().into_owned(),
                src.join("b").to_string_lossy().into_owned(),
            ];
            let rt = tokio::runtime::Runtime::new().unwrap();
            let zip_path_str = rt
                .block_on(dae_core::fs::archive::compress_entries(
                    sources,
                    dest.to_string_lossy().into_owned(),
                    dae_core::fs::archive::ArchiveFormat::Zip,
                    None,
                    "test-drag".to_owned(),
                    std::sync::Arc::new(NoopHost),
                ))
                .expect("create zip");
            let zip_path = PathBuf::from(zip_path_str);

            let archive_root = format!(
                "archive:{}",
                zip_path.to_string_lossy()
            );
            let paths = vec![
                format!("{archive_root}!/report #1?%.txt"),
                format!("{archive_root}!/a/dup.txt"),
                format!("{archive_root}!/b/dup.txt"),
                format!("{archive_root}!/nested"),
            ];

            let out = materialize_drag_impl(&paths, Some(stage.clone())).expect("materialize");
            assert_eq!(out.len(), 4);
            assert_eq!(fs::metadata(&stage).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(
                fs::metadata(&out[0]).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read_to_string(&out[0]).unwrap(), "special");
            assert!(out[0].ends_with("report #1?%.txt"));
            assert_eq!(fs::read_to_string(&out[1]).unwrap(), "first");
            assert_eq!(fs::read_to_string(&out[2]).unwrap(), "second");
            assert_ne!(out[1], out[2]);
            let nested_file = Path::new(&out[3]).join("hello 世界.txt");
            assert_eq!(fs::read_to_string(nested_file).unwrap(), "nested-body");

            *ACTIVE_DIR.lock().unwrap() = Some(stage.clone());
            cleanup_drag();
            assert!(!stage.exists());
        }

        #[test]
        fn sanitizes_traversal_and_separators() {
            assert_eq!(sanitize_segment(".."), "entry");
            assert_eq!(sanitize_segment("."), "entry");
            assert_eq!(sanitize_segment(""), "entry");
            assert_eq!(sanitize_segment("a/b\\c\0.txt"), "a_b_c.txt");
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{
    cleanup_drag, materialize_drag, portal_file_transfer_available, prepare_drag,
    start_portal_file_transfer,
};
