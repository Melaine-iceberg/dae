//! Directory frecency tracking (frequency + recency decay, zoxide-style) for
//! fast Command Palette jumping.

use super::error::FileSystemError;
use super::recents::now_millis;
use super::types::display_name_from_path;
use crate::fs::atomic::write_atomic;
use crate::pinyin;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const FRECENCY_FILE_NAME: &str = "directory-frecency.json";
const MAX_FRECENCY_ENTRIES: usize = 400;
const AGING_THRESHOLD: f64 = 10_000.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrecencyRecord {
    pub path: String,
    pub name: String,
    pub visits: f64,
    pub last_accessed: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrecencyEntry {
    pub path: String,
    pub name: String,
    pub visits: f64,
    pub last_accessed: u64,
    pub score: f64,
    pub keywords: String,
}

#[derive(Default)]
struct FrecencyStore {
    loaded: bool,
    records: Vec<FrecencyRecord>,
}

#[derive(Default)]
pub struct FrecencyState {
    store: Mutex<FrecencyStore>,
}

impl FrecencyState {
    fn loaded(
        &self,
        path: &Path,
    ) -> Result<std::sync::MutexGuard<'_, FrecencyStore>, FileSystemError> {
        let mut store = self
            .store
            .lock()
            .map_err(|_| FileSystemError::Internal("fs.frecency_lock_poisoned".into()))?;
        if !store.loaded {
            store.records = read_records(path)?;
            store.loaded = true;
        }
        Ok(store)
    }

    fn edit<T>(
        &self,
        path: &Path,
        edit: impl FnOnce(&mut Vec<FrecencyRecord>) -> T,
    ) -> Result<T, FileSystemError> {
        let mut store = self.loaded(path)?;
        let result = edit(&mut store.records);
        write_records(path, &store.records)?;
        Ok(result)
    }
}

fn state() -> &'static FrecencyState {
    static STATE: OnceLock<FrecencyState> = OnceLock::new();
    STATE.get_or_init(FrecencyState::default)
}

fn frecency_path() -> Result<PathBuf, FileSystemError> {
    Ok(crate::paths::config_dir()?.join(FRECENCY_FILE_NAME))
}

/// Canonicalizes a directory path into a comparison key without stripping
/// filesystem roots (`C:\`, `/`).
pub(crate) fn path_key(path: &str) -> String {
    let trimmed = path.trim();
    let keep_trailing = trimmed == "/"
        || (trimmed.len() == 3
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'));
    let normalized = if keep_trailing {
        trimmed.to_owned()
    } else {
        trimmed.trim_end_matches(['/', '\\']).to_owned()
    };
    #[cfg(windows)]
    {
        normalized.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

/// Computes zoxide-style decayed frecency score for a record at `now_ms`.
pub fn frecency_score(visits: f64, last_accessed_ms: u64, now_ms: u64) -> f64 {
    let age_secs = now_ms.saturating_sub(last_accessed_ms) / 1000;
    let multiplier = if age_secs <= 3_600 {
        4.0
    } else if age_secs <= 86_400 {
        2.0
    } else if age_secs <= 604_800 {
        0.5
    } else {
        0.25
    };
    visits.max(0.1) * multiplier
}

pub(crate) fn apply_visit(
    records: &mut Vec<FrecencyRecord>,
    path: String,
    now_ms: u64,
    cap: usize,
) {
    let key = path_key(&path);
    if key.is_empty() {
        return;
    }
    let name = display_name_from_path(&path);
    if let Some(existing) = records.iter_mut().find(|item| path_key(&item.path) == key) {
        existing.path = path;
        existing.name = name;
        existing.visits += 1.0;
        existing.last_accessed = now_ms;
    } else {
        records.push(FrecencyRecord {
            path,
            name,
            visits: 1.0,
            last_accessed: now_ms,
        });
    }

    let total_visits: f64 = records.iter().map(|r| r.visits).sum();
    if total_visits > AGING_THRESHOLD {
        for record in records.iter_mut() {
            record.visits *= 0.9;
        }
        records.retain(|record| record.visits >= 0.5);
    }

    if records.len() > cap {
        records.sort_by(|a, b| {
            frecency_score(b.visits, b.last_accessed, now_ms)
                .total_cmp(&frecency_score(a.visits, a.last_accessed, now_ms))
        });
        records.truncate(cap);
    }
}

/// Records a directory visit into the frecency store synchronously.
pub(super) fn record_directory_visit_sync(path: &str) -> Result<(), FileSystemError> {
    if path.trim().is_empty() {
        return Ok(());
    }
    let store_path = frecency_path()?;
    let path_owned = path.to_owned();
    let now = now_millis();
    state().edit(&store_path, |records| {
        apply_visit(records, path_owned, now, MAX_FRECENCY_ENTRIES);
    })
}

/// Removes `path` from the frecency store synchronously.
pub(super) fn remove_directory_sync(path: &str) -> Result<(), FileSystemError> {
    let key = path_key(path);
    if key.is_empty() {
        return Ok(());
    }
    let store_path = frecency_path()?;
    state().edit(&store_path, |records| {
        records.retain(|record| path_key(&record.path) != key);
    })
}

/// Clears all directory frecency history.
pub(super) fn clear_sync() -> Result<(), FileSystemError> {
    let store_path = frecency_path()?;
    state().edit(&store_path, |records| records.clear())
}

/// Lists tracked directories sorted by decaying frecency score, highest first.
pub fn ranked_directories(limit: usize) -> Result<Vec<FrecencyEntry>, FileSystemError> {
    let store_path = frecency_path()?;
    let now = now_millis();
    let mut snapshot = {
        let store = state().loaded(&store_path)?;
        store.records.clone()
    };

    // Bootstrap empty frecency from existing recent directory history on upgrade.
    if snapshot.is_empty()
        && let Ok(recents) = super::recents::list_recents()
    {
        for recent in recents
            .into_iter()
            .filter(|r| r.kind == super::types::EntryKind::Directory)
        {
            apply_visit(
                &mut snapshot,
                recent.path,
                recent.accessed_at,
                MAX_FRECENCY_ENTRIES,
            );
        }
    }

    let mut ranked: Vec<FrecencyEntry> = snapshot
        .into_iter()
        .map(|record| {
            let score = frecency_score(record.visits, record.last_accessed, now);
            let keywords = pinyin::search_keywords(&record.name);
            FrecencyEntry {
                path: record.path,
                name: record.name,
                visits: record.visits,
                last_accessed: record.last_accessed,
                score,
                keywords,
            }
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.last_accessed.cmp(&a.last_accessed))
    });
    if limit > 0 && ranked.len() > limit {
        ranked.truncate(limit);
    }
    Ok(ranked)
}

fn read_records(path: &Path) -> Result<Vec<FrecencyRecord>, FileSystemError> {
    match fs::read_to_string(path) {
        Ok(contents) => serde_json::from_str(&contents)
            .map_err(|error| FileSystemError::Internal(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn write_records(path: &Path, records: &[FrecencyRecord]) -> Result<(), FileSystemError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let contents = serde_json::to_string_pretty(records)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(path, contents.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frecency_weights_recency_and_visit_frequency() {
        let now = 1_000_000_000u64;
        // Visited twice 10 minutes ago (within 1h -> *4) vs 10 times 10 days ago (*0.25).
        let recent_frequent = frecency_score(2.0, now - 10 * 60 * 1000, now);
        let stale_heavy = frecency_score(10.0, now - 10 * 86_400 * 1000, now);
        assert!(recent_frequent > stale_heavy);

        // Two equally recent directories rank by visit count.
        let ten_visits = frecency_score(10.0, now - 60_000, now);
        let one_visit = frecency_score(1.0, now - 60_000, now);
        assert!(ten_visits > one_visit);
    }

    #[test]
    fn apply_visit_increments_and_caps_by_score() {
        let now = 1_700_000_000_000u64;
        let mut records = Vec::new();
        apply_visit(&mut records, "K:/alpha".into(), now - 7_200_000, 2);
        apply_visit(&mut records, "K:/beta".into(), now - 10_000, 2);
        apply_visit(&mut records, "K:/beta".into(), now, 2);
        apply_visit(&mut records, "K:/gamma".into(), now, 2);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].path, "K:/beta");
        assert!((records[0].visits - 2.0).abs() < f64::EPSILON);
    }
}
