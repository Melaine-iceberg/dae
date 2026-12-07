//! Parallel 3-stage duplicate file finder and safe hard-link deduplicator.
//!
//! Stages:
//! 1. Walk directory tree and bucket regular files by exact byte length
//!    (skipping unique lengths and already-hardlinked identical inodes).
//! 2. Compute a fast head+tail 64 KiB SHA-256 partial fingerprint in parallel
//!    (for files <= 128 KiB this hashes the entire file in one pass).
//! 3. Verify remaining candidates with full-file SHA-256 reusing `fs::hashing`.

use super::error::FileSystemError;
use super::flatten::relative_display_path;
use super::hashing::{hash_file, lowercase_hex};
use super::local::modified_at_millis;
use super::types::canonical_path;
use rayon::prelude::*;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

const QUICK_WINDOW_BYTES: u64 = 64 * 1024;
const SMALL_FULL_THRESHOLD: u64 = QUICK_WINDOW_BYTES * 2;

#[derive(Debug, Clone)]
pub struct DuplicateScanOptions {
    pub root: PathBuf,
    pub include_subdirs: bool,
    pub include_hidden: bool,
    pub min_size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScanProgress {
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateItem {
    pub path: String,
    pub name: String,
    pub relative: String,
    pub modified_ms: u64,
    pub depth: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub hash: String,
    pub size: u64,
    pub wasted_bytes: u64,
    pub items: Vec<DuplicateItem>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScanResult {
    pub root: String,
    pub cancelled: bool,
    pub scanned_files: usize,
    pub group_count: usize,
    pub duplicate_file_count: usize,
    pub wasted_bytes: u64,
    pub groups: Vec<DuplicateGroup>,
}

#[derive(Clone)]
struct CandidateFile {
    path: PathBuf,
    path_str: String,
    name: String,
    relative: String,
    size: u64,
    modified_ms: u64,
    depth: usize,
}

/// Platform physical file identity so files that already share the same hard
/// link (`nlink > 1` on the same inode / file index) are not falsely reported
/// as wasting duplicate space.
#[derive(Hash, PartialEq, Eq)]
enum FileId {
    #[cfg(unix)]
    Unix(u64, u64),
    #[cfg(windows)]
    Windows(u32, u64),
}

fn file_identity(path: &Path) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).ok()?;
        if meta.nlink() <= 1 {
            return None;
        }
        Some(FileId::Unix(meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let file = File::open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).ok()?;
        }
        if info.nNumberOfLinks <= 1 {
            return None;
        }
        let idx = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Some(FileId::Windows(info.dwVolumeSerialNumber, idx))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

fn is_hidden_entry(metadata: &fs::Metadata, name: &str) -> bool {
    super::local::entry_state_flags(metadata, name).0
}

fn collect_candidates(
    options: &DuplicateScanOptions,
    root_canonical: &Path,
    base_display: &str,
    cancelled: &AtomicBool,
    on_progress: &dyn Fn(DuplicateScanProgress),
) -> (usize, HashMap<u64, Vec<CandidateFile>>) {
    let mut by_size: HashMap<u64, Vec<CandidateFile>> = HashMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    visited_dirs.insert(root_canonical.to_path_buf());
    queue.push_back((root_canonical.to_path_buf(), 0));

    let mut total_seen = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry_res in read_dir {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !options.include_hidden && is_hidden_entry(&meta, &name) {
                continue;
            }
            if ft.is_dir() {
                if options.include_subdirs
                    && let Ok(canon) = fs::canonicalize(&path)
                    && visited_dirs.insert(canon)
                {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let size = meta.len();
            total_seen += 1;
            if total_seen % 512 == 0 {
                on_progress(DuplicateScanProgress {
                    phase: "walking",
                    done: total_seen,
                    total: 0,
                });
            }
            if size < options.min_size {
                continue;
            }
            let path_str = path.to_string_lossy().into_owned();
            let relative = relative_display_path(base_display, &path_str, &name);
            let modified_ms = modified_at_millis(&meta).unwrap_or(0);
            by_size.entry(size).or_default().push(CandidateFile {
                path,
                path_str,
                name,
                relative,
                size,
                modified_ms,
                depth,
            });
        }
    }

    on_progress(DuplicateScanProgress {
        phase: "walking",
        done: total_seen,
        total: total_seen,
    });
    (total_seen, by_size)
}

/// Computes `(hash_hex, is_already_complete_sha256)`.
/// For files up to 128 KiB, reads the full content and computes the real
/// SHA-256 digest in Stage 2, skipping Stage 3 completely.
fn quick_fingerprint(path: &Path, size: u64, cancelled: &AtomicBool) -> Option<(String, bool)> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let mut file = File::open(path).ok()?;
    if size <= SMALL_FULL_THRESHOLD {
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 32 * 1024];
        loop {
            if cancelled.load(Ordering::Acquire) {
                return None;
            }
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        return Some((lowercase_hex(&hasher.finalize()), true));
    }

    let mut head = vec![0u8; QUICK_WINDOW_BYTES as usize];
    let mut tail = vec![0u8; QUICK_WINDOW_BYTES as usize];
    file.read_exact(&mut head).ok()?;
    file.seek(SeekFrom::End(-(QUICK_WINDOW_BYTES as i64))).ok()?;
    file.read_exact(&mut tail).ok()?;

    let mut hasher = Sha256::new();
    hasher.update(size.to_le_bytes());
    hasher.update(&head);
    hasher.update(&tail);
    Some((lowercase_hex(&hasher.finalize()), false))
}

/// Executes the synchronous 3-phase scan. Invoke on a blocking thread pool.
pub fn find_duplicates(
    options: DuplicateScanOptions,
    cancelled: &AtomicBool,
    on_progress: impl Fn(DuplicateScanProgress) + Sync,
) -> Result<DuplicateScanResult, FileSystemError> {
    let root_canon = canonical_path(&options.root)?;
    if !root_canon.is_dir() {
        return Err(FileSystemError::NotDirectory(
            options.root.to_string_lossy().into_owned(),
        ));
    }
    let root_display = super::types::path_to_string(&root_canon);

    let (scanned_files, by_size) =
        collect_candidates(&options, &root_canon, &root_display, cancelled, &on_progress);

    if cancelled.load(Ordering::Acquire) {
        return Ok(DuplicateScanResult {
            root: root_display,
            cancelled: true,
            scanned_files,
            ..Default::default()
        });
    }

    // Deduplicate hardlinks inside each size group so already-hardlinked
    // copies are never treated as duplicate waste.
    let mut size_candidates: Vec<CandidateFile> = Vec::new();
    for (_size, mut group) in by_size {
        if group.len() < 2 {
            continue;
        }
        let mut seen_inodes: HashSet<FileId> = HashSet::new();
        group.retain(|item| match file_identity(&item.path) {
            Some(id) => seen_inodes.insert(id),
            None => true,
        });
        if group.len() >= 2 {
            size_candidates.extend(group);
        }
    }

    let quick_total = size_candidates.len();
    let quick_done = AtomicUsize::new(0);
    let quick_hits: Vec<Option<(CandidateFile, String, bool)>> = size_candidates
        .into_par_iter()
        .map(|item| {
            let done = quick_done.fetch_add(1, Ordering::Relaxed) + 1;
            if done % 32 == 0 || done == quick_total {
                on_progress(DuplicateScanProgress {
                    phase: "fingerprint",
                    done,
                    total: quick_total,
                });
            }
            let (fp, is_full) = quick_fingerprint(&item.path, item.size, cancelled)?;
            Some((item, fp, is_full))
        })
        .collect();

    if cancelled.load(Ordering::Acquire) {
        return Ok(DuplicateScanResult {
            root: root_display,
            cancelled: true,
            scanned_files,
            ..Default::default()
        });
    }

    let mut by_quick: HashMap<(u64, String), Vec<(CandidateFile, bool)>> = HashMap::new();
    for (item, fp, is_full) in quick_hits.into_iter().flatten() {
        by_quick
            .entry((item.size, fp))
            .or_default()
            .push((item, is_full));
    }

    let mut small_groups: HashMap<(u64, String), Vec<CandidateFile>> = HashMap::new();
    let mut full_needed: Vec<CandidateFile> = Vec::new();
    for ((size, fp), bucket) in by_quick {
        if bucket.len() < 2 {
            continue;
        }
        if bucket.iter().all(|(_, is_full)| *is_full) {
            small_groups.insert(
                (size, fp),
                bucket.into_iter().map(|(c, _)| c).collect(),
            );
        } else {
            full_needed.extend(bucket.into_iter().map(|(c, _)| c));
        }
    }

    let full_total = full_needed.len();
    let full_done = AtomicUsize::new(0);
    let full_hits: Vec<Option<(CandidateFile, String)>> = full_needed
        .into_par_iter()
        .map(|item| {
            let done = full_done.fetch_add(1, Ordering::Relaxed) + 1;
            if done % 8 == 0 || done == full_total {
                on_progress(DuplicateScanProgress {
                    phase: "hashing",
                    done,
                    total: full_total,
                });
            }
            let digests = hash_file(&item.path, cancelled, &mut |_, _| {}).ok()??;
            Some((item, digests.sha256))
        })
        .collect();

    if cancelled.load(Ordering::Acquire) {
        return Ok(DuplicateScanResult {
            root: root_display,
            cancelled: true,
            scanned_files,
            ..Default::default()
        });
    }

    let mut by_full = small_groups;
    for (item, sha256) in full_hits.into_iter().flatten() {
        by_full.entry((item.size, sha256)).or_default().push(item);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut duplicate_file_count = 0usize;
    let mut total_wasted = 0u64;

    for ((size, hash), mut items) in by_full {
        if items.len() < 2 {
            continue;
        }
        items.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.relative.cmp(&b.relative)));
        let dup_copies = (items.len() - 1) as u64;
        let wasted = size.saturating_mul(dup_copies);
        duplicate_file_count += items.len() - 1;
        total_wasted = total_wasted.saturating_add(wasted);
        groups.push(DuplicateGroup {
            hash,
            size,
            wasted_bytes: wasted,
            items: items
                .into_iter()
                .map(|c| DuplicateItem {
                    path: c.path_str,
                    name: c.name,
                    relative: c.relative,
                    modified_ms: c.modified_ms,
                    depth: c.depth,
                })
                .collect(),
        });
    }

    groups.sort_by(|a, b| {
        b.wasted_bytes
            .cmp(&a.wasted_bytes)
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.hash.cmp(&b.hash))
    });

    Ok(DuplicateScanResult {
        root: root_display,
        cancelled: false,
        scanned_files,
        group_count: groups.len(),
        duplicate_file_count,
        wasted_bytes: total_wasted,
        groups,
    })
}

/// Safely replaces duplicate file `target` with a hard link pointing to `keep`
/// on the same filesystem, staging via temporary links so a failure leaves the
/// original file untouched.
pub fn replace_with_hard_link(keep: &Path, target: &Path) -> Result<(), FileSystemError> {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    if !keep.is_file() {
        return Err(FileSystemError::NotFound(keep.to_string_lossy().into_owned()));
    }
    if !target.is_file() {
        return Err(FileSystemError::NotFound(
            target.to_string_lossy().into_owned(),
        ));
    }
    if canonical_path(keep).ok() == canonical_path(target).ok() {
        return Err(FileSystemError::InvalidInput(
            "不能将保留文件与自身替换为硬链接".to_owned(),
        ));
    }
    let parent = target.parent().ok_or_else(|| {
        FileSystemError::InvalidInput("目标文件缺少父目录".to_owned())
    })?;
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let staging = parent.join(format!(".dae-hl-new-{pid}-{id}.tmp"));
    let backup = parent.join(format!(".dae-hl-bak-{pid}-{id}.tmp"));

    if let Err(err) = fs::hard_link(keep, &staging) {
        let _ = fs::remove_file(&staging);
        return Err(FileSystemError::Io(format!(
            "无法创建硬链接（可能跨卷或文件系统不支持）：{err}"
        )));
    }
    if let Err(err) = fs::rename(target, &backup) {
        let _ = fs::remove_file(&staging);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&staging, target) {
        let _ = fs::rename(&backup, target);
        let _ = fs::remove_file(&staging);
        return Err(err.into());
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

/// Replaces checked duplicates within each `{ keep, duplicates }` pair. Returns
/// the count of replaced files and total freed bytes.
pub fn deduplicate_groups_with_hardlinks(
    operations: &[(String, Vec<String>)],
) -> Result<(usize, u64), FileSystemError> {
    let mut linked = 0usize;
    let mut reclaimed = 0u64;
    for (keep, targets) in operations {
        let keep_path = Path::new(keep);
        let size = fs::metadata(keep_path).map(|m| m.len()).unwrap_or(0);
        for target in targets {
            replace_with_hard_link(keep_path, Path::new(target))?;
            linked += 1;
            reclaimed = reclaimed.saturating_add(size);
        }
    }
    Ok((linked, reclaimed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_small_and_large_duplicates_across_all_three_stages() {
        let root = std::env::temp_dir().join(format!("dae-dup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();

        // Small identical pair (<128 KiB -> Stage 2 catches full SHA-256 directly).
        fs::write(root.join("small_a.txt"), b"duplicate small payload").unwrap();
        fs::write(root.join("sub/small_b.txt"), b"duplicate small payload").unwrap();
        fs::write(root.join("unique.txt"), b"unique text").unwrap();

        // Large >128 KiB pair sharing head & tail but differing in the middle
        // MUST NOT be grouped as duplicates after Stage 3!
        let mut mid_diff_1 = vec![0xAAu8; 160 * 1024];
        let mut mid_diff_2 = vec![0xAAu8; 160 * 1024];
        mid_diff_2[80 * 1024] = 0xBB;
        fs::write(root.join("fake1.bin"), &mid_diff_1).unwrap();
        fs::write(root.join("fake2.bin"), &mid_diff_2).unwrap();

        // True large identical pair (>128 KiB).
        mid_diff_1[80 * 1024] = 0xCC;
        fs::write(root.join("large_1.bin"), &mid_diff_1).unwrap();
        fs::write(root.join("sub/large_2.bin"), &mid_diff_1).unwrap();

        let cancel = AtomicBool::new(false);
        let result = find_duplicates(
            DuplicateScanOptions {
                root: root.clone(),
                include_subdirs: true,
                include_hidden: true,
                min_size: 1,
            },
            &cancel,
            |_| {},
        )
        .expect("scan succeeds");

        assert_eq!(result.group_count, 2);
        assert_eq!(result.duplicate_file_count, 2);
        assert_eq!(result.groups[0].size, 160 * 1024);
        assert_eq!(result.groups[1].size, b"duplicate small payload".len() as u64);

        // Hardlink deduplication merges small_b into small_a so a re-scan ignores the pair.
        // Restricted sandbox tokens block CreateHardLinkW with OS error 5; in that case
        // verify staging cleanup left both files untouched.
        match replace_with_hard_link(&root.join("small_a.txt"), &root.join("sub/small_b.txt")) {
            Ok(()) => {
                let after = find_duplicates(
                    DuplicateScanOptions {
                        root: root.clone(),
                        include_subdirs: true,
                        include_hidden: true,
                        min_size: 1,
                    },
                    &cancel,
                    |_| {},
                )
                .expect("rescan succeeds");
                assert_eq!(after.group_count, 1);
                assert_eq!(after.groups[0].size, 160 * 1024);
            }
            Err(FileSystemError::Io(ref msg))
                if msg.contains("os error 5")
                    || msg.contains("拒绝访问")
                    || msg.contains("Access is denied")
                    || msg.contains("Permission denied") =>
            {
                assert_eq!(
                    fs::read(root.join("small_a.txt")).unwrap(),
                    b"duplicate small payload"
                );
                assert_eq!(
                    fs::read(root.join("sub/small_b.txt")).unwrap(),
                    b"duplicate small payload"
                );
            }
            Err(other) => panic!("hardlink replacement failed unexpectedly: {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }
}
