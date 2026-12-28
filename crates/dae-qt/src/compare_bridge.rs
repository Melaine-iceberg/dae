//! Qt singleton bridge for dual-pane directory comparison & one-click sync.

use dae_core::fs::compare::{CompareResult, SyncDirection, build_sync_plan, compare_directories};
use qtbridge::{QmlElement, QmlObject, qobject};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct CompareBridge {
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    last_result: Option<CompareResult>,
    active: bool,
    busy: bool,
    diff_only: bool,
    check_hashes: bool,
    left_root: String,
    right_root: String,
    only_left_count: i32,
    only_right_count: i32,
    newer_left_count: i32,
    newer_right_count: i32,
    diff_hash_count: i32,
    same_count: i32,
    total_diffs: i32,
    left_statuses_json: String,
    right_statuses_json: String,
    summary_text: String,
    error: String,
}

impl Default for CompareBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel_flag: None,
            last_result: None,
            active: false,
            busy: false,
            diff_only: false,
            check_hashes: true,
            left_root: String::new(),
            right_root: String::new(),
            only_left_count: 0,
            only_right_count: 0,
            newer_left_count: 0,
            newer_right_count: 0,
            diff_hash_count: 0,
            same_count: 0,
            total_diffs: 0,
            left_statuses_json: "{}".to_owned(),
            right_statuses_json: "{}".to_owned(),
            summary_text: String::new(),
            error: String::new(),
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl CompareBridge {
    qproperty!("active", Member = active, Notify = active_changed);
    qproperty!("busy", Member = busy, Notify = busy_changed);
    qproperty!("diffOnly", Member = diff_only, Notify = diff_only_changed);
    qproperty!("checkHashes", Member = check_hashes, Notify = check_hashes_changed);
    qproperty!("leftRoot", Member = left_root, Notify = left_root_changed);
    qproperty!("rightRoot", Member = right_root, Notify = right_root_changed);
    qproperty!("onlyLeftCount", Member = only_left_count, Notify = counts_changed);
    qproperty!("onlyRightCount", Member = only_right_count, Notify = counts_changed);
    qproperty!("newerLeftCount", Member = newer_left_count, Notify = counts_changed);
    qproperty!("newerRightCount", Member = newer_right_count, Notify = counts_changed);
    qproperty!("diffHashCount", Member = diff_hash_count, Notify = counts_changed);
    qproperty!("sameCount", Member = same_count, Notify = counts_changed);
    qproperty!("totalDiffs", Member = total_diffs, Notify = counts_changed);
    qproperty!("leftStatusesJson", Member = left_statuses_json, Notify = statuses_changed);
    qproperty!("rightStatusesJson", Member = right_statuses_json, Notify = statuses_changed);
    qproperty!("summaryText", Member = summary_text, Notify = summary_text_changed);
    qproperty!("error", Member = error, Notify = error_changed);

    #[qsignal]
    fn active_changed(&mut self);
    #[qsignal]
    fn busy_changed(&mut self);
    #[qsignal]
    fn diff_only_changed(&mut self);
    #[qsignal]
    fn check_hashes_changed(&mut self);
    #[qsignal]
    fn left_root_changed(&mut self);
    #[qsignal]
    fn right_root_changed(&mut self);
    #[qsignal]
    fn counts_changed(&mut self);
    #[qsignal]
    fn statuses_changed(&mut self);
    #[qsignal]
    fn summary_text_changed(&mut self);
    #[qsignal]
    fn error_changed(&mut self);
    #[qsignal]
    fn sync_plan_ready(&mut self, direction: String, copy_to_right: Vec<String>, copy_to_left: Vec<String>);

    fn finish_compare(
        &mut self,
        generation: u64,
        result: Option<CompareResult>,
        error: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.busy = false;
        self.busy_changed();
        self.error = error;
        self.error_changed();

        if let Some(res) = result {
            self.only_left_count = res.counts.only_left as i32;
            self.only_right_count = res.counts.only_right as i32;
            self.newer_left_count = res.counts.newer_left as i32;
            self.newer_right_count = res.counts.newer_right as i32;
            self.diff_hash_count = res.counts.diff_hash as i32;
            self.same_count = res.counts.same as i32;
            self.total_diffs = res.counts.total_diffs as i32;
            self.counts_changed();

            self.left_statuses_json =
                serde_json::to_string(&res.left_statuses).unwrap_or_else(|_| "{}".to_owned());
            self.right_statuses_json =
                serde_json::to_string(&res.right_statuses).unwrap_or_else(|_| "{}".to_owned());
            self.statuses_changed();

            let newer_total = res.counts.newer_left + res.counts.newer_right;
            self.summary_text = format!(
                "Left only {} · Right only {} · Newer {} · Different hash {}",
                res.counts.only_left, res.counts.only_right, newer_total, res.counts.diff_hash
            );
            self.summary_text_changed();
            self.last_result = Some(res);
        }
    }

    #[qslot]
    fn compare(&mut self, left_root: String, right_root: String, check_hashes: bool) {
        if left_root.trim().is_empty() || right_root.trim().is_empty() {
            return;
        }
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        self.left_root = left_root.clone();
        self.left_root_changed();
        self.right_root = right_root.clone();
        self.right_root_changed();
        if self.check_hashes != check_hashes {
            self.check_hashes = check_hashes;
            self.check_hashes_changed();
        }
        if !self.active {
            self.active = true;
            self.active_changed();
        }
        self.error.clear();
        self.error_changed();
        self.summary_text = if check_hashes {
            "Comparing directories and file hashes…".to_owned()
        } else {
            "Comparing directories…".to_owned()
        };
        self.summary_text_changed();
        self.busy = true;
        self.busy_changed();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        let thread = self.get_thread_handle();

        std::thread::spawn(move || {
            let outcome = compare_directories(&left_root, &right_root, check_hashes, &cancel);
            match outcome {
                Ok(res) => {
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_compare(generation, Some(res), String::new());
                    });
                }
                Err(err) => {
                    let raw = err.to_string();
                    let friendly = if raw.contains("fs.compare_cancelled") {
                        String::new()
                    } else {
                        crate::errors::friendly_error(&raw)
                    };
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_compare(generation, None, friendly);
                    });
                }
            }
        });
    }

    #[qslot]
    fn set_diff_only(&mut self, enabled: bool) {
        if self.diff_only != enabled {
            self.diff_only = enabled;
            self.diff_only_changed();
        }
    }

    #[qslot]
    fn set_check_hashes(&mut self, enabled: bool) {
        if self.check_hashes != enabled {
            self.check_hashes = enabled;
            self.check_hashes_changed();
        }
    }

    #[qslot]
    fn request_sync_plan(&mut self, direction: String) {
        let Some(res) = &self.last_result else {
            return;
        };
        let dir = match direction.as_str() {
            "rightToLeft" => SyncDirection::RightToLeft,
            "bidirectional" => SyncDirection::Bidirectional,
            _ => SyncDirection::LeftToRight,
        };
        let plan = build_sync_plan(res, dir);
        self.sync_plan_ready(direction, plan.copy_to_right, plan.copy_to_left);
    }

    /// Returns JSON `{"leftPath":..,"rightPath":..,"status":..}` if `path`
    /// belongs to a differing non-directory pair in the active comparison.
    #[qslot]
    fn counterpart_pair_json(&self, path: String) -> String {
        let Some(res) = &self.last_result else {
            return String::new();
        };
        let key = dae_core::fs::compare::normalize_status_key(&path);
        for row in &res.rows {
            if row.is_dir {
                continue;
            }
            let (Some(lp), Some(rp)) = (&row.left_path, &row.right_path) else {
                continue;
            };
            let status = row.left_status.as_deref().unwrap_or("");
            if !matches!(status, "diffHash" | "newer" | "older") {
                continue;
            }
            let lk = dae_core::fs::compare::normalize_status_key(lp);
            let rk = dae_core::fs::compare::normalize_status_key(rp);
            if lk == key || rk == key {
                return serde_json::json!({
                    "leftPath": lp,
                    "rightPath": rp,
                    "status": status,
                })
                .to_string();
            }
        }
        String::new()
    }

    #[qslot]
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.last_result = None;
        if self.busy {
            self.busy = false;
            self.busy_changed();
        }
        if self.active {
            self.active = false;
            self.active_changed();
        }
        if self.diff_only {
            self.diff_only = false;
            self.diff_only_changed();
        }
        self.only_left_count = 0;
        self.only_right_count = 0;
        self.newer_left_count = 0;
        self.newer_right_count = 0;
        self.diff_hash_count = 0;
        self.same_count = 0;
        self.total_diffs = 0;
        self.counts_changed();
        self.left_statuses_json = "{}".to_owned();
        self.right_statuses_json = "{}".to_owned();
        self.statuses_changed();
        self.summary_text.clear();
        self.summary_text_changed();
        self.error.clear();
        self.error_changed();
    }
}

impl QmlElement for CompareBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "CompareBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
