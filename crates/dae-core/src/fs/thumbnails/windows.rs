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
        IMF2DBuffer, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
        IMFSourceReader, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_D3D_MANAGER,
        MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READERF_ENDOFSTREAM, MFMediaType_Video, MFStartup, MFSTARTUP_FULL,
        MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_HEVC_ES,
        MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MF_VERSION, MFCreateAttributes,
        MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateSourceReaderFromURL,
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
                    Some(hardware),
                    false,
                )
            }
        })
    }

    /// High-resolution poster frame decode for preview panes: never upscales
    /// past source dimensions, accepts any Media Foundation codec, handles
    /// hardware row pitch / rotation, and retries without D3D11 if the
    /// hardware path declines the file.
    pub(super) fn first_frame_high_res(path: &str, box_size: u32) -> Option<Thumbnail> {
        if box_size == 0 {
            return None;
        }
        COM_READY.with(|_| ());
        if !*MF_READY {
            return None;
        }
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let url = PCWSTR::from_raw(wide.as_ptr());
        if let Some(thumb) = HARDWARE.with(|hardware| {
            let hardware = hardware.as_ref()?;
            unsafe { decode(url, box_size, Some(hardware), true) }
        }) {
            return Some(thumb);
        }
        unsafe { decode(url, box_size, None, true) }
    }

    fn even_floor(value: u32) -> u32 {
        (value & !1).max(2)
    }

    pub(super) fn rotate_rgba(bytes: Vec<u8>, width: u32, height: u32, degrees: u32) -> (Vec<u8>, u32, u32) {
        let w = width as usize;
        let h = height as usize;
        let src_row = w * 4;
        match degrees % 360 {
            90 => {
                let mut out = vec![0u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let si = y * src_row + x * 4;
                        let di = (x * h + (h - 1 - y)) * 4;
                        out[di..di + 4].copy_from_slice(&bytes[si..si + 4]);
                    }
                }
                (out, height, width)
            }
            180 => {
                let mut out = vec![0u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let si = y * src_row + x * 4;
                        let di = ((h - 1 - y) * w + (w - 1 - x)) * 4;
                        out[di..di + 4].copy_from_slice(&bytes[si..si + 4]);
                    }
                }
                (out, width, height)
            }
            270 => {
                let mut out = vec![0u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let si = y * src_row + x * 4;
                        let di = ((w - 1 - x) * h + y) * 4;
                        out[di..di + 4].copy_from_slice(&bytes[si..si + 4]);
                    }
                }
                (out, height, width)
            }
            _ => (bytes, width, height),
        }
    }

    unsafe fn set_rgb32_output(
        reader: &IMFSourceReader,
        stream: u32,
        target_size: Option<(u32, u32)>,
    ) -> bool {
        let Ok(output): Result<IMFMediaType, _> = (unsafe { MFCreateMediaType() }) else {
            return false;
        };
        let ok = unsafe {
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_ok()
                && output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).is_ok()
                && output
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .is_ok()
                && match target_size {
                    Some((w, h)) => output
                        .SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))
                        .is_ok(),
                    None => true,
                }
                && reader.SetCurrentMediaType(stream, None, &output).is_ok()
        };
        ok
    }

    unsafe fn decode(
        url: PCWSTR,
        box_size: u32,
        hardware: Option<&Hardware>,
        high_res: bool,
    ) -> Option<Thumbnail> {
        let mut attributes: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attributes, 4).ok()? };
        let attributes = attributes?;
        unsafe {
            if let Some(hw) = hardware {
                attributes
                    .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &hw.manager)
                    .ok()?;
            }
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
        if !high_res {
            let hw = hardware?;
            let supported = if subtype == MFVideoFormat_H264 {
                true
            } else if subtype == MFVideoFormat_HEVC || subtype == MFVideoFormat_HEVC_ES {
                hw.decoders.hevc
            } else if subtype == MFVideoFormat_AV1 {
                hw.decoders.av1
            } else {
                false
            };
            if !supported {
                return None;
            }
        }
        let packed = unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE).ok()? };
        let source_width = (packed >> 32) as u32;
        let source_height = (packed & 0xffff_ffff) as u32;
        if source_width == 0 || source_height == 0 {
            return None;
        }
        if !high_res && (source_width > MAX_HARDWARE_EDGE || source_height > MAX_HARDWARE_EDGE) {
            return None;
        }
        let rotation = unsafe { native.GetUINT32(&MF_MT_VIDEO_ROTATION) }.unwrap_or(0) % 360;
        if !high_res && rotation != 0 {
            return None;
        }

        // Never ask Media Foundation to upscale past the video's native pixels.
        let source_max = source_width.max(source_height);
        let resize_target = if source_max <= box_size {
            None
        } else {
            let (tw, th) = thumbnail_size(source_width, source_height, box_size);
            Some((even_floor(tw), even_floor(th)))
        };

        let (negotiated, expected_w, expected_h) = match resize_target {
            Some((tw, th)) if unsafe { set_rgb32_output(&reader, stream, Some((tw, th))) } => {
                (true, tw, th)
            }
            Some(_) => (
                unsafe { set_rgb32_output(&reader, stream, None) },
                source_width,
                source_height,
            ),
            None => (
                unsafe { set_rgb32_output(&reader, stream, None) },
                source_width,
                source_height,
            ),
        };
        if !negotiated {
            return None;
        }

        let current_type = unsafe { reader.GetCurrentMediaType(stream).ok()? };
        let out_packed = unsafe { current_type.GetUINT64(&MF_MT_FRAME_SIZE).ok()? };
        let out_width = (out_packed >> 32) as u32;
        let out_height = (out_packed & 0xffff_ffff) as u32;
        if out_width == 0 || out_height == 0 {
            return None;
        }
        // Clip any decoder padding (e.g. 1088 macroblock height for 1080p).
        let copy_width = out_width.min(expected_w);
        let copy_height = out_height.min(expected_h);
        let default_stride = unsafe { current_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|raw| raw as i32)
            .unwrap_or_else(|_| (out_width * 4) as i32);

        let max_reads = if high_res { 16 } else { 8 };
        let row_bytes = usize::try_from(copy_width).ok()?.checked_mul(4)?;
        let expected_tight = row_bytes.checked_mul(usize::try_from(copy_height).ok()?)?;

        for _ in 0..max_reads {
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

            let mut raw_rgba: Option<Vec<u8>> = None;
            if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
                let mut scanline0: *mut u8 = std::ptr::null_mut();
                let mut pitch: i32 = 0;
                if unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }.is_ok() {
                    let abs_pitch = pitch.unsigned_abs() as usize;
                    if !scanline0.is_null() && abs_pitch >= row_bytes {
                        let mut bytes = vec![0u8; expected_tight];
                        for y in 0..copy_height as usize {
                            let src_row = unsafe { scanline0.offset(y as isize * pitch as isize) };
                            let dst_row = &mut bytes[y * row_bytes..(y + 1) * row_bytes];
                            unsafe {
                                std::ptr::copy_nonoverlapping(src_row, dst_row.as_mut_ptr(), row_bytes);
                            }
                        }
                        raw_rgba = Some(bytes);
                    }
                    let _ = unsafe { buf2d.Unlock2D() };
                }
            }

            if raw_rgba.is_none() {
                let mut pointer: *mut u8 = std::ptr::null_mut();
                let mut capacity = 0u32;
                let mut current = 0u32;
                if unsafe { buffer.Lock(&mut pointer, Some(&mut capacity), Some(&mut current)) }.is_err() {
                    return None;
                }
                let abs_stride = default_stride.unsigned_abs() as usize;
                let avail = usize::try_from(current).ok().unwrap_or(0);
                let needed = abs_stride.saturating_mul(out_height as usize);
                if !pointer.is_null() && abs_stride >= row_bytes && avail >= needed {
                    let mut bytes = vec![0u8; expected_tight];
                    for y in 0..copy_height as usize {
                        let src_y = if default_stride >= 0 {
                            y
                        } else {
                            (out_height as usize) - 1 - y
                        };
                        let src_row = unsafe { pointer.add(src_y * abs_stride) };
                        let dst_row = &mut bytes[y * row_bytes..(y + 1) * row_bytes];
                        unsafe {
                            std::ptr::copy_nonoverlapping(src_row, dst_row.as_mut_ptr(), row_bytes);
                        }
                    }
                    raw_rgba = Some(bytes);
                }
                let _ = unsafe { buffer.Unlock() };
            }

            let Some(mut bytes) = raw_rgba else {
                return None;
            };
            // MFVideoFormat_RGB32 is D3DFMT_X8R8G8B8: memory order B,G,R,X.
            // The X byte arrives 0 from the hardware path; write opaque alpha
            // so Format_RGBA8888 is actually visible.
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            let (final_bytes, final_w, final_h) = if rotation != 0 {
                rotate_rgba(bytes, copy_width, copy_height, rotation)
            } else {
                (bytes, copy_width, copy_height)
            };
            return Some(Thumbnail {
                mime: "image/rgba8",
                bytes: final_bytes,
                path: None,
                bitmap: Some(BitmapLayout {
                    width: final_w,
                    height: final_h,
                    stride: final_w * 4,
                    premultiplied: false,
                }),
                bgra: false,
            });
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
        fn rotate_rgba_rotates_clockwise_correctly() {
            // 2x3 image with pixel index encoded in R channel.
            let src: Vec<u8> = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
            let (r90, w90, h90) = rotate_rgba(src.clone(), 2, 3, 90);
            assert_eq!((w90, h90), (3, 2));
            let r_at = |buf: &[u8], w: u32, x: u32, y: u32| buf[((y * w + x) * 4) as usize];
            assert_eq!(r_at(&r90, w90, 2, 0), 0);
            assert_eq!(r_at(&r90, w90, 0, 0), 4);
            let (r180, w180, h180) = rotate_rgba(src.clone(), 2, 3, 180);
            assert_eq!((w180, h180), (2, 3));
            assert_eq!(r_at(&r180, w180, 1, 2), 0);
            let (r270, w270, h270) = rotate_rgba(src, 2, 3, 270);
            assert_eq!((w270, h270), (3, 2));
            assert_eq!(r_at(&r270, w270, 0, 1), 0);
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

#[cfg(windows)]
fn mf_video_thumbnail_high_res(path: &str, size: u32) -> Option<Thumbnail> {
    media_foundation::first_frame_high_res(path, size)
}

/// A shell handler is the fallback for a video Media Foundation could not
/// decode, and the only producer for every other desktop-rendered type.
pub(super) fn extract(
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    cache_only: bool,
) -> Option<Thumbnail> {
    extract_with_mode(path, size, modified, cache_only, false)
}

/// High-resolution poster frame extraction for video previews: bypasses
/// Explorer's small cached thumbnail (`SIIGBF_INCACHEONLY`) and rejects any
/// undersized cached bitmap so Media Foundation decodes a crisp frame at `size`.
pub(super) fn extract_preview(
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
) -> Option<Thumbnail> {
    extract_with_mode(path, size, modified, false, true)
}

fn extract_with_mode(
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    cache_only: bool,
    high_res: bool,
) -> Option<Thumbnail> {
    let root = super::cache::cache_root();
    let min_edge = if high_res { size.min(640) } else { 0 };
    if let Some(thumb) = root.and_then(|root| read_cached(root, path, size, modified)) {
        let edge = thumb
            .bitmap
            .map_or(size, |bitmap| bitmap.width.max(bitmap.height));
        if edge >= min_edge {
            return Some(thumb);
        }
    }
    if cache_only {
        return shell_thumbnail(path, size, ShellImage::ThumbnailCached);
    }
    if is_video_path(path) {
        if high_res {
            if let Some(thumb) = mf_video_thumbnail_high_res(path, size) {
                write_cached(root, path, size, modified, &thumb);
                return Some(thumb);
            }
            log::debug!(
                target: "dae",
                "high-res MF poster decode declined {path} (box={size}); falling back to shell"
            );
        } else {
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
    }
    if crate::fs::document::is_pdf_path(path) {
        if let Some(png) = crate::fs::document::render_pdf_thumbnail_png(path, size) {
            return Some(Thumbnail {
                mime: "image/png",
                bytes: png,
                path: None,
                bitmap: None,
                bgra: false,
            });
        }
    }
    let thumb = shell_thumbnail(path, size, ShellImage::Thumbnail)?;
    if is_video_path(path) {
        let edge = thumb
            .bitmap
            .map_or(size, |bitmap| bitmap.width.max(bitmap.height));
        if !high_res || edge >= size.saturating_mul(3) / 4 {
            write_cached(root, path, size, modified, &thumb);
        }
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
