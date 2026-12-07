//! Dual-pane directory comparison (Only Left / Only Right / Newer / Diff Hash)
//! and one-click sync planning over any VFS-resolvable roots.

use crate::error::FileSystemError;
use crate::fs::hashing;
use crate::fs::types::{DirectoryEntry, EntryKind};
use crate::fs::vfs;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Timestamp delta tolerance (ms) to tolerate filesystem timestamp granularity
/// (e.g. FAT32 2-second and ZIP DOS timestamp rounding).
const MTIME_TOLERANCE_MS: u64 = 2_000;
const HASH_READ_BUFFER: usize = 64 * 1024;
/// Upper bound on automatic remote/archive per-file streaming hash (256 MiB);
/// local files use streaming `hashing::digests`.
const MAX_NONLOCAL_HASH_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SideCompareStatus {
    /// Identical name, kind, size (and matching hash when verified).
    Same,
    /// Present only in the left directory.
    OnlyLeft,
    /// Present only in the right directory.
    OnlyRight,
    /// Present in both; this side has a newer modification time (and differs).
    Newer,
    /// Present in both; the opposite side has a newer modification time (and differs).
    Older,
    /// Present in both with no timestamp winner (or type conflict), but size/hash differs.
    DiffHash,
}

impl SideCompareStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::OnlyLeft => "onlyLeft",
            Self::OnlyRight => "onlyRight",
            Self::Newer => "newer",
            Self::Older => "older",
            Self::DiffHash => "diffHash",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareRowSummary {
    pub name: String,
    pub is_dir: bool,
    pub left_path: Option<String>,
    pub right_path: Option<String>,
    pub left_status: Option<String>,
    pub right_status: Option<String>,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_modified_at: Option<u64>,
    pub right_modified_at: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareCounts {
    pub only_left: usize,
    pub only_right: usize,
    pub newer_left: usize,
    pub newer_right: usize,
    pub diff_hash: usize,
    pub same: usize,
    pub total_diffs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareResult {
    pub left_root: String,
    pub right_root: String,
    pub hashes_checked: bool,
    pub counts: CompareCounts,
    /// Map of normalized path key -> side status string (`onlyLeft`, `newer`, `older`, `diffHash`, `same`).
    pub left_statuses: BTreeMap<String, String>,
    /// Map of normalized path key -> side status string (`onlyRight`, `newer`, `older`, `diffHash`, `same`).
    pub right_statuses: BTreeMap<String, String>,
    pub rows: Vec<CompareRowSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncDirection {
    /// Push OnlyLeft, NewerLeft, and left DiffHash entries to right.
    LeftToRight,
    /// Pull OnlyRight, NewerRight, and right DiffHash entries to left.
    RightToLeft,
    /// Sync non-conflicting OnlyLeft/OnlyRight and Newer sides in both directions.
    Bidirectional,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncActionsPlan {
    pub copy_to_right: Vec<String>,
    pub copy_to_left: Vec<String>,
}

/// Compares two directory listings via VFS (`left_root` vs `right_root`).
///
/// When `check_hashes` is true, matching regular files with equal byte lengths
/// are hashed (SHA-256) to detect identical-size different-content files
/// ("同名不同哈希") and to recognize byte-identical copies across timestamp shifts.
pub fn compare_directories(
    left_root: &str,
    right_root: &str,
    check_hashes: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<CompareResult, FileSystemError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FileSystemError::Cancelled("fs.compare_cancelled".into()));
    }

    let left_backend = vfs::resolve(left_root)?;
    let right_backend = vfs::resolve(right_root)?;
    let left_view = left_backend.read_dir(left_root)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(FileSystemError::Cancelled("fs.compare_cancelled".into()));
    }
    let right_view = right_backend.read_dir(right_root)?;

    let mut left_map: BTreeMap<String, DirectoryEntry> = BTreeMap::new();
    for entry in left_view.entries {
        left_map.insert(entry_match_key(&entry.name), entry);
    }

    let mut right_map: BTreeMap<String, DirectoryEntry> = BTreeMap::new();
    for entry in right_view.entries {
        right_map.insert(entry_match_key(&entry.name), entry);
    }

    let mut keys: Vec<String> = left_map
        .keys()
        .chain(right_map.keys())
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();

    let mut counts = CompareCounts::default();
    let mut left_statuses = BTreeMap::new();
    let mut right_statuses = BTreeMap::new();
    let mut rows = Vec::with_capacity(keys.len());

    for key in keys {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileSystemError::Cancelled("fs.compare_cancelled".into()));
        }

        match (left_map.get(&key), right_map.get(&key)) {
            (Some(l), None) => {
                counts.only_left += 1;
                counts.total_diffs += 1;
                let st = SideCompareStatus::OnlyLeft.as_str().to_string();
                left_statuses.insert(normalize_status_key(&l.path), st.clone());
                rows.push(CompareRowSummary {
                    name: l.name.clone(),
                    is_dir: l.kind == EntryKind::Directory,
                    left_path: Some(l.path.clone()),
                    right_path: None,
                    left_status: Some(st),
                    right_status: None,
                    left_size: l.size,
                    right_size: None,
                    left_modified_at: l.modified_at,
                    right_modified_at: None,
                });
            }
            (None, Some(r)) => {
                counts.only_right += 1;
                counts.total_diffs += 1;
                let st = SideCompareStatus::OnlyRight.as_str().to_string();
                right_statuses.insert(normalize_status_key(&r.path), st.clone());
                rows.push(CompareRowSummary {
                    name: r.name.clone(),
                    is_dir: r.kind == EntryKind::Directory,
                    left_path: None,
                    right_path: Some(r.path.clone()),
                    left_status: None,
                    right_status: Some(st),
                    left_size: None,
                    right_size: r.size,
                    left_modified_at: None,
                    right_modified_at: r.modified_at,
                });
            }
            (Some(l), Some(r)) => {
                let (l_status, r_status) = classify_pair(l, r, check_hashes, cancel)?;
                match (l_status, r_status) {
                    (SideCompareStatus::Same, SideCompareStatus::Same) => {
                        counts.same += 1;
                    }
                    (SideCompareStatus::Newer, SideCompareStatus::Older) => {
                        counts.newer_left += 1;
                        counts.total_diffs += 1;
                    }
                    (SideCompareStatus::Older, SideCompareStatus::Newer) => {
                        counts.newer_right += 1;
                        counts.total_diffs += 1;
                    }
                    (SideCompareStatus::DiffHash, SideCompareStatus::DiffHash) => {
                        counts.diff_hash += 1;
                        counts.total_diffs += 1;
                    }
                    _ => {
                        counts.total_diffs += 1;
                    }
                }
                let ls = l_status.as_str().to_string();
                let rs = r_status.as_str().to_string();
                left_statuses.insert(normalize_status_key(&l.path), ls.clone());
                right_statuses.insert(normalize_status_key(&r.path), rs.clone());
                rows.push(CompareRowSummary {
                    name: l.name.clone(),
                    is_dir: l.kind == EntryKind::Directory,
                    left_path: Some(l.path.clone()),
                    right_path: Some(r.path.clone()),
                    left_status: Some(ls),
                    right_status: Some(rs),
                    left_size: l.size,
                    right_size: r.size,
                    left_modified_at: l.modified_at,
                    right_modified_at: r.modified_at,
                });
            }
            (None, None) => {}
        }
    }

    Ok(CompareResult {
        left_root: left_view.path,
        right_root: right_view.path,
        hashes_checked: check_hashes,
        counts,
        left_statuses,
        right_statuses,
        rows,
    })
}

fn classify_pair(
    left: &DirectoryEntry,
    right: &DirectoryEntry,
    check_hashes: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<(SideCompareStatus, SideCompareStatus), FileSystemError> {
    if left.kind != right.kind {
        return Ok((SideCompareStatus::DiffHash, SideCompareStatus::DiffHash));
    }
    if left.kind == EntryKind::Directory {
        return Ok((SideCompareStatus::Same, SideCompareStatus::Same));
    }

    let same_size = left.size == right.size;
    if check_hashes && same_size && left.kind == EntryKind::File {
        if let Some(equal_bytes) = files_sha256_equal(&left.path, &right.path, left.size, cancel)? {
            if equal_bytes {
                return Ok((SideCompareStatus::Same, SideCompareStatus::Same));
            }
            // Equal size but different hash!
            return Ok(match newer_side(left.modified_at, right.modified_at) {
                Some(std::cmp::Ordering::Greater) => {
                    (SideCompareStatus::Newer, SideCompareStatus::Older)
                }
                Some(std::cmp::Ordering::Less) => {
                    (SideCompareStatus::Older, SideCompareStatus::Newer)
                }
                _ => (SideCompareStatus::DiffHash, SideCompareStatus::DiffHash),
            });
        }
    }

    if !same_size {
        return Ok(match newer_side(left.modified_at, right.modified_at) {
            Some(std::cmp::Ordering::Greater) => {
                (SideCompareStatus::Newer, SideCompareStatus::Older)
            }
            Some(std::cmp::Ordering::Less) => (SideCompareStatus::Older, SideCompareStatus::Newer),
            _ => (SideCompareStatus::DiffHash, SideCompareStatus::DiffHash),
        });
    }

    Ok(match newer_side(left.modified_at, right.modified_at) {
        Some(std::cmp::Ordering::Greater) => (SideCompareStatus::Newer, SideCompareStatus::Older),
        Some(std::cmp::Ordering::Less) => (SideCompareStatus::Older, SideCompareStatus::Newer),
        _ => (SideCompareStatus::Same, SideCompareStatus::Same),
    })
}

fn newer_side(left_ms: Option<u64>, right_ms: Option<u64>) -> Option<std::cmp::Ordering> {
    let (l, r) = (left_ms?, right_ms?);
    if l > r.saturating_add(MTIME_TOLERANCE_MS) {
        Some(std::cmp::Ordering::Greater)
    } else if r > l.saturating_add(MTIME_TOLERANCE_MS) {
        Some(std::cmp::Ordering::Less)
    } else {
        Some(std::cmp::Ordering::Equal)
    }
}

fn files_sha256_equal(
    left_path: &str,
    right_path: &str,
    size_hint: Option<u64>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<bool>, FileSystemError> {
    let left_local = is_local_fs_path(left_path);
    let right_local = is_local_fs_path(right_path);
    if (!left_local || !right_local)
        && size_hint.is_some_and(|s| s > MAX_NONLOCAL_HASH_BYTES)
    {
        return Ok(None);
    }

    let left_hash = compute_sha256(left_path, left_local, cancel)?;
    let right_hash = compute_sha256(right_path, right_local, cancel)?;
    match (left_hash, right_hash) {
        (Some(lh), Some(rh)) => Ok(Some(lh == rh)),
        _ => Ok(None),
    }
}

fn compute_sha256(
    path: &str,
    is_local: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<String>, FileSystemError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FileSystemError::Cancelled("fs.compare_cancelled".into()));
    }
    if is_local {
        if let Ok(digest) = hashing::digests(Path::new(path)) {
            return Ok(Some(digest.sha256));
        }
    }
    let Ok(backend) = vfs::resolve(path) else {
        return Ok(None);
    };
    let Ok(mut reader) = backend.open_read(path) else {
        return Ok(None);
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_READ_BUFFER];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileSystemError::Cancelled("fs.compare_cancelled".into()));
        }
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(Some(hex))
}

fn is_local_fs_path(path: &str) -> bool {
    !path.contains("://") && !path.starts_with("archive:")
}

/// Builds copy-source lists to synchronize two compared directories in the chosen direction.
pub fn build_sync_plan(result: &CompareResult, direction: SyncDirection) -> SyncActionsPlan {
    let mut plan = SyncActionsPlan::default();
    for row in &result.rows {
        let l = row.left_status.as_deref();
        let r = row.right_status.as_deref();
        match direction {
            SyncDirection::LeftToRight => {
                if matches!(l, Some("onlyLeft" | "newer" | "diffHash")) {
                    if let Some(lp) = &row.left_path {
                        plan.copy_to_right.push(lp.clone());
                    }
                }
            }
            SyncDirection::RightToLeft => {
                if matches!(r, Some("onlyRight" | "newer" | "diffHash")) {
                    if let Some(rp) = &row.right_path {
                        plan.copy_to_left.push(rp.clone());
                    }
                }
            }
            SyncDirection::Bidirectional => {
                if l == Some("onlyLeft") || l == Some("newer") {
                    if let Some(lp) = &row.left_path {
                        plan.copy_to_right.push(lp.clone());
                    }
                } else if r == Some("onlyRight") || r == Some("newer") {
                    if let Some(rp) = &row.right_path {
                        plan.copy_to_left.push(rp.clone());
                    }
                }
            }
        }
    }
    plan
}

fn entry_match_key(name: &str) -> String {
    #[cfg(any(windows, target_os = "macos"))]
    {
        name.to_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        name.to_string()
    }
}

pub fn normalize_status_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        trimmed.replace('\\', "/").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.replace('\\', "/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    #[test]
    fn detects_only_left_only_right_newer_and_diff_hash() {
        let base = std::env::temp_dir().join(format!("dae-compare-test-{}", std::process::id()));
        let left = base.join("left");
        let right = base.join("right");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();

        fs::write(left.join("only_l.txt"), b"left").unwrap();
        fs::write(right.join("only_r.txt"), b"right").unwrap();

        fs::write(left.join("same.txt"), b"identical").unwrap();
        fs::write(right.join("same.txt"), b"identical").unwrap();

        fs::write(left.join("payload.bin"), b"abcd").unwrap();
        fs::write(right.join("payload.bin"), b"wxyz").unwrap();
        let anchor = SystemTime::now() - Duration::from_secs(60);
        let f_l = fs::OpenOptions::new().write(true).open(left.join("payload.bin")).unwrap();
        let f_r = fs::OpenOptions::new().write(true).open(right.join("payload.bin")).unwrap();
        let _ = f_l.set_modified(anchor);
        let _ = f_r.set_modified(anchor);

        let cancel = Arc::new(AtomicBool::new(false));
        let res = compare_directories(
            left.to_str().unwrap(),
            right.to_str().unwrap(),
            true,
            &cancel,
        )
        .expect("compare");

        assert_eq!(res.counts.only_left, 1);
        assert_eq!(res.counts.only_right, 1);
        assert_eq!(res.counts.diff_hash, 1);
        assert_eq!(res.counts.same, 1);

        let plan = build_sync_plan(&res, SyncDirection::LeftToRight);
        assert_eq!(plan.copy_to_right.len(), 2);

        let _ = fs::remove_dir_all(&base);
    }
}
