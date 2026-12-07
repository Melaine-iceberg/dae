//! Named workspace snapshots persisted under `<config>/workspaces.json`.
//!
//! Each workspace stores a multi-tab + optional dual-pane layout (including
//! pinned and locked-root tab metadata), letting users snapshot and switch
//! contexts in one click.

use super::atomic::write_atomic;
use super::error::FileSystemError;
use crate::paths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const WORKSPACES_FILE_NAME: &str = "workspaces.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLayout {
    #[serde(default)]
    pub active_index: usize,
    #[serde(default)]
    pub tabs: Vec<serde_json::Value>,
    #[serde(default)]
    pub split_enabled: bool,
    #[serde(default)]
    pub split_ratio: Option<f64>,
    #[serde(default)]
    pub split_active_index: usize,
    #[serde(default)]
    pub split_tabs: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NamedWorkspace {
    pub id: String,
    pub name: String,
    pub updated_at: u64,
    pub layout: WorkspaceLayout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub updated_at: u64,
    pub tab_count: usize,
    pub split_enabled: bool,
    pub split_tab_count: usize,
    pub locked_count: usize,
}

impl From<&NamedWorkspace> for WorkspaceSummary {
    fn from(ws: &NamedWorkspace) -> Self {
        let count_locked = |tabs: &[serde_json::Value]| -> usize {
            tabs.iter()
                .filter(|t| {
                    t.get("lockedRoot")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.is_empty())
                })
                .count()
        };
        Self {
            id: ws.id.clone(),
            name: ws.name.clone(),
            updated_at: ws.updated_at,
            tab_count: ws.layout.tabs.len(),
            split_enabled: ws.layout.split_enabled,
            split_tab_count: ws.layout.split_tabs.len(),
            locked_count: count_locked(&ws.layout.tabs) + count_locked(&ws.layout.split_tabs),
        }
    }
}

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn next_workspace_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ws-{}-{seq}", now_millis())
}

fn workspaces_path_default() -> Result<PathBuf, FileSystemError> {
    Ok(paths::config_dir()?.join(WORKSPACES_FILE_NAME))
}

pub fn load_all_from(path: &Path) -> Result<Vec<NamedWorkspace>, FileSystemError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            if text.trim().is_empty() {
                return Ok(Vec::new());
            }
            serde_json::from_str(&text)
                .map_err(|e| FileSystemError::Internal(format!("fs.workspaces_parse: {e}")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub fn write_all_to(path: &Path, items: &[NamedWorkspace]) -> Result<(), FileSystemError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| FileSystemError::Internal(e.to_string()))?;
    write_atomic(path, json.as_bytes())
}

pub fn list_workspaces() -> Result<Vec<NamedWorkspace>, FileSystemError> {
    let _guard = store_lock()
        .lock()
        .map_err(|_| FileSystemError::Internal("fs.workspaces_lock_poisoned".into()))?;
    let path = workspaces_path_default()?;
    load_all_from(&path)
}

pub fn list_workspace_summaries() -> Result<Vec<WorkspaceSummary>, FileSystemError> {
    Ok(list_workspaces()?
        .iter()
        .map(WorkspaceSummary::from)
        .collect())
}

pub fn get_workspace(id: &str) -> Result<Option<NamedWorkspace>, FileSystemError> {
    let list = list_workspaces()?;
    Ok(list.into_iter().find(|w| w.id == id))
}

pub fn save_workspace(
    id: Option<String>,
    name: String,
    layout: WorkspaceLayout,
) -> Result<NamedWorkspace, FileSystemError> {
    let clean_name = name.trim().to_owned();
    if clean_name.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "fs.workspace_name_empty".into(),
        ));
    }
    let _guard = store_lock()
        .lock()
        .map_err(|_| FileSystemError::Internal("fs.workspaces_lock_poisoned".into()))?;
    let path = workspaces_path_default()?;
    save_workspace_at(&path, id, clean_name, layout)
}

pub fn save_workspace_at(
    path: &Path,
    id: Option<String>,
    clean_name: String,
    layout: WorkspaceLayout,
) -> Result<NamedWorkspace, FileSystemError> {
    let mut items = load_all_from(path)?;
    let updated_at = now_millis();

    let saved = if let Some(existing_id) = id.filter(|s| !s.is_empty()) {
        if let Some(item) = items.iter_mut().find(|w| w.id == existing_id) {
            item.name = clean_name;
            item.updated_at = updated_at;
            item.layout = layout;
            item.clone()
        } else {
            let ws = NamedWorkspace {
                id: existing_id,
                name: clean_name,
                updated_at,
                layout,
            };
            items.insert(0, ws.clone());
            ws
        }
    } else if let Some(item) = items
        .iter_mut()
        .find(|w| w.name.eq_ignore_ascii_case(&clean_name))
    {
        item.name = clean_name;
        item.updated_at = updated_at;
        item.layout = layout;
        item.clone()
    } else {
        let ws = NamedWorkspace {
            id: next_workspace_id(),
            name: clean_name,
            updated_at,
            layout,
        };
        items.insert(0, ws.clone());
        ws
    };

    write_all_to(path, &items)?;
    Ok(saved)
}

pub fn rename_workspace(id: &str, new_name: &str) -> Result<bool, FileSystemError> {
    let clean = new_name.trim().to_owned();
    if clean.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "fs.workspace_name_empty".into(),
        ));
    }
    let _guard = store_lock()
        .lock()
        .map_err(|_| FileSystemError::Internal("fs.workspaces_lock_poisoned".into()))?;
    let path = workspaces_path_default()?;
    rename_workspace_at(&path, id, &clean)
}

pub fn rename_workspace_at(path: &Path, id: &str, new_name: &str) -> Result<bool, FileSystemError> {
    let mut items = load_all_from(path)?;
    let Some(item) = items.iter_mut().find(|w| w.id == id) else {
        return Ok(false);
    };
    item.name = new_name.to_owned();
    item.updated_at = now_millis();
    write_all_to(path, &items)?;
    Ok(true)
}

pub fn delete_workspace(id: &str) -> Result<bool, FileSystemError> {
    let _guard = store_lock()
        .lock()
        .map_err(|_| FileSystemError::Internal("fs.workspaces_lock_poisoned".into()))?;
    let path = workspaces_path_default()?;
    delete_workspace_at(&path, id)
}

pub fn delete_workspace_at(path: &Path, id: &str) -> Result<bool, FileSystemError> {
    let mut items = load_all_from(path)?;
    let before = items.len();
    items.retain(|w| w.id != id);
    if items.len() == before {
        return Ok(false);
    }
    write_all_to(path, &items)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_summarizes_renames_and_deletes_workspaces() {
        let dir =
            std::env::temp_dir().join(format!("dae-workspaces-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("workspaces.json");

        let layout = WorkspaceLayout {
            active_index: 0,
            tabs: vec![serde_json::json!({
                "surface": "folder",
                "path": "K:/code/dae",
                "pinned": false,
                "lockedRoot": "K:/code/dae",
                "back": [],
                "forward": []
            })],
            split_enabled: true,
            split_ratio: Some(0.5),
            split_active_index: 0,
            split_tabs: vec![serde_json::json!({
                "surface": "folder",
                "path": "K:/docs",
                "pinned": false,
                "lockedRoot": "",
                "back": [],
                "forward": []
            })],
        };

        let saved = save_workspace_at(&file, None, "Dev Setup".into(), layout).unwrap();
        let summary = WorkspaceSummary::from(&saved);
        assert_eq!(summary.tab_count, 1);
        assert_eq!(summary.split_tab_count, 1);
        assert!(summary.split_enabled);
        assert_eq!(summary.locked_count, 1);

        assert!(rename_workspace_at(&file, &saved.id, "Frontend Dev").unwrap());
        let list = load_all_from(&file).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Frontend Dev");

        assert!(delete_workspace_at(&file, &saved.id).unwrap());
        assert!(load_all_from(&file).unwrap().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
