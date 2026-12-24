//! Desktop-produced thumbnails: a PDF's first page, a video's first frame,
//! HEIC/AVIF photos the `image` crate cannot decode.
//!
//! The formats both shells decode in process do not come here; this is the
//! fallback for what a decoder cannot open and the desktop can. Both shells use
//! it, and a `None` answer is normal: it means nothing installed claims the type,
//! and the view keeps its type icon or drawn glyph.
//!
//! Windows asks the shell's registered thumbnail handler through
//! `crate::fs::windows_image`. Linux reads the freedesktop Thumbnailing spec in
//! `linux`: the `.thumbnailer` files packages install, the `Exec=` line they
//! declare, and the shared cache under `$XDG_CACHE_HOME/thumbnails/` that every
//! viewer on the desktop reads and writes. macOS asks QuickLook through
//! `qlmanage`, which is the same generator Finder uses for PDF, video and the
//! image formats the `image` crate cannot decode.

use std::path::PathBuf;
use std::time::SystemTime;

/// One thumbnail a desktop produced, labelled with the type its bytes carry.
///
/// The label travels with the bytes because the producer decides the format: the
/// Windows shell hands back pixels (carried as `bytes` + `bitmap`), and a Linux
/// `.thumbnailer` is asked for a `.png` output name and checked against its
/// signature. A caller answers its protocol request with the pair verbatim
/// rather than assuming one.
///
/// Exactly one of `bytes` and `path` is set. Linux's shared cache is a file the
/// renderer can open itself, so a cache hit and a freshly published frame travel
/// as a path: reading the file here only to copy it across the bridge and decode
/// it there is the round trip this field exists to remove.
pub struct Thumbnail {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
    pub path: Option<PathBuf>,
    /// Set when `bytes` is a raw RGBA8/BGRA8 bitmap rather than an encoded file.
    /// The Windows shell and Linux's raw video decoders hand back pixels;
    /// carrying them as pixels skips the PNG encode here and the decode in the
    /// Qt provider.
    pub bitmap: Option<crate::fs::icons::BitmapLayout>,
    /// Whether raw pixels are B,G,R,A bytes (`QImage::Format_ARGB32` memory order
    /// on little-endian hosts) instead of R,G,B,A.
    pub bgra: bool,
}

/// Extensions with no in-process decoder that some desktop does render.
///
/// Kept equal to the Tauri shell's `DESKTOP_RENDERED_EXTENSIONS` so the two
/// shells ask for the same set: documents, video, and the image formats the
/// `image` crate cannot read. A `.jpg` is absent on purpose — decoding it in
/// process costs about 1.5 ms where spawning a `.thumbnailer` costs about 10 ms
/// before any decoding starts.
const DESKTOP_RENDERED_EXTENSIONS: &[&str] = &[
    "pdf", "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "heic", "heif", "avif", "jxl", "apng",
    "tga", "qoi", "exr", "dds", "pbm", "pgm", "ppm",
];

/// Whether this path's type is one a desktop may be able to thumbnail.
pub fn is_supported_path(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    DESKTOP_RENDERED_EXTENSIONS.contains(&extension.as_str())
}

/// A thumbnail of `path` at `size`, or `None` when this platform or this
/// machine has no producer for the type.
///
/// Callers choose what is worth asking for with [`is_supported_path`]: a listing
/// uses it to decide whether an entry gets an image slot at all. This function
/// deliberately does not repeat that filter — the views also come here for an
/// in-process format too large to decode (a 100 MP JPEG or TIFF), where the
/// desktop's own producer can still make one, and a type nothing claims is
/// declined quietly by every backend.
///
/// `modified` is the source's mtime, where the caller already has it. Linux's
/// shared cache is invalidated by comparing a cached file with its source, and a
/// producer that ran and produced nothing is remembered the same way; re-`stat`ing
/// here would be a second read of the same inode on the thread this pipeline
/// exists to keep free of blocking work. Windows answers from
/// `IShellItemImageFactory`'s own cache and ignores the value, so a caller that
/// cannot date the source passes `None`.
pub fn extract(path: &str, size: u32, modified: Option<SystemTime>) -> Option<Thumbnail> {
    backend::extract(path, size, modified, false)
}

/// High-resolution preview frame extraction (used by video posters in the
/// inspector and QuickPreview). On Windows this skips Explorer's small cached
/// thumbnail so a 1080p/4K clip decodes a sharp D3D11 frame at `size`.
pub fn extract_preview(path: &str, size: u32, modified: Option<SystemTime>) -> Option<Thumbnail> {
    #[cfg(windows)]
    {
        backend::extract_preview(path, size, modified)
    }
    #[cfg(not(windows))]
    {
        backend::extract(path, size, modified, false)
    }
}

/// A local PNG decoded to straight RGBA8 pixels.
///
/// The Linux provider uses this instead of Qt's PNG reader: the pure-Rust
/// decoder inflates and filters the image faster on the measured corpus while
/// producing the same pixels. Only 8-bit sources are handled; 16-bit, malformed
/// and oversized files return `None` so the caller keeps its Qt fallback.
pub struct DecodedPng {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn decode_png_rgba(path: &str) -> Option<DecodedPng> {
    use std::io::{BufReader, Read, Seek, SeekFrom};

    let file = std::fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut header = [0u8; 29];
    reader.read_exact(&mut header).ok()?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n"
        || &header[12..16] != b"IHDR"
        || header[8..12] != [0, 0, 0, 13]
    {
        return None;
    }
    let width = u32::from_be_bytes(header[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(header[20..24].try_into().ok()?);
    let bit_depth = header[24];
    let color_type = header[25];
    // Only truecolor RGB/RGBA 8-bit sources. Grayscale and palette keep Qt's
    // indexed/grayscale QImage formats, and 16-bit keeps its rounding.
    if bit_depth != 8
        || !matches!(color_type, 2 | 6)
        || width == 0
        || height == 0
        || width > 32768
        || height > 32768
        || u64::from(width) * u64::from(height) * 4 > 256 * 1024 * 1024
    {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let image_reader =
        image::ImageReader::with_format(reader, image::ImageFormat::Png);
    let image = image_reader.decode().ok()?;
    if !matches!(
        image,
        image::DynamicImage::ImageLuma8(_)
            | image::DynamicImage::ImageLumaA8(_)
            | image::DynamicImage::ImageRgb8(_)
            | image::DynamicImage::ImageRgba8(_)
    ) {
        return None;
    }
    let rgba = image.into_rgba8();
    let (decoded_width, decoded_height) = rgba.dimensions();
    let stride = decoded_width.checked_mul(4)?;
    Some(DecodedPng {
        bytes: rgba.into_raw(),
        width: decoded_width,
        height: decoded_height,
        stride,
    })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn decode_png_rgba(_path: &str) -> Option<DecodedPng> {
    None
}

/// [`extract`] restricted to what the desktop already cached.
///
/// The thumbnail provider uses this for Cloud Files placeholders: asking the
/// shell for a fresh thumbnail would let the filter driver hydrate the whole
/// original file from the cloud while the user is only scrolling past it.
/// Platforms without such a filter driver ignore the restriction.
pub fn extract_cached(path: &str, size: u32, modified: Option<SystemTime>) -> Option<Thumbnail> {
    backend::extract(path, size, modified, true)
}

/// The DAE1 cache file for a final-size in-process thumbnail, if the key is
/// valid and the cache root can be resolved.
///
/// The Qt provider maps this file directly and validates the 20-byte header
/// itself instead of asking Rust to read the pixels across the bridge; keeping
/// the key arithmetic here means both readers agree on every freshness input.
pub fn cached_image_path(
    path: &str,
    dimension: u32,
    modified_ms: i64,
    source_size: u64,
    decoder_version: &str,
) -> Option<PathBuf> {
    let key = cache::image_key(path, dimension, modified_ms, source_size, decoder_version)?;
    let root = cache::cache_root()?;
    Some(cache::entry_path(root, &key))
}

/// Loads a final-size thumbnail decoded in process from the private disk cache.
///
/// `path`, the requested long edge, the source's mtime and size, and the
/// decoder version all take part in the key, so an edited file or a decoder
/// upgrade misses instead of serving a stale frame. A `None` is an ordinary
/// cache miss (no directory, no entry, or a corrupt entry).
pub fn load_cached_image(
    path: &str,
    dimension: u32,
    modified_ms: i64,
    source_size: u64,
    decoder_version: &str,
) -> Option<CachedPixels> {
    let key = cache::image_key(path, dimension, modified_ms, source_size, decoder_version)?;
    let root = cache::cache_root()?;
    cache::read_entry(root, &key)
}

/// Stores final-size RGBA8/BGRA8 pixels in the private disk cache.
///
/// Geometry and byte length are checked before anything is written; failures
/// to create or publish the file are deliberately silent because the decoded
/// image in hand is still the right answer.
#[allow(clippy::too_many_arguments)]
pub fn store_cached_image(
    path: &str,
    dimension: u32,
    modified_ms: i64,
    source_size: u64,
    decoder_version: &str,
    width: u32,
    height: u32,
    stride: u32,
    premultiplied: bool,
    bgra: bool,
    bytes: &[u8],
) {
    let Some(key) = cache::image_key(path, dimension, modified_ms, source_size, decoder_version)
    else {
        return;
    };
    let root = cache::cache_root();
    cache::write_entry(
        root,
        &key,
        width,
        height,
        stride,
        premultiplied,
        bgra,
        bytes,
    );
}

/// Bounded bytes of a remote-backed image, for the in-process decoders to
/// thumbnail (G-5: Dolphin's "pull it when the user can see it").
///
/// Only the formats the view decodes itself are worth the wire: the
/// desktop-produced set (PDF, video, HEIC) would download megabytes the
/// caller cannot decode without a local file. `None` is a normal miss — the
/// row keeps its type glyph — and covers every reason: unsupported format,
/// unreachable backend, not a file, empty, or larger than `max_bytes`.
pub fn fetch_remote(path: &str, max_bytes: u64) -> Option<Vec<u8>> {
    use std::io::Read;

    if !super::preview::is_thumbnail_path(path) || max_bytes == 0 {
        return None;
    }
    let backend = super::vfs::resolve(path).ok()?;
    let stat = backend.stat(path).ok()?;
    if stat.kind != super::types::EntryKind::File || stat.size == 0 || stat.size > max_bytes {
        return None;
    }
    let reader = backend.open_read(path).ok()?;
    let mut bytes = Vec::new();
    reader.take(max_bytes).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

mod cache;

pub use cache::CachedPixels;

// Compiled under `cfg(test)` as well as on Linux, the same arrangement as
// `icons::linux`: the spec parsing and key arithmetic are where the quiet bugs
// live, and they can be tested on a host that cannot build a Linux app at all.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
mod linux;

#[cfg(target_os = "linux")]
use linux as backend;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
use macos as backend;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
use windows as backend;

/// No producer is written for this platform. Saying so is the difference between
/// a view that falls back to its type glyph and one that fails to build.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod backend {
    use std::time::SystemTime;

    pub(super) fn extract(
        _path: &str,
        _size: u32,
        _modified: Option<SystemTime>,
    ) -> Option<super::Thumbnail> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_desktop_rendered_types() {
        assert!(is_supported_path("C:/tree/report.pdf"));
        assert!(is_supported_path("C:/tree/clip.MP4"));
        assert!(is_supported_path("C:/tree/photo.heic"));
        assert!(!is_supported_path("C:/tree/photo.jpg"));
        assert!(!is_supported_path("C:/tree/main.rs"));
    }

    #[test]
    fn fetch_remote_reads_a_non_local_image_and_rejects_the_rest() {
        use std::io::Write as _;

        let dir =
            std::env::temp_dir().join(format!("dae-thumbnails-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // A one-pixel PNG, small enough to spell out.
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x62, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        // The archive backend stands in for "remote": a real non-local
        // scheme whose `open_read` serves bounded bytes over the same trait.
        let zip_path = dir.join("shots.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("pixel.png", options).unwrap();
        zip.write_all(png).unwrap();
        zip.start_file("report.pdf", options).unwrap();
        zip.write_all(b"%PDF-1.4").unwrap();
        zip.start_file("huge.png", options).unwrap();
        zip.write_all(&vec![0u8; 512]).unwrap();
        zip.add_directory("folder", options).unwrap();
        zip.finish().unwrap();
        let base = format!("archive:{}!", zip_path.to_string_lossy());

        assert_eq!(
            fetch_remote(&format!("{base}/pixel.png"), 1024 * 1024).as_deref(),
            Some(png)
        );
        // A format the desktop produces but the view cannot decode over the
        // wire is not worth the download.
        assert_eq!(
            fetch_remote(&format!("{base}/report.pdf"), 1024 * 1024),
            None
        );
        // The byte cap answers before the first read.
        assert_eq!(fetch_remote(&format!("{base}/huge.png"), 64), None);
        // Directories and unknown members miss quietly.
        assert_eq!(fetch_remote(&format!("{base}/folder"), 1024 * 1024), None);
        assert_eq!(
            fetch_remote(&format!("{base}/missing.png"), 1024 * 1024),
            None
        );
    }

    /// Measures how the Linux system-thumbnail pool scales with worker count
    /// over a directory of real PDF/video/image files, each extracted once at
    /// 256 px. Run with a throwaway cache dir so every round is a miss:
    ///
    /// ```bash
    /// XDG_CACHE_HOME=/tmp/dae-thumb-bench-cache DAE_THUMB_BENCH=/tmp/dae-thumb-bench \
    ///   cargo test -p dae-core --lib --release -- --ignored --nocapture \
    ///   reports_system_thumbnail_pool_scaling
    /// ```
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "prints system-thumbnail pool scaling for files in DAE_THUMB_BENCH"]
    fn reports_system_thumbnail_pool_scaling() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;

        let Some(directory) = std::env::var_os("DAE_THUMB_BENCH") else {
            panic!("set DAE_THUMB_BENCH to a directory of PDF/video/image files");
        };
        let directory = std::path::PathBuf::from(directory);
        let mut sources: Vec<std::path::PathBuf> = std::fs::read_dir(&directory)
            .expect("read DAE_THUMB_BENCH")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect();
        sources.sort();
        assert!(!sources.is_empty(), "DAE_THUMB_BENCH holds no files");

        let scratch = tempfile::tempdir().expect("create scratch dir");
        for workers in [2usize, 3, 4, 6, 8, 10, 12, 16] {
            let mut samples = Vec::new();
            for round in 0..3 {
                let round_dir = scratch.path().join(format!("w{workers}-r{round}"));
                std::fs::create_dir_all(&round_dir).expect("create round dir");
                let jobs: Vec<(String, Option<std::time::SystemTime>)> = sources
                    .iter()
                    .enumerate()
                    .map(|(index, source)| {
                        let mut name = std::ffi::OsString::from(format!("{index:02}-"));
                        name.push(source.file_name().expect("source file name"));
                        let link = round_dir.join(name);
                        if std::fs::hard_link(source, &link).is_err() {
                            std::fs::copy(source, &link).expect("copy fixture");
                        }
                        let modified = std::fs::metadata(source)
                            .and_then(|metadata| metadata.modified())
                            .ok();
                        (link.to_string_lossy().into_owned(), modified)
                    })
                    .collect();

                let next = AtomicUsize::new(0);
                let started = Instant::now();
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        scope.spawn(|| {
                            loop {
                                let index = next.fetch_add(1, Ordering::Relaxed);
                                let Some((path, modified)) = jobs.get(index) else {
                                    break;
                                };
                                let thumbnail = super::extract(path, 256, *modified);
                                assert!(thumbnail.is_some(), "no thumbnail produced for {path}");
                            }
                        });
                    }
                });
                samples.push(started.elapsed());
            }
            samples.sort_unstable();
            println!(
                "workers={workers:>2} files={} median={:.1} ms",
                sources.len(),
                samples[samples.len() / 2].as_secs_f64() * 1000.0
            );
        }
    }
}
