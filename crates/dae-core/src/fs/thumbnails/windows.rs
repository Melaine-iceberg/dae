//! Windows thumbnails: the shell cache, Media Foundation video frames, and a
//! private on-disk cache for the frames we decode ourselves.
//!
//! `IShellItemImageFactory` still owns PDF/HEIC/etc. and is the fallback for a
//! video Media Foundation cannot open (a third-party codec handler may claim
//! it). For video it is slow on a cold miss: the shell's thumbnail surrogate
//! pays ~85 ms for a 1080p clip and ~155 ms for 4K before our process even gets
//! the bitmap. An `IMFSourceReader` backed by a D3D11 video decoder
//! (`MF_SOURCE_READER_D3D_MANAGER`) decodes the same first frame in-process in
//! ~10-20 ms with almost no CPU; the RGBA frame is kept in
//! `%LOCALAPPDATA%\<app>\thumbnail-cache` so revisits skip decoding entirely.
//!
//! Only H.264/AVC up to 4096 px is routed through this path. Larger frames
//! (the 4500×3000 Windows OOBE clip is one) and codecs a GPU may decode in
//! software fall back to the shell rather than burning ten cores.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Thumbnail;
use crate::fs::icons::BitmapLayout;
use crate::fs::windows_image::{self, ShellImage};

/// Video extensions `DESKTOP_RENDERED_EXTENSIONS` asks the desktop for. Other
/// desktop-produced types (PDF, HEIC, ...) stay on the shell path.
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"];

const CACHE_DIR: &str = "thumbnail-cache";
const CACHE_MAGIC: &[u8; 4] = b"DAE1";
const CACHE_HEADER_BYTES: usize = 20;

/// How a video's first frame becomes a thumbnail: fit `box_size` (long edge)
/// preserving aspect ratio. Zero impossible for sane inputs, but guard tiny
/// ratios so Media Foundation never receives a zero-sized type.
fn thumbnail_size(width: u32, height: u32, box_size: u32) -> (u32, u32) {
    if width == 0 || height == 0 || box_size == 0 {
        return (0, 0);
    }
    let box_size = u64::from(box_size);
    let width = u64::from(width);
    let height = u64::from(height);
    let (tw, th) = if width >= height {
        (box_size, (height * box_size + width / 2) / width)
    } else {
        ((width * box_size + height / 2) / height, box_size)
    };
    (tw.max(1) as u32, th.max(1) as u32)
}

fn is_video_path(path: &str) -> bool {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    VIDEO_EXTENSIONS.contains(&extension.as_str())
}

fn cache_root() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    Some(
        PathBuf::from(base)
            .join(crate::paths::APP_IDENTIFIER)
            .join(CACHE_DIR),
    )
}

fn md5_hex(bytes: &[u8]) -> String {
    use md5::Digest as _;

    let mut digest = md5::Md5::new();
    digest.update(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = digest.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// Cache identity: path, requested long edge and the source mtime (which the
/// caller already stat'ed for QML's own revision key). No mtime means no key;
/// callers without one keep the uncached path rather than risk a stale frame.
fn cache_key(path: &str, size: u32, modified: Option<SystemTime>) -> Option<String> {
    let stamp = modified?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let mut input = Vec::with_capacity(path.len() + 48);
    input.extend_from_slice(b"dae-thumbnail-v1\0");
    input.extend_from_slice(path.as_bytes());
    input.push(0);
    input.extend_from_slice(&size.to_le_bytes());
    input.extend_from_slice(&stamp.to_le_bytes());
    Some(md5_hex(&input))
}

fn read_cached(
    root: &Path,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
) -> Option<Thumbnail> {
    let key = cache_key(path, size, modified)?;
    let mut file = File::open(root.join(format!("{key}.rgba"))).ok()?;
    let mut header = [0u8; CACHE_HEADER_BYTES];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(header[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(header[8..12].try_into().ok()?);
    let stride = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let flags = u32::from_le_bytes(header[16..20].try_into().ok()?);
    if flags != 0 || width == 0 || height == 0 || width > 8192 || height > 8192 {
        return None;
    }
    if stride != width.checked_mul(4)? {
        return None;
    }
    let expected = usize::try_from(stride)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if file.metadata().ok()?.len() != (CACHE_HEADER_BYTES + expected) as u64 {
        return None;
    }
    let mut bytes = vec![0u8; expected];
    file.read_exact(&mut bytes).ok()?;
    Some(Thumbnail {
        mime: "image/rgba8",
        bytes,
        path: None,
        bitmap: Some(BitmapLayout {
            width,
            height,
            stride,
            premultiplied: false,
        }),
    })
}

fn write_cached(
    root: Option<&Path>,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    thumb: &Thumbnail,
) {
    let Some(root) = root else { return };
    let Some(bitmap) = thumb.bitmap else { return };
    if bitmap.premultiplied
        || bitmap.width == 0
        || bitmap.height == 0
        || bitmap.stride != bitmap.width.saturating_mul(4)
    {
        return;
    }
    let Some(expected) = usize::try_from(bitmap.stride)
        .ok()
        .and_then(|stride| stride.checked_mul(usize::try_from(bitmap.height).ok()?))
    else {
        return;
    };
    if thumb.bytes.len() != expected {
        return;
    }
    let Some(key) = cache_key(path, size, modified) else {
        return;
    };
    if std::fs::create_dir_all(root).is_err() {
        return;
    }

    let mut header = [0u8; CACHE_HEADER_BYTES];
    header[..4].copy_from_slice(CACHE_MAGIC);
    header[4..8].copy_from_slice(&bitmap.width.to_le_bytes());
    header[8..12].copy_from_slice(&bitmap.height.to_le_bytes());
    header[12..16].copy_from_slice(&bitmap.stride.to_le_bytes());
    header[16..20].copy_from_slice(&0u32.to_le_bytes());

    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let temp = root.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let target = root.join(format!("{key}.rgba"));
    let mut file = match File::create(&temp) {
        Ok(file) => file,
        Err(_) => return,
    };
    let written = file
        .write_all(&header)
        .and_then(|_| file.write_all(&thumb.bytes));
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return;
    }
    if std::fs::rename(&temp, &target).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

fn shell_thumbnail(path: &str, size: u32, kind: ShellImage) -> Option<Thumbnail> {
    windows_image::shell_image_bitmap(path, size, kind).map(|bitmap| Thumbnail {
        mime: "image/rgba8",
        bytes: bitmap.bytes,
        path: None,
        bitmap: Some(BitmapLayout {
            width: bitmap.width,
            height: bitmap.height,
            stride: bitmap.stride,
            premultiplied: false,
        }),
    })
}

#[cfg(windows)]
mod media_foundation {
    use std::sync::LazyLock;

    use windows::core::{PCWSTR, Interface};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, ID3D11Device,
        ID3D11Multithread,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
        IMFSourceReader, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_MT_VIDEO_ROTATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MFMediaType_Video,
        MFStartup, MFSTARTUP_FULL, MFVideoFormat_H264, MFVideoFormat_RGB32,
        MFVideoInterlace_Progressive, MF_VERSION, MFCreateAttributes, MFCreateDXGIDeviceManager,
        MFCreateMediaType, MFCreateSourceReaderFromURL,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    use super::thumbnail_size;
    use crate::fs::icons::BitmapLayout;
    use crate::fs::thumbnails::Thumbnail;

    /// Hardware H.264 decoders top out at 4096 px; asking for more makes Media
    /// Foundation silently use a software decoder that burns every core.
    const MAX_HARDWARE_EDGE: u32 = 4096;

    thread_local! {
        static COM_READY: () = {
            unsafe {
                // Media Foundation works in either apartment; a failure here is
                // usually RPC_E_CHANGED_MODE because a provider worker already
                // initialized COM for WIC, which is fine.
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
        };
    }

    static MF_READY: LazyLock<bool> = LazyLock::new(|| unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok()
    });

    struct Hardware {
        _device: ID3D11Device,
        manager: IMFDXGIDeviceManager,
    }

    thread_local! {
        static HARDWARE: Option<Hardware> = create_hardware();
    }

    fn create_hardware() -> Option<Hardware> {
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .ok()?;
            let device = device?;
            // Media Foundation's decoder is multithreaded; an unprotected
            // immediate context is undefined behaviour.
            if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
                let _ = multithread.SetMultithreadProtected(true);
            }
            let mut token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
            let manager = manager?;
            manager.ResetDevice(&device, token).ok()?;
            Some(Hardware {
                _device: device,
                manager,
            })
        }
    }

    /// First video frame at `box_size` long edge, as top-down RGBA8.
    ///
    /// Returns `None` for everything Media Foundation cannot do cleanly
    /// (unsupported codec, empty/audio stream, rotated video, oversized
    /// frame, no hardware decoder); the caller falls back to the shell handler.
    pub(super) fn first_frame(path: &str, box_size: u32) -> Option<Thumbnail> {
        if box_size == 0 {
            return None;
        }
        COM_READY.with(|_| ());
        if !*MF_READY {
            return None;
        }
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        HARDWARE.with(|hardware| {
            let hardware = hardware.as_ref()?;
            unsafe {
                decode(
                    PCWSTR::from_raw(wide.as_ptr()),
                    box_size,
                    hardware,
                )
            }
        })
    }

    unsafe fn decode(url: PCWSTR, box_size: u32, hardware: &Hardware) -> Option<Thumbnail> {
        let mut attributes: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attributes, 4).ok()? };
        let attributes = attributes?;
        unsafe {
            attributes
                .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &hardware.manager)
                .ok()?;
            attributes
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .ok()?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .ok()?;
        }

        let reader: IMFSourceReader =
            unsafe { MFCreateSourceReaderFromURL(url, &attributes).ok()? };
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

        let native = unsafe { reader.GetNativeMediaType(stream, 0).ok()? };
        let subtype = unsafe { native.GetGUID(&MF_MT_SUBTYPE).ok()? };
        if subtype != MFVideoFormat_H264 {
            return None;
        }
        let packed = unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE).ok()? };
        let source_width = (packed >> 32) as u32;
        let source_height = (packed & 0xffff_ffff) as u32;
        if source_width == 0
            || source_height == 0
            || source_width > MAX_HARDWARE_EDGE
            || source_height > MAX_HARDWARE_EDGE
        {
            return None;
        }
        // A rotated phone clip needs the container's orientation transform;
        // let the shell's handler apply it rather than risk a sideways frame.
        if unsafe { native.GetUINT32(&MF_MT_VIDEO_ROTATION) }.unwrap_or(0) != 0 {
            return None;
        }
        let (width, height) = thumbnail_size(source_width, source_height, box_size);
        if width == 0 || height == 0 {
            return None;
        }

        let output: IMFMediaType = unsafe { MFCreateMediaType().ok()? };
        unsafe {
            output
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .ok()?;
            output
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .ok()?;
            output
                .SetUINT64(
                    &MF_MT_FRAME_SIZE,
                    (u64::from(width) << 32) | u64::from(height),
                )
                .ok()?;
            output
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .ok()?;
            reader.SetCurrentMediaType(stream, None, &output).ok()?;
        }

        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        for _ in 0..8 {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                reader
                    .ReadSample(
                        stream,
                        0,
                        None,
                        Some(&mut flags),
                        None,
                        Some(&mut sample),
                    )
                    .ok()?;
            }
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                return None;
            }
            let Some(sample) = sample else { continue };
            let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer().ok()? };
            let length = usize::try_from(unsafe { buffer.GetCurrentLength().ok()? }).ok()?;
            if length != expected {
                return None;
            }
            let mut pointer: *mut u8 = std::ptr::null_mut();
            let mut capacity = 0u32;
            let mut current = 0u32;
            let locked = unsafe {
                buffer.Lock(&mut pointer, Some(&mut capacity), Some(&mut current))
            };
            if locked.is_err() {
                return None;
            }
            let result = if pointer.is_null() || usize::try_from(current).ok()? < expected {
                None
            } else {
                let mut bytes = vec![0u8; expected];
                unsafe {
                    std::ptr::copy_nonoverlapping(pointer, bytes.as_mut_ptr(), expected);
                }
                // MFVideoFormat_RGB32 is D3DFMT_X8R8G8B8: memory order B,G,R,X.
                // The X byte arrives 0 from the hardware path; write opaque
                // alpha so Format_RGBA8888 is actually visible.
                for pixel in bytes.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
                Some(Thumbnail {
                    mime: "image/rgba8",
                    bytes,
                    path: None,
                    bitmap: Some(BitmapLayout {
                        width,
                        height,
                        stride: width * 4,
                        premultiplied: false,
                    }),
                })
            };
            let _ = unsafe { buffer.Unlock() };
            return result;
        }
        None
    }
}

#[cfg(windows)]
fn mf_video_thumbnail(path: &str, size: u32) -> Option<Thumbnail> {
    media_foundation::first_frame(path, size)
}

/// A shell handler is the fallback for a video Media Foundation could not
/// decode, and the only producer for every other desktop-rendered type.
pub(super) fn extract(
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    cache_only: bool,
) -> Option<Thumbnail> {
    let root = cache_root();
    if let Some(thumb) = root
        .as_deref()
        .and_then(|root| read_cached(root, path, size, modified))
    {
        return Some(thumb);
    }
    if cache_only {
        return shell_thumbnail(path, size, ShellImage::ThumbnailCached);
    }
    if is_video_path(path) {
        // Explorer (or an earlier shell request) may already have a thumbnail;
        // use it before decoding. `INCACHEONLY` makes a miss cheap and never
        // starts the slow shell surrogate.
        if let Some(thumb) = shell_thumbnail(path, size, ShellImage::ThumbnailCached) {
            write_cached(root.as_deref(), path, size, modified, &thumb);
            return Some(thumb);
        }
        if let Some(thumb) = mf_video_thumbnail(path, size) {
            write_cached(root.as_deref(), path, size, modified, &thumb);
            return Some(thumb);
        }
    }
    let thumb = shell_thumbnail(path, size, ShellImage::Thumbnail)?;
    if is_video_path(path) {
        write_cached(root.as_deref(), path, size, modified, &thumb);
    }
    Some(thumb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample_thumbnail(width: u32, height: u32) -> Thumbnail {
        let stride = width * 4;
        let bytes = (0..(stride * height) as u8).collect();
        Thumbnail {
            mime: "image/rgba8",
            bytes,
            path: None,
            bitmap: Some(BitmapLayout {
                width,
                height,
                stride,
                premultiplied: false,
            }),
        }
    }

    #[test]
    fn thumbnail_size_fits_the_box_and_preserves_aspect() {
        assert_eq!(thumbnail_size(1920, 1080, 228), (228, 128));
        assert_eq!(thumbnail_size(3840, 2160, 228), (228, 128));
        assert_eq!(thumbnail_size(1080, 1920, 228), (128, 228));
        assert_eq!(thumbnail_size(4500, 3000, 228), (228, 152));
        assert_eq!(thumbnail_size(0, 1080, 228), (0, 0));
        assert_eq!(thumbnail_size(10000, 1, 10), (10, 1));
    }

    #[test]
    fn video_extensions_match_the_desktop_set() {
        assert!(is_video_path("C:/clips/a.MP4"));
        assert!(is_video_path("C:/clips/a.mov"));
        assert!(is_video_path("C:/clips/a.webm"));
        assert!(!is_video_path("C:/clips/a.pdf"));
        assert!(!is_video_path("C:/clips/no-extension"));
    }

    #[test]
    fn disk_cache_round_trips_and_invalidates_on_mtime_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let modified = Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let thumb = sample_thumbnail(4, 2);
        write_cached(Some(root), "C:/clips/a.mp4", 228, modified, &thumb);

        let hit = read_cached(root, "C:/clips/a.mp4", 228, modified).unwrap();
        assert_eq!(hit.bytes, thumb.bytes);
        let layout = hit.bitmap.unwrap();
        assert_eq!((layout.width, layout.height, layout.stride), (4, 2, 16));

        assert!(read_cached(root, "C:/clips/a.mp4", 96, modified).is_none());
        let newer = Some(UNIX_EPOCH + Duration::from_secs(1_700_000_001));
        assert!(read_cached(root, "C:/clips/a.mp4", 228, newer).is_none());
        assert!(read_cached(root, "C:/clips/a.mp4", 228, None).is_none());
    }

    #[test]
    fn disk_cache_rejects_truncated_and_corrupted_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let modified = Some(UNIX_EPOCH + Duration::from_secs(100));
        let thumb = sample_thumbnail(2, 2);
        write_cached(Some(root), "C:/clips/b.mp4", 228, modified, &thumb);
        let key = cache_key("C:/clips/b.mp4", 228, modified).unwrap();
        let file = root.join(format!("{key}.rgba"));

        let bytes = std::fs::read(&file).unwrap();
        std::fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_cached(root, "C:/clips/b.mp4", 228, modified).is_none());

        let mut broken = bytes.clone();
        broken[0] = b'X';
        std::fs::write(&file, &broken).unwrap();
        assert!(read_cached(root, "C:/clips/b.mp4", 228, modified).is_none());
    }
}
