//! Qt singleton exposing the persistent temporary file shelf (`暂存篮`) to QML.

use dae_core::fs::shelf;
use qtbridge::{QmlElement, qobject};
use std::collections::HashSet;

use crate::format;
use crate::model::category_of;

pub struct ShelfStore {
    paths: Vec<String>,
    items_json: String,
    count: i32,
    panel_open: bool,
    summary_text: String,
}

impl Default for ShelfStore {
    fn default() -> Self {
        let paths = shelf::load_paths();
        let mut store = Self {
            paths,
            items_json: "[]".to_owned(),
            count: 0,
            panel_open: false,
            summary_text: String::new(),
        };
        store.rebuild(false);
        store.panel_open = !store.paths.is_empty();
        store
    }
}

impl ShelfStore {
    fn rebuild(&mut self, persist: bool) {
        let entries = shelf::resolve_entries(&self.paths);
        let total_files_bytes: u64 = entries
            .iter()
            .filter(|e| e.exists && !e.is_dir)
            .map(|e| e.size)
            .sum();

        let serialized: Vec<serde_json::Value> = entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "path": entry.path,
                    "name": entry.name,
                    "parent": entry.parent,
                    "isDir": entry.is_dir,
                    "size": entry.size,
                    "sizeText": if entry.is_dir { String::new() } else { format::size(entry.size) },
                    "category": category_of(
                        if entry.is_dir { dae_core::types::EntryKind::Directory } else { dae_core::types::EntryKind::File },
                        &entry.name,
                    ),
                    "exists": entry.exists,
                })
            })
            .collect();

        let next_json = serde_json::to_string(&serialized).unwrap_or_else(|_| "[]".to_owned());
        let next_count = entries.len() as i32;
        let next_summary = if next_count == 0 {
            String::new()
        } else if total_files_bytes > 0 {
            format!("{} · {}", next_count, format::size(total_files_bytes))
        } else {
            format!("{next_count}")
        };

        if self.items_json != next_json {
            self.items_json = next_json;
            self.items_json_changed();
        }
        if self.count != next_count {
            self.count = next_count;
            self.count_changed();
        }
        if self.summary_text != next_summary {
            self.summary_text = next_summary;
            self.summary_text_changed();
        }
        if persist {
            let _ = shelf::save_paths(&self.paths);
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl ShelfStore {
    qproperty!("itemsJson", Member = items_json, Notify = items_json_changed);
    qproperty!("count", Member = count, Notify = count_changed);
    qproperty!("panelOpen", Member = panel_open, Notify = panel_open_changed);
    qproperty!("summaryText", Member = summary_text, Notify = summary_text_changed);

    #[qsignal]
    fn items_json_changed(&mut self);
    #[qsignal]
    fn count_changed(&mut self);
    #[qsignal]
    fn panel_open_changed(&mut self);
    #[qsignal]
    fn summary_text_changed(&mut self);

    #[qslot]
    fn set_panel_open(&mut self, open: bool) {
        if self.panel_open == open {
            return;
        }
        self.panel_open = open;
        self.panel_open_changed();
    }

    #[qslot]
    fn toggle_panel(&mut self) {
        let next = !self.panel_open;
        self.set_panel_open(next);
    }

    #[qslot]
    fn add_paths(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let changed = shelf::merge_paths(&mut self.paths, &paths);
        if changed {
            self.rebuild(true);
            if !self.panel_open {
                self.set_panel_open(true);
            }
        }
    }

    #[qslot]
    fn remove_at(&mut self, index: i32) {
        let Ok(idx) = usize::try_from(index) else {
            return;
        };
        if idx >= self.paths.len() {
            return;
        }
        self.paths.remove(idx);
        self.rebuild(true);
    }

    #[qslot]
    fn remove_paths(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let drop_set: HashSet<String> = paths
            .iter()
            .map(|p| {
                #[cfg(windows)]
                {
                    p.replace('/', "\\").to_lowercase()
                }
                #[cfg(not(windows))]
                {
                    p.clone()
                }
            })
            .collect();
        let before = self.paths.len();
        self.paths.retain(|item| {
            #[cfg(windows)]
            let key = item.replace('/', "\\").to_lowercase();
            #[cfg(not(windows))]
            let key = item.clone();
            !drop_set.contains(&key)
        });
        if self.paths.len() != before {
            self.rebuild(true);
        }
    }

    #[qslot]
    fn clear(&mut self) {
        if self.paths.is_empty() {
            return;
        }
        self.paths.clear();
        self.rebuild(true);
    }

    #[qslot]
    fn refresh(&mut self) {
        let before = self.paths.len();
        self.paths.retain(|path| std::path::Path::new(path).exists());
        self.rebuild(self.paths.len() != before);
    }

    #[qslot]
    fn all_paths(&self) -> Vec<String> {
        self.paths
            .iter()
            .filter(|path| std::path::Path::new(path).exists())
            .cloned()
            .collect()
    }
}

impl QmlElement for ShelfStore {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "ShelfStore";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
