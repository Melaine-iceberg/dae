//! File-level side-by-side diff engine (text line diff, image pair metadata,
//! and binary hex diff) over any VFS-resolvable path pair.

use crate::error::FileSystemError;
use crate::fs::types::{category_for_extension, display_name_from_path};
use crate::fs::vfs;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{UTF_16BE, UTF_16LE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// Upper bound read per file for text/hex comparison (2 MiB).
const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on total lines fed into Myers diff before switching to fallback.
const MAX_MYERS_LINES: usize = 8_000;
/// Upper bound on edit distance explored by Myers diff.
const MAX_MYERS_DISTANCE: usize = 2_000;
/// Bytes shown in the binary hex comparison window.
const HEX_WINDOW_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileDiffKind {
    Text,
    Image,
    Binary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSideInfo {
    pub path: String,
    pub name: String,
    pub size: Option<u64>,
    pub modified_at: Option<u64>,
    pub sha256: String,
    pub dimensions: Option<(u32, u32)>,
    pub encoding: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffRow {
    /// One of `"equal"`, `"added"`, `"removed"`, `"modified"`.
    pub kind: String,
    pub left_line: Option<usize>,
    pub right_line: Option<usize>,
    pub left_text: String,
    pub right_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffResult {
    pub kind: FileDiffKind,
    pub left: FileSideInfo,
    pub right: FileSideInfo,
    pub identical: bool,
    pub truncated: bool,
    pub added_count: usize,
    pub removed_count: usize,
    pub modified_count: usize,
    pub unchanged_count: usize,
    pub rows: Vec<DiffRow>,
    pub hunk_rows: Vec<usize>,
    pub first_diff_offset: Option<u64>,
    pub left_hex: String,
    pub right_hex: String,
}

/// Compares two in-memory buffers (used by Git staged/unstaged/untracked diffs).
pub fn compare_buffers(
    left_name: &str,
    left_bytes: &[u8],
    right_name: &str,
    right_bytes: &[u8],
) -> FileDiffResult {
    let left_len = left_bytes.len().min(MAX_DIFF_BYTES);
    let right_len = right_bytes.len().min(MAX_DIFF_BYTES);
    let truncated = left_bytes.len() > MAX_DIFF_BYTES || right_bytes.len() > MAX_DIFF_BYTES;
    let left_slice = &left_bytes[..left_len];
    let right_slice = &right_bytes[..right_len];

    let left_sha = sha256_hex(left_bytes);
    let right_sha = sha256_hex(right_bytes);
    let identical = left_sha == right_sha;

    if looks_binary(left_slice) || looks_binary(right_slice) {
        let first_diff_offset = find_first_diff(left_slice, right_slice).map(|o| o as u64);
        let window_start = first_diff_offset
            .map(|off| (off as usize).saturating_sub(32) & !0x0f)
            .unwrap_or(0);
        return FileDiffResult {
            kind: FileDiffKind::Binary,
            left: FileSideInfo {
                path: String::new(),
                name: left_name.to_owned(),
                size: Some(left_bytes.len() as u64),
                modified_at: None,
                sha256: left_sha,
                dimensions: None,
                encoding: None,
            },
            right: FileSideInfo {
                path: String::new(),
                name: right_name.to_owned(),
                size: Some(right_bytes.len() as u64),
                modified_at: None,
                sha256: right_sha,
                dimensions: None,
                encoding: None,
            },
            identical,
            truncated,
            added_count: 0,
            removed_count: 0,
            modified_count: 0,
            unchanged_count: 0,
            rows: Vec::new(),
            hunk_rows: Vec::new(),
            first_diff_offset,
            left_hex: format_hex_dump(left_slice, window_start, HEX_WINDOW_BYTES),
            right_hex: format_hex_dump(right_slice, window_start, HEX_WINDOW_BYTES),
        };
    }

    let (left_text, left_enc) = decode_text(left_slice);
    let (right_text, right_enc) = decode_text(right_slice);
    let left_lines = split_lines(&left_text);
    let right_lines = split_lines(&right_text);
    let (rows, hunk_rows, added_count, removed_count, modified_count, unchanged_count) =
        build_side_by_side_diff(&left_lines, &right_lines);

    FileDiffResult {
        kind: FileDiffKind::Text,
        left: FileSideInfo {
            path: String::new(),
            name: left_name.to_owned(),
            size: Some(left_bytes.len() as u64),
            modified_at: None,
            sha256: left_sha,
            dimensions: None,
            encoding: Some(left_enc),
        },
        right: FileSideInfo {
            path: String::new(),
            name: right_name.to_owned(),
            size: Some(right_bytes.len() as u64),
            modified_at: None,
            sha256: right_sha,
            dimensions: None,
            encoding: Some(right_enc),
        },
        identical,
        truncated,
        added_count,
        removed_count,
        modified_count,
        unchanged_count,
        rows,
        hunk_rows,
        first_diff_offset: None,
        left_hex: String::new(),
        right_hex: String::new(),
    }
}

/// Compares two files and returns a structured text, image, or binary diff.
pub fn compare_files(left_path: &str, right_path: &str) -> Result<FileDiffResult, FileSystemError> {
    let left_backend = vfs::resolve(left_path)?;
    let right_backend = vfs::resolve(right_path)?;
    let left_stat = left_backend.stat(left_path)?;
    let right_stat = right_backend.stat(right_path)?;

    let left_name = display_name_from_path(left_path);
    let right_name = display_name_from_path(right_path);

    let left_is_image = is_image_name(&left_name);
    let right_is_image = is_image_name(&right_name);

    if left_is_image && right_is_image {
        let left_sha = compute_sha256_streaming(left_backend.as_ref(), left_path)?;
        let right_sha = compute_sha256_streaming(right_backend.as_ref(), right_path)?;
        let left_dims = read_image_dimensions(left_path);
        let right_dims = read_image_dimensions(right_path);
        let identical = left_sha == right_sha;
        return Ok(FileDiffResult {
            kind: FileDiffKind::Image,
            left: FileSideInfo {
                path: left_path.to_owned(),
                name: left_name,
                size: Some(left_stat.size),
                modified_at: left_stat.modified_at,
                sha256: left_sha,
                dimensions: left_dims,
                encoding: None,
            },
            right: FileSideInfo {
                path: right_path.to_owned(),
                name: right_name,
                size: Some(right_stat.size),
                modified_at: right_stat.modified_at,
                sha256: right_sha,
                dimensions: right_dims,
                encoding: None,
            },
            identical,
            truncated: false,
            added_count: 0,
            removed_count: 0,
            modified_count: 0,
            unchanged_count: 0,
            rows: Vec::new(),
            hunk_rows: Vec::new(),
            first_diff_offset: None,
            left_hex: String::new(),
            right_hex: String::new(),
        });
    }

    let (left_bytes, left_truncated) = read_bounded(left_backend.as_ref(), left_path, MAX_DIFF_BYTES)?;
    let (right_bytes, right_truncated) =
        read_bounded(right_backend.as_ref(), right_path, MAX_DIFF_BYTES)?;
    let truncated = left_truncated || right_truncated;

    let is_binary = looks_binary(&left_bytes) || looks_binary(&right_bytes);
    if is_binary {
        let left_sha = compute_sha256_streaming(left_backend.as_ref(), left_path)?;
        let right_sha = compute_sha256_streaming(right_backend.as_ref(), right_path)?;
        let identical = left_sha == right_sha && left_stat.size == right_stat.size;
        let first_diff_offset = find_first_diff(&left_bytes, &right_bytes).map(|o| o as u64);
        let window_start = first_diff_offset
            .map(|off| (off as usize).saturating_sub(32) & !0x0f)
            .unwrap_or(0);
        let left_hex = format_hex_dump(&left_bytes, window_start, HEX_WINDOW_BYTES);
        let right_hex = format_hex_dump(&right_bytes, window_start, HEX_WINDOW_BYTES);

        return Ok(FileDiffResult {
            kind: FileDiffKind::Binary,
            left: FileSideInfo {
                path: left_path.to_owned(),
                name: left_name,
                size: Some(left_stat.size),
                modified_at: left_stat.modified_at,
                sha256: left_sha,
                dimensions: None,
                encoding: None,
            },
            right: FileSideInfo {
                path: right_path.to_owned(),
                name: right_name,
                size: Some(right_stat.size),
                modified_at: right_stat.modified_at,
                sha256: right_sha,
                dimensions: None,
                encoding: None,
            },
            identical,
            truncated,
            added_count: 0,
            removed_count: 0,
            modified_count: 0,
            unchanged_count: 0,
            rows: Vec::new(),
            hunk_rows: Vec::new(),
            first_diff_offset,
            left_hex,
            right_hex,
        });
    }

    let (left_text, left_enc) = decode_text(&left_bytes);
    let (right_text, right_enc) = decode_text(&right_bytes);
    let left_lines = split_lines(&left_text);
    let right_lines = split_lines(&right_text);

    let left_sha = if truncated {
        compute_sha256_streaming(left_backend.as_ref(), left_path)?
    } else {
        sha256_hex(&left_bytes)
    };
    let right_sha = if truncated {
        compute_sha256_streaming(right_backend.as_ref(), right_path)?
    } else {
        sha256_hex(&right_bytes)
    };

    let (rows, hunk_rows, added_count, removed_count, modified_count, unchanged_count) =
        build_side_by_side_diff(&left_lines, &right_lines);
    let identical = left_sha == right_sha && !truncated
        || (added_count == 0 && removed_count == 0 && modified_count == 0 && !truncated);

    Ok(FileDiffResult {
        kind: FileDiffKind::Text,
        left: FileSideInfo {
            path: left_path.to_owned(),
            name: left_name,
            size: Some(left_stat.size),
            modified_at: left_stat.modified_at,
            sha256: left_sha,
            dimensions: None,
            encoding: Some(left_enc),
        },
        right: FileSideInfo {
            path: right_path.to_owned(),
            name: right_name,
            size: Some(right_stat.size),
            modified_at: right_stat.modified_at,
            sha256: right_sha,
            dimensions: None,
            encoding: Some(right_enc),
        },
        identical,
        truncated,
        added_count,
        removed_count,
        modified_count,
        unchanged_count,
        rows,
        hunk_rows,
        first_diff_offset: None,
        left_hex: String::new(),
        right_hex: String::new(),
    })
}

fn is_image_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    category_for_extension(ext) == "image"
}

fn read_image_dimensions(path: &str) -> Option<(u32, u32)> {
    if !vfs::is_local_path(path) {
        return None;
    }
    image::image_dimensions(Path::new(path)).ok()
}

fn read_bounded(
    backend: &dyn vfs::FileSystemBackend,
    path: &str,
    limit: usize,
) -> Result<(Vec<u8>, bool), FileSystemError> {
    let mut reader = backend.open_read(path)?;
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take((limit + 1) as u64)
        .read_to_end(&mut buf)?;
    if buf.len() > limit {
        buf.truncate(limit);
        Ok((buf, true))
    } else {
        Ok((buf, false))
    }
}

fn compute_sha256_streaming(
    backend: &dyn vfs::FileSystemBackend,
    path: &str,
) -> Result<String, FileSystemError> {
    let mut reader = backend.open_read(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn looks_binary(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(8 * 1024)];
    if probe.starts_with(&[0xff, 0xfe]) || probe.starts_with(&[0xfe, 0xff]) {
        return false;
    }
    probe.contains(&0)
}

fn decode_text(bytes: &[u8]) -> (String, String) {
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return (String::from_utf8_lossy(rest).into_owned(), "UTF-8".to_owned());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (decoded, _, _) = UTF_16LE.decode(rest);
        return (decoded.into_owned(), "UTF-16LE".to_owned());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let (decoded, _, _) = UTF_16BE.decode(rest);
        return (decoded.into_owned(), "UTF-16BE".to_owned());
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return (utf8.to_owned(), "UTF-8".to_owned());
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, Utf8Detection::Allow);
    let (decoded, _, _) = encoding.decode(bytes);
    (decoded.into_owned(), encoding.name().to_owned())
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal,
    Delete,
    Insert,
}

/// Computes Myers O(ND) edit script with prefix/suffix trimming and safe cap.
fn diff_ops(left: &[&str], right: &[&str]) -> Vec<EditOp> {
    let mut prefix = 0;
    while prefix < left.len() && prefix < right.len() && left[prefix] == right[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < left.len() - prefix
        && suffix < right.len() - prefix
        && left[left.len() - 1 - suffix] == right[right.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_left = &left[prefix..left.len() - suffix];
    let mid_right = &right[prefix..right.len() - suffix];

    let mut ops = Vec::with_capacity(left.len() + right.len());
    ops.resize(prefix, EditOp::Equal);

    if mid_left.is_empty() {
        ops.extend(std::iter::repeat_n(EditOp::Insert, mid_right.len()));
    } else if mid_right.is_empty() {
        ops.extend(std::iter::repeat_n(EditOp::Delete, mid_left.len()));
    } else if mid_left.len() + mid_right.len() <= MAX_MYERS_LINES * 2 {
        match myers_diff(mid_left, mid_right, MAX_MYERS_DISTANCE) {
            Some(mid_ops) => ops.extend(mid_ops),
            None => {
                ops.extend(std::iter::repeat_n(EditOp::Delete, mid_left.len()));
                ops.extend(std::iter::repeat_n(EditOp::Insert, mid_right.len()));
            }
        }
    } else {
        ops.extend(std::iter::repeat_n(EditOp::Delete, mid_left.len()));
        ops.extend(std::iter::repeat_n(EditOp::Insert, mid_right.len()));
    }

    ops.extend(std::iter::repeat_n(EditOp::Equal, suffix));
    ops
}

fn myers_diff(left: &[&str], right: &[&str], max_d: usize) -> Option<Vec<EditOp>> {
    let n = left.len() as isize;
    let m = right.len() as isize;
    let max_d = max_d.min((n + m) as usize);
    let offset = max_d as isize;
    let mut v = vec![0isize; 2 * max_d + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    for d in 0..=max_d {
        let di = d as isize;
        trace.push(v.clone());
        for k in (-di..=di).step_by(2) {
            let mut x = if k == -di || (k != di && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize]) {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while x < n && y < m && left[x as usize] == right[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n && y >= m {
                return Some(backtrack_myers(&trace, n, m, offset));
            }
        }
    }
    None
}

fn backtrack_myers(trace: &[Vec<isize>], mut x: isize, mut y: isize, offset: isize) -> Vec<EditOp> {
    let mut ops = Vec::new();
    for (d, prev_v) in trace.iter().enumerate().rev() {
        let di = d as isize;
        let k = x - y;
        let prev_k = if d == 0 {
            0
        } else if k == -di
            || (k != di && prev_v[(offset + k - 1) as usize] < prev_v[(offset + k + 1) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = if d == 0 {
            0
        } else {
            prev_v[(offset + prev_k) as usize]
        };
        let prev_y = prev_x - prev_k;

        while x > prev_x && y > prev_y {
            ops.push(EditOp::Equal);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                ops.push(EditOp::Insert);
            } else {
                ops.push(EditOp::Delete);
            }
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

fn build_side_by_side_diff(
    left: &[&str],
    right: &[&str],
) -> (Vec<DiffRow>, Vec<usize>, usize, usize, usize, usize) {
    let ops = diff_ops(left, right);
    let mut rows = Vec::new();
    let mut hunk_rows = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut modified = 0usize;
    let mut unchanged = 0usize;

    let mut li = 0usize;
    let mut ri = 0usize;
    let mut oi = 0usize;

    while oi < ops.len() {
        if ops[oi] == EditOp::Equal {
            rows.push(DiffRow {
                kind: "equal".to_owned(),
                left_line: Some(li + 1),
                right_line: Some(ri + 1),
                left_text: left[li].to_owned(),
                right_text: right[ri].to_owned(),
            });
            li += 1;
            ri += 1;
            unchanged += 1;
            oi += 1;
            continue;
        }

        hunk_rows.push(rows.len());
        let del_start = li;
        let ins_start = ri;
        while oi < ops.len() && ops[oi] != EditOp::Equal {
            match ops[oi] {
                EditOp::Delete => li += 1,
                EditOp::Insert => ri += 1,
                EditOp::Equal => unreachable!(),
            }
            oi += 1;
        }
        let del_len = li - del_start;
        let ins_len = ri - ins_start;
        let paired = del_len.min(ins_len);

        for i in 0..paired {
            rows.push(DiffRow {
                kind: "modified".to_owned(),
                left_line: Some(del_start + i + 1),
                right_line: Some(ins_start + i + 1),
                left_text: left[del_start + i].to_owned(),
                right_text: right[ins_start + i].to_owned(),
            });
            modified += 1;
        }
        for i in paired..del_len {
            rows.push(DiffRow {
                kind: "removed".to_owned(),
                left_line: Some(del_start + i + 1),
                right_line: None,
                left_text: left[del_start + i].to_owned(),
                right_text: String::new(),
            });
            removed += 1;
        }
        for i in paired..ins_len {
            rows.push(DiffRow {
                kind: "added".to_owned(),
                left_line: None,
                right_line: Some(ins_start + i + 1),
                left_text: String::new(),
                right_text: right[ins_start + i].to_owned(),
            });
            added += 1;
        }
    }

    (rows, hunk_rows, added, removed, modified, unchanged)
}

fn find_first_diff(left: &[u8], right: &[u8]) -> Option<usize> {
    let min_len = left.len().min(right.len());
    for i in 0..min_len {
        if left[i] != right[i] {
            return Some(i);
        }
    }
    if left.len() != right.len() {
        Some(min_len)
    } else {
        None
    }
}

fn format_hex_dump(bytes: &[u8], start: usize, len: usize) -> String {
    if bytes.is_empty() || start >= bytes.len() {
        return String::new();
    }
    let end = (start + len).min(bytes.len());
    let mut out = String::new();
    let mut offset = start;
    while offset < end {
        let row_end = (offset + 16).min(end);
        let row = &bytes[offset..row_end];
        out.push_str(&format!("{offset:08x}  "));
        for i in 0..16 {
            if i < row.len() {
                out.push_str(&format!("{:02x} ", row[i]));
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        for &b in row {
            let ch = if (0x20..=0x7e).contains(&b) {
                b as char
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push_str("|\n");
        offset += 16;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn identical_text_files_report_zero_diffs() {
        let dir = std::env::temp_dir().join(format!("dae-diff-ident-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, "line1\nline2\nline3\n").unwrap();
        fs::write(&b, "line1\r\nline2\r\nline3\r\n").unwrap();

        let res = compare_files(a.to_str().unwrap(), b.to_str().unwrap()).unwrap();
        assert_eq!(res.kind, FileDiffKind::Text);
        assert_eq!(res.added_count, 0);
        assert_eq!(res.removed_count, 0);
        assert_eq!(res.modified_count, 0);
        assert!(res.hunk_rows.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_diff_detects_added_removed_modified_and_hunks() {
        let dir = std::env::temp_dir().join(format!("dae-diff-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("left.rs");
        let b = dir.join("right.rs");
        fs::write(&a, "alpha\nbeta\ngamma\ndelta\n").unwrap();
        fs::write(&b, "alpha\nBETA\ngamma\ndelta\nepsilon\n").unwrap();

        let res = compare_files(a.to_str().unwrap(), b.to_str().unwrap()).unwrap();
        assert_eq!(res.kind, FileDiffKind::Text);
        assert!(!res.identical);
        assert_eq!(res.modified_count, 1);
        assert_eq!(res.added_count, 1);
        assert_eq!(res.removed_count, 0);
        assert_eq!(res.hunk_rows.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_diff_finds_first_offset_and_hex_window() {
        let dir = std::env::temp_dir().join(format!("dae-diff-bin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        fs::write(&a, [0u8, 1, 2, 3, 4, 5]).unwrap();
        fs::write(&b, [0u8, 1, 2, 9, 4, 5]).unwrap();

        let res = compare_files(a.to_str().unwrap(), b.to_str().unwrap()).unwrap();
        assert_eq!(res.kind, FileDiffKind::Binary);
        assert!(!res.identical);
        assert_eq!(res.first_diff_offset, Some(3));
        assert!(res.left_hex.contains("03"));
        assert!(res.right_hex.contains("09"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_pair_returns_image_kind_and_dimensions() {
        let dir = std::env::temp_dir().join(format!("dae-diff-img-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let img_a = image::RgbImage::from_pixel(12, 8, image::Rgb([255, 0, 0]));
        let img_b = image::RgbImage::from_pixel(16, 10, image::Rgb([0, 0, 255]));
        img_a.save(&a).unwrap();
        img_b.save(&b).unwrap();

        let res = compare_files(a.to_str().unwrap(), b.to_str().unwrap()).unwrap();
        assert_eq!(res.kind, FileDiffKind::Image);
        assert!(!res.identical);
        assert_eq!(res.left.dimensions, Some((12, 8)));
        assert_eq!(res.right.dimensions, Some((16, 10)));

        let _ = fs::remove_dir_all(&dir);
    }
}
