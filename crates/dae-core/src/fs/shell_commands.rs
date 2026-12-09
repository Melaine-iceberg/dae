//! The context menu's third-party command section, for every desktop platform —
//! "应用扩展" in the UI, the rows the *installed applications* contribute rather
//! than the ones dae declares itself.
//!
//! Each platform reaches the same three-step shape, through a different
//! mechanism:
//!
//! | Platform | Declared in | Hosted by |
//! |---|---|---|
//! | Windows | each package's `AppxManifest.xml` (`desktop5:Verb`), legacy `shellex` handlers, static `shell` verbs | `CoCreateInstance` → `IExplorerCommand` / `IContextMenu` |
//! | macOS | each bundle's `Info.plist` (`NSServices`) | `NSPerformService` |
//! | Linux | each service menu's `.desktop` (`Actions`, `MimeType`) | the `Exec` line, run directly |
//!
//! What is shared lives here: the row type, the selection a row is matched
//! against, and the Explorer-style grouping applied to the finished list. Each
//! platform module under this one owns its own discovery, matching and
//! invocation.
//!
//! # What this module deliberately does not claim
//!
//! The three mechanisms are not equally capable, and the section is honest about
//! it rather than uniform in appearance:
//!
//! - **Windows** hosts the packaged `IExplorerCommand` verbs (out of process),
//!   the legacy `HKCR\*\shellex` handlers (7-Zip, WinRAR, TortoiseSVN; loaded
//!   in process, the same contract Explorer accepts) and the static registry
//!   verbs, including their `SubCommands` flyouts and the folder background.
//!   See `windows.rs`.
//! - **macOS** hosts Services only. A Finder Sync extension — what Dropbox,
//!   Figma and GitHub Desktop ship — is loaded by Finder and by Finder alone, so
//!   no third-party host can enumerate or run one. The section is therefore
//!   narrower than Finder's own menu. See `macos.rs`.
//! - **Linux** has no OS-wide extension point at all; each file manager defines
//!   its own. This hosts KDE's service menus, which are the closest thing to the
//!   Windows verb model — a declarative `MimeType` + `Actions` pair that any
//!   process can read and run. GNOME's per-manager mechanisms are not read. See
//!   `linux.rs`.
//!
//! A platform with none of these answers with an empty list, so the frontend
//! renders one section unconditionally and it simply does not appear.

use crate::error::FileSystemError;
use serde::Serialize;

// The `.desktop` / `.thumbnailer` INI dialect. Linux's shell-command backend
// uses all of it; `fs::thumbnails::linux` compiles on other hosts under
// `cfg(test)` as well and only needs the parser, so the module is visible there
// too. Only the Linux backends call the rest of it, hence the `dead_code`
// allowance off Linux.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod desktop_entry;
#[cfg(any(target_os = "macos", test))]
mod plist;
// Linux is compiled under `cfg(test)` as well as on its own platform, so the
// backend at least type-checks and its host-independent tests run on the machine
// it is written on. Nothing calls into it there, hence the `dead_code` allowance.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

// The command bodies below are identical on every platform; only the module
// behind this alias differs. Keeping the alias means one call site each.
#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(windows)]
use windows as backend;

/// One row of the application-extensions section of a context menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellCommand {
    /// Identifier of the command, unique within this platform's namespace, and
    /// the value [`invoke_shell_command`] is called back with. Opaque to the
    /// frontend, which only round-trips it.
    ///
    /// What it actually names is platform-specific, because the mechanisms are:
    /// the verb's CLSID on Windows, `<bundle path>#<index>` on macOS (a service
    /// has no identifier of its own), `<desktop file>#<action>` on Linux.
    pub id: String,
    /// Menu text, exactly as the owning application worded it — which is why no
    /// row in this section is translated by dae.
    pub label: String,
    /// 16–32px icon as a `data:` URL. Extracted through the OS on Windows,
    /// resolved from the icon theme on Linux; macOS service declarations carry
    /// no icon, so it stays `None` there and the menu draws its own.
    pub icon_data_url: Option<String>,
    /// Owning app's display name, set only when that app contributes more than
    /// one command to this menu. Explorer groups those under an app flyout; a
    /// lone command is shown inline instead.
    pub group: Option<String>,
    /// The provider asked for a separator above this row. Windows only: no
    /// other platform's declarations carry a separator flag.
    pub separator_before: bool,
    /// The provider reports the command greyed out. Windows only, for the same
    /// reason.
    pub disabled: bool,
    /// True when matched against a concrete file type, ProgID, perceived type,
    /// or non-wildcard MIME rather than a universal catch-all (`*`,
    /// `AllFilesystemObjects`, `Directory`).
    #[serde(default)]
    pub specific: bool,
    /// The provider's own flyout under this row.
    ///
    /// Windows is the only platform whose declarations nest (`IExplorerCommand
    /// ::EnumSubCommands`, `IContextMenu` submenus and `SubCommands` verbs);
    /// the other two always answer empty. A child's `id` is what
    /// [`invoke_shell_command`] is called back with, exactly like a top-level
    /// row, and it is opaque to the frontend.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ShellCommand>,
}

/// What was right-clicked, reduced to what the platform's matching needs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    kind: SelectionKind,
    /// Lowercase, leading dot (`".zip"`); empty for a file without extension.
    extension: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionKind {
    File,
    Directory,
    /// The folder's own empty area: Explorer's `Directory\Background` surface.
    /// The folder itself is the shell item a handler runs on, but the menu is
    /// the one for "no entry was clicked", not the folder's item menu.
    #[cfg_attr(not(windows), allow(dead_code))]
    Background,
}

impl Selection {
    /// Reduces a selection to a single kind. The right-clicked entry decides:
    /// a mixed selection is still "the file menu" or "the folder menu" depending
    /// on where the click landed, which is the rule Explorer follows.
    fn for_paths(primary: &str, paths: &[String]) -> Result<Self, FileSystemError> {
        if paths.is_empty() {
            return Err(FileSystemError::InvalidInput(
                "fs.shell_command_empty_selection".into(),
            ));
        }

        let metadata = std::fs::metadata(primary).map_err(FileSystemError::from)?;
        Ok(if metadata.is_dir() {
            Self {
                kind: SelectionKind::Directory,
                extension: String::new(),
            }
        } else {
            Self {
                kind: SelectionKind::File,
                extension: extension_of(primary),
            }
        })
    }

    /// The menu of a folder's empty area. `primary` is the folder the listing
    /// shows, and it is also the shell item the commands run on — the same
    /// pairing Explorer gives a `Directory\Background` handler.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn background(primary: &str) -> Result<Self, FileSystemError> {
        let metadata = std::fs::metadata(primary).map_err(FileSystemError::from)?;
        if !metadata.is_dir() {
            return Err(FileSystemError::InvalidInput(
                "fs.shell_command_background_needs_directory".into(),
            ));
        }
        Ok(Self {
            kind: SelectionKind::Background,
            extension: String::new(),
        })
    }
}

/// Lowercase extension with a leading dot, or an empty string.
fn extension_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|value| format!(".{}", value.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

/// Collapses per-type registrations into one row per command and gives commands
/// from a multi-command app their Explorer-style group name.
///
/// Grouping is decided after visibility, so an app whose second command is
/// hidden for this selection contributes one inline row, not a one-entry flyout.
fn assign_groups(rows: Vec<(String, ShellCommand)>) -> Vec<ShellCommand> {
    use std::collections::HashMap;

    let mut per_app: HashMap<String, usize> = HashMap::new();
    for (app, _) in &rows {
        *per_app.entry(app.clone()).or_default() += 1;
    }

    let mut items: Vec<ShellCommand> = rows
        .into_iter()
        .map(|(app, mut item)| {
            if per_app.get(app.as_str()).copied().unwrap_or(0) > 1 {
                item.group = Some(app);
            }
            item
        })
        .collect();

    // Inline rows first, then app flyouts — the order Explorer uses, and the one
    // that keeps a stray installed extension from pushing dae's own items
    // around. Case-insensitive because that is how menus read; the sort is
    // stable, so equal labels keep provider order.
    items.sort_by(|left, right| {
        let key = |item: &ShellCommand| {
            (
                item.group.clone().map(|group| group.to_lowercase()),
                !item.specific,
                item.label.to_lowercase(),
            )
        };
        match (&left.group, &right.group) {
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            _ => key(left).cmp(&key(right)),
        }
    });
    items
}

/// Lists the installed apps' right-click commands for this selection.
///
/// Returns an empty list when the platform has no extension point, and for
/// selections that cannot be turned into shell items, so the frontend can render
/// one section unconditionally.
pub async fn list_shell_commands(
    paths: Vec<String>,
    primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    // The mechanisms are all driven by real local paths: a shell item array
    // (Windows), a file URL (macOS), an `Exec` expansion (Linux). A remote
    // backend (SFTP, SMB, cloud) has no such path, and the caller renders no
    // section for it.
    if !crate::fs::vfs::is_local_path(&primary) {
        return Ok(Vec::new());
    }
    backend::list(paths, primary).await
}

/// Lists the installed apps' commands for a folder's empty area.
///
/// Explorer calls this surface `Directory\Background`: the folder itself is
/// the shell item the command receives, but only the verbs registered for the
/// background appear. Only Windows declares such commands; the other platforms
/// answer empty.
pub async fn list_shell_background_commands(
    primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    if !crate::fs::vfs::is_local_path(&primary) {
        return Ok(Vec::new());
    }
    backend::list_background(primary).await
}

/// Runs one command against the same paths it was listed for.
///
/// `host` is only there for the platforms whose mechanism has to be entered on
/// the UI thread (macOS and its `NSPerformService`); the Windows and Linux
/// backends never touch it.
pub async fn invoke_shell_command(
    host: std::sync::Arc<dyn crate::host::Host>,
    id: String,
    paths: Vec<String>,
) -> Result<(), FileSystemError> {
    backend::invoke(host, id, paths).await
}

/// The icon of the app the desktop would run for `path`, as a `data:` URL.
///
/// Explorer's "Open" row carries this mark, so the menu can show which app a
/// file opens in without spending a row on its name. Windows and Linux offer
/// the affordance (the association default's icon, and glib's default
/// handler's theme icon); Finder labels the row and leaves the icon out, so
/// there is nothing to mirror there.
#[cfg(windows)]
pub fn default_action_icon(path: &str) -> Option<String> {
    windows::default_action_icon(path)
}

#[cfg(target_os = "linux")]
pub fn default_action_icon(path: &str) -> Option<String> {
    linux::default_action_icon(path)
}

/// See the Windows definition: the other desktops do not put the default app's
/// icon on their menu row, so the answer is "nothing to draw".
#[cfg(not(any(windows, target_os = "linux")))]
pub fn default_action_icon(_path: &str) -> Option<String> {
    None
}

/// Primes the shell-command path before the user's first right-click.
///
/// Called once from the frontend once the UI is on screen. The costs worth
/// moving off the first right-click are platform-specific — COM surrogate
/// activation on Windows, the bundle scan on macOS, the service-menu scan on
/// Linux — and each module's `warm` moves its own.
pub async fn warm_shell_commands() -> Result<(), FileSystemError> {
    backend::warm().await
}

/// Platforms with none of the three mechanisms: the section stays empty rather
/// than pretending otherwise.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod backend {
    use super::ShellCommand;
    use FileSystemError;

    pub(super) async fn list(
        _paths: Vec<String>,
        _primary: String,
    ) -> Result<Vec<ShellCommand>, FileSystemError> {
        Ok(Vec::new())
    }

    pub(super) async fn list_background(
        _primary: String,
    ) -> Result<Vec<ShellCommand>, FileSystemError> {
        Ok(Vec::new())
    }

    pub(super) async fn invoke(
        _host: std::sync::Arc<dyn crate::host::Host>,
        id: String,
        _paths: Vec<String>,
    ) -> Result<(), FileSystemError> {
        Err(FileSystemError::Unsupported(format!(
            "fs.shell_command_unsupported_platform: {id}"
        )))
    }

    pub(super) async fn warm() -> Result<(), FileSystemError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(label: &str) -> ShellCommand {
        ShellCommand {
            id: label.to_string(),
            label: label.to_string(),
            icon_data_url: None,
            group: None,
            separator_before: false,
            disabled: false,
            specific: false,
            children: Vec::new(),
        }
    }

    #[test]
    fn a_lone_command_stays_inline_and_a_pair_becomes_a_flyout() {
        let items = assign_groups(vec![
            ("Terminal".into(), command("在终端中打开")),
            ("Zed".into(), command("Open in Zed")),
            ("Zed".into(), command("Open Project in Zed")),
        ]);

        assert_eq!(items[0].label, "在终端中打开");
        assert_eq!(items[0].group, None);
        // Grouped rows sort after the inline ones and keep their app together.
        assert_eq!(items[1].group.as_deref(), Some("Zed"));
        assert_eq!(items[2].group.as_deref(), Some("Zed"));
        assert_eq!(items[1].label, "Open in Zed");
        assert_eq!(items[2].label, "Open Project in Zed");
    }
}
