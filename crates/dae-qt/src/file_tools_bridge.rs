//! Qt singleton bridge for lightweight file processing tools: image rotate /
//! resize / convert / strip-EXIF, large file split & combine, and batch touch.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dae_core::fs::image_tools::{
    self, ImageConvertOptions, ImageResizeMode, ImageRotation, ImageTargetFormat,
};
use dae_core::fs::service;
use dae_core::fs::split_combine;
use qtbridge::{QmlElement, QmlObject, qobject};

pub struct FileToolsBridge {
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    busy: bool,
    progress: f64,
    status_text: String,
    error: String,
    last_result_json: String,
}

impl Default for FileToolsBridge {
    fn default() -> Self {
        Self {
            generation: 0,
            cancel_flag: None,
            busy: false,
            progress: 0.0,
            status_text: String::new(),
            error: String::new(),
            last_result_json: String::new(),
        }
    }
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl FileToolsBridge {
    qproperty!("busy", Member = busy, Notify = state_changed);
    qproperty!("progress", Member = progress, Notify = state_changed);
    qproperty!("statusText", Member = status_text, Notify = state_changed);
    qproperty!("error", Member = error, Notify = state_changed);
    qproperty!("lastResultJson", Member = last_result_json, Notify = state_changed);

    #[qsignal]
    fn state_changed(&mut self);
    #[qsignal]
    fn operation_finished(&mut self, kind: String, message: String, outputs: Vec<String>);
    #[qsignal]
    fn operation_failed(&mut self, kind: String, message: String);

    fn begin_task(&mut self, status: &str) -> (u64, Arc<AtomicBool>) {
        if let Some(prev) = self.cancel_flag.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.busy = true;
        self.progress = 0.0;
        self.status_text = status.to_owned();
        self.error.clear();
        self.last_result_json.clear();
        self.state_changed();
        (self.generation, cancel)
    }

    fn update_progress(&mut self, generation: u64, value: f64) {
        if self.generation != generation {
            return;
        }
        self.progress = value.clamp(0.0, 1.0);
        self.state_changed();
    }

    fn finish_ok(
        &mut self,
        generation: u64,
        kind: String,
        message: String,
        outputs: Vec<String>,
        result_json: String,
    ) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.busy = false;
        self.progress = 1.0;
        self.status_text = message.clone();
        self.error.clear();
        self.last_result_json = result_json;
        self.state_changed();
        self.operation_finished(kind, message, outputs);
    }

    fn finish_err(&mut self, generation: u64, kind: String, message: String) {
        if self.generation != generation {
            return;
        }
        self.cancel_flag = None;
        self.busy = false;
        self.progress = 0.0;
        self.status_text.clear();
        self.error = message.clone();
        self.state_changed();
        if !message.is_empty() {
            self.operation_failed(kind, message);
        }
    }

    #[qslot]
    fn rotate_images(&mut self, paths: Vec<String>, degrees: i32) {
        if paths.is_empty() {
            return;
        }
        let rotation = match degrees {
            -90 | 270 => ImageRotation::Ccw90,
            180 => ImageRotation::R180,
            _ => ImageRotation::Cw90,
        };
        let (generation, cancel) = self.begin_task("Rotating images…");
        let thread = self.get_thread_handle();
        std::thread::spawn(move || match image_tools::rotate_images(&paths, rotation, &cancel) {
            Ok(outcome) => {
                if outcome.processed == 0 && outcome.failed > 0 {
                    let msg = outcome
                        .first_error
                        .map(|e| crate::errors::friendly_error(&e))
                        .unwrap_or_else(|| "Failed to rotate images".to_owned());
                    let _ = thread.invoke_mut(move |b| b.finish_err(generation, "imageRotate".into(), msg));
                } else {
                    let msg = format!(
                        "Rotated {} image(s){}",
                        outcome.processed,
                        if outcome.failed > 0 {
                            format!(" ({} failed)", outcome.failed)
                        } else {
                            String::new()
                        }
                    );
                    let json = serde_json::to_string(&outcome).unwrap_or_default();
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_ok(generation, "imageRotate".into(), msg, outcome.outputs, json)
                    });
                }
            }
            Err(err) => {
                let raw = err.to_string();
                let msg = if raw.contains("cancelled") {
                    String::new()
                } else {
                    crate::errors::friendly_error(&raw)
                };
                let _ = thread.invoke_mut(move |b| b.finish_err(generation, "imageRotate".into(), msg));
            }
        });
    }

    #[qslot]
    fn strip_exif(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        let (generation, cancel) = self.begin_task("Stripping metadata…");
        let thread = self.get_thread_handle();
        std::thread::spawn(move || match image_tools::strip_exif_images(&paths, &cancel) {
            Ok(outcome) => {
                if outcome.processed == 0 && outcome.failed > 0 {
                    let msg = outcome
                        .first_error
                        .map(|e| crate::errors::friendly_error(&e))
                        .unwrap_or_else(|| "Failed to strip metadata".to_owned());
                    let _ = thread.invoke_mut(move |b| b.finish_err(generation, "stripExif".into(), msg));
                } else {
                    let msg = format!(
                        "Stripped metadata from {} image(s){}",
                        outcome.processed,
                        if outcome.failed > 0 {
                            format!(" ({} failed)", outcome.failed)
                        } else {
                            String::new()
                        }
                    );
                    let json = serde_json::to_string(&outcome).unwrap_or_default();
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_ok(generation, "stripExif".into(), msg, outcome.outputs, json)
                    });
                }
            }
            Err(err) => {
                let raw = err.to_string();
                let msg = if raw.contains("cancelled") {
                    String::new()
                } else {
                    crate::errors::friendly_error(&raw)
                };
                let _ = thread.invoke_mut(move |b| b.finish_err(generation, "stripExif".into(), msg));
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    #[qslot]
    fn convert_images(
        &mut self,
        paths: Vec<String>,
        format: String,
        quality: i32,
        resize_mode: String,
        width: i32,
        height: i32,
        percent: i32,
        strip_exif: bool,
        overwrite: bool,
        output_dir: String,
    ) {
        if paths.is_empty() {
            return;
        }
        let target_format = match format.as_str() {
            "png" => ImageTargetFormat::Png,
            "jpeg" | "jpg" => ImageTargetFormat::Jpeg,
            "webp" => ImageTargetFormat::Webp,
            _ => ImageTargetFormat::Keep,
        };
        let mode = match resize_mode.as_str() {
            "maxEdge" => ImageResizeMode::MaxEdge,
            "width" | "exactWidth" => ImageResizeMode::ExactWidth,
            "height" | "exactHeight" => ImageResizeMode::ExactHeight,
            "percent" => ImageResizeMode::Percent,
            _ => ImageResizeMode::None,
        };
        let options = ImageConvertOptions {
            format: target_format,
            quality: quality.clamp(1, 100) as u8,
            resize_mode: mode,
            width: width.max(0) as u32,
            height: height.max(0) as u32,
            percent: percent.clamp(1, 400) as u32,
            strip_exif,
            overwrite,
            output_dir: (!output_dir.trim().is_empty()).then_some(output_dir),
        };
        let (generation, cancel) = self.begin_task("Processing images…");
        let thread = self.get_thread_handle();
        std::thread::spawn(move || {
            let outcome = image_tools::convert_images(
                &paths,
                &options,
                |done, total| {
                    let frac = (done as f64) / (total.max(1) as f64);
                    let _ = thread.invoke_mut(move |b| b.update_progress(generation, frac));
                },
                &cancel,
            );
            match outcome {
                Ok(out) => {
                    if out.processed == 0 && out.failed > 0 {
                        let msg = out
                            .first_error
                            .map(|e| crate::errors::friendly_error(&e))
                            .unwrap_or_else(|| "Image conversion failed".to_owned());
                        let _ =
                            thread.invoke_mut(move |b| b.finish_err(generation, "imageConvert".into(), msg));
                    } else {
                        let msg = format!(
                            "Processed {} image(s){}",
                            out.processed,
                            if out.failed > 0 {
                                format!(" ({} failed)", out.failed)
                            } else {
                                String::new()
                            }
                        );
                        let json = serde_json::to_string(&out).unwrap_or_default();
                        let _ = thread.invoke_mut(move |b| {
                            b.finish_ok(generation, "imageConvert".into(), msg, out.outputs, json)
                        });
                    }
                }
                Err(err) => {
                    let raw = err.to_string();
                    let msg = if raw.contains("cancelled") {
                        String::new()
                    } else {
                        crate::errors::friendly_error(&raw)
                    };
                    let _ =
                        thread.invoke_mut(move |b| b.finish_err(generation, "imageConvert".into(), msg));
                }
            }
        });
    }

    #[qslot]
    fn is_split_part(&self, path: String) -> bool {
        split_combine::is_split_part_path(&path)
    }

    #[qslot]
    fn inspect_split_parts(&self, path: String) -> String {
        match split_combine::inspect_split_parts(Path::new(&path)) {
            Ok(summary) => serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_owned()),
            Err(err) => serde_json::json!({ "error": crate::errors::friendly_error(&err.to_string()) })
                .to_string(),
        }
    }

    #[qslot]
    fn split_file(
        &mut self,
        source: String,
        output_dir: String,
        chunk_bytes: f64,
        write_sha256: bool,
    ) {
        if source.trim().is_empty() || chunk_bytes < 1024.0 {
            return;
        }
        let chunk = chunk_bytes as u64;
        let out_dir = if output_dir.trim().is_empty() {
            Path::new(&source)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            output_dir
        };
        let (generation, cancel) = self.begin_task("Splitting file…");
        let thread = self.get_thread_handle();
        std::thread::spawn(move || {
            let mut last_bucket = 0i32;
            let res = split_combine::split_file(
                Path::new(&source),
                Path::new(&out_dir),
                chunk,
                write_sha256,
                |done, total| {
                    let frac = (done as f64) / (total.max(1) as f64);
                    let bucket = (frac * 100.0) as i32;
                    if bucket != last_bucket {
                        last_bucket = bucket;
                        let _ = thread.invoke_mut(move |b| b.update_progress(generation, frac));
                    }
                },
                &cancel,
            );
            match res {
                Ok(outputs) => {
                    let count = if write_sha256 {
                        outputs.len().saturating_sub(1)
                    } else {
                        outputs.len()
                    };
                    let msg = format!("Split into {count} parts");
                    let json = serde_json::json!({ "parts": &outputs }).to_string();
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_ok(generation, "splitFile".into(), msg, outputs, json)
                    });
                }
                Err(err) => {
                    let raw = err.to_string();
                    let msg = if raw.contains("cancelled") {
                        String::new()
                    } else {
                        crate::errors::friendly_error(&raw)
                    };
                    let _ = thread.invoke_mut(move |b| b.finish_err(generation, "splitFile".into(), msg));
                }
            }
        });
    }

    #[qslot]
    fn combine_files(&mut self, part_path: String, output_path: String) {
        if part_path.trim().is_empty() {
            return;
        }
        let (generation, cancel) = self.begin_task("Combining split volumes…");
        let thread = self.get_thread_handle();
        std::thread::spawn(move || {
            let explicit_out = (!output_path.trim().is_empty()).then_some(output_path);
            let mut last_bucket = 0i32;
            let res = split_combine::combine_files(
                Path::new(&part_path),
                explicit_out.as_deref().map(Path::new),
                |done, total| {
                    let frac = (done as f64) / (total.max(1) as f64);
                    let bucket = (frac * 100.0) as i32;
                    if bucket != last_bucket {
                        last_bucket = bucket;
                        let _ = thread.invoke_mut(move |b| b.update_progress(generation, frac));
                    }
                },
                &cancel,
            );
            match res {
                Ok((out_path, sha256)) => {
                    let name = dae_core::types::display_name_from_path(&out_path);
                    let msg = format!("Combined into {name}");
                    let json = serde_json::json!({ "output": &out_path, "sha256": &sha256 }).to_string();
                    let _ = thread.invoke_mut(move |b| {
                        b.finish_ok(generation, "combineFiles".into(), msg, vec![out_path], json)
                    });
                }
                Err(err) => {
                    let raw = err.to_string();
                    let msg = if raw.contains("cancelled") {
                        String::new()
                    } else {
                        crate::errors::friendly_error(&raw)
                    };
                    let _ =
                        thread.invoke_mut(move |b| b.finish_err(generation, "combineFiles".into(), msg));
                }
            }
        });
    }

    #[qslot]
    fn touch_entries(
        &mut self,
        paths: Vec<String>,
        created_ms: f64,
        modified_ms: f64,
        accessed_ms: f64,
        recursive: bool,
    ) {
        if paths.is_empty() {
            return;
        }
        let opt_ms = |v: f64| -> Option<u64> {
            (v.is_finite() && v >= 0.0).then_some(v as u64)
        };
        let created = opt_ms(created_ms);
        let modified = opt_ms(modified_ms);
        let accessed = opt_ms(accessed_ms);
        if created.is_none() && modified.is_none() && accessed.is_none() {
            return;
        }
        let (generation, _cancel) = self.begin_task("Updating timestamps…");
        let thread = self.get_thread_handle();
        let host = Arc::new(SilentHost) as Arc<dyn dae_core::host::Host>;
        let op_id = format!("touch-{generation}");
        crate::runtime::spawn(async move {
            match service::update_timestamps_batch(
                op_id,
                paths.clone(),
                created,
                modified,
                accessed,
                recursive,
                host,
            )
            .await
            {
                Ok(outcome) => {
                    let msg = if outcome.failed > 0 {
                        format!(
                            "Updated {} item(s) ({} failed)",
                            outcome.updated, outcome.failed
                        )
                    } else {
                        format!("Updated {} item(s)", outcome.updated)
                    };
                    let json = serde_json::to_string(&outcome).unwrap_or_default();
                    thread.invoke_mut(move |b| {
                        b.finish_ok(generation, "touch".into(), msg, paths, json)
                    });
                }
                Err(err) => {
                    let msg = crate::errors::friendly_error(&err.to_string());
                    thread.invoke_mut(move |b| b.finish_err(generation, "touch".into(), msg));
                }
            }
        });
    }

    #[qslot]
    fn cancel(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Release);
        }
    }
}

impl QmlElement for FileToolsBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "FileToolsBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}

struct SilentHost;

impl dae_core::host::Host for SilentHost {
    fn emit(&self, _event: dae_core::host::Event) {}
}
