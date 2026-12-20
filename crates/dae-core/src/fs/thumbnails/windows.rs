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
//! H.264/AVC is always routed here up to 4096 px. HEVC and AV1 are routed only
//! when the D3D11 video device advertises the matching hardware decoder profile
//! (and still within 4096 px); larger frames (the 4500×3000 Windows OOBE clip
//! is one) and codecs without a hardware profile fall back to the shell rather
//! than letting Media Foundation silently decode in software on every core.

use std::path::Path;
use std::time::SystemTime;

use super::Thumbnail;
use crate::fs::icons::BitmapLayout;
use crate::fs::windows_image::{self, ShellImage};

/// Video extensions `DESKTOP_RENDERED_EXTENSIONS` asks the desktop for. Other
/// desktop-produced types (PDF, HEIC, ...) stay on the shell path.
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"];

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

fn cache_key(path: &str, size: u32, modified: Option<SystemTime>) -> Option<String> {
    super::cache::video_key(path, size, modified)
}

fn read_cached(
    root: &Path,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
) -> Option<Thumbnail> {
    let key = cache_key(path, size, modified)?;
    let pixels = super::cache::read_entry(root, &key)?;
    Some(Thumbnail {
        mime: "image/rgba8",
        bytes: pixels.bytes,
        path: None,
        bitmap: Some(BitmapLayout {
            width: pixels.width,
            height: pixels.height,
            stride: pixels.stride,
            premultiplied: pixels.premultiplied,
        }),
        bgra: pixels.bgra,
    })
}

fn write_cached(
    root: Option<&Path>,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    thumb: &Thumbnail,
) {
    let Some(bitmap) = thumb.bitmap else { return };
    let Some(key) = cache_key(path, size, modified) else {
        return;
    };
    super::cache::write_entry(
        root,
        &key,
        bitmap.width,
        bitmap.height,
        bitmap.stride,
        bitmap.premultiplied,
        false,
        &thumb.bytes,
    );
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
        bgra: false,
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
        D3D11CreateDevice, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1,
        D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, ID3D11Device, ID3D11Multithread,
        ID3D11VideoDevice,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
        IMFSourceReader, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_MT_VIDEO_ROTATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MFMediaType_Video,
        MFStartup, MFSTARTUP_FULL, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
        MFVideoFormat_HEVC_ES, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MF_VERSION,
        MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
        MFCreateSourceReaderFromURL,
    };
    use windows::core::GUID;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    use super::thumbnail_size;
    use crate::fs::icons::BitmapLayout;
    use crate::fs::thumbnails::Thumbnail;

    /// Hardware decoders top out at 4096 px here; asking for more makes Media
    /// Foundation silently use a software decoder that burns every core.
    const MAX_HARDWARE_EDGE: u32 = 4096;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct HardwareDecoders {
        hevc: bool,
        av1: bool,
    }

    /// Which optional codecs the GPU advertises as hardware decodable. The
    /// decoder MFT for HEVC/AV1 can exist as a software extension even when the
    /// GPU cannot decode it, so ask the D3D11 video device's actual profiles.
    fn decoder_support(profiles: &[GUID]) -> HardwareDecoders {
        let mut support = HardwareDecoders::default();
        for &profile in profiles {
            if profile == D3D11_DECODER_PROFILE_HEVC_VLD_MAIN
                || profile == D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10
            {
                support.hevc = true;
            } else if profile == D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0
                || profile == D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1
                || profile == D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2
            {
                support.av1 = true;
            }
        }
        support
    }

    fn probe_decoders(device: &ID3D11Device) -> HardwareDecoders {
        let Ok(video) = device.cast::<ID3D11VideoDevice>() else {
            return HardwareDecoders::default();
        };
        let count = unsafe { video.GetVideoDecoderProfileCount() };
        let mut profiles = Vec::with_capacity(count as usize);
        for index in 0..count {
            if let Ok(profile) = unsafe { video.GetVideoDecoderProfile(index) } {
                profiles.push(profile);
            }
        }
        decoder_support(&profiles)
    }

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
        decoders: HardwareDecoders,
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
            let decoders = probe_decoders(&device);
            Some(Hardware {
                _device: device,
                manager,
                decoders,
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
        let supported = if subtype == MFVideoFormat_H264 {
            true
        } else if subtype == MFVideoFormat_HEVC || subtype == MFVideoFormat_HEVC_ES {
            hardware.decoders.hevc
        } else if subtype == MFVideoFormat_AV1 {
            hardware.decoders.av1
        } else {
            false
        };
        if !supported {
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
                    bgra: false,
                })
            };
            let _ = unsafe { buffer.Unlock() };
            return result;
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn decoder_support_tracks_only_matching_gpu_profiles() {
            assert_eq!(decoder_support(&[]), HardwareDecoders::default());
            assert_eq!(
                decoder_support(&[D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10]),
                HardwareDecoders {
                    hevc: true,
                    av1: false,
                }
            );
            assert_eq!(
                decoder_support(&[D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0]),
                HardwareDecoders {
                    hevc: false,
                    av1: true,
                }
            );
        }

        #[test]
        #[ignore = "set DAE_VIDEO_FIXTURE to an HEVC/AV1 clip to verify hardware first-frame decode"]
        fn decodes_a_hardware_video_fixture() {
            let path = std::env::var("DAE_VIDEO_FIXTURE")
                .expect("DAE_VIDEO_FIXTURE names an HEVC or AV1 video");
            let thumb = first_frame(&path, 228).expect("hardware first frame decodes");
            let bitmap = thumb.bitmap.expect("raw RGBA bitmap");
            assert_eq!(bitmap.width.max(bitmap.height), 228);
        }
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
    let root = super::cache::cache_root();
    if let Some(thumb) = root.and_then(|root| read_cached(root, path, size, modified)) {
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
            write_cached(root, path, size, modified, &thumb);
            return Some(thumb);
        }
        if let Some(thumb) = mf_video_thumbnail(path, size) {
            write_cached(root, path, size, modified, &thumb);
            return Some(thumb);
        }
    }
    let thumb = shell_thumbnail(path, size, ShellImage::Thumbnail)?;
    if is_video_path(path) {
        write_cached(root, path, size, modified, &thumb);
    }
    Some(thumb)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
