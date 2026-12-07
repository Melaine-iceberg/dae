//! Temporary File Shelf / Staging Basket (`暂存篮`) persistence and metadata resolution.

use super::error::FileSystemError;
use super::frecency::path_key;
use super::types::display_name_from_path;
use crate::fs::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const SHELF_FILE_NAME: &str = "shelf.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ShelfEntry {
    pub path: String,
    pub name: String,
    pub parent: String,
    pub is_dir: bool,
    pub size: u64,
    pub exists: bool,
}

fn shelf_file_path() -> Result<PathBuf, FileSystemError> {
    Ok(crate::paths::config_dir()?.join(SHELF_FILE_NAME))
}

/// Reads persisted local paths from `shelf.json`. Missing or unreadable files
/// gracefully return an empty list.
pub fn load_paths() -> Vec<String> {
    let Ok(file) = shelf_file_path() else {
        return Vec::new();
    };
    let Ok(contents) = fs::read_to_string(&file) else {
        return Vec::new();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

/// Persists `paths` atomically into `shelf.json`.
pub fn save_paths(paths: &[String]) -> Result<(), FileSystemError> {
    let file = shelf_file_path()?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let contents = serde_json::to_string_pretty(paths)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(&file, contents.as_bytes())
}

/// Merges new local paths into `existing`, preserving order and deduplicating
/// case-insensitively on Windows. Returns `true` if any item was added.
pub fn merge_paths(existing: &mut Vec<String>, incoming: &[String]) -> bool {
    let mut changed = false;
    for raw in incoming {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !super::vfs::is_local_path(trimmed) {
            continue;
        }
        if !Path::new(trimmed).exists() {
            continue;
        }
        let key = path_key(trimmed);
        if existing.iter().any(|item| path_key(item) == key) {
            continue;
        }
        existing.push(trimmed.to_owned());
        changed = true;
    }
    changed
}

/// Resolves live metadata for each path on the shelf. Missing files stay labeled
/// as missing until removed or refreshed rather than disappearing silently.
pub fn resolve_entries(paths: &[String]) -> Vec<ShelfEntry> {
    paths
        .iter()
        .map(|path| {
            let p = Path::new(path);
            let name = display_name_from_path(path);
            let parent = p
                .parent()
                .and_then(|parent| parent.file_name().or_else(|| Some(parent.as_os_str())))
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            match fs::symlink_metadata(p) {
                Ok(meta) => ShelfEntry {
                    path: path.clone(),
                    name,
                    parent,
                    is_dir: meta.is_dir(),
                    size: if meta.is_file() { meta.len() } else { 0 },
                    exists: true,
                },
                Err(_) => ShelfEntry {
                    path: path.clone(),
                    name,
                    parent,
                    is_dir: false,
                    size: 0,
                    exists: false,
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_deduplicates_and_filters_missing() {
        let dir = std::env::temp_dir().join(format!("dae-shelf-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("doc.txt");
        fs::write(&file, b"hello").unwrap();

        let p = file.to_string_lossy().into_owned();
        let missing = dir.join("missing.txt").to_string_lossy().into_owned();

        let mut list = Vec::new();
        assert!(merge_paths(&mut list, &[p.clone(), missing]));
        assert_eq!(list.len(), 1);
        assert!(!merge_paths(&mut list, &[p.clone()]));
        assert_eq!(list.len(), 1);

        let resolved = resolve_entries(&list);
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].exists);
        assert_eq!(resolved[0].size, 5);
        assert_eq!(resolved[0].name, "doc.txt");

        let _ = fs::remove_dir_all(&dir);
    }
}
