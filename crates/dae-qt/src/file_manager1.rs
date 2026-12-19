//! The `org.freedesktop.FileManager1` service on the Linux session bus.
//!
//! Registering `inode/directory` with `xdg-mime` only covers callers that ask
//! the MIME database (`xdg-open`, `gio open`, the portal's fallback). Many
//! applications — xdg-desktop-portal's `OpenDirectory`, Zed's "reveal in file
//! manager", Chrome's "show in folder", Electron's
//! `shell.showItemInFolder` — instead call `ShowItems` on
//! `org.freedesktop.FileManager1`, a well-known name owned by the desktop's
//! file manager. Nautilus, Nemo, Caja and Thunar ship a D-Bus activation file
//! for that name; Dolphin and PCManFM-Qt claim it while running. dae has to do
//! the same or those callers keep opening whichever file manager got there
//! first, no matter what `mimeapps.list` says.
//!
//! The service lives in the shell process and forwards each method to the
//! existing activation pipeline (`select`, `open`, `properties`), so a reveal
//! reuses the same tab/selection/raise rules as a second `dae` launch. When the
//! shell is not running, the user-level
//! `~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service` starts
//! it; `set()` writes that file and `unset()` removes it.
//!
//! A running file manager cannot be replaced: D-Bus only lets a new owner take
//! a name when the current owner allowed replacement, and Nautilus requests the
//! name with no flags. If another file manager already owns it, dae queues for
//! the name and takes over when that process exits; the reveal stays with the
//! running file manager until then.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use zbus::fdo::RequestNameFlags;
use zbus::interface;
use zbus::Connection;

use crate::activation;

const BUS_NAME: &str = "org.freedesktop.FileManager1";
const OBJECT_PATH: &str = "/org/freedesktop/FileManager1";
const SERVICE_FILE: &str = "org.freedesktop.FileManager1.service";
const STARTUP_FLAG: &str = "--file-manager1";

/// The service object. zbus generates the D-Bus methods from this block; the
/// names become `ShowFolders`, `ShowItems` and `ShowItemProperties`.
struct FileManager1;

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManager1 {
    /// Show the contents of each folder.
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        forward("open", &uris, &startup_id);
    }

    /// Highlight each item inside its parent folder. This is the method the
    /// xdg-desktop-portal calls for `OpenDirectory`, including the Zed reveal
    /// path; a directory is highlighted, not entered.
    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        forward("select", &uris, &startup_id);
    }

    /// Highlight each item and open the inspector for it. The shell's
    /// inspector is the in-app equivalent of a properties window.
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        forward("properties", &uris, &startup_id);
    }
}

fn forward(command: &str, uris: &[String], _startup_id: &str) {
    // StartupId is a compositor focus token. Qt exposes no public setter for
    // the token, so the reveal relies on the existing `requestActivate` path;
    // the argument is accepted (and validated) for interface compatibility.
    let paths = local_paths(uris);
    if !paths.is_empty() {
        activation::enqueue_external(command, &paths);
    }
}

/// The connection that owns the name, kept for the life of the process. zbus's
/// default runtime keeps its connection running on a helper thread while no
/// `block_on` call drives it; dropping this would drop the name with it.
static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);

/// Serves the interface and asks for the bus name, queueing behind another
/// file manager when it already owns the name.
pub(crate) fn acquire() {
    let mut guard = CONNECTION
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if guard.is_none() {
        let connection = match zbus::block_on(Connection::session()) {
            Ok(connection) => connection,
            Err(error) => {
                log::warn!(
                    target: "dae::file_manager1",
                    "could not connect to the session bus: {error}"
                );
                return;
            }
        };
        if let Err(error) =
            zbus::block_on(connection.object_server().at(OBJECT_PATH, FileManager1))
        {
            log::warn!(
                target: "dae::file_manager1",
                "could not export {OBJECT_PATH}: {error}"
            );
            return;
        }
        *guard = Some(connection);
    }

    let Some(connection) = guard.as_ref() else {
        return;
    };
    // `AllowReplacement` lets the next default file manager replace dae; the
    // missing `DoNotQueue` keeps the request waiting behind a running Nautilus
    // or Dolphin instead of failing outright. `ReplaceExisting` cannot help
    // against Nautilus: it requested the name without `AllowReplacement`.
    match zbus::block_on(
        connection.request_name_with_flags(BUS_NAME, RequestNameFlags::ALLOW_REPLACEMENT),
    ) {
        Ok(reply) => log::info!(
            target: "dae::file_manager1",
            "requested {BUS_NAME}: {reply:?}"
        ),
        Err(error) => log::warn!(
            target: "dae::file_manager1",
            "could not request {BUS_NAME}: {error}"
        ),
    }
}

/// Drops dae's claim on the name. A queued request is cancelled too.
pub(crate) fn release() {
    let guard = CONNECTION
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(connection) = guard.as_ref() else {
        return;
    };
    match zbus::block_on(connection.release_name(BUS_NAME)) {
        Ok(released) => log::debug!(
            target: "dae::file_manager1",
            "released {BUS_NAME}: {released}"
        ),
        Err(error) => log::warn!(
            target: "dae::file_manager1",
            "could not release {BUS_NAME}: {error}"
        ),
    }
}

/// Writes the user-level activation file.
///
/// The user data directory is searched before `/usr/share/dbus-1/services`, so
/// this file shadows the Nautilus one for this account without touching the
/// system copy. dbus-daemon and dbus-broker both watch the directory, so a file
/// written from a running shell is picked up without a reload.
pub(crate) fn install_activation(exe: &Path) -> Result<(), String> {
    let path = activation_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    fs::write(&path, activation_contents(exe))
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// Removes the activation file only when it is ours; a service file another
/// application put at the same path is left alone.
pub(crate) fn remove_activation() {
    let Ok(path) = activation_path() else {
        return;
    };
    let Ok(contents) = fs::read_to_string(&path) else {
        return;
    };
    if contents.contains(STARTUP_FLAG) {
        let _ = fs::remove_file(&path);
    }
}

fn activation_contents(exe: &Path) -> String {
    format!(
        "[D-BUS Service]\n\
         Name={BUS_NAME}\n\
         Exec={} {STARTUP_FLAG}\n",
        exec_program(exe)
    )
}

/// The activation file's `Exec=` value.
///
/// D-Bus parses service files with a shell-like splitter, so a path with a
/// space has to be quoted and escaped, the same way a desktop entry's `Exec=`
/// does. Unlike a desktop entry, `%` has no field-code meaning here.
pub(crate) fn exec_program(exe: &Path) -> String {
    let text = exe.to_string_lossy();
    let needs_quotes = text
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'));
    if !needs_quotes {
        return text.into_owned();
    }
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub(crate) fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
}

fn activation_path() -> Result<PathBuf, String> {
    data_home()
        .map(|data| data.join("dbus-1/services").join(SERVICE_FILE))
        .ok_or_else(|| "neither XDG_DATA_HOME nor HOME is set".to_owned())
}

/// The local file paths in a `FileManager1` URI list. Non-`file` URIs have no
/// local path to reveal and are dropped.
fn local_paths(uris: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    for uri in uris {
        let Ok(url) = url::Url::parse(uri) else {
            continue;
        };
        let Ok(path) = url.to_file_path() else {
            continue;
        };
        paths.push(path.to_string_lossy().into_owned());
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::{activation_contents, exec_program, local_paths};
    use std::path::Path;

    #[test]
    fn the_activation_file_names_the_bus_and_the_startup_flag() {
        let contents = activation_contents(Path::new("/opt/dae/dae"));
        assert!(contents.contains("Name=org.freedesktop.FileManager1"));
        assert!(contents.contains("Exec=/opt/dae/dae --file-manager1"));
    }

    #[test]
    fn a_path_with_spaces_is_quoted_for_the_dbus_parser() {
        let quoted = exec_program(Path::new("/opt/my apps/dae"));
        assert_eq!(quoted, "\"/opt/my apps/dae\"");
        assert_eq!(activation_contents(Path::new("/opt/my apps/dae")), {
            "[D-BUS Service]\n\
             Name=org.freedesktop.FileManager1\n\
             Exec=\"/opt/my apps/dae\" --file-manager1\n"
        });
    }

    #[test]
    fn only_file_uris_become_paths() {
        let paths = local_paths(&[
            "file:///tmp/a%20b".to_owned(),
            "https://example.com/folder".to_owned(),
            "file:///tmp/plain".to_owned(),
        ]);
        assert_eq!(paths, ["/tmp/a b", "/tmp/plain"]);
    }
}
