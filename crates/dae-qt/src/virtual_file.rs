//! Dragging entries that have no local file behind them.
//!
//! A drag built from `CF_HDROP` (`QDrag`/`QMimeData::setUrls`) can only carry
//! paths the drop target can open. Entries browsed inside an archive, or over
//! SFTP/WebDAV/SMB, have no such path: the only thing that exists is dae's own
//! stream (`vfs::resolve(..).open_read()`). Windows models exactly this with a
//! virtual file: the source advertises `FileGroupDescriptorW` (names, sizes,
//! attributes) and `FileContents` (one stream per descriptor), and the target
//! asks for the contents only when the user drops.
//!
//! That is what this module builds: an `IDataObject` backed by dae's backends,
//! an `IDropSource`, and `IDragSourceHelper` for the preview image. The
//! contents are materialized into the system temp directory the first time a
//! target asks for them, then streamed from there — an archive member is
//! unpacked once, not once per read, and a drop that is cancelled extracts
//! nothing.
//!
//! The whole call runs on the Qt GUI thread (the OLE apartment `QDrag` itself
//! would have used), because `DoDragDrop` owns the modal loop and Qt's window
//! keeps painting through it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, DATADIR_GET,
    DVASPECT_CONTENT, FORMATETC, IDataObject, IDataObject_Impl, IEnumFORMATETC,
    IEnumFORMATETC_Impl, STGMEDIUM, STGMEDIUM_0, STGM_SHARE_DENY_WRITE, STGM_READ, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GLOBAL_ALLOC_FLAGS, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, OleDuplicateData, OleInitialize, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, FD_ATTRIBUTES, FD_FILESIZE, FD_UNICODE, FILEDESCRIPTORW,
    IDragSourceHelper, SHCreateStreamOnFileW, SHDRAGIMAGE,
};
use windows::core::{BOOL, Error, HSTRING, PCWSTR, Result};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOTIMPL, E_OUTOFMEMORY, S_OK,
};

use dae_core::fs::vfs;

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

/// Whether any of `paths` has no local file behind it.
pub fn needs_virtual_data_object(paths: &[String]) -> bool {
    paths.iter().any(|path| !vfs::is_local_path(path))
}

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

    files.insert(
        entry.path.clone(),
        Materialized { file: file.clone() },
    );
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

/// The data object a virtual drag carries.
///
/// It also implements `IEnumFORMATETC`, because a drag has exactly two
/// formats and a separate object would be the same code plus a pointer. The
/// cursor is atomic so `EnumFormatEtc` can hand out cursors that OLE may walk
/// from another thread.
#[windows::core::implement(IDataObject)]
struct VirtualFiles {
    entries: Vec<Entry>,
    /// Formats `IDragSourceHelper::InitializeFromBitmap` sets on this object
    /// (its drag image), plus anything else a target stored. Owned until the
    /// object is released.
    extras: Mutex<Vec<(u16, STGMEDIUM)>>,
}

// SAFETY: `entries` is immutable after construction; `extras` is only reached
// through its `Mutex`, and the stored `STGMEDIUM` handles are owned by this
// object and duplicated/released under the OLE contract. The previous
// windows-core release treated `STGMEDIUM` as Send; this restores the same
// invariant the mutex already encoded.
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

        // A format another object set on this one (the drag image) is read
        // back from the copy made in `SetData`.
        if let Some((_, medium)) = self
            .extras
            .lock()
            .expect("drag extras poisoned")
            .iter()
            .find(|(stored, _)| *stored == format.cfFormat)
        {
            // SAFETY: both media describe the same format; the duplicate is
            // owned by the caller.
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
                // `-1` asks for "all contents", which is only defined for the
                // descriptor; targets in the wild ask per index.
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
        // Only the shape `IDragSourceHelper` uses is accepted: a global block.
        if medium.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(Error::from(E_NOTIMPL));
        }
        // SAFETY: the caller's medium is an HGLOBAL of `format`.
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
        self.extras
            .lock()
            .expect("drag extras poisoned")
            .push((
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

/// The format cursor handed to OLE by [`VirtualFiles::EnumFormatEtc`].
#[windows::core::implement(IEnumFORMATETC)]
struct VirtualFormats {
    formats: [FORMATETC; 2],
    cursor: AtomicUsize,
}

// SAFETY: `formats` is an immutable array whose `ptd` fields are null, and the
// cursor is an `AtomicUsize`. The enum can be walked from another thread just
// as the old windows-core `FORMATETC` Send/Sync impl allowed.
unsafe impl Send for VirtualFormats {}
// SAFETY: see `Send`.
unsafe impl Sync for VirtualFormats {}

impl IEnumFORMATETC_Impl for VirtualFormats_Impl {
    fn Next(&self, count: u32, output: *mut FORMATETC, fetched: *mut u32) -> windows::core::HRESULT {
        let mut written = 0;
        let mut index = self.cursor.load(Ordering::Relaxed);
        while written < count && (index as usize) < self.formats.len() {
            // SAFETY: the caller provided `count` slots at `output`.
            unsafe { output.add(written as usize).write(self.formats[index]) };
            index += 1;
            written += 1;
        }
        self.cursor.store(index, Ordering::Relaxed);
        if !fetched.is_null() {
            // SAFETY: the caller passed a valid count pointer.
            unsafe { fetched.write(written) };
        }
        if written == count { S_OK } else { windows::Win32::Foundation::S_FALSE }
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

/// The source side of the drag: Escape cancels, releasing the button drops.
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
        // MK_LBUTTON | MK_RBUTTON, the two buttons a file drag starts with.
        const DRAG_BUTTONS: u32 = 0x0001 | 0x0002;
        let button = keys.0 & DRAG_BUTTONS;
        if button == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _effect: windows::Win32::System::Ole::DROPEFFECT) -> windows::core::HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Starts a virtual-file drag and returns the effect the target performed
/// (`DROPEFFECT_*`, zero when the gesture was cancelled).
///
/// `bitmap` is an `HBITMAP` the caller owns; the drag-image helper copies it,
/// so the caller frees it as soon as this returns. `width`/`height`/offsets are
/// in the bitmap's pixels.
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

    // `DoDragDrop` needs OLE initialized on this thread. Qt initializes it for
    // its own drag-and-drop; a worker or a test harness may not have.
    // SAFETY: called on the GUI thread, whose apartment is already STA.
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
        // SAFETY: the bitmap is the caller's live HBITMAP for the duration of
        // the call, and the helper copies it into its own storage.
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
    // SAFETY: both objects live in this apartment; the call runs the modal
    // drag loop and returns the effect the target accepted.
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
        assert!(!needs_virtual_data_object(&[local
            .to_string_lossy()
            .into_owned()]));
        assert!(needs_virtual_data_object(&["sftp://host/a.txt".to_owned()]));
        assert!(needs_virtual_data_object(&["archive:file:///a.zip!/a.txt".to_owned()]));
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

        // The descriptor block the target reads first.
        let descriptor_etc = format_etc(
            file_group_descriptor_format(),
            -1,
            TYMED_HGLOBAL.0 as u32,
        );
        // SAFETY: the object lives in this thread; the medium is released below.
        let mut medium = unsafe { object.GetData(&descriptor_etc) }.expect("descriptor");
        // SAFETY: a TYMED_HGLOBAL medium owns its block, locked only here.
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

        // The contents, materialized on this first request.
        let contents_etc = format_etc(file_contents_format(), 0, TYMED_ISTREAM.0 as u32);
        // SAFETY: same object, medium released below.
        let mut medium = unsafe { object.GetData(&contents_etc) }.expect("contents");
        // SAFETY: the union arm matches the TYMED_ISTREAM the provider set.
        unsafe {
            let stream = medium
                .u
                .pstm
                .as_ref()
                .expect("stream")
                .clone();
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

        // An index past the selection is a format error, not a panic.
        let missing = format_etc(file_contents_format(), 3, TYMED_ISTREAM.0 as u32);
        // SAFETY: the object lives in this thread.
        assert!(unsafe { object.GetData(&missing) }.is_err());

        reset();
    }
}
