//! Qt singleton bridge for batch `.sha256` / `.md5` / `.sha1` manifest
//! generation and verification.

use dae_core::fs::checksums::{ChecksumAlgorithm, generate_manifest, verify_manifest};
use qtbridge::{QmlElement, QmlObject, qobject};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct ChecksumBridge {
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    busy: bool,
    mode: String,
    progress_done: i32,
    progress_total: i32,
    verify_json: String,
    summary_text: String,
    error: String,
}

impl Default for ChecksumBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel_flag: None,
            busy: false,
            mode: String::new(),
            progress_done: 0,
            progress_total: 0,
            verify_json: "{}".to_owned(),
            summary_text: String::new(),
            error: String::new(),
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl ChecksumBridge {
    qproperty!("busy", Member = busy, Notify = busy_changed);
    qproperty!("mode", Member = mode, Notify = mode_changed);
    qproperty!("progressDone", Member = progress_done, Notify = progress_done_changed);
    qproperty!("progressTotal", Member = progress_total, Notify = progress_total_changed);
    qproperty!("verifyJson", Member = verify_json, Notify = verify_json_changed);
    qproperty!("summaryText", Member = summary_text, Notify = summary_text_changed);
    qproperty!("error", Member = error, Notify = error_changed);

    #[qsignal]
    fn busy_changed(&mut self);
    #[qsignal]
    fn mode_changed(&mut self);
    #[qsignal]
    fn progress_done_changed(&mut self);
    #[qsignal]
    fn progress_total_changed(&mut self);
    #[qsignal]
    fn verify_json_changed(&mut self);
    #[qsignal]
    fn summary_text_changed(&mut self);
    #[qsignal]
    fn error_changed(&mut self);
    #[qsignal]
    fn generated(&mut self, output_path: String, count: i32);

    fn set_progress(&mut self, generation: u64, done: i32, total: i32) {
        if self.generation != generation {
            return;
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

    fn finish_verify(
        &mut self,
        generation: u64,
        verify_json: String,
        summary: String,
        error: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.busy = false;
        self.busy_changed();
        self.verify_json = verify_json;
        self.verify_json_changed();
        self.summary_text = summary;
        self.summary_text_changed();
        self.error = error;
        self.error_changed();
    }

    fn finish_generate(
        &mut self,
        generation: u64,
        output_path: String,
        count: i32,
        summary: String,
        error: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.busy = false;
        self.busy_changed();
        self.summary_text = summary;
        self.summary_text_changed();
        self.error = error.clone();
        self.error_changed();
        if error.is_empty() && count > 0 {
            self.generated(output_path, count);
        }
    }

    #[qslot]
    fn cancel(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Release);
        }
    }

    #[qslot]
    fn verify(&mut self, manifest_path: String) {
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        self.mode = "verify".to_owned();
        self.mode_changed();
        self.error.clear();
        self.error_changed();
        self.verify_json = "{}".to_owned();
        self.verify_json_changed();
        self.summary_text = "Verifying…".to_owned();
        self.summary_text_changed();
        self.progress_done = 0;
        self.progress_done_changed();
        self.progress_total = 0;
        self.progress_total_changed();
        self.busy = true;
        self.busy_changed();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        let thread = self.get_thread_handle();
        let p_thread = self.get_thread_handle();

        std::thread::spawn(move || {
            let outcome = verify_manifest(&PathBuf::from(&manifest_path), &cancel, move |d, t| {
                let _ = p_thread.invoke_mut(move |b| b.set_progress(generation, d as i32, t as i32));
            });

            match outcome {
                Ok(res) => {
                    let summary = if res.cancelled {
                        "Verification cancelled".to_owned()
                    } else if res.mismatch == 0 && res.missing == 0 && res.error == 0 {
                        format!(
                            "Verification passed: {} / {} files intact",
                            res.matched, res.total
                        )
                    } else {
                        format!(
                            "Matched {} · Mismatched {} · Missing {} · Errors {} (Total {})",
                            res.matched, res.mismatch, res.missing, res.error, res.total
                        )
                    };
                    let json = serde_json::to_string(&res).unwrap_or_else(|_| "{}".to_owned());
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_verify(generation, json, summary, String::new());
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_verify(generation, "{}".to_owned(), String::new(), msg);
                    });
                }
            }
        });
    }

    #[qslot]
    fn generate(&mut self, targets: Vec<String>, algorithm: String, output_path: String) {
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        self.mode = "generate".to_owned();
        self.mode_changed();
        self.error.clear();
        self.error_changed();
        self.summary_text = "Calculating and writing checksum manifest…".to_owned();
        self.summary_text_changed();
        self.progress_done = 0;
        self.progress_done_changed();
        self.progress_total = targets.len() as i32;
        self.progress_total_changed();
        self.busy = true;
        self.busy_changed();

        let algo = ChecksumAlgorithm::from_str_or_path(&algorithm, None);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        let thread = self.get_thread_handle();
        let p_thread = self.get_thread_handle();

        std::thread::spawn(move || {
            let out_buf = PathBuf::from(&output_path);
            let outcome = generate_manifest(&targets, algo, &out_buf, &cancel, move |d, t| {
                let _ = p_thread.invoke_mut(move |b| b.set_progress(generation, d as i32, t as i32));
            });
            match outcome {
                Ok(count) => {
                    let summary = format!("Generated {} ({} files)", algo.label(), count);
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_generate(generation, output_path, count as i32, summary, String::new());
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_generate(generation, String::new(), 0, String::new(), msg);
                    });
                }
            }
        });
    }
}

impl QmlElement for ChecksumBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "ChecksumBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
