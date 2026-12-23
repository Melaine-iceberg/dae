//! Qt singleton bridge for the 3-stage parallel Duplicate File Finder and
//! safe same-volume hard-link deduplication.

use dae_core::fs::duplicates::{
    DuplicateScanOptions, deduplicate_groups_with_hardlinks, find_duplicates,
};
use qtbridge::{QmlElement, QmlObject, qobject};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::format;

pub struct DuplicateBridge {
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    scanning: bool,
    dedup_busy: bool,
    phase: String,
    progress_done: i32,
    progress_total: i32,
    result_json: String,
    error: String,
    summary_text: String,
}

impl Default for DuplicateBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel_flag: None,
            scanning: false,
            dedup_busy: false,
            phase: String::new(),
            progress_done: 0,
            progress_total: 0,
            result_json: "{}".to_owned(),
            error: String::new(),
            summary_text: String::new(),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HardLinkGroup {
    keep: String,
    targets: Vec<String>,
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl DuplicateBridge {
    qproperty!("scanning", Member = scanning, Notify = scanning_changed);
    qproperty!("dedupBusy", Member = dedup_busy, Notify = dedup_busy_changed);
    qproperty!("phase", Member = phase, Notify = phase_changed);
    qproperty!("progressDone", Member = progress_done, Notify = progress_done_changed);
    qproperty!("progressTotal", Member = progress_total, Notify = progress_total_changed);
    qproperty!("resultJson", Member = result_json, Notify = result_json_changed);
    qproperty!("error", Member = error, Notify = error_changed);
    qproperty!("summaryText", Member = summary_text, Notify = summary_text_changed);

    #[qsignal]
    fn scanning_changed(&mut self);
    #[qsignal]
    fn dedup_busy_changed(&mut self);
    #[qsignal]
    fn phase_changed(&mut self);
    #[qsignal]
    fn progress_done_changed(&mut self);
    #[qsignal]
    fn progress_total_changed(&mut self);
    #[qsignal]
    fn result_json_changed(&mut self);
    #[qsignal]
    fn error_changed(&mut self);
    #[qsignal]
    fn summary_text_changed(&mut self);
    #[qsignal]
    fn hardlink_finished(&mut self, ok: bool, message: String);

    fn set_progress(&mut self, generation: u64, phase: String, done: i32, total: i32) {
        if self.generation != generation {
            return;
        }
        if self.phase != phase {
            self.phase = phase;
            self.phase_changed();
        }
        if self.progress_done != done {
            self.progress_done = done;
            self.progress_done_changed();
        }
        if self.progress_total != total {
            self.progress_total = total;
            self.progress_total_changed();
        }
    }

    fn finish_scan(&mut self, generation: u64, result_json: String, summary: String, error: String) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.scanning = false;
        self.scanning_changed();
        self.phase.clear();
        self.phase_changed();
        self.result_json = result_json;
        self.result_json_changed();
        self.summary_text = summary;
        self.summary_text_changed();
        self.error = error;
        self.error_changed();
    }

    fn finish_hardlink(&mut self, generation: u64, ok: bool, message: String) {
        let _ = generation;
        self.dedup_busy = false;
        self.dedup_busy_changed();
        self.hardlink_finished(ok, message);
    }

    #[qslot]
    fn start_scan(
        &mut self,
        root_path: String,
        include_subdirs: bool,
        include_hidden: bool,
        min_bytes: i32,
    ) {
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        if root_path.trim().is_empty() {
            self.finish_scan(
                generation,
                "{}".to_owned(),
                String::new(),
                "No local folder specified to scan".to_owned(),
            );
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.error.clear();
        self.error_changed();
        self.result_json = "{}".to_owned();
        self.result_json_changed();
        self.summary_text.clear();
        self.summary_text_changed();
        self.phase = "walking".to_owned();
        self.phase_changed();
        self.progress_done = 0;
        self.progress_done_changed();
        self.progress_total = 0;
        self.progress_total_changed();
        self.scanning = true;
        self.scanning_changed();

        let thread = self.get_thread_handle();
        let progress_thread = self.get_thread_handle();
        let options = DuplicateScanOptions {
            root: PathBuf::from(root_path),
            include_subdirs,
            include_hidden,
            min_size: u64::try_from(min_bytes.max(0)).unwrap_or(1),
        };

        std::thread::spawn(move || {
            let outcome = find_duplicates(options, &cancel, move |p| {
                let phase = p.phase.to_owned();
                let done = p.done as i32;
                let total = p.total as i32;
                let _ = progress_thread.invoke_mut(move |bridge| {
                    bridge.set_progress(generation, phase, done, total);
                });
            });

            match outcome {
                Ok(res) => {
                    let enriched_groups: Vec<serde_json::Value> = res
                        .groups
                        .iter()
                        .map(|g| {
                            let items: Vec<serde_json::Value> = g
                                .items
                                .iter()
                                .map(|item| {
                                    serde_json::json!({
                                        "path": item.path,
                                        "name": item.name,
                                        "relative": item.relative,
                                        "modifiedMs": item.modified_ms,
                                        "modifiedText": format::timestamp(item.modified_ms),
                                        "depth": item.depth,
                                    })
                                })
                                .collect();
                            serde_json::json!({
                                "hash": g.hash,
                                "size": g.size,
                                "sizeText": format::size(g.size),
                                "wastedBytes": g.wasted_bytes,
                                "wastedText": format::size(g.wasted_bytes),
                                "items": items,
                            })
                        })
                        .collect();
                    let json = serde_json::json!({
                        "root": res.root,
                        "cancelled": res.cancelled,
                        "scannedFiles": res.scanned_files,
                        "groupCount": res.group_count,
                        "duplicateFileCount": res.duplicate_file_count,
                        "wastedBytes": res.wasted_bytes,
                        "wastedText": format::size(res.wasted_bytes),
                        "groups": enriched_groups,
                    })
                    .to_string();
                    let summary = if res.cancelled {
                        "Scan cancelled".to_owned()
                    } else if res.group_count == 0 {
                        format!(
                            "Scanned {} files, no duplicates found",
                            res.scanned_files
                        )
                    } else {
                        format!(
                            "Scanned {} files: {} groups, {} duplicates ({} reclaimable)",
                            res.scanned_files,
                            res.group_count,
                            res.duplicate_file_count,
                            format::size(res.wasted_bytes)
                        )
                    };
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_scan(generation, json, summary, String::new());
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_scan(generation, "{}".to_owned(), String::new(), msg);
                    });
                }
            }
        });
    }

    #[qslot]
    fn cancel_scan(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Release);
        }
    }

    #[qslot]
    fn replace_with_hardlinks(&mut self, groups_json: String) {
        if self.dedup_busy || self.scanning {
            return;
        }
        let Ok(parsed) = serde_json::from_str::<Vec<HardLinkGroup>>(&groups_json) else {
            self.hardlink_finished(false, "Invalid hard-link operation parameters".to_owned());
            return;
        };
        let pairs: Vec<(String, Vec<String>)> = parsed
            .into_iter()
            .filter(|g| !g.keep.is_empty() && !g.targets.is_empty())
            .map(|g| (g.keep, g.targets))
            .collect();
        if pairs.is_empty() {
            self.hardlink_finished(false, "No duplicate files selected to replace".to_owned());
            return;
        }

        self.dedup_busy = true;
        self.dedup_busy_changed();
        let generation = self.generation;
        let thread = self.get_thread_handle();
        std::thread::spawn(move || {
            let outcome = deduplicate_groups_with_hardlinks(&pairs);
            match outcome {
                Ok((count, reclaimed)) => {
                    let msg = format!(
                        "Replaced {} duplicates with hard links, reclaiming {}",
                        count,
                        format::size(reclaimed)
                    );
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_hardlink(generation, true, msg);
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    let _ = thread.invoke_mut(move |bridge| {
                        bridge.finish_hardlink(generation, false, msg);
                    });
                }
            }
        });
    }
}

impl QmlElement for DuplicateBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "DuplicateBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
