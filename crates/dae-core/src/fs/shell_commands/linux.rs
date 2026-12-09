//! Linux right-click commands — KDE's *service menus*, the `kio/servicemenus`
//! `.desktop` files that Dolphin and other KIO-based file managers render.
//!
//! # Why this mechanism and not another
//!
//! Linux has no OS-wide context-menu extension point. Every file manager
//! defines its own: Nautilus loads in-process C/Python extensions, Thunar reads
//! its own `uca.xml`, Nemo has another format again. None is hostable by a
//! foreign process and none is shared.
//!
//! KDE's service menus are the exception that matters, for two reasons:
//!
//! 1. **They are declarative.** A service menu is an XDG desktop entry with a
//!    `MimeType` list, an `Actions` list and one `[Desktop Action …]` group per
//!    action — structurally the same shape as the Windows verb model this
//!    module's sibling hosts, a type filter plus a runnable command. That is why
//!    the two share a row type and a grouping rule.
//! 2. **They are self-contained.** An action's `Exec` is a complete command
//!    line, so hosting one costs a `fork`/`exec` and nothing else. On this
//!    platform no foreign code ever enters dae's address space.
//!
//! The trade-off is coverage: a service menu exists only if the user installed
//! the package that ships it, and those are mostly KDE-adjacent (`ark`,
//! `kio-extras`, `dolphin-plugins`). On a GNOME install the section will often be
//! empty — the honest answer rather than a bug.
//!
//! # What this module does not do
//!
//! - **Other file managers' mechanisms.** Nautilus scripts, Thunar custom
//!   actions and the dead `file-manager/actions` format are not read; each is a
//!   separate format with separate semantics and would need its own parser.
//! - **MIME inheritance.** A menu declaring `text/plain` does not match a `.py`
//!   file, though shared-mime-info says it should. See
//!   [`desktop_entry::mime_matches`].
//! - **`Terminal=true`.** KDE runs such an action inside the user's configured
//!   terminal emulator. dae has its own terminal panel, which is not the same
//!   thing, so the command runs without one: the action still works, but a
//!   command-line tool that expects a tty will not.
//!
//! # Where the parsing lives
//!
//! Everything except discovery and spawning is in [`super::desktop_entry`] — a
//! platform-independent module, so its tests run on any host. That split is
//! load-bearing: this file cannot be compiled on the machine it was written on,
//! and argument expansion is exactly the sort of code that is silently wrong
//! rather than obviously broken.

use super::desktop_entry::{
    ANY_FILE, ServiceMenu, expand_exec, is_generic_mime, mime_matches, parse_service_menu,
    split_id, user_language,
};
use super::{Selection, SelectionKind, ShellCommand, assign_groups};
use crate::error::FileSystemError;
use crate::fs::icons::named_icon_data_url;
use crate::xdg::data_roots;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How long a scan of the service-menu directories is reused. An installer
/// dropping a new menu in is rare, and re-reading a few dozen small files on
/// every right-click is not worth it.
const SCAN_TTL: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

/// The service-menu directories, most specific first.
///
/// The order is the XDG one, so a user's own menu overrides a packaged menu of
/// the same name — the rule every other XDG consumer follows. Both the current
/// `kio/servicemenus` layout and the pre-5.85 `kservices5` one are read, because
/// packages are still installed against the latter.
fn service_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in data_roots() {
        for suffix in ["kio/servicemenus", "kservices5/ServiceMenus", "kservices5"] {
            dirs.push(root.join(suffix));
        }
    }
    dirs
}

/// Reads every service menu on the machine. Real I/O, so callers keep it off the
/// async command thread and behind the cache below.
fn scan() -> Vec<ServiceMenu> {
    let language = user_language();
    let mut menus = Vec::new();
    // A filename seen once wins: earlier roots are the more specific ones.
    let mut seen = HashSet::new();

    for dir in service_menu_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "desktop")
            })
            .collect();
        // `read_dir` returns an unspecified order; sorting keeps the section
        // stable between right-clicks and between runs.
        files.sort();

        for file in files {
            let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !seen.insert(name.to_string()) {
                continue;
            }
            // A service menu may legitimately be root-owned and unreadable in a
            // half-installed package; one broken file must not hide the rest.
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            if let Some(menu) = parse_service_menu(&file, &text, language.as_deref()) {
                menus.push(menu);
            }
        }
    }

    menus
}

/// The scan, cached. Mirrors the Windows module's: a right-click must not
/// re-read every file, and a menu installed while dae runs should still appear
/// without a restart.
fn service_menus() -> Vec<ServiceMenu> {
    type ScanCache = Option<(Instant, Vec<ServiceMenu>)>;
    static CACHE: LazyLock<Mutex<ScanCache>> = LazyLock::new(|| Mutex::new(None));

    let mut cached = CACHE.lock().expect("service menu cache poisoned");
    if let Some((scanned_at, menus)) = cached.as_ref()
        && scanned_at.elapsed() < SCAN_TTL
    {
        return menus.clone();
    }

    let menus = scan();
    *cached = Some((Instant::now(), menus.clone()));
    menus
}

/// The MIME type of the selection, for matching against a menu's `MimeType`
/// list.
///
/// A file whose type cannot be guessed from its name reports
/// `application/octet-stream`, which is both what it is and — through
/// [`mime_matches`] — the value that matches every file-scoped menu, which is
/// the right outcome for a file with no extension whose contents are unknown.
fn mime_of(path: &str, kind: SelectionKind) -> String {
    if kind == SelectionKind::Directory {
        return "inode/directory".to_string();
    }
    mime_guess::from_path(path).first().map_or_else(
        || ANY_FILE.to_string(),
        |mime| mime.essence_str().to_string(),
    )
}

/// The menu open row paints at 32px on Windows (`ICON_SIZE` there); the same
/// source size keeps the Linux row's mark at the same weight.
const DEFAULT_ACTION_ICON_SIZE: u32 = 32;

/// The icon of the app glib would launch for `path`, as a `data:` URL — the
/// mark the context menu's open row carries in place of its glyph, so the
/// user sees *which* app opens the file. `None` when no app claims the type,
/// when the default launcher's `Icon=` is an absolute path rather than a
/// theme name (same limitation as the Open With picker's rows), or when the
/// theme has none of its names; the row then keeps its glyph.
pub(super) fn default_action_icon(path: &str) -> Option<String> {
    let names = crate::fs::open_with::default_app_icon_names(std::path::Path::new(path))?;
    named_icon_data_url(&names, DEFAULT_ACTION_ICON_SIZE)
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Primes the scan so the first right-click does not pay for it.
///
/// Much cheaper than the Windows warm-up: there are no COM servers to start and
/// no surrogate processes to keep alive, so the only cold cost is reading the
/// service-menu directories.
pub(super) async fn warm() -> Result<(), FileSystemError> {
    let _ = tokio::task::spawn_blocking(service_menus).await;
    Ok(())
}

/// A freedesktop `.desktop` has no "folder background" surface: KDE's
/// service menus attach to a MIME type, and a folder's own area is not a
/// selectable item with one. Explorer's `Directory\Background` has no
/// counterpart here, so this stays empty.
pub(super) async fn list_background(
    _primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    Ok(Vec::new())
}

pub(super) async fn list(
    paths: Vec<String>,
    primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    // Discovery, MIME matching, icon lookup and grouping are all synchronous
    // file-system work; only the reply crosses back to the async thread.
    let rows = tokio::task::spawn_blocking(move || {
        let selection = Selection::for_paths(&primary, &paths)?;
        let mime = mime_of(&primary, selection.kind);

        let mut rows = Vec::new();
        for menu in service_menus() {
            let mut matched = false;
            let mut specific = false;
            for declared in &menu.mime_types {
                if mime_matches(declared, &mime, selection.kind) {
                    matched = true;
                    if !is_generic_mime(declared) {
                        specific = true;
                    }
                }
            }
            if !matched {
                continue;
            }
            for action in menu.actions {
                rows.push((
                    menu.name.clone(),
                    ShellCommand {
                        id: super::desktop_entry::id_of(&menu.path, &action.id),
                        label: action.name,
                        // A menu glyph is 16 CSS pixels; the search takes the
                        // theme's smallest icon at least that large, so a scaled
                        // display still gets a crisp one.
                        icon_data_url: action
                            .icon
                            .as_deref()
                            .and_then(|icon| named_icon_data_url(icon, 16)),
                        group: None,
                        // Neither concept exists in a `.desktop` service menu,
                        // so the frontend's separator and disabled paths stay
                        // off on this platform.
                        separator_before: false,
                        disabled: false,
                        specific,
                        children: Vec::new(),
                    },
                ));
            }
        }
        Ok::<_, FileSystemError>(rows)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))??;

    if rows.is_empty() {
        return Ok(Vec::new());
    }
    Ok(assign_groups(rows))
}

pub(super) async fn invoke(
    _host: std::sync::Arc<dyn crate::host::Host>,
    id: String,
    paths: Vec<String>,
) -> Result<(), FileSystemError> {
    let Some((desktop_file, action_id)) = split_id(&id) else {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.shell_command_unknown: {id}"
        )));
    };
    let desktop_file = desktop_file.to_string();
    let action_id = action_id.to_string();

    // Re-read the declaring file rather than trusting a scanned copy: the id
    // round-trips through the webview, and the file may have been changed since
    // the menu was built. `%k` wants this path too, so it is already in hand.
    // Owned by the closure rather than borrowed from `id`, which is still needed
    // below for the other failure this can report.
    let unknown_message = id.clone();
    let unknown = move || {
        FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {unknown_message}"))
    };
    let (name, exec) = tokio::task::spawn_blocking(move || {
        let path = PathBuf::from(&desktop_file);
        // A menu that vanished between listing and invoking is an ordinary
        // race, not an internal error.
        let text = std::fs::read_to_string(&path).map_err(|_| unknown())?;
        // Called through a borrow at every site rather than handed over once:
        // three different failures here report the same "unknown id", and
        // `ok_or_else` consumes its argument.
        let menu = parse_service_menu(&path, &text, user_language().as_deref())
            .ok_or_else(|| unknown())?;
        menu.actions
            .into_iter()
            .find(|action| action.id == action_id)
            .map(|action| (action.name, action.exec))
            .ok_or_else(|| unknown())
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))??;

    let arguments = expand_exec(&exec, &paths, &name, &id);
    let Some((program, rest)) = arguments.split_first() else {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.shell_command_empty_exec: {id}"
        )));
    };

    // Deliberately not through a shell: the `Exec` line is data from a
    // `.desktop` file, and giving it shell semantics would let a selected
    // filename containing `;` or `$(…)` change what runs. The spec's own field
    // codes are the only substitution performed.
    match std::process::Command::new(program).args(rest).spawn() {
        Ok(mut child) => {
            // Reaped on a detached thread. Without this the child stays a
            // zombie for as long as dae runs, once per command the user starts.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(error) => Err(FileSystemError::Internal(format!(
            "fs.shell_command_spawn: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_the_selection_before_matching_mime_types() {
        // A directory is `inode/directory` regardless of its name, which is what
        // keeps a folder from matching a file-scoped `application/octet-stream`
        // menu.
        assert_eq!(
            mime_of("/tmp/some-folder", SelectionKind::Directory),
            "inode/directory"
        );
        // A typed file reports its own type; an untyped one reports the
        // wildcard KDE menus treat as "any file".
        assert_eq!(mime_of("/tmp/a.png", SelectionKind::File), "image/png");
        assert_eq!(mime_of("/tmp/LICENSE", SelectionKind::File), ANY_FILE);
    }

    #[test]
    fn directories_have_no_default_app_icon() {
        // The open row for a folder is "open", not "open with an app"; the
        // frontend gates the icon off there too, and this stays `None`.
        assert_eq!(default_action_icon("/tmp"), None);
    }

    /// Live check on the test machine: prints the mark the open row would
    /// paint for common types. Host-dependent (default apps, icon theme),
    /// so it only reports — run manually with `--ignored --nocapture`.
    #[test]
    #[ignore = "prints the host's default-app icons for manual comparison"]
    fn a_default_app_icon_matches_system_tools() {
        let root =
            std::env::temp_dir().join(format!("dae-default-action-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for name in ["shot.png", "notes.txt", "doc.pdf", "photo.jpg"] {
            let path = root.join(name);
            std::fs::write(&path, b"x").unwrap();
            match default_action_icon(path.to_str().unwrap()) {
                Some(url) => eprintln!(
                    "{name}: {} ({} chars)",
                    url.split(',').next().unwrap_or_default(),
                    url.len()
                ),
                None => eprintln!("{name}: no default app icon"),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
