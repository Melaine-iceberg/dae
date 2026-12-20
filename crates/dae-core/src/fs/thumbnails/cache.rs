//! Private on-disk cache for thumbnails decoded in process.
//!
//! One format serves the Windows video backend and the Qt provider's
//! in-process image decodes: a 20-byte header (`DAE1`, width, height, stride,
//! flags) followed by raw RGBA8 or BGRA8 pixels. Pixels are stored at the
//! final requested long edge so a disk hit is handed straight to the renderer
//! without decoding or rescaling. Flags bit 0 marks premultiplied alpha and
//! bit 1 marks B,G,R,A byte order; all other bits are rejected as corrupt.
//!
//! Writes go to a same-directory temporary file and are published with a
//! rename, so a concurrent reader sees the old entry or the complete new one,
//! never a partial file. The cache is best-effort: an unwritable directory
//! costs a decode, not an answer.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const CACHE_DIR: &str = "thumbnail-cache";
const CACHE_MAGIC: &[u8; 4] = b"DAE1";
const CACHE_HEADER_BYTES: usize = 20;
const FLAG_PREMULTIPLIED: u32 = 1;
/// Pixel bytes are B,G,R,A (QImage `Format_ARGB32`/`Format_RGB32` memory
/// order on little-endian hosts); clear means R,G,B,A.
const FLAG_BGRA: u32 = 2;
/// Matches the provider's maximum thumbnail edge (`kMaxSize`).
const MAX_EDGE: u32 = 8192;
/// Upper bound for the private thumbnail cache. Writes track an approximate
/// directory byte count and evict the least recently modified entries down to
/// 90% once the cache crosses it; cache reads remain pure.
const CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;
const CACHE_TRIM_PERCENT: u64 = 90;

struct CacheUsage {
    root: PathBuf,
    bytes: u64,
}

static CACHE_USAGE: LazyLock<Mutex<Option<CacheUsage>>> = LazyLock::new(|| Mutex::new(None));

/// Raw RGBA8 (or BGRA8) pixels read back from the cache.
pub struct CachedPixels {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub premultiplied: bool,
    pub bgra: bool,
}

/// Where the app keeps its private thumbnail cache.
///
/// Resolved once per process: the environment does not change under us and
/// every thumbnail hit would otherwise re-read it and allocate a path.
pub(super) fn cache_root() -> Option<&'static Path> {
    static ROOT: LazyLock<Option<PathBuf>> = LazyLock::new(resolve_cache_root);
    ROOT.as_deref()
}

fn resolve_cache_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    #[cfg(not(windows))]
    let base = dirs::cache_dir()?;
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

/// Video cache identity: path, requested long edge and the source mtime (which
/// the caller already stat'ed for QML's own revision key). No mtime means no
/// key; callers without one keep the uncached path rather than risk a stale
/// frame.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(super) fn video_key(path: &str, size: u32, modified: Option<SystemTime>) -> Option<String> {
    let stamp = modified?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let mut input = Vec::with_capacity(path.len() + 48);
    input.extend_from_slice(b"dae-thumbnail-v1\0");
    input.extend_from_slice(path.as_bytes());
    input.push(0);
    input.extend_from_slice(&size.to_le_bytes());
    input.extend_from_slice(&stamp.to_le_bytes());
    Some(md5_hex(&input))
}

/// Image cache identity: path, target long edge, source mtime, source size and
/// decoder version. A same-size edit preserves size, so the mtime and decoder
/// version are what keep an old render from being served after an upgrade.
pub(super) fn image_key(
    path: &str,
    dimension: u32,
    modified_ms: i64,
    source_size: u64,
    decoder_version: &str,
) -> Option<String> {
    if path.is_empty()
        || dimension == 0
        || modified_ms < 0
        || source_size == 0
        || decoder_version.is_empty()
    {
        return None;
    }
    let mut input = Vec::with_capacity(path.len() + 80 + decoder_version.len());
    input.extend_from_slice(b"dae-image-thumbnail-v1\0");
    input.extend_from_slice(path.as_bytes());
    input.push(0);
    input.extend_from_slice(&dimension.to_le_bytes());
    input.extend_from_slice(&modified_ms.to_le_bytes());
    input.extend_from_slice(&source_size.to_le_bytes());
    input.extend_from_slice(decoder_version.as_bytes());
    Some(md5_hex(&input))
}

/// Where one DAE1 entry lives under `root`. The key is already a hex
/// digest, so the file name needs no escaping.
pub(super) fn entry_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.rgba"))
}

pub(super) fn read_entry(root: &Path, key: &str) -> Option<CachedPixels> {
    let mut file = File::open(entry_path(root, key)).ok()?;
    let mut header = [0u8; CACHE_HEADER_BYTES];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != CACHE_MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(header[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(header[8..12].try_into().ok()?);
    let stride = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let flags = u32::from_le_bytes(header[16..20].try_into().ok()?);
    if flags & !(FLAG_PREMULTIPLIED | FLAG_BGRA) != 0
        || width == 0
        || height == 0
        || width > MAX_EDGE
        || height > MAX_EDGE
    {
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
    Some(CachedPixels {
        bytes,
        width,
        height,
        stride,
        premultiplied: flags & FLAG_PREMULTIPLIED != 0,
        bgra: flags & FLAG_BGRA != 0,
    })
}

fn cache_directory_bytes(root: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok())
        .filter(|metadata| metadata.is_file())
        .fold(0u64, |total, metadata| total.saturating_add(metadata.len()))
}

/// Deletes the least recently modified regular files under `root` until at
/// most `target_bytes` remain, never deleting `keep`. Returns remaining bytes.
pub(super) fn trim_cache_to(root: &Path, target_bytes: u64, keep: Option<&Path>) -> u64 {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some((
                metadata.modified().unwrap_or(UNIX_EPOCH),
                entry.path(),
                metadata.len(),
            ))
        })
        .collect();
    let mut total: u64 = files
        .iter()
        .fold(0u64, |total, (_, _, bytes)| total.saturating_add(*bytes));
    if total <= target_bytes {
        return total;
    }
    files.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    for (_, path, bytes) in files {
        if total <= target_bytes {
            break;
        }
        if keep.is_some_and(|keep| keep == path) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(bytes);
        }
    }
    total
}

fn note_cache_write(root: &Path, old_len: u64, new_len: u64, written: &Path) {
    let mut guard = CACHE_USAGE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let bytes = match guard.as_mut() {
        Some(usage) if usage.root == root => {
            usage.bytes = usage.bytes.saturating_sub(old_len).saturating_add(new_len);
            usage.bytes
        }
        _ => {
            let bytes = cache_directory_bytes(root);
            *guard = Some(CacheUsage {
                root: root.to_path_buf(),
                bytes,
            });
            bytes
        }
    };
    if bytes > CACHE_MAX_BYTES {
        let target_bytes = CACHE_MAX_BYTES / 100 * CACHE_TRIM_PERCENT;
        let remaining = trim_cache_to(root, target_bytes, Some(written));
        *guard = Some(CacheUsage {
            root: root.to_path_buf(),
            bytes: remaining,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_entry(
    root: Option<&Path>,
    key: &str,
    width: u32,
    height: u32,
    stride: u32,
    premultiplied: bool,
    bgra: bool,
    bytes: &[u8],
) {
    let Some(root) = root else { return };
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return;
    }
    if stride != width.saturating_mul(4) {
        return;
    }
    let Some(expected) = usize::try_from(stride)
        .ok()
        .and_then(|stride| stride.checked_mul(usize::try_from(height).ok()?))
    else {
        return;
    };
    if bytes.len() != expected {
        return;
    }
    if std::fs::create_dir_all(root).is_err() {
        return;
    }

    let mut header = [0u8; CACHE_HEADER_BYTES];
    header[..4].copy_from_slice(CACHE_MAGIC);
    header[4..8].copy_from_slice(&width.to_le_bytes());
    header[8..12].copy_from_slice(&height.to_le_bytes());
    header[12..16].copy_from_slice(&stride.to_le_bytes());
    let flags =
        if premultiplied { FLAG_PREMULTIPLIED } else { 0 } | if bgra { FLAG_BGRA } else { 0 };
    header[16..20].copy_from_slice(&flags.to_le_bytes());

    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let temp = root.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let target = entry_path(root, key);
    let mut file = match File::create(&temp) {
        Ok(file) => file,
        Err(_) => return,
    };
    let written = file.write_all(&header).and_then(|_| file.write_all(bytes));
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return;
    }
    let old_len = std::fs::metadata(&target)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if std::fs::rename(&temp, &target).is_err() {
        let _ = std::fs::remove_file(&temp);
        return;
    }
    let new_len = (CACHE_HEADER_BYTES + expected) as u64;
    note_cache_write(root, old_len, new_len, &target);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn keys_for_image(path: &str) -> String {
        image_key(path, 101, 1_700_000_000_000, 4_096, "image-v1").unwrap()
    }

    #[test]
    fn image_keys_include_every_freshness_input() {
        let base = keys_for_image("C:/pics/a.png");
        assert_eq!(base, keys_for_image("C:/pics/a.png"));
        assert_ne!(base, keys_for_image("C:/pics/b.png"));
        assert_ne!(
            base,
            image_key("C:/pics/a.png", 102, 1_700_000_000_000, 4_096, "image-v1").unwrap()
        );
        assert_ne!(
            base,
            image_key("C:/pics/a.png", 101, 1_700_000_000_001, 4_096, "image-v1").unwrap()
        );
        assert_ne!(
            base,
            image_key("C:/pics/a.png", 101, 1_700_000_000_000, 4_097, "image-v1").unwrap()
        );
        assert_ne!(
            base,
            image_key("C:/pics/a.png", 101, 1_700_000_000_000, 4_096, "image-v2").unwrap()
        );
        assert!(image_key("", 101, 0, 1, "image-v1").is_none());
        assert!(image_key("C:/pics/a.png", 0, 0, 1, "image-v1").is_none());
        assert!(image_key("C:/pics/a.png", 101, -1, 1, "image-v1").is_none());
        assert!(image_key("C:/pics/a.png", 101, 0, 0, "image-v1").is_none());
        assert!(image_key("C:/pics/a.png", 101, 0, 1, "").is_none());
    }

    #[test]
    fn video_keys_keep_their_existing_identity() {
        let modified = Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let base = video_key("C:/clips/a.mp4", 228, modified).unwrap();
        assert_eq!(base, video_key("C:/clips/a.mp4", 228, modified).unwrap());
        assert_ne!(base, video_key("C:/clips/a.mp4", 96, modified).unwrap());
        let newer = Some(UNIX_EPOCH + Duration::from_secs(1_700_000_001));
        assert_ne!(base, video_key("C:/clips/a.mp4", 228, newer).unwrap());
        assert!(video_key("C:/clips/a.mp4", 228, None).is_none());
    }

    #[test]
    fn entries_round_trip_pixels_and_flags() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = image_key("C:/pics/a.png", 101, 123_456, 4_096, "image-v1").unwrap();
        let pixels = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        write_entry(Some(root), &key, 2, 1, 8, true, false, &pixels);
        let hit = read_entry(root, &key).unwrap();
        assert_eq!(hit.bytes, pixels);
        assert_eq!((hit.width, hit.height, hit.stride), (2, 1, 8));
        assert!(hit.premultiplied);
        assert!(!hit.bgra);

        write_entry(Some(root), &key, 2, 1, 8, false, true, &pixels);
        let replaced = read_entry(root, &key).unwrap();
        assert_eq!(replaced.bytes, pixels);
        assert!(!replaced.premultiplied);
        assert!(replaced.bgra);
        // The temporary file was renamed away, not left beside the entry.
        let entries: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn entries_reject_truncated_corrupted_and_unknown_flags() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = image_key("C:/pics/b.png", 101, 100, 10, "image-v1").unwrap();
        let pixels = vec![9u8; 16];
        write_entry(Some(root), &key, 2, 2, 8, false, false, &pixels);
        let file = root.join(format!("{key}.rgba"));

        let bytes = std::fs::read(&file).unwrap();
        std::fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_entry(root, &key).is_none());

        let mut broken = bytes.clone();
        broken[0] = b'X';
        std::fs::write(&file, &broken).unwrap();
        assert!(read_entry(root, &key).is_none());

        let mut unknown_flag = bytes.clone();
        unknown_flag[16..20].copy_from_slice(&4u32.to_le_bytes());
        std::fs::write(&file, &unknown_flag).unwrap();
        assert!(read_entry(root, &key).is_none());
    }

    #[test]
    fn writes_reject_mismatched_geometry_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = image_key("C:/pics/c.png", 101, 100, 10, "image-v1").unwrap();
        write_entry(Some(root), &key, 2, 2, 8, false, false, &[0u8; 15]);
        assert!(!root.join(format!("{key}.rgba")).exists());
        write_entry(Some(root), &key, 2, 2, 9, false, false, &[0u8; 18]);
        assert!(!root.join(format!("{key}.rgba")).exists());
    }

    #[test]
    fn cache_eviction_trims_oldest_files_and_keeps_the_new_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = root.join("old.rgba");
        let keep = root.join("keep.rgba");
        let new = root.join("new.rgba");
        for (path, age) in [(&old, 100), (&keep, 200), (&new, 300)] {
            std::fs::write(path, vec![0u8; 100]).unwrap();
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(age))
                .unwrap();
        }
        let remaining = trim_cache_to(root, 150, Some(&keep));
        assert_eq!(remaining, 100);
        assert!(!old.exists());
        assert!(keep.exists());
        assert!(!new.exists());
    }

    #[test]
    fn video_flags_zero_entries_stay_readable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let modified = Some(UNIX_EPOCH + Duration::from_secs(100));
        let key = video_key("C:/clips/a.mp4", 228, modified).unwrap();
        let pixels = vec![4u8; 12];
        write_entry(Some(root), &key, 1, 3, 4, false, false, &pixels);
        let hit = read_entry(root, &key).unwrap();
        assert_eq!(hit.bytes, pixels);
        assert!(!hit.premultiplied);
        assert!(!hit.bgra);
    }
}
