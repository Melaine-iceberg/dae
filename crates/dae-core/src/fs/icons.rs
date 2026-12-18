//! The operating system's own icon for a file or folder.
//!
//! One question asked of whichever platform this was built for. Both shells
//! call it: the Tauri shell serves the bytes through its `fileicon://` protocol,
//! and the Qt shell hands them to a `QQuickImageProvider`. Keeping extraction
//! here means neither shell re-derives the platform search, and a new engine
//! gets the same answers.
//!
//! Why this is a module and not three `#[cfg]` blocks in one caller: each
//! platform reaches its icons through an entirely different mechanism — a COM
//! shell item, an AppKit workspace call, a spec-defined search over the XDG
//! data roots — and two of the three need a resolver of their own that is
//! worth testing apart from the render path that calls it.
//!
//! The three backends answer two questions, `extract` for one entry and
//! `extract_type` for a whole type, and a `None` answer is a normal outcome
//! rather than a failure: it means this file has no icon the OS can name, and the
//! frontend keeps its own artwork.

/// One rendered icon. `mime` travels with the bytes because the producers
/// disagree about format: Linux can hand over a raw RGBA bitmap (the decoded
/// form) or an encoded file, while the other two platforms hand back whatever
/// their shell extracted.
pub struct FileIcon {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
    /// Set when `bytes` is a raw RGBA8 bitmap rather than an encoded file: the
    /// pixels are `R, G, B, A` bytes, and `stride` is the row length in bytes.
    /// `None` means `bytes` is a file the renderer decodes itself.
    pub bitmap: Option<BitmapLayout>,
}

/// The geometry and pixel convention of a raw RGBA8 bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitmapLayout {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// Whether the producer already multiplied `R`, `G` and `B` by `A`. Linux
    /// rasterizes into this form for the Qt provider, whose scene graph blends
    /// premultiplied and would otherwise convert every upload itself.
    pub premultiplied: bool,
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// The freedesktop theme search wrapped for the rows that name an icon rather
/// than a file and travel as one message — a `.desktop`'s `Icon=`, which is
/// where a context menu gets its glyphs. Same cfg as the module's own, which
/// is the same one the shell's `shell_commands::linux` carries — both are built
/// on a Linux host and both are built under `test`, so a Windows machine can
/// type-check and run them.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
pub use linux::named_icon_data_url;

#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(windows)]
use windows as backend;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod backend {
    //! No icon reader is written for this platform. Saying so is the difference
    //! between an app that shows its own glyphs and one that fails to build.
    pub(super) fn extract(_path: &str, _size: u32, _is_dir: bool) -> Option<super::FileIcon> {
        None
    }

    pub(super) fn extract_type(_extension: &str, _size: u32) -> Option<super::FileIcon> {
        None
    }
}

/// The icon the OS would show for `path` at `size` CSS pixels, or `None` when
/// it has none.
///
/// `is_dir` is a parameter rather than something read off the disk because the
/// caller has it already — the listing that made the row reported the entry's
/// kind, and a `stat` per icon request is the blocking read this whole pipeline
/// was moved off the UI thread to avoid. It matters on Linux, where a directory
/// resolves through a different icon context (`places`) than a file does
/// (`mimetypes`) — the two are not interchangeable and guessing from the path
/// would be wrong for a symlink to either. It matters on Windows and macOS for
/// the opposite reason: nothing is guessed there, because a folder's own icon is
/// whatever the user dropped on it, and only the path can name it.
pub fn extract(path: &str, size: u32, is_dir: bool) -> Option<FileIcon> {
    backend::extract(path, size, is_dir)
}

/// The icon the OS would show for a whole *type* at `size`, which is the same
/// answer for every file sharing `extension`.
///
/// No path reaches this function, and that is the point: a request that names a
/// type is asking to share an answer with every other row of that type, so the
/// URL carries the extension alone, the renderer caches one response for the
/// whole column, and the desktop is asked once. Each backend resolves the type
/// through whatever mechanism it can drive from a name — the theme's mimetype
/// context, the registered class icon, LaunchServices — none of which needs the
/// file to exist.
pub fn extract_type(extension: &str, size: u32) -> Option<FileIcon> {
    backend::extract_type(extension, size)
}

/// [`extract`] with an SVG decoded to RGBA pixels where the backend can do it
/// without the encode/decode round trip [`extract`] pays for a data URL.
///
/// The Qt image provider takes this form; a caller that needs self-contained
/// bytes (a `data:` URL) keeps using [`extract`]. Platforms whose shell has no
/// vector form answer exactly like [`extract`], so the bytes are always safe to
/// decode — check [`FileIcon::bitmap`] to know which form arrived.
pub fn extract_decoded(path: &str, size: u32, is_dir: bool) -> Option<FileIcon> {
    #[cfg(target_os = "linux")]
    {
        linux::extract_decoded(path, size, is_dir)
    }
    #[cfg(windows)]
    {
        windows::extract_decoded(path, size, is_dir)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        backend::extract(path, size, is_dir)
    }
}

/// [`extract_type`] with an SVG decoded to RGBA pixels. See [`extract_decoded`].
pub fn extract_type_decoded(extension: &str, size: u32) -> Option<FileIcon> {
    #[cfg(target_os = "linux")]
    {
        linux::extract_type_decoded(extension, size)
    }
    #[cfg(windows)]
    {
        windows::extract_type_decoded(extension, size)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        backend::extract_type(extension, size)
    }
}

/// The OS icon for an extensionless executable file at `size`, decoded to RGBA
/// pixels where supported.
pub fn extract_executable_decoded(size: u32) -> Option<FileIcon> {
    #[cfg(target_os = "linux")]
    {
        linux::extract_executable_decoded(size)
    }
    #[cfg(not(target_os = "linux"))]
    {
        extract_type_decoded("", size)
    }
}

/// The generic directory icon at `size`, decoded to RGBA pixels.
///
/// On Linux the theme search ignores the path for an ordinary directory: every
/// folder without a custom `.directory` icon draws the same `folder` name. On
/// Windows the shell's file-attribute icon answers the same question without a
/// path. Either way the shell can ask for one shared answer and cache it once,
/// instead of keying an identical bitmap by every directory in the listing.
/// macOS returns `None`, because there a folder's own artwork makes the answer
/// path-dependent.
pub fn folder_decoded(size: u32) -> Option<FileIcon> {
    #[cfg(target_os = "linux")]
    {
        linux::extract_folder_decoded(size)
    }
    #[cfg(windows)]
    {
        windows::folder_decoded(size)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = size;
        None
    }
}

/// The theme's own icon for a name — a `.desktop`'s `Icon=` value — at `size`.
///
/// Linux only. The other two platforms key their icons on a file, and a name
/// that is not one means nothing to their shells, so the request goes unanswered
/// and the row keeps the glyph the frontend draws.
#[cfg(target_os = "linux")]
pub fn named(name: &str, size: u32) -> Option<FileIcon> {
    linux::resolve_named_icon(name, size)
}

/// [`named`] with an SVG decoded to RGBA pixels. See [`extract_decoded`].
#[cfg(target_os = "linux")]
pub fn named_decoded(name: &str, size: u32) -> Option<FileIcon> {
    linux::resolve_named_icon_decoded(name, size)
}

#[cfg(not(target_os = "linux"))]
pub fn named(_name: &str, _size: u32) -> Option<FileIcon> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn named_decoded(_name: &str, _size: u32) -> Option<FileIcon> {
    None
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    /// The Windows provider takes pixels, not a PNG: every decoded entry point
    /// must hand back a `BitmapLayout` whose buffer matches its geometry.
    #[test]
    fn decoded_windows_icons_are_raw_pixels() {
        let icon = extract_decoded(r"C:\Windows\System32\notepad.exe", 36, false)
            .expect("notepad.exe exposes a shell icon");
        let bitmap = icon.bitmap.expect("the decoded path returns pixels");
        assert_eq!(bitmap.stride, bitmap.width * 4);
        assert_eq!(
            icon.bytes.len(),
            (bitmap.width * bitmap.height * 4) as usize
        );

        let typed = extract_type_decoded("txt", 32).expect("txt has a registered icon");
        assert!(typed.bitmap.is_some(), "type icons are decoded too");

        let folder = folder_decoded(36).expect("the generic folder icon exists");
        assert!(folder.bitmap.is_some(), "the shared folder icon is decoded");
    }

    /// High-DPI rows ask for more device pixels than `SHGetFileInfoW`'s 32 px
    /// large icon holds; the type/folder paths must hand back a source frame
    /// at least that large instead of an upscaled 32 px one.
    #[test]
    fn high_dpi_type_icons_use_a_larger_system_frame() {
        for (size, source) in [
            (36, extract_type_decoded("txt", 36)),
            (64, extract_type_decoded("txt", 64)),
        ] {
            let icon = source.unwrap_or_else(|| panic!("txt icon at {size}px"));
            let bitmap = icon.bitmap.expect("raw pixels");
            assert!(
                bitmap.width >= size && bitmap.height >= size,
                "requested {size}px, got {}x{}",
                bitmap.width,
                bitmap.height
            );
            assert_eq!(bitmap.stride, bitmap.width * 4);
            assert!(icon.bytes.iter().any(|byte| *byte != 0));
        }
        let folder = folder_decoded(36)
            .expect("generic folder icon")
            .bitmap
            .expect("raw pixels");
        assert!(folder.width >= 36 && folder.height >= 36);
    }
}
