//! Qt singleton bridge for file-level side-by-side diff (text, image, binary).

use dae_core::fs::diff::{FileDiffKind, FileDiffResult, compare_files};
use qtbridge::{QmlElement, QmlObject, qobject};

pub struct DiffBridge {
    generation: u64,
    busy: bool,
    error: String,
    kind: String,
    left_path: String,
    right_path: String,
    left_name: String,
    right_name: String,
    left_meta: String,
    right_meta: String,
    left_sha256: String,
    right_sha256: String,
    identical: bool,
    truncated: bool,
    added_count: i32,
    removed_count: i32,
    modified_count: i32,
    rows_json: String,
    hunk_rows_json: String,
    first_diff_offset: f64,
    left_hex: String,
    right_hex: String,
}

impl Default for DiffBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            busy: false,
            error: String::new(),
            kind: String::new(),
            left_path: String::new(),
            right_path: String::new(),
            left_name: String::new(),
            right_name: String::new(),
            left_meta: String::new(),
            right_meta: String::new(),
            left_sha256: String::new(),
            right_sha256: String::new(),
            identical: false,
            truncated: false,
            added_count: 0,
            removed_count: 0,
            modified_count: 0,
            rows_json: "[]".to_owned(),
            hunk_rows_json: "[]".to_owned(),
            first_diff_offset: -1.0,
            left_hex: String::new(),
            right_hex: String::new(),
        }
    }
}

fn format_side_meta(side: &dae_core::fs::diff::FileSideInfo) -> String {
    let mut parts = Vec::new();
    if let Some((w, h)) = side.dimensions {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(sz) = side.size {
        parts.push(crate::format::size(sz));
    }
    if let Some(ms) = side.modified_at {
        parts.push(crate::format::timestamp(ms));
    }
    if let Some(enc) = &side.encoding {
        parts.push(enc.clone());
    }
    parts.join(" · ")
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl DiffBridge {
    qproperty!("busy", Member = busy, Notify = state_changed);
    qproperty!("error", Member = error, Notify = state_changed);
    qproperty!("kind", Member = kind, Notify = result_changed);
    qproperty!("leftPath", Member = left_path, Notify = result_changed);
    qproperty!("rightPath", Member = right_path, Notify = result_changed);
    qproperty!("leftName", Member = left_name, Notify = result_changed);
    qproperty!("rightName", Member = right_name, Notify = result_changed);
    qproperty!("leftMeta", Member = left_meta, Notify = result_changed);
    qproperty!("rightMeta", Member = right_meta, Notify = result_changed);
    qproperty!("leftSha256", Member = left_sha256, Notify = result_changed);
    qproperty!("rightSha256", Member = right_sha256, Notify = result_changed);
    qproperty!("identical", Member = identical, Notify = result_changed);
    qproperty!("truncated", Member = truncated, Notify = result_changed);
    qproperty!("addedCount", Member = added_count, Notify = result_changed);
    qproperty!("removedCount", Member = removed_count, Notify = result_changed);
    qproperty!("modifiedCount", Member = modified_count, Notify = result_changed);
    qproperty!("rowsJson", Member = rows_json, Notify = result_changed);
    qproperty!("hunkRowsJson", Member = hunk_rows_json, Notify = result_changed);
    qproperty!("firstDiffOffset", Member = first_diff_offset, Notify = result_changed);
    qproperty!("leftHex", Member = left_hex, Notify = result_changed);
    qproperty!("rightHex", Member = right_hex, Notify = result_changed);

    #[qsignal]
    fn state_changed(&mut self);
    #[qsignal]
    fn result_changed(&mut self);

    fn apply_result(
        &mut self,
        generation: u64,
        result: Option<FileDiffResult>,
        error: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.busy = false;
        self.error = error;
        self.state_changed();

        if let Some(res) = result {
            self.kind = match res.kind {
                FileDiffKind::Text => "text",
                FileDiffKind::Image => "image",
                FileDiffKind::Binary => "binary",
            }
            .to_owned();
            self.left_path = res.left.path.clone();
            self.right_path = res.right.path.clone();
            self.left_name = res.left.name.clone();
            self.right_name = res.right.name.clone();
            self.left_meta = format_side_meta(&res.left);
            self.right_meta = format_side_meta(&res.right);
            self.left_sha256 = res.left.sha256;
            self.right_sha256 = res.right.sha256;
            self.identical = res.identical;
            self.truncated = res.truncated;
            self.added_count = res.added_count as i32;
            self.removed_count = res.removed_count as i32;
            self.modified_count = res.modified_count as i32;
            self.rows_json =
                serde_json::to_string(&res.rows).unwrap_or_else(|_| "[]".to_owned());
            self.hunk_rows_json =
                serde_json::to_string(&res.hunk_rows).unwrap_or_else(|_| "[]".to_owned());
            self.first_diff_offset = res
                .first_diff_offset
                .map(|v| v as f64)
                .unwrap_or(-1.0);
            self.left_hex = res.left_hex;
            self.right_hex = res.right_hex;
            self.result_changed();
        }
    }

    #[qslot]
    fn compare_files(&mut self, left_path: String, right_path: String) {
        if left_path.trim().is_empty() || right_path.trim().is_empty() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        self.left_path = left_path.clone();
        self.right_path = right_path.clone();
        self.left_name = dae_core::types::display_name_from_path(&left_path);
        self.right_name = dae_core::types::display_name_from_path(&right_path);
        self.error.clear();
        self.busy = true;
        self.rows_json = "[]".to_owned();
        self.hunk_rows_json = "[]".to_owned();
        self.state_changed();
        self.result_changed();

        let thread = self.get_thread_handle();
        std::thread::spawn(move || {
            match compare_files(&left_path, &right_path) {
                Ok(res) => {
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.apply_result(generation, Some(res), String::new());
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.apply_result(generation, None, msg);
                    });
                }
            }
        });
    }

    #[qslot]
    fn swap_sides(&mut self) {
        if self.left_path.is_empty() || self.right_path.is_empty() {
            return;
        }
        let l = self.right_path.clone();
        let r = self.left_path.clone();
        self.compare_files(l, r);
    }

    #[qslot]
    fn compare_git_file(&mut self, repo_path: String, relative_path: String, staged: bool) {
        if repo_path.trim().is_empty() || relative_path.trim().is_empty() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        self.left_path.clear();
        self.right_path.clear();
        self.left_name = if staged {
            format!("HEAD:{relative_path}")
        } else {
            format!("INDEX:{relative_path}")
        };
        self.right_name = if staged {
            format!("INDEX:{relative_path}")
        } else {
            relative_path.clone()
        };
        self.error.clear();
        self.busy = true;
        self.rows_json = "[]".to_owned();
        self.hunk_rows_json = "[]".to_owned();
        self.state_changed();
        self.result_changed();

        let thread = self.get_thread_handle();
        crate::runtime::spawn(async move {
            let result = dae_core::fs::git::git_file_diff(repo_path, relative_path, staged).await;
            let _ = thread.invoke_mut(move |bridge| match result {
                Ok(res) => bridge.apply_result(generation, Some(res), String::new()),
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    bridge.apply_result(generation, None, msg);
                }
            });
        });
    }

    #[qslot]
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.busy = false;
        self.error.clear();
        self.kind.clear();
        self.left_path.clear();
        self.right_path.clear();
        self.left_name.clear();
        self.right_name.clear();
        self.left_meta.clear();
        self.right_meta.clear();
        self.left_sha256.clear();
        self.right_sha256.clear();
        self.identical = false;
        self.truncated = false;
        self.added_count = 0;
        self.removed_count = 0;
        self.modified_count = 0;
        self.rows_json = "[]".to_owned();
        self.hunk_rows_json = "[]".to_owned();
        self.first_diff_offset = -1.0;
        self.left_hex.clear();
        self.right_hex.clear();
        self.state_changed();
        self.result_changed();
    }
}

impl QmlElement for DiffBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "DiffBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
