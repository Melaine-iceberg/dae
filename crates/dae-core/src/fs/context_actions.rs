//! Built-in file-type context actions for the right-click menu.
//!
//! `shell_commands` hosts external third-party providers (Windows `PackagedCom`
//! verbs, macOS Services, KDE service menus), which require asynchronous
//! discovery and leave built-in OS tasks uncovered (per-user vs system font
//! installation, mounting disk images, launching OS package installers, setting
//! desktop wallpaper, running scripts, resolving shortcut targets).
//!
//! This module answers those synchronously at right-click time from pure path
//! inspection and cheap OS capability checks — keeping directory listing hot
//! paths untouched while letting the menu show type-aware actions on the first
//! frame without flicker.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[cfg(target_os = "linux")]
use super::actions::command_available;
use super::vfs;
use crate::error::FileSystemError;

/// Where a contextual action sits inside the right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextPlacement {
    /// Top primary group (e.g., mount image, install font, install package).
    Primary,
    /// Contextual secondary group after "Open with" (e.g., set wallpaper, run as admin, open target).
    Secondary,
}

/// One type-specific action offered for the active selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextAction {
    pub id: String,
    pub placement: ContextPlacement,
    pub glyph: String,
    pub count: usize,
    pub requires_elevation: bool,
}

/// Outcome returned to the shell after executing a context action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextActionOutcome {
    /// Target path to focus or navigate to (`mountImage` drive root, `openTargetLocation` JSON, etc.).
    pub focus: String,
    /// Fixed English status string mapped by `ShellWindow.localizeBackend`.
    pub status: &'static str,
    /// Open `focus` in a new tab instead of focusing inside the current tab.
    pub navigate_new_tab: bool,
    /// Reload the active directory listing after completion (e.g., permission change).
    pub reload_listing: bool,
    /// Distinguish special completion handlers on the frontend.
    pub kind: &'static str,
}

impl ContextActionOutcome {
    fn simple(status: &'static str) -> Self {
        Self {
            focus: String::new(),
            status,
            navigate_new_tab: false,
            reload_listing: false,
            kind: "contextAction",
        }
    }
}

/// Computes the type-specific actions applicable to the right-clicked selection.
///
/// Remote paths and `archive:` virtual entries receive no local OS actions.
pub fn actions_for_selection(paths: &[String], primary: &str, is_dir: bool) -> Vec<ContextAction> {
    if primary.is_empty() || !vfs::is_local_path(primary) {
        return Vec::new();
    }

    let selection: Vec<&str> = if paths.is_empty() {
        vec![primary]
    } else {
        paths.iter().map(String::as_str).collect()
    };

    if selection.iter().any(|path| !vfs::is_local_path(path)) {
        return Vec::new();
    }

    let mut actions = Vec::new();

    if is_dir {
        if selection.len() == 1 && is_filesystem_symlink(primary) {
            actions.push(action("openTargetLocation", ContextPlacement::Secondary, "external", 1, false));
        }
        return actions;
    }

    // Batch-capable font installation (only when every selected file is a font).
    if selection
        .iter()
        .all(|path| is_font_extension(&extension_of(path)))
    {
        actions.push(action(
            "installFontUser",
            ContextPlacement::Primary,
            "plus",
            selection.len(),
            false,
        ));
        #[cfg(windows)]
        actions.push(action(
            "installFontSystem",
            ContextPlacement::Primary,
            "exe",
            selection.len(),
            true,
        ));
    }

    if selection.len() != 1 {
        return actions;
    }

    let ext = extension_of(primary);

    if is_disk_image_extension(&ext) && disk_mount_supported() {
        actions.push(action("mountImage", ContextPlacement::Primary, "drive", 1, false));
    }

    append_os_specific_actions(&mut actions, primary, &ext);

    if is_wallpaper_extension(&ext) && wallpaper_supported() {
        actions.push(action("setWallpaper", ContextPlacement::Secondary, "image", 1, false));
    }

    if is_shortcut_or_symlink(primary, &ext) {
        actions.push(action("openTargetLocation", ContextPlacement::Secondary, "external", 1, false));
    }

    actions
}

/// Executes one context action against the captured selection.
pub async fn invoke_context_action(
    id: String,
    paths: Vec<String>,
) -> Result<ContextActionOutcome, FileSystemError> {
    if paths.is_empty() || paths.iter().any(|path| !vfs::is_local_path(path)) {
        return Err(FileSystemError::InvalidInput(
            "fs.context_action_local_only".into(),
        ));
    }

    tokio::task::spawn_blocking(move || invoke_sync(&id, &paths))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

fn invoke_sync(id: &str, paths: &[String]) -> Result<ContextActionOutcome, FileSystemError> {
    let primary = paths
        .first()
        .ok_or_else(|| FileSystemError::InvalidInput("fs.context_action_empty".into()))?;

    match id {
        "installFontUser" => install_fonts_user(paths),
        "installFontSystem" => install_fonts_system(paths),
        "mountImage" => mount_image(primary),
        "setWallpaper" => set_wallpaper(primary),
        "installPackage" => install_package(primary),
        "uninstallMsi" => uninstall_msi(primary),
        "runAsAdmin" => run_as_admin(primary),
        "runScript" => run_script(primary),
        "mergeRegistry" => merge_registry(primary),
        "installInf" => install_inf(primary),
        "runApp" => run_app(primary, false),
        "makeExecutableAndRun" => run_app(primary, true),
        "runInTerminal" => run_in_terminal(primary),
        "openTargetLocation" => resolve_target_location(primary),
        other => Err(FileSystemError::Unsupported(format!(
            "fs.context_action_unknown: {other}"
        ))),
    }
}

fn action(
    id: &str,
    placement: ContextPlacement,
    glyph: &str,
    count: usize,
    requires_elevation: bool,
) -> ContextAction {
    ContextAction {
        id: id.to_owned(),
        placement,
        glyph: glyph.to_owned(),
        count,
        requires_elevation,
    }
}

pub(crate) fn extension_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_font_extension(ext: &str) -> bool {
    if cfg!(target_os = "linux") {
        matches!(ext, "ttf" | "otf" | "ttc" | "otc" | "woff2")
    } else {
        matches!(ext, "ttf" | "otf" | "ttc" | "fon")
    }
}

fn is_disk_image_extension(ext: &str) -> bool {
    if cfg!(windows) {
        matches!(ext, "iso" | "img" | "vhd" | "vhdx")
    } else if cfg!(target_os = "macos") {
        matches!(ext, "iso" | "img" | "dmg")
    } else {
        matches!(ext, "iso" | "img")
    }
}

fn is_wallpaper_extension(ext: &str) -> bool {
    super::media_meta::is_image_extension(ext) || matches!(ext, "bmp" | "dib" | "gif")
}

fn is_filesystem_symlink(path: &str) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn is_shortcut_or_symlink(path: &str, ext: &str) -> bool {
    if is_filesystem_symlink(path) {
        return true;
    }
    #[cfg(windows)]
    {
        if ext == "lnk" {
            return true;
        }
        if ext == "url" {
            return parse_url_shortcut_local_path(path).is_some();
        }
    }
    let _ = ext;
    false
}

fn disk_mount_supported() -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        super::udisks::available()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

fn wallpaper_supported() -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        linux_wallpaper_backend().is_some()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

fn append_os_specific_actions(actions: &mut Vec<ContextAction>, primary: &str, ext: &str) {
    #[cfg(windows)]
    {
        let _ = primary;
        match ext {
            "msix" | "msixbundle" | "appx" | "appxbundle" => {
                actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
            }
            "msi" => {
                actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
                actions.push(action("uninstallMsi", ContextPlacement::Secondary, "trash", 1, false));
            }
            "inf" => {
                actions.push(action("installInf", ContextPlacement::Primary, "gear", 1, true));
            }
            "ps1" => {
                actions.push(action("runScript", ContextPlacement::Primary, "terminal", 1, false));
                actions.push(action("runAsAdmin", ContextPlacement::Secondary, "exe", 1, true));
            }
            "exe" | "bat" | "cmd" => {
                actions.push(action("runAsAdmin", ContextPlacement::Secondary, "exe", 1, true));
            }
            "reg" => {
                actions.push(action("mergeRegistry", ContextPlacement::Secondary, "gear", 1, true));
            }
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    {
        match ext {
            "deb" if linux_package_installer("deb").is_some() => {
                actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
            }
            "rpm" if linux_package_installer("rpm").is_some() => {
                actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
            }
            "flatpak" | "flatpakref" if linux_package_installer("flatpak").is_some() => {
                actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
            }
            "appimage" => {
                let id = if is_unix_executable(primary) {
                    "runApp"
                } else {
                    "makeExecutableAndRun"
                };
                actions.push(action(id, ContextPlacement::Primary, "play", 1, false));
            }
            "sh" if linux_terminal_program().is_some() => {
                actions.push(action("runInTerminal", ContextPlacement::Secondary, "terminal", 1, false));
            }
            _ => {}
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = primary;
        if ext == "pkg" {
            actions.push(action("installPackage", ContextPlacement::Primary, "exe", 1, false));
        }
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (actions, primary, ext);
    }
}

// ---------------------------------------------------------------------------
// SFNT font naming (platform-independent pure Rust)
// ---------------------------------------------------------------------------

/// Builds the Windows Fonts registry value name for `path`, e.g.
/// `"JetBrains Mono Regular (TrueType)"` or `"Noto Sans (OpenType)"`.
fn font_registry_title(bytes: &[u8], path: &Path, ext: &str) -> String {
    if let Some(parsed) = parse_sfnt_registry_title(bytes) {
        return parsed;
    }
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("Font");
    let suffix = match ext {
        "otf" => "(OpenType)",
        "fon" => "(All res)",
        _ => "(TrueType)",
    };
    format!("{stem} {suffix}")
}

fn parse_sfnt_registry_title(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 12 {
        return None;
    }

    if &bytes[0..4] == b"ttcf" {
        let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let count = count.min(64);
        let mut names = Vec::new();
        for index in 0..count {
            let pos = 12 + index * 4;
            if pos + 4 > bytes.len() {
                break;
            }
            let face_offset =
                u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                    as usize;
            if let Some((name, _)) = parse_sfnt_face(bytes, face_offset)
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        if names.is_empty() {
            return None;
        }
        return Some(format!("{} (TrueType)", names.join(" & ")));
    }

    let (name, suffix) = parse_sfnt_face(bytes, 0)?;
    Some(format!("{name} {suffix}"))
}

fn parse_sfnt_face(bytes: &[u8], offset: usize) -> Option<(String, &'static str)> {
    if offset.checked_add(12)? > bytes.len() {
        return None;
    }
    let tag = &bytes[offset..offset + 4];
    let suffix = if tag == b"OTTO" {
        "(OpenType)"
    } else if tag == [0x00, 0x01, 0x00, 0x00] || tag == b"true" {
        "(TrueType)"
    } else {
        return None;
    };

    let num_tables = u16::from_be_bytes([bytes[offset + 4], bytes[offset + 5]]) as usize;
    let table_dir = offset + 12;
    let dir_end = table_dir.checked_add(num_tables.checked_mul(16)?)?;
    if dir_end > bytes.len() {
        return None;
    }

    let mut name_table: Option<(usize, usize)> = None;
    for index in 0..num_tables {
        let entry = table_dir + index * 16;
        if &bytes[entry..entry + 4] == b"name" {
            let tbl_off = u32::from_be_bytes([
                bytes[entry + 8],
                bytes[entry + 9],
                bytes[entry + 10],
                bytes[entry + 11],
            ]) as usize;
            let tbl_len = u32::from_be_bytes([
                bytes[entry + 12],
                bytes[entry + 13],
                bytes[entry + 14],
                bytes[entry + 15],
            ]) as usize;
            name_table = Some((tbl_off, tbl_len));
            break;
        }
    }

    let (tbl_off, tbl_len) = name_table?;
    let tbl_end = tbl_off.checked_add(tbl_len)?;
    if tbl_end > bytes.len() || tbl_len < 6 {
        return None;
    }
    let table = &bytes[tbl_off..tbl_end];
    let count = u16::from_be_bytes([table[2], table[3]]) as usize;
    let storage_offset = u16::from_be_bytes([table[4], table[5]]) as usize;
    let records_end = 6usize.checked_add(count.checked_mul(12)?)?;
    if records_end > table.len() || storage_offset > table.len() {
        return None;
    }

    let storage = &table[storage_offset..];
    let mut full_name: Option<(u8, String)> = None;
    let mut family_name: Option<(u8, String)> = None;
    let mut subfamily_name: Option<(u8, String)> = None;

    for index in 0..count {
        let rec = 6 + index * 12;
        let platform_id = u16::from_be_bytes([table[rec], table[rec + 1]]);
        let encoding_id = u16::from_be_bytes([table[rec + 2], table[rec + 3]]);
        let language_id = u16::from_be_bytes([table[rec + 4], table[rec + 5]]);
        let name_id = u16::from_be_bytes([table[rec + 6], table[rec + 7]]);
        let length = u16::from_be_bytes([table[rec + 8], table[rec + 9]]) as usize;
        let str_off = u16::from_be_bytes([table[rec + 10], table[rec + 11]]) as usize;

        if !matches!(name_id, 1 | 2 | 4) {
            continue;
        }
        let Some(end) = str_off.checked_add(length) else {
            continue;
        };
        if end > storage.len() {
            continue;
        }
        let Some((rank, text)) =
            decode_name_record(platform_id, encoding_id, language_id, &storage[str_off..end])
        else {
            continue;
        };
        if text.is_empty() {
            continue;
        }

        let target = match name_id {
            4 => &mut full_name,
            1 => &mut family_name,
            2 => &mut subfamily_name,
            _ => continue,
        };
        if target.as_ref().is_none_or(|(best_rank, _)| rank > *best_rank) {
            *target = Some((rank, text));
        }
    }

    if let Some((_, full)) = full_name {
        return Some((full, suffix));
    }
    let (_, family) = family_name?;
    let name = match subfamily_name {
        Some((_, sub)) if !sub.eq_ignore_ascii_case("Regular") => format!("{family} {sub}"),
        _ => family,
    };
    Some((name, suffix))
}

fn decode_name_record(
    platform_id: u16,
    encoding_id: u16,
    language_id: u16,
    raw: &[u8],
) -> Option<(u8, String)> {
    match (platform_id, encoding_id) {
        // Windows Unicode BMP / full repertoire (UTF-16BE).
        (3, 1 | 10) => {
            let text = decode_utf16_be(raw)?;
            let rank = if language_id == 0x0409 {
                5
            } else if language_id == 0x0804 || language_id == 0x0404 {
                4
            } else {
                3
            };
            Some((rank, text))
        }
        // Unicode platform (UTF-16BE).
        (0, _) => decode_utf16_be(raw).map(|text| (2, text)),
        // Macintosh Roman (single-byte ASCII / Latin1 subset).
        (1, 0) => {
            let text: String = raw
                .iter()
                .copied()
                .filter(|&b| b != 0)
                .map(char::from)
                .collect();
            let trimmed = text.trim().to_owned();
            (!trimmed.is_empty()).then_some((1, trimmed))
        }
        _ => None,
    }
}

fn decode_utf16_be(raw: &[u8]) -> Option<String> {
    if raw.len() < 2 {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .filter(|&unit| unit != 0)
        .collect();
    let text = String::from_utf16_lossy(&units).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

// ---------------------------------------------------------------------------
// `.url` parser (platform-independent)
// ---------------------------------------------------------------------------

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_url_shortcut_local_path(path: &str) -> Option<PathBuf> {
    let contents = std::fs::read_to_string(path).ok()?;
    parse_url_shortcut_text(&contents)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_url_shortcut_text(contents: &str) -> Option<PathBuf> {
    let mut in_section = false;
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line.eq_ignore_ascii_case("[InternetShortcut]");
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("URL")
        {
            let value = value.trim();
            if let Ok(parsed) = url::Url::parse(value)
                && parsed.scheme() == "file"
            {
                return parsed.to_file_path().ok();
            }
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Cross-platform execution dispatch
// ---------------------------------------------------------------------------

fn install_fonts_user(paths: &[String]) -> Result<ContextActionOutcome, FileSystemError> {
    let count = paths.len();
    #[cfg(windows)]
    install_fonts_user_windows(paths)?;
    #[cfg(target_os = "linux")]
    install_fonts_user_linux(paths)?;
    #[cfg(target_os = "macos")]
    install_fonts_user_macos(paths)?;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = paths;
        return Err(FileSystemError::Unsupported(
            "Font installation is not supported on this platform".into(),
        ));
    }

    Ok(ContextActionOutcome::simple(if count > 1 {
        "Fonts installed"
    } else {
        "Font installed"
    }))
}

fn install_fonts_system(paths: &[String]) -> Result<ContextActionOutcome, FileSystemError> {
    let count = paths.len();
    #[cfg(windows)]
    {
        super::elevated::run_install_fonts(paths.to_vec())?;
        Ok(ContextActionOutcome::simple(if count > 1 {
            "Fonts installed for all users"
        } else {
            "Font installed for all users"
        }))
    }
    #[cfg(not(windows))]
    {
        let _ = (paths, count);
        Err(FileSystemError::Unsupported(
            "System-wide font installation is only supported on Windows".into(),
        ))
    }
}

fn mount_image(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    let focus = mount_image_windows(path)?;
    #[cfg(target_os = "linux")]
    let focus = mount_image_linux(path)?;
    #[cfg(target_os = "macos")]
    let focus = mount_image_macos(path)?;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let focus = {
        let _ = path;
        return Err(FileSystemError::Unsupported(
            "Image mounting is not supported on this platform".into(),
        ));
    };

    let navigate_new_tab = !focus.is_empty();
    Ok(ContextActionOutcome {
        focus,
        status: "Mounted",
        navigate_new_tab,
        reload_listing: false,
        kind: "mountImage",
    })
}

fn set_wallpaper(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    set_wallpaper_windows(path)?;
    #[cfg(target_os = "linux")]
    set_wallpaper_linux(path)?;
    #[cfg(target_os = "macos")]
    set_wallpaper_macos(path)?;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        return Err(FileSystemError::Unsupported(
            "Setting desktop background is not supported on this platform".into(),
        ));
    }

    Ok(ContextActionOutcome::simple("Desktop background updated"))
}

fn install_package(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    install_package_windows(path)?;
    #[cfg(target_os = "linux")]
    install_package_linux(path)?;
    #[cfg(target_os = "macos")]
    spawn_detached("open", &[path], None)?;
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        return Err(FileSystemError::Unsupported(
            "Package installation is not supported on this platform".into(),
        ));
    }

    Ok(ContextActionOutcome::simple("Installer launched"))
}

fn uninstall_msi(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    {
        spawn_detached("msiexec.exe", &["/x", path], None)?;
        Ok(ContextActionOutcome::simple("Uninstaller launched"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "MSI uninstallation is only supported on Windows".into(),
        ))
    }
}

fn run_as_admin(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    {
        run_as_admin_windows(path)?;
        Ok(ContextActionOutcome::simple("Launched as administrator"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "Run as administrator is only supported on Windows".into(),
        ))
    }
}

fn run_script(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    {
        run_powershell_script_windows(path, false)?;
        Ok(ContextActionOutcome::simple("Script launched"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "PowerShell script execution is only supported on Windows".into(),
        ))
    }
}

fn merge_registry(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    {
        shell_execute_verb_windows(path, "open", None)?;
        Ok(ContextActionOutcome::simple("Registry editor launched"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "Registry merge is only supported on Windows".into(),
        ))
    }
}

fn install_inf(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(windows)]
    {
        shell_execute_verb_windows(path, "Install", None)?;
        Ok(ContextActionOutcome::simple("Installer launched"))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "INF installation is only supported on Windows".into(),
        ))
    }
}

fn run_app(path: &str, make_executable: bool) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(target_os = "linux")]
    {
        if make_executable {
            make_file_executable(path)?;
        }
        let parent = Path::new(path).parent();
        spawn_detached(path, &[], parent)?;
        Ok(ContextActionOutcome {
            focus: String::new(),
            status: "Application launched",
            navigate_new_tab: false,
            reload_listing: make_executable,
            kind: if make_executable {
                "contextReload"
            } else {
                "contextAction"
            },
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, make_executable);
        Err(FileSystemError::Unsupported(
            "AppImage execution is only supported on Linux".into(),
        ))
    }
}

fn run_in_terminal(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    #[cfg(target_os = "linux")]
    {
        run_in_terminal_linux(path)?;
        Ok(ContextActionOutcome::simple("Script launched"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Err(FileSystemError::Unsupported(
            "Shell script terminal launch is only supported on Linux".into(),
        ))
    }
}

fn resolve_target_location(path: &str) -> Result<ContextActionOutcome, FileSystemError> {
    let target = resolve_shortcut_target(path)?;
    if !target.exists() {
        return Err(FileSystemError::NotFound(format!(
            "Target does not exist: {}",
            target.display()
        )));
    }
    let is_dir = target.is_dir();
    let directory = if is_dir {
        target.clone()
    } else {
        target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| target.clone())
    };
    let payload = serde_json::json!({
        "directory": super::types::path_to_string(&directory),
        "target": super::types::path_to_string(&target),
        "isDir": is_dir,
    })
    .to_string();

    Ok(ContextActionOutcome {
        focus: payload,
        status: "Opened target location",
        navigate_new_tab: false,
        reload_listing: false,
        kind: "openTarget",
    })
}

fn resolve_shortcut_target(path: &str) -> Result<PathBuf, FileSystemError> {
    if is_filesystem_symlink(path) {
        let link = std::fs::read_link(path).map_err(FileSystemError::from)?;
        let resolved = if link.is_absolute() {
            link
        } else {
            Path::new(path)
                .parent()
                .map(|parent| parent.join(&link))
                .unwrap_or(link)
        };
        return Ok(dunce::canonicalize(&resolved).unwrap_or(resolved));
    }

    #[cfg(windows)]
    {
        let ext = extension_of(path);
        if ext == "lnk" {
            return resolve_lnk_windows(path);
        }
        if ext == "url"
            && let Some(target) = parse_url_shortcut_local_path(path)
        {
            return Ok(target);
        }
    }

    Err(FileSystemError::InvalidInput(
        "Item has no shortcut target".into(),
    ))
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos", windows)), allow(dead_code))]
fn spawn_detached(
    program: &str,
    args: &[&str],
    working_dir: Option<&Path>,
) -> Result<(), FileSystemError> {
    use std::process::{Command, Stdio};

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = working_dir
        && dir.is_dir()
    {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|error| {
        FileSystemError::Internal(format!("Could not launch {program}: {error}"))
    })?;
    // Reap asynchronously so long-lived installers/apps never become zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows implementations
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn install_fonts_user_windows(paths: &[String]) -> Result<(), FileSystemError> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;

    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| FileSystemError::Internal("LOCALAPPDATA is not set".into()))?;
    let fonts_dir = local_app_data.join("Microsoft\\Windows\\Fonts");
    install_fonts_windows(paths, &fonts_dir, HKEY_CURRENT_USER, true)
}

/// Entry point invoked inside the elevated child (`fs::elevated`) so all
/// selected fonts install into `%WINDIR%\Fonts` under one UAC prompt.
#[cfg(windows)]
pub(crate) fn install_fonts_system_elevated(paths: &[String]) -> Result<(), FileSystemError> {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

    let windir = std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fonts_dir = windir.join("Fonts");
    install_fonts_windows(paths, &fonts_dir, HKEY_LOCAL_MACHINE, false)
}

#[cfg(windows)]
fn install_fonts_windows(
    paths: &[String],
    target_dir: &Path,
    hive: windows::Win32::System::Registry::HKEY,
    store_full_path: bool,
) -> Result<(), FileSystemError> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::Graphics::Gdi::{AddFontResourceW, RemoveFontResourceW};
    use windows::Win32::System::Registry::{
        HKEY, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_FONTCHANGE,
    };
    use windows::core::{HSTRING, PCWSTR};

    if paths.is_empty() {
        return Err(FileSystemError::InvalidInput("No font files selected".into()));
    }

    std::fs::create_dir_all(target_dir)?;

    let subkey = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts");
    let mut key = HKEY::default();
    // SAFETY: `subkey` is null-terminated and outlives the call; `key` is valid.
    let status = unsafe {
        RegCreateKeyExW(
            hive,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if status.is_err() {
        return Err(FileSystemError::PermissionDenied(format!(
            "Cannot open Windows Fonts registry key: {:?}",
            status
        )));
    }

    let mut result = Ok(());
    let mut installed_any = false;

    for src in paths {
        let src_path = Path::new(src);
        let ext = extension_of(src);
        if !src_path.is_file() || !is_font_extension(&ext) {
            result = Err(FileSystemError::InvalidInput(format!(
                "Not a supported font file: {src}"
            )));
            break;
        }
        let Some(file_name) = src_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let bytes = match std::fs::read(src_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                result = Err(FileSystemError::from(error));
                break;
            }
        };

        let dest = target_dir.join(file_name);
        let dest_text = dest.to_string_lossy().into_owned();
        if let Err(error) = std::fs::copy(src_path, &dest) {
            // If GDI currently holds the old font file open, unload it once before overwriting.
            if error.raw_os_error() == Some(32) {
                let dest_h = HSTRING::from(dest_text.as_str());
                // SAFETY: `dest_h` is a valid null-terminated wide string.
                unsafe {
                    let _ = RemoveFontResourceW(&dest_h);
                }
                if let Err(retry_error) = std::fs::copy(src_path, &dest) {
                    result = Err(FileSystemError::from(retry_error));
                    break;
                }
            } else {
                result = Err(FileSystemError::from(error));
                break;
            }
        }

        let reg_title = font_registry_title(&bytes, src_path, &ext);
        let reg_value = if store_full_path {
            dest_text.as_str()
        } else {
            file_name
        };
        let value_name = wide(&reg_title);
        let value_data = wide(reg_value);
        let byte_slice: &[u8] = unsafe {
            std::slice::from_raw_parts(value_data.as_ptr().cast::<u8>(), value_data.len() * 2)
        };
        // SAFETY: `key` is open for `KEY_SET_VALUE`, and both buffers outlive the call.
        let write_status = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                Some(0),
                REG_SZ,
                Some(byte_slice),
            )
        };
        if write_status.is_err() {
            result = Err(FileSystemError::Internal(format!(
                "Failed to register font {reg_title}: {write_status:?}"
            )));
            break;
        }

        let dest_h = HSTRING::from(dest_text.as_str());
        // SAFETY: `dest_h` is a valid null-terminated wide string.
        unsafe {
            let _ = AddFontResourceW(&dest_h);
        }
        installed_any = true;
    }

    // SAFETY: `key` was opened by `RegCreateKeyExW` and is closed once.
    unsafe {
        let _ = RegCloseKey(key);
    }

    if installed_any {
        // SAFETY: broadcast font change with a short timeout so hung windows cannot block.
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_FONTCHANGE,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                150,
                None,
            );
        }
    }

    result
}

#[cfg(windows)]
fn mount_image_windows(path: &str) -> Result<String, FileSystemError> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;
    use windows::Win32::Storage::Vhd::{
        ATTACH_VIRTUAL_DISK_FLAG_NONE, ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME,
        ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY, AttachVirtualDisk, GetVirtualDiskPhysicalPath,
        OPEN_VIRTUAL_DISK_FLAG_NONE, OPEN_VIRTUAL_DISK_PARAMETERS,
        OPEN_VIRTUAL_DISK_PARAMETERS_0, OPEN_VIRTUAL_DISK_PARAMETERS_0_0,
        OPEN_VIRTUAL_DISK_VERSION_1, OpenVirtualDisk, VIRTUAL_DISK_ACCESS_ALL,
        VIRTUAL_DISK_ACCESS_ATTACH_RO, VIRTUAL_DISK_ACCESS_GET_INFO, VIRTUAL_DISK_ACCESS_READ,
        VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_ISO, VIRTUAL_STORAGE_TYPE_DEVICE_UNKNOWN,
        VIRTUAL_STORAGE_TYPE_DEVICE_VHD, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT, VIRTUAL_STORAGE_TYPE_VENDOR_UNKNOWN,
    };
    use windows::core::{HSTRING, PWSTR};

    let ext = extension_of(path);
    let (device_id, vendor_id, read_only) = match ext.as_str() {
        "iso" => (
            VIRTUAL_STORAGE_TYPE_DEVICE_ISO,
            VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
            true,
        ),
        "img" => (
            VIRTUAL_STORAGE_TYPE_DEVICE_UNKNOWN,
            VIRTUAL_STORAGE_TYPE_VENDOR_UNKNOWN,
            true,
        ),
        "vhd" => (
            VIRTUAL_STORAGE_TYPE_DEVICE_VHD,
            VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
            false,
        ),
        "vhdx" => (
            VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
            VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
            false,
        ),
        _ => {
            return Err(FileSystemError::InvalidInput(format!(
                "Unsupported disk image format: {path}"
            )));
        }
    };

    let storage_type = VIRTUAL_STORAGE_TYPE {
        DeviceId: device_id,
        VendorId: vendor_id,
    };
    let access_mask = if read_only {
        VIRTUAL_DISK_ACCESS_READ | VIRTUAL_DISK_ACCESS_ATTACH_RO | VIRTUAL_DISK_ACCESS_GET_INFO
    } else {
        VIRTUAL_DISK_ACCESS_ALL
    };
    let open_params = OPEN_VIRTUAL_DISK_PARAMETERS {
        Version: OPEN_VIRTUAL_DISK_VERSION_1,
        Anonymous: OPEN_VIRTUAL_DISK_PARAMETERS_0 {
            Version1: OPEN_VIRTUAL_DISK_PARAMETERS_0_0 { RWDepth: 1 },
        },
    };

    let before_drives = unsafe { GetLogicalDrives() };
    let mut handle = HANDLE::default();
    let image_path = HSTRING::from(path);
    // SAFETY: `storage_type`, `image_path`, `open_params` and `handle` are valid for the call.
    let open_err = unsafe {
        OpenVirtualDisk(
            &storage_type,
            &image_path,
            access_mask,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            Some(&open_params),
            &mut handle,
        )
    };
    if open_err != ERROR_SUCCESS {
        return Err(FileSystemError::Internal(format!(
            "Could not open image ({:?})",
            open_err
        )));
    }

    let attach_flags = ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME
        | if read_only {
            ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY
        } else {
            ATTACH_VIRTUAL_DISK_FLAG_NONE
        };
    // SAFETY: `handle` is open from `OpenVirtualDisk`; no security descriptor or params needed.
    let attach_err = unsafe { AttachVirtualDisk(handle, None, attach_flags, 0, None, None) };
    if attach_err != ERROR_SUCCESS {
        // SAFETY: `handle` is valid and closed on error.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err(FileSystemError::Internal(format!(
            "Could not mount image ({:?})",
            attach_err
        )));
    }

    // Resolve the physical device path (`\\.\CDROM1` or `\\.\PhysicalDriveN`) while handle is open.
    let mut phys_buf = [0u16; 512];
    let mut phys_bytes = (phys_buf.len() * 2) as u32;
    let phys_path = unsafe {
        let err = GetVirtualDiskPhysicalPath(
            handle,
            &mut phys_bytes,
            PWSTR(phys_buf.as_mut_ptr()),
        );
        let _ = CloseHandle(handle);
        if err == ERROR_SUCCESS {
            let len = phys_buf.iter().position(|&c| c == 0).unwrap_or(0);
            Some(String::from_utf16_lossy(&phys_buf[..len]))
        } else {
            None
        }
    };

    let target_device = phys_path
        .as_deref()
        .and_then(storage_device_number);

    // Windows assigns the drive letter asynchronously a moment after attach completes.
    for _ in 0..20 {
        if let Some((dev_type, dev_num)) = target_device
            && let Some(letter) = find_drive_by_device_number(dev_type, dev_num)
        {
            return Ok(letter);
        }

        let after_drives = unsafe { GetLogicalDrives() };
        let added = after_drives & !before_drives;
        if added != 0 {
            for bit in 0..26u32 {
                if (added & (1 << bit)) != 0 {
                    let root = format!("{}:\\", (b'A' + bit as u8) as char);
                    if Path::new(&root).exists() {
                        return Ok(root);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    Ok(String::new())
}

#[cfg(windows)]
fn storage_device_number(device_path: &str) -> Option<(u32, u32)> {
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER};
    use windows::core::HSTRING;

    let path = HSTRING::from(device_path);
    let handle = unsafe {
        CreateFileW(
            &path,
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;

    let mut number = STORAGE_DEVICE_NUMBER::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some((&mut number as *mut STORAGE_DEVICE_NUMBER).cast()),
            std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            Some(&mut returned),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    ok.is_ok().then_some((number.DeviceType, number.DeviceNumber))
}

#[cfg(windows)]
fn find_drive_by_device_number(target_type: u32, target_number: u32) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;

    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let volume = format!(r"\\.\{letter}:");
        if let Some((dev_type, dev_num)) = storage_device_number(&volume)
            && dev_type == target_type
            && dev_num == target_number
        {
            return Some(format!(r"{letter}:\"));
        }
    }
    None
}

#[cfg(windows)]
fn set_wallpaper_windows(path: &str) -> Result<(), FileSystemError> {
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW,
    };
    use windows::core::{HSTRING, PCWSTR};

    if !Path::new(path).is_file() {
        return Err(FileSystemError::NotFound(format!("Image not found: {path}")));
    }

    // SAFETY: worker thread initializes STA before using shell COM.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let com_result: Result<(), String> = unsafe {
        CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
            .and_then(|wallpaper| wallpaper.SetWallpaper(PCWSTR::null(), &HSTRING::from(path)))
            .map_err(|error| error.to_string())
    };
    if com_result.is_ok() {
        return Ok(());
    }

    // Fallback for environments where IDesktopWallpaper fails to activate.
    let mut wide_path = wide(path);
    // SAFETY: `wide_path` is null-terminated and valid for `SPI_SETDESKWALLPAPER`.
    let fallback = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide_path.as_mut_ptr().cast()),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    fallback.map_err(|error| {
        FileSystemError::Internal(format!(
            "Could not set desktop background ({}): {error}",
            com_result.err().unwrap_or_default()
        ))
    })
}

#[cfg(windows)]
fn install_package_windows(path: &str) -> Result<(), FileSystemError> {
    if extension_of(path) == "msi" {
        return spawn_detached("msiexec.exe", &["/i", path], None);
    }
    shell_execute_verb_windows(path, "open", None)
}

#[cfg(windows)]
fn run_as_admin_windows(path: &str) -> Result<(), FileSystemError> {
    if extension_of(path) == "ps1" {
        return run_powershell_script_windows(path, true);
    }
    shell_execute_verb_windows(path, "runas", None)
}

#[cfg(windows)]
fn run_powershell_script_windows(path: &str, elevated: bool) -> Result<(), FileSystemError> {
    let escaped = path.replace('"', "`\"");
    let params = format!("-NoExit -ExecutionPolicy Bypass -File \"{escaped}\"");
    if elevated {
        return shell_execute_verb_windows("powershell.exe", "runas", Some(&params));
    }

    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

    let mut command = std::process::Command::new("powershell.exe");
    command
        .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-File", path])
        .creation_flags(CREATE_NEW_CONSOLE);
    if let Some(parent) = Path::new(path).parent()
        && parent.is_dir()
    {
        command.current_dir(parent);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| FileSystemError::Internal(format!("Could not run script: {error}")))
}

#[cfg(windows)]
fn shell_execute_verb_windows(
    file: &str,
    verb: &str,
    parameters: Option<&str>,
) -> Result<(), FileSystemError> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_SHOWNORMAL};
    use windows::core::{HSTRING, PCWSTR};

    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let verb_h = HSTRING::from(verb);
    let file_h = HSTRING::from(file);
    let params_h = parameters.map(HSTRING::from);
    let dir_h = Path::new(file)
        .parent()
        .filter(|parent| parent.is_dir())
        .map(|parent| HSTRING::from(parent.to_string_lossy().as_ref()));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: unsafe { GetForegroundWindow() },
        lpVerb: PCWSTR(verb_h.as_ptr()),
        lpFile: PCWSTR(file_h.as_ptr()),
        lpParameters: params_h
            .as_ref()
            .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        lpDirectory: dir_h
            .as_ref()
            .map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // SAFETY: `info` and every wide string backing it stay alive throughout `ShellExecuteExW`.
    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|error| FileSystemError::Internal(format!("Shell action failed: {error}")))
}

#[cfg(windows)]
fn resolve_lnk_windows(path: &str) -> Result<PathBuf, FileSystemError> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
    use windows::core::{HSTRING, Interface as _};

    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // SAFETY: STA COM is initialized; `ShellLink` is a standard in-proc CLSID.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|error| FileSystemError::Internal(format!("Could not inspect shortcut: {error}")))?;
    let persist: IPersistFile = link
        .cast()
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    unsafe { persist.Load(&HSTRING::from(path), STGM_READ) }
        .map_err(|error| FileSystemError::Internal(format!("Could not load shortcut: {error}")))?;

    let mut buffer = [0u16; 4096];
    unsafe { link.GetPath(&mut buffer, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32) }
        .map_err(|error| FileSystemError::Internal(format!("Shortcut has no path: {error}")))?;

    let len = buffer.iter().position(|&ch| ch == 0).unwrap_or(0);
    let raw = String::from_utf16_lossy(&buffer[..len]);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FileSystemError::NotFound(
            "Shortcut has no file system target".into(),
        ));
    }
    Ok(PathBuf::from(trimmed))
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Linux implementations
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn install_fonts_user_linux(paths: &[String]) -> Result<(), FileSystemError> {
    let data_home = crate::xdg::data_roots()
        .into_iter()
        .next()
        .ok_or_else(|| FileSystemError::Internal("Could not resolve XDG data home".into()))?;
    install_fonts_into_dir(paths, &data_home.join("fonts"), true)
}

#[cfg(target_os = "linux")]
fn install_fonts_into_dir(
    paths: &[String],
    fonts_dir: &Path,
    run_fc_cache: bool,
) -> Result<(), FileSystemError> {
    std::fs::create_dir_all(fonts_dir)?;

    for src in paths {
        let src_path = Path::new(src);
        let ext = extension_of(src);
        if !src_path.is_file() || !is_font_extension(&ext) {
            return Err(FileSystemError::InvalidInput(format!(
                "Not a supported font file: {src}"
            )));
        }
        let Some(name) = src_path.file_name() else {
            continue;
        };
        std::fs::copy(src_path, fonts_dir.join(name))?;
    }

    if run_fc_cache && command_available("fc-cache") {
        let cache_dir = fonts_dir.to_path_buf();
        let _ = std::thread::Builder::new()
            .name("dae-fc-cache".into())
            .spawn(move || {
                match std::process::Command::new("fc-cache")
                    .arg("-f")
                    .arg(&cache_dir)
                    .status()
                {
                    Ok(status) if status.success() => {}
                    Ok(status) => {
                        log::warn!("fc-cache exited with {status} for {}", cache_dir.display());
                    }
                    Err(error) => {
                        log::warn!("failed to run fc-cache for {}: {error}", cache_dir.display());
                    }
                }
            });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn mount_image_linux(path: &str) -> Result<String, FileSystemError> {
    use std::collections::HashMap;
    use std::os::fd::AsFd;
    use zbus::{Fd, OwnedObjectPath, Variant};

    let file = std::fs::File::open(path).map_err(FileSystemError::from)?;
    let connection = super::udisks::system_connection().ok_or_else(|| {
        FileSystemError::Unsupported("UDisks2 is not available to mount disk images".into())
    })?;

    let mut options: HashMap<&str, Variant<'_>> = HashMap::new();
    options.insert("read-only", Variant::Bool(true));

    let reply = zbus::block_on(connection.call_method(
        Some("org.freedesktop.UDisks2"),
        "/org/freedesktop/UDisks2/Manager",
        Some("org.freedesktop.UDisks2.Manager"),
        "LoopSetup",
        &(Fd::from(file.as_fd()), options),
    ))
    .map_err(|error| FileSystemError::Internal(format!("UDisks2 LoopSetup failed: {error}")))?;
    let loop_object: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;

    // Give UDisks2 a moment to probe filesystems/partitions on the newly created loop device.
    for _ in 0..10 {
        if let Some(devices) = super::udisks::block_devices() {
            let loop_prefix = loop_object.as_str();
            if let Some(target) = devices
                .iter()
                .filter(|dev| {
                    dev.object_path.as_str() == loop_prefix
                        || dev.object_path.as_str().starts_with(loop_prefix)
                })
                .find(|dev| dev.id_usage == "filesystem")
            {
                if let Some(existing) = target.mount_points.first() {
                    return Ok(existing.clone());
                }
                return super::udisks::mount(&target.device)
                    .map_err(FileSystemError::Internal);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }

    Err(FileSystemError::Internal(
        "No mountable filesystem found inside image".into(),
    ))
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum LinuxWallpaperBackend {
    Plasma,
    Gnome,
    Cinnamon,
    Mate,
    Xfce,
    Swww,
    Feh,
}

#[cfg(target_os = "linux")]
fn linux_wallpaper_backend() -> Option<LinuxWallpaperBackend> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();

    if (desktop.contains("kde") || desktop.contains("plasma"))
        && command_available("plasma-apply-wallpaperimage")
    {
        return Some(LinuxWallpaperBackend::Plasma);
    }
    if (desktop.contains("gnome") || desktop.contains("ubuntu") || desktop.contains("budgie"))
        && command_available("gsettings")
    {
        return Some(LinuxWallpaperBackend::Gnome);
    }
    if desktop.contains("cinnamon") && command_available("gsettings") {
        return Some(LinuxWallpaperBackend::Cinnamon);
    }
    if desktop.contains("mate") && command_available("gsettings") {
        return Some(LinuxWallpaperBackend::Mate);
    }
    if desktop.contains("xfce") && command_available("xfconf-query") {
        return Some(LinuxWallpaperBackend::Xfce);
    }
    if command_available("plasma-apply-wallpaperimage") {
        return Some(LinuxWallpaperBackend::Plasma);
    }
    if command_available("swww") {
        return Some(LinuxWallpaperBackend::Swww);
    }
    if command_available("feh") {
        return Some(LinuxWallpaperBackend::Feh);
    }
    if command_available("gsettings") {
        return Some(LinuxWallpaperBackend::Gnome);
    }
    None
}

#[cfg(target_os = "linux")]
fn set_wallpaper_linux(path: &str) -> Result<(), FileSystemError> {
    let backend = linux_wallpaper_backend().ok_or_else(|| {
        FileSystemError::Unsupported("No supported desktop wallpaper setter was found".into())
    })?;

    let file_uri = url::Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|()| FileSystemError::InvalidInput("Invalid local image path".into()))?;

    let run = |program: &str, args: &[&str]| -> Result<(), FileSystemError> {
        let status = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|error| FileSystemError::Internal(format!("{program}: {error}")))?;
        if !status.success() {
            return Err(FileSystemError::Internal(format!(
                "{program} exited with {status}"
            )));
        }
        Ok(())
    };

    match backend {
        LinuxWallpaperBackend::Plasma => run("plasma-apply-wallpaperimage", &[path]),
        LinuxWallpaperBackend::Gnome => {
            run(
                "gsettings",
                &["set", "org.gnome.desktop.background", "picture-uri", &file_uri],
            )?;
            let _ = std::process::Command::new("gsettings")
                .args([
                    "set",
                    "org.gnome.desktop.background",
                    "picture-uri-dark",
                    &file_uri,
                ])
                .status();
            Ok(())
        }
        LinuxWallpaperBackend::Cinnamon => run(
            "gsettings",
            &[
                "set",
                "org.cinnamon.desktop.background",
                "picture-uri",
                &file_uri,
            ],
        ),
        LinuxWallpaperBackend::Mate => run(
            "gsettings",
            &[
                "set",
                "org.mate.desktop.background",
                "picture-filename",
                path,
            ],
        ),
        LinuxWallpaperBackend::Xfce => {
            let output = std::process::Command::new("xfconf-query")
                .args(["-c", "xfce4-desktop", "-l"])
                .output()
                .map_err(|error| FileSystemError::Internal(format!("xfconf-query: {error}")))?;
            let list = String::from_utf8_lossy(&output.stdout);
            let mut updated = false;
            for prop in list.lines().map(str::trim) {
                if prop.ends_with("/last-image") {
                    run("xfconf-query", &["-c", "xfce4-desktop", "-p", prop, "-s", path])?;
                    updated = true;
                }
            }
            if !updated {
                return Err(FileSystemError::Internal(
                    "No XFCE desktop backdrop property found".into(),
                ));
            }
            Ok(())
        }
        LinuxWallpaperBackend::Swww => run("swww", &["img", path]),
        LinuxWallpaperBackend::Feh => run("feh", &["--bg-fill", path]),
    }
}

#[cfg(target_os = "linux")]
fn linux_package_installer(ext: &str) -> Option<&'static str> {
    let candidates: &[&str] = match ext {
        "deb" => &["gdebi-gtk", "qapt-deb-installer", "plasma-discover", "gnome-software"],
        "rpm" => &["plasma-discover", "gnome-software", "dnfdragora", "yast2"],
        "flatpak" | "flatpakref" => &["gnome-software", "plasma-discover", "flatpak"],
        _ => &[],
    };
    candidates.iter().copied().find(|tool| command_available(tool))
}

#[cfg(target_os = "linux")]
fn install_package_linux(path: &str) -> Result<(), FileSystemError> {
    let ext = extension_of(path);
    let key = match ext.as_str() {
        "flatpak" | "flatpakref" => "flatpak",
        other => other,
    };
    let Some(tool) = linux_package_installer(key) else {
        return Err(FileSystemError::Unsupported(format!(
            "No installer found for .{ext}"
        )));
    };
    if tool == "flatpak" {
        return spawn_detached("flatpak", &["install", "--user", "-y", path], None);
    }
    spawn_detached(tool, &[path], None)
}

#[cfg(target_os = "linux")]
fn is_unix_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| (meta.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn make_file_executable(path: &str) -> Result<(), FileSystemError> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path)?;
    let mut perms = meta.permissions();
    let mode = perms.mode() | 0o755;
    perms.set_mode(mode);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_terminal_program() -> Option<(&'static str, &'static str)> {
    [
        ("x-terminal-emulator", "-e"),
        ("gnome-terminal", "--"),
        ("konsole", "-e"),
        ("xfce4-terminal", "-e"),
        ("kitty", "--"),
        ("alacritty", "-e"),
        ("foot", "--"),
        ("wezterm", "start"),
        ("xterm", "-e"),
    ]
    .into_iter()
    .find(|(bin, _)| command_available(bin))
}

#[cfg(target_os = "linux")]
fn run_in_terminal_linux(path: &str) -> Result<(), FileSystemError> {
    let Some((terminal, exec_flag)) = linux_terminal_program() else {
        return Err(FileSystemError::Unsupported(
            "No terminal emulator found on PATH".into(),
        ));
    };
    let parent = Path::new(path).parent();
    if terminal == "wezterm" {
        return spawn_detached(terminal, &["start", "--", "sh", path], parent);
    }
    spawn_detached(terminal, &[exec_flag, "sh", path], parent)
}

// ---------------------------------------------------------------------------
// macOS implementations (compile-clean reference targets)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn install_fonts_user_macos(paths: &[String]) -> Result<(), FileSystemError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| FileSystemError::Internal("HOME is not set".into()))?;
    let fonts_dir = home.join("Library/Fonts");
    std::fs::create_dir_all(&fonts_dir)?;
    for src in paths {
        let src_path = Path::new(src);
        let Some(name) = src_path.file_name() else {
            continue;
        };
        std::fs::copy(src_path, fonts_dir.join(name))?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn mount_image_macos(path: &str) -> Result<String, FileSystemError> {
    let output = std::process::Command::new("hdiutil")
        .args(["attach", "-nobrowse", path])
        .output()
        .map_err(|error| FileSystemError::Internal(format!("hdiutil: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(FileSystemError::Internal(if stderr.is_empty() {
            "hdiutil attach failed".into()
        } else {
            stderr
        }));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mount_point = stdout
        .lines()
        .rev()
        .find_map(|line| line.split('\t').nth(2))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned();
    Ok(mount_point)
}

#[cfg(target_os = "macos")]
fn set_wallpaper_macos(path: &str) -> Result<(), FileSystemError> {
    let status = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv\ntell application \"System Events\" to set picture of every desktop to POSIX file (item 1 of argv)\nend run",
            path,
        ])
        .status()
        .map_err(|error| FileSystemError::Internal(format!("osascript: {error}")))?;
    if !status.success() {
        return Err(FileSystemError::Internal("osascript failed".into()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sfnt_with_name(tag: &[u8; 4], name_id: u16, text: &str) -> Vec<u8> {
        let utf16: Vec<u8> = text
            .encode_utf16()
            .flat_map(|unit| unit.to_be_bytes())
            .collect();

        // Name table: 6-byte header + 12-byte record + UTF-16BE bytes.
        let mut name_table = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes()); // format
        name_table.extend_from_slice(&1u16.to_be_bytes()); // count
        name_table.extend_from_slice(&18u16.to_be_bytes()); // stringOffset
        // Record: platform 3 (Windows), encoding 1, lang 0x0409, name_id, len, off=0
        name_table.extend_from_slice(&3u16.to_be_bytes());
        name_table.extend_from_slice(&1u16.to_be_bytes());
        name_table.extend_from_slice(&0x0409u16.to_be_bytes());
        name_table.extend_from_slice(&name_id.to_be_bytes());
        name_table.extend_from_slice(&(utf16.len() as u16).to_be_bytes());
        name_table.extend_from_slice(&0u16.to_be_bytes());
        name_table.extend_from_slice(&utf16);

        let table_offset = 12u32 + 16u32;
        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(tag);
        sfnt.extend_from_slice(&1u16.to_be_bytes()); // numTables
        sfnt.extend_from_slice(&[0u8; 6]); // searchRange/entrySelector/rangeShift
        sfnt.extend_from_slice(b"name");
        sfnt.extend_from_slice(&0u32.to_be_bytes()); // checksum
        sfnt.extend_from_slice(&table_offset.to_be_bytes());
        sfnt.extend_from_slice(&(name_table.len() as u32).to_be_bytes());
        sfnt.extend_from_slice(&name_table);
        sfnt
    }

    #[test]
    fn parses_ttf_and_otf_registry_titles() {
        let ttf = build_sfnt_with_name(&[0x00, 0x01, 0x00, 0x00], 4, "JetBrains Mono Regular");
        assert_eq!(
            font_registry_title(&ttf, Path::new("JetBrainsMono.ttf"), "ttf"),
            "JetBrains Mono Regular (TrueType)"
        );

        let otf = build_sfnt_with_name(b"OTTO", 4, "Source Han Sans SC");
        assert_eq!(
            font_registry_title(&otf, Path::new("SourceHanSansSC.otf"), "otf"),
            "Source Han Sans SC (OpenType)"
        );

        // TrueType collection (`ttcf`) combining two faces.
        let face_a = build_sfnt_with_name(&[0x00, 0x01, 0x00, 0x00], 4, "Noto Sans CJK SC");
        let face_b = build_sfnt_with_name(&[0x00, 0x01, 0x00, 0x00], 4, "Noto Sans CJK TC");
        let header_len = 12u32 + 8u32;
        let offset_a = header_len;
        let offset_b = header_len + face_a.len() as u32;
        // Note: face_a/face_b internal table offsets are relative to file start in SFNT,
        // so shift `name` table offsets inside each face to match TTC layout.
        let mut shifted_a = face_a.clone();
        let old_off_a = u32::from_be_bytes([shifted_a[20], shifted_a[21], shifted_a[22], shifted_a[23]]);
        shifted_a[20..24].copy_from_slice(&(old_off_a + offset_a).to_be_bytes());
        let mut shifted_b = face_b.clone();
        let old_off_b = u32::from_be_bytes([shifted_b[20], shifted_b[21], shifted_b[22], shifted_b[23]]);
        shifted_b[20..24].copy_from_slice(&(old_off_b + offset_b).to_be_bytes());

        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&2u32.to_be_bytes());
        ttc.extend_from_slice(&offset_a.to_be_bytes());
        ttc.extend_from_slice(&offset_b.to_be_bytes());
        ttc.extend_from_slice(&shifted_a);
        ttc.extend_from_slice(&shifted_b);
        assert_eq!(
            font_registry_title(&ttc, Path::new("NotoSansCJK.ttc"), "ttc"),
            "Noto Sans CJK SC & Noto Sans CJK TC (TrueType)"
        );
    }

    #[test]
    fn falls_back_gracefully_on_corrupt_or_legacy_fonts() {
        assert_eq!(
            font_registry_title(b"not-a-font", Path::new("LegacyFont.fon"), "fon"),
            "LegacyFont (All res)"
        );
        assert_eq!(
            font_registry_title(&[], Path::new("Broken.otf"), "otf"),
            "Broken (OpenType)"
        );
    }

    #[test]
    fn parses_local_file_url_shortcuts_and_ignores_web_urls() {
        #[cfg(windows)]
        let local = "[InternetShortcut]\r\nURL=file:///C:/Users/Test/readme.txt\r\n";
        #[cfg(not(windows))]
        let local = "[InternetShortcut]\nURL=file:///home/test/readme.txt\n";

        assert!(parse_url_shortcut_text(local).is_some());

        let web = "[InternetShortcut]\nURL=https://example.com/\n";
        assert!(parse_url_shortcut_text(web).is_none());
    }

    #[test]
    fn ignores_remote_and_directory_selections() {
        assert!(
            actions_for_selection(
                &["sftp://host/font.ttf".into()],
                "sftp://host/font.ttf",
                false
            )
            .is_empty()
        );
        assert!(
            actions_for_selection(
                &["archive:C:\\test.zip!font.ttf".into()],
                "archive:C:\\test.zip!font.ttf",
                false
            )
            .is_empty()
        );

        let dir = std::env::temp_dir();
        let dir_str = dir.to_string_lossy().into_owned();
        assert!(actions_for_selection(&[dir_str.clone()], &dir_str, true).is_empty());
    }

    #[test]
    fn offers_font_actions_only_when_all_selected_items_are_fonts() {
        let single = actions_for_selection(&["C:\\Fonts\\a.ttf".into()], "C:\\Fonts\\a.ttf", false);
        assert!(single.iter().any(|item| item.id == "installFontUser" && item.count == 1));

        let multi = actions_for_selection(
            &["C:\\Fonts\\a.ttf".into(), "C:\\Fonts\\b.otf".into()],
            "C:\\Fonts\\a.ttf",
            false,
        );
        assert!(multi.iter().any(|item| item.id == "installFontUser" && item.count == 2));

        let mixed = actions_for_selection(
            &["C:\\Fonts\\a.ttf".into(), "C:\\Fonts\\readme.txt".into()],
            "C:\\Fonts\\a.ttf",
            false,
        );
        assert!(!mixed.iter().any(|item| item.id == "installFontUser"));
    }

    #[test]
    fn offers_expected_single_file_actions_for_current_platform() {
        let iso = actions_for_selection(&["C:\\disk.iso".into()], "C:\\disk.iso", false);
        if disk_mount_supported() {
            assert!(iso.iter().any(|item| item.id == "mountImage"));
        }

        let png = actions_for_selection(&["C:\\pic.png".into()], "C:\\pic.png", false);
        if wallpaper_supported() {
            assert!(png.iter().any(|item| item.id == "setWallpaper"));
        }

        #[cfg(windows)]
        {
            let msix = actions_for_selection(&["C:\\app.msix".into()], "C:\\app.msix", false);
            assert!(msix.iter().any(|item| item.id == "installPackage"));

            let msi = actions_for_selection(&["C:\\setup.msi".into()], "C:\\setup.msi", false);
            assert!(msi.iter().any(|item| item.id == "installPackage"));
            assert!(msi.iter().any(|item| item.id == "uninstallMsi"));

            let exe = actions_for_selection(&["C:\\tool.exe".into()], "C:\\tool.exe", false);
            assert!(exe.iter().any(|item| item.id == "runAsAdmin"));

            let ps1 = actions_for_selection(&["C:\\build.ps1".into()], "C:\\build.ps1", false);
            assert!(ps1.iter().any(|item| item.id == "runScript"));
            assert!(ps1.iter().any(|item| item.id == "runAsAdmin"));

            let lnk = actions_for_selection(&["C:\\app.lnk".into()], "C:\\app.lnk", false);
            assert!(lnk.iter().any(|item| item.id == "openTargetLocation"));

            // Real `.url` file pointing to a local file triggers `openTargetLocation` and resolves cleanly.
            let temp = tempfile::tempdir().expect("tempdir");
            let target = temp.path().join("target.txt");
            std::fs::write(&target, b"hello").expect("write target");
            let url_file = temp.path().join("shortcut.url");
            let file_url = url::Url::from_file_path(&target).expect("file url");
            std::fs::write(&url_file, format!("[InternetShortcut]\r\nURL={file_url}\r\n"))
                .expect("write url shortcut");
            let url_str = url_file.to_string_lossy().into_owned();
            let url_actions = actions_for_selection(&[url_str.clone()], &url_str, false);
            assert!(url_actions.iter().any(|item| item.id == "openTargetLocation"));

            let resolved = resolve_target_location(&url_str).expect("resolve target");
            assert_eq!(resolved.kind, "openTarget");
            assert!(resolved.focus.contains("target.txt"));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn installs_supported_linux_fonts_and_rejects_other_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let src_dir = temp.path().join("src");
        let fonts_dir = temp.path().join("fonts");
        std::fs::create_dir_all(&src_dir).expect("src dir");

        let mut sources = Vec::new();
        for name in ["a.ttf", "b.otf", "c.ttc", "d.woff2"] {
            let p = src_dir.join(name);
            std::fs::write(&p, b"font-bytes").expect("write font");
            sources.push(p.to_string_lossy().into_owned());
        }
        install_fonts_into_dir(&sources, &fonts_dir, false).expect("install fonts");
        for name in ["a.ttf", "b.otf", "c.ttc", "d.woff2"] {
            assert_eq!(
                std::fs::read(fonts_dir.join(name)).expect("copied font"),
                b"font-bytes"
            );
        }

        let bad = src_dir.join("notes.txt");
        std::fs::write(&bad, b"nope").expect("write bad");
        let err = install_fonts_into_dir(
            &[bad.to_string_lossy().into_owned()],
            &fonts_dir,
            false,
        )
        .expect_err("non-font must be rejected");
        assert!(matches!(err, FileSystemError::InvalidInput(_)));
    }
}
