//! Qt singleton bridge for saving and switching Named Workspaces.

use dae_core::fs::workspaces::{
    WorkspaceLayout, delete_workspace, get_workspace, list_workspace_summaries, rename_workspace,
    save_workspace,
};
use qtbridge::{QmlElement, qobject};

pub struct WorkspaceStore {
    workspaces_json: String,
    active_workspace_id: String,
    active_workspace_name: String,
    error: String,
}

impl Default for WorkspaceStore {
    fn default() -> Self {
        let mut store = Self {
            workspaces_json: "[]".to_owned(),
            active_workspace_id: String::new(),
            active_workspace_name: String::new(),
            error: String::new(),
        };
        store.refresh_list();
        store
    }
}

impl WorkspaceStore {
    fn refresh_list(&mut self) {
        match list_workspace_summaries() {
            Ok(list) => {
                self.workspaces_json =
                    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned());
                self.error.clear();
            }
            Err(err) => {
                self.error = err.to_string();
            }
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl WorkspaceStore {
    qproperty!("workspacesJson", Member = workspaces_json, Notify = workspaces_json_changed);
    qproperty!("activeWorkspaceId", Member = active_workspace_id, Notify = active_workspace_changed);
    qproperty!("activeWorkspaceName", Member = active_workspace_name, Notify = active_workspace_changed);
    qproperty!("error", Member = error, Notify = error_changed);

    #[qsignal]
    fn workspaces_json_changed(&mut self);
    #[qsignal]
    fn active_workspace_changed(&mut self);
    #[qsignal]
    fn error_changed(&mut self);
    #[qsignal]
    fn workspace_saved(&mut self, id: String, name: String);
    #[qsignal]
    fn workspace_loaded(&mut self, id: String, name: String, layout_json: String);

    #[qslot]
    fn reload(&mut self) {
        self.refresh_list();
        self.workspaces_json_changed();
        self.error_changed();
    }

    #[qslot]
    fn save_workspace(&mut self, id: String, name: String, layout_json: String) {
        let layout: WorkspaceLayout = match serde_json::from_str(&layout_json) {
            Ok(l) => l,
            Err(err) => {
                self.error = format!("Could not save workspace: {err}");
                self.error_changed();
                return;
            }
        };
        let target_id = if id.trim().is_empty() {
            None
        } else {
            Some(id)
        };
        match save_workspace(target_id, name, layout) {
            Ok(saved) => {
                self.active_workspace_id = saved.id.clone();
                self.active_workspace_name = saved.name.clone();
                self.active_workspace_changed();
                self.refresh_list();
                self.workspaces_json_changed();
                self.error_changed();
                self.workspace_saved(saved.id, saved.name);
            }
            Err(err) => {
                self.error = crate::errors::friendly_error(&err.to_string());
                self.error_changed();
            }
        }
    }

    #[qslot]
    fn open_workspace(&mut self, id: String) {
        match get_workspace(&id) {
            Ok(Some(ws)) => {
                let json = serde_json::to_string(&ws.layout).unwrap_or_else(|_| "{}".to_owned());
                self.active_workspace_id = ws.id.clone();
                self.active_workspace_name = ws.name.clone();
                self.active_workspace_changed();
                self.error.clear();
                self.error_changed();
                self.workspace_loaded(ws.id, ws.name, json);
            }
            Ok(None) => {
                self.error = "Workspace not found".to_owned();
                self.error_changed();
            }
            Err(err) => {
                self.error = crate::errors::friendly_error(&err.to_string());
                self.error_changed();
            }
        }
    }

    #[qslot]
    fn rename_workspace(&mut self, id: String, new_name: String) {
        match rename_workspace(&id, &new_name) {
            Ok(true) => {
                if self.active_workspace_id == id {
                    self.active_workspace_name = new_name.trim().to_owned();
                    self.active_workspace_changed();
                }
                self.refresh_list();
                self.workspaces_json_changed();
                self.error_changed();
            }
            Ok(false) => {}
            Err(err) => {
                self.error = crate::errors::friendly_error(&err.to_string());
                self.error_changed();
            }
        }
    }

    #[qslot]
    fn delete_workspace(&mut self, id: String) {
        match delete_workspace(&id) {
            Ok(true) => {
                if self.active_workspace_id == id {
                    self.active_workspace_id.clear();
                    self.active_workspace_name.clear();
                    self.active_workspace_changed();
                }
                self.refresh_list();
                self.workspaces_json_changed();
                self.error_changed();
            }
            Ok(false) => {}
            Err(err) => {
                self.error = crate::errors::friendly_error(&err.to_string());
                self.error_changed();
            }
        }
    }
}

impl QmlElement for WorkspaceStore {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "WorkspaceStore";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
