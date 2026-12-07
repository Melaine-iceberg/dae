//! Domain support for enhanced Bulk Rename: batch metadata probing (EXIF,
//! image dimensions, media tags, parent directory, timestamps), preset
//! persistence, and `yazi`/`vidir`-style external editor manifest round-trips.

use super::error::FileSystemError;
use super::local::{created_at_millis, modified_at_millis};
use super::media_meta::{
    is_audio_extension, is_image_path, is_video_extension, read_image_exif_sync,
    read_media_preview_sync,
};
use crate::fs::atomic::write_atomic;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const PRESETS_FILE_NAME: &str = "bulk-rename-presets.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameMetadata {
    pub path: String,
    pub parent: String,
    pub modified_ms: Option<u64>,
    pub created_ms: Option<u64>,
    /// Normalized `YYYY-MM-DD HH:MM:SS` if EXIF DateTimeOriginal was present.
    pub exif_taken: Option<String>,
    pub exif_camera: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    pub track: Option<String>,
    pub year: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct BulkRenamePreset {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub base_name: String,
    pub start: i32,
    pub step: i32,
    pub padding: i32,
    pub find: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub use_regex: bool,
    pub case_transform: String,
    pub template: String,
    pub include_extension: bool,
}

impl Default for BulkRenamePreset {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            mode: "sequence".to_owned(),
            base_name: String::new(),
            start: 1,
            step: 1,
            padding: 2,
            find: String::new(),
            replacement: String::new(),
            case_sensitive: false,
            use_regex: false,
            case_transform: "lower".to_owned(),
            template: String::new(),
            include_extension: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalManifestRead {
    pub ok: bool,
    pub names: Vec<String>,
    pub row_errors: Vec<String>,
    pub error: String,
    pub mtime_ms: u64,
}

/// Replaces characters illegal inside filenames so interpolated metadata
/// values never render an invalid rename preview.
pub fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        match ch {
            ':' => out.push('-'),
            '/' | '\\' | '<' | '>' | '"' | '|' | '?' | '*' => out.push('_'),
            other => out.push(other),
        }
    }
    out.trim_matches([' ', '.']).to_owned()
}

/// Batch-probes metadata for a selection of local files using Rayon so even a
/// large photo/music batch finishes quickly without blocking the UI thread.
pub fn probe_entries_metadata(paths: &[String]) -> Vec<RenameMetadata> {
    if paths.len() > 8 {
        paths.par_iter().map(|p| probe_one(Path::new(p))).collect()
    } else {
        paths.iter().map(|p| probe_one(Path::new(p))).collect()
    }
}

fn probe_one(path: &Path) -> RenameMetadata {
    let path_str = path.to_string_lossy().into_owned();
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| sanitize_segment(&s.to_string_lossy()))
        .unwrap_or_default();

    let (modified_ms, created_ms) = fs::symlink_metadata(path)
        .map(|meta| (modified_at_millis(&meta), created_at_millis(&meta).0))
        .unwrap_or((None, None));

    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let mut out = RenameMetadata {
        path: path_str.clone(),
        parent,
        modified_ms,
        created_ms,
        ..RenameMetadata::default()
    };

    if is_image_path(&name) {
        if let Ok(exif) = read_image_exif_sync(&path_str) {
            out.exif_taken = exif.taken;
            out.exif_camera = exif.camera.map(|c| sanitize_segment(&c));
            if let Some((w, h)) = exif.dimensions {
                out.width = Some(w);
                out.height = Some(h);
            }
        }
        if (out.width.is_none() || out.height.is_none())
            && let Some((w, h)) = probe_image_dimensions(path)
        {
            out.width = Some(w);
            out.height = Some(h);
        }
        return out;
    }

    if (is_audio_extension(&ext) || is_video_extension(&ext))
        && let Ok(media) = read_media_preview_sync(&path_str)
    {
        out.width = media.width;
        out.height = media.height;
        for (key, value) in media.tags {
            let clean = sanitize_segment(&value);
            if clean.is_empty() {
                continue;
            }
            match key.to_ascii_lowercase().as_str() {
                "artist" => out.artist = Some(clean),
                "title" => out.title = Some(clean),
                "album" => out.album = Some(clean),
                "track" => out.track = Some(clean),
                "year" | "date" => out.year = Some(clean),
                _ => {}
            }
        }
    }

    out
}

/// Lightweight cross-platform image header dimension probe (PNG, JPEG SOF,
/// GIF, BMP, WebP VP8/VP8L/VP8X). Reads only a few kilobytes.
fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 32];
    let n = file.read(&mut head).ok()?;
    if n < 10 {
        return None;
    }

    // PNG: 8-byte signature + IHDR width (u32 BE @ 16) + height (u32 BE @ 20).
    if n >= 24 && head[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        let w = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
        let h = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }

    // GIF: "GIF87a" / "GIF89a" + width (u16 LE @ 6) + height (u16 LE @ 8).
    if n >= 10 && (&head[..6] == b"GIF87a" || &head[..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([head[6], head[7]]));
        let h = u32::from(u16::from_le_bytes([head[8], head[9]]));
        return (w > 0 && h > 0).then_some((w, h));
    }

    // BMP: "BM" + DIB header @ 14, width @ 18, signed height @ 22.
    if n >= 26 && &head[..2] == b"BM" {
        let w = i32::from_le_bytes([head[18], head[19], head[20], head[21]]);
        let h = i32::from_le_bytes([head[22], head[23], head[24], head[25]]).saturating_abs();
        return (w > 0 && h > 0).then_some((w as u32, h as u32));
    }

    // WebP: RIFF....WEBP
    if n >= 30 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        match &head[12..16] {
            b"VP8X" if n >= 30 => {
                let w = 1 + (u32::from(head[24]) | (u32::from(head[25]) << 8) | (u32::from(head[26]) << 16));
                let h = 1 + (u32::from(head[27]) | (u32::from(head[28]) << 8) | (u32::from(head[29]) << 16));
                return Some((w, h));
            }
            b"VP8L" if n >= 25 => {
                let bits = u32::from_le_bytes([head[21], head[22], head[23], head[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h));
            }
            b"VP8 " if n >= 30 && head[23..26] == [0x9D, 0x01, 0x2A] => {
                let w = u32::from(u16::from_le_bytes([head[26], head[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([head[28], head[29]]) & 0x3FFF);
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }

    // JPEG: SOI (FF D8) -> scan markers up to 128 KB for SOF0..SOF3 / SOF5..SOF7 / SOF9..SOF11.
    if head[0] == 0xFF && head[1] == 0xD8 {
        file.seek(SeekFrom::Start(2)).ok()?;
        let mut buf = [0u8; 4];
        let mut steps = 0usize;
        while steps < 256 {
            steps += 1;
            let mut byte = [0u8; 1];
            loop {
                file.read_exact(&mut byte).ok()?;
                if byte[0] == 0xFF {
                    break;
                }
            }
            let mut marker = [0u8; 1];
            loop {
                file.read_exact(&mut marker).ok()?;
                if marker[0] != 0xFF {
                    break;
                }
            }
            let m = marker[0];
            if m == 0x00 || (0xD0..=0xD9).contains(&m) {
                continue;
            }
            if m == 0xDA {
                break; // SOS: dimensions appear before compressed scan data.
            }
            file.read_exact(&mut buf[..2]).ok()?;
            let seg_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            if seg_len < 2 {
                break;
            }
            if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let mut sof = [0u8; 5];
                file.read_exact(&mut sof).ok()?;
                let h = u32::from(u16::from_be_bytes([sof[1], sof[2]]));
                let w = u32::from(u16::from_be_bytes([sof[3], sof[4]]));
                return (w > 0 && h > 0).then_some((w, h));
            }
            let skip = i64::try_from(seg_len - 2).ok()?;
            file.seek(SeekFrom::Current(skip)).ok()?;
        }
    }

    None
}

fn presets_path() -> Result<PathBuf, FileSystemError> {
    Ok(crate::paths::config_dir()?.join(PRESETS_FILE_NAME))
}

pub fn load_presets() -> Vec<BulkRenamePreset> {
    let Ok(path) = presets_path() else {
        return Vec::new();
    };
    let Ok(contents) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

pub fn save_presets(presets: &[BulkRenamePreset]) -> Result<(), FileSystemError> {
    let path = presets_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(presets)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(&path, json.as_bytes())
}

/// Writes a `vidir`-style numbered UTF-8 manifest file listing current names,
/// ready for editing in an external text editor.
pub fn write_external_manifest(names: &[String]) -> Result<(PathBuf, u64), FileSystemError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "dae-bulk-rename-{}-{seq}.txt",
        std::process::id()
    ));

    let width = names.len().to_string().len().max(4);
    let mut text = String::from(
        "# dae 批量重命名外部编辑清单（UTF-8）\n\
         # 请只修改每行制表符后的文件名（切勿删除行或修改左侧编号），保存后返回 dae 预览并执行。\n",
    );
    for (idx, name) in names.iter().enumerate() {
        let line_no = idx + 1;
        text.push_str(&format!("{line_no:0width$}\t{name}\n"));
    }
    fs::write(&path, text.as_bytes())?;
    let mtime = manifest_mtime_ms(&path);
    Ok((path, mtime))
}

pub fn manifest_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|meta| modified_at_millis(&meta))
        .unwrap_or(0)
}

/// Parses an edited external manifest back into an ordered filename list matching
/// `expected_count`. Missing indices, out-of-range indices, or empty entries are
/// flagged explicitly rather than silently misaligning rows.
pub fn read_external_manifest(path: &Path, expected_count: usize) -> ExternalManifestRead {
    let mtime_ms = manifest_mtime_ms(path);
    let contents = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            return ExternalManifestRead {
                ok: false,
                names: Vec::new(),
                row_errors: Vec::new(),
                error: error.to_string(),
                mtime_ms,
            };
        }
    };

    let mut names = vec![String::new(); expected_count];
    let mut seen = vec![false; expected_count];
    let mut row_errors = vec![String::new(); expected_count];
    let mut extra_error = String::new();

    for raw_line in contents.lines() {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() || trimmed.trim_start().starts_with('#') {
            continue;
        }
        let parsed = trimmed
            .split_once('\t')
            .or_else(|| trimmed.trim_start().split_once(' '));
        let Some((id_part, value_part)) = parsed else {
            extra_error = "清单行缺少编号与文件名分隔符".to_owned();
            continue;
        };
        let Ok(one_based) = id_part.trim().parse::<usize>() else {
            extra_error = format!("无效的行编号: {}", id_part.trim());
            continue;
        };
        if one_based == 0 || one_based > expected_count {
            extra_error = format!("行编号超出范围: {one_based}");
            continue;
        }
        let slot = one_based - 1;
        if seen[slot] {
            row_errors[slot] = "清单中存在重复编号".to_owned();
            continue;
        }
        seen[slot] = true;
        // Trim leading whitespace only when editor replaced tabs with spaces.
        let clean = value_part.trim_start_matches('\t').trim_end();
        names[slot] = clean.to_owned();
    }

    for (slot, was_seen) in seen.iter().enumerate() {
        if !*was_seen {
            row_errors[slot] = format!("清单缺少第 {} 行", slot + 1);
        }
    }

    let ok = extra_error.is_empty() && row_errors.iter().all(|e| e.is_empty());
    ExternalManifestRead {
        ok,
        names,
        row_errors,
        error: extra_error,
        mtime_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_manifest_round_trip_and_mismatch_detection() {
        let inputs = vec!["alpha.txt".to_owned(), "beta.png".to_owned()];
        let (path, _) = write_external_manifest(&inputs).expect("write manifest");
        let original_text = fs::read_to_string(&path).expect("read written");
        let edited = original_text.replace("alpha.txt", "alpha_v2.txt");
        fs::write(&path, edited.as_bytes()).expect("rewrite edited");

        let read_back = read_external_manifest(&path, 2);
        assert!(read_back.ok, "unexpected error: {:?}", read_back.error);
        assert_eq!(read_back.names, vec!["alpha_v2.txt", "beta.png"]);

        // Dropping row 2 flags a clear per-row missing error instead of shifting!
        let missing_line = original_text
            .lines()
            .filter(|l| !l.starts_with("0002"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, missing_line.as_bytes()).expect("write truncated");
        let broken = read_external_manifest(&path, 2);
        assert!(!broken.ok);
        assert!(!broken.row_errors[1].is_empty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn probes_png_dimensions_without_exif() {
        let path = std::env::temp_dir().join(format!("dae-png-dim-{}.png", std::process::id()));
        // Minimal valid 8-byte PNG signature + IHDR chunk claiming 1920x1080.
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        data.extend_from_slice(&13u32.to_be_bytes());
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&1920u32.to_be_bytes());
        data.extend_from_slice(&1080u32.to_be_bytes());
        data.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(&path, &data).expect("write fake png");

        let meta = probe_one(&path);
        assert_eq!(meta.width, Some(1920));
        assert_eq!(meta.height, Some(1080));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn sanitizes_metadata_segments() {
        assert_eq!(sanitize_segment("AC/DC: Live?"), "AC_DC- Live_");
        assert_eq!(sanitize_segment("2026:04:12 10:30:05"), "2026-04-12 10-30-05");
    }
}
