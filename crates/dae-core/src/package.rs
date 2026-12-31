//! Whether this process was started from an installed app package, Flatpak,
//! or AppImage.
//!
//! Windows MSIX changes two behaviours, and both of them are file-system facts
//! rather than preferences:
//!
//! * An installed package lives under `C:\Program Files\WindowsApps\<name>_
//!   <version>_<arch>__<publisher>`, which is read-only and gets a **new
//!   directory name on every update**. The portable updater in
//!   [`crate::update`] swaps files beside the executable, so packaged builds
//!   instead verify a signed `.msix` update and hand it to Windows
//!   `PackageManager` via [`crate::update`] rather than mutating the install
//!   tree directly.
//! * `dae://` is declared by the package manifest, which registers it for the
//!   application rather than for one executable path. Writing the per-user
//!   `HKCU\Software\Classes\dae` command on top of that would pin the scheme to
//!   the version directory that happens to be running, and the next update
//!   would leave a stale path behind.
//!
//! Nothing else changes: a packaged process still reads and writes
//! `%LOCALAPPDATA%` through the same [`crate::paths`] helpers, because
//! full-trust MSIX apps are not redirected.

/// True when the current process belongs to an installed Windows app package.
///
/// The check is a probe, not a path test: `GetCurrentPackageFullName` answers
/// for the running process, so a portable copy that happens to sit inside a
/// package's directory would still report `false`.
#[cfg(windows)]
pub fn is_packaged() -> bool {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;

    // A zero-length buffer with no pointer is the documented size probe: the
    // call writes the required length and reports `ERROR_INSUFFICIENT_BUFFER`
    // when the process has an identity, and `APPMODEL_ERROR_NO_PACKAGE`
    // (15700) when it does not. Only the former counts — any other failure
    // leaves us saying "not packaged", which keeps the portable path (the one
    // that works everywhere) in charge.
    let mut length = 0u32;
    // SAFETY: the out-pointer is a live local; a null buffer with a zero length
    // means the call must not write through it, which is what the API documents
    // for this probe.
    let status = unsafe { GetCurrentPackageFullName(&mut length, None) };
    status == ERROR_INSUFFICIENT_BUFFER
}

#[cfg(not(windows))]
pub fn is_packaged() -> bool {
    false
}

/// True when the current process is running inside a Flatpak sandbox.
///
/// Checks `FLATPAK_ID` and `/.flatpak-info`; both are set by bubblewrap/flatpak
/// for sandboxed desktop apps.
#[cfg(target_os = "linux")]
pub fn is_flatpak() -> bool {
    let flatpak_id = std::env::var("FLATPAK_ID").ok();
    is_flatpak_with(
        flatpak_id.as_deref(),
        std::path::Path::new("/.flatpak-info").exists(),
    )
}

#[cfg(not(target_os = "linux"))]
pub fn is_flatpak() -> bool {
    false
}

#[cfg(any(target_os = "linux", test))]
fn is_flatpak_with(flatpak_id: Option<&str>, flatpak_info_exists: bool) -> bool {
    flatpak_id.is_some_and(|id| !id.trim().is_empty()) || flatpak_info_exists
}

/// Returns the outer AppImage file path when running from an AppImage mount.
///
/// The AppImage runtime sets `APPIMAGE` to the absolute path of the `.AppImage`
/// file while `current_exe()` points at the ephemeral `/tmp/.mount_*` path.
#[cfg(target_os = "linux")]
pub fn appimage_path() -> Option<std::path::PathBuf> {
    let value = std::env::var("APPIMAGE").ok();
    appimage_path_from(value.as_deref())
}

#[cfg(not(target_os = "linux"))]
pub fn appimage_path() -> Option<std::path::PathBuf> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn appimage_path_from(value: Option<&str>) -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from(value?.trim());
    (!path.as_os_str().is_empty() && path.is_absolute()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatpak_detection_checks_env_and_marker() {
        assert!(!is_flatpak_with(None, false));
        assert!(!is_flatpak_with(Some(""), false));
        assert!(!is_flatpak_with(Some("   "), false));
        assert!(is_flatpak_with(Some("org.dae.filemanager"), false));
        assert!(is_flatpak_with(None, true));
    }

    #[test]
    fn appimage_path_requires_non_empty_absolute_path() {
        assert_eq!(appimage_path_from(None), None);
        assert_eq!(appimage_path_from(Some("")), None);
        assert_eq!(appimage_path_from(Some("   ")), None);
        assert_eq!(appimage_path_from(Some("relative/dae.AppImage")), None);
        assert_eq!(
            appimage_path_from(Some("/opt/dae-0.6.0-x86_64.AppImage")),
            Some(std::path::PathBuf::from("/opt/dae-0.6.0-x86_64.AppImage"))
        );
    }

    /// The test binary is never deployed inside a package, so this both covers
    /// the call and pins the "portable by default" answer the updater relies on
    /// during `cargo test`.
    #[cfg(windows)]
    #[test]
    fn a_test_binary_is_not_packaged() {
        assert!(!is_packaged());
    }
}
