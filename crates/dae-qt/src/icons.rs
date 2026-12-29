//! The `fileicon://` image provider and the URLs the list models hand to it.
//!
//! QML asks for `image://fileicon/path/<path>?dir=1&size=...&v=...` for an
//! entry whose icon is its own (a folder with a custom icon, a shortcut, an
//! executable), and `image://fileicon/type/<ext>?size=...` for a file whose icon
//! is shared by every file with its extension. The second form is the
//! performance argument: a column of 800 `.rs` files asks for one URL, QML
//! caches one texture, and the desktop is asked once.
//!
//! Extraction itself is in `dae_core::fs::icons`; this module is the engine
//! seam. Requests arrive on Qt's image-loading thread, so they are cached here
//! with both answers remembered — an extension no shell or theme claims is the
//! ordinary case in a folder of unfamiliar files, and an unremembered miss
//! repeats the entire theme search for each row that arrives.

use dae_core::fs::icons::FileIcon;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Type and name icons are shared by whole columns and menus, and a listing
/// re-requests them constantly; they get the larger budget.
const SHARED_CACHE_ENTRIES: usize = 512;

/// Path-shaped icons are the few entries with their own artwork (custom folder
/// icons, shortcuts, executables). A separate budget is what keeps a refresh
/// that streams hundreds of those from evicting the type answers; it holds a
/// whole build-output directory of `.exe`/`.lnk` icons without every scroll
/// round-trip re-running shell extraction.
const PATH_CACHE_ENTRIES: usize = 1024;

/// The default icon edge in physical pixels, used only when QML did not say.
const DEFAULT_EDGE: u32 = 36;

/// Extensions whose icon belongs to the individual file rather than its type.
/// A shortcut resolves its target's icon, and an executable carries its own, so
/// sharing one answer per extension would draw the wrong thing.
const PER_FILE_EXTENSIONS: &[&str] = &["exe", "lnk", "url", "ico", "appref-ms", "msi"];

#[cxx::bridge]
pub mod ffi {
    /// One icon ready for `QImage`: either a raw RGBA8 bitmap (`raw`) with the
    /// geometry needed to adopt it, or an encoded file the platform's shell
    /// returned. Empty `bytes` is a miss.
    struct IconImage {
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        stride: u32,
        raw: bool,
        premultiplied: bool,
    }

    /// A desktop-produced thumbnail: either bytes in hand, or a file the
    /// renderer opens itself. Linux's shared cache is the second case, which is
    /// what keeps the PNG out of the bridge and out of a second in-memory copy.
    struct ThumbnailImage {
        bytes: Vec<u8>,
        path: String,
        width: u32,
        height: u32,
        stride: u32,
        raw: bool,
        premultiplied: bool,
        bgra: bool,
    }

    unsafe extern "C++" {
        include!("image_provider.h");
        #[namespace = "dae_qt"]
        #[rust_name = "register_file_icon_provider"]
        fn dae_qt_register_file_icon_provider_ptr(engine_ptr: usize);

        #[namespace = "dae_qt"]
        #[rust_name = "register_file_glyph_provider"]
        fn dae_qt_register_file_glyph_provider_ptr(engine_ptr: usize);

        #[namespace = "dae_qt"]
        #[rust_name = "register_glyph_provider"]
        fn dae_qt_register_glyph_provider_ptr(engine_ptr: usize);

        #[namespace = "dae_qt"]
        #[rust_name = "register_document_provider"]
        fn dae_qt_register_document_provider_ptr(engine_ptr: usize);

        /// Times the old Qt PNG reader against the native PNG path over
        /// every PNG in `directory`, returning the measurement as text. Used
        /// by the ignored benchmark in this module.
        #[namespace = "dae_qt"]
        #[rust_name = "benchmark_png_thumbnail_directory"]
        fn dae_qt_benchmark_png_thumbnail_directory_rs(
            directory: &str,
            dimension: i32,
            rounds: i32,
        ) -> String;

        /// Times a mapped DAE1 cache hit against the Rust read-and-copy path and
        /// checks their pixels match. Used by the ignored benchmark in this
        /// module.
        #[namespace = "dae_qt"]
        #[rust_name = "benchmark_thumbnail_cache"]
        fn dae_qt_benchmark_thumbnail_cache_rs(
            path: &str,
            dimension: i32,
            modified_ms: i64,
            source_size: i64,
            decoder_version: &str,
            rounds: i32,
        ) -> String;
    }

    extern "Rust" {
        /// The OS icon for one path. `version` is the listing's `mtime-size`, so
        /// a folder whose custom icon changed lands on a new cache key.
        fn dae_qt_render_file_icon(path: &str, is_dir: bool, size: i32, version: &str)
        -> IconImage;

        /// The OS icon shared by every file with `extension`.
        fn dae_qt_render_type_icon(extension: &str, size: i32) -> IconImage;

        /// The OS icon shared by extensionless executable files on Unix.
        fn dae_qt_render_executable_icon(size: i32) -> IconImage;

        /// The theme's generic directory icon. Linux resolves one shared
        /// answer for every folder without a custom icon; the other shells
        /// answer empty and leave the per-path request in charge.
        fn dae_qt_render_folder_icon(size: i32) -> IconImage;

        /// A launcher's icon name, as found in a `.desktop` entry. Linux only;
        /// the other shells key icons on a file, so this answers empty and the
        /// open-with row keeps its fallback glyph.
        fn dae_qt_render_named_icon(names: &str, size: i32) -> IconImage;

        /// Decodes a local PNG through the Rust image crate into raw RGBA8.
        /// Empty bytes is a fallback request (non-PNG, 16-bit or error).
        fn dae_qt_decode_png_rgba(path: &str) -> ThumbnailImage;

        /// A desktop-produced thumbnail (PDF page, video frame, HEIC photo).
        /// `modified_ms` is the source's mtime as the provider's `QFileInfo`
        /// read it: Linux's shared thumbnail cache is invalidated by comparing
        /// the cached file with the source, and the provider already paid for
        /// that stat. The image provider's own cache version-tags these, so
        /// they are not kept a second time here.
        fn dae_qt_render_system_thumbnail(
            path: &str,
            size: i32,
            modified_ms: i64,
            cache_only: bool,
            high_res: bool,
        ) -> ThumbnailImage;

        /// Reads the private DAE1 disk cache for an in-process image decode.
        /// The key includes the path, target long edge, source mtime and size,
        /// and decoder version, so an edited file or upgraded decoder misses.
        /// Empty bytes is an ordinary cache miss.
        fn dae_qt_load_cached_image(
            path: &str,
            dimension: i32,
            modified_ms: i64,
            source_size: i64,
            decoder_version: &str,
        ) -> ThumbnailImage;

        /// Where the DAE1 entry for an in-process thumbnail lives, so the Qt
        /// provider can map it directly. Empty when the key is invalid or the
        /// cache root cannot be resolved.
        fn dae_qt_cached_image_path(
            path: &str,
            dimension: i32,
            modified_ms: i64,
            source_size: i64,
            decoder_version: &str,
        ) -> String;

        /// Stores final-size RGBA8/BGRA8 pixels in the same private DAE1 cache.
        /// Best-effort: an unwritable cache directory is silent.
        fn dae_qt_store_cached_image(
            path: &str,
            dimension: i32,
            modified_ms: i64,
            source_size: i64,
            decoder_version: &str,
            width: u32,
            height: u32,
            stride: u32,
            premultiplied: bool,
            bgra: bool,
            bytes: &[u8],
        );

        /// Whether a path addresses the local disk. The thumbnail provider
        /// asks before it touches `QFileInfo`, which only knows local files.
        fn dae_qt_is_local_path(path: &str) -> bool;

        /// The raw Windows `FILE_ATTRIBUTE_*` mask, or zero off Windows. The
        /// thumbnail provider reads the Cloud Files bits from it before it
        /// opens the file: reading a placeholder hydrates it from the cloud.
        fn dae_qt_file_attributes(path: &str) -> u32;

        /// Marks the calling thread as a background worker with dae-core's
        /// shared QoS policy (background scheduling, EcoQoS, optional E-core
        /// pinning). Idempotent; a no-op off Windows.
        fn dae_qt_begin_background_work();

        /// Bounded bytes for a thumbnail over a remote backend: resolve the
        /// scheme, stat, and read up to `max_bytes`. An empty answer is a
        /// normal miss — the row keeps its type glyph.
        fn dae_qt_fetch_remote_thumbnail(path: &str, max_bytes: i64) -> Vec<u8>;

        /// Renders one 0-based page of a local PDF as PNG bytes scaled to
        /// `target_width` device pixels. Empty on failure.
        fn dae_qt_render_document_page(path: &str, page_index: u32, target_width: u32) -> Vec<u8>;

        /// Returns the configured concurrency quota for a `TaskLane` id.
        fn dae_qt_scheduler_lane_limit(lane: u8) -> i32;

        /// Returns the current directory thumbnail cancellation epoch.
        fn dae_qt_thumbnail_epoch() -> u64;

        /// Returns true when a thumbnail queued at `submit_epoch` belongs to a
        /// directory that has since been navigated away from.
        fn dae_qt_is_thumbnail_cancelled(path: &str, submit_epoch: u64) -> bool;

        /// Records start of a task running inside a C++ `QThreadPool`.
        fn dae_qt_scheduler_record_start(lane: u8);

        /// Records cancellation of an external-pool task skipped before starting.
        fn dae_qt_scheduler_record_cancelled(lane: u8);

        /// Records completion or mid-flight cancellation of a task inside a C++ `QThreadPool`.
        fn dae_qt_scheduler_record_finish(lane: u8, cancelled: bool);
    }
}

/// Registers the provider before the QML root is loaded.
pub fn register_provider(engine_ptr: usize) {
    ffi::register_file_icon_provider(engine_ptr);
    // The built-in file glyphs (§12.3): one cached raster per family and
    // pixel edge, painted by `FileIcon.qml` as a plain `Image`.
    ffi::register_file_glyph_provider(engine_ptr);
    // The interface glyphs (§6.3.1, §12.3): the Material marks, rasterised
    // once per (kind, edge, dp, ink, wash) and painted by `Glyph.qml` as a
    // plain `Image`.
    ffi::register_glyph_provider(engine_ptr);
    // High-DPI page-by-page renderer for PDF and converted Office documents.
    ffi::register_document_provider(engine_ptr);
}

/// True when reading `path`'s data stream would hydrate a Cloud Files
/// placeholder from the network. Safe to call without touching file contents.
pub(crate) fn is_cloud_placeholder(path: &str) -> bool {
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    (dae_qt_file_attributes(path)
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
        != 0
}

/// The `image://fileicon/...` URL for a listing row.
///
/// `version` only reaches the cache key of path-shaped icons. Type icons are
/// shared by construction, so versioning them would turn one request per
/// extension into one per file.
pub(crate) fn source_for(path: &str, is_dir: bool, version: &str) -> String {
    if is_dir && cfg!(target_os = "linux") {
        return directory_source();
    }
    let extension = extension_of(path);
    if is_dir || PER_FILE_EXTENSIONS.contains(&extension.as_str()) {
        format!(
            "image://fileicon/path/{}?dir={}&size={DEFAULT_EDGE}&v={}",
            encode(path),
            u8::from(is_dir),
            encode(version)
        )
    } else {
        format!(
            "image://fileicon/type/{}?size={DEFAULT_EDGE}",
            encode(&extension)
        )
    }
}

/// Fast-path version of [`source_for`] that avoids materializing `full_path` or
/// `version` for ordinary typed files, which key solely on their extension.
pub(crate) fn source_for_lazy(
    name: &str,
    is_dir: bool,
    plain_folder: bool,
    full_path: impl FnOnce() -> String,
    version: impl FnOnce() -> String,
) -> String {
    source_for_entry(name, is_dir, false, plain_folder, full_path, version)
}

/// Like [`source_for_lazy`], routing extensionless executables to the shared
/// executable icon instead of the blank extension type lookup.
///
/// `plain_folder` is the caller's attribute-based answer to "can this directory
/// draw anything but the generic folder icon?"; see [`directory_source`].
pub(crate) fn source_for_entry(
    name: &str,
    is_dir: bool,
    executable: bool,
    plain_folder: bool,
    full_path: impl FnOnce() -> String,
    version: impl FnOnce() -> String,
) -> String {
    if is_dir && (cfg!(target_os = "linux") || plain_folder) {
        return directory_source();
    }
    if !is_dir {
        let extension = extension_of(name);
        if extension.is_empty() && executable {
            return format!("image://fileicon/exec?size={DEFAULT_EDGE}");
        }
        if !PER_FILE_EXTENSIONS.contains(&extension.as_str()) {
            return format!(
                "image://fileicon/type/{}?size={DEFAULT_EDGE}",
                encode(&extension)
            );
        }
    }
    let path = full_path();
    let version = version();
    format!(
        "image://fileicon/path/{}?dir={}&size={DEFAULT_EDGE}&v={}",
        encode(&path),
        u8::from(is_dir),
        encode(&version)
    )
}

/// The shared folder URL.
///
/// Linux resolves the same `folder` icon for every directory without a custom
/// `.directory` icon, so keying the answer by path would only churn the small
/// per-path LRU with identical bitmaps.
///
/// Windows only puts a directory here when the caller knows it is plain:
/// measured with the same `IShellItemImageFactory` call the icon path uses,
/// `C:\Windows`, `System32`, `ProgramData` and `Program Files` draw the
/// generic folder glyph, while the user's `Desktop`, `Downloads`, `Documents`
/// and `Pictures` draw their known-folder artwork. Those four all carry the DOS
/// READONLY bit (Explorer's own gate for reading a `desktop.ini` icon), so a
/// row's `read_only` flag — which the enumeration already holds — decides
/// without a stat: read-only directories, and every non-directory, stay on the
/// per-path cap; a thousand ordinary project folders share this one key.
fn directory_source() -> String {
    format!("image://fileicon/folder?size={DEFAULT_EDGE}")
}

/// The `image://fileicon/name/...` URL for a launcher's icon name.
pub(crate) fn named_source(names: &str) -> String {
    format!("image://fileicon/name/{}?size={DEFAULT_EDGE}", encode(names))
}

/// The `image://thumbnail/...` URL for a listing row's first frame.
///
/// The provider caches by the revision it is given, so the listing's
/// `mtime-size` doubles as the cache key: a file edited on disk is not served
/// from the frame decoded before the edit.
pub(crate) fn thumbnail_source(path: &str, version: &str) -> String {
    format!(
        "image://thumbnail/{}?size=96&v={}",
        encode(path),
        encode(version)
    )
}

fn dae_qt_render_file_icon(path: &str, is_dir: bool, size: i32, version: &str) -> ffi::IconImage {
    let size = clamp_edge(size);
    let key = format!("path|{path}|{is_dir}|{version}|{size}");
    render(CacheClass::Path, &key, || {
        dae_core::fs::icons::extract_decoded(path, size, is_dir)
    })
}

fn dae_qt_render_type_icon(extension: &str, size: i32) -> ffi::IconImage {
    let size = clamp_edge(size);
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    let key = format!("type|{extension}|{size}");
    render(CacheClass::Shared, &key, || {
        dae_core::fs::icons::extract_type_decoded(&extension, size)
    })
}

fn dae_qt_render_executable_icon(size: i32) -> ffi::IconImage {
    let size = clamp_edge(size);
    let key = format!("exec|{size}");
    render(CacheClass::Shared, &key, || {
        dae_core::fs::icons::extract_executable_decoded(size)
    })
}

fn dae_qt_render_folder_icon(size: i32) -> ffi::IconImage {
    let size = clamp_edge(size);
    let key = format!("folder|{size}");
    render(CacheClass::Shared, &key, || {
        dae_core::fs::icons::folder_decoded(size)
    })
}

fn dae_qt_render_named_icon(names: &str, size: i32) -> ffi::IconImage {
    let size = clamp_edge(size);
    let key = format!("name|{names}|{size}");
    render(CacheClass::Shared, &key, || {
        dae_core::fs::icons::named_decoded(names, size)
    })
}

/// Looks one key up, producing it outside the lock, and returns the payload
/// `QImage` takes. A miss is an empty payload, which the C++ side drops.
fn render(
    class: CacheClass,
    key: &str,
    produce: impl FnOnce() -> Option<FileIcon>,
) -> ffi::IconImage {
    cached(class, key, || produce().map(RenderedIcon::from_file_icon))
        .unwrap_or_default()
        .into_ffi()
}

fn dae_qt_decode_png_rgba(path: &str) -> ffi::ThumbnailImage {
    let Some(decoded) = dae_core::fs::thumbnails::decode_png_rgba(path) else {
        return ffi::ThumbnailImage {
            bytes: Vec::new(),
            path: String::new(),
            width: 0,
            height: 0,
            stride: 0,
            raw: false,
            premultiplied: false,
            bgra: false,
        };
    };
    ffi::ThumbnailImage {
        bytes: decoded.bytes,
        path: String::new(),
        width: decoded.width,
        height: decoded.height,
        stride: decoded.stride,
        raw: true,
        premultiplied: false,
        bgra: false,
    }
}

fn dae_qt_render_system_thumbnail(
    path: &str,
    size: i32,
    modified_ms: i64,
    cache_only: bool,
    high_res: bool,
) -> ffi::ThumbnailImage {
    let empty = || ffi::ThumbnailImage {
        bytes: Vec::new(),
        path: String::new(),
        width: 0,
        height: 0,
        stride: 0,
        raw: false,
        premultiplied: false,
        bgra: false,
    };

    let edge = clamp_thumbnail_edge(size);
    let thumbnail = if cache_only {
        dae_core::fs::thumbnails::extract_cached(path, edge, modified_from_ms(modified_ms))
    } else if high_res {
        dae_core::fs::thumbnails::extract_preview(path, edge, modified_from_ms(modified_ms))
    } else {
        dae_core::fs::thumbnails::extract(path, edge, modified_from_ms(modified_ms))
    };
    let Some(thumbnail) = thumbnail else {
        return empty();
    };

    let bitmap = thumbnail.bitmap;
    let bgra = thumbnail.bgra;
    let (width, height, stride) = bitmap.map_or((0, 0, 0), |bitmap| {
        (bitmap.width, bitmap.height, bitmap.stride)
    });

    match thumbnail.path {
        // The shared cache holds a file the renderer can open; the FFI string
        // needs UTF-8, and a non-UTF-8 cache name (a basename carried into the
        // larger buckets) falls back to the bytes rather than a lossy path.
        Some(file) => match file.to_str() {
            Some(file) => ffi::ThumbnailImage {
                path: file.to_owned(),
                ..empty()
            },
            None => ffi::ThumbnailImage {
                bytes: std::fs::read(file).unwrap_or_default(),
                ..empty()
            },
        },
        None => ffi::ThumbnailImage {
            bytes: thumbnail.bytes,
            path: String::new(),
            width,
            height,
            stride,
            raw: bitmap.is_some(),
            premultiplied: bitmap.is_some_and(|bitmap| bitmap.premultiplied),
            bgra,
        },
    }
}

fn dae_qt_scheduler_lane_limit(lane: u8) -> i32 {
    dae_core::scheduler::TaskLane::from_u8(lane)
        .map(|lane| dae_core::scheduler::global().lane_limit(lane).max(1) as i32)
        .unwrap_or(1)
}

fn dae_qt_thumbnail_epoch() -> u64 {
    dae_core::scheduler::global().thumbnail_epoch()
}

fn dae_qt_is_thumbnail_cancelled(path: &str, submit_epoch: u64) -> bool {
    dae_core::scheduler::global().is_thumbnail_cancelled(path, submit_epoch)
}

fn dae_qt_scheduler_record_start(lane: u8) {
    if let Some(lane) = dae_core::scheduler::TaskLane::from_u8(lane) {
        dae_core::scheduler::global().record_external_start(lane);
    }
}

fn dae_qt_scheduler_record_cancelled(lane: u8) {
    if let Some(lane) = dae_core::scheduler::TaskLane::from_u8(lane) {
        dae_core::scheduler::global().record_external_cancelled(lane);
    }
}

fn dae_qt_scheduler_record_finish(lane: u8, cancelled: bool) {
    if let Some(lane) = dae_core::scheduler::TaskLane::from_u8(lane) {
        dae_core::scheduler::global().record_external_finish(lane, cancelled);
    }
}

fn dae_qt_cached_image_path(
    path: &str,
    dimension: i32,
    modified_ms: i64,
    source_size: i64,
    decoder_version: &str,
) -> String {
    let (Ok(dimension), Ok(source_size)) = (u32::try_from(dimension), u64::try_from(source_size))
    else {
        return String::new();
    };
    dae_core::fs::thumbnails::cached_image_path(
        path,
        dimension,
        modified_ms,
        source_size,
        decoder_version,
    )
    .and_then(|entry| entry.to_str().map(str::to_owned))
    .unwrap_or_default()
}

fn dae_qt_load_cached_image(
    path: &str,
    dimension: i32,
    modified_ms: i64,
    source_size: i64,
    decoder_version: &str,
) -> ffi::ThumbnailImage {
    let empty = || ffi::ThumbnailImage {
        bytes: Vec::new(),
        path: String::new(),
        width: 0,
        height: 0,
        stride: 0,
        raw: false,
        premultiplied: false,
        bgra: false,
    };
    let (Ok(dimension), Ok(source_size)) = (u32::try_from(dimension), u64::try_from(source_size))
    else {
        return empty();
    };
    let Some(cached) = dae_core::fs::thumbnails::load_cached_image(
        path,
        dimension,
        modified_ms,
        source_size,
        decoder_version,
    ) else {
        return empty();
    };
    ffi::ThumbnailImage {
        bytes: cached.bytes,
        path: String::new(),
        width: cached.width,
        height: cached.height,
        stride: cached.stride,
        raw: true,
        premultiplied: cached.premultiplied,
        bgra: cached.bgra,
    }
}

#[allow(clippy::too_many_arguments)]
fn dae_qt_store_cached_image(
    path: &str,
    dimension: i32,
    modified_ms: i64,
    source_size: i64,
    decoder_version: &str,
    width: u32,
    height: u32,
    stride: u32,
    premultiplied: bool,
    bgra: bool,
    bytes: &[u8],
) {
    let (Ok(dimension), Ok(source_size)) = (u32::try_from(dimension), u64::try_from(source_size))
    else {
        return;
    };
    dae_core::fs::thumbnails::store_cached_image(
        path,
        dimension,
        modified_ms,
        source_size,
        decoder_version,
        width,
        height,
        stride,
        premultiplied,
        bgra,
        bytes,
    );
}

fn dae_qt_is_local_path(path: &str) -> bool {
    dae_core::fs::vfs::is_local_path(path)
}

fn dae_qt_begin_background_work() {
    dae_core::fs::local::thread_qos::begin_background_work();
}

fn dae_qt_file_attributes(path: &str) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // `symlink_metadata` never opens the data stream, so it cannot make a
        // Cloud Files placeholder start hydrating.
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_attributes())
            .unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        0
    }
}

fn dae_qt_fetch_remote_thumbnail(path: &str, max_bytes: i64) -> Vec<u8> {
    let max = u64::try_from(max_bytes).unwrap_or(0);
    dae_core::fs::thumbnails::fetch_remote(path, max).unwrap_or_default()
}

fn dae_qt_render_document_page(path: &str, page_index: u32, target_width: u32) -> Vec<u8> {
    dae_core::fs::document::render_pdf_page_png(path, page_index, target_width).unwrap_or_default()
}

/// The mtime `QFileInfo` reports, as the `SystemTime` the freshness rule
/// compares against. A negative stamp cannot name a time on this side of the
/// epoch, and a value no clock can represent is treated as absent rather than
/// guessed at — a corrupt timestamp must not panic the image-loading thread.
fn modified_from_ms(milliseconds: i64) -> Option<SystemTime> {
    u64::try_from(milliseconds)
        .ok()
        .and_then(|milliseconds| UNIX_EPOCH.checked_add(Duration::from_millis(milliseconds)))
}

fn clamp_edge(size: i32) -> u32 {
    u32::try_from(size).unwrap_or(DEFAULT_EDGE).clamp(16, 256)
}

/// System thumbnails (video posters, HEIC/AVIF/QOI/PDF previews, crop-aware
/// grid tiles) follow `image_provider.cpp`'s `kMaxSize` (4096) instead of the
/// 256 px icon cap.
fn clamp_thumbnail_edge(size: i32) -> u32 {
    u32::try_from(size).unwrap_or(DEFAULT_EDGE).clamp(16, 4096)
}

fn extension_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Percent-encodes everything outside the unreserved set plus `/`, so a path
/// survives QML's URL handling and `QUrl::fromPercentEncoding` restores it
/// byte for byte. `+` is encoded too: the decoder does not read it as a space.
fn encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0xF) as usize] as char);
            }
        }
    }
    out
}

/// One icon payload as the cache holds it, before it crosses the bridge.
#[derive(Clone, Default)]
struct RenderedIcon {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    stride: u32,
    raw: bool,
    premultiplied: bool,
}

impl RenderedIcon {
    fn from_file_icon(icon: FileIcon) -> Self {
        let bitmap = icon.bitmap;
        Self {
            bytes: icon.bytes,
            width: bitmap.map_or(0, |bitmap| bitmap.width),
            height: bitmap.map_or(0, |bitmap| bitmap.height),
            stride: bitmap.map_or(0, |bitmap| bitmap.stride),
            raw: bitmap.is_some(),
            premultiplied: bitmap.is_some_and(|bitmap| bitmap.premultiplied),
        }
    }

    fn into_ffi(self) -> ffi::IconImage {
        ffi::IconImage {
            bytes: self.bytes,
            width: self.width,
            height: self.height,
            stride: self.stride,
            raw: self.raw,
            premultiplied: self.premultiplied,
        }
    }
}

/// Which budget a request draws from. Type and name answers are shared by many
/// rows; path answers are per entry and are the ones a refresh churns through.
#[derive(Clone, Copy)]
enum CacheClass {
    Shared,
    Path,
}

/// A bounded least-recently-used map. A hit moves its key to the back, so the
/// entry a refresh keeps asking for cannot be the next victim — which the old
/// FIFO queue allowed, and which is what evicted hot type icons under a list of
/// custom folder icons.
struct Lru {
    entries: HashMap<String, Option<RenderedIcon>>,
    order: VecDeque<String>,
    capacity: usize,
}

impl Lru {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    fn get(&mut self, key: &str) -> Option<&Option<RenderedIcon>> {
        if !self.entries.contains_key(key) {
            return None;
        }
        if let Some(position) = self.order.iter().position(|entry| entry == key) {
            self.order.remove(position);
        }
        self.order.push_back(key.to_owned());
        self.entries.get(key)
    }

    fn insert(&mut self, key: &str, value: Option<RenderedIcon>) {
        if self.entries.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.to_owned());
        self.entries.insert(key.to_owned(), value);
    }
}

struct Cache {
    shared: Lru,
    path: Lru,
}

impl Cache {
    fn class_mut(&mut self, class: CacheClass) -> &mut Lru {
        match class {
            CacheClass::Shared => &mut self.shared,
            CacheClass::Path => &mut self.path,
        }
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
        Mutex::new(Cache {
            shared: Lru::new(SHARED_CACHE_ENTRIES),
            path: Lru::new(PATH_CACHE_ENTRIES),
        })
    });
    &CACHE
}

fn cached(
    class: CacheClass,
    key: &str,
    produce: impl FnOnce() -> Option<RenderedIcon>,
) -> Option<RenderedIcon> {
    {
        let mut cache = cache().lock().unwrap_or_else(|error| error.into_inner());
        if let Some(hit) = cache.class_mut(class).get(key) {
            return hit.clone();
        }
    }

    // Extraction runs outside the lock: a shell call can take tens of
    // milliseconds, and holding the mutex would serialize every image-loading
    // thread behind the slowest icon. Two threads may produce the same key at
    // once; the re-check below keeps the answer (and the recency order) single.
    let value = produce();
    let mut cache = cache().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(hit) = cache.class_mut(class).get(key) {
        return hit.clone();
    }
    cache.class_mut(class).insert(key, value.clone());
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_urls_share_one_request_per_extension() {
        let first = source_for("C:/tree/src/main.rs", false, "1-2");
        let second = source_for("C:/tree/src/lib.rs", false, "3-4");
        assert_eq!(first, second);
        assert_eq!(first, "image://fileicon/type/rs?size=36");
    }

    #[test]
    fn extensionless_executables_route_to_the_shared_exec_icon() {
        let exec = source_for_entry("tool", false, true, false, String::new, String::new);
        let plain = source_for_entry("Makefile", false, false, false, String::new, String::new);
        let script = source_for_entry("run.sh", false, true, false, String::new, String::new);

        assert_eq!(exec, "image://fileicon/exec?size=36");
        assert_eq!(plain, "image://fileicon/type/?size=36");
        assert_eq!(script, "image://fileicon/type/sh?size=36");
    }

    #[test]
    fn per_file_urls_carry_a_version() {
        let url = source_for("C:/tree/run.exe", false, "11-22");
        assert_eq!(
            url,
            "image://fileicon/path/C%3A/tree/run.exe?dir=0&size=36&v=11-22"
        );
    }

    #[test]
    fn directories_and_shortcuts_stay_per_file() {
        #[cfg(target_os = "linux")]
        assert_eq!(
            source_for("C:/tree/docs", true, "1-0"),
            "image://fileicon/folder?size=36",
            "Linux ignores the path for a directory icon, so it shares one answer"
        );
        #[cfg(not(target_os = "linux"))]
        assert!(source_for("C:/tree/docs", true, "1-0").contains("/path/"));
        assert!(source_for("C:/tree/app.lnk", false, "1-0").contains("/path/"));
    }

    /// A Linux directory answer must not materialize the path or its version:
    /// the whole point of the shared URL is that a listing of ten thousand
    /// folders never builds ten thousand keys.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_url_does_not_materialize_its_path() {
        let url = source_for_entry(
            "docs",
            true,
            false,
            true,
            || unreachable!(),
            || unreachable!(),
        );
        assert_eq!(url, "image://fileicon/folder?size=36");
    }

    /// A plain Windows folder (no READONLY/`desktop.ini` artwork) shares the
    /// generic folder answer, so a directory of ten thousand project folders
    /// never touches the per-path cache. The path and version
    /// closures must not run: the URL is the same for every such folder.
    #[cfg(windows)]
    #[test]
    fn a_plain_windows_folder_does_not_materialize_its_path() {
        let url = source_for_entry(
            "docs",
            true,
            false,
            true,
            || unreachable!(),
            || unreachable!(),
        );
        assert_eq!(url, "image://fileicon/folder?size=36");
    }

    #[test]
    fn encoding_round_trips_every_byte_the_decoder_cares_about() {
        assert_eq!(
            encode("C:/a b/你好?.txt"),
            "C%3A/a%20b/%E4%BD%A0%E5%A5%BD%3F.txt"
        );
        assert_eq!(encode("plain/path_1.2~3"), "plain/path_1.2~3");
    }

    #[test]
    fn misses_are_remembered_too() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let key = "test|remembered-miss";
        assert!(
            cached(CacheClass::Shared, key, || {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                None
            })
            .is_none()
        );
        assert!(
            cached(CacheClass::Shared, key, || {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                None
            })
            .is_none()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    /// The difference between this and the FIFO queue it replaced: the entry a
    /// listing keeps asking for is not the one a refresh evicts.
    #[test]
    fn a_hit_keeps_an_entry_from_being_the_eviction_victim() {
        let mut lru = Lru::new(2);
        lru.insert("a", None);
        lru.insert("b", None);
        assert!(lru.get("a").is_some());

        lru.insert("c", None);
        assert!(lru.get("a").is_some(), "the touched entry survives");
        assert!(lru.get("b").is_none(), "the oldest untouched entry goes");
    }

    /// The two budgets are the point of the split: a directory refresh that
    /// streams custom folder icons must not push the shared type answers out.
    #[test]
    fn path_churn_does_not_evict_shared_icons() {
        let shared = "test|shared-survives-path-churn";
        assert!(cached(CacheClass::Shared, shared, || Some(RenderedIcon::default())).is_some());

        for index in 0..=PATH_CACHE_ENTRIES {
            let key = format!("test|path-churn-{index}");
            assert!(cached(CacheClass::Path, &key, || Some(RenderedIcon::default())).is_some());
        }

        let produced = std::sync::atomic::AtomicUsize::new(0);
        let hit = cached(CacheClass::Shared, shared, || {
            produced.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        });

        assert!(hit.is_some(), "the shared entry is still there");
        assert_eq!(
            produced.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "and it was served from the cache, not produced again"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints mapped DAE1 cache hit timings; run with a throwaway XDG_CACHE_HOME"]
    fn reports_mapped_thumbnail_cache_hit() {
        let source = format!(
            "/tmp/dae-thumbnail-cache-bench-{}.png",
            std::process::id()
        );
        let width = 256u32;
        let height = 256u32;
        let stride = width * 4;
        let pixels: Vec<u8> = (0..stride * height)
            .map(|index| (index.wrapping_mul(31).wrapping_add(7)) as u8)
            .collect();
        let modified = 1_700_000_000_000i64;
        let size = 4_096u64;
        dae_core::fs::thumbnails::store_cached_image(
            &source,
            256,
            modified,
            size,
            "image-v1",
            width,
            height,
            stride,
            true,
            true,
            &pixels,
        );
        let report =
            ffi::benchmark_thumbnail_cache(&source, 256, modified, size as i64, "image-v1", 200);
        println!("{report}");
        assert!(report.contains("mapped_loaded=1"), "{report}");
        assert!(report.contains("rust_loaded=1"), "{report}");
        assert!(report.contains("pixel_mismatches=0"), "{report}");

        let entry = dae_core::fs::thumbnails::cached_image_path(
            &source, 256, modified, size, "image-v1",
        )
        .expect("cache entry path");
        let valid = std::fs::read(&entry).expect("read cache entry");

        std::fs::write(&entry, &valid[..valid.len() - 1]).expect("truncate cache entry");
        let truncated =
            ffi::benchmark_thumbnail_cache(&source, 256, modified, size as i64, "image-v1", 2);
        assert!(truncated.contains("mapped_loaded=0"), "{truncated}");
        assert!(truncated.contains("rust_loaded=0"), "{truncated}");

        let mut broken = valid.clone();
        broken[0] = b'X';
        std::fs::write(&entry, &broken).expect("corrupt cache entry");
        let corrupt =
            ffi::benchmark_thumbnail_cache(&source, 256, modified, size as i64, "image-v1", 2);
        assert!(corrupt.contains("mapped_loaded=0"), "{corrupt}");
        assert!(corrupt.contains("rust_loaded=0"), "{corrupt}");

        let newer = ffi::benchmark_thumbnail_cache(
            &source,
            256,
            modified + 1,
            size as i64,
            "image-v1",
            2,
        );
        assert!(newer.contains("mapped_loaded=0"), "{newer}");
        assert!(newer.contains("rust_loaded=0"), "{newer}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints PNG thumbnail decode timings for DAE_PNG_THUMB_BENCH"]
    fn reports_png_thumbnail_decode_cost() {
        let Some(directory) = std::env::var_os("DAE_PNG_THUMB_BENCH") else {
            panic!("set DAE_PNG_THUMB_BENCH to a directory of PNG files");
        };
        let directory = directory.to_string_lossy();
        let report = ffi::benchmark_png_thumbnail_directory(&directory, 256, 5);
        println!("{report}");
        assert!(
            report.contains("pixel_mismatches=0"),
            "the native PNG path must reproduce Qt's pixels: {report}"
        );
    }

    #[test]
    fn a_raw_bitmap_carries_its_geometry_across_the_bridge() {
        let icon = FileIcon {
            mime: "image/rgba",
            bytes: vec![1, 2, 3, 4],
            bitmap: Some(dae_core::fs::icons::BitmapLayout {
                width: 1,
                height: 1,
                stride: 4,
                premultiplied: true,
            }),
        };

        let rendered = RenderedIcon::from_file_icon(icon).into_ffi();
        assert!(rendered.raw);
        assert!(rendered.premultiplied);
        assert_eq!(
            (rendered.width, rendered.height, rendered.stride),
            (1, 1, 4)
        );
        assert_eq!(rendered.bytes, vec![1, 2, 3, 4]);
    }
}
