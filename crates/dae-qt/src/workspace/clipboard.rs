//! Extracted `Workspace` clipboard helpers and method implementations.

use std::path::Path;

use dae_core::error::FileSystemError;
use dae_core::fs::clipboard::{ClipboardEffect, SystemClipboardFiles};
#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
#[cfg(not(target_os = "linux"))]
use dae_core::fs::service;
use dae_core::fs::vfs;
use qtbridge::QmlObject;

use super::Workspace;
use super::ffi;
use super::operations::*;
#[cfg(not(target_os = "linux"))]
use crate::runtime;

/// The system clipboard's files (`None` when it holds no file list) and the
/// change counter. Linux reads Qt's clipboard on this thread; the other
/// shells ask the engine off the GUI thread.
#[cfg(target_os = "linux")]
pub(super) fn system_clipboard_snapshot() -> (Option<SystemClipboardFiles>, u32) {
    let files = crate::file_clipboard::read().map(|files| SystemClipboardFiles {
        paths: files.paths,
        effect: if files.cut {
            ClipboardEffect::Move
        } else {
            ClipboardEffect::Copy
        },
    });
    (files, crate::file_clipboard::sequence())
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn system_clipboard_snapshot() -> (Option<SystemClipboardFiles>, u32) {
    let mut files = service::read_files_from_clipboard().await.ok().flatten();
    if files.is_none() {
        // No `CF_HDROP`: an app may still be offering virtual files (Outlook
        // attachments, archive explorers). Snapshot is only taken when a paste
        // is about to run, which is the point where the bytes are wanted.
        files = service::read_virtual_files_from_clipboard().await.ok().flatten();
    }
    (files, system_clipboard_sequence())
}

/// Where a paste's files come from, once the system clipboard and the in-app
/// mirror have been reconciled.
pub(super) enum ClipboardContents {
    Empty,
    Files {
        paths: Vec<String>,
        effect: ClipboardEffect,
    },
}

pub(super) fn clipboard_paste_filename(kind: u8, stamp: &str, suffix: usize) -> String {
    let ext = if kind == 1 { "png" } else { "txt" };
    if suffix == 0 {
        format!("clipboard-{stamp}.{ext}")
    } else {
        format!("clipboard-{stamp}-{suffix}.{ext}")
    }
}

pub(super) fn write_clipboard_payload_file(
    directory: &Path,
    kind: u8,
    stamp: &str,
    payload: &[u8],
) -> Result<String, FileSystemError> {
    if !directory.is_dir() {
        return Err(FileSystemError::NotDirectory(
            directory.to_string_lossy().into_owned(),
        ));
    }
    for suffix in 0..10_000 {
        let candidate = directory.join(clipboard_paste_filename(kind, stamp, suffix));
        if candidate.symlink_metadata().is_err() {
            dae_core::fs::atomic::write_atomic(&candidate, payload)?;
            return Ok(candidate.to_string_lossy().into_owned());
        }
    }
    Err(FileSystemError::AlreadyExists(
        "clipboard target collision limit exceeded".to_owned(),
    ))
}

/// The system clipboard wins when it holds a file list other than the one this
/// shell placed there and another app has changed it since; otherwise the
/// in-app mirror keeps remote entries (and failed system writes) alive.
pub(super) fn clipboard_contents(
    system: Option<SystemClipboardFiles>,
    own: &[String],
    mirror: &[String],
    mirror_mode: &str,
    system_unchanged: bool,
) -> ClipboardContents {
    if let Some(files) = system {
        if !files.paths.is_empty() && files.paths != own && !system_unchanged {
            return ClipboardContents::Files {
                paths: files.paths,
                effect: files.effect,
            };
        }
    }
    if mirror.is_empty() {
        return ClipboardContents::Empty;
    }
    let effect = match mirror_mode {
        "cut" => ClipboardEffect::Move,
        "link" => ClipboardEffect::Link,
        _ => ClipboardEffect::Copy,
    };
    ClipboardContents::Files {
        paths: mirror.to_vec(),
        effect,
    }
}

impl Workspace {

    pub(super) fn start_drag_out_impl(&self, paths: Vec<String>, mode: String,
                      signal: String, count: i32, verdict: String,
                      ink: String, canvas: String) {
        if paths.is_empty() {
            return;
        }

        // Qt::CopyAction | Qt::MoveAction | Qt::LinkAction are 1, 2 and 4.
        let actions = match mode.to_string().as_str() {
            "copy" => 1,
            "move" => 2,
            "link" => 4,
            _ => 1 | 2 | 4,
        };
        if !ffi::start_file_drag(
            &paths,
            actions,
            &signal,
            count.max(1),
            &verdict,
            &ink,
            &canvas,
        ) {
            log::warn!(target: "dae::workspace", "could not start the file drag");
        }
    }


    pub(super) fn local_drop_paths_impl(&self, urls: Vec<String>) -> Vec<String> {
        ffi::local_drop_paths(&urls)
    }


    pub(super) fn copy_text_impl(&mut self, text: String) -> bool {
        if text.is_empty() {
            return false;
        }
        // Deliberately quiet: "复制路径" and the checksum rows word their own
        // confirmation, and a toast from here would say the wrong one.
        ffi::set_clipboard_text(&text);
        self.clear_clipboard_impl();
        self.system_clipboard_paths.clear();
        self.set_clipboard_pastable(true);
        true
    }


    pub(super) fn set_clipboard_impl(&mut self, mode: String, paths: Vec<String>) {
        let mode = mode.to_string();
        if paths.is_empty() {
            self.clear_clipboard_impl();
            return;
        }
        let paths = paths;
        self.set_clipboard_state(&mode, &paths);

        // Only local paths mean anything to another file manager; remote
        // entries stay in the in-app mirror and are pasted by this shell
        // alone.
        let local: Vec<String> = paths
            .into_iter()
            .filter(|path| vfs::is_local_path(path))
            .collect();
        self.system_clipboard_paths = local.clone();

        // Linux's clipboard is Qt's, so the GUI thread writes it and then
        // records the sequence the write produced. The other shells go
        // through the engine's system clipboard on a worker.
        #[cfg(target_os = "linux")]
        {
            if local.is_empty() {
                return;
            }
            let cut = mode == "cut";
            crate::file_clipboard::write(&local, cut);
            self.system_clipboard_sequence = crate::file_clipboard::sequence();
        }

        #[cfg(not(target_os = "linux"))]
        {
            self.system_clipboard_sequence = system_clipboard_sequence();
            if local.is_empty() {
                return;
            }
            let effect = if mode == "cut" {
                ClipboardEffect::Move
            } else {
                ClipboardEffect::Copy
            };
            runtime::spawn(async move {
                if let Err(error) = service::write_files_to_clipboard(local, effect).await {
                    log::warn!(target: "dae::workspace", "could not place the selection on the system clipboard: {error}");
                }
            });
        }
    }


    pub(super) fn clear_clipboard_impl(&mut self) {
        self.clipboard_mode = String::new();
        self.clipboard_paths = Vec::new();
        self.clipboard_generation += 1;
    }

    /// Writes the mirror without touching the system clipboard.
    pub(super) fn set_clipboard_state(&mut self, mode: &str, paths: &[String]) {
        self.set_clipboard_mode(mode.to_owned());
        self.set_clipboard_paths(paths.to_vec());
        self.set_clipboard_pastable(false);
        self.clipboard_generation += 1;
    }

    pub(super) fn paste_clipboard_payload(&mut self, destination: String, kind: u8, payload: Vec<u8>) {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        self.begin_operation("Creating…");
        let thread = self.get_thread_handle();
        dispatch(thread, "create", async move {
            let outcome = tokio::task::spawn_blocking(move || {
                write_clipboard_payload_file(Path::new(&destination), kind, &stamp, &payload)
            })
            .await;
            match outcome {
                Ok(Ok(created)) => Outcome::ok(created),
                Ok(Err(error)) => Outcome::failed(error),
                Err(error) => Outcome::failed(FileSystemError::Internal(error.to_string())),
            }
        });
    }


    pub(super) fn paste_into_impl(&mut self, destination: String) {
        let destination = destination.to_string();
        let own = self.system_clipboard_paths.clone();
        let sequence = self.system_clipboard_sequence;
        let mirror = self.clipboard_paths.clone();
        let mirror_mode = self.clipboard_mode.to_string();

        #[cfg(target_os = "linux")]
        {
            let (system, current) = system_clipboard_snapshot();
            let contents =
                clipboard_contents(system, &own, &mirror, &mirror_mode, current == sequence);
            self.apply_paste(contents, destination);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let (system, current) = system_clipboard_snapshot().await;
                let contents = clipboard_contents(
                    system,
                    &own,
                    &mirror,
                    &mirror_mode,
                    current == sequence,
                );
                let _ = thread
                    .invoke_mut(move |workspace| workspace.apply_paste(contents, destination));
            });
        }
    }

    pub(super) fn apply_paste(&mut self, contents: ClipboardContents, destination: String) {
        match contents {
            ClipboardContents::Empty => {
                if vfs::is_local_path(&destination) {
                    let mut payload = Vec::new();
                    let kind = ffi::read_clipboard_payload(&mut payload);
                    if (kind == 1 || kind == 2) && !payload.is_empty() {
                        self.paste_clipboard_payload(destination, kind, payload);
                        return;
                    }
                }
                self.finish_operation("copy", "", Some("Clipboard is empty".to_owned()))
            }
            ClipboardContents::Files {
                paths,
                effect: ClipboardEffect::Link,
            } => self.create_shortcuts_paths(paths, destination),
            ClipboardContents::Files { paths, effect } => {
                let list = paths.to_vec();
                self.transfer_entries_impl(
                    list,
                    destination,
                    effect == ClipboardEffect::Move,
                );
            }
        }
    }


    pub(super) fn paste_shortcut_into_impl(&mut self, destination: String) {
        let destination = destination.to_string();
        if destination.is_empty() {
            return;
        }
        let own = self.system_clipboard_paths.clone();
        let sequence = self.system_clipboard_sequence;
        let mirror = self.clipboard_paths.clone();
        let mirror_mode = self.clipboard_mode.to_string();

        #[cfg(target_os = "linux")]
        {
            let (system, current) = system_clipboard_snapshot();
            let contents =
                clipboard_contents(system, &own, &mirror, &mirror_mode, current == sequence);
            self.apply_shortcut_paste(contents, destination);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let (system, current) = system_clipboard_snapshot().await;
                let contents = clipboard_contents(
                    system,
                    &own,
                    &mirror,
                    &mirror_mode,
                    current == sequence,
                );
                let _ = thread.invoke_mut(move |workspace| {
                    workspace.apply_shortcut_paste(contents, destination)
                });
            });
        }
    }

    pub(super) fn apply_shortcut_paste(
        &mut self,
        contents: ClipboardContents,
        destination: String,
    ) {
        match contents {
            ClipboardContents::Empty => self.finish_operation(
                "shortcut",
                "",
                Some("Clipboard is empty".to_owned()),
            ),
            ClipboardContents::Files { paths, .. } => {
                self.create_shortcuts_paths(paths, destination)
            }
        }
    }


    pub(super) fn refresh_clipboard_impl(&mut self) {
        #[cfg(not(target_os = "linux"))]
        let generation = self.clipboard_generation;
        let own = self.system_clipboard_paths.clone();

        #[cfg(target_os = "linux")]
        {
            let (system, sequence) = system_clipboard_snapshot();
            self.apply_clipboard_refresh(system, sequence, &own);
        }

        #[cfg(not(target_os = "linux"))]
        {
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let (system, sequence) = match service::read_files_from_clipboard().await {
                    Ok(system) => (system, system_clipboard_sequence()),
                    Err(_) => return,
                };
                thread.invoke_mut(move |workspace| {
                    // An in-app copy that happened after the read wins.
                    if workspace.clipboard_generation != generation {
                        return;
                    }
                    workspace.apply_clipboard_refresh(system, sequence, &own);
                });
            });
        }
    }

    pub(super) fn apply_clipboard_refresh(
        &mut self,
        system: Option<SystemClipboardFiles>,
        sequence: u32,
        own: &[String],
    ) {
        match system {
            Some(files) if !files.paths.is_empty() => {
                // Our own list may include remote paths the system clipboard
                // never saw, so only an outside list replaces the mirror.
                if files.paths != own {
                    let mode = match files.effect {
                        ClipboardEffect::Move => "cut",
                        ClipboardEffect::Link => "link",
                        ClipboardEffect::Copy => "copy",
                    };
                    self.set_clipboard_state(mode, &files.paths);
                    self.system_clipboard_sequence = sequence;
                }
                self.set_clipboard_pastable(false);
            }
            _ => {
                if !own.is_empty() {
                    // The file list this shell placed was replaced by
                    // something else (text, another app's data).
                    self.clear_clipboard_impl();
                    self.system_clipboard_paths.clear();
                    self.system_clipboard_sequence = sequence;
                }
                let has_payload =
                    self.clipboard_mode.is_empty() && ffi::clipboard_has_payload();
                self.set_clipboard_pastable(has_payload);
            }
        }
    }
}
