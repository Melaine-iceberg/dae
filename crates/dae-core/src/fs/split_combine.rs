//! Large file split & combine (`.001`, `.002`, …) for FAT32 4 GiB limits
//! and chunked transfers, with optional `.sha256` manifest generation.

use crate::error::FileSystemError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MIN_CHUNK_BYTES: u64 = 1024;
const MAX_PARTS: u64 = 10_000;
const IO_BUF_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitPartSummary {
    pub base_name: String,
    pub default_output_path: String,
    pub parts: Vec<String>,
    pub total_bytes: u64,
    pub missing_indices: Vec<u32>,
}

/// Returns true if `path` ends with a `.001`..`.999` or `.0001`..`.9999` suffix.
pub fn is_split_part_path(path: &str) -> bool {
    split_base_and_index(Path::new(path)).is_some()
}

/// Splits a numeric part suffix off `path`, returning `(parent_dir, base_name, index, width)`.
pub(crate) fn split_base_and_index(path: &Path) -> Option<(PathBuf, String, u32, usize)> {
    let name = path.file_name()?.to_str()?;
    let (base, ext) = name.rsplit_once('.')?;
    if base.is_empty() || !matches!(ext.len(), 3 | 4) || !ext.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: u32 = ext.parse().ok()?;
    if idx == 0 {
        return None;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Some((parent, base.to_owned(), idx, ext.len()))
}

/// Scans the directory containing `any_part` for matching sibling volumes.
pub fn inspect_split_parts(any_part: &Path) -> Result<SplitPartSummary, FileSystemError> {
    let (parent, base_name, _idx, width) = split_base_and_index(any_part).ok_or_else(|| {
        FileSystemError::InvalidInput("Not a recognized split volume file (.001)".into())
    })?;

    let prefix = format!("{base_name}.");
    let mut found: BTreeMap<u32, (PathBuf, u64)> = BTreeMap::new();

    for entry in fs::read_dir(&parent)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(suffix) = name_str.strip_prefix(&prefix) else {
            continue;
        };
        if suffix.len() == width && suffix.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = suffix.parse::<u32>()
            && num > 0
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            found.insert(num, (entry.path(), meta.len()));
        }
    }

    if found.is_empty() {
        return Err(FileSystemError::NotFound(
            any_part.to_string_lossy().into_owned(),
        ));
    }

    let max_idx = *found.keys().next_back().unwrap_or(&1);
    let mut missing_indices = Vec::new();
    for i in 1..=max_idx {
        if !found.contains_key(&i) {
            missing_indices.push(i);
        }
    }

    let mut total_bytes = 0u64;
    let mut parts = Vec::with_capacity(found.len());
    for (_, (path, len)) in found {
        total_bytes = total_bytes.saturating_add(len);
        parts.push(path.to_string_lossy().into_owned());
    }

    let default_output_path = parent.join(&base_name).to_string_lossy().into_owned();
    Ok(SplitPartSummary {
        base_name,
        default_output_path,
        parts,
        total_bytes,
        missing_indices,
    })
}

/// Splits `source` into sequential `.001`, `.002`, … volumes in `output_dir`.
pub fn split_file<F>(
    source: &Path,
    output_dir: &Path,
    chunk_size: u64,
    write_sha256: bool,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<Vec<String>, FileSystemError>
where
    F: FnMut(u64, u64),
{
    if chunk_size < MIN_CHUNK_BYTES {
        return Err(FileSystemError::InvalidInput(
            "Split size must be at least 1 KiB".into(),
        ));
    }
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(FileSystemError::InvalidInput(
            "Only regular files can be split".into(),
        ));
    }
    let total_size = meta.len();
    if total_size == 0 {
        return Err(FileSystemError::InvalidInput(
            "Cannot split an empty file".into(),
        ));
    }
    let num_parts = total_size.div_ceil(chunk_size);
    if num_parts > MAX_PARTS {
        return Err(FileSystemError::InvalidInput(format!(
            "Too many split parts ({num_parts}); increase the part size"
        )));
    }
    let width = if num_parts > 999 { 4 } else { 3 };
    let base_name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| FileSystemError::InvalidInput("Invalid source filename".into()))?;

    fs::create_dir_all(output_dir)?;

    let mut reader = File::open(source)?;
    let mut buf = vec![0u8; IO_BUF_BYTES];
    let mut written_total = 0u64;
    let mut part_idx = 1u32;
    let mut outputs: Vec<String> = Vec::new();
    let mut manifest_lines: Vec<String> = Vec::new();
    let mut whole_hasher = Sha256::new();

    let result: Result<(), FileSystemError> = (|| {
        while written_total < total_size {
            if cancel.load(Ordering::Relaxed) {
                return Err(FileSystemError::Cancelled("fs.split_cancelled".into()));
            }
            let part_name = format!("{base_name}.{part_idx:0width$}");
            let part_path = output_dir.join(&part_name);
            let mut writer = File::create(&part_path)?;
            outputs.push(part_path.to_string_lossy().into_owned());

            let mut part_hasher = Sha256::new();
            let mut part_remaining = chunk_size;
            while part_remaining > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FileSystemError::Cancelled("fs.split_cancelled".into()));
                }
                let want = (part_remaining as usize).min(buf.len());
                let n = reader.read(&mut buf[..want])?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                if write_sha256 {
                    whole_hasher.update(&buf[..n]);
                    part_hasher.update(&buf[..n]);
                }
                part_remaining -= n as u64;
                written_total += n as u64;
                on_progress(written_total, total_size);
            }
            writer.flush()?;

            if write_sha256 {
                let hex = hex_digest(part_hasher.finalize());
                manifest_lines.push(format!("{hex}  {part_name}"));
            }
            part_idx += 1;
        }

        if write_sha256 {
            let manifest_path = output_dir.join(format!("{base_name}.sha256"));
            let whole_hex = hex_digest(whole_hasher.finalize());
            let mut content = format!("# Original: {whole_hex}  {base_name}\n");
            for line in manifest_lines {
                content.push_str(&line);
                content.push('\n');
            }
            fs::write(&manifest_path, content)?;
            outputs.push(manifest_path.to_string_lossy().into_owned());
        }
        Ok(())
    })();

    if let Err(err) = result {
        for path in &outputs {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }

    Ok(outputs)
}

/// Combines sequential `.001`, `.002`, … parts back into a single file,
/// returning `(output_path, sha256_hex)`.
pub fn combine_files<F>(
    any_part: &Path,
    output_path: Option<&Path>,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<(String, String), FileSystemError>
where
    F: FnMut(u64, u64),
{
    let summary = inspect_split_parts(any_part)?;
    if !summary.missing_indices.is_empty() {
        let missing = summary
            .missing_indices
            .iter()
            .take(5)
            .map(|i| format!("{i:03}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(FileSystemError::NotFound(format!(
            "Missing split volume(s): {missing}"
        )));
    }

    let target = match output_path {
        Some(p) => p.to_path_buf(),
        None => {
            let default = PathBuf::from(&summary.default_output_path);
            if !default.exists() {
                default
            } else {
                unique_sibling(&default)
            }
        }
    };
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut writer = File::create(&target)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_BUF_BYTES];
    let mut done = 0u64;

    let result: Result<(), FileSystemError> = (|| {
        for part in &summary.parts {
            let mut reader = File::open(part)?;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FileSystemError::Cancelled("fs.combine_cancelled".into()));
                }
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
                done += n as u64;
                on_progress(done, summary.total_bytes);
            }
        }
        writer.flush()?;
        Ok(())
    })();

    if let Err(err) = result {
        let _ = fs::remove_file(&target);
        return Err(err);
    }

    Ok((
        target.to_string_lossy().into_owned(),
        hex_digest(hasher.finalize()),
    ))
}

fn unique_sibling(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("combined");
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (name, None),
    };
    let mut n = 2u32;
    loop {
        let candidate = match ext {
            Some(e) => parent.join(format!("{stem} ({n}).{e}")),
            None => parent.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_inspects_and_combines_round_trip() {
        let dir = std::env::temp_dir().join(format!("dae-split-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("payload.bin");
        let parts_dir = dir.join("parts");
        let data: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &data).unwrap();
        let expected_sha = hex_digest(Sha256::digest(&data));

        let cancel = AtomicBool::new(false);
        let parts = split_file(&src, &parts_dir, 1500, true, |_, _| {}, &cancel).unwrap();
        // 5000 / 1500 = 4 parts + 1 sha256 manifest
        assert_eq!(parts.len(), 5);
        assert!(is_split_part_path(&parts[0]));

        let summary = inspect_split_parts(Path::new(&parts[0])).unwrap();
        assert_eq!(summary.base_name, "payload.bin");
        assert_eq!(summary.parts.len(), 4);
        assert_eq!(summary.total_bytes, 5000);
        assert!(summary.missing_indices.is_empty());

        let (combined_path, sha) = combine_files(
            Path::new(&parts[0]),
            Some(&dir.join("restored.bin")),
            |_, _| {},
            &cancel,
        )
        .unwrap();
        assert_eq!(sha, expected_sha);
        assert_eq!(fs::read(combined_path).unwrap(), data);

        // Removing part 2 must be reported as missing and fail combine.
        fs::remove_file(&parts[1]).unwrap();
        let bad = inspect_split_parts(Path::new(&parts[0])).unwrap();
        assert_eq!(bad.missing_indices, vec![2]);
        assert!(combine_files(Path::new(&parts[0]), None, |_, _| {}, &cancel).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
