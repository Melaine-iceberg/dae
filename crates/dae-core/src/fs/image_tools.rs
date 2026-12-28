//! Lightweight image quick tools: rotation (lossless via `jpegtran` when
//! installed for JPEG), batch resize/format conversion (PNG/JPEG/WebP), and
//! lossless EXIF/metadata stripping for JPEG, PNG, and WebP.

use crate::error::FileSystemError;
use crate::fs::actions::command_available;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageRotation {
    Cw90,
    Ccw90,
    R180,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageTargetFormat {
    Keep,
    Png,
    Jpeg,
    Webp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageResizeMode {
    None,
    MaxEdge,
    ExactWidth,
    ExactHeight,
    Percent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageConvertOptions {
    pub format: ImageTargetFormat,
    pub quality: u8,
    pub resize_mode: ImageResizeMode,
    pub width: u32,
    pub height: u32,
    pub percent: u32,
    pub strip_exif: bool,
    pub overwrite: bool,
    pub output_dir: Option<String>,
}

impl Default for ImageConvertOptions {
    fn default() -> Self {
        Self {
            format: ImageTargetFormat::Keep,
            quality: 90,
            resize_mode: ImageResizeMode::None,
            width: 0,
            height: 0,
            percent: 100,
            strip_exif: false,
            overwrite: false,
            output_dir: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageBatchOutcome {
    pub processed: usize,
    pub failed: usize,
    pub outputs: Vec<String>,
    pub first_error: Option<String>,
}

/// Rotates images in-place (lossless via `jpegtran` for JPEG when available).
pub fn rotate_images(
    paths: &[String],
    rotation: ImageRotation,
    cancel: &AtomicBool,
) -> Result<ImageBatchOutcome, FileSystemError> {
    let mut outcome = ImageBatchOutcome::default();
    for raw_path in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileSystemError::Cancelled("fs.image_cancelled".into()));
        }
        let path = Path::new(raw_path);
        match rotate_single(path, rotation) {
            Ok(()) => {
                outcome.processed += 1;
                outcome.outputs.push(raw_path.clone());
            }
            Err(err) => {
                outcome.failed += 1;
                if outcome.first_error.is_none() {
                    outcome.first_error = Some(err.to_string());
                }
            }
        }
    }
    Ok(outcome)
}

fn rotate_single(path: &Path, rotation: ImageRotation) -> Result<(), FileSystemError> {
    let ext = lower_extension(path);
    if matches!(ext.as_str(), "jpg" | "jpeg") && command_available("jpegtran") {
        let degrees = match rotation {
            ImageRotation::Cw90 => "90",
            ImageRotation::R180 => "180",
            ImageRotation::Ccw90 => "270",
        };
        let tmp = unique_temp_path(path);
        let mut cmd = std::process::Command::new("jpegtran");
        cmd.args(["-rotate", degrees, "-copy", "all", "-outfile"])
            .arg(&tmp)
            .arg(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(output) = cmd.output()
            && output.status.success()
            && tmp.is_file()
        {
            replace_file(&tmp, path)?;
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }

    let orientation = read_exif_orientation(path);
    let img = open_image(path)?;
    let img = apply_exif_orientation(img, orientation);
    let rotated = match rotation {
        ImageRotation::Cw90 => img.rotate90(),
        ImageRotation::Ccw90 => img.rotate270(),
        ImageRotation::R180 => img.rotate180(),
    };
    let format = target_format_from_ext(&ext);
    let encoded = encode_image(&rotated, format, 95)?;
    write_file_atomic_replace(path, &encoded)
}

/// Strips EXIF / XMP / comment metadata from images in-place.
pub fn strip_exif_images(
    paths: &[String],
    cancel: &AtomicBool,
) -> Result<ImageBatchOutcome, FileSystemError> {
    let mut outcome = ImageBatchOutcome::default();
    for raw_path in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileSystemError::Cancelled("fs.image_cancelled".into()));
        }
        let path = Path::new(raw_path);
        match strip_exif_single(path) {
            Ok(()) => {
                outcome.processed += 1;
                outcome.outputs.push(raw_path.clone());
            }
            Err(err) => {
                outcome.failed += 1;
                if outcome.first_error.is_none() {
                    outcome.first_error = Some(err.to_string());
                }
            }
        }
    }
    Ok(outcome)
}

fn strip_exif_single(path: &Path) -> Result<(), FileSystemError> {
    let ext = lower_extension(path);
    let bytes = fs::read(path)?;
    match ext.as_str() {
        "jpg" | "jpeg" => {
            let orientation = read_exif_orientation_from_bytes(&bytes);
            if orientation > 1 && orientation <= 8 {
                let img = image::load_from_memory(&bytes)
                    .map_err(|e| FileSystemError::Io(e.to_string()))?;
                let normalized = apply_exif_orientation(img, orientation);
                let encoded = encode_image(&normalized, ImageTargetFormat::Jpeg, 95)?;
                return write_file_atomic_replace(path, &encoded);
            }
            let stripped = strip_jpeg_metadata(&bytes)?;
            write_file_atomic_replace(path, &stripped)
        }
        "png" => {
            let stripped = strip_png_metadata(&bytes)?;
            write_file_atomic_replace(path, &stripped)
        }
        "webp" => {
            let stripped = strip_webp_metadata(&bytes)?;
            write_file_atomic_replace(path, &stripped)
        }
        _ => {
            let orientation = read_exif_orientation_from_bytes(&bytes);
            let img = image::load_from_memory(&bytes)
                .map_err(|e| FileSystemError::Io(e.to_string()))?;
            let normalized = apply_exif_orientation(img, orientation);
            let format = target_format_from_ext(&ext);
            let encoded = encode_image(&normalized, format, 95)?;
            write_file_atomic_replace(path, &encoded)
        }
    }
}

/// Converts and/or resizes a batch of images according to `options`.
pub fn convert_images<F>(
    paths: &[String],
    options: &ImageConvertOptions,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<ImageBatchOutcome, FileSystemError>
where
    F: FnMut(usize, usize),
{
    let mut outcome = ImageBatchOutcome::default();
    let total = paths.len().max(1);
    let quality = options.quality.clamp(1, 100);

    for (idx, raw_path) in paths.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileSystemError::Cancelled("fs.image_cancelled".into()));
        }
        let src = Path::new(raw_path);
        match convert_single(src, options, quality) {
            Ok(out_path) => {
                outcome.processed += 1;
                outcome.outputs.push(out_path.to_string_lossy().into_owned());
            }
            Err(err) => {
                outcome.failed += 1;
                if outcome.first_error.is_none() {
                    outcome.first_error = Some(err.to_string());
                }
            }
        }
        on_progress(idx + 1, total);
    }

    Ok(outcome)
}

fn convert_single(
    src: &Path,
    options: &ImageConvertOptions,
    quality: u8,
) -> Result<PathBuf, FileSystemError> {
    let ext = lower_extension(src);
    let target_format = match options.format {
        ImageTargetFormat::Keep => target_format_from_ext(&ext),
        other => other,
    };
    let target_ext = match target_format {
        ImageTargetFormat::Png => "png",
        ImageTargetFormat::Jpeg => "jpg",
        ImageTargetFormat::Webp => "webp",
        ImageTargetFormat::Keep => ext.as_str(),
    };

    let orientation = read_exif_orientation(src);
    let img = open_image(src)?;
    let img = apply_exif_orientation(img, orientation);
    let resized = resize_image(img, options);
    let encoded = encode_image(&resized, target_format, quality)?;

    let out_dir = match options.output_dir.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(dir) => {
            let p = PathBuf::from(dir);
            fs::create_dir_all(&p)?;
            p
        }
        None => src
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");

    let target = if options.overwrite
        && out_dir == src.parent().unwrap_or_else(|| Path::new("."))
        && ext.eq_ignore_ascii_case(target_ext)
    {
        src.to_path_buf()
    } else if options.overwrite {
        let candidate = out_dir.join(format!("{stem}.{target_ext}"));
        if candidate == src { src.to_path_buf() } else { candidate }
    } else {
        unique_output_path(&out_dir, stem, target_ext)
    };

    let final_bytes = if options.strip_exif {
        match target_format {
            ImageTargetFormat::Jpeg => strip_jpeg_metadata(&encoded).unwrap_or(encoded),
            ImageTargetFormat::Png => strip_png_metadata(&encoded).unwrap_or(encoded),
            ImageTargetFormat::Webp => strip_webp_metadata(&encoded).unwrap_or(encoded),
            ImageTargetFormat::Keep => encoded,
        }
    } else {
        encoded
    };

    write_file_atomic_replace(&target, &final_bytes)?;
    Ok(target)
}

fn open_image(path: &Path) -> Result<DynamicImage, FileSystemError> {
    let reader = ImageReader::open(path)?
        .with_guessed_format()
        .map_err(|e| FileSystemError::Io(e.to_string()))?;
    reader
        .decode()
        .map_err(|e| FileSystemError::Io(e.to_string()))
}

fn resize_image(img: DynamicImage, options: &ImageConvertOptions) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return img;
    }
    let (tw, th) = match options.resize_mode {
        ImageResizeMode::None => return img,
        ImageResizeMode::MaxEdge => {
            let max_edge = options.width.max(options.height);
            if max_edge == 0 || w.max(h) <= max_edge {
                return img;
            }
            if w >= h {
                let nh = ((h as f64) * (max_edge as f64) / (w as f64)).round().max(1.0) as u32;
                (max_edge, nh)
            } else {
                let nw = ((w as f64) * (max_edge as f64) / (h as f64)).round().max(1.0) as u32;
                (nw, max_edge)
            }
        }
        ImageResizeMode::ExactWidth => {
            if options.width == 0 {
                return img;
            }
            let nw = options.width;
            let nh = ((h as f64) * (nw as f64) / (w as f64)).round().max(1.0) as u32;
            (nw, nh)
        }
        ImageResizeMode::ExactHeight => {
            if options.height == 0 {
                return img;
            }
            let nh = options.height;
            let nw = ((w as f64) * (nh as f64) / (h as f64)).round().max(1.0) as u32;
            (nw, nh)
        }
        ImageResizeMode::Percent => {
            let pct = options.percent.clamp(1, 400);
            if pct == 100 {
                return img;
            }
            let nw = ((w as f64) * (pct as f64) / 100.0).round().max(1.0) as u32;
            let nh = ((h as f64) * (pct as f64) / 100.0).round().max(1.0) as u32;
            (nw, nh)
        }
    };
    img.resize_exact(tw, th, FilterType::Lanczos3)
}

fn encode_image(
    img: &DynamicImage,
    format: ImageTargetFormat,
    quality: u8,
) -> Result<Vec<u8>, FileSystemError> {
    let mut out = Cursor::new(Vec::new());
    match format {
        ImageTargetFormat::Jpeg => {
            let rgb = img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
            encoder
                .encode_image(&rgb)
                .map_err(|e| FileSystemError::Io(e.to_string()))?;
        }
        ImageTargetFormat::Webp => {
            let rgba = img.to_rgba8();
            let encoder = WebPEncoder::new_lossless(&mut out);
            encoder
                .encode(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| FileSystemError::Io(e.to_string()))?;
        }
        ImageTargetFormat::Png | ImageTargetFormat::Keep => {
            img.write_to(&mut out, ImageFormat::Png)
                .map_err(|e| FileSystemError::Io(e.to_string()))?;
        }
    }
    Ok(out.into_inner())
}

fn target_format_from_ext(ext: &str) -> ImageTargetFormat {
    match ext {
        "jpg" | "jpeg" | "jpe" => ImageTargetFormat::Jpeg,
        "webp" => ImageTargetFormat::Webp,
        _ => ImageTargetFormat::Png,
    }
}

fn lower_extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn read_exif_orientation(path: &Path) -> u32 {
    let Ok(file) = File::open(path) else {
        return 1;
    };
    let mut reader = BufReader::new(file);
    let exif_reader = exif::Reader::new();
    let Ok(exif_data) = exif_reader.read_from_container(&mut reader) else {
        return 1;
    };
    exif_data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(1)
}

fn read_exif_orientation_from_bytes(bytes: &[u8]) -> u32 {
    let mut cursor = Cursor::new(bytes);
    let exif_reader = exif::Reader::new();
    let Ok(exif_data) = exif_reader.read_from_container(&mut cursor) else {
        return 1;
    };
    exif_data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(1)
}

fn apply_exif_orientation(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Lossless JPEG metadata stripper: drops APP1 (EXIF/XMP), APP13 (IPTC), and
/// COM segments while keeping ICC (APP2), JFIF (APP0), tables, and scan data intact.
fn strip_jpeg_metadata(bytes: &[u8]) -> Result<Vec<u8>, FileSystemError> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return Err(FileSystemError::InvalidInput("Not a valid JPEG file".into()));
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[0..2]); // SOI
    let mut pos = 2;

    while pos < bytes.len() {
        if bytes[pos] != 0xff {
            out.extend_from_slice(&bytes[pos..]);
            break;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;

        // Start of Scan (0xDA): remainder is entropy-coded scan data + EOI.
        if marker == 0xda {
            out.push(0xff);
            out.push(marker);
            out.extend_from_slice(&bytes[pos..]);
            break;
        }
        // EOI (0xD9) or standalone markers (0x01, RST0..RST7)
        if marker == 0xd9 {
            out.push(0xff);
            out.push(marker);
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            out.push(0xff);
            out.push(marker);
            continue;
        }
        if pos + 2 > bytes.len() {
            return Err(FileSystemError::InvalidInput("Truncated JPEG segment".into()));
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            return Err(FileSystemError::InvalidInput("Corrupt JPEG segment length".into()));
        }
        // Drop APP1 (0xE1), APP13 (0xED), COM (0xFE)
        if matches!(marker, 0xe1 | 0xed | 0xfe) {
            pos += seg_len;
            continue;
        }
        out.push(0xff);
        out.push(marker);
        out.extend_from_slice(&bytes[pos..pos + seg_len]);
        pos += seg_len;
    }

    Ok(out)
}

/// Lossless PNG metadata stripper: drops `eXIf`, `tEXt`, `zTXt`, `iTXt`, `tIME`.
fn strip_png_metadata(bytes: &[u8]) -> Result<Vec<u8>, FileSystemError> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[..8] != PNG_SIG {
        return Err(FileSystemError::InvalidInput("Not a valid PNG file".into()));
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(PNG_SIG);
    let mut pos = 8;

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let total = 12usize
            .checked_add(len)
            .ok_or_else(|| FileSystemError::InvalidInput("Corrupt PNG chunk length".into()))?;
        if pos + total > bytes.len() {
            return Err(FileSystemError::InvalidInput("Truncated PNG chunk".into()));
        }
        if !matches!(chunk_type, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") {
            out.extend_from_slice(&bytes[pos..pos + total]);
        }
        pos += total;
        if chunk_type == b"IEND" {
            break;
        }
    }

    Ok(out)
}

/// Lossless WebP RIFF metadata stripper: drops `EXIF` and `XMP ` chunks and
/// clears the EXIF/XMP flags in `VP8X` if present.
fn strip_webp_metadata(bytes: &[u8]) -> Result<Vec<u8>, FileSystemError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(FileSystemError::InvalidInput("Not a valid WebP file".into()));
    }
    let mut body = Vec::with_capacity(bytes.len().saturating_sub(12));
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let fourcc = &bytes[pos..pos + 4];
        let chunk_size =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        let padded = chunk_size + (chunk_size & 1);
        let total = 8usize
            .checked_add(padded)
            .ok_or_else(|| FileSystemError::InvalidInput("Corrupt WebP chunk".into()))?;
        if pos + 8 + chunk_size > bytes.len() {
            return Err(FileSystemError::InvalidInput("Truncated WebP chunk".into()));
        }
        let end = (pos + total).min(bytes.len());
        if matches!(fourcc, b"EXIF" | b"XMP ") {
            pos = end;
            continue;
        }
        let start_out = body.len();
        body.extend_from_slice(&bytes[pos..end]);
        if fourcc == b"VP8X" && chunk_size >= 1 && body.len() > start_out + 8 {
            // Clear EXIF (0x08) and XMP (0x04) metadata flags.
            body[start_out + 8] &= !(0x08 | 0x04);
        }
        pos = end;
    }

    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    let riff_size = (4 + body.len()) as u32;
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Ok(out)
}

fn unique_temp_path(target: &Path) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = target.file_name().and_then(|s| s.to_str()).unwrap_or("tmp");
    parent.join(format!(".{name}.dae-tmp-{}", std::process::id()))
}

fn write_file_atomic_replace(target: &Path, bytes: &[u8]) -> Result<(), FileSystemError> {
    let tmp = unique_temp_path(target);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
    }
    if let Err(err) = replace_file(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn replace_file(src: &Path, dst: &Path) -> Result<(), FileSystemError> {
    #[cfg(windows)]
    {
        if dst.exists() {
            let _ = fs::remove_file(dst);
        }
    }
    fs::rename(src, dst)?;
    Ok(())
}

fn unique_output_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    let mut n = 2u32;
    loop {
        let candidate = dir.join(format!("{stem} ({n}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_converts_png_jpeg_webp() {
        let dir = std::env::temp_dir().join(format!("dae-img-tools-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let src = dir.join("sample.png");
        let img = image::RgbImage::from_pixel(40, 20, image::Rgb([10, 120, 240]));
        img.save(&src).unwrap();

        let cancel = AtomicBool::new(false);
        let outcome = rotate_images(&[src.to_string_lossy().into_owned()], ImageRotation::Cw90, &cancel)
            .unwrap();
        assert_eq!(outcome.processed, 1);
        assert_eq!(outcome.failed, 0);
        assert_eq!(image::image_dimensions(&src).unwrap(), (20, 40));

        // Resize & convert to JPEG
        let opts = ImageConvertOptions {
            format: ImageTargetFormat::Jpeg,
            quality: 85,
            resize_mode: ImageResizeMode::MaxEdge,
            width: 20,
            height: 20,
            percent: 100,
            strip_exif: true,
            overwrite: false,
            output_dir: None,
        };
        let jpg_out = convert_images(
            &[src.to_string_lossy().into_owned()],
            &opts,
            |_, _| {},
            &cancel,
        )
        .unwrap();
        assert_eq!(jpg_out.processed, 1);
        assert_eq!(image::image_dimensions(&jpg_out.outputs[0]).unwrap(), (10, 20));

        // Convert to WebP
        let webp_opts = ImageConvertOptions {
            format: ImageTargetFormat::Webp,
            ..Default::default()
        };
        let webp_out = convert_images(
            &[src.to_string_lossy().into_owned()],
            &webp_opts,
            |_, _| {},
            &cancel,
        )
        .unwrap();
        assert_eq!(webp_out.processed, 1);
        assert!(webp_out.outputs[0].ends_with(".webp"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_jpeg_app1_and_com_losslessly() {
        let mut fake = Vec::new();
        fake.extend_from_slice(&[0xff, 0xd8]); // SOI
        // APP1 segment: len 6 ("Exif\0\0" = 6 bytes payload -> length field = 8)
        fake.extend_from_slice(&[0xff, 0xe1, 0x00, 0x08]);
        fake.extend_from_slice(b"Exif\0\0");
        // COM segment
        fake.extend_from_slice(&[0xff, 0xfe, 0x00, 0x04, b'h', b'i']);
        // APP2 (ICC) must be preserved
        fake.extend_from_slice(&[0xff, 0xe2, 0x00, 0x05, 1, 2, 3]);
        // SOS + dummy data + EOI
        fake.extend_from_slice(&[0xff, 0xda, 0x00, 0x02, 0xaa, 0xbb, 0xff, 0xd9]);

        let stripped = strip_jpeg_metadata(&fake).unwrap();
        assert!(!stripped.windows(2).any(|w| w == [0xff, 0xe1]));
        assert!(!stripped.windows(2).any(|w| w == [0xff, 0xfe]));
        assert!(stripped.windows(2).any(|w| w == [0xff, 0xe2]));
        assert!(stripped.ends_with(&[0xaa, 0xbb, 0xff, 0xd9]));
    }

    #[test]
    fn strips_png_text_and_exif_chunks() {
        let dir = std::env::temp_dir().join(format!("dae-png-strip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("meta.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(&src)
            .unwrap();
        let mut bytes = fs::read(&src).unwrap();
        // Inject a tEXt chunk right before IEND (12 bytes from end).
        let iend_pos = bytes.len() - 12;
        let mut text_chunk = Vec::new();
        text_chunk.extend_from_slice(&5u32.to_be_bytes());
        text_chunk.extend_from_slice(b"tEXt");
        text_chunk.extend_from_slice(b"a\0bcd");
        text_chunk.extend_from_slice(&0u32.to_be_bytes()); // dummy crc (stripper checks type)
        bytes.splice(iend_pos..iend_pos, text_chunk);

        let stripped = strip_png_metadata(&bytes).unwrap();
        assert!(!stripped.windows(4).any(|w| w == b"tEXt"));
        assert!(image::load_from_memory(&stripped).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }
}
