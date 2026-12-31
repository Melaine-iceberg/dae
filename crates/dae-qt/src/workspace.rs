//! The command surface QML calls.
//!
//! Every file operation is a `dae_core::fs::service` call. This module does
//! three shell-only things around them: it owns the Tokio runtime, it turns
//! the core's `Host` events into queued Qt property updates, and it holds the
//! bits of state that belong to a *shell* rather than to the file system —
//! the in-app clipboard and its system mirror, the last accent reading, and
//! the cached terminal typography.
//!
//! Calls return immediately. The outcome arrives as `operationFinished` or
//! `operationFailed`, which is what lets the QML side keep painting during a
//! large copy instead of blocking on an `invoke`.

use std::sync::Arc;

use qtbridge::{QmlElement, qobject};
#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
use dae_core::fs::jobs::JobScheduler;
use dae_core::fs::service;

use crate::operation_model::{OperationRecord, publish_operations};
use crate::platform;

#[cxx::bridge]
pub mod ffi {
    unsafe extern "C++" {
        include!("drag.h");
        #[namespace = "dae_qt"]
        #[rust_name = "start_file_drag"]
        fn dae_qt_start_file_drag_rs(
            paths: &[String],
            actions: i32,
            signal: &str,
            count: i32,
            verdict: &str,
            ink: &str,
            canvas: &str,
        ) -> bool;

        #[namespace = "dae_qt"]
        #[rust_name = "local_drop_paths"]
        fn dae_qt_local_drop_paths(urls: &[String]) -> Vec<String>;

        include!("clipboard.h");
        #[namespace = "dae_qt"]
        #[rust_name = "set_clipboard_text"]
        fn dae_qt_set_clipboard_text_rs(text: &str);
        #[namespace = "dae_qt"]
        #[rust_name = "clipboard_has_payload"]
        fn dae_qt_clipboard_has_payload() -> bool;
        #[namespace = "dae_qt"]
        #[rust_name = "read_clipboard_payload"]
        fn dae_qt_read_clipboard_payload_rs(out: &mut Vec<u8>) -> u8;

        include!("platform_watch.h");
        #[namespace = "dae_qt"]
        #[rust_name = "install_theme_watcher"]
        fn dae_qt_install_theme_watcher();
        #[namespace = "dae_qt"]
        #[rust_name = "schedule_memory_trim"]
        fn dae_qt_schedule_memory_trim(delay_ms: i32);
    }

    extern "Rust" {
        /// Called by the Qt style-hint watcher on the GUI thread.
        #[namespace = "dae_qt"]
        fn dae_qt_theme_changed(dark: bool);

        /// Called from a single-shot idle timer on the GUI thread to return
        /// free mimalloc pages back to the OS.
        #[namespace = "dae_qt"]
        fn dae_qt_run_memory_trim();

        /// Called by the main window's native filter when Windows broadcasts
        /// a personalization or DWM colourization change.
        #[namespace = "dae_qt"]
        fn dae_qt_system_settings_changed();

        /// Called by the main window's native filter after a volume arrival or
        /// removal, once the C++ debounce has collapsed the burst.
        #[namespace = "dae_qt"]
        fn dae_qt_system_volumes_changed();

        /// Whether any path has no local file behind it, so the drag must be
        /// built as a virtual file (`FileGroupDescriptorW` + `FileContents` on
        /// Windows, lazy `QMimeData` materialization on Linux).
        /// Called from the drag bridge before it picks a drag implementation.
        #[namespace = "dae_qt"]
        fn dae_qt_virtual_drag_needed(paths: &[String]) -> bool;

        /// Runs the OLE drag loop for virtual entries and returns the effect
        /// the target performed. `bitmap` is an `HBITMAP` the C++ side owns.
        #[namespace = "dae_qt"]
        fn dae_qt_start_virtual_drag_rs(
            paths: &[String],
            actions: i32,
            bitmap: u64,
            offset_x: i32,
            offset_y: i32,
            width: i32,
            height: i32,
        ) -> i32;

        /// Clears the previous Linux virtual drag's staging directory before
        /// starting a new drag without writing anything yet.
        #[namespace = "dae_qt"]
        fn dae_qt_prepare_virtual_drag_rs();

        /// Materializes virtual/remote paths on demand when a Linux drop target
        /// requests `text/uri-list` or `application/vnd.portal.filetransfer`.
        #[namespace = "dae_qt"]
        fn dae_qt_materialize_virtual_drag_rs(paths: &[String]) -> Vec<String>;

        /// Removes the active Linux virtual drag staging directory on quit.
        #[namespace = "dae_qt"]
        fn dae_qt_cleanup_virtual_drag_rs();

        /// True when `org.freedesktop.portal.FileTransfer` is reachable.
        #[namespace = "dae_qt"]
        fn dae_qt_portal_file_transfer_available_rs() -> bool;

        /// Starts a Portal `FileTransfer` session for `local_paths` and returns
        /// the transfer key, or an empty string if unavailable/failed.
        #[namespace = "dae_qt"]
        fn dae_qt_start_portal_file_transfer_rs(local_paths: &[String]) -> String;
    }
}

/// The C++ side of `QStyleHints::colorSchemeChanged`.
fn dae_qt_theme_changed(dark: bool) {
    crate::system_watch::theme_changed(dark);
}

fn dae_qt_run_memory_trim() {
    let _ = crate::allocator::trim_now();
}

/// The native filter's `WM_SETTINGCHANGE` / `WM_DWMCOLORIZATIONCOLORCHANGED`
/// hand-off; only Windows calls it, the other platforms define a no-op.
fn dae_qt_system_settings_changed() {
    crate::system_watch::settings_changed();
}

/// The native filter's debounced `WM_DEVICECHANGE` hand-off.
fn dae_qt_system_volumes_changed() {
    crate::system_watch::volumes_changed();
}

#[cfg(any(windows, target_os = "linux"))]
fn dae_qt_virtual_drag_needed(paths: &[String]) -> bool {
    crate::virtual_file::needs_virtual_data_object(paths)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn dae_qt_virtual_drag_needed(_paths: &[String]) -> bool {
    false
}

#[cfg(windows)]
fn dae_qt_start_virtual_drag_rs(
    paths: &[String],
    actions: i32,
    bitmap: u64,
    offset_x: i32,
    offset_y: i32,
    width: i32,
    height: i32,
) -> i32 {
    crate::virtual_file::start_drag(paths, actions, bitmap, offset_x, offset_y, width, height)
}

/// Only Windows has an OLE virtual-file drag; the other platforms use their own path.
#[cfg(not(windows))]
fn dae_qt_start_virtual_drag_rs(
    _paths: &[String],
    _actions: i32,
    _bitmap: u64,
    _offset_x: i32,
    _offset_y: i32,
    _width: i32,
    _height: i32,
) -> i32 {
    0
}

#[cfg(target_os = "linux")]
fn dae_qt_prepare_virtual_drag_rs() {
    crate::virtual_file::prepare_drag();
}

#[cfg(not(target_os = "linux"))]
fn dae_qt_prepare_virtual_drag_rs() {}

#[cfg(target_os = "linux")]
fn dae_qt_materialize_virtual_drag_rs(paths: &[String]) -> Vec<String> {
    crate::virtual_file::materialize_drag(paths)
}

#[cfg(not(target_os = "linux"))]
fn dae_qt_materialize_virtual_drag_rs(_paths: &[String]) -> Vec<String> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn dae_qt_cleanup_virtual_drag_rs() {
    crate::virtual_file::cleanup_drag();
}

#[cfg(not(target_os = "linux"))]
fn dae_qt_cleanup_virtual_drag_rs() {}

#[cfg(target_os = "linux")]
fn dae_qt_portal_file_transfer_available_rs() -> bool {
    crate::virtual_file::portal_file_transfer_available()
}

#[cfg(not(target_os = "linux"))]
fn dae_qt_portal_file_transfer_available_rs() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn dae_qt_start_portal_file_transfer_rs(local_paths: &[String]) -> String {
    crate::virtual_file::start_portal_file_transfer(local_paths).unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
fn dae_qt_start_portal_file_transfer_rs(_local_paths: &[String]) -> String {
    String::new()
}

mod actions;
mod clipboard;
mod connections;
mod operations;
#[cfg(test)]
mod tests;
mod transfers;

use actions::*;
use operations::*;
use transfers::*;

macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(#[allow(dead_code)]
        pub(super) fn $setter(&mut self, value: $ty) {
            self.$field = value;
            self.$notify();
        })*
    };
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod workspace_impl {
    use super::*;

    pub struct Workspace {
        pub(super) status: String,
        pub(super) last_error: String,
        pub(super) busy: bool,
        pub(super) can_undo: bool,
        pub(super) can_redo: bool,
        pub(super) progress_title: String,
        pub(super) progress_label: String,
        pub(super) progress_done: f64,
        pub(super) progress_total: f64,
        pub(super) progress_kind: String,
        pub(super) operation_active: bool,
        pub(super) conflict_index: i32,
        pub(super) conflict_total: i32,
        pub(super) conflict_name: String,
        pub(super) conflict_cut: bool,
        pub(super) conflict_source_category: String,
        pub(super) conflict_source_detail: String,
        pub(super) conflict_source_path: String,
        pub(super) conflict_target_category: String,
        pub(super) conflict_target_detail: String,
        pub(super) conflict_target_path: String,
        pub(super) conflict_job_id: i64,
        pub(super) conflict_waiting: i32,
        /// Each asking job's frozen conflict prompt, in the order their prompts
        /// arrived. The head is the question on screen; the rest wait untouched
        /// until their turn, so several jobs can ask at once without their
        /// collisions interleaving on one dialog.
        pub(super) pending_conflicts: Vec<PendingPrompt>,
        pub(super) queued_transfers: Vec<String>,
        pub(super) queued_transfer_paths: Vec<String>,
        pub(super) active_transfer_targets: Vec<String>,
        pub(super) transfers_json: String,
        pub(super) transfer_count: i32,
        pub(super) transfer_running_count: i32,
        pub(super) transfer_paused_count: i32,
        pub(super) transfer_done_bytes: f64,
        pub(super) transfer_total_bytes: f64,
        pub(super) transfer_speed_limit: i32,
        /// Linux local copies/cross-device moves preserve ACLs, xattrs and
        /// nanosecond timestamps; disabling trades those for faster small files.
        pub(super) preserve_copy_metadata: bool,
        pub(super) verify_after_copy: bool,
        pub(super) transfer_queue_mode: String,
        pub(super) transfer_speed: String,
        /// One row per accepted transfer — checking, answering conflicts or
        /// running. The scheduler addresses them by job id; an elevated retry
        /// owns a row too, under a local id the scheduler never mints.
        pub(super) transfer_rows: Vec<TransferRow>,
        /// Ids for rows the shell creates itself (elevated retries). Starts far
        /// above the scheduler's counter so the two never collide.
        pub(super) next_local_job: u64,
        /// Copies and moves are queued and answered by the core's job scheduler;
        /// this shell only submits requests and renders its events. Created on
        /// first use, when a Qt thread exists to route the events back through.
        pub(super) transfer_scheduler: Option<Arc<JobScheduler>>,
        /// Cancellation scope for the running "calculate size" pass.
        pub(super) size_scope: dae_core::scheduler::TaskScope,
        /// Monotonic generation guarding `finish_size_scan` against stale or cancelled passes.
        pub(super) size_scan_generation: u64,
        /// True while a folder size calculation started by `measure_folders` is active.
        pub(super) size_scanning: bool,
        /// Status-center history, oldest first.
        pub(super) operations: Vec<OperationRecord>,
        pub(super) drive_capabilities: String,
        pub(super) external_archive_formats: String,
        pub(super) custom_actions_json: String,
        pub(super) operation_count: i32,
        pub(super) operations_revision: i32,
        pub(super) failure_count: i32,
        /// When each running operation began, with the label it showed. A stack
        /// rather than a map: operations legitimately overlap (a background size
        /// scan during a copy), and the newest start is the one finishing next.
        pub(super) operation_starts: Vec<(u64, String)>,
        /// The retry payload for the operation about to start. `extractArchive`
        /// and a transfer set it immediately after `beginOperation`; finishing the
        /// operation consumes it.
        pub(super) retry_hint: Option<String>,
        pub(super) clipboard_mode: String,
        pub(super) clipboard_paths: Vec<String>,
        pub(super) clipboard_pastable: bool,
        /// The exact paths this shell last put on the system clipboard. A paste
        /// compares against it to tell its own list from files another app copied.
        pub(super) system_clipboard_paths: Vec<String>,
        /// The system's clipboard counter when the mirror was last written or
        /// refreshed; a different counter means another app changed it since.
        pub(super) system_clipboard_sequence: u32,
        /// Bumped whenever the clipboard changes, so a refresh that was already
        /// in flight cannot overwrite a newer copy.
        pub(super) clipboard_generation: u64,
        pub(super) accent: String,
        pub(super) system_dark: bool,
        pub(super) home_directory: String,
        pub(super) terminal_font_size: i32,
        pub(super) terminal_line_height: f64,
        pub(super) terminal_font_family: String,
        pub(super) shortcuts_json: String,
        pub(super) log_directory: String,
        pub(super) crash_dump_directory: String,
        pub(super) search_index_available: bool,
        pub(super) open_with_picker_supported: bool,
        pub(super) default_manager_supported: bool,
        pub(super) default_manager_is_default: bool,
        pub(super) default_manager_is_registered: bool,
        pub(super) default_manager_detail: String,
        pub(super) default_manager_error: String,
        pub(super) default_manager_busy: bool,
        pub(super) active_operations: i32,
        pub(super) non_transfer_operations: i32,
    }

    impl Default for Workspace {
        fn default() -> Self {
            // The connection and cloud registries are file/keychain backed; the
            // sidebar and the connect dialogs read them through this same store.
            crate::init_stores();
            let settings = dae_core::settings::load_settings().unwrap_or_default();
            let home = service::get_home_directory().unwrap_or_default();
            let operations = load_operations();
            let (operation_count, operations_revision) = publish_operations(&operations);

            // The limit is process-wide and lives in the core, so a transfer that
            // starts before the settings panel is ever opened still obeys it.
            let transfer_speed_limit = settings.transfer.speed_limit_kib.min(MAX_SPEED_LIMIT_KIB) as i32;
            service::set_transfer_speed_limit(
                (transfer_speed_limit > 0).then_some(transfer_speed_limit as u64 * 1024),
            );

            Self {
                status: String::new(),
                last_error: String::new(),
                busy: false,
                can_undo: false,
                can_redo: false,
                progress_title: String::new(),
                progress_label: String::new(),
                progress_done: 0.0,
                progress_total: 0.0,
                progress_kind: String::new(),
                operation_active: false,
                conflict_index: 0,
                conflict_total: 0,
                conflict_name: String::new(),
                conflict_cut: false,
                conflict_source_category: String::new(),
                conflict_source_detail: String::new(),
                conflict_source_path: String::new(),
                conflict_target_category: String::new(),
                conflict_target_detail: String::new(),
                conflict_target_path: String::new(),
                conflict_job_id: 0,
                conflict_waiting: 0,
                pending_conflicts: Vec::new(),
                queued_transfers: Vec::new(),
                queued_transfer_paths: Vec::new(),
                active_transfer_targets: Vec::new(),
                transfers_json: "[]".to_owned(),
                transfer_count: 0,
                transfer_running_count: 0,
                transfer_paused_count: 0,
                transfer_done_bytes: 0.0,
                transfer_total_bytes: 0.0,
                transfer_speed_limit,
                preserve_copy_metadata: settings.transfer.preserve_metadata,
                verify_after_copy: settings.transfer.verify_after_copy,
                transfer_queue_mode: settings.transfer.queue_mode.clone(),
                transfer_speed: String::new(),
                transfer_rows: Vec::new(),
                next_local_job: 1_000_000_000,
                transfer_scheduler: None,
                custom_actions_json: custom_actions_json(),
                drive_capabilities: drive_capabilities_json(),
                external_archive_formats: external_archive_formats_json(),
                operation_count,
                operations_revision,
                failure_count: 0,
                size_scope: dae_core::scheduler::TaskScope::default(),
                size_scan_generation: 0,
                size_scanning: false,
                operations,
                operation_starts: Vec::new(),
                retry_hint: None,
                clipboard_mode: String::new(),
                clipboard_paths: Vec::new(),
                clipboard_pastable: false,
                system_clipboard_paths: Vec::new(),
                system_clipboard_sequence: 0,
                clipboard_generation: 0,
                accent: platform::accent_hex(),
                system_dark: crate::config::system_dark(),
                home_directory: home,
                terminal_font_size: settings.terminal.font_size as i32,
                terminal_line_height: settings.terminal.line_height as f64,
                terminal_font_family: settings.terminal.font_family.clone().unwrap_or_default(),
                shortcuts_json: shortcuts_json(&settings.shortcuts),
                log_directory: crate::logging::app_log_directory()
                    .to_string_lossy()
                    .into_owned(),
                crash_dump_directory: crate::crash::dump_directory()
                    .to_string_lossy()
                    .into_owned(),
                search_index_available: dae_core::fs::search_index::backend().is_some(),
                open_with_picker_supported: cfg!(any(target_os = "macos", target_os = "linux")),
                default_manager_supported: cfg!(any(target_os = "macos", target_os = "linux", windows)),
                default_manager_is_default: false,
                default_manager_is_registered: false,
                default_manager_detail: String::new(),
                default_manager_error: String::new(),
                default_manager_busy: false,
                active_operations: 0,
                non_transfer_operations: 0,
            }
        }
    }


    impl Workspace {
        qproperty!("externalArchiveFormats", Member = external_archive_formats, Notify = external_archive_formats_changed);
        qproperty!("driveCapabilities", Member = drive_capabilities, Notify = drive_capabilities_changed);
        qproperty!("customActionsJson", Member = custom_actions_json, Notify = custom_actions_json_changed);
        qproperty!("operationCount", Member = operation_count, Notify = operation_count_changed);
        qproperty!("operationsRevision", Member = operations_revision, Notify = operations_revision_changed);
        qproperty!("failureCount", Member = failure_count, Notify = failure_count_changed);
        qproperty!("status", Member = status, Notify = status_changed);
        qproperty!("lastError", Member = last_error, Notify = last_error_changed);
        qproperty!("busy", Member = busy, Notify = busy_changed);
        qproperty!("canUndo", Member = can_undo, Notify = can_undo_changed);
        qproperty!("canRedo", Member = can_redo, Notify = can_redo_changed);
        qproperty!("progressTitle", Member = progress_title, Notify = progress_title_changed);
        qproperty!("progressLabel", Member = progress_label, Notify = progress_label_changed);
        qproperty!("progressDone", Member = progress_done, Notify = progress_done_changed);
        qproperty!("progressTotal", Member = progress_total, Notify = progress_total_changed);
        qproperty!("progressKind", Member = progress_kind, Notify = progress_kind_changed);
        qproperty!("operationActive", Member = operation_active, Notify = operation_active_changed);
        qproperty!("conflictIndex", Member = conflict_index, Notify = conflict_index_changed);
        qproperty!("conflictTotal", Member = conflict_total, Notify = conflict_total_changed);
        qproperty!("conflictName", Member = conflict_name, Notify = conflict_name_changed);
        qproperty!("conflictCut", Member = conflict_cut, Notify = conflict_cut_changed);
        qproperty!("conflictSourceCategory", Member = conflict_source_category, Notify = conflict_source_category_changed);
        qproperty!("conflictSourceDetail", Member = conflict_source_detail, Notify = conflict_source_detail_changed);
        qproperty!("conflictSourcePath", Member = conflict_source_path, Notify = conflict_source_path_changed);
        qproperty!("conflictTargetCategory", Member = conflict_target_category, Notify = conflict_target_category_changed);
        qproperty!("conflictTargetDetail", Member = conflict_target_detail, Notify = conflict_target_detail_changed);
        qproperty!("conflictTargetPath", Member = conflict_target_path, Notify = conflict_target_path_changed);
        qproperty!("conflictJobId", Member = conflict_job_id, Notify = conflict_job_id_changed);
        qproperty!("conflictWaiting", Member = conflict_waiting, Notify = conflict_waiting_changed);
        qproperty!("queuedTransfers", Member = queued_transfers, Notify = queued_transfers_changed);
        qproperty!("queuedTransferPaths", Member = queued_transfer_paths, Notify = queued_transfer_paths_changed);
        qproperty!("activeTransferTargets", Member = active_transfer_targets, Notify = active_transfer_targets_changed);
        qproperty!("transfersJson", Member = transfers_json, Notify = transfers_json_changed);
        qproperty!("transferCount", Member = transfer_count, Notify = transfer_count_changed);
        qproperty!("transferRunningCount", Member = transfer_running_count, Notify = transfer_running_count_changed);
        qproperty!("transferPausedCount", Member = transfer_paused_count, Notify = transfer_paused_count_changed);
        qproperty!("transferDoneBytes", Member = transfer_done_bytes, Notify = transfer_done_bytes_changed);
        qproperty!("transferTotalBytes", Member = transfer_total_bytes, Notify = transfer_total_bytes_changed);
        qproperty!("transferSpeedLimit", Member = transfer_speed_limit, Notify = transfer_speed_limit_changed);
        qproperty!("preserveCopyMetadata", Member = preserve_copy_metadata, Notify = preserve_copy_metadata_changed);
        qproperty!("verifyAfterCopy", Member = verify_after_copy, Notify = verify_after_copy_changed);
        qproperty!("transferQueueMode", Member = transfer_queue_mode, Notify = transfer_queue_mode_changed);
        qproperty!("transferSpeed", Member = transfer_speed, Notify = transfer_speed_changed);
        qproperty!("clipboardMode", Member = clipboard_mode, Notify = clipboard_mode_changed);
        qproperty!("clipboardPaths", Member = clipboard_paths, Notify = clipboard_paths_changed);
        qproperty!("clipboardPastable", Member = clipboard_pastable, Notify = clipboard_pastable_changed);
        qproperty!("accent", Member = accent, Notify = accent_changed);
        qproperty!("systemDark", Member = system_dark, Notify = system_dark_changed);
        qproperty!("homeDirectory", Member = home_directory, Notify = home_directory_changed);
        qproperty!("terminalFontSize", Member = terminal_font_size, Notify = terminal_font_size_changed);
        qproperty!("terminalLineHeight", Member = terminal_line_height, Notify = terminal_line_height_changed);
        qproperty!("terminalFontFamily", Member = terminal_font_family, Notify = terminal_font_family_changed);
        qproperty!("shortcutsJson", Member = shortcuts_json, Notify = shortcuts_json_changed);
        qproperty!("logDirectory", Member = log_directory, Notify = log_directory_changed);
        qproperty!(
            "crashDumpDirectory",
            Member = crash_dump_directory,
            Notify = crash_dump_directory_changed
        );
        qproperty!("searchIndexAvailable", Member = search_index_available, Notify = search_index_available_changed);
        qproperty!("openWithPickerSupported", Member = open_with_picker_supported, Notify = open_with_picker_supported_changed);
        qproperty!("defaultManagerSupported", Member = default_manager_supported, Notify = default_manager_supported_changed);
        qproperty!("defaultManagerIsDefault", Member = default_manager_is_default, Notify = default_manager_is_default_changed);
        qproperty!("defaultManagerIsRegistered", Member = default_manager_is_registered, Notify = default_manager_is_registered_changed);
        qproperty!("defaultManagerDetail", Member = default_manager_detail, Notify = default_manager_detail_changed);
        qproperty!("defaultManagerError", Member = default_manager_error, Notify = default_manager_error_changed);
        qproperty!("defaultManagerBusy", Member = default_manager_busy, Notify = default_manager_busy_changed);

        #[qsignal]
        fn external_archive_formats_changed(&mut self);
        #[qsignal]
        fn drive_capabilities_changed(&mut self);
        #[qsignal]
        fn custom_actions_json_changed(&mut self);
        #[qsignal]
        fn operation_count_changed(&mut self);
        #[qsignal]
        fn operations_revision_changed(&mut self);
        #[qsignal]
        fn failure_count_changed(&mut self);
        #[qsignal]
        fn status_changed(&mut self);
        #[qsignal]
        fn last_error_changed(&mut self);
        #[qsignal]
        fn busy_changed(&mut self);
        #[qsignal]
        fn can_undo_changed(&mut self);
        #[qsignal]
        fn can_redo_changed(&mut self);
        #[qsignal]
        fn progress_title_changed(&mut self);
        #[qsignal]
        fn progress_label_changed(&mut self);
        #[qsignal]
        fn progress_done_changed(&mut self);
        #[qsignal]
        fn progress_total_changed(&mut self);
        #[qsignal]
        fn progress_kind_changed(&mut self);
        #[qsignal]
        fn operation_active_changed(&mut self);
        #[qsignal]
        fn conflict_index_changed(&mut self);
        #[qsignal]
        fn conflict_total_changed(&mut self);
        #[qsignal]
        fn conflict_name_changed(&mut self);
        #[qsignal]
        fn conflict_cut_changed(&mut self);
        #[qsignal]
        fn conflict_source_category_changed(&mut self);
        #[qsignal]
        fn conflict_source_detail_changed(&mut self);
        #[qsignal]
        fn conflict_source_path_changed(&mut self);
        #[qsignal]
        fn conflict_target_category_changed(&mut self);
        #[qsignal]
        fn conflict_target_detail_changed(&mut self);
        #[qsignal]
        fn conflict_target_path_changed(&mut self);
        #[qsignal]
        fn conflict_job_id_changed(&mut self);
        #[qsignal]
        fn conflict_waiting_changed(&mut self);
        #[qsignal]
        fn queued_transfers_changed(&mut self);
        #[qsignal]
        fn queued_transfer_paths_changed(&mut self);
        #[qsignal]
        fn active_transfer_targets_changed(&mut self);
        #[qsignal]
        fn transfers_json_changed(&mut self);
        #[qsignal]
        fn transfer_count_changed(&mut self);
        #[qsignal]
        fn transfer_running_count_changed(&mut self);
        #[qsignal]
        fn transfer_paused_count_changed(&mut self);
        #[qsignal]
        fn transfer_done_bytes_changed(&mut self);
        #[qsignal]
        fn transfer_total_bytes_changed(&mut self);
        #[qsignal]
        fn transfer_speed_limit_changed(&mut self);
        #[qsignal]
        fn preserve_copy_metadata_changed(&mut self);
        #[qsignal]
        fn verify_after_copy_changed(&mut self);
        #[qsignal]
        fn transfer_queue_mode_changed(&mut self);
        #[qsignal]
        fn transfer_speed_changed(&mut self);
        #[qsignal]
        fn clipboard_mode_changed(&mut self);
        #[qsignal]
        fn clipboard_paths_changed(&mut self);
        #[qsignal]
        fn clipboard_pastable_changed(&mut self);
        #[qsignal]
        fn accent_changed(&mut self);
        #[qsignal]
        fn system_dark_changed(&mut self);
        #[qsignal]
        fn home_directory_changed(&mut self);
        #[qsignal]
        fn terminal_font_size_changed(&mut self);
        #[qsignal]
        fn terminal_line_height_changed(&mut self);
        #[qsignal]
        fn terminal_font_family_changed(&mut self);
        #[qsignal]
        fn shortcuts_json_changed(&mut self);
        #[qsignal]
        fn log_directory_changed(&mut self);
        #[qsignal]
        fn crash_dump_directory_changed(&mut self);
        #[qsignal]
        fn search_index_available_changed(&mut self);
        #[qsignal]
        fn open_with_picker_supported_changed(&mut self);
        #[qsignal]
        fn default_manager_supported_changed(&mut self);
        #[qsignal]
        fn default_manager_is_default_changed(&mut self);
        #[qsignal]
        fn default_manager_is_registered_changed(&mut self);
        #[qsignal]
        fn default_manager_detail_changed(&mut self);
        #[qsignal]
        fn default_manager_error_changed(&mut self);
        #[qsignal]
        fn default_manager_busy_changed(&mut self);

        notifying_setters! {
            set_external_archive_formats(String) => external_archive_formats, external_archive_formats_changed;
            set_drive_capabilities(String) => drive_capabilities, drive_capabilities_changed;
            set_custom_actions_json(String) => custom_actions_json, custom_actions_json_changed;
            set_operation_count(i32) => operation_count, operation_count_changed;
            set_operations_revision(i32) => operations_revision, operations_revision_changed;
            set_failure_count(i32) => failure_count, failure_count_changed;
            set_status(String) => status, status_changed;
            set_last_error(String) => last_error, last_error_changed;
            set_busy(bool) => busy, busy_changed;
            set_can_undo(bool) => can_undo, can_undo_changed;
            set_can_redo(bool) => can_redo, can_redo_changed;
            set_progress_title(String) => progress_title, progress_title_changed;
            set_progress_label(String) => progress_label, progress_label_changed;
            set_progress_done(f64) => progress_done, progress_done_changed;
            set_progress_total(f64) => progress_total, progress_total_changed;
            set_progress_kind(String) => progress_kind, progress_kind_changed;
            set_operation_active(bool) => operation_active, operation_active_changed;
            set_conflict_index(i32) => conflict_index, conflict_index_changed;
            set_conflict_total(i32) => conflict_total, conflict_total_changed;
            set_conflict_name(String) => conflict_name, conflict_name_changed;
            set_conflict_cut(bool) => conflict_cut, conflict_cut_changed;
            set_conflict_source_category(String) => conflict_source_category, conflict_source_category_changed;
            set_conflict_source_detail(String) => conflict_source_detail, conflict_source_detail_changed;
            set_conflict_source_path(String) => conflict_source_path, conflict_source_path_changed;
            set_conflict_target_category(String) => conflict_target_category, conflict_target_category_changed;
            set_conflict_target_detail(String) => conflict_target_detail, conflict_target_detail_changed;
            set_conflict_target_path(String) => conflict_target_path, conflict_target_path_changed;
            set_conflict_job_id(i64) => conflict_job_id, conflict_job_id_changed;
            set_conflict_waiting(i32) => conflict_waiting, conflict_waiting_changed;
            set_queued_transfers(Vec<String>) => queued_transfers, queued_transfers_changed;
            set_queued_transfer_paths(Vec<String>) => queued_transfer_paths, queued_transfer_paths_changed;
            set_active_transfer_targets(Vec<String>) => active_transfer_targets, active_transfer_targets_changed;
            set_transfers_json(String) => transfers_json, transfers_json_changed;
            set_transfer_count(i32) => transfer_count, transfer_count_changed;
            set_transfer_running_count(i32) => transfer_running_count, transfer_running_count_changed;
            set_transfer_paused_count(i32) => transfer_paused_count, transfer_paused_count_changed;
            set_transfer_done_bytes(f64) => transfer_done_bytes, transfer_done_bytes_changed;
            set_transfer_total_bytes(f64) => transfer_total_bytes, transfer_total_bytes_changed;
            set_transfer_speed_limit(i32) => transfer_speed_limit, transfer_speed_limit_changed;
            set_preserve_copy_metadata(bool) => preserve_copy_metadata, preserve_copy_metadata_changed;
            set_verify_after_copy(bool) => verify_after_copy, verify_after_copy_changed;
            set_transfer_queue_mode(String) => transfer_queue_mode, transfer_queue_mode_changed;
            set_transfer_speed(String) => transfer_speed, transfer_speed_changed;
            set_clipboard_mode(String) => clipboard_mode, clipboard_mode_changed;
            set_clipboard_paths(Vec<String>) => clipboard_paths, clipboard_paths_changed;
            set_clipboard_pastable(bool) => clipboard_pastable, clipboard_pastable_changed;
            set_accent(String) => accent, accent_changed;
            set_system_dark(bool) => system_dark, system_dark_changed;
            set_home_directory(String) => home_directory, home_directory_changed;
            set_terminal_font_size(i32) => terminal_font_size, terminal_font_size_changed;
            set_terminal_line_height(f64) => terminal_line_height, terminal_line_height_changed;
            set_terminal_font_family(String) => terminal_font_family, terminal_font_family_changed;
            set_shortcuts_json(String) => shortcuts_json, shortcuts_json_changed;
            set_log_directory(String) => log_directory, log_directory_changed;
            set_crash_dump_directory(String) => crash_dump_directory, crash_dump_directory_changed;
            set_search_index_available(bool) => search_index_available, search_index_available_changed;
            set_open_with_picker_supported(bool) => open_with_picker_supported, open_with_picker_supported_changed;
            set_default_manager_supported(bool) => default_manager_supported, default_manager_supported_changed;
            set_default_manager_is_default(bool) => default_manager_is_default, default_manager_is_default_changed;
            set_default_manager_is_registered(bool) => default_manager_is_registered, default_manager_is_registered_changed;
            set_default_manager_detail(String) => default_manager_detail, default_manager_detail_changed;
            set_default_manager_error(String) => default_manager_error, default_manager_error_changed;
            set_default_manager_busy(bool) => default_manager_busy, default_manager_busy_changed;
        }

        #[qsignal]
        fn operation_finished(&mut self, kind: String, focus: String);
        #[qsignal]
        fn operation_failed(&mut self, kind: String, message: String);
        #[qsignal]
        fn operation_in_use(
            &mut self,
            record_id: String,
            kind: String,
            target_name: String,
            paths: Vec<String>,
            detail: String,
            holders_json: String,
            retryable: bool,
        );
        #[qsignal]
        fn compare_finished(&mut self, equal: bool);
        #[qsignal]
        fn checksum_verify_requested(&mut self, path: String);
        #[qsignal]
        fn folder_sizes_measured(&mut self, sizes: String);
        #[qsignal]
        fn file_holders_found(&mut self,

            request: String,

            report: String,

            error: String,);
        #[qsignal]
        fn process_ended(&mut self, pid: i32, ok: bool, message: String);
        #[qsignal]
        fn archive_password_required(&mut self,

            target: String,

            message: String,);
        #[qsignal]
        fn favorites_changed(&mut self);
        #[qsignal]
        fn places_changed(&mut self);
        #[qsignal]
        fn volumes_changed(&mut self);
        #[qsignal]
        fn connection_test_finished(&mut self, ok: bool, message: String);
        #[qsignal]
        fn connection_save_finished(&mut self,

            ok: bool,

            id: String,

            message: String,);
        #[qsignal]
        fn cloud_authorize_finished(&mut self, ok: bool, message: String);
        #[qsignal]
        fn connections_changed(&mut self);
        #[qsignal]
        fn drive_encryption_ready(&mut self, status: String);

        pub(super) fn emit_operation_finished(&mut self, kind: String, focus: String) {
            self.operation_finished(kind, focus);
        }
        pub(super) fn emit_operation_failed(&mut self, kind: String, message: String) {
            self.operation_failed(kind, message);
        }
        #[allow(clippy::too_many_arguments)]
        pub(super) fn emit_operation_in_use(
            &mut self,
            record_id: String,
            kind: String,
            target_name: String,
            paths: Vec<String>,
            detail: String,
            holders_json: String,
            retryable: bool,
        ) {
            self.operation_in_use(record_id, kind, target_name, paths, detail, holders_json, retryable);
        }
        pub(super) fn emit_compare_finished(&mut self, equal: bool) {
            self.compare_finished(equal);
        }
        pub(super) fn emit_checksum_verify_requested(&mut self, path: String) {
            self.checksum_verify_requested(path);
        }
        pub(super) fn emit_folder_sizes_measured(&mut self, sizes: String) {
            self.folder_sizes_measured(sizes);
        }
        pub(super) fn emit_file_holders_found(&mut self, request: String, report: String, error: String) {
            self.file_holders_found(request, report, error);
        }
        pub(super) fn emit_process_ended(&mut self, pid: i32, ok: bool, message: String) {
            self.process_ended(pid, ok, message);
        }
        pub(super) fn emit_archive_password_required(&mut self, target: String, message: String) {
            self.archive_password_required(target, message);
        }
        pub(super) fn emit_favorites_changed(&mut self) {
            self.favorites_changed();
        }
        pub(super) fn emit_places_changed(&mut self) {
            self.places_changed();
        }
        pub(super) fn emit_volumes_changed(&mut self) {
            self.volumes_changed();
        }
        pub(super) fn emit_connection_test_finished(&mut self, ok: bool, message: String) {
            self.connection_test_finished(ok, message);
        }
        pub(super) fn emit_connection_save_finished(&mut self, ok: bool, id: String, message: String) {
            self.connection_save_finished(ok, id, message);
        }
        pub(super) fn emit_cloud_authorize_finished(&mut self, ok: bool, message: String) {
            self.cloud_authorize_finished(ok, message);
        }
        pub(super) fn emit_connections_changed(&mut self) {
            self.connections_changed();
        }
        pub(super) fn emit_drive_encryption_ready(&mut self, status: String) {
            self.drive_encryption_ready(status);
        }

        #[qslot]

        fn eject_drive(&mut self, path: String) {
            self.eject_drive_impl(path)
        }

        #[qslot]

        fn unmount_drive(&mut self, path: String) {
            self.unmount_drive_impl(path)
        }

        #[qslot]

        fn mount_drive(&mut self, target: String) {
            self.mount_drive_impl(target)
        }

        #[qslot]

        fn unlock_drive(&mut self, device: String, passphrase: String) {
            self.unlock_drive_impl(device, passphrase)
        }

        #[qslot]

        fn lock_drive(&mut self, path: String) {
            self.lock_drive_impl(path)
        }

        #[qslot]

        fn format_drive(&mut self, path: String) {
            self.format_drive_impl(path)
        }

        #[qslot]

        fn open_storage_cleanup(&mut self) {
            self.open_storage_cleanup_impl()
        }

        #[qslot]

        fn drive_encryption_status(&mut self, path: String) {
            self.drive_encryption_status_impl(path)
        }

        #[qslot]

        fn open_previous_versions(&mut self, path: String) {
            self.open_previous_versions_impl(path)
        }

        #[qslot]

        fn volume_has_previous_versions(&self, path: String) -> bool {
            self.volume_has_previous_versions_impl(path)
        }

        #[qslot]

        fn custom_action_definitions(&self) -> String {
            self.custom_action_definitions_impl()
        }

        #[qslot]

        fn context_actions_for(
            &self,
            paths: Vec<String>,
            primary: String,
            is_dir: bool,
        ) -> String {
            self.context_actions_for_impl(paths, primary, is_dir)
        }

        #[qslot]

        fn invoke_context_action(&mut self, id: String, paths: Vec<String>) {
            self.invoke_context_action_impl(id, paths)
        }

        #[qslot]

        fn custom_actions_for(
            &mut self,
            paths: Vec<String>,
            directory: String,
        ) -> String {
            self.custom_actions_for_impl(paths, directory)
        }

        #[qslot]

        fn run_custom_action(
            &mut self,
            id: String,
            paths: Vec<String>,
            directory: String,
        ) {
            self.run_custom_action_impl(id, paths, directory)
        }

        #[qslot]

        fn share_supported(&mut self) -> bool {
            self.share_supported_impl()
        }

        #[qslot]

        fn share_paths(&self, paths: Vec<String>, handle: f64) -> bool {
            self.share_paths_impl(paths, handle)
        }

        #[qslot]

        fn save_custom_action(
            &mut self,
            id: String,
            name: String,
            command: String,
            args: String,
            selection: String,
            extensions: String,
            categories: String,
            placement: String,
            terminal: bool,
        ) {
            self.save_custom_action_impl(id, name, command, args, selection, extensions, categories, placement, terminal)
        }

        #[qslot]

        fn remove_custom_action(&mut self, id: String) {
            self.remove_custom_action_impl(id)
        }

        #[qslot]

        fn reset_custom_actions(&mut self) {
            self.reset_custom_actions_impl()
        }

        #[qslot]

        fn mark_operations_read(&mut self) {
            self.mark_operations_read_impl()
        }

        #[qslot]

        fn clear_operation_history(&mut self) {
            self.clear_operation_history_impl()
        }

        #[qslot]

        fn retry_operation(&mut self, id: String) {
            self.retry_operation_impl(id)
        }

        #[qslot]

        fn create_folder(&mut self, directory: String, name: String) {
            self.create_folder_impl(directory, name)
        }

        #[qslot]

        fn create_file(&mut self, directory: String, name: String) {
            self.create_file_impl(directory, name)
        }

        #[qslot]

        fn create_from_template(
            &mut self,
            directory: String,
            template_path: String,
            name: String,
        ) {
            self.create_from_template_impl(directory, template_path, name)
        }

        #[qslot]

        fn templates_json(&self) -> String {
            self.templates_json_impl()
        }

        #[qslot]
        fn builtin_templates_json(&self) -> String {
            self.builtin_templates_json_impl()
        }

        #[qslot]
        fn create_from_builtin_template(
            &mut self,
            directory: String,
            builtin_id: String,
            name: String,
        ) {
            self.create_from_builtin_template_impl(directory, builtin_id, name)
        }

        #[qslot]

        fn open_templates_directory(&mut self) {
            self.open_templates_directory_impl()
        }

        #[qslot]

        fn set_templates_directory(&mut self, path: String) {
            self.set_templates_directory_impl(path)
        }

        #[qslot]

        fn export_config_bundle(&mut self, path: String) -> String {
            self.export_config_bundle_impl(path)
        }

        #[qslot]

        fn import_config_bundle(&mut self, path: String) -> String {
            self.import_config_bundle_impl(path)
        }

        #[qslot]

        fn file_holders(&mut self, paths: Vec<String>) {
            self.file_holders_impl(paths)
        }

        #[qslot]

        fn end_process(&mut self, pid: i32) {
            self.end_process_impl(pid)
        }

        #[qslot]

        fn rename_entry(&mut self, path: String, new_name: String) {
            self.rename_entry_impl(path, new_name)
        }

        #[qslot]

        fn compare_hashes(&mut self, paths: Vec<String>) {
            self.compare_hashes_impl(paths)
        }

        #[qslot]

        fn measure_folders(&mut self, paths: Vec<String>) {
            self.measure_folders_impl(paths)
        }

        #[qslot]

        fn cancel_measure_folders(&mut self) {
            self.cancel_measure_folders_impl()
        }

        #[qslot]

        fn trash_entries(&mut self, paths: Vec<String>) {
            self.trash_entries_impl(paths)
        }

        #[qslot]

        fn delete_entries(&mut self, paths: Vec<String>) {
            self.delete_entries_impl(paths)
        }

        #[qslot]

        fn duplicate_entries(&mut self, paths: Vec<String>) {
            self.duplicate_entries_impl(paths)
        }

        #[qslot]

        fn compress_entries(
            &mut self,
            sources: Vec<String>,
            destination_dir: String,
            format: String,
            password: String,
        ) {
            self.compress_entries_impl(sources, destination_dir, format, password)
        }

        #[allow(clippy::too_many_arguments)]
        #[qslot]
        fn compress_entries_with_options(
            &mut self,
            sources: Vec<String>,
            destination_dir: String,
            format: String,
            password: String,
            level: String,
            split_volume_bytes: f64,
            archive_name: String,
        ) {
            self.compress_entries_with_options_impl(sources, destination_dir, format, password, level, split_volume_bytes, archive_name)
        }

        #[qslot]

        fn extract_archive(
            &mut self,
            archive_path: String,
            destination_dir: String,
            password: String,
        ) {
            self.extract_archive_impl(archive_path, destination_dir, password)
        }

        #[qslot]

        fn transfer_entries(
            &mut self,
            paths: Vec<String>,
            destination: String,
            cut: bool,
        ) {
            self.transfer_entries_impl(paths, destination, cut)
        }

        /// The queue panel's ✕. Only a waiting job can be dropped: a running one
        /// is cancelled through its operation id, which keeps the half-copied
        /// tree and the "continue" offer honest.
        #[qslot]
        fn cancel_queued_transfer(&mut self, index: i32) {
            self.cancel_queued_transfer_impl(index)
        }

        #[qslot]

        fn cancel_queued_transfers(&mut self) {
            self.cancel_queued_transfers_impl()
        }

        #[qslot]

        fn pause_transfer(&mut self, job_id: i64) {
            self.pause_transfer_impl(job_id)
        }

        #[qslot]

        fn resume_transfer(&mut self, job_id: i64) {
            self.resume_transfer_impl(job_id)
        }

        #[qslot]

        fn cancel_transfer(&mut self, job_id: i64) {
            self.cancel_transfer_impl(job_id)
        }

        #[qslot]

        fn apply_transfer_speed_limit(&mut self, kib_per_second: i32) {
            self.apply_transfer_speed_limit_impl(kib_per_second)
        }

        #[qslot]
        fn apply_preserve_copy_metadata(&mut self, preserve: bool) {
            self.apply_preserve_copy_metadata_impl(preserve)
        }

        #[qslot]
        fn apply_verify_after_copy(&mut self, enabled: bool) {
            self.apply_verify_after_copy_impl(enabled)
        }

        #[qslot]
        fn apply_transfer_queue_mode(&mut self, mode: String) {
            self.apply_transfer_queue_mode_impl(mode)
        }

        /// Retries a failed copy or move in an elevated copy of this binary.
        ///
        /// The record's own retry payload is the job: the same sources, the same
        /// destination, and `Replace` because the failed attempt may have left part
        /// of the tree at the target.
        #[qslot]
        fn elevate_operation(&mut self, id: String) {
            self.elevate_operation_impl(id)
        }

        /// Records the answer for the job's conflict on screen; the core moves
        /// to its next one or runs the batch. Its reply — the next prompt or
        /// `Started` — repaints the dialog, so nothing is removed here.
        #[qslot]
        fn resolve_conflict(
            &mut self,
            job_id: i64,
            action: String,
            apply_to_all: bool,
        ) {
            self.resolve_conflict_impl(job_id, action, apply_to_all)
        }

        /// Closes the question for that job and transfers nothing: the
        /// destination stays untouched, the job's row goes with it, and the
        /// queue advances. A prompt waiting behind moves onto the screen;
        /// running transfers are untouched — their cancel goes through the
        /// operation's control.
        #[qslot]
        fn cancel_conflict(&mut self, job_id: i64) {
            self.cancel_conflict_impl(job_id)
        }

        #[qslot]

        fn start_drag_out(&self, paths: Vec<String>, mode: String,
                          signal: String, count: i32, verdict: String,
                          ink: String, canvas: String) {
            self.start_drag_out_impl(paths, mode, signal, count, verdict, ink, canvas)
        }

        #[qslot]

        fn create_shortcuts(&mut self, paths: Vec<String>, destination: String) {
            self.create_shortcuts_impl(paths, destination)
        }

        #[qslot]
        fn create_link(&mut self, target: String, link_path: String, kind: String) {
            self.create_link_impl(target, link_path, kind)
        }

        #[qslot]
        fn retarget_symlink(&mut self, link_path: String, new_target: String) {
            self.retarget_symlink_impl(link_path, new_target)
        }

        #[qslot]

        fn local_drop_paths(&self, urls: Vec<String>) -> Vec<String> {
            self.local_drop_paths_impl(urls)
        }

        #[qslot]

        fn copy_text(&mut self, text: String) -> bool {
            self.copy_text_impl(text)
        }

        #[qslot]

        fn rename_entries_batch(&mut self, paths: Vec<String>, names: Vec<String>) {
            self.rename_entries_batch_impl(paths, names)
        }

        #[qslot]

        fn show_native_properties(&mut self, path: String) -> bool {
            self.show_native_properties_impl(path)
        }

        #[qslot]

        fn warm_shell_commands(&mut self) {
            self.warm_shell_commands_impl()
        }

        #[qslot]

        fn invoke_shell_command(&mut self, id: String, paths: Vec<String>) {
            self.invoke_shell_command_impl(id, paths)
        }

        #[qslot]

        fn set_clipboard(&mut self, mode: String, paths: Vec<String>) {
            self.set_clipboard_impl(mode, paths)
        }

        #[qslot]

        fn clear_clipboard(&mut self) {
            self.clear_clipboard_impl()
        }

        #[qslot]

        fn paste_into(&mut self, destination: String) {
            self.paste_into_impl(destination)
        }

        #[qslot]

        fn paste_shortcut_into(&mut self, destination: String) {
            self.paste_shortcut_into_impl(destination)
        }

        #[qslot]

        fn refresh_clipboard(&mut self) {
            self.refresh_clipboard_impl()
        }

        #[qslot]

        fn undo(&mut self) {
            self.undo_impl()
        }

        #[qslot]

        fn redo(&mut self) {
            self.redo_impl()
        }

        #[qslot]

        fn start_system_watch(&mut self) {
            self.start_system_watch_impl()
        }

        #[qslot]

        fn restore_trash_entries(&mut self, ids: Vec<String>) {
            self.restore_trash_entries_impl(ids)
        }

        #[qslot]
        fn restore_trash_entries_to(&mut self, ids: Vec<String>, destination_dir: String) {
            self.restore_trash_entries_to_impl(ids, destination_dir)
        }

        #[qslot]

        fn delete_trash_entries(&mut self, ids: Vec<String>) {
            self.delete_trash_entries_impl(ids)
        }

        #[qslot]

        fn empty_trash(&mut self) {
            self.empty_trash_impl()
        }

        /// Whether `path` is an existing local directory. Remote paths answer
        /// `true`: the dialog lets the transfer engine report their failures
        /// rather than blocking the GUI thread on a stat.
        #[qslot]
        fn path_is_directory(&self, path: String) -> bool {
            self.path_is_directory_impl(path)
        }

        #[qslot]

        fn open_path(&mut self, path: String) {
            self.open_path_impl(path)
        }

        #[qslot]
        fn is_checksum_manifest(&self, path: String) -> bool {
            self.is_checksum_manifest_impl(path)
        }

        #[qslot]

        fn open_with(&mut self, path: String) {
            self.open_with_impl(path)
        }

        #[qslot]

        fn open_with_app(
            &mut self,
            path: String,
            app_id: String,
            set_default: bool,
        ) {
            self.open_with_app_impl(path, app_id, set_default)
        }

        #[qslot]

        fn open_terminal(&mut self, path: String) {
            self.open_terminal_impl(path)
        }

        /// The shells the terminal can start, as JSON the settings page turns
        /// into menu rows. Probed once per process (see `pty::shell_profiles`),
        /// so opening the picker never walks `PATH` again.
        #[qslot]

        fn terminal_shell_profiles(&self) -> String {
            self.terminal_shell_profiles_impl()
        }

        /// Writes dae's integration block into the PowerShell profile, backing
        /// the file up and replacing an earlier block in place. Returns the
        /// line the settings page shows beside the button.
        #[qslot]

        fn install_shell_integration(&mut self) -> String {
            self.install_shell_integration_impl()
        }

        #[qslot]

        fn selection_size_text(&self, paths: Vec<String>) -> String {
            self.selection_size_text_impl(paths)
        }

        #[qslot]

        fn is_browsable_archive(&self, path: String) -> bool {
            self.is_browsable_archive_impl(path)
        }

        /// The default app's own icon for `path`, as a `data:` URL the menu row
        /// paints in place of its glyph — the mark Explorer puts on its "Open"
        /// row. Empty when this desktop does not offer the affordance or the
        /// type has no icon, and the row falls back to its glyph.
        #[qslot]

        fn default_open_icon(&self, path: String) -> String {
            self.default_open_icon_impl(path)
        }

        #[qslot]

        fn subdirectories(&self, directory: String) -> Vec<String> {
            self.subdirectories_impl(directory)
        }

        #[qslot]

        fn recent_directories(&self) -> Vec<String> {
            self.recent_directories_impl()
        }

        #[qslot]

        fn expand_typed_path(&self, text: String) -> String {
            self.expand_typed_path_impl(text)
        }

        #[qslot]

        fn reveal(&mut self, path: String) {
            self.reveal_impl(path)
        }

        /// Reveals a whole selection in one visit: Windows reuses the open
        /// Explorer window and highlights every item, instead of one process
        /// and one window per row.
        #[qslot]

        fn reveal_paths(&mut self, paths: Vec<String>) {
            self.reveal_paths_impl(paths)
        }

        #[qslot]

        fn record_recent(&mut self, path: String, is_directory: bool, opened: bool) {
            self.record_recent_impl(path, is_directory, opened)
        }

        #[qslot]
        fn pinyin_keys(&self, text: String) -> String {
            self.pinyin_keys_impl(text)
        }

        #[qslot]

        fn add_favorite(&mut self, path: String) {
            self.add_favorite_impl(path)
        }

        #[qslot]

        fn add_favorite_paths(&mut self, paths: Vec<String>) {
            self.add_favorite_paths_impl(paths)
        }

        #[qslot]

        fn hide_place(&mut self, kind: String) {
            self.hide_place_impl(kind)
        }

        #[qslot]

        fn show_all_places(&mut self) {
            self.show_all_places_impl()
        }

        #[qslot]

        fn remove_favorite(&mut self, path: String) {
            self.remove_favorite_impl(path)
        }

        #[qslot]

        fn is_favorite(&self, path: String) -> bool {
            self.is_favorite_impl(path)
        }

        #[qslot]

        fn toggle_favorite(&mut self, path: String) {
            self.toggle_favorite_impl(path)
        }

        #[qslot]

        fn test_connection(
            &mut self,
            protocol: String,
            host: String,
            port: String,
            username: String,
            password: String,
            identity_file: String,
            region: String,
            bucket: String,
            use_tls: bool,
            path_style: bool,
            previous_id: String,
            keep_existing_password: bool,
        ) {
            self.test_connection_impl(protocol, host, port, username, password, identity_file, region, bucket, use_tls, path_style, previous_id, keep_existing_password)
        }

        #[qslot]

        fn save_connection(
            &mut self,
            protocol: String,
            host: String,
            port: String,
            username: String,
            password: String,
            remember_password: bool,
            identity_file: String,
            region: String,
            bucket: String,
            use_tls: bool,
            path_style: bool,
            previous_id: String,
            keep_existing_password: bool,
        ) {
            self.save_connection_impl(protocol, host, port, username, password, remember_password, identity_file, region, bucket, use_tls, path_style, previous_id, keep_existing_password)
        }

        #[qslot]
        fn connection_details_json(&self, id: String) -> String {
            self.connection_details_json_impl(id)
        }

        #[qslot]
        fn ssh_config_hosts_json(&self) -> String {
            self.ssh_config_hosts_json_impl()
        }

        #[qslot]
        fn rclone_remotes_json(&self) -> String {
            self.rclone_remotes_json_impl()
        }

        #[qslot]
        fn rclone_remotes_from_file_json(&self, path: String) -> String {
            self.rclone_remotes_from_file_json_impl(path)
        }

        #[qslot]

        fn delete_connection(&mut self, id: String) {
            self.delete_connection_impl(id)
        }

        #[qslot]

        fn authorize_cloud_account(
            &mut self,
            provider: String,
            client_id: String,
            client_secret: String,
        ) {
            self.authorize_cloud_account_impl(provider, client_id, client_secret)
        }

        #[qslot]

        fn delete_cloud_account(&mut self, id: String) {
            self.delete_cloud_account_impl(id)
        }

        #[qslot]

        fn save_terminal_settings(
            &mut self,
            font_size: i32,
            line_height: f64,
            family: String,
        ) {
            self.save_terminal_settings_impl(font_size, line_height, family)
        }

        #[qslot]

        fn refresh_default_manager(&mut self) {
            self.refresh_default_manager_impl()
        }

        #[qslot]

        fn set_shortcut(&mut self, id: String, binding: String) {
            self.set_shortcut_impl(id, binding)
        }

        #[qslot]

        fn reset_shortcut(&mut self, id: String) {
            self.reset_shortcut_impl(id)
        }

        #[qslot]

        fn reset_shortcuts(&mut self) {
            self.reset_shortcuts_impl()
        }

        #[qslot]

        fn open_log_directory(&mut self) {
            self.open_log_directory_impl()
        }

        #[qslot]

        fn open_crash_dump_directory(&mut self) {
            self.open_crash_dump_directory_impl()
        }

        #[qslot]

        fn set_default_file_manager(&mut self) {
            self.set_default_file_manager_impl()
        }

        #[qslot]

        fn unset_default_file_manager(&mut self) {
            self.unset_default_file_manager_impl()
        }

        #[qslot]
        fn set_archive_browse_password(&mut self, archive_path: String, password: String) {
            self.set_archive_browse_password_impl(archive_path, password)
        }

        #[qslot]
        fn clear_archive_browse_password(&mut self, archive_path: String) {
            self.clear_archive_browse_password_impl(archive_path)
        }

        #[qslot]
        fn is_writable_archive(&self, path: String) -> bool {
            self.is_writable_archive_impl(path)
        }

        /// Whether the mount owning `path` refuses writes (read-only mount
        /// or a Snapper snapshot tree). Gates the context menus' mutating
        /// verbs; the mount-table read is per menu open, never per listing.
        #[qslot]
        fn is_read_only_path(&self, path: String) -> bool {
            self.is_read_only_path_impl(path)
        }

        #[qslot]
        fn archive_target_path(&self, path: String) -> String {
            self.archive_target_path_impl(path)
        }

        #[qslot]
        fn resolve_sync_path(&self, base_path: String, step_name: String, go_up: bool) -> String {
            self.resolve_sync_path_impl(base_path, step_name, go_up)
        }
    }
}


pub use workspace_impl::Workspace;

impl QmlElement for Workspace {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "Workspace";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
