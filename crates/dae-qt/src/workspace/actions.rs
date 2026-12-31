//! Extracted `Workspace` actions helpers and method implementations.

use std::collections::HashMap;
use std::path::Path;

use dae_core::error::FileSystemError;
use dae_core::fs::actions;
use dae_core::fs::archive::{self, ArchiveFormat};
#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
use dae_core::fs::context_actions;
use dae_core::fs::directory_size;
use dae_core::fs::drives;
use dae_core::fs::hashing;
use dae_core::fs::occupancy;
use dae_core::fs::open_with;
use dae_core::fs::recents::RecentSource;
use dae_core::fs::service;
use dae_core::fs::templates;
use dae_core::fs::trash_view;
use dae_core::fs::types::{
    EntryKind, NewEntryKind,
};
use dae_core::fs::vfs;
use qtbridge::QmlObject;

use super::Workspace;
use super::connections::*;
use super::operations::*;
use crate::default_manager::{self, DefaultManagerStatus};
use crate::errors::{default_manager_detail, friendly_error};
use crate::platform;
use crate::runtime;

pub(super) fn archive_format(value: &str) -> Option<ArchiveFormat> {
    match value {
        "zip" => Some(ArchiveFormat::Zip),
        "tar" => Some(ArchiveFormat::Tar),
        "tar.gz" => Some(ArchiveFormat::TarGz),
        "tar.zst" => Some(ArchiveFormat::TarZst),
        "zst" => Some(ArchiveFormat::Zst),
        "tar.xz" => Some(ArchiveFormat::TarXz),
        "tar.bz2" => Some(ArchiveFormat::TarBz2),
        "7z" => Some(ArchiveFormat::SevenZip),
        _ => None,
    }
}

pub(super) fn external_archive_formats_json() -> String {
    serde_json::to_string(&archive::external_formats()).unwrap_or_else(|_| "[]".to_owned())
}

pub(super) fn drive_capabilities_json() -> String {
    let capabilities = drives::capabilities();
    serde_json::json!({
        "eject": capabilities.eject,
        "unmount": capabilities.unmount,
        "mount": capabilities.mount,
        "format": capabilities.format,
        "cleanup": capabilities.cleanup,
        "encryption": capabilities.encryption,
        "unlockEncrypted": capabilities.unlock_encrypted,
        "previousVersions": capabilities.previous_versions,
    })
    .to_string()
}

/// The menu-ready action list: id and name only, because the menu shows
/// nothing else and the command may be long.
pub(super) fn custom_actions_json() -> String {
    let entries: Vec<serde_json::Value> = actions::available_actions()
        .into_iter()
        .map(|action| {
            serde_json::json!({
                "id": action.id,
                "name": action.name,
                "placement": action.placement,
                "glyph": action.glyph,
            })
        })
        .collect();
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned())
}

/// Splits comma- or whitespace-separated action filters cleanly so settings
/// normalization can canonicalize case and leading dots.
pub(super) fn action_csv(text: &str) -> Vec<String> {
    text.split(|ch: char| ch == ',' || ch == '，' || ch.is_whitespace())
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// One argument per line; blank lines are dropped rather than passed as empty
/// arguments, which almost every program reads as a missing value.
pub(super) fn action_args(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Serializes the bindings for QML. Ids are sorted so the text is stable, and
/// empty bindings are kept: they tell the panel that an action is deliberately
/// unbound rather than missing from the document.
pub(super) fn shortcuts_json(shortcuts: &HashMap<String, String>) -> String {
    let mut ids: Vec<&str> = shortcuts.keys().map(String::as_str).collect();
    ids.sort_unstable();

    let mut json = String::from("{");
    for (index, id) in ids.into_iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        push_json_string(&mut json, id);
        json.push(':');
        push_json_string(
            &mut json,
            shortcuts.get(id).map(String::as_str).unwrap_or(""),
        );
    }
    json.push('}');
    json
}

pub(super) fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

impl Workspace {
    /// Runs a drive tool off the Qt thread and feeds its outcome into the
    /// same toast and status-center row every other command uses.
    pub(super) fn spawn_drive_action<F>(&mut self, label: &str, task: F)
    where
        F: FnOnce() -> Result<String, FileSystemError> + Send + 'static,
    {
        self.begin_operation(label);
        let thread = self.get_thread_handle();
        dispatch(thread, "drive", async move {
            match tokio::task::spawn_blocking(task).await {
                Ok(Ok(focus)) => Outcome::ok(focus),
                Ok(Err(error)) => Outcome::failed(error),
                Err(error) => Outcome::failed(FileSystemError::Internal(error.to_string())),
            }
        });
    }


    pub(super) fn eject_drive_impl(&mut self, path: String) {
        self.spawn_drive_action("Ejected", move || {
            drives::eject(&path).map(|()| String::new())
        });
    }


    pub(super) fn unmount_drive_impl(&mut self, path: String) {
        self.spawn_drive_action("Unmounted", move || {
            drives::unmount(&path).map(|()| String::new())
        });
    }


    pub(super) fn mount_drive_impl(&mut self, target: String) {
        self.spawn_drive_action("Mounted", move || drives::mount(&target));
    }


    pub(super) fn unlock_drive_impl(&mut self, device: String, mut passphrase: String) {
        self.begin_operation("Unlocked");
        let thread = self.get_thread_handle();
        let notify_thread = self.get_thread_handle();
        dispatch(thread, "unlockDrive", async move {
            let outcome = match tokio::task::spawn_blocking(move || {
                let result = drives::unlock(&device, &passphrase);
                #[cfg(target_os = "linux")]
                dae_core::fs::udisks::zeroize_string(&mut passphrase);
                #[cfg(not(target_os = "linux"))]
                {
                    unsafe {
                        for byte in passphrase.as_bytes_mut() {
                            std::ptr::write_volatile(byte, 0);
                        }
                    }
                    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
                    passphrase.clear();
                }
                result
            })
            .await
            {
                Ok(Ok(focus)) => Outcome::ok(focus),
                Ok(Err(error)) => Outcome::failed(error),
                Err(error) => Outcome::failed(FileSystemError::Internal(error.to_string())),
            };
            if outcome.error.is_none() {
                notify_thread.invoke_mut(|workspace| workspace.notify_volumes_changed());
            }
            outcome
        });
    }


    pub(super) fn lock_drive_impl(&mut self, path: String) {
        self.begin_operation("Locked");
        let thread = self.get_thread_handle();
        let notify_thread = self.get_thread_handle();
        dispatch(thread, "drive", async move {
            let outcome = match tokio::task::spawn_blocking(move || {
                drives::lock(&path).map(|()| String::new())
            })
            .await
            {
                Ok(Ok(focus)) => Outcome::ok(focus),
                Ok(Err(error)) => Outcome::failed(error),
                Err(error) => Outcome::failed(FileSystemError::Internal(error.to_string())),
            };
            if outcome.error.is_none() {
                notify_thread.invoke_mut(|workspace| workspace.notify_volumes_changed());
            }
            outcome
        });
    }


    pub(super) fn format_drive_impl(&mut self, path: String) {
        self.spawn_drive_action("Format dialog opened", move || {
            drives::open_format_tool(&path).map(|()| String::new())
        });
    }


    pub(super) fn open_storage_cleanup_impl(&mut self) {
        self.spawn_drive_action("Storage settings opened", || {
            drives::open_cleanup_tool().map(|()| String::new())
        });
    }


    pub(super) fn drive_encryption_status_impl(&mut self, path: String) {
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let text = match tokio::task::spawn_blocking(move || {
                drives::encryption_status(&path)
            })
            .await
            {
                Ok(Ok(text)) => text,
                Ok(Err(error)) => error.to_string(),
                Err(error) => error.to_string(),
            };
            thread.invoke_mut(move |workspace| {
                workspace.emit_drive_encryption_ready(text);
            });
        });
    }


    pub(super) fn open_previous_versions_impl(&mut self, path: String) {
        self.spawn_drive_action("Previous versions opened", move || {
            drives::open_previous_versions(&path).map(|()| String::new())
        });
    }


    pub(super) fn volume_has_previous_versions_impl(&self, path: String) -> bool {
        drives::has_previous_versions(&path)
    }


    pub(super) fn custom_action_definitions_impl(&self) -> String {
        let actions = dae_core::settings::load_settings()
            .map(|settings| settings.actions)
            .unwrap_or_default();
        let entries: Vec<serde_json::Value> = actions
            .into_iter()
            .map(|action| {
                serde_json::json!({
                    "id": action.id,
                    "name": action.name,
                    "command": action.command,
                    "args": action.args.join("\n"),
                    "selection": action.selection,
                    "extensions": action.extensions.join(","),
                    "categories": action.categories.join(","),
                    "placement": action.placement,
                    "glyph": action.glyph,
                    "terminal": action.terminal,
                    "platforms": action.platforms.join(","),
                })
            })
            .collect();
        let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned());
        json.to_owned()
    }


    pub(super) fn context_actions_for_impl(
        &self,
        paths: Vec<String>,
        primary: String,
        is_dir: bool,
    ) -> String {
        let items = context_actions::actions_for_selection(&paths, &primary, is_dir);
        serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_owned())
    }


    pub(super) fn invoke_context_action_impl(&mut self, id: String, paths: Vec<String>) {
        if id.is_empty() || paths.is_empty() {
            return;
        }
        self.begin_operation(context_action_progress_label(&id));
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            match context_actions::invoke_context_action(id, paths).await {
                Ok(outcome) => {
                    thread.invoke_mut(move |workspace| {
                        workspace.finish_operation_with_status(
                            outcome.kind,
                            &outcome.focus,
                            Some(outcome.status),
                            None,
                        );
                    });
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    thread.invoke_mut(move |workspace| {
                        workspace.finish_operation("contextAction", "", Some(message));
                    });
                }
            }
        });
    }


    pub(super) fn custom_actions_for_impl(
        &mut self,
        paths: Vec<String>,
        directory: String,
    ) -> String {
        let selection = paths;
        let directory = directory.to_string();
        let entries: Vec<serde_json::Value> = actions::available_actions()
            .into_iter()
            .filter(|action| actions::selection_allows(action, &selection, &directory))
            .map(|action| {
                serde_json::json!({
                    "id": action.id,
                    "name": action.name,
                    "placement": action.placement,
                    "glyph": action.glyph,
                })
            })
            .collect();
        let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned());
        json.to_owned()
    }


    pub(super) fn run_custom_action_impl(
        &mut self,
        id: String,
        paths: Vec<String>,
        directory: String,
    ) {
        let id = id.to_string();
        let selection = paths;
        let directory = directory.to_string();
        let Some(action) = actions::action_by_id(&id) else {
            self.finish_operation("action", "", Some("Unknown action".to_owned()));
            return;
        };
        if !actions::selection_allows(&action, &selection, &directory) {
            self.finish_operation(
                "action",
                "",
                Some("This action does not apply to the selection".to_owned()),
            );
            return;
        }
        match actions::run(&action, &selection, &directory) {
            Ok(program) => {
                self.begin_operation("Running action…");
                self.set_status(format!("Ran {program}"));
                self.finish_operation("action", "", None);
            }
            Err(error) => {
                self.finish_operation("action", "", Some(error.to_string()));
            }
        }
    }


    pub(super) fn share_supported_impl(&mut self) -> bool {
        crate::share::supported()
    }


    pub(super) fn share_paths_impl(&self, paths: Vec<String>, handle: f64) -> bool {
        crate::share::share_paths(&paths, handle)
    }


    pub(super) fn save_custom_action_impl(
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
        let Ok(mut settings) = dae_core::settings::load_settings() else {
            return;
        };
        let id = id.to_string();
        let (platforms, glyph) = settings
            .actions
            .iter()
            .find(|entry| !id.trim().is_empty() && entry.id == id)
            .map(|entry| (entry.platforms.clone(), entry.glyph.clone()))
            .unwrap_or_default();
        let action = dae_core::settings::CustomAction {
            id: id.clone(),
            name: name.to_string(),
            command: command.to_string(),
            args: action_args(&args.to_string()),
            platforms,
            selection: selection.to_string(),
            extensions: action_csv(&extensions),
            categories: action_csv(&categories),
            placement: placement.to_string(),
            glyph,
            terminal,
        };

        if id.trim().is_empty() {
            let mut candidate = settings.actions.len() + 1;
            loop {
                let generated = format!("custom-{candidate}");
                if !settings.actions.iter().any(|entry| entry.id == generated) {
                    settings.actions.push(dae_core::settings::CustomAction {
                        id: generated,
                        ..action
                    });
                    break;
                }
                candidate += 1;
            }
        } else if let Some(existing) = settings.actions.iter_mut().find(|entry| entry.id == id) {
            *existing = action;
        } else {
            settings.actions.push(action);
        }

        if dae_core::settings::save_settings(settings).is_ok() {
            let json = custom_actions_json();
            self.set_custom_actions_json(json.to_owned());
        }
    }


    pub(super) fn remove_custom_action_impl(&mut self, id: String) {
        let id = id.to_string();
        let Ok(mut settings) = dae_core::settings::load_settings() else {
            return;
        };
        settings.actions.retain(|action| action.id != id);
        if dae_core::settings::save_settings(settings).is_ok() {
            let json = custom_actions_json();
            self.set_custom_actions_json(json.to_owned());
        }
    }


    pub(super) fn reset_custom_actions_impl(&mut self) {
        let Ok(mut settings) = dae_core::settings::load_settings() else {
            return;
        };
        settings.actions = dae_core::settings::default_actions();
        if dae_core::settings::save_settings(settings).is_ok() {
            let json = custom_actions_json();
            self.set_custom_actions_json(json.to_owned());
        }
    }


    pub(super) fn create_folder_impl(&mut self, directory: String, name: String) {
        self.create_entry(directory, name, NewEntryKind::Directory, "create");
    }


    pub(super) fn create_file_impl(&mut self, directory: String, name: String) {
        self.create_entry(directory, name, NewEntryKind::File, "create");
    }


    pub(super) fn create_from_template_impl(
        &mut self,
        directory: String,
        template_path: String,
        name: String,
    ) {
        let directory = directory.to_string();
        let template_path = template_path.to_string();
        let name = name.to_string();
        if name.trim().is_empty() {
            self.finish_operation("create", "", Some("Name cannot be empty".to_owned()));
            return;
        }
        if !vfs::is_local_path(&directory) || !vfs::is_local_path(&template_path) {
            self.finish_operation(
                "create",
                "",
                Some("Templates can only be used in local folders".to_owned()),
            );
            return;
        }

        self.begin_operation("Creating…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "create", async move {
            match service::create_from_template(directory, template_path, name, host).await {
                Ok(created) => Outcome::ok(created),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn templates_json_impl(&self) -> String {
        match templates::list() {
            Ok(entries) => {
                let text = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned());
                text.to_owned()
            }
            Err(_) => "[]".to_owned(),
        }
    }

    pub(super) fn builtin_templates_json_impl(&self) -> String {
        serde_json::to_string(templates::builtin_templates())
            .unwrap_or_else(|_| "[]".to_owned())
    }

    pub(super) fn create_from_builtin_template_impl(
        &mut self,
        directory: String,
        builtin_id: String,
        name: String,
    ) {
        if name.trim().is_empty() {
            self.finish_operation("create", "", Some("Name cannot be empty".to_owned()));
            return;
        }
        if !vfs::is_local_path(&directory) {
            self.finish_operation(
                "create",
                "",
                Some("Templates can only be used in local folders".to_owned()),
            );
            return;
        }
        self.begin_operation("Creating…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "create", async move {
            match service::create_from_builtin_template(directory, builtin_id, name, host).await
            {
                Ok(created) => Outcome::ok(created),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn open_templates_directory_impl(&mut self) {
        let directory = match templates::ensure_directory() {
            Ok(directory) => directory,
            Err(error) => {
                self.finish_operation("open", "", Some(error.to_string()));
                return;
            }
        };
        let path = directory.to_string_lossy().into_owned();
        if let Err(message) = platform::open_path(&path) {
            self.finish_operation("open", "", Some(message));
            return;
        }
    }


    pub(super) fn set_templates_directory_impl(&mut self, path: String) {
        let directory = path.to_string().trim().to_owned();
        if directory.is_empty() || !Path::new(&directory).is_dir() {
            self.set_last_error("The templates folder does not exist".to_owned());
            return;
        }

        let Ok(mut settings) = dae_core::settings::load_settings() else {
            self.set_last_error("Could not read settings".to_owned());
            return;
        };
        settings.templates.directory = Some(directory);
        match dae_core::settings::save_settings(settings) {
            Ok(_) => self.set_last_error(String::new()),
            Err(error) => self.set_last_error(error.to_string()),
        }
    }


    pub(super) fn export_config_bundle_impl(&mut self, path: String) -> String {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return serde_json::json!({
                "ok": false,
                "error": "No destination path specified"
            })
            .to_string();
        }
        match dae_core::config_bundle::export_bundle(Path::new(trimmed)) {
            Ok(report) => serde_json::json!({
                "ok": true,
                "shortcuts": report.shortcuts,
                "actions": report.actions,
                "tags": report.tags,
                "workspaces": report.workspaces,
                "presets": report.presets,
                "templates": report.templates,
            })
            .to_string(),
            Err(error) => serde_json::json!({
                "ok": false,
                "error": friendly_error(&error.to_string()),
            })
            .to_string(),
        }
    }


    pub(super) fn import_config_bundle_impl(&mut self, path: String) -> String {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return serde_json::json!({
                "ok": false,
                "error": "No bundle file specified"
            })
            .to_string();
        }
        match dae_core::config_bundle::import_bundle(Path::new(trimmed)) {
            Ok(report) => {
                if let Ok(settings) = dae_core::settings::load_settings() {
                    self.set_shortcuts_json(shortcuts_json(&settings.shortcuts));
                    let actions = custom_actions_json();
                    self.set_custom_actions_json(actions);
                }
                serde_json::json!({
                    "ok": true,
                    "shortcuts": report.shortcuts,
                    "actions": report.actions,
                    "tagsAdded": report.tags_added,
                    "tagsUpdated": report.tags_updated,
                    "workspaces": report.workspaces,
                    "presets": report.presets,
                    "templates": report.templates,
                })
                .to_string()
            }
            Err(error) => serde_json::json!({
                "ok": false,
                "error": friendly_error(&error.to_string()),
            })
            .to_string(),
        }
    }


    pub(super) fn file_holders_impl(&mut self, paths: Vec<String>) {
        let requested: Vec<String> = paths
            .into_iter()
            .filter(|path| !path.trim().is_empty())
            .collect();
        let request =
            serde_json::to_string(&requested).unwrap_or_else(|_| "[]".to_owned());
        let local: Vec<String> = requested
            .iter()
            .filter(|path| vfs::is_local_path(path))
            .cloned()
            .collect();

        if local.is_empty() {
            let report = r#"{"holders":[],"scanned":0,"truncated":false}"#.to_owned();
            let request_value = request.to_owned();
            let error = "Locksmith only checks local paths".to_owned();
            self.emit_file_holders_found(request_value, report, error);
            return;
        }

        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let outcome =
                tokio::task::spawn_blocking(move || occupancy::holders_deep(&local)).await;

            thread.invoke_mut(move |workspace| match outcome {
                Ok(report) => {
                    let report =
                        serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_owned());
                    let request_value = request.to_owned();
                    let report_value = report.to_owned();
                    workspace.emit_file_holders_found(
                        request_value,
                        report_value,
                        String::default(),
                    );
                }
                Err(error) => {
                    let request_value = request.to_owned();
                    let report_value =
                        r#"{"holders":[],"scanned":0,"truncated":false}"#.to_owned();
                    let message = error.to_string();
                    workspace.emit_file_holders_found(
                        request_value,
                        report_value,
                        message,
                    );
                }
            });
        });
    }


    pub(super) fn end_process_impl(&mut self, pid: i32) {
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let outcome = tokio::task::spawn_blocking(move || {
                if pid <= 0 {
                    return Err(FileSystemError::InvalidInput(
                        "No process was selected".to_owned(),
                    ));
                }
                occupancy::end_process(pid as u32)
            })
            .await;

            thread.invoke_mut(move |workspace| match outcome {
                Ok(Ok(())) => workspace
                    .emit_process_ended(pid, true, String::default()),
                Ok(Err(error)) => {
                    let message = error.to_string();
                    workspace.emit_process_ended(
                        pid,
                        false,
                        String::from(message.as_str()),
                    );
                }
                Err(error) => {
                    let message = error.to_string();
                    workspace.emit_process_ended(
                        pid,
                        false,
                        String::from(message.as_str()),
                    );
                }
            });
        });
    }

    pub(super) fn create_entry(
        &mut self,
        directory: String,
        name: String,
        entry_kind: NewEntryKind,
        operation_kind: &'static str,
    ) {
        let directory = directory.to_string();
        let name = name.to_string();
        if name.trim().is_empty() {
            self.finish_operation(
                operation_kind,
                "",
                Some("Name cannot be empty".to_owned()),
            );
            return;
        }

        self.begin_operation("Creating…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, operation_kind, async move {
            match service::create_entry(directory, name, entry_kind, host).await {
                Ok(created) => Outcome::ok(created),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn rename_entry_impl(&mut self, path: String, new_name: String) {
        let path = path.to_string();
        let new_name = new_name.to_string();
        if new_name.trim().is_empty() {
            self.finish_operation("rename", "", Some("Name cannot be empty".to_owned()));
            return;
        }

        self.begin_operation("Renaming…");
        let focus = dae_core::fs::undo::renamed_path(&path, &new_name).unwrap_or_default();
        let retry = serde_json::json!({
            "kind": "rename",
            "path": &path,
            "newName": &new_name,
        })
        .to_string();
        let target_paths = vec![path.clone()];
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "rename", async move {
            match service::rename_entry(path, new_name, host).await {
                Ok(()) => Outcome::ok(focus),
                Err(error) => Outcome::failed(error),
            }
            .with_context(Some(retry), target_paths)
        });
    }


    pub(super) fn compare_hashes_impl(&mut self, paths: Vec<String>) {
        let paths = paths;
        if paths.len() != 2 {
            return;
        }
        if !paths.iter().all(|path| vfs::is_local_path(path)) {
            self.finish_operation(
                "compare",
                "",
                Some("Hashes can only be compared for local files".to_owned()),
            );
            return;
        }

        self.begin_operation("Comparing hashes…");
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                let first = hashing::digests(Path::new(&paths[0]))?;
                let second = hashing::digests(Path::new(&paths[1]))?;
                Ok::<bool, FileSystemError>(first.sha256 == second.sha256)
            })
            .await;

            thread.invoke_mut(move |workspace| match result {
                Ok(Ok(equal)) => {
                    workspace.settle_operation();
                    workspace.record_operation("compare", None);
                    workspace.emit_compare_finished(equal);
                }
                Ok(Err(error)) => {
                    workspace
                        .finish_operation("compare", "", Some(error.to_string()))
                }
                Err(error) => {
                    workspace
                        .finish_operation("compare", "", Some(error.to_string()))
                }
            });
        });
    }


    pub(super) fn measure_folders_impl(&mut self, paths: Vec<String>) {
        let directories: Vec<String> = paths
            .into_iter()
            .filter(|path| vfs::is_local_path(path) && Path::new(path).is_dir())
            .collect();
        if directories.is_empty() {
            return;
        }

        // A second pass replaces the first: the user asked again, and two
        // walks of the same tree would report the same numbers twice.
        let cancel = self.size_scope.reset();
        self.size_scan_generation = self.size_scan_generation.wrapping_add(1);
        let generation = self.size_scan_generation;
        self.size_scanning = true;

        self.begin_operation("Calculating sizes…");
        let thread = self.get_thread_handle();
        runtime::spawn_in_lane(
            dae_core::scheduler::TaskLane::DirectorySize,
            dae_core::scheduler::Priority::Low,
            cancel.clone(),
            async move {
                let worker_cancel = cancel.clone();
                let measured = tokio::task::spawn_blocking(move || {
                    let mut measured: Vec<(String, directory_size::DirectorySize)> =
                        Vec::with_capacity(directories.len());
                    for path in directories {
                        if worker_cancel.is_cancelled() {
                            break;
                        }
                        let total = directory_size::measure_directory_cancellable(
                            Path::new(&path),
                            &worker_cancel,
                        );
                        measured.push((path, total));
                    }
                    measured
                })
                .await
                .unwrap_or_default();

                if cancel.is_cancelled() {
                    return;
                }

                let mut payload = String::from("[");
                for (index, (path, total)) in measured.iter().enumerate() {
                    if index > 0 {
                        payload.push(',');
                    }
                    let escaped =
                        serde_json::to_string(path).unwrap_or_else(|_| "\"\"".to_owned());
                    let allocated = total
                        .allocated_bytes
                        .map_or_else(|| "null".to_owned(), |bytes| bytes.to_string());
                    payload.push_str(&format!(
                        "{{\"path\":{escaped},\"size\":{},\"allocated\":{allocated}}}",
                        total.logical_bytes
                    ));
                }
                payload.push(']');

                thread.invoke_mut(move |workspace| {
                    workspace.finish_size_scan(generation, payload);
                });
            },
        );
    }


    pub(super) fn cancel_measure_folders_impl(&mut self) {
        if self.size_scanning {
            self.size_scanning = false;
            self.size_scan_generation = self.size_scan_generation.wrapping_add(1);
            self.size_scope.cancel();
            self.settle_operation();
            self.set_status("Size calculation cancelled".to_owned());
        }
    }

    pub(super) fn finish_size_scan(&mut self, generation: u64, payload: String) {
        if !self.size_scanning || self.size_scan_generation != generation {
            return;
        }
        self.size_scanning = false;
        let sizes = payload.to_owned();
        self.emit_folder_sizes_measured(sizes);
        self.settle_operation();
        self.set_status("Sizes calculated".to_owned());
    }


    pub(super) fn trash_entries_impl(&mut self, paths: Vec<String>) {
        let paths = paths;
        if paths.is_empty() {
            return;
        }
        self.begin_operation("Moving to Trash…");
        let retry = serde_json::json!({
            "kind": "trash",
            "paths": &paths,
        })
        .to_string();
        let target_paths = paths.clone();
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "trash", async move {
            match service::trash_entries(paths, operation_id(), host).await {
                Ok(()) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
            .with_context(Some(retry), target_paths)
        });
    }


    pub(super) fn delete_entries_impl(&mut self, paths: Vec<String>) {
        let paths = paths;
        if paths.is_empty() {
            return;
        }
        self.begin_operation("Deleting…");
        let retry = serde_json::json!({
            "kind": "delete",
            "paths": &paths,
        })
        .to_string();
        let target_paths = paths.clone();
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "delete", async move {
            match service::delete_entries(paths, operation_id(), host).await {
                Ok(()) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
            .with_context(Some(retry), target_paths)
        });
    }


    pub(super) fn duplicate_entries_impl(&mut self, paths: Vec<String>) {
        let paths = paths;
        if paths.is_empty() {
            return;
        }
        self.begin_operation("Duplicating…");
        let retry = serde_json::json!({
            "kind": "duplicate",
            "paths": &paths,
        })
        .to_string();
        let target_paths = paths.clone();
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "duplicate", async move {
            match service::duplicate_entries(paths, operation_id(), host).await {
                Ok(created) => Outcome::ok(created.into_iter().next().unwrap_or_default()),
                Err(error) => Outcome::failed(error),
            }
            .with_context(Some(retry), target_paths)
        });
    }


    pub(super) fn compress_entries_impl(
        &mut self,
        sources: Vec<String>,
        destination_dir: String,
        format: String,
        password: String,
    ) {
        let sources = sources;
        if sources.is_empty() {
            self.finish_operation(
                "compress",
                "",
                Some("Select items to compress".to_owned()),
            );
            return;
        }

        let destination_dir = destination_dir.to_string();
        if destination_dir.is_empty() {
            self.finish_operation(
                "compress",
                "",
                Some("Cannot determine archive destination".to_owned()),
            );
            return;
        }

        let format_id = format.to_string();
        let Some(format) = archive_format(&format_id) else {
            self.finish_operation(
                "compress",
                "",
                Some("Unsupported archive format".to_owned()),
            );
            return;
        };

        let password = optional_string(&password);
        // Omit retry persistence for password-protected archives so no
        // secret is ever written to operations history.
        let retry = password.is_none().then(|| {
            serde_json::json!({
                "kind": "compress",
                "sources": &sources,
                "destinationDir": &destination_dir,
                "format": format_id,
            })
            .to_string()
        });
        let target_paths = sources.clone();
        self.begin_operation("Compressing…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "compress", async move {
            match archive::compress_entries(
                sources,
                destination_dir,
                format,
                password,
                operation_id(),
                host,
            )
            .await
            {
                Ok(archive_path) => Outcome::ok(archive_path),
                Err(error) => Outcome::failed(error),
            }
            .with_context(retry, target_paths)
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compress_entries_with_options_impl(
        &mut self,
        sources: Vec<String>,
        destination_dir: String,
        format: String,
        password: String,
        level: String,
        split_volume_bytes: f64,
        archive_name: String,
    ) {
        if sources.is_empty() {
            self.finish_operation(
                "compress",
                "",
                Some("Select items to compress".to_owned()),
            );
            return;
        }
        if destination_dir.is_empty() {
            self.finish_operation(
                "compress",
                "",
                Some("Cannot determine archive destination".to_owned()),
            );
            return;
        }
        let Some(format) = archive_format(&format) else {
            self.finish_operation(
                "compress",
                "",
                Some("Unsupported archive format".to_owned()),
            );
            return;
        };
        let password = optional_string(&password);
        let options = archive::CompressOptions {
            password,
            level: archive::CompressionLevel::from_str_lossy(&level),
            split_volume_bytes: (split_volume_bytes.is_finite()
                && split_volume_bytes >= 65_536.0)
                .then_some(split_volume_bytes as u64),
            archive_name: optional_string(&archive_name),
        };
        let target_paths = sources.clone();
        self.begin_operation("Compressing…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "compress", async move {
            match archive::compress_entries_with_options(
                sources,
                destination_dir,
                format,
                options,
                operation_id(),
                host,
            )
            .await
            {
                Ok(archive_path) => Outcome::ok(archive_path),
                Err(error) => Outcome::failed(error),
            }
            .with_context(None, target_paths)
        });
    }


    pub(super) fn extract_archive_impl(
        &mut self,
        archive_path: String,
        destination_dir: String,
        password: String,
    ) {
        let archive_path = archive_path.to_string();
        if archive_path.is_empty() {
            return;
        }

        let destination_dir = optional_string(&destination_dir);
        let password = optional_string(&password);
        let password_supplied = password.is_some();
        self.begin_operation("Extracting…");
        let retry_json = serde_json::json!({
            "kind": "extract",
            "archive": &archive_path,
            "destination": destination_dir.clone().unwrap_or_default(),
        })
        .to_string();
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        let signal_target = archive_path.clone();
        runtime::spawn(async move {
            let result = archive::extract_archive(
                archive_path,
                destination_dir,
                password,
                operation_id(),
                host,
            )
            .await;

            thread.invoke_mut(move |workspace| match result {
                Ok(destination) => {
                    workspace.finish_operation_with_context(
                        "extract",
                        &destination,
                        None,
                        Some(retry_json),
                        &[signal_target],
                    );
                }
                Err(FileSystemError::WrongPassword(_)) => {
                    let message = if password_supplied {
                        "Incorrect password. Try again."
                    } else {
                        "This archive is encrypted. Enter a password."
                    };
                    workspace.settle_operation();
                    workspace
                        .request_archive_password(&signal_target, message);
                }
                Err(error) => workspace.finish_operation_with_context(
                    "extract",
                    "",
                    Some(friendly_error(&error.to_string())),
                    Some(retry_json),
                    &[signal_target],
                ),
            });
        });
    }


    pub(super) fn create_shortcuts_impl(&mut self, paths: Vec<String>, destination: String) {
        self.create_shortcuts_paths(paths, destination.to_string());
    }

    pub(super) fn create_shortcuts_paths(&mut self, paths: Vec<String>, destination: String) {
        if destination.is_empty() {
            return;
        }
        if !vfs::is_local_path(&destination) {
            self.finish_operation(
                "shortcut",
                "",
                Some("Shortcuts can only be created in local folders".to_owned()),
            );
            return;
        }

        // Links are a local-only operation; a link to a remote path would
        // not resolve outside dae.
        let sources: Vec<String> = paths
            .into_iter()
            .filter(|path| vfs::is_local_path(path))
            .collect();
        if sources.is_empty() {
            self.finish_operation(
                "shortcut",
                "",
                Some("Shortcuts can only be created for local files".to_owned()),
            );
            return;
        }

        self.begin_operation("Creating shortcut…");
        let thread = self.get_thread_handle();
        dispatch(thread, "shortcut", async move {
            match service::create_shortcuts(sources, destination).await {
                Ok(created) => Outcome::ok(created.into_iter().next().unwrap_or_default()),
                Err(error) => Outcome::failed(error),
            }
        });
    }

    pub(super) fn create_link_impl(&mut self, target: String, link_path: String, kind: String) {
        let link_kind = match kind.as_str() {
            "hardlink" => dae_core::fs::shortcuts::LinkKind::Hardlink,
            "junction" => dae_core::fs::shortcuts::LinkKind::Junction,
            _ => dae_core::fs::shortcuts::LinkKind::Symlink,
        };
        self.begin_operation("Creating link…");
        let thread = self.get_thread_handle();
        dispatch(thread, "shortcut", async move {
            match service::create_link(target, link_path, link_kind).await {
                Ok(created) => Outcome::ok(created),
                Err(error) => Outcome::failed(error),
            }
        });
    }

    pub(super) fn retarget_symlink_impl(&mut self, link_path: String, new_target: String) {
        self.begin_operation("Updating link target…");
        let thread = self.get_thread_handle();
        dispatch(thread, "shortcut", async move {
            match service::retarget_symlink(link_path.clone(), new_target).await {
                Ok(()) => Outcome::ok(link_path),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn rename_entries_batch_impl(&mut self, paths: Vec<String>, names: Vec<String>) {
        let paths = paths;
        let names = names;
        if paths.is_empty() || paths.len() != names.len() {
            return;
        }
        let retry = serde_json::json!({
            "kind": "rename_batch",
            "paths": &paths,
            "names": &names,
        })
        .to_string();
        let target_paths = paths.clone();
        let requests = paths
            .into_iter()
            .zip(names)
            .map(|(path, new_name)| dae_core::types::RenameRequest { path, new_name })
            .collect::<Vec<_>>();

        self.begin_operation("Renaming…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "rename", async move {
            match service::rename_entries_batch(requests, operation_id(), host).await {
                Ok(renamed) => Outcome::ok(renamed.into_iter().next().unwrap_or_default()),
                Err(error) => Outcome::failed(error),
            }
            .with_context(Some(retry), target_paths)
        });
    }


    pub(super) fn show_native_properties_impl(&mut self, path: String) -> bool {
        let path = path.to_string();
        // A network path has no shell object to show, and opening the OS sheet
        // on a `smb://` string would only produce a shell error dialog.
        if path.is_empty() || !vfs::is_local_path(&path) {
            return false;
        }
        platform::show_properties(&path)
    }


    pub(super) fn warm_shell_commands_impl(&mut self) {
        runtime::spawn(async {
            if let Err(error) = dae_core::fs::shell_commands::warm_shell_commands().await {
                log::warn!(target: "dae::workspace", "shell-command warm-up failed: {error}");
            }
        });
    }


    pub(super) fn invoke_shell_command_impl(&mut self, id: String, paths: Vec<String>) {
        let id = id.to_string();
        let paths = paths;
        if id.is_empty() {
            return;
        }
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        // Not a tracked operation: the launched app owns the result from here.
        // Only a failure to start comes back to dae, and it goes through the
        // same error toast every other command uses.
        runtime::spawn(async move {
            let result = dae_core::fs::shell_commands::invoke_shell_command(host, id, paths).await;
            if let Err(error) = result {
                thread.invoke_mut(move |workspace| {
                    let message = friendly_error(&error.to_string());
                    let kind = "shellCommand".to_owned();
                    let message_value = message.to_owned();
                    workspace
                        .set_last_error(message.to_owned());
                    workspace.emit_operation_failed(kind, message_value);
                });
            }
        });
    }


    pub(super) fn undo_impl(&mut self) {
        self.begin_operation("Undoing…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "undo", async move {
            match service::undo_operation(operation_id(), host).await {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn redo_impl(&mut self) {
        self.begin_operation("Redoing…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "redo", async move {
            match service::redo_operation(operation_id(), host).await {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn restore_trash_entries_impl(&mut self, ids: Vec<String>) {
        let ids = ids;
        if ids.is_empty() {
            return;
        }
        self.begin_operation("Restoring…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "restore_trash", async move {
            match trash_view::restore_trash_entries(ids, operation_id(), host).await {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }

    pub(super) fn restore_trash_entries_to_impl(&mut self, ids: Vec<String>, destination_dir: String) {
        if ids.is_empty() || destination_dir.trim().is_empty() {
            return;
        }
        self.begin_operation("Restoring…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "restore_trash", async move {
            match trash_view::restore_trash_entries_to(
                ids,
                destination_dir,
                operation_id(),
                host,
            )
            .await
            {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn delete_trash_entries_impl(&mut self, ids: Vec<String>) {
        let ids = ids;
        if ids.is_empty() {
            return;
        }
        self.begin_operation("Deleting permanently…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "purge_trash", async move {
            match trash_view::delete_trash_entries(ids, operation_id(), host).await {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn empty_trash_impl(&mut self) {
        self.begin_operation("Emptying Trash…");
        let host = host_for(self.get_thread_handle());
        let thread = self.get_thread_handle();
        dispatch(thread, "empty_trash", async move {
            match trash_view::empty_trash(operation_id(), host).await {
                Ok(_) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }

    /// Whether `path` is an existing local directory. Remote paths answer
    /// `true`: the dialog lets the transfer engine report their failures
    /// rather than blocking the GUI thread on a stat.
    pub(super) fn path_is_directory_impl(&self, path: String) -> bool {
        if path.is_empty() || !vfs::is_local_path(&path) {
            return !path.is_empty();
        }
        std::fs::metadata(path.as_str()).is_ok_and(|metadata| metadata.is_dir())
    }


    pub(super) fn open_path_impl(&mut self, path: String) {
        let path = path.to_string();
        if !vfs::is_local_path(&path) {
            self.finish_operation(
                "open",
                "",
                Some(
                    "Copy remote files to a local folder before opening them with a local app"
                        .to_owned(),
                ),
            );
            return;
        }
        if dae_core::fs::checksums::is_checksum_manifest_path(&path) {
            self.emit_checksum_verify_requested(path);
            return;
        }
        if let Err(message) = platform::open_path(&path) {
            self.finish_operation("open", "", Some(message));
            return;
        }
        self.record_recent_impl(String::from(path.as_str()), false, true);
    }

    pub(super) fn is_checksum_manifest_impl(&self, path: String) -> bool {
        dae_core::fs::checksums::is_checksum_manifest_path(&path)
    }


    pub(super) fn open_with_impl(&mut self, path: String) {
        let path = path.to_string();
        self.begin_operation("Opening…");
        let thread = self.get_thread_handle();
        dispatch(thread, "openWith", async move {
            match service::open_with(path).await {
                Ok(()) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn open_with_app_impl(
        &mut self,
        path: String,
        app_id: String,
        set_default: bool,
    ) {
        let path = path.to_string();
        let app_id = app_id.to_string();
        if path.trim().is_empty() || app_id.trim().is_empty() {
            self.finish_operation(
                "openWith",
                "",
                Some("Select an application".to_owned()),
            );
            return;
        }

        self.begin_operation(if set_default {
            "Setting as default…"
        } else {
            "Opening…"
        });
        let thread = self.get_thread_handle();
        dispatch(thread, "openWith", async move {
            match open_with::open_with_app(path, app_id, set_default).await {
                Ok(()) => Outcome::empty(),
                Err(error) => Outcome::failed(error),
            }
        });
    }


    pub(super) fn open_terminal_impl(&mut self, path: String) {
        let path = path.to_string();
        if !vfs::is_local_path(&path) {
            self.finish_operation(
                "terminal",
                "",
                Some("Only local directories can be opened in Terminal".to_owned()),
            );
            return;
        }
        match service::open_terminal(path) {
            Ok(()) => self.set_status("Opened in system terminal".to_owned()),
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.finish_operation("terminal", "", Some(message));
            }
        }
    }

    /// The shells the terminal can start, as JSON the settings page turns
    /// into menu rows. Probed once per process (see `pty::shell_profiles`),
    /// so opening the picker never walks `PATH` again.

    pub(super) fn terminal_shell_profiles_impl(&self) -> String {
        serde_json::to_string(dae_core::pty::shell_profiles())
            .unwrap_or_else(|_| "[]".to_owned())
    }

    /// Writes dae's integration block into the PowerShell profile, backing
    /// the file up and replacing an earlier block in place. Returns the
    /// line the settings page shows beside the button.

    pub(super) fn install_shell_integration_impl(&mut self) -> String {
        match dae_core::pty::install_shell_integration() {
            Ok(path) => format!("Wrote {}", path.display()),
            Err(error) => error,
        }
    }


    pub(super) fn selection_size_text_impl(&self, paths: Vec<String>) -> String {
        let mut total: u64 = 0;
        let mut counted = false;
        for path in paths.iter().map(|path| path.to_string()) {
            if !dae_core::fs::vfs::is_local_path(&path) {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
                counted = true;
            }
        }
        if counted {
            crate::format::size(total)
        } else {
            String::new()
        }
    }


    pub(super) fn is_browsable_archive_impl(&self, path: String) -> bool {
        dae_core::fs::archive_view::is_browsable_archive_path(&path.to_string())
    }

    /// The default app's own icon for `path`, as a `data:` URL the menu row
    /// paints in place of its glyph — the mark Explorer puts on its "Open"
    /// row. Empty when this desktop does not offer the affordance or the
    /// type has no icon, and the row falls back to its glyph.

    pub(super) fn default_open_icon_impl(&self, path: String) -> String {
        dae_core::fs::shell_commands::default_action_icon(&path.to_string()).unwrap_or_default()
    }


    pub(super) fn subdirectories_impl(&self, directory: String) -> Vec<String> {
        let directory = directory.to_string();
        let mut names: Vec<String> = Vec::new();
        if !directory.is_empty() && dae_core::fs::vfs::is_local_path(&directory) {
            if let Ok(entries) = std::fs::read_dir(&directory) {
                for entry in entries.flatten() {
                    // `file_type` avoids a second stat per entry on a network
                    // drive, which is the whole cost of this call.
                    let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
                    if !is_dir {
                        continue;
                    }
                    if let Ok(name) = entry.file_name().into_string() {
                        names.push(name);
                    }
                }
            }
        } else if !directory.is_empty()
            && matches!(
                dae_core::fs::vfs::scheme_of(&directory),
                Ok(dae_core::fs::url::Scheme::Archive)
            )
            && let Ok(backend) = dae_core::fs::vfs::resolve(&directory)
            && let Ok(view) = backend.read_dir(&directory)
        {
            for entry in view.entries {
                if entry.kind == dae_core::types::EntryKind::Directory {
                    names.push(entry.name);
                }
            }
        }
        // The menu and the completion list both read in name order, so the
        // order is decided once on the way out.
        names.sort_by(|left, right| {
            left.to_lowercase()
                .cmp(&right.to_lowercase())
                .then(left.cmp(right))
        });
        let mut out = Vec::new();
        for name in names {
            out.push(name);
        }
        out
    }


    pub(super) fn recent_directories_impl(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for recent in dae_core::fs::recents::list_recents().unwrap_or_default() {
            if recent.kind != dae_core::types::EntryKind::Directory {
                continue;
            }
            if seen.insert(recent.path.clone()) {
                out.push(recent.path);
            }
            if out.len() >= 32 {
                break;
            }
        }
        out
    }


    pub(super) fn expand_typed_path_impl(&self, text: String) -> String {
        Self::expand_shorthand(&text)
    }

/// Expands the typed-address shorthands. A leading `~` (alone or before a
/// separator) becomes the user's home; `%VAR%` and `$VAR`/`${VAR}` become
/// environment values. Anything that does not resolve stays as typed — the
/// navigation then reports the path in its own words, which is what
/// "keep what I typed" means.
    pub(super) fn expand_shorthand(text: &str) -> String {
    let expanded = if let Some(rest) = text.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with(['/', '\\']) {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| {
                    let home = home.to_string_lossy().into_owned();
                    if rest.is_empty() { home } else { format!("{home}{rest}") }
                })
                .unwrap_or_else(|| text.to_owned())
        } else {
            text.to_owned()
        }
    } else {
        text.to_owned()
    };
    Self::expand_percent(&Self::expand_dollar(&expanded))
}

/// `%VAR%` to the environment value, char-wise so multibyte text survives
/// untouched. An unresolvable pair is left exactly as typed.
    pub(super) fn expand_percent(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '%' && index + 1 < chars.len()
            && let Some(close) = chars[index + 1..].iter().position(|item| *item == '%')
        {
            let name: String = chars[index + 1..index + 1 + close].iter().collect();
            if !name.is_empty()
                && name.chars().all(|item| item.is_ascii_alphanumeric() || item == '_')
                && let Some(value) = std::env::var_os(&name)
            {
                out.push_str(&value.to_string_lossy());
                index += close + 2;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// `$VAR` and `${VAR}` to the environment value. A `$` that names nothing
/// stays — POSIX paths legally carry one.
    pub(super) fn expand_dollar(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '$' && index + 1 < chars.len() {
            if chars[index + 1] == '{' {
                if let Some(close) = chars[index + 2..].iter().position(|item| *item == '}') {
                    let name: String = chars[index + 2..index + 2 + close].iter().collect();
                    if let Some(value) = std::env::var_os(&name) {
                        out.push_str(&value.to_string_lossy());
                        index += close + 3;
                        continue;
                    }
                }
            } else {
                let mut end = index + 1;
                while end < chars.len()
                    && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                if end > index + 1 {
                    let name: String = chars[index + 1..end].iter().collect();
                    if let Some(value) = std::env::var_os(&name) {
                        out.push_str(&value.to_string_lossy());
                        index = end;
                        continue;
                    }
                }
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}


    pub(super) fn reveal_impl(&mut self, path: String) {
        self.reveal_paths_impl(vec![path]);
    }

    /// Reveals a whole selection in one visit: Windows reuses the open
    /// Explorer window and highlights every item, instead of one process
    /// and one window per row.

    pub(super) fn reveal_paths_impl(&mut self, paths: Vec<String>) {
        let paths: Vec<String> = paths
            .into_iter()
            .filter(|path| vfs::is_local_path(path))
            .collect();
        if paths.is_empty() {
            self.finish_operation(
                "reveal",
                "",
                Some("Remote items cannot be revealed in the system file manager".to_owned()),
            );
            return;
        }
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let outcome =
                tokio::task::spawn_blocking(move || platform::reveal_paths(&paths)).await;
            let error = match outcome {
                Ok(Ok(())) => return,
                Ok(Err(message)) => message,
                Err(error) => error.to_string(),
            };
            thread.invoke_mut(move |workspace| {
                workspace.finish_operation("reveal", "", Some(error));
            });
        });
    }


    pub(super) fn record_recent_impl(&mut self, path: String, is_directory: bool, opened: bool) {
        let path = path.to_string();
        if path.is_empty() {
            return;
        }
        let kind = if is_directory {
            dae_core::types::EntryKind::Directory
        } else {
            dae_core::types::EntryKind::File
        };
        let source = if opened {
            RecentSource::Opened
        } else {
            RecentSource::Visited
        };
        runtime::spawn(async move {
            let _ = dae_core::fs::recents::record_recent(path, kind, source).await;
            // The taskbar's frequent group follows the folders the user browses,
            // not the files they open. The request comes after the visit is on
            // disk, or the rebuild would read a list without the folder that
            // triggered it.
            if is_directory {
                crate::jump_list::refresh();
            }
        });
    }

    pub(super) fn pinyin_keys_impl(&self, text: String) -> String {
        dae_core::pinyin::search_keywords(&text)
    }


    pub(super) fn save_terminal_settings_impl(
        &mut self,
        font_size: i32,
        line_height: f64,
        family: String,
    ) {
        let mut settings = dae_core::settings::load_settings().unwrap_or_default();
        settings.terminal.font_size = font_size.clamp(8, 24) as u8;
        settings.terminal.line_height = (line_height as f32).clamp(0.8, 3.0);
        let family = family.to_string();
        settings.terminal.font_family = (!family.trim().is_empty()).then_some(family);

        match dae_core::settings::save_settings(settings) {
            Ok(saved) => {
                self.set_terminal_font_size(saved.terminal.font_size as i32);
                self.set_terminal_line_height(saved.terminal.line_height as f64);
                self.set_terminal_font_family(
                    saved.terminal.font_family.unwrap_or_default(),
                );
                self.set_status("Terminal settings saved".to_owned());
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn refresh_default_manager_impl(&mut self) {
        self.start_default_manager(None);
    }


    pub(super) fn set_shortcut_impl(&mut self, id: String, binding: String) {
        let id = id.to_string();
        if !dae_core::settings::default_shortcuts().contains_key(&id) {
            self.set_last_error("Unknown shortcut action".to_owned());
            return;
        }
        let binding = binding.to_string().trim().to_owned();
        if binding.len() > 64 || binding.chars().any(char::is_control) {
            self.set_last_error("Invalid shortcut format".to_owned());
            return;
        }
        self.apply_shortcut_change(move |shortcuts| {
            shortcuts.insert(id, binding);
        });
    }


    pub(super) fn reset_shortcut_impl(&mut self, id: String) {
        let id = id.to_string();
        let Some(binding) = dae_core::settings::default_shortcuts().get(&id).cloned() else {
            self.set_last_error("Unknown shortcut action".to_owned());
            return;
        };
        self.apply_shortcut_change(move |shortcuts| {
            shortcuts.insert(id, binding);
        });
    }


    pub(super) fn reset_shortcuts_impl(&mut self) {
        self.apply_shortcut_change(|shortcuts| {
            *shortcuts = dae_core::settings::default_shortcuts();
        });
    }

    /// Saves only the shortcut map. Loading first preserves the terminal
    /// typography and the cached file-manager flag that share the document.
    pub(super) fn apply_shortcut_change(
        &mut self,
        change: impl FnOnce(&mut HashMap<String, String>),
    ) {
        let mut settings = dae_core::settings::load_settings().unwrap_or_default();
        change(&mut settings.shortcuts);
        match dae_core::settings::save_settings(settings) {
            Ok(saved) => {
                self.set_shortcuts_json(shortcuts_json(&saved.shortcuts));
                self.set_status("Shortcuts saved".to_owned());
                self.set_last_error(String::new());
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn open_log_directory_impl(&mut self) {
        let directory = crate::logging::app_log_directory();
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.set_last_error(
                format!("Could not create log directory: {error}"),
            );
            return;
        }
        match platform::open_path(&directory.to_string_lossy()) {
            Ok(()) => self.set_status("Opened log directory".to_owned()),
            Err(message) => self.set_last_error(message.to_owned()),
        }
    }


    pub(super) fn open_crash_dump_directory_impl(&mut self) {
        let directory = crate::crash::dump_directory();
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.set_last_error(format!(
                "Could not create crash dump directory: {error}"
            ));
            return;
        }
        match platform::open_path(&directory.to_string_lossy()) {
            Ok(()) => self.set_status("Opened crash dump directory".to_owned()),
            Err(message) => self.set_last_error(message.to_owned()),
        }
    }


    pub(super) fn set_default_file_manager_impl(&mut self) {
        self.start_default_manager(Some(true));
    }


    pub(super) fn unset_default_file_manager_impl(&mut self) {
        self.start_default_manager(Some(false));
    }

    /// `None` re-reads the OS state; `Some(true/false)` registers or removes
    /// dae first. The blocking platform calls run off the Qt thread, and the
    /// busy flag drops overlapping requests the same way the Git operations do.
    pub(super) fn start_default_manager(&mut self, change: Option<bool>) {
        if self.default_manager_busy {
            return;
        }
        self.set_default_manager_busy(true);
        self.set_default_manager_error(String::new());
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let result = tokio::task::spawn_blocking(move || match change {
                Some(true) => default_manager::set(),
                Some(false) => default_manager::unset(),
                None => default_manager::status(),
            })
            .await
            .map_err(|error| {
                FileSystemError::Internal(format!("default_manager.status_failed: {error}"))
            })
            .and_then(|result| result);
            thread.invoke_mut(move |workspace| {
                workspace.adopt_default_manager(change, result)
            });
        });
    }

    pub(super) fn adopt_default_manager(
        &mut self,
        change: Option<bool>,
        result: Result<DefaultManagerStatus, FileSystemError>,
    ) {
        self.set_default_manager_busy(false);
        match result {
            Ok(status) => {
                self.set_default_manager_supported(status.supported);
                self.set_default_manager_is_default(status.is_default);
                self.set_default_manager_is_registered(status.is_registered);
                let detail = status
                    .detail
                    .as_deref()
                    .map(default_manager_detail)
                    .unwrap_or("");
                self.set_default_manager_detail(detail.to_owned());
                self.set_default_manager_error(String::new());
                if change.is_some() {
                    let _ = dae_core::settings::set_default_file_manager_cache(status.is_default);
                }
            }
            Err(error) => {
                self.set_default_manager_detail(String::new());
                let message = friendly_error(&error.to_string());
                self.set_default_manager_error(message.to_owned());
            }
        }
    }

    pub(super) fn set_archive_browse_password_impl(&mut self, archive_path: String, password: String) {
        if archive_path.trim().is_empty() {
            return;
        }
        dae_core::fs::archive_view::set_archive_password(
            Path::new(archive_path.trim()),
            &password,
        );
    }

    pub(super) fn clear_archive_browse_password_impl(&mut self, archive_path: String) {
        if archive_path.trim().is_empty() {
            return;
        }
        dae_core::fs::archive_view::clear_archive_password(Path::new(archive_path.trim()));
    }

    pub(super) fn is_writable_archive_impl(&self, path: String) -> bool {
        dae_core::fs::archive_view::is_writable_archive_path(&path)
    }

    /// Whether the mount owning `path` refuses writes (read-only mount
    /// or a Snapper snapshot tree). Gates the context menus' mutating
    /// verbs; the mount-table read is per menu open, never per listing.
    pub(super) fn is_read_only_path_impl(&self, path: String) -> bool {
        dae_core::fs::mount_info::path_is_read_only(Path::new(path.trim()))
    }

    pub(super) fn archive_target_path_impl(&self, path: String) -> String {
        dae_core::fs::archive_view::archive_target_from_url(&path).unwrap_or_default()
    }

    pub(super) fn resolve_sync_path_impl(&self, base_path: String, step_name: String, go_up: bool) -> String {
        let trimmed = base_path.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if go_up {
            if let Ok(url) = dae_core::fs::url::EntryUrl::parse(trimmed) {
                if let Some((parent, _)) = url.pop() {
                    return parent.to_string();
                }
                return String::new();
            }
            let p = Path::new(trimmed);
            return p
                .parent()
                .map(|pp| pp.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        let name = step_name.trim();
        if name.is_empty() {
            return String::new();
        }
        if let Ok(url) = dae_core::fs::url::EntryUrl::parse(trimmed) {
            if !matches!(url.location(), dae_core::fs::url::Location::Local { .. }) {
                let joined = url.join(name).to_string();
                if let Ok(backend) = vfs::resolve(&joined) {
                    if backend.stat(&joined).is_ok_and(|s| s.kind == EntryKind::Directory) {
                        return joined;
                    }
                }
                return String::new();
            }
        }
        let joined = Path::new(trimmed).join(name);
        if joined.is_dir() {
            dae_core::fs::types::normalize_path_for_display(&joined.to_string_lossy())
        } else {
            String::new()
        }
    }
}
