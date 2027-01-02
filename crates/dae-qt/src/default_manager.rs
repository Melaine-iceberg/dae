//! Registers and inspects dae as the operating system's default file manager
//! (the handler for folders / `inode/directory`).
//!
//! Each platform uses its native association mechanism:
//! - **macOS**: LaunchServices `LSSetDefaultRoleHandlerForContentType` for
//!   `public.folder`. The bundle has to advertise the folder document type
//!   (see `packaging/qt/Info.plist`); LaunchServices exposes no unset.
//! - **Linux**: a generated `.desktop` entry registered through `xdg-mime`.
//! - **Windows**: HKCU ProgID, `Directory\OpenWithProgids`, and default
//!   `dae` shell verbs under `HKCU\Software\Classes\Directory\shell` and
//!   `HKCU\Software\Classes\Drive\shell` (mirroring OneCommander / Double
//!   Commander). `Folder` and `DelegateExecute` are intentionally left
//!   untouched so virtual namespaces (Control Panel, Recycle Bin) stay intact
//!   and security software does not flag UAC-bypass heuristics.
//!
//! This is the Qt shell's port of `src-tauri/src/default_manager.rs`; both
//! shells use the same registry keys and desktop-entry id, so switching shells
//! does not leave two competing registrations.

use dae_core::FileSystemError;
use std::path::PathBuf;

/// Snapshot of the OS default-file-manager state for the settings UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefaultManagerStatus {
    /// Whether this platform exposes any default-handler mechanism at all.
    pub supported: bool,
    /// The OS currently routes folder opens to dae.
    pub is_default: bool,
    /// dae is registered as a candidate but not yet the confirmed default.
    pub is_registered: bool,
    /// Stable code for a required manual step, translated for the panel.
    pub detail: Option<String>,
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl DefaultManagerStatus {
    fn unsupported() -> Self {
        Self {
            supported: false,
            is_default: false,
            is_registered: false,
            detail: None,
        }
    }
}

/// Queries the live OS state.
pub(crate) fn status() -> Result<DefaultManagerStatus, FileSystemError> {
    platform::status()
}

/// Registers dae as the folder handler and returns the new state.
pub(crate) fn set() -> Result<DefaultManagerStatus, FileSystemError> {
    platform::set()
}

/// Removes dae's registration where the platform allows it.
pub(crate) fn unset() -> Result<DefaultManagerStatus, FileSystemError> {
    platform::unset()
}

/// Repairs a folder-handler registration left behind by an earlier build.
///
/// The Windows registration stores an absolute command, and a packaged install
/// gets a new directory on every update, so the command is what goes stale.
/// The Linux entry can go stale the same way, and an older build wrote its
/// `Exec=` quoted even for a plain path — which `xdg-open`'s parser treats as a
/// command name with quotes in it. `claim()` calls this once per launch:
/// an existing registration is rewritten to the current launch path and the
/// current quoting rules; a missing one is left missing. Nothing is registered
/// here — turning the handler on stays a settings action.
pub(crate) fn refresh() {
    #[cfg(windows)]
    windows_impl::refresh();
    #[cfg(target_os = "linux")]
    linux::refresh();
}

/// The executable name the package manifest exposes as an app execution alias.
#[cfg(any(windows, test))]
const PACKAGE_ALIAS: &str = "dae.exe";

/// `%LOCALAPPDATA%\Microsoft\WindowsApps\<alias>`: the one path that follows an
/// installed package across versions.
#[cfg(any(windows, test))]
fn alias_path(local_appdata: &std::path::Path) -> PathBuf {
    local_appdata
        .join("Microsoft")
        .join("WindowsApps")
        .join(PACKAGE_ALIAS)
}

/// The executable path inside a `"…" "%1"` launch command.
///
/// The first quoted token is the program: `launch_command` always writes it
/// that way, and a path may contain spaces. `None` means the value was not
/// written by this module.
#[cfg(any(windows, test))]
fn registered_executable(command: &str) -> Option<&str> {
    let rest = command.strip_prefix('"')?;
    let end = rest.find('"')?;
    let executable = &rest[..end];
    (!executable.is_empty()).then_some(executable)
}

/// The path a handler command embeds.
///
/// A packaged install lives under `…\WindowsApps\<name>_<version>_<arch>__…`,
/// which the next update renames, so `current_exe()` would go stale there. The
/// manifest's execution alias resolves to whichever version is installed; when
/// it is missing (the alias switched off in Settings, or a test build that is
/// not packaged) fall back to the running executable rather than guessing.
///
/// The jump list embeds the same path in its rows, for the same reason.
#[cfg(windows)]
pub(crate) fn launch_path() -> Result<PathBuf, FileSystemError> {
    if dae_core::package::is_packaged() {
        let alias =
            std::env::var_os("LOCALAPPDATA").map(|local| alias_path(std::path::Path::new(&local)));
        match alias {
            Some(path) if path.exists() => return Ok(path),
            _ => log::warn!(
                target: "dae::default_manager",
                "the package execution alias is missing; registering the versioned executable path"
            ),
        }
    }
    current_exe()
}

/// Resolves the running executable, used to build handler launch commands.
fn current_exe() -> Result<PathBuf, FileSystemError> {
    if let Some(appimage) = dae_core::package::appimage_path() {
        return Ok(appimage);
    }
    std::env::current_exe()
        .map_err(|error| FileSystemError::Internal(format!("default_manager.set_failed: {error}")))
}

mod platform {
    use super::{DefaultManagerStatus, FileSystemError};

    pub fn status() -> Result<DefaultManagerStatus, FileSystemError> {
        #[cfg(target_os = "macos")]
        return super::macos::status();
        #[cfg(target_os = "linux")]
        return super::linux::status();
        #[cfg(windows)]
        return super::windows_impl::status();
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            Ok(DefaultManagerStatus::unsupported())
        }
    }

    pub fn set() -> Result<DefaultManagerStatus, FileSystemError> {
        #[cfg(target_os = "macos")]
        return super::macos::set();
        #[cfg(target_os = "linux")]
        return super::linux::set();
        #[cfg(windows)]
        return super::windows_impl::set();
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            Ok(DefaultManagerStatus::unsupported())
        }
    }

    pub fn unset() -> Result<DefaultManagerStatus, FileSystemError> {
        #[cfg(target_os = "macos")]
        return super::macos::unset();
        #[cfg(target_os = "linux")]
        return super::linux::unset();
        #[cfg(windows)]
        return super::windows_impl::unset();
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            Ok(DefaultManagerStatus::unsupported())
        }
    }
}

/// Linux desktop-entry text. Kept free of OS calls so its shape is testable on
/// every host.
#[cfg(any(target_os = "linux", test))]
mod desktop {
    pub(super) const DESKTOP_ID: &str = "dae-folder.desktop";
    pub(super) const INSTALLED_DESKTOP_ID: &str = "dae.desktop";
    pub(super) const MIME: &str = "inode/directory";

    pub(super) fn contents(exe: &str, icon: &str) -> String {
        // `NoDisplay=true` keeps the folder-handler registration from adding a
        // duplicate `dae` entry to the application launcher beside `dae.desktop`.
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=dae\n\
             Comment=Aesthetic file manager\n\
             Exec={} %U\n\
             Icon={icon}\n\
             Terminal=false\n\
             NoDisplay=true\n\
             Categories=FileManager;Utility;Core;\n\
             MimeType={MIME};\n\
             StartupNotify=true\n",
            exec_program(exe)
        )
    }

    /// The executable as `Exec=` spells it.
    ///
    /// The Desktop Entry spec accepts a quoted path even without spaces, but
    /// `xdg-open`'s shell parser takes the first word literally: quotes become
    /// part of the command name, `command -v` fails, and the handler is
    /// silently skipped in favour of a browser fallback. Keep the common path
    /// unquoted so that parser can launch dae; quote only when the path really
    /// needs it.
    pub(super) fn exec_program(exe: &str) -> String {
        let needs_quotes = exe
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`' | '%'));
        if !needs_quotes {
            return exe.to_owned();
        }
        let escaped = exe
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`")
            .replace('%', "%%");
        format!("\"{escaped}\"")
    }

    /// Whether GLib would still consider the desktop entry runnable.
    ///
    /// GLib drops an entry whose `TryExec` (when present) or `Exec` program
    /// cannot be found. A portable registration stores an absolute path, so a
    /// rebuilt or deleted binary silently stops being the default even though
    /// `mimeapps.list` still names the entry. Reading the same two keys here
    /// keeps the settings page from reporting that stale state as "default".
    pub(super) fn entry_is_usable(path: &std::path::Path) -> bool {
        std::fs::read_to_string(path).is_ok_and(|contents| contents_are_usable(&contents))
    }

    fn contents_are_usable(contents: &str) -> bool {
        let mut in_entry = false;
        let mut exec = None;
        let mut try_exec = None;
        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if !in_entry {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "Exec" => exec = Some(value.trim()),
                "TryExec" => try_exec = Some(value.trim()),
                _ => {}
            }
        }

        if let Some(try_exec) = try_exec
            && !parse_exec_program(try_exec).is_some_and(|program| program_exists(&program))
        {
            return false;
        }
        // `Exec=` doubles a literal percent (`%%`) because `%` starts a field
        // code; `TryExec=` does not. Undo the escape before checking the path.
        exec.and_then(parse_exec_program)
            .map(|program| program.replace("%%", "%"))
            .is_some_and(|program| program_exists(&program))
    }

    /// The first token of an `Exec=` value, unquoted and unescaped.
    ///
    /// Only the program matters for the existence check; field codes and
    /// arguments are irrelevant. The Desktop Entry spec quotes a program whose
    /// path contains spaces, which is the one form `dae` writes.
    fn parse_exec_program(exec: &str) -> Option<String> {
        let exec = exec.trim_start();
        if let Some(rest) = exec.strip_prefix('"') {
            let mut program = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => return Some(program),
                    '\\' => match chars.next()? {
                        '\\' => program.push('\\'),
                        '"' => program.push('"'),
                        '$' => program.push('$'),
                        '`' => program.push('`'),
                        other => {
                            program.push('\\');
                            program.push(other);
                        }
                    },
                    _ => program.push(c),
                }
            }
            return None;
        }
        exec.split_whitespace()
            .next()
            .filter(|program| !program.is_empty())
            .map(str::to_owned)
    }

    fn program_exists(program: &str) -> bool {
        if program.is_empty() {
            return false;
        }
        let path = std::path::Path::new(program);
        if path.is_absolute() || program.contains('/') || program.contains('\\') {
            return is_executable(path);
        }
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths)
                .any(|directory| is_executable(&directory.join(program)))
        })
    }

    fn is_executable(path: &std::path::Path) -> bool {
        let Ok(metadata) = std::fs::metadata(path) else {
            return false;
        };
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    /// Removes `inode/directory=dae-folder.desktop` and
    /// `inode/directory=dae.desktop` entries, so other folders' defaults in
    /// `mimeapps.list` survive an unset.
    pub(super) fn strip_mimeapps_entry(existing: &str) -> String {
        let legacy = format!("{MIME}={DESKTOP_ID}");
        let installed = format!("{MIME}={INSTALLED_DESKTOP_ID}");
        let filtered: Vec<&str> = existing
            .lines()
            .filter(|line| {
                let trimmed = line.trim();
                trimmed != legacy && trimmed != installed
            })
            .collect();
        filtered.join("\n") + "\n"
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{DefaultManagerStatus, FileSystemError};
    use core_foundation::base::TCFType;
    use core_foundation::string::{CFString, CFStringRef};

    const ROLES_ALL: u32 = 0xFFFF_FFFF;
    const NO_ERR: i32 = 0;
    const FOLDER_UTI: &str = "public.folder";

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSSetDefaultRoleHandlerForContentType(
            in_content_type: CFStringRef,
            in_role: u32,
            in_handler_bundle_id: CFStringRef,
        ) -> i32;
        fn LSCopyDefaultRoleHandlerForContentType(
            in_content_type: CFStringRef,
            in_role: u32,
        ) -> CFStringRef;
    }

    fn bundle_id() -> &'static str {
        dae_core::paths::APP_IDENTIFIER
    }

    pub fn status() -> Result<DefaultManagerStatus, FileSystemError> {
        let content_type = CFString::new(FOLDER_UTI);
        // SAFETY: the content type outlives the call; a non-null result is a
        // create-rule reference that `wrap_under_create_rule` takes ownership
        // of.
        let handler = unsafe {
            LSCopyDefaultRoleHandlerForContentType(content_type.as_concrete_TypeRef(), ROLES_ALL)
        };
        let current = if handler.is_null() {
            None
        } else {
            Some(unsafe { CFString::wrap_under_create_rule(handler) }.to_string())
        };
        let is_default = current.as_deref() == Some(bundle_id());
        Ok(DefaultManagerStatus {
            supported: true,
            is_default,
            is_registered: is_default,
            detail: None,
        })
    }

    pub fn set() -> Result<DefaultManagerStatus, FileSystemError> {
        let content_type = CFString::new(FOLDER_UTI);
        let handler = CFString::new(bundle_id());
        // SAFETY: both Core Foundation strings outlive the call.
        let status_code = unsafe {
            LSSetDefaultRoleHandlerForContentType(
                content_type.as_concrete_TypeRef(),
                ROLES_ALL,
                handler.as_concrete_TypeRef(),
            )
        };
        if status_code != NO_ERR {
            return Err(FileSystemError::Internal(
                "default_manager.set_failed".to_string(),
            ));
        }
        // Recent macOS versions may silently decline, so re-query instead of
        // assuming the call took effect.
        status()
    }

    pub fn unset() -> Result<DefaultManagerStatus, FileSystemError> {
        let mut current = status()?;
        current.detail = Some("default_manager.cannot_unset_macos".to_string());
        Ok(current)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::desktop::{self, DESKTOP_ID, INSTALLED_DESKTOP_ID, MIME};
    use super::{DefaultManagerStatus, FileSystemError, current_exe};
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn applications_dir() -> PathBuf {
        if let Ok(data_home) = std::env::var("XDG_DATA_HOME")
            && !data_home.is_empty()
        {
            return PathBuf::from(data_home).join("applications");
        }
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join(".local/share/applications")
    }

    fn desktop_path() -> PathBuf {
        applications_dir().join(DESKTOP_ID)
    }

    fn mimeapps_path() -> PathBuf {
        if let Ok(config_home) = std::env::var("XDG_CONFIG_HOME")
            && !config_home.is_empty()
        {
            return PathBuf::from(config_home).join("mimeapps.list");
        }
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join(".config/mimeapps.list")
    }

    /// The handler `mimeapps.list` currently routes `inode/directory` to.
    ///
    /// Read in process: `xdg-mime query default` is a shell script that runs a
    /// second tool, and this answer decides whether a launch has to register
    /// anything at all.
    fn query_default() -> Option<String> {
        crate::linux_desktop::default_handler(MIME)
    }

    fn status_now() -> DefaultManagerStatus {
        if dae_core::package::is_flatpak() {
            return DefaultManagerStatus {
                supported: false,
                is_default: false,
                is_registered: false,
                detail: Some("default_manager.unsupported".to_owned()),
            };
        }
        let current = query_default();
        let installed = crate::linux_desktop::installed_entry();
        let installed_usable = installed
            .as_deref()
            .is_some_and(desktop::entry_is_usable);
        let is_default = match current.as_deref() {
            Some(DESKTOP_ID) => desktop::entry_is_usable(&desktop_path()),
            Some(INSTALLED_DESKTOP_ID) => installed_usable,
            _ => false,
        };
        let names_dae = current
            .as_deref()
            .is_some_and(|id| id == DESKTOP_ID || id == INSTALLED_DESKTOP_ID);
        DefaultManagerStatus {
            supported: true,
            is_default,
            is_registered: is_default || installed.is_some() || desktop_path().exists(),
            // The mime database still names dae, but the executable the entry
            // points at is gone. GLib drops such an entry, so reporting
            // "default" would be a lie; `set` rewrites the entry.
            detail: (!is_default && names_dae)
                .then(|| "default_manager.stale_handler".to_owned()),
        }
    }

    /// The packaged entry, if its `Exec`/`TryExec` still resolves. A portable
    /// build must not migrate to an entry whose daemon disappeared with an
    /// uninstall; it writes its own entry instead.
    fn installed_entry_usable() -> Option<PathBuf> {
        crate::linux_desktop::installed_entry()
            .filter(|entry| desktop::entry_is_usable(entry))
    }

    pub fn status() -> Result<DefaultManagerStatus, FileSystemError> {
        Ok(status_now())
    }

    /// Rewrites an entry an older build left with the old executable path or
    /// the always-quoted `Exec=` shape. Only an entry that already exists is
    /// touched; this never registers dae.
    pub fn refresh() {
        if dae_core::package::is_flatpak() {
            return;
        }
        let path = desktop_path();
        if installed_entry_usable().is_some() {
            // The packaged entry already declares `inode/directory`. If an old
            // portable folder entry is left behind, migrate the default and
            // remove the duplicate file. Do not remove it when the migration
            // failed: `mimeapps.list` would still name an entry that no longer
            // exists, and every GIO caller would fall back to another app.
            let migrated = if query_default().as_deref() == Some(DESKTOP_ID) {
                match Command::new("xdg-mime")
                    .args(["default", INSTALLED_DESKTOP_ID, MIME])
                    .status()
                {
                    Ok(status) if status.success() => true,
                    Ok(status) => {
                        log::warn!(
                            target: "dae::default_manager",
                            "could not migrate the default to {INSTALLED_DESKTOP_ID}: {status}"
                        );
                        false
                    }
                    Err(error) => {
                        log::warn!(
                            target: "dae::default_manager",
                            "could not run xdg-mime for {INSTALLED_DESKTOP_ID}: {error}"
                        );
                        false
                    }
                }
            } else {
                true
            };
            if migrated && path.exists() {
                let _ = fs::remove_file(&path);
                let _ = Command::new("update-desktop-database")
                    .arg(applications_dir())
                    .status();
            }
        } else if let Ok(existing) = fs::read_to_string(&path) {
            if let Ok(exe) = current_exe() {
                crate::linux_desktop::ensure_icons_installed();
                let icon = crate::linux_desktop::icon_value(&exe);
                let desired = desktop::contents(&exe.to_string_lossy(), &icon);
                if existing != desired {
                    match fs::write(&path, desired) {
                        Ok(()) => {
                            let _ = Command::new("update-desktop-database")
                                .arg(applications_dir())
                                .status();
                        }
                        Err(error) => log::warn!(
                            target: "dae::default_manager",
                            "could not repair {}: {error}",
                            path.display()
                        ),
                    }
                }
            }
        }

        // The MIME association and FileManager1 are independent surfaces: the
        // portal and most IDEs look at the bus name, not `inode/directory`.
        // Reconcile the activation file with the association after the repair
        // above so a build whose executable moved becomes the service again on
        // the next launch.
        if status_now().is_default {
            crate::file_chooser::acquire();
            match current_exe() {
                Ok(exe) => {
                    if let Err(error) = crate::file_manager1::install_activation(&exe) {
                        log::warn!(
                            target: "dae::default_manager",
                            "could not write the FileManager1 activation file: {error}"
                        );
                    }
                    if let Err(error) = crate::file_chooser::install(&exe) {
                        log::warn!(
                            target: "dae::default_manager",
                            "could not install the portal file chooser backend: {error}"
                        );
                    }
                }
                Err(error) => log::warn!(
                    target: "dae::default_manager",
                    "could not resolve the executable for FileManager1: {error}"
                ),
            }
            crate::file_manager1::acquire();
        } else {
            crate::file_manager1::remove_activation();
            crate::file_manager1::release();
            if let Err(error) = crate::file_chooser::uninstall() {
                log::warn!(
                    target: "dae::default_manager",
                    "could not remove the portal file chooser backend: {error}"
                );
            }
        }
    }

    pub fn set() -> Result<DefaultManagerStatus, FileSystemError> {
        if dae_core::package::is_flatpak() {
            return Err(FileSystemError::Unsupported(
                "default_manager.unsupported".to_owned(),
            ));
        }
        let dir = applications_dir();
        let target_id = if installed_entry_usable().is_some() {
            // System package already ships `/usr/share/applications/dae.desktop`
            // with `MimeType=inode/directory;`; don't create a duplicate file.
            let _ = fs::remove_file(desktop_path());
            INSTALLED_DESKTOP_ID
        } else {
            let exe = current_exe()?;
            crate::linux_desktop::ensure_icons_installed();
            let icon = crate::linux_desktop::icon_value(&exe);
            fs::create_dir_all(&dir).map_err(|error| {
                FileSystemError::Internal(format!("default_manager.set_failed: {error}"))
            })?;
            fs::write(
                desktop_path(),
                desktop::contents(&exe.to_string_lossy(), &icon),
            )
            .map_err(|error| {
                FileSystemError::Internal(format!("default_manager.set_failed: {error}"))
            })?;
            DESKTOP_ID
        };

        let registered = Command::new("xdg-mime")
            .args(["default", target_id, MIME])
            .status()
            .map_err(|error| {
                FileSystemError::Internal(format!("default_manager.set_failed: {error}"))
            })?;
        if !registered.success() {
            return Err(FileSystemError::Internal(
                "default_manager.set_failed".to_string(),
            ));
        }
        // Best-effort cache refresh; a missing tool is not a failed set.
        let _ = Command::new("update-desktop-database").arg(&dir).status();

        // The MIME association covers `xdg-open`/portals that fall back to it;
        // the activation file and the bus name cover `FileManager1` callers.
        // Neither is part of the set's success: a session without D-Bus still
        // has a working folder association.
        crate::file_chooser::acquire();
        if let Ok(exe) = current_exe() {
            if let Err(error) = crate::file_manager1::install_activation(&exe) {
                log::warn!(
                    target: "dae::default_manager",
                    "could not write the FileManager1 activation file: {error}"
                );
            }
            if let Err(error) = crate::file_chooser::install(&exe) {
                log::warn!(
                    target: "dae::default_manager",
                    "could not install the portal file chooser backend: {error}"
                );
            }
        }
        crate::file_manager1::acquire();
        Ok(status_now())
    }

    pub fn unset() -> Result<DefaultManagerStatus, FileSystemError> {
        if dae_core::package::is_flatpak() {
            return Err(FileSystemError::Unsupported(
                "default_manager.unsupported".to_owned(),
            ));
        }
        let _ = fs::remove_file(desktop_path());
        strip_mimeapps_entry();
        crate::file_manager1::remove_activation();
        crate::file_manager1::release();
        if let Err(error) = crate::file_chooser::uninstall() {
            log::warn!(
                target: "dae::default_manager",
                "could not remove the portal file chooser backend: {error}"
            );
        }
        let _ = Command::new("update-desktop-database")
            .arg(applications_dir())
            .status();
        Ok(status_now())
    }

    fn strip_mimeapps_entry() {
        let path = mimeapps_path();
        let Ok(existing) = fs::read_to_string(&path) else {
            return;
        };
        let _ = fs::write(&path, desktop::strip_mimeapps_entry(&existing));
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::{DefaultManagerStatus, FileSystemError, launch_path};
    use std::path::Path;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    use windows::core::PCWSTR;

    const PROGID: &str = "dae.folder";
    const VERB: &str = "dae";
    const CLASSES_DIR: &str = r"Software\Classes\Directory";
    const CLASSES_DRIVE: &str = r"Software\Classes\Drive";
    const WINDOWS_DEFAULT_NOTE: &str = "default_manager.windows_default_note";
    const WINDOWS_MSIX_DEFAULT_NOTE: &str = "default_manager.windows_msix_default_note";
    const WINDOWS_MSIX_UNINSTALL_NOTE: &str = "default_manager.windows_msix_uninstall_note";

    /// Appends `\.` to `%1` so a drive root like `C:\` expands to `"C:\\."`
    /// instead of `"C:\"` (where `\"` would escape the closing quote under
    /// Windows command-line parsing). `activation::resolve_directory` strips
    /// the trailing dot segment on receipt.
    fn launch_command(exe: &Path) -> String {
        format!("\"{}\" \"%1\\.\"", exe.to_string_lossy())
    }

    fn icon_value_for(exe: &Path, dark: bool) -> String {
        format!(
            "\"{}\",{}",
            exe.to_string_lossy(),
            crate::windows_desktop::icon_index(dark)
        )
    }

    #[cfg(test)]
    fn icon_value(exe: &Path) -> String {
        icon_value_for(exe, false)
    }

    /// Encodes a Rust string as a null-terminated UTF-16 vector for PCWSTR.
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Encodes a Rust string as null-terminated UTF-16 little-endian bytes,
    /// the on-disk layout of a REG_SZ value.
    fn wide_bytes(value: &str) -> Vec<u8> {
        wide(value)
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }

    /// Creates (or opens) `subkey` under HKCU and returns its handle. The
    /// caller must close it with [`close_key`].
    fn create_key(subkey: &str) -> Result<HKEY, FileSystemError> {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        // SAFETY: `path` outlives the call and is null-terminated; `handle` is
        // a valid out-pointer.
        let created = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut handle,
                None,
            )
        };
        if created.is_err() {
            return Err(FileSystemError::Internal(format!(
                "default_manager.set_failed: {}",
                created.0
            )));
        }
        Ok(handle)
    }

    fn close_key(handle: HKEY) {
        // SAFETY: `handle` came from create/open and is closed exactly once.
        unsafe {
            let _ = RegCloseKey(handle);
        }
    }

    /// Sets a REG_SZ value, or a value-name-only REG_NONE marker when `data` is
    /// empty (how OpenWithProgids entries are recorded).
    fn set_value(handle: HKEY, name: &str, data: &str) -> Result<(), FileSystemError> {
        let name_w = wide(name);
        let value_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        // SAFETY: `name_w` outlives the call; `data_bytes` is valid for the
        // REG_SZ branch.
        let result = if data.is_empty() {
            unsafe { RegSetValueExW(handle, value_name, Some(0), REG_NONE, None) }
        } else {
            let data_bytes = wide_bytes(data);
            unsafe { RegSetValueExW(handle, value_name, Some(0), REG_SZ, Some(&data_bytes)) }
        };
        if result.is_err() {
            return Err(FileSystemError::Internal(format!(
                "default_manager.set_failed: {}",
                result.0
            )));
        }
        Ok(())
    }

    /// Creates `subkey` and sets its `(Default)` value in one step.
    fn write_default(subkey: &str, data: &str) -> Result<(), FileSystemError> {
        let handle = create_key(subkey)?;
        let result = set_value(handle, "", data);
        close_key(handle);
        result
    }

    /// Reads a string value; `name` empty reads the `(Default)` value.
    fn read_string(subkey: &str, name: &str) -> Option<String> {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        // SAFETY: `path` is null-terminated and outlives the call; `handle` is
        // a valid out-pointer.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                Some(0),
                KEY_READ,
                &mut handle,
            )
        };
        if opened.is_err() {
            return None;
        }
        let name_w = wide(name);
        let value_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        let mut size: u32 = 0;
        let mut kind = REG_SZ;
        // SAFETY: `name_w` outlives the call; `kind`/`size` are valid
        // out-pointers; `lpdata` is null on the size probe.
        let probe = unsafe {
            RegQueryValueExW(
                handle,
                value_name,
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            )
        };
        if probe.is_err() || size == 0 {
            close_key(handle);
            return None;
        }
        let mut buffer: Vec<u8> = vec![0; size as usize];
        // SAFETY: `buffer` has `size` bytes for the out-write; the other
        // pointers are as above.
        let read = unsafe {
            RegQueryValueExW(
                handle,
                value_name,
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            )
        };
        close_key(handle);
        if read.is_err() {
            return None;
        }
        buffer.truncate(size as usize);
        // REG_SZ is UTF-16LE; strip one trailing null terminator if present.
        let mut units: Vec<u16> = buffer
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        Some(String::from_utf16_lossy(&units))
    }

    fn value_exists(subkey: &str, name: &str) -> bool {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        // SAFETY: `path` is null-terminated and outlives the call; `handle` is
        // a valid out-pointer.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                Some(0),
                KEY_READ,
                &mut handle,
            )
        };
        if opened.is_err() {
            return false;
        }
        let name_w = wide(name);
        let value_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        let mut size: u32 = 0;
        // SAFETY: `name_w` outlives the call; only the size is probed.
        let probe =
            unsafe { RegQueryValueExW(handle, value_name, None, None, None, Some(&mut size)) };
        close_key(handle);
        probe.is_ok()
    }

    fn delete_tree(subkey: &str) {
        let path = wide(subkey);
        // SAFETY: `path` is null-terminated and outlives the call.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()));
        }
    }

    fn delete_value(subkey: &str, name: &str) {
        let path = wide(subkey);
        let mut handle = HKEY::default();
        // SAFETY: `path` is null-terminated and outlives the call; `handle` is
        // a valid out-pointer.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                Some(0),
                KEY_WRITE,
                &mut handle,
            )
        };
        if opened.is_err() {
            return;
        }
        let name_w = wide(name);
        let value_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        // SAFETY: `name_w` is null-terminated and outlives the call.
        unsafe {
            let _ = RegDeleteValueW(handle, value_name);
        }
        close_key(handle);
    }

    fn notify_shell() {
        // SAFETY: SHChangeNotify with an association-changed event takes no
        // item pointers (both null) and returns nothing.
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
    }

    fn class_is_default(class_key: &str) -> bool {
        let shell_key = format!(r"{class_key}\shell");
        if read_string(&shell_key, "").as_deref() != Some(VERB) {
            return false;
        }
        let command_key = format!(r"{class_key}\shell\{VERB}\command");
        read_string(&command_key, "").is_some_and(|cmd| !cmd.is_empty())
    }

    pub fn status() -> Result<DefaultManagerStatus, FileSystemError> {
        let dir_default = class_is_default(CLASSES_DIR);
        let drive_default = class_is_default(CLASSES_DRIVE);
        let is_default = dir_default && drive_default;
        let is_registered = is_default
            || dir_default
            || drive_default
            || value_exists(&format!(r"{CLASSES_DIR}\shell\{VERB}\command"), "")
            || value_exists(&format!(r"{CLASSES_DRIVE}\shell\{VERB}\command"), "")
            || value_exists(&format!(r"{CLASSES_DIR}\OpenWithProgids"), PROGID);
        let packaged = dae_core::package::is_packaged();
        let detail = if is_default {
            Some(
                if packaged {
                    WINDOWS_MSIX_DEFAULT_NOTE
                } else {
                    WINDOWS_DEFAULT_NOTE
                }
                .to_string(),
            )
        } else if is_registered {
            Some("default_manager.stale_handler".to_string())
        } else if packaged {
            Some(WINDOWS_MSIX_UNINSTALL_NOTE.to_string())
        } else {
            None
        };
        Ok(DefaultManagerStatus {
            supported: true,
            is_default,
            is_registered,
            detail,
        })
    }

    fn register_class_default(class_key: &str, launch: &str) -> Result<(), FileSystemError> {
        write_default(&format!(r"{class_key}\shell\{VERB}"), "Open with dae")?;
        write_default(&format!(r"{class_key}\shell\{VERB}\command"), launch)?;
        // Set our custom verb as the default action for this container class
        // without touching `shell\open` or `Folder`/`DelegateExecute`.
        write_default(&format!(r"{class_key}\shell"), VERB)?;
        Ok(())
    }

    fn clear_class_default(class_key: &str) {
        let shell_key = format!(r"{class_key}\shell");
        if read_string(&shell_key, "").as_deref() == Some(VERB) {
            delete_value(&shell_key, "");
        }
        delete_tree(&format!(r"{class_key}\shell\{VERB}"));
    }

    pub fn set() -> Result<DefaultManagerStatus, FileSystemError> {
        let exe = launch_path()?;
        let launch = launch_command(&exe);
        let icon = icon_value_for(&exe, crate::windows_desktop::is_dark());

        write_default(&format!(r"Software\Classes\{PROGID}"), "dae")?;
        write_default(&format!(r"Software\Classes\{PROGID}\DefaultIcon"), &icon)?;
        write_default(
            &format!(r"Software\Classes\{PROGID}\shell\open\command"),
            &launch,
        )?;

        // Keep Explorer's "Open with" entry alongside the default verb.
        let open_with = format!(r"{CLASSES_DIR}\OpenWithProgids");
        let handle = create_key(&open_with)?;
        let marker = set_value(handle, PROGID, "");
        close_key(handle);
        marker?;

        register_class_default(CLASSES_DIR, &launch)?;
        register_class_default(CLASSES_DRIVE, &launch)?;

        notify_shell();
        status()
    }

    pub fn unset() -> Result<DefaultManagerStatus, FileSystemError> {
        delete_tree(&format!(r"Software\Classes\{PROGID}"));
        delete_value(&format!(r"{CLASSES_DIR}\OpenWithProgids"), PROGID);
        clear_class_default(CLASSES_DIR);
        clear_class_default(CLASSES_DRIVE);
        notify_shell();
        status()
    }

    /// Rewrites a registration that points at a path which no longer exists.
    ///
    /// The interesting case is an upgrade: the package's previous version
    /// directory is deleted, so the command inside `dae.folder` becomes a path
    /// to nothing. A registration whose executable still resolves is left
    /// alone — that is somebody's working setup, and a development build
    /// launched beside it must not take the association over.
    pub fn refresh() {
        let command_key = format!(r"Software\Classes\{PROGID}\shell\open\command");
        let Some(existing) = read_string(&command_key, "") else {
            // Nothing registered: the user never turned the handler on.
            return;
        };
        let stale = match super::registered_executable(&existing) {
            Some(target) if Path::new(target).exists() => return,
            Some(target) => Some(target.to_string()),
            // A command this program did not write is repaired rather than
            // parsed; there is no filename to check.
            None => None,
        };
        let Ok(exe) = launch_path() else {
            return;
        };
        match stale {
            Some(target) => log::info!(
                target: "dae::default_manager",
                "the registered folder handler is gone ({target}); re-pointing it at {}",
                exe.display()
            ),
            None => log::info!(
                target: "dae::default_manager",
                "re-pointing an unreadable folder handler at {}",
                exe.display()
            ),
        }
        if let Err(error) = set() {
            log::warn!(
                target: "dae::default_manager",
                "could not re-point the folder handler: {error}"
            );
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{icon_value, launch_command};
        use std::path::Path;

        #[test]
        fn commands_quote_an_executable_with_spaces() {
            let exe = Path::new(r"C:\Program Files\dae\dae.exe");
            assert_eq!(
                launch_command(exe),
                "\"C:\\Program Files\\dae\\dae.exe\" \"%1\\.\""
            );
            assert_eq!(icon_value(exe), "\"C:\\Program Files\\dae\\dae.exe\",0");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::alias_path;
    use super::desktop;
    use std::path::Path;

    /// The alias is `%LOCALAPPDATA%\Microsoft\WindowsApps\dae.exe` — not the
    /// versioned package directory, which is what makes the registration
    /// survive an upgrade.
    ///
    /// Compared by path component rather than by string. `alias_path` builds
    /// the path with `join`, so the separator follows the host (`\` on Windows,
    /// `/` elsewhere) while this test compiles and runs on all three platforms.
    #[test]
    fn the_package_alias_lives_under_local_app_data() {
        let path = alias_path(Path::new(r"C:\Users\me\AppData\Local"));
        let mut parts: Vec<String> = path
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        let tail = parts.split_off(parts.len() - 3);
        assert_eq!(tail.join("/"), "Microsoft/WindowsApps/dae.exe");
        // An upgrade renames the versioned directory, so nothing in this path
        // may look like one.
        assert!(
            !path
                .iter()
                .any(|part| part.to_string_lossy().starts_with("dae_")),
            "{path:?}"
        );
    }

    /// `refresh` decides what to repair from this parse, so a command with
    /// spaces in the path must yield the whole path and nothing else.
    #[test]
    fn a_launch_command_names_the_executable() {
        assert_eq!(
            super::registered_executable(r#""C:\Program Files\dae\dae.exe" "%1""#),
            Some(r"C:\Program Files\dae\dae.exe")
        );
        // Written by something else: not this module's shape.
        assert_eq!(super::registered_executable("%1"), None);
        assert_eq!(super::registered_executable(r#""""#), None);
    }

    #[test]
    fn desktop_entry_advertises_the_folder_mime_type() {
        let contents = desktop::contents("/opt/dae/dae", "/opt/dae/dae.png");
        assert!(contents.contains("Exec=/opt/dae/dae %U"));
        assert!(contents.contains("Icon=/opt/dae/dae.png"));
        assert!(contents.contains("NoDisplay=true"));
        assert!(contents.contains("MimeType=inode/directory;"));
        // A path with a space still has to be quoted for the desktop parser.
        let spaced = desktop::contents("/opt/my apps/dae", "dae");
        assert!(spaced.contains("Exec=\"/opt/my apps/dae\" %U"));
    }

    #[test]
    fn unset_removes_only_the_dae_folder_entry() {
        let existing = "[Default Applications]\n\
                        inode/directory=dae-folder.desktop\n\
                        inode/directory=dae.desktop\n\
                        image/png=viewer.desktop\n";
        let stripped = desktop::strip_mimeapps_entry(existing);
        assert!(!stripped.contains("inode/directory=dae-folder.desktop"));
        assert!(!stripped.contains("inode/directory=dae.desktop"));
        assert!(stripped.contains("image/png=viewer.desktop"));
    }

    /// A portable registration stores an absolute path. A build that moved or
    /// was deleted is exactly the state where `xdg-mime` still answers dae
    /// while GLib drops the entry and picks another handler.
    #[test]
    fn a_desktop_entry_with_a_missing_program_is_not_usable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let entry = dir.path().join("dae-folder.desktop");
        let exe = std::env::current_exe().expect("test executable");
        let exec = desktop::exec_program(&exe.to_string_lossy());

        std::fs::write(
            &entry,
            format!("[Desktop Entry]\nExec={exec} %f\nMimeType=inode/directory;\n"),
        )
        .expect("write usable entry");
        assert!(desktop::entry_is_usable(&entry));

        std::fs::write(
            &entry,
            format!(
                "[Desktop Entry]\nExec={} %f\nMimeType=inode/directory;\n",
                exe.with_extension("missing").display()
            ),
        )
        .expect("write stale entry");
        assert!(!desktop::entry_is_usable(&entry));
    }

    /// `TryExec` is the other key GLib checks before it considers an entry.
    #[test]
    fn a_missing_try_exec_makes_the_entry_unusable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let entry = dir.path().join("dae.desktop");
        let exe = std::env::current_exe().expect("test executable");
        let exec = desktop::exec_program(&exe.to_string_lossy());

        std::fs::write(
            &entry,
            format!(
                "[Desktop Entry]\nTryExec={}\nExec={exec} %f\n",
                exe.with_extension("missing").display()
            ),
        )
        .expect("write entry");
        assert!(!desktop::entry_is_usable(&entry));
    }

    /// A literal `%` is doubled by the desktop-entry writer; the usability
    /// check has to undo that before it looks for the program.
    #[test]
    fn a_percent_in_the_executable_path_round_trips() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = dir.path().join("dae%test");
        std::fs::copy(std::env::current_exe().expect("test executable"), &exe)
            .expect("copy executable");
        let exec = desktop::exec_program(&exe.to_string_lossy());
        assert!(exec.contains("%%"));

        let entry = dir.path().join("dae-folder.desktop");
        std::fs::write(&entry, format!("[Desktop Entry]\nExec={exec} %f\n"))
            .expect("write entry");
        assert!(desktop::entry_is_usable(&entry));
    }
}
