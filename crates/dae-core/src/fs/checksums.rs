//! Batch `.sha256` / `.md5` / `.sha1` manifest generation and verification,
//! compatible with standard GNU (`sha256sum`, `md5sum`) and BSD tag formats.

use super::atomic::write_atomic;
use super::error::FileSystemError;
use super::flatten::relative_display_path;
use super::hashing::hash_file;
use super::types::canonical_path;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksumAlgorithm {
    Sha256,
    Md5,
    Sha1,
}

impl ChecksumAlgorithm {
    pub fn from_str_or_path(algo: &str, path: Option<&Path>) -> Self {
        match algo.trim().to_ascii_lowercase().as_str() {
            "md5" => Self::Md5,
            "sha1" | "sha-1" => Self::Sha1,
            "sha256" | "sha-256" => Self::Sha256,
            _ => match path
                .and_then(|p| p.extension())
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref()
            {
                Some("md5") => Self::Md5,
                Some("sha1") => Self::Sha1,
                _ => Self::Sha256,
            },
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
        }
    }
}

pub fn is_checksum_manifest_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "sha256" | "md5" | "sha1"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VerifyStatus {
    Matched,
    Mismatch,
    Missing,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecksumVerifyRow {
    pub file: String,
    pub path: String,
    pub algorithm: String,
    pub expected: String,
    pub actual: String,
    pub status: VerifyStatus,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecksumVerifyResult {
    pub manifest_path: String,
    pub algorithm: String,
    pub total: usize,
    pub matched: usize,
    pub mismatch: usize,
    pub missing: usize,
    pub error: usize,
    pub cancelled: bool,
    pub rows: Vec<ChecksumVerifyRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub expected_hex: String,
    pub relative_path: String,
    pub algorithm: ChecksumAlgorithm,
}

/// Parses GNU (`<hex> *<path>` / `<hex>  <path>`) or BSD (`SHA256 (<path>) = <hex>`) lines.
pub fn parse_manifest_contents(contents: &str, default_algo: ChecksumAlgorithm) -> Vec<ManifestEntry> {
    let mut entries = Vec::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(entry) = parse_bsd_line(line).or_else(|| parse_gnu_line(line, default_algo)) {
            entries.push(entry);
        }
    }
    entries
}

fn algo_for_hex_len(len: usize, fallback: ChecksumAlgorithm) -> Option<ChecksumAlgorithm> {
    match len {
        32 => Some(ChecksumAlgorithm::Md5),
        40 => Some(ChecksumAlgorithm::Sha1),
        64 => Some(ChecksumAlgorithm::Sha256),
        _ => {
            let _ = fallback;
            None
        }
    }
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_bsd_line(line: &str) -> Option<ManifestEntry> {
    let (prefix, rest) = line.split_once('(')?;
    let algo = ChecksumAlgorithm::from_str_or_path(prefix.trim(), None);
    let (file_part, hash_part) = rest.rsplit_once(") = ")?;
    let hex = hash_part.trim().to_ascii_lowercase();
    if !is_hex(&hex) {
        return None;
    }
    let resolved_algo = algo_for_hex_len(hex.len(), algo).unwrap_or(algo);
    Some(ManifestEntry {
        expected_hex: hex,
        relative_path: file_part.trim().to_owned(),
        algorithm: resolved_algo,
    })
}

fn parse_gnu_line(line: &str, default_algo: ChecksumAlgorithm) -> Option<ManifestEntry> {
    let sep = line.find(|c: char| c.is_ascii_whitespace())?;
    let (hex_raw, rest) = line.split_at(sep);
    if !is_hex(hex_raw) {
        return None;
    }
    let algo = algo_for_hex_len(hex_raw.len(), default_algo)?;
    let mut path_part = rest.trim_start();
    if let Some(stripped) = path_part.strip_prefix('*') {
        path_part = stripped;
    }
    if path_part.is_empty() {
        return None;
    }
    Some(ManifestEntry {
        expected_hex: hex_raw.to_ascii_lowercase(),
        relative_path: path_part.to_owned(),
        algorithm: algo,
    })
}

fn collect_target_files(paths: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut dirs_visited: HashSet<PathBuf> = HashSet::new();

    for raw in paths {
        let p = PathBuf::from(raw);
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_file() {
            if seen.insert(p.clone()) {
                out.push(p);
            }
            continue;
        }
        if meta.is_dir() {
            let mut queue = VecDeque::new();
            if let Ok(c) = fs::canonicalize(&p)
                && dirs_visited.insert(c)
            {
                queue.push_back(p);
            }
            while let Some(dir) = queue.pop_front() {
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_symlink() {
                        continue;
                    }
                    let child = entry.path();
                    if ft.is_dir() {
                        if let Ok(c) = fs::canonicalize(&child)
                            && dirs_visited.insert(c)
                        {
                            queue.push_back(child);
                        }
                    } else if ft.is_file() && seen.insert(child.clone()) {
                        out.push(child);
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// Generates a GNU checksum manifest at `output_path` covering all selected
/// files (and files inside selected folders). Returns number of entries written.
pub fn generate_manifest(
    targets: &[String],
    algo: ChecksumAlgorithm,
    output_path: &Path,
    cancelled: &AtomicBool,
    on_progress: impl Fn(usize, usize) + Sync,
) -> Result<usize, FileSystemError> {
    let base_dir = output_path.parent().ok_or_else(|| {
        FileSystemError::InvalidInput("输出路径缺少父目录".to_owned())
    })?;
    let base_canon = canonical_path(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
    let base_str = super::types::path_to_string(&base_canon);

    let files = collect_target_files(targets);
    if files.is_empty() {
        return Err(FileSystemError::InvalidInput("所选项目中没有可计算的本地文件".to_owned()));
    }

    let total = files.len();
    let done = AtomicUsize::new(0);
    let results: Vec<Result<(String, String), FileSystemError>> = files
        .par_iter()
        .map(|file| {
            let digests = hash_file(file, cancelled, &mut |_, _| {})
                .map_err(FileSystemError::from)?
                .ok_or_else(|| FileSystemError::Internal("已取消".to_owned()))?;
            let hex = match algo {
                ChecksumAlgorithm::Sha256 => digests.sha256,
                ChecksumAlgorithm::Md5 => digests.md5,
                ChecksumAlgorithm::Sha1 => digests.sha1,
            };
            let full_str = file.to_string_lossy().into_owned();
            let leaf = file
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = relative_display_path(&base_str, &full_str, &leaf);
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            on_progress(n, total);
            Ok((hex, rel))
        })
        .collect();

    if cancelled.load(Ordering::Acquire) {
        return Err(FileSystemError::Internal("校验和生成已取消".to_owned()));
    }

    let mut content = String::new();
    let mut written = 0usize;
    for item in results {
        let (hex, rel) = item?;
        content.push_str(&format!("{hex} *{rel}\n"));
        written += 1;
    }

    write_atomic(output_path, content.as_bytes())?;
    Ok(written)
}

/// Resolves `rel` inside `base_dir` safely, rejecting parent escapes (`..`).
fn safe_resolve_relative(base_dir: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    let cleaned = rel.replace('\\', "/");
    let rel_path = Path::new(&cleaned);
    if rel_path.is_absolute() {
        return Err("校验清单包含绝对路径");
    }
    for component in rel_path.components() {
        if matches!(component, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err("校验清单路径不允许跨越上级目录");
        }
    }
    Ok(base_dir.join(rel_path))
}

/// Verifies every entry declared in `manifest_path` in parallel.
pub fn verify_manifest(
    manifest_path: &Path,
    cancelled: &AtomicBool,
    on_progress: impl Fn(usize, usize) + Sync,
) -> Result<ChecksumVerifyResult, FileSystemError> {
    let contents = fs::read_to_string(manifest_path)?;
    let default_algo = ChecksumAlgorithm::from_str_or_path("", Some(manifest_path));
    let entries = parse_manifest_contents(&contents, default_algo);
    if entries.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "校验清单中未识别到有效哈希记录".to_owned(),
        ));
    }

    let base_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let total = entries.len();
    let done = AtomicUsize::new(0);

    let rows: Vec<ChecksumVerifyRow> = entries
        .par_iter()
        .map(|entry| {
            let algo_label = entry.algorithm.label().to_owned();
            let resolved = match safe_resolve_relative(base_dir, &entry.relative_path) {
                Ok(p) => p,
                Err(msg) => {
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(n, total);
                    return ChecksumVerifyRow {
                        file: entry.relative_path.clone(),
                        path: String::new(),
                        algorithm: algo_label,
                        expected: entry.expected_hex.clone(),
                        actual: String::new(),
                        status: VerifyStatus::Error,
                        error: msg.to_owned(),
                    };
                }
            };
            let path_str = resolved.to_string_lossy().into_owned();
            if !resolved.is_file() {
                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                on_progress(n, total);
                return ChecksumVerifyRow {
                    file: entry.relative_path.clone(),
                    path: path_str,
                    algorithm: algo_label,
                    expected: entry.expected_hex.clone(),
                    actual: String::new(),
                    status: VerifyStatus::Missing,
                    error: "文件不存在".to_owned(),
                };
            }

            let row = match hash_file(&resolved, cancelled, &mut |_, _| {}) {
                Ok(Some(digests)) => {
                    let actual = match entry.algorithm {
                        ChecksumAlgorithm::Sha256 => digests.sha256,
                        ChecksumAlgorithm::Md5 => digests.md5,
                        ChecksumAlgorithm::Sha1 => digests.sha1,
                    };
                    let status = if actual.eq_ignore_ascii_case(&entry.expected_hex) {
                        VerifyStatus::Matched
                    } else {
                        VerifyStatus::Mismatch
                    };
                    ChecksumVerifyRow {
                        file: entry.relative_path.clone(),
                        path: path_str,
                        algorithm: algo_label,
                        expected: entry.expected_hex.clone(),
                        actual,
                        status,
                        error: String::new(),
                    }
                }
                Ok(None) => ChecksumVerifyRow {
                    file: entry.relative_path.clone(),
                    path: path_str,
                    algorithm: algo_label,
                    expected: entry.expected_hex.clone(),
                    actual: String::new(),
                    status: VerifyStatus::Error,
                    error: "已取消".to_owned(),
                },
                Err(err) => ChecksumVerifyRow {
                    file: entry.relative_path.clone(),
                    path: path_str,
                    algorithm: algo_label,
                    expected: entry.expected_hex.clone(),
                    actual: String::new(),
                    status: VerifyStatus::Error,
                    error: err.to_string(),
                },
            };
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            on_progress(n, total);
            row
        })
        .collect();

    let mut matched = 0usize;
    let mut mismatch = 0usize;
    let mut missing = 0usize;
    let mut error = 0usize;
    for r in &rows {
        match r.status {
            VerifyStatus::Matched => matched += 1,
            VerifyStatus::Mismatch => mismatch += 1,
            VerifyStatus::Missing => missing += 1,
            VerifyStatus::Error => error += 1,
        }
    }

    Ok(ChecksumVerifyResult {
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        algorithm: entries[0].algorithm.label().to_owned(),
        total,
        matched,
        mismatch,
        missing,
        error,
        cancelled: cancelled.load(Ordering::Acquire),
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_verifies_sha256_and_md5_manifests() {
        let dir = std::env::temp_dir().join(format!("dae-checksum-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        let f1 = dir.join("alpha.txt");
        let f2 = dir.join("sub/beta.txt");
        fs::write(&f1, b"hello sha256").unwrap();
        fs::write(&f2, b"nested payload").unwrap();

        let manifest = dir.join("checksums.sha256");
        let cancel = AtomicBool::new(false);
        let written = generate_manifest(
            &[
                f1.to_string_lossy().into_owned(),
                dir.join("sub").to_string_lossy().into_owned(),
            ],
            ChecksumAlgorithm::Sha256,
            &manifest,
            &cancel,
            |_, _| {},
        )
        .expect("generate sha256");
        assert_eq!(written, 2);

        let verify_ok = verify_manifest(&manifest, &cancel, |_, _| {}).expect("verify ok");
        assert_eq!(verify_ok.matched, 2);
        assert_eq!(verify_ok.mismatch, 0);
        assert_eq!(verify_ok.missing, 0);

        // Corrupt beta.txt and delete alpha.txt -> 1 mismatch, 1 missing.
        fs::write(&f2, b"tampered").unwrap();
        fs::remove_file(&f1).unwrap();
        let verify_bad = verify_manifest(&manifest, &cancel, |_, _| {}).expect("verify mixed");
        assert_eq!(verify_bad.matched, 0);
        assert_eq!(verify_bad.mismatch, 1);
        assert_eq!(verify_bad.missing, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_bsd_and_gnu_formats() {
        let txt = "\
# comment
d41d8cd98f00b204e9800998ecf8427e *empty.bin
SHA256 (nested/file.txt) = e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
";
        let entries = parse_manifest_contents(txt, ChecksumAlgorithm::Sha256);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].algorithm, ChecksumAlgorithm::Md5);
        assert_eq!(entries[0].relative_path, "empty.bin");
        assert_eq!(entries[1].algorithm, ChecksumAlgorithm::Sha256);
        assert_eq!(entries[1].relative_path, "nested/file.txt");
    }
}
