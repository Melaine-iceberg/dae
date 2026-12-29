//! Extracted `Workspace` transfers helpers and method implementations.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
use dae_core::fs::jobs::{JobEvent, JobScheduler, TransferRequest};
use dae_core::fs::service;
use dae_core::fs::types::{
    ConflictAction, EntryKind, TransferItem, display_name_from_path,
};
use dae_core::fs::vfs;
use qtbridge::QmlObject;

use super::Workspace;
use super::operations::*;
use crate::errors::friendly_error;
use crate::runtime;

/// The outcome an async command reports back on the Qt thread.
/// One accepted transfer's presentation state. The rules live in the core's
/// job scheduler; this is what the panel's row reads and what the status
/// center's record is written from when the job reports back.
pub(super) struct TransferRow {
    pub(super) job_id: u64,
    /// Minted by the scheduler at `Started`; `None` while the job is still
    /// checking or answering conflicts. Pause and cancel address the core
    /// by it.
    pub(super) operation_id: Option<String>,
    pub(super) request: TransferRequest,
    pub(super) running: bool,
    pub(super) done: u64,
    pub(super) total: u64,
    /// Display name of the file on the wire, for the row's title.
    pub(super) current: String,
    pub(super) paused: bool,
    pub(super) speed: String,
    /// Last progress sample for this row's throughput readout.
    pub(super) speed_sample: Option<(Instant, u64)>,
    /// Smoothed bytes per second. Smoothed because a 60 ms event on a network
    /// share reports wildly different deltas one tick to the next.
    pub(super) speed_bps: f64,
    pub(super) started_at: u64,
    pub(super) label: String,
    pub(super) retry: String,
}

/// Snapshot of accepted transfer targets and running totals computed in a single
/// pass for QML list/bar consumers so byte ticks avoid `JSON.parse`.
pub(super) struct TransferSummary {
    pub(super) targets: Vec<String>,
    pub(super) count: i32,
    pub(super) running_count: i32,
    pub(super) paused_count: i32,
    pub(super) done_bytes: f64,
    pub(super) total_bytes: f64,
    pub(super) combined_bps: f64,
}

pub(super) fn summarize_transfers(rows: &[TransferRow]) -> TransferSummary {
    let mut targets = Vec::new();
    let mut running_count = 0i32;
    let mut paused_count = 0i32;
    let mut done_bytes = 0.0f64;
    let mut total_bytes = 0.0f64;
    let mut combined_bps = 0.0f64;

    for row in rows {
        let target = &row.request.destination;
        if !target.is_empty() && !targets.iter().any(|existing| existing == target) {
            targets.push(target.clone());
        }
        if row.running {
            running_count += 1;
            if row.paused {
                paused_count += 1;
            }
            done_bytes += row.done as f64;
            total_bytes += row.total as f64;
            combined_bps += row.speed_bps;
        }
    }

    TransferSummary {
        targets,
        count: rows.len() as i32,
        running_count,
        paused_count,
        done_bytes,
        total_bytes,
        combined_bps,
    }
}

/// One asking job's conflict prompt, frozen until the dialog reaches it.
/// The payload is rendered once, on arrival, so a prompt that waited
/// behind another job repaints byte-identically when its turn comes.
#[derive(Clone)]
pub(super) struct PendingPrompt {
    pub(super) job_id: u64,
    /// 0-based within the job's own batch; the dialog prints `index + 1`.
    pub(super) index: usize,
    pub(super) total: usize,
    pub(super) cut: bool,
    pub(super) name: String,
    pub(super) source_category: String,
    pub(super) source_detail: String,
    pub(super) source_path: String,
    pub(super) target_category: String,
    pub(super) target_detail: String,
    pub(super) target_path: String,
}

impl TransferRow {
    pub(super) fn new(job_id: u64, request: TransferRequest) -> Self {
        let label = if request.cut { "Moving…" } else { "Copying…" }.to_owned();
        Self {
            job_id,
            operation_id: None,
            request,
            running: false,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            speed: String::new(),
            speed_sample: None,
            speed_bps: 0.0,
            started_at: now_millis(),
            label,
            retry: String::new(),
        }
    }

    /// Turns the byte deltas between progress events into a throughput figure.
    ///
    /// Nothing here reads a clock outside the events themselves: the reporter
    /// already throttles to one event per 60 ms, so the interval between two
    /// events is the measurement window. Smoothed with a 0.6/0.4 split because
    /// a single SMB round trip can halve one interval and double the next, and
    /// a readout that oscillates is worse than one that lags.
    pub(super) fn sample_speed(&mut self, completed: u64) {
        let now = Instant::now();
        let previous = self.speed_sample.replace((now, completed));
        let Some((last_time, last_done)) = previous else {
            return;
        };
        let elapsed = now.duration_since(last_time).as_secs_f64();
        if elapsed < 0.05 || completed <= last_done {
            return;
        }
        let instant = (completed - last_done) as f64 / elapsed;
        self.speed_bps = if self.speed_bps <= 0.0 {
            instant
        } else {
            self.speed_bps * 0.6 + instant * 0.4
        };
        self.speed = format_speed(self.speed_bps);
    }
}

pub(super) fn transfer_retry_json(request: &TransferRequest) -> String {
    serde_json::json!({
        "kind": "transfer",
        "paths": &request.sources,
        "destination": &request.destination,
        "cut": request.cut,
        "resume": request.resume,
    })
    .to_string()
}

pub(super) fn transfer_target_paths(sources: &[String], destination: &str) -> Vec<String> {
    let mut paths = sources.to_vec();
    if !destination.is_empty() && vfs::is_local_path(destination) {
        let dest_dir = Path::new(destination);
        for source in sources {
            let name = display_name_from_path(source);
            if !name.is_empty() {
                let candidate = dest_dir.join(name);
                if candidate.symlink_metadata().is_ok() {
                    paths.push(candidate.to_string_lossy().into_owned());
                }
            }
        }
    }
    paths
}

/// The QML side's conflict button id → the core's enum. An unknown value is
/// ignored rather than mapped to a default: the dialog is the only caller,
/// and a typo there must not silently turn into "replace".
pub(super) fn conflict_action(value: &str) -> Option<ConflictAction> {
    match value {
        "replace" => Some(ConflictAction::Replace),
        "skip" => Some(ConflictAction::Skip),
        "keepBoth" => Some(ConflictAction::KeepBoth),
        "replaceIfNewer" => Some(ConflictAction::ReplaceIfNewer),
        "replaceIfDifferentSize" => Some(ConflictAction::ReplaceIfDifferentSize),
        _ => None,
    }
}

/// The glyph set's category name, so a conflict card draws the same icon the
/// listing would.
pub(super) fn glyph_category(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Directory => "folder",
        EntryKind::Symlink => "link",
        EntryKind::Other => "other",
        EntryKind::File => "file",
    }
}

/// The type word the listing's 类型 column shows for this entry.
pub(super) fn kind_label(kind: EntryKind, name: &str) -> String {
    match kind {
        EntryKind::Directory => "Folder".to_owned(),
        EntryKind::Symlink => "Symlink".to_owned(),
        EntryKind::Other => "Other".to_owned(),
        EntryKind::File => {
            let extension = name
                .rsplit_once('.')
                .map(|(_, extension)| extension)
                .unwrap_or("");
            if extension.is_empty() {
                "File".to_owned()
            } else {
                extension.to_uppercase()
            }
        }
    }
}

/// A side card's two caption lines: `kind · size`, then the date. Both sides of
/// a conflict use the same two lines, so they are one string rather than five
/// properties the dialog would have to glue back together.
pub(super) fn conflict_detail(
    kind: EntryKind,
    name: &str,
    size: Option<u64>,
    modified_at: Option<u64>,
) -> String {
    let size = size
        .map(crate::format::size)
        .unwrap_or_else(|| "—".to_owned());
    let modified = modified_at
        .map(crate::format::timestamp)
        .unwrap_or_else(|| "—".to_owned());
    format!(
        "{} · {}\nModified {}",
        kind_label(kind, name),
        size,
        modified
    )
}

/// Upper bound on a hand-edited `[transfer] speedLimitKib`. 10 GiB/s is past
/// any link a desktop has, so a larger number is a typo rather than an intent,
/// and clamping it keeps the value inside `i32` on the QML side.
pub(super) const MAX_SPEED_LIMIT_KIB: u64 = 10 * 1024 * 1024;

/// The line the queue panel prints for a waiting job.
pub(super) fn transfer_label(request: &TransferRequest) -> String {
    format!(
        "{} {} {} → {}",
        if request.cut { "Move" } else { "Copy" },
        request.sources.len(),
        if request.sources.len() == 1 { "item" } else { "items" },
        display_name_from_path(&request.destination)
    )
}

/// `12.4 MB/s`, `812 KB/s`, `940 B/s`.
///
/// One decimal above a megabyte and none below: a transfer rate is read for its
/// order of magnitude ("is this 12 or 120?"), and the second digit on a KB/s
/// figure is noise the reporter's 60 ms window cannot justify.
pub(super) fn format_speed(bytes_per_second: f64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;

    if bytes_per_second >= GIB {
        format!("{:.1} GB/s", bytes_per_second / GIB)
    } else if bytes_per_second >= MIB {
        format!("{:.1} MB/s", bytes_per_second / MIB)
    } else if bytes_per_second >= KIB {
        format!("{:.0} KB/s", bytes_per_second / KIB)
    } else {
        format!("{:.0} B/s", bytes_per_second.max(0.0))
    }
}

/// Remaining seconds for a running row, `None` when the readout cannot answer
/// yet: no smoothed rate (the first sample only seeds the next one), a total
/// the job never learned, or nothing left to copy.
pub(super) fn transfer_eta(done: u64, total: u64, speed_bps: f64) -> Option<f64> {
    if speed_bps <= 0.0 {
        return None;
    }
    let remaining = total.checked_sub(done)?;
    if remaining == 0 {
        return None;
    }
    Some(remaining as f64 / speed_bps)
}

/// `1:42`, `12:07`, `1:04:22`. A clock rather than a sentence, so the readout
/// never needs a translator — same reason `format_speed` prints raw units.
pub(super) fn format_eta(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return String::new();
    }
    let whole = (seconds + 0.5).min(359_999.0) as u64;
    let hours = whole / 3600;
    let minutes = (whole % 3600) / 60;
    let secs = whole % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

impl Workspace {

    pub(super) fn transfer_entries_impl(
        &mut self,
        paths: Vec<String>,
        destination: String,
        cut: bool,
    ) {
        let sources = paths;
        let destination = destination.to_string();
        if sources.is_empty() || destination.is_empty() {
            return;
        }
        // A cut is one-shot, but only for the list that was actually cut: a
        // move dragged in from Explorer must not discard an in-app cut
        // clipboard that happens to be unrelated.
        let clears_clipboard = cut
            && self.clipboard_mode.to_string() == "cut"
            && self.clipboard_paths == sources;
        let request = TransferRequest {
            sources,
            destination,
            cut,
            resume: false,
            spends_clipboard: clears_clipboard,
        };
        self.scheduler().submit(request);
        self.publish_queue();
    }

    /// The core's job scheduler, created on first use: it needs a Qt thread
    /// to route its events back through, which only exists once QML calls in.
    pub(super) fn scheduler(&mut self) -> Arc<JobScheduler> {
        if let Some(scheduler) = &self.transfer_scheduler {
            return Arc::clone(scheduler);
        }
        let scheduler = JobScheduler::new(
            runtime::runtime().handle().clone(),
            host_for(self.get_thread_handle()),
        );
        scheduler.set_queue_mode(dae_core::fs::jobs::QueueMode::from_str_lossy(
            &self.transfer_queue_mode,
        ));
        self.transfer_scheduler = Some(Arc::clone(&scheduler));
        scheduler
    }

    /// Queues the "continue" of a cancelled copy: the same sources into the
    /// same destination, merged rather than checked for collisions.
    pub(super) fn enqueue_resumed_transfer(
        &mut self,
        sources: Vec<String>,
        destination: String,
        cut: bool,
    ) {
        if sources.is_empty() || destination.is_empty() {
            return;
        }

        let request = TransferRequest {
            sources,
            destination,
            cut,
            resume: true,
            spends_clipboard: false,
        };
        self.scheduler().submit(request);
        self.publish_queue();
    }

    pub(super) fn publish_queue(&mut self) {
        let queued = self
            .transfer_scheduler
            .as_ref()
            .map(|scheduler| scheduler.queued())
            .unwrap_or_default();
        let labels: Vec<String> = queued.iter().map(transfer_label).collect();
        let paths: Vec<String> = queued.iter().map(|job| job.destination.clone()).collect();
        if self.queued_transfers != labels {
            self.set_queued_transfers(labels);
        }
        if self.queued_transfer_paths != paths {
            self.set_queued_transfer_paths(paths);
        }
    }

    /// The queue panel's ✕. Only a waiting job can be dropped: a running one
    /// is cancelled through its operation id, which keeps the half-copied
    /// tree and the "continue" offer honest.
    pub(super) fn cancel_queued_transfer_impl(&mut self, index: i32) {
        if index >= 0
            && let Some(scheduler) = &self.transfer_scheduler
        {
            scheduler.drop_queued(index as usize);
        }
        self.publish_queue();
    }


    pub(super) fn cancel_queued_transfers_impl(&mut self) {
        if let Some(scheduler) = &self.transfer_scheduler {
            scheduler.clear_queued();
        }
        self.publish_queue();
    }

    /// Publishes the rows as the JSON list the queue panel reads, together
    /// with the target-path list (`activeTransferTargets`) and scalar byte
    /// aggregates so list delegates and status bars avoid parsing JSON or
    /// rebinding on every progress tick.
    pub(super) fn publish_transfers(&mut self) {
        let summary = summarize_transfers(&self.transfer_rows);
        let mut list = Vec::with_capacity(self.transfer_rows.len());
        for row in &self.transfer_rows {
            let percent = (row.done.min(row.total) * 100)
                .checked_div(row.total)
                .unwrap_or(0) as i32;
            let eta = if row.running {
                transfer_eta(row.done, row.total, row.speed_bps)
                    .map(format_eta)
                    .unwrap_or_default()
            } else {
                String::new()
            };
            list.push(serde_json::json!({
                "jobId": row.job_id,
                "operationId": row.operation_id.clone().unwrap_or_default(),
                "name": transfer_label(&row.request),
                "target": row.request.destination,
                "cut": row.request.cut,
                "running": row.running,
                "paused": row.paused,
                "done": row.done,
                "total": row.total,
                "percent": percent,
                "speed": row.speed,
                "eta": eta,
                "current": row.current,
            }));
        }
        let json = serde_json::Value::Array(list).to_string();
        let speed = if summary.combined_bps > 0.0 {
            format_speed(summary.combined_bps)
        } else {
            String::new()
        };
        if self.active_transfer_targets != summary.targets {
            self.set_active_transfer_targets(summary.targets);
        }
        if self.transfer_count != summary.count {
            self.set_transfer_count(summary.count);
        }
        if self.transfer_running_count != summary.running_count {
            self.set_transfer_running_count(summary.running_count);
        }
        if self.transfer_paused_count != summary.paused_count {
            self.set_transfer_paused_count(summary.paused_count);
        }
        if self.transfer_done_bytes != summary.done_bytes {
            self.set_transfer_done_bytes(summary.done_bytes);
        }
        if self.transfer_total_bytes != summary.total_bytes {
            self.set_transfer_total_bytes(summary.total_bytes);
        }
        if self.transfers_json != json {
            self.set_transfers_json(json);
        }
        if self.transfer_speed != speed {
            self.set_transfer_speed(speed);
        }
    }

    /// One running transfer reported back: write its status-center row from
    /// the row's own provenance, free the busy count and drop the row. The
    /// global progress row belongs to the non-transfer operations, so it is
    /// left alone here.
    pub(super) fn finish_transfer_row(
        &mut self,
        job_id: u64,
        error: Option<String>,
        cancelled: bool,
    ) {
        let Some(position) = self
            .transfer_rows
            .iter()
            .position(|row| row.job_id == job_id)
        else {
            return;
        };
        let row = self.transfer_rows.remove(position);
        let kind = if row.request.cut { "move" } else { "copy" };

        let active = (self.active_operations - 1).max(0);
        self.active_operations = active;
        self.set_busy(active > 0);

        let (record_id, retryable) = self.record_operation_row(
            kind,
            error.as_deref(),
            cancelled,
            row.started_at,
            row.label.clone(),
            row.retry.clone(),
        );

        let kind_value = kind.to_owned();
        if cancelled {
            self.set_status("Transfer cancelled".to_owned());
            self.emit_operation_finished(kind_value, String::default());
        } else if let Some(message) = error {
            let target_paths =
                transfer_target_paths(&row.request.sources, &row.request.destination);
            self.set_last_error(message.to_owned());
            if !self.emit_in_use_if_locked(
                record_id,
                kind,
                &target_paths,
                &message,
                retryable,
            ) {
                self.emit_operation_failed(kind_value, message);
            }
        } else {
            self.set_status(success_message(kind).to_owned());
            self.emit_operation_finished(kind_value, String::default());
        }
        self.publish_transfers();
    }


    pub(super) fn pause_transfer_impl(&mut self, job_id: i64) {
        let changed = {
            let rust = &mut *self;
            let Some(row) = rust
                .transfer_rows
                .iter_mut()
                .find(|row| row.job_id == job_id as u64)
            else {
                return;
            };
            let Some(operation) = row.operation_id.clone() else {
                return;
            };
            // `false` means the transfer returned between the click and here;
            // its row is about to disappear with the Finished event anyway.
            if service::pause_transfer(&operation) {
                row.paused = true;
                row.speed = String::new();
                row.speed_bps = 0.0;
                row.speed_sample = None;
                true
            } else {
                false
            }
        };
        if changed {
            self.publish_transfers();
        }
    }


    pub(super) fn resume_transfer_impl(&mut self, job_id: i64) {
        let changed = {
            let rust = &mut *self;
            let Some(row) = rust
                .transfer_rows
                .iter_mut()
                .find(|row| row.job_id == job_id as u64)
            else {
                return;
            };
            let Some(operation) = row.operation_id.clone() else {
                return;
            };
            if service::resume_transfer(&operation) {
                row.paused = false;
                true
            } else {
                false
            }
        };
        if changed {
            self.publish_transfers();
        }
    }


    pub(super) fn cancel_transfer_impl(&mut self, job_id: i64) {
        let rust = &mut *self;
        let Some(row) = rust
            .transfer_rows
            .iter()
            .find(|row| row.job_id == job_id as u64)
        else {
            return;
        };
        let Some(operation) = row.operation_id.clone() else {
            return;
        };
        // The engine notices at its next checkpoint and returns `Cancelled`,
        // whose Finished event reports it as neither success nor failure.
        service::cancel_transfer(&operation);
    }


    pub(super) fn apply_transfer_speed_limit_impl(&mut self, kib_per_second: i32) {
        let kib = (kib_per_second.max(0) as u64).min(MAX_SPEED_LIMIT_KIB);

        // Applied first: the limit is in force for this session even when the
        // settings file cannot be written.
        service::set_transfer_speed_limit((kib > 0).then_some(kib * 1024));
        self.set_transfer_speed_limit(kib as i32);

        if let Ok(mut settings) = dae_core::settings::load_settings()
            && settings.transfer.speed_limit_kib != kib
        {
            settings.transfer.speed_limit_kib = kib;
            if let Err(error) = dae_core::settings::save_settings(settings) {
                log::warn!(
                    target: "dae::workspace",
                    "could not persist the transfer limit: {error}"
                );
            }
        }
    }

    pub(super) fn apply_preserve_copy_metadata_impl(&mut self, preserve: bool) {
        self.set_preserve_copy_metadata(preserve);
        if let Ok(mut settings) = dae_core::settings::load_settings()
            && settings.transfer.preserve_metadata != preserve
        {
            settings.transfer.preserve_metadata = preserve;
            if let Err(error) = dae_core::settings::save_settings(settings) {
                log::warn!(
                    target: "dae::workspace",
                    "could not persist the copy metadata policy: {error}"
                );
            }
        }
    }

    pub(super) fn apply_verify_after_copy_impl(&mut self, enabled: bool) {
        self.set_verify_after_copy(enabled);
        if let Ok(mut settings) = dae_core::settings::load_settings()
            && settings.transfer.verify_after_copy != enabled
        {
            settings.transfer.verify_after_copy = enabled;
            if let Err(error) = dae_core::settings::save_settings(settings) {
                log::warn!(
                    target: "dae::workspace",
                    "could not persist the verify-after-copy policy: {error}"
                );
            }
        }
    }

    pub(super) fn apply_transfer_queue_mode_impl(&mut self, mode: String) {
        let parsed = dae_core::fs::jobs::QueueMode::from_str_lossy(&mode);
        let canonical = parsed.as_str().to_owned();
        self.set_transfer_queue_mode(canonical.clone());
        if let Some(scheduler) = &self.transfer_scheduler {
            scheduler.set_queue_mode(parsed);
        }
        if let Ok(mut settings) = dae_core::settings::load_settings()
            && settings.transfer.queue_mode != canonical
        {
            settings.transfer.queue_mode = canonical;
            if let Err(error) = dae_core::settings::save_settings(settings) {
                log::warn!(
                    target: "dae::workspace",
                    "could not persist the transfer queue mode: {error}"
                );
            }
        }
    }

    /// Retries a failed copy or move in an elevated copy of this binary.
    ///
    /// The record's own retry payload is the job: the same sources, the same
    /// destination, and `Replace` because the failed attempt may have left part
    /// of the tree at the target.
    pub(super) fn elevate_operation_impl(&mut self, id: String) {
        let id = id.to_string();
        let Some(record) = self.operations.iter().find(|record| record.id == id) else {
            return;
        };

        if !record.elevatable {
            return;
        }

        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&record.retry) else {
            return;
        };
        if payload["kind"].as_str() != Some("transfer") {
            return;
        }

        let paths: Vec<String> = payload["paths"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let destination = payload["destination"].as_str().unwrap_or_default().to_owned();
        let cut = payload["cut"].as_bool().unwrap_or(false);
        let retry = record.retry.clone();

        if paths.is_empty() || destination.is_empty() {
            return;
        }

        let request = TransferRequest {
            sources: paths.clone(),
            destination: destination.clone(),
            cut,
            resume: false,
            spends_clipboard: false,
        };
        let job = dae_core::fs::elevated::ElevatedJob {
            kind: if cut { "move" } else { "copy" }.to_owned(),
            sources: paths
                .into_iter()
                .map(|path| TransferItem {
                    path,
                    on_conflict: ConflictAction::Replace,
                })
                .collect(),
            destination: Some(destination),
            rate_limit: service::transfer_speed_limit(),
            preserve_metadata: self.preserve_copy_metadata,
        };

        // The elevated child reports progress and answers pause/cancel under
        // this id, exactly like an in-process transfer, so the same row and
        // its buttons work. `run_elevated` registers the control under it.
        let operation = operation_id();
        let job_id = {
            let rust = &mut *self;
            rust.next_local_job += 1;
            rust.next_local_job
        };
        {
            let rust = &mut *self;
            let mut row = TransferRow::new(job_id, request);
            row.running = true;
            row.operation_id = Some(operation.clone());
            row.label = if cut {
                "Moving as administrator…"
            } else {
                "Copying as administrator…"
            }
            .to_owned();
            // The same payload can be retried again if this attempt fails.
            row.retry = retry;
            rust.transfer_rows.push(row);
            rust.active_operations += 1;
        }
        self.set_busy(true);
        self.publish_transfers();

        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        // Not `dispatch`: an elevated transfer owns its row directly (it never
        // went through the scheduler), so its completion settles the row too.
        runtime::spawn(async move {
            let outcome = match service::run_elevated(job, host, operation).await {
                Ok(()) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            };
            thread.invoke_mut(move |workspace| {
                workspace
                    .finish_transfer_row(job_id, outcome.error, outcome.cancelled);
            });
        });
    }

    /// Renders one lifecycle event from the core's job scheduler. The rules
    /// (queue order, conflict answers, resume) live in `fs::jobs`; everything
    /// here is presentation plus the shell-owned clipboard and retry payload.
    /// Every event names its job, so several transfers can be on screen at
    /// once without their rows crossing.
    pub(super) fn apply_job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Accepted { job_id, request } => {
                self.transfer_rows
                    .push(TransferRow::new(job_id, request));
                self.publish_transfers();
                self.publish_queue();
            }
            JobEvent::ConflictPrompt {
                job_id,
                conflict,
                index,
                total,
                cut,
            } => {
                // Render the payload once, on arrival; the prompt is frozen
                // until the dialog reaches this job's turn.
                let prompt = PendingPrompt {
                    job_id,
                    index,
                    total,
                    cut,
                    name: conflict.name.clone(),
                    source_category: glyph_category(conflict.source_kind).to_owned(),
                    source_detail: conflict_detail(
                        conflict.source_kind,
                        &conflict.name,
                        conflict.source_size,
                        conflict.source_modified_at,
                    ),
                    source_path: conflict.source_path.clone(),
                    target_category: glyph_category(conflict.target_kind).to_owned(),
                    target_detail: conflict_detail(
                        conflict.target_kind,
                        &conflict.name,
                        conflict.target_size,
                        conflict.target_modified_at,
                    ),
                    target_path: conflict.target_path.clone(),
                };
                {
                    let rust = &mut *self;
                    match rust
                        .pending_conflicts
                        .iter()
                        .position(|prompt| prompt.job_id == job_id)
                    {
                        // The job on screen advanced to its next collision.
                        Some(at) => rust.pending_conflicts[at] = prompt,
                        // A new job's prompt waits behind the one on screen.
                        None => rust.pending_conflicts.push(prompt),
                    }
                }
                self.show_conflict_head();
            }
            JobEvent::Started {
                job_id,
                operation_id,
                request,
            } => {
                self.forget_pending_conflict(job_id);
                // A copy clipboard stays available so the same selection can
                // be pasted into several directories; a cut is spent here,
                // once, as the move it was waiting for finally starts.
                if request.spends_clipboard {
                    self.clear_clipboard_impl();
                }
                let retry = transfer_retry_json(&request);
                {
                    let rust = &mut *self;
                    if !rust.transfer_rows.iter().any(|row| row.job_id == job_id) {
                        rust.transfer_rows
                            .push(TransferRow::new(job_id, request.clone()));
                    }
                    let row = rust
                        .transfer_rows
                        .iter_mut()
                        .find(|row| row.job_id == job_id)
                        .expect("row just ensured");
                    row.running = true;
                    // One id for the whole transfer: the core registers a
                    // control under it so pause, cancel and the limit all
                    // reach the running operation.
                    row.operation_id = Some(operation_id);
                    row.started_at = now_millis();
                    row.label = if request.cut { "Moving…" } else { "Copying…" }.to_owned();
                    row.retry = retry;
                }
                let active = self.active_operations + 1;
                self.active_operations = active;
                self.set_busy(true);
                self.publish_transfers();
            }
            JobEvent::Finished {
                job_id,
                error,
                cancelled,
                ..
            } => {
                self.finish_transfer_row(
                    job_id,
                    error.map(|error| friendly_error(&error)),
                    cancelled,
                );
                self.publish_queue();
            }
            JobEvent::CheckFailed { job_id, cut, error } => {
                // Nothing was copied and no busy count was taken: drop the
                // row and report the failure the way a copy would have, but
                // without `settle_operation` — decrementing there would clear
                // the progress row of whatever else is running.
                let removed = {
                    let rust = &mut *self;
                    rust.transfer_rows
                        .iter()
                        .position(|row| row.job_id == job_id)
                        .map(|position| rust.transfer_rows.remove(position))
                };
                let message = friendly_error(&error);
                self.forget_pending_conflict(job_id);
                self.set_last_error(message.to_owned());
                let kind = if cut { "move" } else { "copy" };
                let target_paths = removed
                    .as_ref()
                    .map(|row| {
                        transfer_target_paths(&row.request.sources, &row.request.destination)
                    })
                    .unwrap_or_default();
                let retry = removed
                    .as_ref()
                    .map(|row| transfer_retry_json(&row.request))
                    .unwrap_or_default();
                let (record_id, retryable) = if !retry.is_empty() {
                    self.record_operation_row(
                        kind,
                        Some(&message),
                        false,
                        now_millis(),
                        removed
                            .as_ref()
                            .map(|row| row.label.clone())
                            .filter(|label| !label.is_empty())
                            .unwrap_or_else(|| {
                                if cut { "Moving…" } else { "Copying…" }.to_owned()
                            }),
                        retry,
                    )
                } else {
                    (String::new(), false)
                };
                if !self.emit_in_use_if_locked(
                    record_id,
                    kind,
                    &target_paths,
                    &message,
                    retryable,
                ) {
                    self.emit_operation_failed(kind.to_owned(), message);
                }
                self.publish_transfers();
                self.publish_queue();
            }
        }
    }

    pub(super) fn clear_conflict(&mut self) {
        self.set_conflict_job_id(0);
        self.set_conflict_waiting(0);
        self.set_conflict_index(0);
        self.set_conflict_total(0);
        self.set_conflict_name(String::new());
        self.set_conflict_cut(false);
        self.set_conflict_source_category(String::new());
        self.set_conflict_source_detail(String::new());
        self.set_conflict_source_path(String::new());
        self.set_conflict_target_category(String::new());
        self.set_conflict_target_detail(String::new());
        self.set_conflict_target_path(String::new());
    }

    /// Drops the prompt `job_id` is waiting on and repaints the dialog from
    /// the front of the list — the next job's question when one waits, an
    /// empty dialog when none does.
    pub(super) fn forget_pending_conflict(&mut self, job_id: u64) {
        self.pending_conflicts
            .retain(|prompt| prompt.job_id != job_id);
        self.show_conflict_head();
    }

    /// Paints the dialog from the front of the pending list. A prompt that
    /// waited behind another job is already rendered; this only copies it
    /// onto the properties.
    pub(super) fn show_conflict_head(&mut self) {
        let (head, waiting) = {
            let rust = &mut *self;
            let waiting = rust.pending_conflicts.len().saturating_sub(1) as i32;
            (rust.pending_conflicts.first().cloned(), waiting)
        };
        let Some(head) = head else {
            self.clear_conflict();
            return;
        };
        self.set_conflict_waiting(waiting);
        self.set_conflict_job_id(head.job_id as i64);
        self.set_conflict_index(head.index as i32 + 1);
        self.set_conflict_total(head.total as i32);
        self.set_conflict_name(head.name.to_owned());
        self.set_conflict_cut(head.cut);
        self.set_conflict_source_category(head.source_category.to_owned());
        self.set_conflict_source_detail(head.source_detail.to_owned());
        self.set_conflict_source_path(head.source_path.to_owned());
        self.set_conflict_target_category(head.target_category.to_owned());
        self.set_conflict_target_detail(head.target_detail.to_owned());
        self.set_conflict_target_path(head.target_path.to_owned());
    }

    /// Records the answer for the job's conflict on screen; the core moves
    /// to its next one or runs the batch. Its reply — the next prompt or
    /// `Started` — repaints the dialog, so nothing is removed here.
    pub(super) fn resolve_conflict_impl(
        &mut self,
        job_id: i64,
        action: String,
        apply_to_all: bool,
    ) {
        let Some(action) = conflict_action(&action.to_string()) else {
            return;
        };
        if job_id <= 0 {
            return;
        }
        self.scheduler()
            .answer(job_id as u64, action, apply_to_all);
    }

    /// Closes the question for that job and transfers nothing: the
    /// destination stays untouched, the job's row goes with it, and the
    /// queue advances. A prompt waiting behind moves onto the screen;
    /// running transfers are untouched — their cancel goes through the
    /// operation's control.
    pub(super) fn cancel_conflict_impl(&mut self, job_id: i64) {
        if job_id <= 0 {
            return;
        }
        let job_id = job_id as u64;
        {
            let rust = &mut *self;
            // A job still in its pre-run phase — checking or asking — can
            // be dismissed; a running row is not this command's to touch.
            rust.transfer_rows
                .retain(|row| row.running || row.job_id != job_id);
            rust.pending_conflicts
                .retain(|prompt| prompt.job_id != job_id);
        }
        self.scheduler().dismiss(job_id);
        self.show_conflict_head();
        self.publish_transfers();
        self.publish_queue();
    }
}
