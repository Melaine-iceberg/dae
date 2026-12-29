//! Extracted `Workspace` operations helpers and method implementations.

use std::path::Path;
use std::sync::Arc;

use dae_core::error::FileSystemError;
#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
use dae_core::fs::occupancy;
use dae_core::fs::types::display_name_from_path;
use dae_core::fs::vfs;
use dae_core::host::{Event, Host};
use qtbridge::{QThreadHandle, QmlObject};

use super::Workspace;
use crate::errors::friendly_error;
use crate::operation_model::{OperationRecord, publish_operations};
use crate::runtime;

/// Turns core events into queued Qt updates.
pub(super) struct QtHost {
    pub(super) thread: QThreadHandle<Workspace>,
}

impl Host for QtHost {
    fn emit(&self, event: Event) {
        self.thread.invoke_mut(move |workspace| workspace.apply_event(event));
    }
}

pub(super) fn host_for(thread: QThreadHandle<Workspace>) -> Arc<dyn Host> {
    Arc::new(QtHost { thread })
}

pub(super) struct Outcome {
    pub(super) focus: String,
    pub(super) error: Option<String>,
    /// True when the user stopped it. A cancellation is not a failure: it gets
    /// a neutral status-center row and a "continue" action, not a diagnosis.
    pub(super) cancelled: bool,
    pub(super) retry: Option<String>,
    pub(super) target_paths: Vec<String>,
}

impl Outcome {
    pub(super) fn ok(focus: impl Into<String>) -> Self {
        Self {
            focus: focus.into(),
            error: None,
            cancelled: false,
            retry: None,
            target_paths: Vec::new(),
        }
    }

    pub(super) fn empty() -> Self {
        Self::ok(String::new())
    }

    pub(super) fn failed(error: FileSystemError) -> Self {
        Self {
            focus: String::new(),
            error: Some(friendly_error(&error.to_string())),
            cancelled: matches!(error, FileSystemError::Cancelled(_)),
            retry: None,
            target_paths: Vec::new(),
        }
    }

    pub(super) fn with_context(mut self, retry: Option<String>, target_paths: Vec<String>) -> Self {
        self.retry = retry;
        self.target_paths = target_paths;
        self
    }
}

pub(super) fn operation_retryable(kind: &str, retry: &str) -> bool {
    !retry.is_empty()
        && matches!(
            kind,
            "copy" | "move" | "extract" | "trash" | "delete" | "rename" | "duplicate" | "compress"
        )
}

pub(super) fn json_string_array(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn retry_path_exists(path: &str) -> bool {
    !path.is_empty()
        && (!vfs::is_local_path(path) || Path::new(path).symlink_metadata().is_ok())
}

pub(super) fn existing_retry_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|path| retry_path_exists(path))
        .cloned()
        .collect()
}

pub(super) fn in_use_target_summary(paths: &[String]) -> String {
    match paths.len() {
        0 => String::new(),
        1 => display_name_from_path(&paths[0]),
        count => format!("{} (+{})", display_name_from_path(&paths[0]), count - 1),
    }
}

pub(super) fn in_use_payload(message: &str) -> Option<(String, String)> {
    let (detail, holders) = occupancy::parse_held_by(message)?;
    let holders_json = serde_json::to_string(&holders).unwrap_or_else(|_| "[]".to_owned());
    Some((detail.to_owned(), holders_json))
}

/// Runs one core future and reports on the Qt thread.
pub(super) fn dispatch<F>(thread: QThreadHandle<Workspace>, kind: &'static str, future: F)
where
    F: std::future::Future<Output = Outcome> + Send + 'static,
{
    runtime::spawn(async move {
        let outcome = future.await;
        thread.invoke_mut(move |workspace| {
            if outcome.cancelled {
                workspace.finish_cancelled_operation(kind);
            } else {
                workspace.finish_operation_with_context(
                    kind,
                    outcome.focus.as_str(),
                    outcome.error,
                    outcome.retry,
                    &outcome.target_paths,
                );
            }
        });
    });
}

/// The status center's file: the last operations this shell ran, newest last
/// in memory, newest first in the document.
pub(super) const OPERATIONS_FILE_NAME: &str = "operations-qt.json";

/// A session can issue thousands of operations; the panel only has to answer
/// "what happened lately", so older entries fall off the front.
pub(super) const OPERATION_HISTORY_LIMIT: usize = 200;

/// What survives a restart. Smaller than the in-memory ring on purpose: the
/// bad case is a session that failed a hundred transfers, and a hundred rows
/// after a relaunch are noise rather than history.
pub(super) const OPERATION_PERSISTED_LIMIT: usize = 50;

pub(super) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn operations_path() -> Option<std::path::PathBuf> {
    dae_core::paths::config_dir()
        .ok()
        .map(|dir| dir.join(OPERATIONS_FILE_NAME))
}

pub(super) fn load_operations() -> Vec<OperationRecord> {
    let Some(path) = operations_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut records: Vec<OperationRecord> = serde_json::from_str(&text).unwrap_or_default();
    // Older builds restarted the counter every launch, so a loaded row could
    // share its id with a newer one and the newer silently answered both.
    // Suffix the collisions in place: the panel and `retry_operation` read the
    // same list, so the row that was clicked is the row that is retried.
    let mut seen = std::collections::HashSet::new();
    for (index, record) in records.iter_mut().enumerate() {
        if !seen.insert(record.id.clone()) {
            record.id = format!("{}-{index}", record.id);
        }
    }
    // The file is oldest first; keep the tail, not the head.
    let excess = records.len().saturating_sub(OPERATION_HISTORY_LIMIT);
    records.drain(0..excess);
    records
}

pub(super) fn persist_operations(records: &[OperationRecord]) {
    let Some(path) = operations_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        log::warn!(target: "dae::workspace", "could not create {}: {error}", parent.display());
        return;
    }
    let start = records.len().saturating_sub(OPERATION_PERSISTED_LIMIT);
    let Ok(contents) = serde_json::to_vec_pretty(&records[start..]) else {
        return;
    };
    if let Err(error) = dae_core::fs::atomic::write_atomic(&path, &contents) {
        log::warn!(target: "dae::workspace", "could not save the operation log: {error}");
    }
}

pub(super) fn operation_id() -> String {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    // The counter alone restarts at 1 on every launch, and the status center
    // loads yesterday's rows: `retry_operation` then found the oldest row with
    // today's id and did nothing. The launch time keeps ids unique across
    // sessions; the counter keeps them unique inside one.
    static LAUNCH: OnceLock<u64> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let launch = *LAUNCH.get_or_init(now_millis);
    format!("qt-op-{launch}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(super) fn context_action_progress_label(id: &str) -> &'static str {
    match id {
        "installFontUser" | "installFontSystem" => "Installing fonts…",
        "mountImage" => "Mounting image…",
        "setWallpaper" => "Updating desktop background…",
        "installPackage" | "installInf" => "Launching installer…",
        "uninstallMsi" => "Launching uninstaller…",
        "runAsAdmin" => "Launching as administrator…",
        "runScript" | "runInTerminal" | "runApp" | "makeExecutableAndRun" => "Launching…",
        "mergeRegistry" => "Opening Registry Editor…",
        "openTargetLocation" => "Resolving target…",
        _ => "Running action…",
    }
}

pub(super) fn success_message(kind: &str) -> &'static str {
    match kind {
        "create" => "Created",
        "rename" => "Renamed",
        "trash" => "Moved to Trash",
        "delete" => "Permanently deleted",
        "duplicate" => "Duplicated",
        "shortcut" => "Shortcut created",
        "copy" => "Copied",
        "move" => "Moved",
        "compress" => "Compressed",
        "extract" => "Extracted",
        "undo" => "Undone",
        "redo" => "Redone",
        "openWith" => "Opened",
        "compare" => "Compared",
        "restore_trash" => "Restored",
        "purge_trash" => "Permanently deleted",
        "empty_trash" => "Trash emptied",
        _ => "Done",
    }
}

pub(super) fn operation_label(operation: dae_core::progress::FileOperationKind) -> &'static str {
    use dae_core::progress::FileOperationKind;
    match operation {
        FileOperationKind::Copy => "Copying…",
        FileOperationKind::Move => "Moving…",
        FileOperationKind::Delete => "Deleting…",
        FileOperationKind::Compress => "Compressing…",
        FileOperationKind::Extract => "Extracting…",
        FileOperationKind::Properties => "Calculating…",
    }
}

impl Workspace {
    pub(super) fn begin_operation(&mut self, label: &str) {
        self.operation_starts
            .push((now_millis(), label.to_owned()));
        self.retry_hint = None;
        let active = self.active_operations + 1;
        self.active_operations = active;
        let non_transfer = self.non_transfer_operations + 1;
        self.non_transfer_operations = non_transfer;
        self.set_busy(true);
        self.set_operation_active(true);
        self.set_progress_done(0.0);
        self.set_progress_total(0.0);
        // Unknown until the operation reports: a rename sends no progress at
        // all, and a stale code from the previous command would make the strip
        // read the new one's numbers in the wrong unit.
        self.set_progress_kind(String::new());
        self.set_progress_title(label.to_owned());
        self.set_progress_label(label.to_owned());
        self.set_last_error(String::new());
    }

    pub(super) fn finish_operation(&mut self, kind: &str, focus: &str, error: Option<String>) {
        self.finish_operation_state(kind, focus, None, error, false, None, &[]);
    }

    pub(super) fn finish_operation_with_context(
        &mut self,
        kind: &str,
        focus: &str,
        error: Option<String>,
        retry: Option<String>,
        target_paths: &[String],
    ) {
        self.finish_operation_state(kind, focus, None, error, false, retry, target_paths);
    }

    /// A transfer the user stopped: no error toast, no failure badge, and a
    /// status-center row whose action is "continue" rather than "retry".
    pub(super) fn finish_cancelled_operation(&mut self, kind: &str) {
        self.finish_operation_state(kind, "", None, None, true, None, &[]);
    }

    pub(super) fn finish_operation_with_status(
        &mut self,
        kind: &str,
        focus: &str,
        custom_status: Option<&'static str>,
        error: Option<String>,
    ) {
        self.finish_operation_state(kind, focus, custom_status, error, false, None, &[]);
    }

    pub(super) fn finish_operation_state(
        &mut self,
        kind: &str,
        focus: &str,
        custom_status: Option<&'static str>,
        error: Option<String>,
        cancelled: bool,
        retry: Option<String>,
        target_paths: &[String],
    ) {
        self.settle_operation();
        let (record_id, retryable) =
            self.record_operation_state(kind, error.as_deref(), cancelled, retry);

        let kind_value = kind.to_owned();
        let focus_value = focus.to_owned();

        if cancelled {
            // Neither a success nor an error: the status bar says what
            // happened, and the status center's row offers to continue.
            let status = "Transfer cancelled";
            self.set_status(status.to_owned());
            self.emit_operation_finished(kind_value, focus_value);
            return;
        }

        match error {
            Some(message) => {
                self.set_last_error(message.to_owned());
                if !self.emit_in_use_if_locked(
                    record_id,
                    kind,
                    target_paths,
                    &message,
                    retryable,
                ) {
                    self.emit_operation_failed(kind_value, message);
                }
            }
            None => {
                let status = custom_status.unwrap_or_else(|| success_message(kind));
                self.set_status(status.to_owned());
                self.emit_operation_finished(kind_value, focus_value);
            }
        }
    }

    pub(super) fn emit_in_use_if_locked(
        &mut self,
        record_id: String,
        kind: &str,
        paths: &[String],
        message: &str,
        retryable: bool,
    ) -> bool {
        let Some((detail, holders_json)) = in_use_payload(message) else {
            return false;
        };
        let target_name = in_use_target_summary(paths);
        self.emit_operation_in_use(
            record_id,
            kind.to_owned(),
            target_name,
            paths.to_vec(),
            detail,
            holders_json,
            retryable,
        );
        true
    }

    /// One line for the status center. Runs before the toast, so a failed
    /// operation is already in the history when its message appears.
    pub(super) fn record_operation(&mut self, kind: &str, error: Option<&str>) {
        let _ = self.record_operation_state(kind, error, false, None);
    }

    pub(super) fn record_operation_state(
        &mut self,
        kind: &str,
        error: Option<&str>,
        cancelled: bool,
        explicit_retry: Option<String>,
    ) -> (String, bool) {
        let (started, label) = self.operation_starts
            .pop()
            .unwrap_or_else(|| (now_millis(), String::new()));
        let hint = self.retry_hint.take();
        let retry = explicit_retry.or(hint).unwrap_or_default();
        self.record_operation_row(kind, error, cancelled, started, label, retry)
    }

    /// Writes one status-center row from explicit provenance. Transfers call
    /// this with their own row's start, label and retry payload: several run
    /// at once, so the shared `operation_starts` stack — newest start finishes
    /// next — cannot be theirs.
    pub(super) fn record_operation_row(
        &mut self,
        kind: &str,
        error: Option<&str>,
        cancelled: bool,
        started: u64,
        label: String,
        retry: String,
    ) -> (String, bool) {
        let retryable = operation_retryable(kind, &retry);

        // A cancelled *copy* is continued, not repeated: the retry payload
        // gains `resume`, which makes the job scheduler skip the conflict
        // check and merge into what already landed. A cancelled move cannot be
        // continued — the entries it finished are no longer at the source — so
        // it keeps the ordinary retry.
        let retry = if cancelled && kind == "copy" && retryable {
            match serde_json::from_str::<serde_json::Value>(&retry) {
                Ok(mut payload) => {
                    payload["resume"] = serde_json::json!(true);
                    payload.to_string()
                }
                Err(_) => retry,
            }
        } else {
            retry
        };

        // Cancellation outranks the error slot: `finish_cancelled_operation`
        // passes no error, and a control that failed while being cancelled is
        // still a cancellation to the status center, not a failure to retry.
        let status = if cancelled {
            "cancelled"
        } else if error.is_some() {
            "failed"
        } else {
            "ok"
        };

        let record = OperationRecord {
            id: operation_id(),
            kind: kind.to_owned(),
            label: if label.is_empty() {
                success_message(kind).to_owned()
            } else {
                label
            },
            started,
            finished: now_millis(),
            status: status.to_owned(),
            detail: if cancelled {
                "Cancelled".to_owned()
            } else {
                error.unwrap_or_else(|| success_message(kind)).to_owned()
            },
            retryable,
            retry: if retryable { retry } else { String::new() },
            // Elevation is a *retry* on a path the user's token cannot write,
            // so it is only offered where a copy or a move actually failed and
            // the platform can raise a separate process.
            elevatable: status == "failed"
                && matches!(kind, "copy" | "move")
                && cfg!(any(windows, target_os = "linux", target_os = "macos")),
        };

        let record_id = record.id.clone();
        let failed = record.status == "failed";
        {
            let rust = &mut *self;
            rust.operations.push(record);
            let excess = rust
                .operations
                .len()
                .saturating_sub(OPERATION_HISTORY_LIMIT);
            if excess > 0 {
                rust.operations.drain(0..excess);
            }
            persist_operations(&rust.operations);
        }
        let (count, revision) = publish_operations(&self.operations);
        if self.operation_count != count {
            self.set_operation_count(count);
        }
        self.set_operations_revision(revision);
        if failed {
            let count = self.failure_count + 1;
            self.set_failure_count(count);
        }
        (record_id, retryable)
    }


    pub(super) fn mark_operations_read_impl(&mut self) {
        if self.failure_count != 0 {
            self.set_failure_count(0);
        }
    }


    pub(super) fn clear_operation_history_impl(&mut self) {
        self.operations.clear();
        persist_operations(&[]);
        let (count, revision) = publish_operations(&[]);
        if self.operation_count != count {
            self.set_operation_count(count);
        }
        self.set_operations_revision(revision);
        self.set_failure_count(0);
    }


    pub(super) fn retry_operation_impl(&mut self, id: String) {
        let id = id.to_string();
        let Some(record) = self
            .operations
            .iter()
            .find(|record| record.id == id)
            .cloned()
        else {
            return;
        };
        if !record.retryable {
            return;
        }
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&record.retry) else {
            return;
        };
        match payload["kind"].as_str() {
            Some("extract") => {
                let archive = payload["archive"].as_str().unwrap_or_default();
                let destination = payload["destination"].as_str().unwrap_or_default();
                self.extract_archive_impl(
                    String::from(archive),
                    String::from(destination),
                    String::default(),
                );
            }
            Some("transfer") => {
                let paths = json_string_array(&payload["paths"]);
                let destination = payload["destination"].as_str().unwrap_or_default();
                let cut = payload["cut"].as_bool().unwrap_or(false);
                let resume = payload["resume"].as_bool().unwrap_or(false);
                let active = if cut { existing_retry_paths(&paths) } else { paths };

                if !active.is_empty() && resume {
                    self.enqueue_resumed_transfer(active, destination.to_owned(), cut);
                } else if !active.is_empty() {
                    self.transfer_entries_impl(active, String::from(destination), cut);
                }
            }
            Some("trash") => {
                let paths = existing_retry_paths(&json_string_array(&payload["paths"]));
                if paths.is_empty() {
                    self.set_status(success_message("trash").to_owned());
                    self.emit_operation_finished("trash".to_owned(), String::new());
                } else {
                    self.trash_entries_impl(paths);
                }
            }
            Some("delete") => {
                let paths = existing_retry_paths(&json_string_array(&payload["paths"]));
                if paths.is_empty() {
                    self.set_status(success_message("delete").to_owned());
                    self.emit_operation_finished("delete".to_owned(), String::new());
                } else {
                    self.delete_entries_impl(paths);
                }
            }
            Some("rename") => {
                let path = payload["path"].as_str().unwrap_or_default().to_owned();
                let new_name = payload["newName"].as_str().unwrap_or_default().to_owned();
                if !path.is_empty() && !new_name.is_empty() {
                    self.rename_entry_impl(path, new_name);
                }
            }
            Some("rename_batch") => {
                let paths = json_string_array(&payload["paths"]);
                let names = json_string_array(&payload["names"]);
                let (paths, names): (Vec<String>, Vec<String>) = paths
                    .into_iter()
                    .zip(names)
                    .filter(|(path, _)| retry_path_exists(path))
                    .unzip();
                if !paths.is_empty() {
                    self.rename_entries_batch_impl(paths, names);
                }
            }
            Some("duplicate") => {
                let paths = existing_retry_paths(&json_string_array(&payload["paths"]));
                if !paths.is_empty() {
                    self.duplicate_entries_impl(paths);
                }
            }
            Some("compress") => {
                let sources = existing_retry_paths(&json_string_array(&payload["sources"]));
                let destination_dir = payload["destinationDir"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let format = payload["format"].as_str().unwrap_or_default().to_owned();
                if !sources.is_empty() && !destination_dir.is_empty() && !format.is_empty() {
                    self.compress_entries_impl(sources, destination_dir, format, String::new());
                }
            }
            _ => {}
        }
    }

    /// Clears the progress row without reporting an outcome. A protected
    /// archive uses this before asking for a password: nothing failed yet, and
    /// an `operationFinished` would wrongly say the extraction completed.
    pub(super) fn settle_operation(&mut self) {
        let active = (self.active_operations - 1).max(0);
        self.active_operations = active;
        self.set_busy(active > 0);
        let non_transfer = (self.non_transfer_operations - 1).max(0);
        self.non_transfer_operations = non_transfer;
        self.set_operation_active(non_transfer > 0);
        self.set_progress_done(0.0);
        self.set_progress_total(0.0);
        self.set_progress_kind(String::new());
        if non_transfer == 0 {
            self.set_progress_title(String::new());
            self.set_progress_label(String::new());
        }
    }

    pub(super) fn request_archive_password(&mut self, target: &str, message: &str) {
        let target = target.to_owned();
        let message = message.to_owned();
        self.set_last_error(message.clone());
        self.emit_archive_password_required(target, message);
    }

    pub(super) fn apply_event(&mut self, event: Event) {
        match event {
            Event::FileOperationProgress {
                operation_id,
                operation,
                phase,
                completed,
                total,
                current_path,
            } => {
                // A transfer's ticks belong to its row; everything else (a
                // rename, a trash run, a size walk) keeps the shared progress
                // row in the status strip.
                let is_transfer = self
                    .transfer_rows
                    .iter()
                    .any(|row| row.operation_id.as_deref() == Some(operation_id.as_str()));
                if is_transfer {
                    let rust = &mut *self;
                    let row = rust
                        .transfer_rows
                        .iter_mut()
                        .find(|row| row.operation_id.as_deref() == Some(operation_id.as_str()))
                        .expect("row just found");
                    row.done = completed;
                    if let Some(total) = total {
                        row.total = total;
                    }
                    row.current = current_path
                        .as_deref()
                        .map(display_name_from_path)
                        .unwrap_or_default();
                    // Only a copy or a move counts bytes: a delete reports
                    // entries, and calling that a rate would be a lie.
                    if matches!(
                        operation,
                        dae_core::progress::FileOperationKind::Copy
                            | dae_core::progress::FileOperationKind::Move
                    ) {
                        row.sample_speed(completed);
                    }
                    self.publish_transfers();
                    return;
                }

                if let Some(path) = current_path.as_deref() {
                    let name = display_name_from_path(path);
                    if self.progress_label != name {
                        self.set_progress_label(name);
                    }
                } else if self.progress_label.is_empty() {
                    self.set_progress_label(operation_label(operation).to_owned());
                }
                let kind = operation.code();
                if self.progress_kind != kind {
                    self.set_progress_kind(kind.to_owned());
                }
                let done = completed as f64;
                if self.progress_done != done {
                    self.set_progress_done(done);
                }
                let total = total.unwrap_or(0) as f64;
                if self.progress_total != total {
                    self.set_progress_total(total);
                }

                if matches!(phase, dae_core::progress::FileOperationPhase::Preparing) {
                    self.set_busy(true);
                }
            }
            Event::TransferJob(event) => self.apply_job_event(event),
            Event::UndoRedoChanged { can_undo, can_redo } => {
                self.set_can_undo(can_undo);
                self.set_can_redo(can_redo);
            }
            Event::DirectoryChanged { .. }
            | Event::DirectoryEntries { .. }
            | Event::SystemThemeChanged(_)
            | Event::SystemAccentChanged(_)
            | Event::DirectorySizeProgress { .. }
            | Event::FileHashProgress { .. } => {}
        }
    }


    pub(super) fn start_system_watch_impl(&mut self) {
        crate::system_watch::start(self.get_thread_handle());
    }

    /// Applies an accent reading from the native watcher. `None` means the
    /// platform published no colour, and the current default is kept.
    pub(crate) fn apply_system_accent(&mut self, accent: Option<String>) {
        let Some(accent) = accent else {
            return;
        };
        if self.accent.to_string() == accent {
            return;
        }
        self.set_accent(accent.to_owned());
    }

    /// Applies a light/dark reading from the native watcher. `None` means the
    /// platform published no preference, and the current reading is kept.
    pub(crate) fn apply_system_theme(&mut self, dark: Option<bool>) {
        let Some(dark) = dark else {
            return;
        };
        if self.system_dark == dark {
            return;
        }
        self.set_system_dark(dark);
        crate::window::apply_app_icon(dark);
    }

    pub(crate) fn notify_volumes_changed(&mut self) {
        self.emit_volumes_changed();
    }
}
