//! Windows: the shell's own icon, through `IShellItemImageFactory`.
//!
//! The COM plumbing lives in [`crate::fs::windows_image`] because the shell's
//! context-menu code reaches the same extractor to turn an icon path into bytes,
//! and the two callers have to agree on one apartment and one cache rather than
//! maintaining two.
//!
//! What this module adds is the seam: the icon the shell draws is pixels
//! (`BitmapLayout`), and the PNG form exists only for callers that need
//! self-contained bytes. [`extract`] keeps the PNG form for `data:` URLs;
//! [`extract_decoded`] and [`extract_type_decoded`] hand over pixels. `IShellItemImageFactory` resolves a directory exactly
//! as it resolves a file, so `is_dir` needs no branch here — unlike on Linux,
//! where a folder's icon lives in a different context of the theme than a
//! file's does.
//!
//! The one exception is [`extract_type`], which does not go through that
//! pipeline: a type icon is a question about a *registration*, not about a file,
//! and the shell answers it from the name alone.

use super::{BitmapLayout, FileIcon};
use crate::fs::windows_image::{ShellBitmap, ShellImage, shell_image_bitmap, shell_image_png};
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON, SHGFI_SYSICONINDEX,
    SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHGetImageList, SHIL_EXTRALARGE, SHIL_JUMBO,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

pub(super) fn extract(path: &str, size: u32, _is_dir: bool) -> Option<FileIcon> {
    // ICONONLY keeps document thumbnails out — views pair these icons with
    // their own image thumbnails.
    let bytes = shell_image_png(path, size, ShellImage::Icon)?;
    Some(FileIcon {
        mime: "image/png",
        bytes,
        bitmap: None,
    })
}

/// The same icon as [`extract`], as raw RGBA pixels: the Qt provider adopts
/// them directly, so neither the encoder here nor `QImage::fromData` on the
/// other side runs.
pub(super) fn extract_decoded(path: &str, size: u32, _is_dir: bool) -> Option<FileIcon> {
    shell_image_bitmap(path, size, ShellImage::Icon).map(raw_icon)
}

/// The icon the shell is *registered* to draw for an extension — the same bitmap
/// for every file that shares it, which is what makes one request serve a column.
///
/// `SHGetFileInfoW` with `SHGFI_USEFILEATTRIBUTES` is the extractor that answers
/// that question from the name alone: it resolves the registered class off the
/// extension and never opens the file. `SHDefExtractIconW` would be the more
/// direct call, but on Windows 11 24H2+ it fails with `E_FAIL` for a name with no
/// file behind it — measured on build 26340 — while this path still returns the
/// registered icon, and the generic document icon for a type nothing claims.
///
/// `SHGetFileInfoW` answers the icon handle at 16 or 32 px (`SHGFI_SMALLICON`
/// vs `SHGFI_LARGEICON`). At 200% scaling a row asks for 36 device pixels or
/// more, so above 32 px the same system-image-list index is resolved through
/// `SHGetImageList(SHIL_EXTRALARGE)` (48 px) or `SHIL_JUMBO` (256 px) instead
/// of upscaling the 32 px frame. Fallback stays on the 32/16 pair when the
/// image list is unavailable.
pub(super) fn extract_type(extension: &str, size: u32) -> Option<FileIcon> {
    let png = registered_icon(&format!("type.{extension}"), FILE_ATTRIBUTE_NORMAL.0, size)
        .and_then(icon_to_bitmap)
        .and_then(crate::fs::windows_image::rgba_to_png)?;
    Some(FileIcon {
        mime: "image/png",
        bytes: png,
        bitmap: None,
    })
}

pub(super) fn extract_type_decoded(extension: &str, size: u32) -> Option<FileIcon> {
    registered_icon(&format!("type.{extension}"), FILE_ATTRIBUTE_NORMAL.0, size)
        .and_then(icon_to_bitmap)
        .map(raw_icon)
}

/// The generic folder glyph. Every directory without custom artwork (a
/// `desktop.ini` icon, a known folder's own image) draws this, so the image
/// provider can cache one answer for a whole column instead of asking the shell
/// once per directory. `SHGFI_USEFILEATTRIBUTES` lets the shell classify the
/// name by the attribute alone; the path does not have to exist.
pub(super) fn folder_decoded(size: u32) -> Option<FileIcon> {
    folder_icon(size).map(raw_icon)
}

fn folder_icon(size: u32) -> Option<ShellBitmap> {
    registered_icon("folder", FILE_ATTRIBUTE_DIRECTORY.0, size).and_then(icon_to_bitmap)
}

fn raw_icon(bitmap: ShellBitmap) -> FileIcon {
    FileIcon {
        mime: "image/rgba8",
        bytes: bitmap.bytes,
        bitmap: Some(BitmapLayout {
            width: bitmap.width,
            height: bitmap.height,
            stride: bitmap.stride,
            // The shell's alpha is kept as it always was through the PNG path,
            // which also has no premultiplied form: Qt receives straight RGBA.
            premultiplied: false,
        }),
    }
}

/// The `HICON` `SHGetFileInfoW` resolves for `name` and the given attributes,
/// destroyed before this returns.
fn registered_icon(name: &str, attributes: u32, size: u32) -> Option<HICON> {
    if size > 32
        && let Some(icon) = image_list_icon(name, attributes, size)
    {
        return Some(icon);
    }
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    let mut info = SHFILEINFOW::default();
    let flags = SHGFI_ICON
        | SHGFI_USEFILEATTRIBUTES
        | if size <= 16 {
            SHGFI_SMALLICON
        } else {
            SHGFI_LARGEICON
        };
    // SAFETY: `name` is a null-terminated buffer that outlives the call, and
    // `info` is a valid out-parameter for the size the API is told.
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(name.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attributes),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if result == 0 || info.hIcon.is_invalid() {
        return None;
    }

    Some(info.hIcon)
}

/// The registered type/class icon at the next system image-list size above
/// `size`: 48 px (`SHIL_EXTRALARGE`) up to 48, then 256 px (`SHIL_JUMBO`).
/// The index comes from the same `SHGetFileInfoW(SHGFI_USEFILEATTRIBUTES)`
/// lookup, so nothing is opened on disk.
fn image_list_icon(name: &str, attributes: u32, size: u32) -> Option<HICON> {
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();
    // SAFETY: `name` is a null-terminated buffer that outlives the call, and
    // `info` is a valid out-parameter.
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(name.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attributes),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
        )
    };
    if result == 0 {
        return None;
    }

    let list = if size <= 48 {
        SHIL_EXTRALARGE
    } else {
        SHIL_JUMBO
    };
    // SAFETY: `SHGetImageList` hands back a live shell image list for the
    // requested system size and the returned interface releases it on drop.
    let list: IImageList = unsafe { SHGetImageList(list as i32) }.ok()?;
    // SAFETY: the index came from the system image list query above and the
    // flags ask for the alpha-blended icon the caller owns.
    let icon = unsafe { list.GetIcon(info.iIcon, ILD_TRANSPARENT.0) }.ok()?;
    (!icon.is_invalid()).then_some(icon)
}

/// An `HICON` as raw pixels, through the colour bitmap inside it.
///
/// The same two steps the context-menu code runs for a command's icon resource:
/// `GetIconInfo` for the DIB, then [`crate::fs::windows_image::bitmap_to_rgba`]
/// out of GDI. A monochrome icon carries no colour bitmap, which the shared
/// conversion reads as the miss it is — the generic glyph beats a black-and-white
/// surprise.
fn icon_to_bitmap(icon: HICON) -> Option<ShellBitmap> {
    let mut info = ICONINFO::default();
    // SAFETY: `icon` is a live icon handle and `info` a valid out-pointer.
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;

    let bitmap = crate::fs::windows_image::bitmap_to_rgba(info.hbmColor);
    // SAFETY: `GetIconInfo` hands over two bitmaps that the caller owns, and
    // the icon itself came from `SHGetFileInfoW`.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        let _ = DestroyIcon(icon);
    }
    bitmap
}
