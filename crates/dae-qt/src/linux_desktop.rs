#![cfg(any(target_os = "linux", test))]
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

//! Linux desktop registration for a portable build.
//!
//! A `dae.desktop` inside the release zip is inert: the scheme handler is only
//! found when the file is in `~/.local/share/applications` and `xdg-mime`
//! points `x-scheme-handler/dae` at it. Windows registers its URL scheme from
//! the registry on every launch; this is the same contract for Linux, without
//! requiring the user to run an installer.
//!
//! A package-installed build gets its entry from the package instead. That file
//! is in `$XDG_DATA_DIRS` and carries `MimeType=inode/directory`, which the file
//! written here does not; because user data directories are searched first, a
//! copy in `~/.local/share/applications` would shadow it, drop dae from "Open
//! With" and survive `dnf remove`. So the entry is only written when no
//! packaged one exists — the association is repaired either way.
//!
//! Only the scheme is registered here. Making dae the folder handler is a
//! separate, explicit action in the settings panel (`default_manager`), and an
//! app that silently took over folders would be a different product decision.
//!
//! `xdg-mime` is queried before it is invoked: a launch is not worth one
//! subprocess when the association is already correct. A missing tool is
//! logged and does not fail startup; the file is still written, so a desktop
//! that indexes applications without `xdg-mime` can use it.

use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, SystemTime};

use dae_core::fs::recents::{RecentItem, RecentSource};
use dae_core::fs::sidebar::{Favorite, PlaceKind, SystemPlace};
use dae_core::types::{EntryKind, display_name_from_path};

const DESKTOP_ID: &str = "dae.desktop";
const SCHEME: &str = "x-scheme-handler/dae";
const PINNED_LIMIT: usize = 6;
const FREQUENT_LIMIT: usize = 4;
const REFRESH_QUIET: Duration = Duration::from_millis(600);

const USER_HICOLOR_ICONS_LIGHT: &[(&str, &[u8])] = &[
    (
        "16x16",
        include_bytes!("../../../Assets/AppList.targetsize-16.png"),
    ),
    (
        "24x24",
        include_bytes!("../../../Assets/AppList.targetsize-24.png"),
    ),
    (
        "32x32",
        include_bytes!("../../../Assets/AppList.targetsize-32.png"),
    ),
    (
        "48x48",
        include_bytes!("../../../Assets/AppList.targetsize-48.png"),
    ),
    (
        "64x64",
        include_bytes!("../../../Assets/AppList.targetsize-64.png"),
    ),
    ("128x128", include_bytes!("../../../packaging/icons/128x128.png")),
    (
        "256x256",
        include_bytes!("../../../packaging/icons/128x128@2x.png"),
    ),
];

const USER_HICOLOR_ICONS_DARK: &[(&str, &[u8])] = &[
    ("16x16", include_bytes!("../../../packaging/icons/dark/16.png")),
    ("24x24", include_bytes!("../../../packaging/icons/dark/24.png")),
    ("32x32", include_bytes!("../../../packaging/icons/dark/32.png")),
    ("48x48", include_bytes!("../../../packaging/icons/dark/48.png")),
    ("64x64", include_bytes!("../../../packaging/icons/dark/64.png")),
    (
        "128x128",
        include_bytes!("../../../packaging/icons/dark/128.png"),
    ),
    (
        "256x256",
        include_bytes!("../../../packaging/icons/dark/256.png"),
    ),
];

static REFRESH_REQUESTS: OnceLock<SyncSender<()>> = OnceLock::new();
static ICON_DARK: AtomicBool = AtomicBool::new(false);
static REGISTERED: AtomicBool = AtomicBool::new(false);
static ICON_SYNC_REQUESTS: OnceLock<SyncSender<()>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopAction {
    id: String,
    name: String,
    localized_names: Vec<(&'static str, &'static str)>,
    icon: &'static str,
    argument: String,
}

/// Resolves the executable path to record in desktop entries and portal
/// activation files: prefers the outer AppImage path when launched from an
/// AppImage so entries do not point at an ephemeral `/tmp/.mount_*` directory.
pub(crate) fn effective_exe() -> Option<PathBuf> {
    effective_exe_with(
        dae_core::package::appimage_path(),
        std::env::current_exe().ok(),
    )
}

fn effective_exe_with(appimage: Option<PathBuf>, current: Option<PathBuf>) -> Option<PathBuf> {
    appimage.or(current)
}

pub(crate) fn ensure_registered() {
    if dae_core::package::is_flatpak() {
        return;
    }
    ensure_icons_installed();
    REGISTERED.store(true, Ordering::Release);

    if let Some(entry) = installed_entry() {
        // The package owns the entry; writing another one here would hide it.
        log::debug!(target: "dae::linux", "desktop entry provided by {}", entry.display());
        set_default_handler();
        return;
    }

    let Some(exe) = effective_exe() else {
        log::warn!(target: "dae::linux", "could not resolve the executable for scheme registration");
        return;
    };

    if write_entry(&exe, true) {
        set_default_handler();
    }
}

/// Ensures the user's hicolor icon theme contains `dae.png` (matching the
/// current light/dark OS colour scheme) and `dae-dark.png`, so `Icon=dae` /
/// `Icon=dae-dark` resolve without a system package and override the packaged
/// light icon when dark mode is active.
pub(crate) fn ensure_icons_installed() {
    let Some(data_home) = data_home_dir() else {
        return;
    };
    install_icons_in(&data_home, ICON_DARK.load(Ordering::Relaxed));
}

/// Records the active OS light/dark state and, once desktop registration has
/// completed after the first frame, updates the user hicolor icons and
/// unpackaged `dae.desktop` `Icon=` field on a coalesced background worker.
pub(crate) fn sync_app_icon(dark: bool) {
    if dae_core::package::is_flatpak() {
        return;
    }
    ICON_DARK.store(dark, Ordering::Relaxed);
    if !REGISTERED.load(Ordering::Acquire) {
        return;
    }

    let sender = ICON_SYNC_REQUESTS.get_or_init(|| {
        let (sender, receiver) = sync_channel(1);
        if let Err(error) = std::thread::Builder::new()
            .name("dae-linux-icon".to_owned())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    let dark = ICON_DARK.load(Ordering::Relaxed);
                    if let Some(data_home) = data_home_dir() {
                        install_icons_in(&data_home, dark);
                    }
                    if installed_entry().is_none()
                        && let Some(exe) = effective_exe()
                    {
                        let _ = write_entry(&exe, false);
                    }
                }
            })
        {
            log::warn!(
                target: "dae::linux",
                "could not start the desktop icon sync thread: {error}"
            );
        }
        sender
    });

    match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(())) | Err(TrySendError::Disconnected(())) => {}
    }
}

fn write_icon_if_changed(target: &Path, bytes: &[u8]) -> bool {
    let current_len = std::fs::metadata(target).ok().map(|metadata| metadata.len());
    if current_len == Some(bytes.len() as u64)
        && std::fs::read(target).ok().as_deref() == Some(bytes)
    {
        return false;
    }
    if let Err(error) = target
        .parent()
        .ok_or_else(|| "missing icon parent directory".to_owned())
        .and_then(|parent| std::fs::create_dir_all(parent).map_err(|error| error.to_string()))
        .and_then(|()| {
            dae_core::fs::atomic::write_atomic(target, bytes).map_err(|error| error.to_string())
        })
    {
        log::warn!(
            target: "dae::linux",
            "could not write {}: {error}",
            target.display()
        );
        return false;
    }
    true
}

fn install_icons_in(data_home: &Path, dark: bool) {
    let hicolor = data_home.join("icons").join("hicolor");
    let active_icons = if dark {
        USER_HICOLOR_ICONS_DARK
    } else {
        USER_HICOLOR_ICONS_LIGHT
    };
    let mut updated = false;
    for &(size, bytes) in active_icons {
        let target = hicolor.join(size).join("apps").join("dae.png");
        updated |= write_icon_if_changed(&target, bytes);
    }
    for &(size, bytes) in USER_HICOLOR_ICONS_DARK {
        let target = hicolor.join(size).join("apps").join("dae-dark.png");
        updated |= write_icon_if_changed(&target, bytes);
    }
    if updated && hicolor.join("icon-theme.cache").is_file() {
        let _ = std::process::Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(&hicolor)
            .status();
    }
}

/// Refreshes the quick-launch actions in `~/.local/share/applications/dae.desktop`.
///
/// Coalesced onto a single background worker with the same quiet window as the
/// Windows jump list so rapid folder navigation writes the file once.
pub(crate) fn refresh_actions() {
    if dae_core::package::is_flatpak() {
        return;
    }
    let sender = REFRESH_REQUESTS.get_or_init(|| {
        let (sender, receiver) = sync_channel(1);
        if let Err(error) = std::thread::Builder::new()
            .name("dae-linux-desktop".to_owned())
            .spawn(move || refresh_worker(receiver))
        {
            log::warn!(
                target: "dae::linux",
                "could not start the desktop action refresh thread: {error}"
            );
        }
        sender
    });

    match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(())) | Err(TrySendError::Disconnected(())) => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    metadata.is_file().then(|| FileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

/// Last `.desktop` this process wrote, with the file's stamp at that moment.
/// A navigation that produces the same actions can then skip reading the file
/// back from disk to compare it.
struct WrittenEntry {
    path: PathBuf,
    contents: String,
    stamp: Option<FileStamp>,
}

/// The action inputs a refresh last read. Favorites, hidden places and system
/// places do not change on navigation, and the recent list carries a revision,
/// so only the parts that actually changed are re-read on each quiet window.
#[derive(Default)]
struct DesktopCache {
    favorites: Option<(Option<FileStamp>, Vec<Favorite>)>,
    hidden: Option<(Option<FileStamp>, Vec<PlaceKind>)>,
    places: Option<Vec<SystemPlace>>,
    recents_revision: Option<u64>,
    recents: Vec<RecentItem>,
    written: Option<WrittenEntry>,
}

impl DesktopCache {
    /// Refreshes the cached inputs, reloading only what changed.
    fn refresh(&mut self) {
        let favorites_path = dae_core::fs::sidebar::favorites_path().ok();
        let favorites_stamp = favorites_path.as_deref().and_then(file_stamp);
        if self
            .favorites
            .as_ref()
            .is_none_or(|(stamp, _)| *stamp != favorites_stamp)
        {
            let favorites = dae_core::fs::sidebar::load_favorites().unwrap_or_default();
            self.favorites = Some((favorites_stamp, favorites));
        }

        let hidden_path = dae_core::fs::sidebar::hidden_places_path().ok();
        let hidden_stamp = hidden_path.as_deref().and_then(file_stamp);
        if self
            .hidden
            .as_ref()
            .is_none_or(|(stamp, _)| *stamp != hidden_stamp)
        {
            let hidden = dae_core::fs::sidebar::load_hidden_places().unwrap_or_default();
            self.hidden = Some((hidden_stamp, hidden));
        }

        if self.places.is_none() {
            let mut places = dae_core::fs::sidebar::system_places();
            places.sort_by_key(|place| place_rank(place.kind));
            self.places = Some(places);
        }

        let revision = dae_core::fs::recents::revision();
        if self.recents_revision != Some(revision) {
            self.recents = dae_core::fs::recents::list_recents().unwrap_or_default();
            self.recents_revision = Some(revision);
        }
    }

    fn actions(&mut self) -> Vec<DesktopAction> {
        self.refresh();
        let favorites = self
            .favorites
            .as_ref()
            .map(|(_, favorites)| favorites.as_slice())
            .unwrap_or_default();
        let hidden = self
            .hidden
            .as_ref()
            .map(|(_, hidden)| hidden.as_slice())
            .unwrap_or_default();
        let places = self
            .places
            .as_ref()
            .map(|places| {
                places
                    .iter()
                    .filter(|place| !hidden.contains(&place.kind))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        build_actions(
            favorites,
            &places,
            &self.recents,
            crate::jump_list::uses_english(),
        )
    }
}

fn refresh_worker(receiver: Receiver<()>) {
    let mut cache = DesktopCache::default();
    let mut exe: Option<PathBuf> = None;

    while receiver.recv().is_ok() {
        loop {
            match receiver.recv_timeout(REFRESH_QUIET) {
                Ok(()) => continue,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }

        if installed_entry().is_some() {
            continue;
        }
        if exe.is_none() {
            match effective_exe() {
                Some(path) => exe = Some(path),
                None => continue,
            }
        }
        let Some(exe) = exe.as_deref() else {
            continue;
        };
        let _ = write_entry_cached(exe, false, Some(&mut cache));
    }
}

fn write_entry(exe: &Path, update_mime_cache: bool) -> bool {
    write_entry_cached(exe, update_mime_cache, None)
}

fn write_entry_cached(
    exe: &Path,
    update_mime_cache: bool,
    mut cache: Option<&mut DesktopCache>,
) -> bool {
    let Some(applications) = applications_dir() else {
        log::warn!(target: "dae::linux", "could not locate ~/.local/share/applications");
        return false;
    };

    let entry = applications.join(DESKTOP_ID);
    let actions = match cache.as_deref_mut() {
        Some(cache) => cache.actions(),
        None => collect_actions(),
    };
    let desired = contents_with_actions_themed(exe, &actions, ICON_DARK.load(Ordering::Relaxed));

    if let Some(cache) = cache.as_deref() {
        if let Some(written) = &cache.written {
            if written.path == entry
                && written.contents == desired
                && written.stamp.is_some()
                && file_stamp(&entry) == written.stamp
            {
                return true;
            }
        }
    }

    let changed = std::fs::read_to_string(&entry)
        .map(|current| current != desired)
        .unwrap_or(true);
    if changed {
        if let Err(error) = dae_core::fs::atomic::write_atomic(&entry, desired.as_bytes()) {
            log::warn!(target: "dae::linux", "could not write {}: {error}", entry.display());
            return false;
        }
        if update_mime_cache {
            // The MIME cache is what desktop shells read when they resolve the
            // handler; a missing tool is not a failed registration.
            let _ = std::process::Command::new("update-desktop-database")
                .arg(&applications)
                .status();
        }
    }
    if let Some(cache) = cache.as_deref_mut() {
        let stamp = file_stamp(&entry);
        cache.written = Some(WrittenEntry {
            path: entry,
            contents: desired,
            stamp,
        });
    }
    true
}

/// The `dae.desktop` an installer put in one of the system data directories.
///
/// `XDG_DATA_DIRS` defaults to `/usr/local/share:/usr/share` when unset, which
/// is where both the `.deb` and the `.rpm` install theirs.
pub(crate) fn installed_entry() -> Option<PathBuf> {
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    installed_entry_in(&dirs)
}

/// The `Icon=` value for a portable build: the PNG beside the executable when
/// present, falling back to the themed `dae` name.
pub(crate) fn icon_value(exe: &Path) -> String {
    themed_icon_value(exe, false)
}

fn themed_icon_value(exe: &Path, dark: bool) -> String {
    exe.parent()
        .map(|parent| parent.join("dae.png"))
        .filter(|icon| icon.is_file())
        .map(|icon| icon.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            if dark {
                "dae-dark".to_owned()
            } else {
                "dae".to_owned()
            }
        })
}

fn installed_entry_in(dirs: &str) -> Option<PathBuf> {
    dirs.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join("applications").join(DESKTOP_ID))
        .find(|entry| entry.is_file())
}

fn set_default_handler() {
    if current_handler().as_deref() == Some(DESKTOP_ID) {
        return;
    }

    match std::process::Command::new("xdg-mime")
        .args(["default", DESKTOP_ID, SCHEME])
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => log::warn!(target: "dae::linux", "xdg-mime exited with {status}"),
        Err(error) => log::warn!(target: "dae::linux", "could not run xdg-mime: {error}"),
    }
}

fn data_home_dir() -> Option<PathBuf> {
    if let Ok(data_home) = std::env::var("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        return Some(PathBuf::from(data_home));
    }

    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(".local/share"))
}

fn applications_dir() -> Option<PathBuf> {
    let path = data_home_dir()?.join("applications");
    std::fs::create_dir_all(&path).ok()?;
    Some(path)
}

fn current_handler() -> Option<String> {
    default_handler(SCHEME)
}

/// The handler the freedesktop MIME database routes `mime` to.
///
/// `xdg-mime query default` is a `/bin/sh` script that detects the desktop and
/// runs `gio`, `kmimetypefinder` or `mimeopen` behind the scenes; every one of
/// those is a process. The answer it prints is the first `[Default Applications]`
/// entry for the type in the `mimeapps.list` chain the MIME Applications spec
/// defines, so reading that chain directly gives the same answer without a
/// child process — and works where `xdg-mime` is not installed at all.
///
/// The order is the spec's: `$XDG_CONFIG_HOME/<desktop>-mimeapps.list`,
/// `$XDG_CONFIG_HOME/mimeapps.list`, the same two in each `$XDG_CONFIG_DIRS`
/// directory, then the same pairs under `$XDG_DATA_HOME/applications` and each
/// `$XDG_DATA_DIRS` directory. A file that names the type with an empty value
/// means "no default" and stops the search; a file that does not name it is
/// skipped.
pub(crate) fn default_handler(mime: &str) -> Option<String> {
    for path in mimeapps_files() {
        let Ok(contents) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(handler) = default_in(&contents, mime) {
            return handler;
        }
    }
    None
}

fn mimeapps_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    let desktops = current_desktops();

    if let Some(config) = config_home() {
        for desktop in &desktops {
            files.push(config.join(format!("{desktop}-mimeapps.list")));
        }
        files.push(config.join("mimeapps.list"));
    }
    for config in config_dirs() {
        for desktop in &desktops {
            files.push(config.join(format!("{desktop}-mimeapps.list")));
        }
        files.push(config.join("mimeapps.list"));
    }

    let mut data_dirs: Vec<PathBuf> = data_home_dir().into_iter().collect();
    data_dirs.extend(
        std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned())
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
    );
    for data in data_dirs {
        let applications = data.join("applications");
        for desktop in &desktops {
            files.push(applications.join(format!("{desktop}-mimeapps.list")));
        }
        files.push(applications.join("mimeapps.list"));
    }

    files
}

fn config_home() -> Option<PathBuf> {
    if let Ok(config_home) = std::env::var("XDG_CONFIG_HOME")
        && !config_home.is_empty()
    {
        return Some(PathBuf::from(config_home));
    }
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(".config"))
}

fn config_dirs() -> Vec<PathBuf> {
    std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/etc/xdg".to_owned())
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// `XDG_CURRENT_DESKTOP` is a colon-separated list of desktop names; a
/// `<desktop>-mimeapps.list` overrides the plain file for each of them.
fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The `[Default Applications]` answer for `mime` in one document.
///
/// `Some(None)` means the document names the type and leaves it unset, which
/// the spec treats as "no default" — the caller must not look further.
fn default_in(contents: &str, mime: &str) -> Option<Option<String>> {
    let mut in_defaults = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_defaults = line[1..line.len() - 1].trim().eq_ignore_ascii_case("Default Applications");
            continue;
        }
        if !in_defaults {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case(mime) {
            continue;
        }
        let handler = value
            .split(';')
            .map(str::trim)
            .find(|id| !id.is_empty())
            .map(str::to_owned);
        return Some(handler);
    }
    None
}

/// The desktop entry written for the running executable.
///
/// `Icon` is the PNG beside the portable executable when there is one, so a
/// desktop that never installed an icon theme still shows the application
/// icon; otherwise the conventional `dae` theme name is used.
#[cfg(test)]
fn contents(exe: &Path) -> String {
    contents_with_actions(exe, &[new_window_action()])
}

#[cfg(test)]
fn contents_with_actions(exe: &Path, actions: &[DesktopAction]) -> String {
    contents_with_actions_themed(exe, actions, false)
}

fn contents_with_actions_themed(exe: &Path, actions: &[DesktopAction], dark: bool) -> String {
    let icon = themed_icon_value(exe, dark);

    let mut out = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=dae\n\
         GenericName=File Manager\n\
         Comment=Browse local, network and cloud files\n\
         Exec={}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=System;FileManager;Utility;\n\
         MimeType={SCHEME};\n\
         StartupWMClass=dae\n\
         StartupNotify=true\n",
        exec_line(exe)
    );

    if !actions.is_empty() {
        out.push_str("Actions=");
        for action in actions {
            out.push_str(&action.id);
            out.push(';');
        }
        out.push('\n');

        for action in actions {
            out.push_str("\n[Desktop Action ");
            out.push_str(&action.id);
            out.push_str("]\nName=");
            out.push_str(&sanitize_desktop_value(&action.name));
            out.push('\n');
            for (locale, label) in &action.localized_names {
                out.push_str("Name[");
                out.push_str(locale);
                out.push_str("]=");
                out.push_str(&sanitize_desktop_value(label));
                out.push('\n');
            }
            out.push_str("Icon=");
            out.push_str(action.icon);
            out.push_str("\nExec=");
            out.push_str(&exec_with_arg(exe, &action.argument));
            out.push('\n');
        }
    }

    out
}

fn new_window_action() -> DesktopAction {
    DesktopAction {
        id: "NewWindow".to_owned(),
        name: "New Window".to_owned(),
        localized_names: vec![("zh_CN", "新建窗口"), ("zh_TW", "新增視窗")],
        icon: "window-new",
        argument: "--new-window".to_owned(),
    }
}

fn collect_actions() -> Vec<DesktopAction> {
    let favorites = dae_core::fs::sidebar::load_favorites().unwrap_or_default();
    let hidden = dae_core::fs::sidebar::load_hidden_places().unwrap_or_default();
    let mut places: Vec<SystemPlace> = dae_core::fs::sidebar::system_places()
        .into_iter()
        .filter(|place| !hidden.contains(&place.kind))
        .collect();
    places.sort_by_key(|place| place_rank(place.kind));
    let recents = dae_core::fs::recents::list_recents().unwrap_or_default();
    let english = crate::jump_list::uses_english();

    build_actions(&favorites, &places, &recents, english)
}

fn build_actions(
    favorites: &[Favorite],
    places: &[SystemPlace],
    recents: &[RecentItem],
    english: bool,
) -> Vec<DesktopAction> {
    let mut actions = vec![new_window_action()];
    let mut seen_paths: Vec<String> = Vec::new();
    let mut pinned_count = 0usize;

    let mut push_folder = |id: String, name: String, icon: &'static str, path: &str| {
        if path.is_empty()
            || !dae_core::fs::vfs::is_local_path(path)
            || !Path::new(path).is_absolute()
            || !Path::new(path).is_dir()
        {
            return false;
        }
        let normalized = normalize_path(path);
        if seen_paths.iter().any(|existing| existing == &normalized) {
            return false;
        }
        seen_paths.push(normalized);
        actions.push(DesktopAction {
            id,
            name,
            localized_names: Vec::new(),
            icon,
            argument: path.to_owned(),
        });
        true
    };

    for favorite in favorites {
        if pinned_count >= PINNED_LIMIT {
            break;
        }
        let label = if favorite.name.trim().is_empty() {
            folder_label(&favorite.path)
        } else {
            favorite.name.clone()
        };
        if push_folder(
            format!("Pinned{pinned_count}"),
            label,
            "folder",
            &favorite.path,
        ) {
            pinned_count += 1;
        }
    }

    for place in places {
        if pinned_count >= PINNED_LIMIT {
            break;
        }
        let label = place_label(place.kind, english).to_owned();
        if push_folder(
            format!("Pinned{pinned_count}"),
            label,
            place_icon(place.kind),
            &place.path,
        ) {
            pinned_count += 1;
        }
    }

    let mut frequent_count = 0usize;
    for item in recents {
        if frequent_count >= FREQUENT_LIMIT {
            break;
        }
        if item.source != RecentSource::Visited || item.kind != EntryKind::Directory {
            continue;
        }
        if push_folder(
            format!("Recent{frequent_count}"),
            folder_label(&item.path),
            "folder",
            &item.path,
        ) {
            frequent_count += 1;
        }
    }

    actions
}

fn place_rank(kind: PlaceKind) -> u8 {
    match kind {
        PlaceKind::Home => 0,
        PlaceKind::Desktop => 1,
        PlaceKind::Downloads => 2,
        PlaceKind::Documents => 3,
        PlaceKind::Pictures => 4,
        PlaceKind::Music => 5,
        PlaceKind::Videos => 6,
    }
}

fn place_label(kind: PlaceKind, english: bool) -> &'static str {
    if english {
        match kind {
            PlaceKind::Home => "Home",
            PlaceKind::Desktop => "Desktop",
            PlaceKind::Documents => "Documents",
            PlaceKind::Downloads => "Downloads",
            PlaceKind::Pictures => "Pictures",
            PlaceKind::Music => "Music",
            PlaceKind::Videos => "Videos",
        }
    } else {
        match kind {
            PlaceKind::Home => "主文件夹",
            PlaceKind::Desktop => "桌面",
            PlaceKind::Documents => "文档",
            PlaceKind::Downloads => "下载",
            PlaceKind::Pictures => "图片",
            PlaceKind::Music => "音乐",
            PlaceKind::Videos => "视频",
        }
    }
}

fn place_icon(kind: PlaceKind) -> &'static str {
    match kind {
        PlaceKind::Home => "user-home",
        PlaceKind::Desktop => "user-desktop",
        PlaceKind::Documents => "folder-documents",
        PlaceKind::Downloads => "folder-download",
        PlaceKind::Pictures => "folder-pictures",
        PlaceKind::Music => "folder-music",
        PlaceKind::Videos => "folder-videos",
    }
}

fn folder_label(path: &str) -> String {
    let name = display_name_from_path(path);
    if name.is_empty() {
        path.to_owned()
    } else {
        name
    }
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        path.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_desktop_value(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_owned()
}

/// Escapes one `Exec=` argument inside double quotes per the Desktop Entry spec.
fn escape_exec_arg(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
        .replace('%', "%%")
}

/// The `Exec=` value. `%U` accepts both `dae://` URLs and multiple paths.
/// The executable stays unquoted when its path is plain: `xdg-open` takes the
/// first word literally, so a quoted path becomes a command name with quotes
/// in it and its handler is skipped.
fn exec_line(exe: &Path) -> String {
    format!("{} %U", exec_program(exe))
}

fn exec_with_arg(exe: &Path, arg: &str) -> String {
    let program = exec_program(exe);
    if arg.starts_with("--") {
        format!("{program} {arg}")
    } else {
        let escaped_arg = escape_exec_arg(arg);
        format!("{program} \"{escaped_arg}\"")
    }
}

/// Quotes `exe` only when the shell-style parser the desktop uses would
/// otherwise split it.
fn exec_program(exe: &Path) -> String {
    let value = exe.to_string_lossy();
    let needs_quotes = value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`' | '%'));
    if !needs_quotes {
        return value.into_owned();
    }
    format!("\"{}\"", escape_exec_arg(&value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_when_the_executable_needs_it_and_keeps_the_url_placeholder() {
        assert_eq!(exec_line(Path::new("/opt/dae/dae")), "/opt/dae/dae %U");
        assert_eq!(
            exec_line(Path::new("/home/me/My Apps/dae")),
            "\"/home/me/My Apps/dae\" %U"
        );
    }

    #[test]
    fn escapes_quotes_and_backslashes_for_the_desktop_parser() {
        assert_eq!(
            exec_line(Path::new("/tmp/a\"b/dae")),
            "\"/tmp/a\\\"b/dae\" %U"
        );
        assert_eq!(
            exec_line(Path::new("/tmp/a\\b/dae")),
            "\"/tmp/a\\\\b/dae\" %U"
        );
        // A literal percent has to become %% or the desktop parser reads it
        // as a field code.
        assert_eq!(exec_line(Path::new("/tmp/a%b/dae")), "\"/tmp/a%%b/dae\" %U");
    }

    #[test]
    fn the_entry_declares_the_scheme_and_the_portable_icon() {
        let entry = contents(Path::new("/opt/dae/dae"));
        assert!(entry.contains("MimeType=x-scheme-handler/dae;"));
        assert!(entry.contains("Exec=/opt/dae/dae %U"));
        assert!(entry.contains("StartupWMClass=dae"));
        assert!(entry.contains("StartupNotify=true"));
        assert!(entry.contains("Actions=NewWindow;"));
        assert!(entry.contains("[Desktop Action NewWindow]"));
        assert!(entry.contains("Exec=/opt/dae/dae --new-window"));
    }

    #[test]
    fn builds_actions_from_pinned_places_and_recents_without_duplicates() {
        let root = std::env::temp_dir().join(format!("dae-desktop-actions-{}", std::process::id()));
        let fav_dir = root.join("projects");
        let home_dir = root.join("home");
        let recent_dir = root.join("downloads");
        std::fs::create_dir_all(&fav_dir).unwrap();
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(&recent_dir).unwrap();

        let favorites = vec![
            Favorite {
                name: "Projects".to_owned(),
                path: fav_dir.to_string_lossy().into_owned(),
            },
            Favorite {
                name: "Missing".to_owned(),
                path: root.join("gone").to_string_lossy().into_owned(),
            },
        ];
        let places = vec![SystemPlace {
            kind: PlaceKind::Home,
            path: home_dir.to_string_lossy().into_owned(),
        }];
        let recents = vec![
            RecentItem {
                path: fav_dir.to_string_lossy().into_owned(),
                name: "projects".to_owned(),
                kind: EntryKind::Directory,
                source: RecentSource::Visited,
                accessed_at: 2,
            },
            RecentItem {
                path: recent_dir.to_string_lossy().into_owned(),
                name: "downloads".to_owned(),
                kind: EntryKind::Directory,
                source: RecentSource::Visited,
                accessed_at: 1,
            },
        ];

        let actions = build_actions(&favorites, &places, &recents, false);
        assert_eq!(actions.len(), 4);
        assert_eq!(actions[0].id, "NewWindow");
        assert_eq!(actions[1].id, "Pinned0");
        assert_eq!(actions[1].name, "Projects");
        assert_eq!(actions[2].id, "Pinned1");
        assert_eq!(actions[2].name, "主文件夹");
        assert_eq!(actions[3].id, "Recent0");
        assert_eq!(actions[3].name, "downloads");

        let entry = contents_with_actions(Path::new("/opt/dae/dae"), &actions);
        assert!(entry.contains("Actions=NewWindow;Pinned0;Pinned1;Recent0;"));
        assert!(entry.contains("[Desktop Action Pinned0]"));
        assert!(entry.contains("[Desktop Action Recent0]"));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// The `.deb`/`.rpm` entry lives under `/usr/share`; finding it is what
    /// keeps the portable path from shadowing it.
    ///
    /// Unix only, and not because the code is: the search path is separated by
    /// `:`, which an absolute Windows path also contains (`C:\…`), so the split
    /// would break a path the function is never asked to read on Linux.
    #[test]
    #[cfg(unix)]
    fn finds_a_packaged_entry_under_xdg_data_dirs() {
        let root = std::env::temp_dir().join(format!("dae-desktop-{}", std::process::id()));
        let applications = root.join("share/applications");
        std::fs::create_dir_all(&applications).unwrap();
        let entry = applications.join(DESKTOP_ID);
        std::fs::write(&entry, "[Desktop Entry]\nName=dae\n").unwrap();

        let dirs = format!("/nonexistent/dir:{}", root.join("share").display());
        assert_eq!(installed_entry_in(&dirs).as_deref(), Some(entry.as_path()));

        std::fs::remove_file(&entry).unwrap();
        assert!(installed_entry_in(&dirs).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// An empty variable means "unset" per the XDG spec, so the default list
    /// has to be used rather than an empty search path.
    #[test]
    fn ignores_empty_entries_in_the_search_path() {
        let dirs = "/nonexistent/dir::/also/missing";
        assert!(installed_entry_in(dirs).is_none());
    }

    #[test]
    fn installs_user_hicolor_icons_idempotently() {
        let root = std::env::temp_dir().join(format!("dae-hicolor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        install_icons_in(&root, false);
        for &(size, expected) in USER_HICOLOR_ICONS_LIGHT {
            let icon = root
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("dae.png");
            assert_eq!(std::fs::read(&icon).unwrap(), expected);
        }
        for &(size, expected) in USER_HICOLOR_ICONS_DARK {
            let dark_icon = root
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("dae-dark.png");
            assert_eq!(std::fs::read(&dark_icon).unwrap(), expected);
        }

        // Running again leaves the installed files intact.
        install_icons_in(&root, false);
        for &(size, expected) in USER_HICOLOR_ICONS_LIGHT {
            let icon = root
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("dae.png");
            assert_eq!(std::fs::read(&icon).unwrap(), expected);
        }

        // Switching to dark replaces `dae.png` with the dark variant across all sizes.
        install_icons_in(&root, true);
        for &(size, expected) in USER_HICOLOR_ICONS_DARK {
            let icon = root
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("dae.png");
            assert_eq!(std::fs::read(&icon).unwrap(), expected);
            let dark_icon = root
                .join("icons")
                .join("hicolor")
                .join(size)
                .join("apps")
                .join("dae-dark.png");
            assert_eq!(std::fs::read(&dark_icon).unwrap(), expected);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn themed_icon_value_switches_names_and_preserves_portable_png() {
        let root = std::env::temp_dir().join(format!("dae-icon-value-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join("dae");

        assert_eq!(themed_icon_value(&exe, false), "dae");
        assert_eq!(themed_icon_value(&exe, true), "dae-dark");

        let portable = root.join("dae.png");
        std::fs::write(&portable, b"png").unwrap();
        assert_eq!(themed_icon_value(&exe, false), portable.to_string_lossy());
        assert_eq!(themed_icon_value(&exe, true), portable.to_string_lossy());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// The MIME Applications spec's `[Default Applications]` lookup: the first
    /// id of the semicolon list is the handler, and only the `Default
    /// Applications` group counts (an `Added Associations` row is not a
    /// default).
    #[test]
    fn reads_the_default_application_from_the_mimeapps_group() {
        let document = "\
[Default Applications]
inode/directory=dae.desktop;
x-scheme-handler/dae=other.desktop;dae.desktop;
text/plain=;

[Added Associations]
x-scheme-handler/dae=dae.desktop;
";
        assert_eq!(
            default_in(document, "x-scheme-handler/dae"),
            Some(Some("other.desktop".to_owned()))
        );
        assert_eq!(default_in(document, "inode/directory"), Some(Some("dae.desktop".to_owned())));
        // A named-but-empty row means "no default" and must stop the search.
        assert_eq!(default_in(document, "text/plain"), Some(None));
        // A type the document does not name lets the next file answer.
        assert_eq!(default_in(document, "image/png"), None);
    }

    /// A file written on a Windows dual-boot has CRLF line ends and spaces
    /// around the `=`; both have to parse exactly like the desktop's own files.
    #[test]
    fn effective_exe_prefers_appimage_path_over_mount() {
        let appimage = PathBuf::from("/home/user/Applications/dae-0.6.0-x86_64.AppImage");
        let mounted = PathBuf::from("/tmp/.mount_dae1234/usr/lib/dae/dae");
        assert_eq!(
            effective_exe_with(Some(appimage.clone()), Some(mounted.clone())),
            Some(appimage)
        );
        assert_eq!(effective_exe_with(None, Some(mounted.clone())), Some(mounted));
        assert_eq!(effective_exe_with(None, None), None);
    }

    #[test]
    fn tolerates_whitespace_and_crlf() {
        let document = "[Default Applications]\r\n  x-scheme-handler/dae = dae.desktop ;\r\n";
        assert_eq!(
            default_in(document, "x-scheme-handler/dae"),
            Some(Some("dae.desktop".to_owned()))
        );
    }
}
