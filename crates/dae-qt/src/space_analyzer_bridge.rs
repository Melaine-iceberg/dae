//! Qt singleton bridge for interactive disk space analysis and squarified treemap layout.

use dae_core::fs::space_analyzer::{SpaceTree, remove_local_entry, scan_directory_tree};
use dae_core::fs::types::display_name_from_path;
use dae_core::fs::vfs;
use qtbridge::{QmlElement, QmlObject, qobject};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct SpaceAnalyzerBridge {
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    tree: Option<SpaceTree>,
    scanning: bool,
    root_path: String,
    focus_path: String,
    focus_id: i32,
    can_go_up: bool,
    files_scanned: i32,
    dirs_scanned: i32,
    bytes_scanned: f64,
    aspect_ratio: f64,
    snapshot_json: String,
    error: String,
}

impl Default for SpaceAnalyzerBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel_flag: None,
            tree: None,
            scanning: false,
            root_path: String::new(),
            focus_path: String::new(),
            focus_id: 0,
            can_go_up: false,
            files_scanned: 0,
            dirs_scanned: 0,
            bytes_scanned: 0.0,
            aspect_ratio: 1.65,
            snapshot_json: "{}".to_owned(),
            error: String::new(),
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl SpaceAnalyzerBridge {
    qproperty!("scanning", Member = scanning, Notify = scanning_changed);
    qproperty!("rootPath", Member = root_path, Notify = root_path_changed);
    qproperty!("focusPath", Member = focus_path, Notify = focus_path_changed);
    qproperty!("focusId", Member = focus_id, Notify = focus_id_changed);
    qproperty!("canGoUp", Member = can_go_up, Notify = can_go_up_changed);
    qproperty!("filesScanned", Member = files_scanned, Notify = files_scanned_changed);
    qproperty!("dirsScanned", Member = dirs_scanned, Notify = dirs_scanned_changed);
    qproperty!("bytesScanned", Member = bytes_scanned, Notify = bytes_scanned_changed);
    qproperty!("snapshotJson", Member = snapshot_json, Notify = snapshot_json_changed);
    qproperty!("error", Member = error, Notify = error_changed);

    #[qsignal]
    fn scanning_changed(&mut self);
    #[qsignal]
    fn root_path_changed(&mut self);
    #[qsignal]
    fn focus_path_changed(&mut self);
    #[qsignal]
    fn focus_id_changed(&mut self);
    #[qsignal]
    fn can_go_up_changed(&mut self);
    #[qsignal]
    fn files_scanned_changed(&mut self);
    #[qsignal]
    fn dirs_scanned_changed(&mut self);
    #[qsignal]
    fn bytes_scanned_changed(&mut self);
    #[qsignal]
    fn snapshot_json_changed(&mut self);
    #[qsignal]
    fn error_changed(&mut self);
    #[qsignal]
    fn entry_removed(&mut self, path: String);

    fn set_progress(&mut self, generation: u64, files: i32, dirs: i32, bytes: f64) {
        if self.generation != generation {
            return;
        }
        if self.files_scanned != files {
            self.files_scanned = files;
            self.files_scanned_changed();
        }
        if self.dirs_scanned != dirs {
            self.dirs_scanned = dirs;
            self.dirs_scanned_changed();
        }
        if (self.bytes_scanned - bytes).abs() > 0.5 {
            self.bytes_scanned = bytes;
            self.bytes_scanned_changed();
        }
    }

    fn apply_snapshot(&mut self, focus_id: usize) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(snap) = tree.snapshot(focus_id, self.aspect_ratio) else {
            return;
        };
        self.focus_id = snap.focus_id as i32;
        self.focus_id_changed();
        self.focus_path = snap.focus_path.clone();
        self.focus_path_changed();
        self.can_go_up = snap.can_go_up;
        self.can_go_up_changed();
        self.bytes_scanned = snap.total_size as f64;
        self.bytes_scanned_changed();
        self.snapshot_json =
            serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned());
        self.snapshot_json_changed();
    }

    fn finish_scan(
        &mut self,
        generation: u64,
        tree: Option<SpaceTree>,
        error: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.scanning = false;
        self.scanning_changed();
        self.error = error;
        self.error_changed();
        if let Some(tree) = tree {
            self.files_scanned = tree.nodes.first().map_or(0, |n| n.file_count as i32);
            self.files_scanned_changed();
            self.dirs_scanned = tree.nodes.first().map_or(0, |n| n.dir_count as i32);
            self.dirs_scanned_changed();
            self.root_path = tree.root_path.clone();
            self.root_path_changed();
            self.tree = Some(tree);
            self.apply_snapshot(0);
        }
    }

    fn finish_remove(&mut self, generation: u64, removed_path: String, error: String) {
        if !error.is_empty() {
            if self.generation == generation {
                self.error = error;
                self.error_changed();
            }
            return;
        }
        if let Some(tree) = &mut self.tree {
            tree.prune_removed_paths(std::slice::from_ref(&removed_path));
        }
        let focus = self.focus_id.max(0) as usize;
        self.apply_snapshot(focus);
        self.entry_removed(removed_path);
    }

    #[qslot]
    fn scan(&mut self, path: String, aspect_ratio: f64) {
        if path.trim().is_empty() || !vfs::is_local_path(&path) {
            self.error = "Space analysis is only available for local folders".to_owned();
            self.error_changed();
            return;
        }
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        if aspect_ratio.is_finite() && aspect_ratio > 0.1 {
            self.aspect_ratio = aspect_ratio;
        }

        self.root_path = path.clone();
        self.root_path_changed();
        self.focus_path = path.clone();
        self.focus_path_changed();
        self.focus_id = 0;
        self.focus_id_changed();
        self.can_go_up = false;
        self.can_go_up_changed();
        self.files_scanned = 0;
        self.files_scanned_changed();
        self.dirs_scanned = 0;
        self.dirs_scanned_changed();
        self.bytes_scanned = 0.0;
        self.bytes_scanned_changed();
        self.snapshot_json = "{}".to_owned();
        self.snapshot_json_changed();
        self.error.clear();
        self.error_changed();
        self.tree = None;
        self.scanning = true;
        self.scanning_changed();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        let thread = self.get_thread_handle();
        let prog_thread = self.get_thread_handle();

        std::thread::spawn(move || {
            let root_buf = PathBuf::from(&path);
            let res = scan_directory_tree(&root_buf, &cancel, &|p| {
                let _ = prog_thread.invoke_mut({
                    let f = p.files_scanned.min(i32::MAX as u64) as i32;
                    let d = p.dirs_scanned.min(i32::MAX as u64) as i32;
                    let b = p.bytes_scanned as f64;
                    move |bridge| bridge.set_progress(generation, f, d, b)
                });
            });
            match res {
                Ok(tree) => {
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_scan(generation, Some(tree), String::new());
                    });
                }
                Err(err) => {
                    let text = err.to_string();
                    let friendly = if text.contains("fs.scan_cancelled") {
                        String::new()
                    } else {
                        crate::errors::friendly_error(&text)
                    };
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_scan(generation, None, friendly);
                    });
                }
            }
        });
    }

    #[qslot]
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Release);
        }
        if self.scanning {
            self.scanning = false;
            self.scanning_changed();
        }
    }

    #[qslot]
    fn focus_node(&mut self, node_id: i32, aspect_ratio: f64) {
        if aspect_ratio.is_finite() && aspect_ratio > 0.1 {
            self.aspect_ratio = aspect_ratio;
        }
        if node_id >= 0 {
            self.apply_snapshot(node_id as usize);
        }
    }

    #[qslot]
    fn go_up(&mut self, aspect_ratio: f64) {
        if aspect_ratio.is_finite() && aspect_ratio > 0.1 {
            self.aspect_ratio = aspect_ratio;
        }
        let parent = self
            .tree
            .as_ref()
            .and_then(|t| t.nodes.get(self.focus_id.max(0) as usize))
            .and_then(|n| n.parent)
            .unwrap_or(0);
        self.apply_snapshot(parent);
    }

    #[qslot]
    fn relayout(&mut self, aspect_ratio: f64) {
        if aspect_ratio.is_finite() && aspect_ratio > 0.1 {
            self.aspect_ratio = aspect_ratio;
        }
        let cur = self.focus_id.max(0) as usize;
        self.apply_snapshot(cur);
    }

    #[qslot]
    fn remove_entry(&mut self, path: String, permanent: bool) {
        if path.trim().is_empty() || !vfs::is_local_path(&path) {
            return;
        }
        let generation = self.generation;
        let thread = self.get_thread_handle();
        let name = display_name_from_path(&path);
        std::thread::spawn(move || {
            let result: Result<(), String> =
                remove_local_entry(&PathBuf::from(&path), permanent).map_err(|e| {
                    if permanent {
                        format!("Could not delete \"{name}\": {e}")
                    } else {
                        format!("Could not move \"{name}\" to Trash: {e}")
                    }
                });
            let err = result.err().unwrap_or_default();
            let _ = thread.invoke_mut(move |bridge| {
                bridge.finish_remove(generation, path, err);
            });
        });
    }
}

impl QmlElement for SpaceAnalyzerBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "SpaceAnalyzerBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
