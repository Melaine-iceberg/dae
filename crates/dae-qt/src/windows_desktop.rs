#![cfg(any(windows, test))]
#![cfg_attr(not(windows), allow(dead_code))]

//! Windows desktop icon synchronization for portable builds.
//!
//! `apps/dae/build.rs` embeds two icon groups into `dae.exe`: Resource ID `1`
//! (0-based index `0`) for the light icon and Resource ID `2` (0-based index
//! `1`) for the dark icon. While running, `cpp/window.h` swaps the window icon
//! via `WM_SETICON`, so the taskbar button follows the OS colour scheme. Once
//! the process exits, Windows falls back to the pinned `.lnk` shortcut whose
//! `IconLocation` defaults to index `0` (light).
//!
//! This module mirrors `linux_desktop.rs`: on portable (non-MSIX) installs it
//! updates matching `.lnk` shortcuts and existing `HKCU` `DefaultIcon` values
//! to point at index `0` (light) or `1` (dark), then notifies the shell so the
//! taskbar keeps the active theme's icon after `dae` closes.

#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
#[cfg(windows)]
use std::sync::OnceLock;

pub(crate) const LIGHT_ICON_INDEX: i32 = 0;
pub(crate) const DARK_ICON_INDEX: i32 = 1;

static ICON_DARK: AtomicBool = AtomicBool::new(false);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static ICON_SYNC_REQUESTS: OnceLock<SyncSender<()>> = OnceLock::new();

pub(crate) fn icon_index(dark: bool) -> i32 {
    if dark {
        DARK_ICON_INDEX
    } else {
        LIGHT_ICON_INDEX
    }
}

pub(crate) fn is_dark() -> bool {
    ICON_DARK.load(Ordering::Relaxed)
}

/// Strips Windows extended-length path prefixes (`\\?\` and `\\?\UNC\`).
fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

/// Normalizes a Windows path for case-insensitive equality comparison.
fn normalize_windows_path(path: &str) -> String {
    let stripped = strip_verbatim_prefix(path.trim()).replace('/', "\\");
    let trimmed = stripped.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        format!("{}\\", trimmed.to_ascii_lowercase())
    } else if trimmed.is_empty() && !stripped.is_empty() {
        "\\".to_owned()
    } else {
        trimmed.to_lowercase()
    }
}

fn paths_match(a: &str, b: &str) -> bool {
    !a.trim().is_empty()
        && !b.trim().is_empty()
        && normalize_windows_path(a) == normalize_windows_path(b)
}

fn file_name_component(path: &str) -> &str {
    path.trim()
        .trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
}

/// Fast case-insensitive filename check so unrelated shortcuts are skipped
/// before touching the filesystem.
fn file_names_match(a: &str, b: &str) -> bool {
    let na = file_name_component(a);
    let nb = file_name_component(b);
    !na.is_empty() && na.eq_ignore_ascii_case(nb)
}

/// Decides whether a shortcut's icon location should be updated.
///
/// Returns `Some((new_icon_path, new_icon_index))` when a write is needed, or
/// `None` when the shortcut is already up to date or uses a custom external
/// icon.
fn decide_icon_update(
    current_icon_path: &str,
    current_icon_index: i32,
    exe_path: &str,
    dark: bool,
) -> Option<(String, i32)> {
    let desired_path = strip_verbatim_prefix(exe_path);
    let desired_index = icon_index(dark);

    if current_icon_path.trim().is_empty() {
        if !dark {
            // An empty icon location already resolves to `exe,0` (light).
            return None;
        }
        return Some((desired_path, DARK_ICON_INDEX));
    }

    if paths_match(current_icon_path, &desired_path) {
        if current_icon_index == desired_index {
            return None;
        }
        if matches!(current_icon_index, 0 | 1 | -1 | -2) {
            return Some((desired_path, desired_index));
        }
        // Respect unexpected custom icon indices embedded in the same exe.
        return None;
    }

    // Respect user-configured custom external icon files.
    None
}

/// Parses a registry `DefaultIcon` string (`"<path>",<index>` or `<path>,<index>`).
fn parse_default_icon(value: &str) -> Option<(String, i32)> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix('"') {
        let close = rest.find('"')?;
        let path = rest[..close].trim().to_owned();
        let after = rest[close + 1..].trim();
        let index_str = after.strip_prefix(',')?.trim();
        let index = index_str.parse::<i32>().ok()?;
        return (!path.is_empty()).then_some((path, index));
    }

    let (path, index_str) = trimmed.rsplit_once(',')?;
    let path = path.trim();
    let index = index_str.trim().parse::<i32>().ok()?;
    (!path.is_empty()).then_some((path.to_owned(), index))
}

fn format_default_icon(exe_path: &str, dark: bool) -> String {
    format!("\"{}\",{}", strip_verbatim_prefix(exe_path), icon_index(dark))
}

/// Runs the initial icon sync off the GUI thread (from `activation::after_first_frame`).
#[cfg(windows)]
pub(crate) fn ensure_synced() {
    if dae_core::package::is_packaged() {
        return;
    }
    INITIALIZED.store(true, Ordering::Release);
    sync_now_inner(is_dark());
}

/// Records the active OS light/dark state and, once initial sync has completed,
/// coalesces a background update for portable shortcuts and `DefaultIcon` entries.
#[cfg(windows)]
pub(crate) fn sync_app_icon(dark: bool) {
    ICON_DARK.store(dark, Ordering::Relaxed);
    if dae_core::package::is_packaged() || !INITIALIZED.load(Ordering::Acquire) {
        return;
    }

    let sender = ICON_SYNC_REQUESTS.get_or_init(|| {
        let (sender, receiver) = sync_channel(1);
        if let Err(error) = std::thread::Builder::new()
            .name("dae-win-icon".to_owned())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    sync_now_inner(is_dark());
                }
            })
        {
            log::warn!(
                target: "dae::windows_desktop",
                "could not start the desktop icon sync thread: {error}"
            );
        }
        sender
    });

    match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(())) | Err(TrySendError::Disconnected(())) => {}
    }
}

/// Synchronously flushes the active theme icon right before process exit so a
/// shortcut pinned while `dae` was running is also updated.
#[cfg(windows)]
pub(crate) fn sync_app_icon_now() {
    if dae_core::package::is_packaged() || !INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    sync_now_inner(is_dark());
}

#[cfg(windows)]
fn sync_now_inner(dark: bool) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let dirs = shortcut_scan_dirs();
    let modified = sync_shortcuts_in_dirs(&dirs, &exe, dark);
    let registry_changed = sync_registry_default_icons(&exe, dark);
    notify_shell_icon_changed(&modified, registry_changed);
}

#[cfg(windows)]
struct ComGuard {
    uninitialize: bool,
}

#[cfg(windows)]
impl ComGuard {
    fn new() -> Result<Self, String> {
        use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

        // SAFETY: apartment-threaded COM initialization for this thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
        Ok(Self {
            uninitialize: hr.is_ok(),
        })
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: balances the successful `CoInitializeEx` in `new`.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(windows)]
fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    // SAFETY: `SHGetKnownFolderPath` returns a CoTaskMem-allocated UTF-16 string
    // on success, which is copied and freed before returning.
    let ptr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    let path = unsafe { ptr.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    path.filter(|value| !value.is_empty()).map(PathBuf::from)
}

#[cfg(windows)]
fn shortcut_scan_dirs() -> Vec<(PathBuf, usize)> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_RoamingAppData};

    let roaming = known_folder(&FOLDERID_RoamingAppData).or_else(|| {
        std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let programs = known_folder(&FOLDERID_Programs).or_else(|| {
        roaming
            .as_ref()
            .map(|dir| dir.join(r"Microsoft\Windows\Start Menu\Programs"))
    });
    let desktop = known_folder(&FOLDERID_Desktop).or_else(|| {
        std::env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(|dir| PathBuf::from(dir).join("Desktop"))
    });

    let mut candidates: Vec<(PathBuf, usize)> = Vec::new();
    if let Some(dir) = roaming {
        candidates.push((
            dir.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"),
            0,
        ));
        candidates.push((
            dir.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\ImplicitAppShortcuts"),
            1,
        ));
    }
    if let Some(dir) = programs {
        candidates.push((dir, 2));
    }
    if let Some(dir) = desktop {
        candidates.push((dir, 0));
    }

    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (dir, max_depth) in candidates {
        if !dir.is_dir() {
            continue;
        }
        let key = normalize_windows_path(&dir.to_string_lossy());
        if seen.iter().any(|existing| existing == &key) {
            continue;
        }
        seen.push(key);
        out.push((dir, max_depth));
    }
    out
}

#[cfg(windows)]
fn collect_lnk_files(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Use `file_type()` so symlinks/reparse points are never followed.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_file() {
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            {
                out.push(path);
            }
        } else if file_type.is_dir() && depth < max_depth {
            collect_lnk_files(&path, depth + 1, max_depth, out);
        }
    }
}

#[cfg(windows)]
fn wide_buf_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&ch| ch == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(windows)]
fn inspect_shortcut(
    lnk_path: &Path,
    exe_clean: &str,
    exe_canonical: Option<&str>,
    dark: bool,
) -> Result<Option<(String, i32)>, String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
    use windows::core::{HSTRING, Interface as _};

    // SAFETY: caller holds a live `ComGuard` on this thread.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|error| format!("CoCreateInstance(ShellLink) failed: {error}"))?;
    let persist: IPersistFile = link
        .cast()
        .map_err(|error| format!("cast to IPersistFile failed: {error}"))?;
    let path_h = HSTRING::from(lnk_path.as_os_str());
    unsafe { persist.Load(&path_h, STGM_READ) }
        .map_err(|error| format!("IPersistFile::Load(read) failed: {error}"))?;

    let mut target_buf = [0u16; 1024];
    let mut target = if unsafe { link.GetPath(&mut target_buf, std::ptr::null_mut(), 0) }.is_ok() {
        wide_buf_to_string(&target_buf)
    } else {
        String::new()
    };
    if target.trim().is_empty() {
        target_buf.fill(0);
        if unsafe { link.GetPath(&mut target_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32) }
            .is_ok()
        {
            target = wide_buf_to_string(&target_buf);
        }
    }
    if target.trim().is_empty() || !file_names_match(&target, exe_clean) {
        return Ok(None);
    }

    let mut is_match = paths_match(&target, exe_clean);
    if !is_match && Path::new(&target).exists() {
        if let (Some(exe_canon), Ok(target_canon)) = (exe_canonical, std::fs::canonicalize(&target))
        {
            is_match = paths_match(&target_canon.to_string_lossy(), exe_canon);
        }
    }
    if !is_match {
        return Ok(None);
    }

    let mut icon_buf = [0u16; 1024];
    let mut icon_index: i32 = 0;
    unsafe { link.GetIconLocation(&mut icon_buf, &mut icon_index) }
        .map_err(|error| format!("IShellLinkW::GetIconLocation failed: {error}"))?;
    let icon_path = wide_buf_to_string(&icon_buf);

    Ok(decide_icon_update(&icon_path, icon_index, exe_clean, dark))
}

#[cfg(windows)]
fn write_shortcut_icon(lnk_path: &Path, icon_path: &str, icon_index: i32) -> Result<(), String> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READWRITE,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface as _};

    // SAFETY: caller holds a live `ComGuard` on this thread.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|error| format!("CoCreateInstance(ShellLink) failed: {error}"))?;
    let persist: IPersistFile = link
        .cast()
        .map_err(|error| format!("cast to IPersistFile failed: {error}"))?;
    let path_h = HSTRING::from(lnk_path.as_os_str());
    unsafe { persist.Load(&path_h, STGM_READWRITE) }
        .map_err(|error| format!("IPersistFile::Load(readwrite) failed: {error}"))?;
    unsafe { link.SetIconLocation(&HSTRING::from(icon_path), icon_index) }
        .map_err(|error| format!("IShellLinkW::SetIconLocation failed: {error}"))?;
    unsafe { persist.Save(&path_h, true) }
        .map_err(|error| format!("IPersistFile::Save failed: {error}"))?;
    Ok(())
}

#[cfg(windows)]
fn sync_shortcuts_in_dirs(dirs: &[(PathBuf, usize)], exe: &Path, dark: bool) -> Vec<PathBuf> {
    let mut lnk_files = Vec::new();
    for (dir, max_depth) in dirs {
        collect_lnk_files(dir, 0, *max_depth, &mut lnk_files);
    }
    if lnk_files.is_empty() {
        return Vec::new();
    }

    let _com = match ComGuard::new() {
        Ok(guard) => guard,
        Err(error) => {
            log::warn!(target: "dae::windows_desktop", "{error}");
            return Vec::new();
        }
    };

    let exe_clean = strip_verbatim_prefix(&exe.to_string_lossy());
    let exe_canonical = std::fs::canonicalize(exe)
        .ok()
        .map(|path| strip_verbatim_prefix(&path.to_string_lossy()));

    let mut modified = Vec::new();
    for lnk_path in lnk_files {
        let update = match inspect_shortcut(&lnk_path, &exe_clean, exe_canonical.as_deref(), dark) {
            Ok(update) => update,
            Err(error) => {
                log::debug!(
                    target: "dae::windows_desktop",
                    "skipping shortcut {}: {error}",
                    lnk_path.display()
                );
                continue;
            }
        };
        let Some((new_path, new_index)) = update else {
            continue;
        };
        match write_shortcut_icon(&lnk_path, &new_path, new_index) {
            Ok(()) => {
                log::debug!(
                    target: "dae::windows_desktop",
                    "updated shortcut icon {} -> {},{}",
                    lnk_path.display(),
                    new_path,
                    new_index
                );
                modified.push(lnk_path);
            }
            Err(error) => {
                log::warn!(
                    target: "dae::windows_desktop",
                    "could not update shortcut {}: {error}",
                    lnk_path.display()
                );
            }
        }
    }
    modified
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn sync_registry_value(subkey: &str, value_name: Option<&str>, exe_clean: &str, dark: bool) -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    let subkey_w = wide(subkey);
    let mut key = HKEY::default();
    // SAFETY: `subkey_w` is null-terminated and outlives the call.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ | KEY_WRITE,
            &mut key,
        )
    }
    .is_err()
    {
        return false;
    }

    let name_w = value_name.map(wide);
    let name_ptr = name_w
        .as_ref()
        .map_or(PCWSTR::null(), |buf| PCWSTR(buf.as_ptr()));

    let mut changed = false;
    let mut size: u32 = 0;
    let mut kind = REG_SZ;
    if unsafe { RegQueryValueExW(key, name_ptr, None, Some(&mut kind), None, Some(&mut size)) }
        .is_ok()
        && kind == REG_SZ
        && size > 0
    {
        let mut bytes = vec![0u8; size as usize];
        if unsafe {
            RegQueryValueExW(
                key,
                name_ptr,
                None,
                Some(&mut kind),
                Some(bytes.as_mut_ptr()),
                Some(&mut size),
            )
        }
        .is_ok()
        {
            bytes.truncate(size as usize);
            let mut units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            if units.last() == Some(&0) {
                units.pop();
            }
            let current = String::from_utf16_lossy(&units);
            if let Some((icon_path, current_index)) = parse_default_icon(&current)
                && paths_match(&icon_path, exe_clean)
                && matches!(current_index, 0 | 1 | -1 | -2)
                && current_index != icon_index(dark)
            {
                let updated = wide(&format_default_icon(exe_clean, dark));
                let updated_bytes: Vec<u8> =
                    updated.iter().flat_map(|unit| unit.to_le_bytes()).collect();
                if unsafe { RegSetValueExW(key, name_ptr, Some(0), REG_SZ, Some(&updated_bytes)) }
                    .is_ok()
                {
                    changed = true;
                }
            }
        }
    }

    // SAFETY: `key` came from `RegOpenKeyExW` and is closed exactly once.
    unsafe {
        let _ = RegCloseKey(key);
    }
    changed
}

#[cfg(windows)]
fn sync_registry_default_icons(exe: &Path, dark: bool) -> bool {
    let exe_clean = strip_verbatim_prefix(&exe.to_string_lossy());
    let mut changed = false;
    changed |= sync_registry_value(r"Software\Classes\dae", Some("DefaultIcon"), &exe_clean, dark);
    changed |= sync_registry_value(r"Software\Classes\dae.folder\DefaultIcon", None, &exe_clean, dark);
    changed
}

#[cfg(windows)]
fn notify_shell_icon_changed(modified_shortcuts: &[PathBuf], registry_changed: bool) {
    use windows::Win32::UI::Shell::{
        SHCNE_ASSOCCHANGED, SHCNE_UPDATEDIR, SHCNE_UPDATEITEM, SHCNF_FLUSHNOWAIT, SHCNF_IDLIST,
        SHCNF_PATHW, SHChangeNotify,
    };

    if modified_shortcuts.is_empty() && !registry_changed {
        return;
    }

    let mut parent_keys: Vec<String> = Vec::new();
    let mut parents: Vec<&Path> = Vec::new();
    for lnk in modified_shortcuts {
        let path_w = wide(&lnk.to_string_lossy());
        // SAFETY: `path_w` is null-terminated UTF-16 and outlives the call.
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEITEM,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                Some(path_w.as_ptr().cast()),
                None,
            );
        }
        if let Some(parent) = lnk.parent() {
            let key = normalize_windows_path(&parent.to_string_lossy());
            if !parent_keys.iter().any(|existing| existing == &key) {
                parent_keys.push(key);
                parents.push(parent);
            }
        }
    }

    for parent in parents {
        let parent_w = wide(&parent.to_string_lossy());
        // SAFETY: `parent_w` is null-terminated UTF-16 and outlives the call.
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                Some(parent_w.as_ptr().cast()),
                None,
            );
        }
    }

    // SAFETY: `SHCNE_ASSOCCHANGED` with `SHCNF_IDLIST` takes no pointers.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSHNOWAIT, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_handles_local_and_unc_paths() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\dae\dae.exe"), r"C:\dae\dae.exe");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\dae.exe"),
            r"\\server\share\dae.exe"
        );
        assert_eq!(strip_verbatim_prefix(r"C:\dae\dae.exe"), r"C:\dae\dae.exe");
    }

    #[test]
    fn path_normalization_and_matching() {
        assert_eq!(normalize_windows_path(r"\\?\C:/Tools/dae/"), r"c:\tools\dae");
        assert_eq!(normalize_windows_path(r"C:\"), r"c:\");
        assert!(paths_match(r"\\?\C:\Tools\dae.exe", r"c:/tools/DAE.EXE"));
        assert!(!paths_match(r"C:\Tools\dae.exe", r"D:\Tools\dae.exe"));
        assert!(!paths_match("", r"C:\Tools\dae.exe"));
    }

    #[test]
    fn file_name_matching_is_case_insensitive() {
        assert!(file_names_match(r"C:\a\dae.exe", r"D:\b\DAE.EXE"));
        assert!(!file_names_match(r"C:\a\other.exe", r"C:\a\dae.exe"));
        assert!(!file_names_match("", r"C:\a\dae.exe"));
    }

    #[test]
    fn decide_icon_update_covers_all_branches() {
        let exe = r"\\?\C:\Tools\dae.exe";
        let clean = r"C:\Tools\dae.exe";

        // Empty icon location: untouched in light mode, switched to index 1 in dark mode.
        assert_eq!(decide_icon_update("", 0, exe, false), None);
        assert_eq!(
            decide_icon_update("", 0, exe, true),
            Some((clean.to_owned(), DARK_ICON_INDEX))
        );

        // Same exe: idempotent when already matching.
        assert_eq!(decide_icon_update(clean, 0, exe, false), None);
        assert_eq!(decide_icon_update(clean, 1, exe, true), None);

        // Same exe: switches between known light/dark indices (including legacy negative IDs).
        assert_eq!(
            decide_icon_update(clean, 0, exe, true),
            Some((clean.to_owned(), DARK_ICON_INDEX))
        );
        assert_eq!(
            decide_icon_update(clean, 1, exe, false),
            Some((clean.to_owned(), LIGHT_ICON_INDEX))
        );
        assert_eq!(
            decide_icon_update(clean, -1, exe, true),
            Some((clean.to_owned(), DARK_ICON_INDEX))
        );
        assert_eq!(
            decide_icon_update(clean, -2, exe, false),
            Some((clean.to_owned(), LIGHT_ICON_INDEX))
        );

        // Same exe with unexpected custom index: leave untouched.
        assert_eq!(decide_icon_update(clean, 5, exe, true), None);

        // Custom external icon: leave untouched.
        assert_eq!(decide_icon_update(r"C:\Icons\custom.ico", 0, exe, true), None);
        assert_eq!(decide_icon_update(r"C:\Icons\custom.ico", 0, exe, false), None);
    }

    #[test]
    fn default_icon_parse_and_format() {
        assert_eq!(
            parse_default_icon(r#""C:\Program Files\dae\dae.exe",0"#),
            Some((r"C:\Program Files\dae\dae.exe".to_owned(), 0))
        );
        assert_eq!(
            parse_default_icon(r#"C:\dae\dae.exe, 1"#),
            Some((r"C:\dae\dae.exe".to_owned(), 1))
        );
        assert_eq!(parse_default_icon(""), None);
        assert_eq!(parse_default_icon(r"C:\dae\dae.exe"), None);
        assert_eq!(
            format_default_icon(r"\\?\C:\dae\dae.exe", true),
            r#""C:\dae\dae.exe",1"#
        );
        assert_eq!(
            format_default_icon(r"C:\dae\dae.exe", false),
            r#""C:\dae\dae.exe",0"#
        );
    }

    #[cfg(windows)]
    mod windows_tests {
        use super::*;
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::{HSTRING, Interface as _};

        fn create_shortcut(
            lnk_path: &Path,
            target: &Path,
            icon: Option<(&Path, i32)>,
        ) {
            let link: IShellLinkW =
                unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
                    .expect("create ShellLink");
            unsafe { link.SetPath(&HSTRING::from(target.as_os_str())) }.expect("set path");
            if let Some((icon_path, idx)) = icon {
                unsafe { link.SetIconLocation(&HSTRING::from(icon_path.as_os_str()), idx) }
                    .expect("set icon");
            }
            let persist: IPersistFile = link.cast().expect("cast IPersistFile");
            unsafe { persist.Save(&HSTRING::from(lnk_path.as_os_str()), true) }
                .expect("save shortcut");
        }

        fn read_icon_location(lnk_path: &Path) -> (String, i32) {
            let link: IShellLinkW =
                unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
                    .expect("create ShellLink");
            let persist: IPersistFile = link.cast().expect("cast IPersistFile");
            unsafe { persist.Load(&HSTRING::from(lnk_path.as_os_str()), STGM_READ) }
                .expect("load shortcut");
            let mut buf = [0u16; 1024];
            let mut index = 0i32;
            unsafe { link.GetIconLocation(&mut buf, &mut index) }.expect("get icon");
            (wide_buf_to_string(&buf), index)
        }

        #[test]
        fn sync_updates_only_matching_default_shortcuts_and_is_idempotent() {
            let _com = ComGuard::new().expect("init COM");
            let temp = tempfile::tempdir().expect("temp dir");
            let exe = temp.path().join("dae.exe");
            let other_exe = temp.path().join("other.exe");
            let custom_ico = temp.path().join("custom.ico");
            std::fs::write(&exe, b"dae").expect("write exe");
            std::fs::write(&other_exe, b"other").expect("write other exe");
            std::fs::write(&custom_ico, b"ico").expect("write custom ico");

            let dae_lnk = temp.path().join("dae.lnk");
            let other_lnk = temp.path().join("other.lnk");
            let custom_lnk = temp.path().join("custom.lnk");
            create_shortcut(&dae_lnk, &exe, None);
            create_shortcut(&other_lnk, &other_exe, None);
            create_shortcut(&custom_lnk, &exe, Some((&custom_ico, 0)));

            let dirs = [(temp.path().to_path_buf(), 0)];
            let exe_clean = strip_verbatim_prefix(&exe.to_string_lossy());

            // Dark mode updates only dae.lnk to index 1.
            let modified = sync_shortcuts_in_dirs(&dirs, &exe, true);
            assert_eq!(modified, vec![dae_lnk.clone()]);
            assert_eq!(read_icon_location(&dae_lnk), (exe_clean.clone(), DARK_ICON_INDEX));
            assert_eq!(read_icon_location(&other_lnk).0, "");
            assert_eq!(
                read_icon_location(&custom_lnk),
                (strip_verbatim_prefix(&custom_ico.to_string_lossy()), 0)
            );

            // Re-running in dark mode is a no-op.
            assert!(sync_shortcuts_in_dirs(&dirs, &exe, true).is_empty());

            // Light mode updates only dae.lnk back to index 0.
            let modified = sync_shortcuts_in_dirs(&dirs, &exe, false);
            assert_eq!(modified, vec![dae_lnk.clone()]);
            assert_eq!(read_icon_location(&dae_lnk), (exe_clean, LIGHT_ICON_INDEX));
            assert_eq!(read_icon_location(&other_lnk).0, "");
            assert_eq!(
                read_icon_location(&custom_lnk),
                (strip_verbatim_prefix(&custom_ico.to_string_lossy()), 0)
            );
        }
    }
}
