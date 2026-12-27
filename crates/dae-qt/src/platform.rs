//! OS integration the Qt shell needs but Qt itself does not expose.
//!
//! Three questions live here: hand a path to its default handler, show a path
//! selected in the file manager, and read the user's accent colour. They are
//! the same platform calls the Tauri shell made through plugins, written
//! against the OS rather than a webview so the Qt shell can use them before a
//! window exists.

use std::path::Path;

/// Shows the operating system's own properties sheet for `path`.
///
/// Windows has one, and there it is the truthful answer: the same sheet
/// Explorer and the Save dialogs show, including the Security, Details and
/// Previous Versions pages dae would otherwise have to reimplement. Every
/// other platform answers `false`, and the caller keeps the in-app dialog.
///
/// The sheet is shown modeless, so this returns before the user closes it. A
/// failure — a path the shell has no property handler for, or a remote one
/// that slipped through — returns `false` and the caller falls back to the
/// in-app dialog.
pub fn show_properties(path: &str) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        use windows::Win32::UI::Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
        };
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_SHOWNORMAL};
        use windows::core::{HSTRING, PCWSTR};

        // The sheet is a shell COM object and the "properties" verb is
        // dispatched through the context-menu handler, both of which need an
        // STA on the calling thread. Qt initializes OLE for drag-and-drop, but
        // not necessarily before the first properties call.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

        let verb = HSTRING::from("properties");
        let file = HSTRING::from(path);
        // The sheet is owned by the window the command came from. This runs on
        // the GUI thread right after the user picked the menu row, so the
        // foreground window is that window.
        let hwnd = unsafe { GetForegroundWindow() };
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            // `INVOKEIDLIST` is what routes the verb through the shell's own
            // context menu, which is where the modeless property sheet lives.
            fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI,
            hwnd,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: `info` is fully initialized, the strings outlive the call,
        // and the shell copies what it keeps.
        unsafe { ShellExecuteExW(&mut info) }.is_ok()
    }

    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Opens `path` with the handler the OS would use for its type.
pub fn open_path(path: &str) -> Result<(), String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err("Item not found".to_owned());
    }

    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HSTRING, PCWSTR};

        let operation = HSTRING::from("open");
        let file = HSTRING::from(path);
        // SAFETY: both HSTRINGs outlive the call and are valid null-terminated
        // wide strings; the other parameters are explicitly null.
        let result = unsafe {
            ShellExecuteW(
                None,
                &operation,
                &file,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW reports success as a value greater than 32.
        if result.0 as isize <= 32 {
            return Err(format!("The system could not open {path}"));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        open_with_desktop_handler(path)
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = target;
        Err("this platform has no default handler".to_owned())
    }
}

/// Opens a local path on a freedesktop system.
///
/// Linux goes through glib in process: `gio::AppInfo` resolves the file's MIME
/// handler, expands the entry's `Exec` line and reaps the child, which is what
/// `gio open` did as a second process — plus a synchronous wait for that
/// process to exit before the click returned.
///
/// `xdg-open` is the fallback for minimal systems, but its "generic" path tries
/// browsers when the desktop is unknown — on a niri/Wayland session that is a
/// stderr full of missing browser names and a failure, even when the folder
/// handler exists.
#[cfg(all(unix, not(target_os = "macos")))]
fn open_with_desktop_handler(path: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if dae_core::fs::open_with::launch_default(Path::new(path)).is_ok() {
        return Ok(());
    }

    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Shows `path` selected in the platform file manager.
pub fn reveal_path(path: &str) -> Result<(), String> {
    reveal_paths(std::slice::from_ref(&path.to_owned()))
}

/// Shows every path selected in the platform file manager.
///
/// Windows goes through `SHOpenFolderAndSelectItems`, which is what Explorer's
/// own "Show in folder" uses: it reuses the window already showing that folder
/// instead of starting a new `explorer.exe` per click, and it highlights the
/// whole selection in one visit. The call takes items of one folder (an
/// Explorer window can only select within one), so a selection spanning
/// several folders is revealed folder by folder.
pub fn reveal_paths(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Nothing to reveal".to_owned());
    }

    #[cfg(windows)]
    {
        return reveal_paths_windows(paths);
    }

    #[cfg(not(windows))]
    {
        let mut outcome = Ok(());
        for path in paths {
            if let Err(error) = reveal_one(path) {
                outcome = Err(error);
            }
        }
        outcome
    }
}

#[cfg(windows)]
fn reveal_paths_windows(paths: &[String]) -> Result<(), String> {
    use std::ffi::c_void;
    use std::path::Path;

    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILCreateFromPathW, IShellFolder, SHBindToParent, SHGetIDListFromObject,
        SHOpenFolderAndSelectItems,
    };
    use windows::core::HSTRING;

    // A single folder is opened, not highlighted in its parent: that is what
    // "show in folder" means for one folder, and it keeps a drive root from
    // resolving to the desktop. Several entries are one selection, which can
    // only be shown inside one window.
    if paths.len() == 1 && Path::new(&paths[0]).is_dir() {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HSTRING, PCWSTR};

        let operation = HSTRING::from("open");
        let file = HSTRING::from(paths[0].as_str());
        // SAFETY: both HSTRINGs outlive the call.
        let result = unsafe {
            ShellExecuteW(
                None,
                &operation,
                &file,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW reports success as a value greater than 32.
        return if result.0 as isize > 32 {
            Ok(())
        } else {
            Err("The system could not open the folder".to_owned())
        };
    }

    // One entry per parent folder, which is the unit `SHOpenFolderAndSelectItems`
    // works in. Insertion order keeps the user's selection order.
    let mut groups: Vec<(String, Vec<*mut ITEMIDLIST>)> = Vec::new();

    for path in paths {
        let wide = HSTRING::from(path.as_str());
        // SAFETY: `wide` is a null-terminated wide string for the call.
        let id = unsafe { ILCreateFromPathW(&wide) };
        if id.is_null() {
            // A path that vanished between the click and this call; the rest
            // of the selection is still worth showing.
            continue;
        }
        let parent = Path::new(path)
            .parent()
            .map(|parent| parent.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match groups.iter_mut().find(|(key, _)| *key == parent) {
            Some((_, ids)) => ids.push(id),
            None => groups.push((parent, vec![id])),
        }
    }

    if groups.is_empty() {
        return Err("Item not found".to_owned());
    }

    let mut failure = None;
    for (_, ids) in groups {
        let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(ids.len());
        let mut folder_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut bound_folder: Option<IShellFolder> = None;

        for (index, id) in ids.iter().enumerate() {
            let mut child = std::ptr::null_mut();
            // SAFETY: `*id` is a live absolute ID list from `ILCreateFromPathW`.
            match unsafe { SHBindToParent::<IShellFolder>(*id, Some(&mut child)) } {
                Ok(folder) if !child.is_null() => {
                    children.push(child as *const ITEMIDLIST);
                    if index == 0 {
                        bound_folder = Some(folder);
                    }
                }
                _ => {}
            }
        }

        // With one item the shell derives the folder itself; with several the
        // parent's ID list says which window to reuse.
        if children.len() > 1
            && let Some(folder) = bound_folder.as_ref()
            && let Ok(pidl) = unsafe { SHGetIDListFromObject(folder) }
        {
            folder_pidl = pidl;
        }

        if !children.is_empty() {
            // SAFETY: every pointer is live for the duration of the call; the
            // shell copies what it keeps. `folder_pidl` is null or the parent
            // of exactly these children.
            let opened = unsafe {
                SHOpenFolderAndSelectItems(folder_pidl, Some(&children), 0)
            };
            if let Err(error) = opened
                && failure.is_none()
            {
                failure = Some(error.to_string());
            }
        }

        if !folder_pidl.is_null() {
            // SAFETY: from `SHGetIDListFromObject`, freed once.
            unsafe { CoTaskMemFree(Some(folder_pidl as *const c_void)) };
        }
        for id in ids {
            // SAFETY: from `ILCreateFromPathW`, freed once.
            unsafe { CoTaskMemFree(Some(id as *const c_void)) };
        }
    }

    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(not(windows))]
fn reveal_one(path: &str) -> Result<(), String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err("Item not found".to_owned());
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        #[cfg(target_os = "linux")]
        if reveal_via_file_manager1(target) {
            return Ok(());
        }

        let directory = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        open_with_desktop_handler(&directory.to_string_lossy())
    }

    #[cfg(not(any(unix)))]
    {
        let _ = target;
        Err("this platform has no file manager".to_owned())
    }
}

/// Asks the desktop's `org.freedesktop.FileManager1` service to highlight
/// `target` inside its parent folder (or open it when it is a directory).
/// Returns `false` when no FileManager1 service answers on the session bus so
/// the caller can fall back to opening the directory directly.
#[cfg(target_os = "linux")]
fn reveal_via_file_manager1(target: &Path) -> bool {
    let absolute = if target.is_absolute() {
        target.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(target)
    } else {
        return false;
    };
    let Ok(uri) = url::Url::from_file_path(&absolute) else {
        return false;
    };
    let Some(connection) = portal::session() else {
        return false;
    };
    let method = if absolute.is_dir() {
        "ShowFolders"
    } else {
        "ShowItems"
    };
    zbus::block_on(connection.call_method(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        Some("org.freedesktop.FileManager1"),
        method,
        &([uri.as_str()], ""),
    ))
    .is_ok()
}

/// The OS accent colour as `#rrggbb`, or the shell's default blue where the
/// platform publishes none.
pub fn accent_hex() -> String {
    accent().unwrap_or_else(|| "#2f6fdf".to_owned())
}

/// The OS accent colour, or `None` where the platform publishes none. Startup
/// and the native watcher share the Linux portal decoder, so a value delivered
/// by `SettingChanged` means exactly what the same value means in a `Read`
/// reply.
pub(crate) fn accent() -> Option<String> {
    platform_accent()
}

/// What a double-click on the title bar should do: `"zoom"`, `"minimize"` or
/// `"none"`.
///
/// Only macOS publishes a preference for this (System Settings → Desktop &
/// Dock → "Double-click a window's title bar to"), and only macOS needs us to
/// ask: Windows reads the same decision through `DefWindowProc` on the caption,
/// and the other platforms have no equivalent setting. The QML handler still
/// consults this on every double-click rather than caching it at startup, so a
/// preference changed while dae runs takes effect without a restart.
pub fn titlebar_double_click() -> &'static str {
    titlebar_double_click_text(platform_titlebar_double_click())
}

/// Maps the three-value preference onto its wire text. Split out from the
/// platform read so the mapping is testable without AppKit, and so the
/// sentinel for "unrecognised" is decided in one place.
fn titlebar_double_click_text(kind: i32) -> &'static str {
    match kind {
        1 => "minimize",
        2 => "none",
        _ => "zoom",
    }
}

#[cfg(target_os = "macos")]
fn platform_titlebar_double_click() -> i32 {
    // SAFETY: the callee reads a Foundation default and returns an int; it
    // takes no pointers and cannot fail.
    unsafe { dae_qt_macos_titlebar_double_click() }
}

/// Zoom: the behaviour the shell had before the preference was read, and what
/// macOS itself does when the default is unset.
#[cfg(not(target_os = "macos"))]
fn platform_titlebar_double_click() -> i32 {
    0
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn dae_qt_macos_titlebar_double_click() -> i32;
}

#[cfg(windows)]
fn platform_accent() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";
    const ACCENT_VALUE: &str = "AccentColor";
    const COLORIZATION_VALUE: &str = "ColorizationColor";

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_dword(name: &str) -> Option<u32> {
        let key_path = wide(DWM_KEY);
        let mut key = HKEY::default();
        // SAFETY: key_path is null-terminated and outlives the call; key is a
        // valid out-pointer.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_path.as_ptr()),
                Some(0),
                KEY_READ,
                &mut key,
            )
        };
        if opened.is_err() {
            return None;
        }

        let name = wide(name);
        let mut kind = REG_DWORD;
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: name outlives the call; the out-pointers are valid and the
        // buffer is exactly one DWORD, which `size` announces.
        let read = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(&mut value as *mut u32 as *mut u8),
                Some(&mut size),
            )
        };
        let _ = unsafe { RegCloseKey(key) };
        (read.is_ok() && kind == REG_DWORD && size >= 4).then_some(value)
    }

    // `AccentColor` is 0xAABBGGRR (a COLORREF); `ColorizationColor` is
    // 0xAARRGGBB. Both are present on a normal Windows 10/11 install, and the
    // first is the one the Settings page writes.
    read_dword(ACCENT_VALUE)
        .and_then(from_abgr)
        .or_else(|| read_dword(COLORIZATION_VALUE).and_then(from_argb))
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn dae_qt_macos_accent_hex(buffer: *mut std::ffi::c_char, size: i32) -> bool;
}

/// macOS' accent is `NSColor.controlAccentColor`; the resolved colour is the
/// right answer for every preset and for a custom accent alike.
#[cfg(target_os = "macos")]
fn platform_accent() -> Option<String> {
    const SIZE: usize = 8;
    let mut buffer = [0 as std::ffi::c_char; SIZE];
    // SAFETY: the buffer is valid for `SIZE` bytes and the callee writes at
    // most `SIZE` bytes, including the terminating NUL.
    let resolved = unsafe { dae_qt_macos_accent_hex(buffer.as_mut_ptr(), SIZE as i32) };
    if !resolved {
        return None;
    }

    let bytes: Vec<u8> = buffer
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    String::from_utf8(bytes).ok()
}

/// Linux reads `org.freedesktop.appearance accent-color` from the freedesktop
/// settings portal: GNOME 47+, KDE and the XDG-compliant shells all publish it
/// there, while a GTK or GNOME-specific schema would answer on one desktop and
/// fall back on the others.
#[cfg(target_os = "linux")]
fn platform_accent() -> Option<String> {
    let connection = portal::session()?;
    portal::decode(portal::read(&connection)?)
}

/// Reads `org.freedesktop.appearance color-scheme` from the freedesktop
/// settings portal so desktops without `QT_QPA_PLATFORMTHEME` (where Qt's
/// `QStyleHints::colorScheme()` stays `Unknown`) still follow the OS theme.
#[cfg(target_os = "linux")]
pub(crate) fn color_scheme_dark() -> Option<bool> {
    let connection = portal::session()?;
    portal::decode_color_scheme(portal::read_color_scheme(&connection)?)
}

/// The freedesktop settings portal, shared by the one-shot read at startup and
/// the `SettingChanged` subscription that keeps it current.
///
/// Both entry points decode through [`decode`] so a value delivered by the
/// signal means exactly what the same value means in a `Read` reply.
#[cfg(target_os = "linux")]
pub(crate) mod portal {
    use std::sync::Mutex;

    pub(crate) use zbus::Connection;
    use zbus::{OwnedVariant, Variant};

    use super::{accent_to_hex, rgb_to_hex};

    pub(crate) const DESTINATION: &str = "org.freedesktop.portal.Desktop";
    pub(crate) const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
    pub(crate) const INTERFACE: &str = "org.freedesktop.portal.Settings";
    pub(crate) const NAMESPACE: &str = "org.freedesktop.appearance";
    pub(crate) const KEY: &str = "accent-color";
    pub(crate) const COLOR_SCHEME_KEY: &str = "color-scheme";

    /// The process-wide session-bus connection.
    ///
    /// The startup accent read, the `FileManager1` reveal and the accent
    /// signal watcher all use this one handshake instead of dialing the bus
    /// again per call. A connection the peer closed is replaced on the next
    /// call; [`forget`] drops it after a transport-level failure so the retry
    /// path is a redial rather than a permanently dead socket.
    static SESSION: Mutex<Option<Connection>> = Mutex::new(None);

    pub(crate) fn session() -> Option<Connection> {
        let mut cached = SESSION.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(connection) = cached.as_ref()
            && !connection.is_closed()
        {
            return Some(connection.clone());
        }
        let connection = zbus::block_on(Connection::session()).ok()?;
        *cached = Some(connection.clone());
        Some(connection)
    }

    pub(crate) fn forget() {
        *SESSION.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
    }

    /// One `Read` of [`KEY`] over an existing connection.
    ///
    /// The watcher shares its long-lived connection with the initial read, so
    /// starting the subscription costs no extra bus handshake.
    pub(crate) fn read(connection: &Connection) -> Option<OwnedVariant> {
        read_key(connection, KEY)
    }

    pub(crate) fn read_color_scheme(connection: &Connection) -> Option<OwnedVariant> {
        read_key(connection, COLOR_SCHEME_KEY)
    }

    fn read_key(connection: &Connection, key: &str) -> Option<OwnedVariant> {
        let reply = zbus::block_on(connection.call_method(
            Some(DESTINATION),
            OBJECT_PATH,
            Some(INTERFACE),
            "Read",
            &(NAMESPACE, key),
        ))
        .ok()?;
        reply.body().deserialize().ok()
    }

    /// Decodes a `color-scheme` `Read` reply or `SettingChanged` payload.
    /// Per the XDG settings spec: `1` is prefer-dark, `2` is prefer-light,
    /// and `0` means no preference (`None`, keeping the current/fallback reading).
    pub(crate) fn decode_color_scheme(raw: OwnedVariant) -> Option<bool> {
        let value: Variant<'static> = match Variant::from(raw) {
            Variant::Variant(inner) => *inner,
            value => value,
        };
        match value {
            Variant::U32(1) => Some(true),
            Variant::U32(2) => Some(false),
            _ => None,
        }
    }

    /// Decodes a `Read` reply or the value carried by `SettingChanged`.
    pub(crate) fn decode(raw: OwnedVariant) -> Option<String> {
        // `Read` returns a variant; zbus hands that wrapper through as the
        // body. A value that is not a variant is passed through, so this is a
        // no-op if a future zbus strips the wrapper itself.
        let value: Variant<'static> = match Variant::from(raw) {
            Variant::Variant(inner) => *inner,
            value => value,
        };

        match &value {
            // The spec's `(ddd)`: three sRGB channels in 0…1.
            Variant::Structure(_) => {
                let (red, green, blue) = <(f64, f64, f64)>::try_from(&value).ok()?;
                rgb_to_hex([red, green, blue])
            }
            // Some early portals answered with a 1-based palette index.
            Variant::U32(index) => accent_to_hex(*index),
            _ => None,
        }
    }
}

/// The fallback palette for a portal that answers with an index rather than
/// three channels. `0` is "no preference", so the mapping is 1-based.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const XDG_ACCENT_COLORS: [&str; 9] = [
    "#3584e4", // 1 blue
    "#2190a4", // 2 teal
    "#3a944a", // 3 green
    "#c88800", // 4 yellow
    "#ed5b00", // 5 orange
    "#e62d42", // 6 red
    "#d56199", // 7 pink
    "#9141ac", // 8 purple
    "#986a44", // 9 brown
];

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn accent_to_hex(index: u32) -> Option<String> {
    XDG_ACCENT_COLORS
        .get(index.checked_sub(1)? as usize)
        .map(|hex| (*hex).to_owned())
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rgb_to_hex(rgb: [f64; 3]) -> Option<String> {
    if rgb.iter().any(|channel| !(0.0..=1.0).contains(channel)) {
        return None;
    }
    Some(srgb_hex(channel(rgb[0]), channel(rgb[1]), channel(rgb[2])))
}

/// One `0…1` sRGB channel as 8-bit, rounded to nearest.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn channel(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn platform_accent() -> Option<String> {
    None
}

#[cfg(not(any(windows, unix)))]
fn platform_accent() -> Option<String> {
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn srgb_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Unpacks `0xAABBGGRR`, the layout `HKCU\...\DWM!AccentColor` uses.
#[cfg_attr(not(windows), allow(dead_code))]
fn from_abgr(packed: u32) -> Option<String> {
    (packed != 0).then(|| srgb_hex(packed as u8, (packed >> 8) as u8, (packed >> 16) as u8))
}

/// Unpacks `0xAARRGGBB`, the layout `ColorizationColor` uses.
#[cfg_attr(not(windows), allow(dead_code))]
fn from_argb(packed: u32) -> Option<String> {
    (packed != 0).then(|| srgb_hex((packed >> 16) as u8, (packed >> 8) as u8, packed as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two neighbouring registry values decode to the same colour; the
    /// byte orders are easy to swap and the failure (orange instead of blue)
    /// is invisible in a test that only checks the shape.
    #[test]
    fn the_two_accent_layouts_agree() {
        assert_eq!(from_abgr(0xffd47800).as_deref(), Some("#0078d4"));
        assert_eq!(from_argb(0xc40078d4).as_deref(), Some("#0078d4"));
    }

    #[test]
    fn a_zero_accent_is_no_reading() {
        assert_eq!(from_abgr(0), None);
        assert_eq!(from_argb(0), None);
    }

    /// The preference has three documented values; anything else (a nil
    /// default, or a value a future macOS invents) has to land on zoom rather
    /// than on "do nothing", which would look like a dropped double-click.
    #[test]
    fn the_titlebar_preference_falls_back_to_zoom() {
        assert_eq!(titlebar_double_click_text(0), "zoom");
        assert_eq!(titlebar_double_click_text(1), "minimize");
        assert_eq!(titlebar_double_click_text(2), "none");
        assert_eq!(titlebar_double_click_text(-1), "zoom");
        assert_eq!(titlebar_double_click_text(7), "zoom");
    }

    /// The portal palette is 1-based and `0` means "no preference".
    #[test]
    fn the_portal_palette_is_one_based() {
        assert_eq!(accent_to_hex(1).as_deref(), Some("#3584e4"));
        assert_eq!(accent_to_hex(5).as_deref(), Some("#ed5b00"));
        assert_eq!(accent_to_hex(0), None);
        assert_eq!(accent_to_hex(10), None);
    }

    /// The spec's `(ddd)` accent, at the default GNOME blue.
    #[test]
    fn the_portal_rgb_tuple_becomes_hex() {
        let gnome_blue = [
            0.207_843_139_767_646_8,
            0.517_647_087_574_005_1,
            0.894_117_653_369_903_6,
        ];
        assert_eq!(rgb_to_hex(gnome_blue).as_deref(), Some("#3584e4"));
        assert_eq!(rgb_to_hex([0.0, 0.5, 1.0]).as_deref(), Some("#0080ff"));
        assert_eq!(rgb_to_hex([1.1, 0.0, 0.0]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_portal_color_scheme_decodes_xdg_values() {
        use zbus::{OwnedVariant, Variant};

        let to_owned = |value: Variant<'_>| OwnedVariant::try_from(value).expect("owned variant");
        assert_eq!(portal::decode_color_scheme(to_owned(Variant::from(1u32))), Some(true));
        assert_eq!(portal::decode_color_scheme(to_owned(Variant::from(2u32))), Some(false));
        assert_eq!(portal::decode_color_scheme(to_owned(Variant::from(0u32))), None);
        let wrapped = Variant::Variant(Box::new(Variant::from(1u32)));
        assert_eq!(portal::decode_color_scheme(to_owned(wrapped)), Some(true));
    }
}
