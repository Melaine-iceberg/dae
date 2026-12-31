//! Drive tools: eject, mount, unmount, and the system entry points for format
//! and cleanup.
//!
//! The rule from `docs/files-parity.md` §5.7 is that dae never formats a
//! volume itself. Formatting is a destructive, privileged, per-file-system
//! operation; the platform already ships a dialog for it, and three `mkfs`
//! wrappers would be three chances to get it wrong. This module therefore
//! exposes two kinds of function:
//!
//! * **Actions we perform** — eject, unmount, mount — through the platform's
//!   own tooling (`IOCTL_STORAGE_EJECT_MEDIA`, the UDisks2 D-Bus interface,
//!   `diskutil`).
//! * **System entry points** — the format dialog and Storage Sense — where the
//!   only work is starting the right program.
//!
//! Every function returns the concrete failure rather than a silent no-op:
//! the menu hides what a platform cannot do, and what it can do but failed at
//! has to explain itself.
//!
//! The public functions stay one definition each; the platform bodies are
//! `*_native` items compiled on exactly one target, so an unsupported action
//! still exists as a callable that returns [`FileSystemError::Unsupported`].

use std::process::Command;

use crate::error::FileSystemError;

/// What the drive menu may offer for the running platform. The menu hides the
/// rest instead of showing a row that cannot work here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveCapabilities {
    pub eject: bool,
    pub unmount: bool,
    pub mount: bool,
    pub format: bool,
    pub cleanup: bool,
    /// A read-only encryption status (`BitLocker`, FileVault, LUKS).
    pub encryption: bool,
    /// Whether locked encrypted containers can be unlocked and locked.
    pub unlock_encrypted: bool,
    /// Whether a previous-versions entry exists to open.
    pub previous_versions: bool,
}

pub fn capabilities() -> DriveCapabilities {
    if cfg!(windows) {
        DriveCapabilities {
            eject: true,
            // Windows mounts and unmounts volumes itself; there is no
            // user-facing unmount step to add.
            unmount: false,
            mount: false,
            format: true,
            cleanup: true,
            encryption: true,
            unlock_encrypted: false,
            previous_versions: true,
        }
    } else if cfg!(target_os = "macos") {
        DriveCapabilities {
            eject: true,
            unmount: true,
            mount: true,
            format: true,
            cleanup: false,
            encryption: true,
            unlock_encrypted: false,
            previous_versions: true,
        }
    } else {
        DriveCapabilities {
            eject: true,
            unmount: true,
            mount: true,
            // GUI disk managers vary by desktop environment.
            format: format_tool().is_some(),
            cleanup: false,
            encryption: true,
            unlock_encrypted: true,
            previous_versions: super::mount_info::any_snapper_support(),
        }
    }
}

/// Unmounts and then ejects a removable volume.
pub fn eject(mount_point: &str) -> Result<(), FileSystemError> {
    eject_native(mount_point)
}

/// Unmounts without ejecting the medium.
pub fn unmount(mount_point: &str) -> Result<(), FileSystemError> {
    unmount_native(mount_point)
}

/// Mounts a volume that is present but not mounted, taking either its device
/// node (`/dev/sda1`) or its existing mount point, and returns the mount point
/// the volume is reachable at.
pub fn mount(target: &str) -> Result<String, FileSystemError> {
    mount_native(target)
}

/// Unlocks an encrypted volume (`device`) with `passphrase` and returns the
/// mount point when a filesystem is mounted automatically, or an empty string
/// when the unlocked container does not directly expose a filesystem (e.g. an
/// LVM PV).
pub fn unlock(device: &str, passphrase: &str) -> Result<String, FileSystemError> {
    unlock_native(device, passphrase)
}

/// Unmounts all filesystems backed by the encrypted container behind
/// `mount_point` and locks the container.
pub fn lock(mount_point: &str) -> Result<(), FileSystemError> {
    lock_native(mount_point)
}

/// Starts the platform's own format dialog. The drive letter is only
/// meaningful on Windows; the Unix entry points are not tied to a volume.
pub fn open_format_tool(mount_point: &str) -> Result<(), FileSystemError> {
    format_native(mount_point)
}

/// Opens the platform's cleanup/storage settings, where cleanup tools live.
/// Only Windows has a URL for it.
pub fn open_cleanup_tool() -> Result<(), FileSystemError> {
    cleanup_native()
}

/// A read-only sentence about disk encryption for `mount_point`, so the drive
/// menu can show it without offering to change it. Errors carry the tool's own
/// message: "manage-bde is not running as administrator" is more useful than
/// "unknown".
pub fn encryption_status(mount_point: &str) -> Result<String, FileSystemError> {
    encryption_native(mount_point)
}

/// Whether `mount_point` supports opening previous versions.
pub fn has_previous_versions(mount_point: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        true
    } else if cfg!(target_os = "linux") {
        super::mount_info::has_snapper_support(std::path::Path::new(mount_point))
    } else {
        false
    }
}

/// Opens the platform's previous-versions UI. On Linux this succeeds when the
/// mount has Snapper support so the shell can open its filesystem/snapshots tab.
pub fn open_previous_versions(mount_point: &str) -> Result<(), FileSystemError> {
    previous_versions_native(mount_point)
}

// ---------------------------------------------------------------- helpers

fn tool_error(tool: &str, error: FileSystemError) -> FileSystemError {
    match error {
        FileSystemError::Internal(message) | FileSystemError::InvalidInput(message) => {
            FileSystemError::Internal(format!("{tool} failed: {message}"))
        }
        other => other,
    }
}

/// Runs a system tool and returns its stdout. A missing program and a non-zero
/// exit are both errors with the tool's own text attached.
fn run(program: &str, args: &[&str]) -> Result<String, FileSystemError> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| FileSystemError::Internal(format!("{program}: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(FileSystemError::Internal(if detail.is_empty() {
            format!("{program} exited with {}", output.status)
        } else {
            detail
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `PATH` lookup, used only to decide which tool to call. Windows reaches the
/// format dialog through the `windows` crate instead of a tool, so the helper
/// is only exercised by the tests there.
#[cfg_attr(windows, allow(dead_code))]
fn which(program: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
}

fn unsupported(what: &str) -> FileSystemError {
    FileSystemError::Unsupported(format!("{what} is not supported on this platform"))
}

// ------------------------------------------------------------- Windows

#[cfg(windows)]
fn eject_native(mount_point: &str) -> Result<(), FileSystemError> {
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_STORAGE_EJECT_MEDIA,
    };
    use windows::core::HSTRING;

    let drive = mount_point.trim_end_matches(['\\', '/']);
    if !is_drive_letter(drive) {
        return Err(FileSystemError::InvalidInput(
            "Not a drive letter".to_owned(),
        ));
    }
    // `\\.\D:` addresses the volume rather than a directory on it.
    let path = HSTRING::from(format!("\\\\.\\{drive}"));
    let handle = unsafe {
        CreateFileW(
            &path,
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(|error| FileSystemError::Internal(format!("Could not open {drive}: {error}")))?;

    let ioctl = |code: u32| unsafe { DeviceIoControl(handle, code, None, 0, None, 0, None, None) };

    // Lock and dismount are best-effort: a failure here is usually "already
    // locked by another process", and the eject ioctl reports that better.
    let _ = ioctl(FSCTL_LOCK_VOLUME);
    let _ = ioctl(FSCTL_DISMOUNT_VOLUME);
    let result = ioctl(IOCTL_STORAGE_EJECT_MEDIA);
    unsafe {
        let _ = CloseHandle(handle);
    }
    result.map_err(|error| FileSystemError::Internal(format!("Could not eject {drive}: {error}")))
}

#[cfg(windows)]
fn unmount_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Unmounting"))
}

#[cfg(windows)]
fn mount_native(_target: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Mounting"))
}

#[cfg(windows)]
fn unlock_native(_device: &str, _passphrase: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Unlocking encrypted volumes"))
}

#[cfg(windows)]
fn lock_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Locking encrypted volumes"))
}

#[cfg(windows)]
fn format_native(mount_point: &str) -> Result<(), FileSystemError> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        SHFMT_CANCEL, SHFMT_ERROR, SHFMT_ID_DEFAULT, SHFMT_NOFORMAT, SHFMT_OPT_NONE, SHFormatDrive,
    };

    let drive = mount_point.trim_end_matches(['\\', '/']);
    if !is_drive_letter(drive) {
        return Err(FileSystemError::InvalidInput(
            "Not a drive letter".to_owned(),
        ));
    }
    let letter = drive.chars().next().unwrap_or('C');
    // SHFormatDrive's `drive` argument is 0 for A:, 1 for B:, … and it shows
    // the shell's own dialog, so the destructive part stays the user's click.
    let result = unsafe {
        SHFormatDrive(
            HWND(std::ptr::null_mut()),
            u32::from(letter.to_ascii_uppercase()) - u32::from('A'),
            SHFMT_ID_DEFAULT,
            SHFMT_OPT_NONE,
        )
    };
    if result == u32::MAX
        || result == SHFMT_ERROR.0
        || result == SHFMT_CANCEL.0
        || result == SHFMT_NOFORMAT.0
    {
        return Err(FileSystemError::Internal(
            "The format dialog reported an error".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn cleanup_native() -> Result<(), FileSystemError> {
    open_windows_uri("ms-settings:storagesense")
}

#[cfg(windows)]
fn encryption_native(mount_point: &str) -> Result<String, FileSystemError> {
    let drive = mount_point.trim_end_matches(['\\', '/']).to_owned();
    if !is_drive_letter(&drive) {
        return Err(FileSystemError::InvalidInput(
            "Not a drive letter".to_owned(),
        ));
    }
    // `-summary` is not a manage-bde switch on Windows 11 24H2; the plain
    // `-status` output carries the same lines summarize_bde keeps.
    run("manage-bde", &["-status", &drive])
        .map(|output| summarize_bde(&output))
        .map_err(|error| tool_error("manage-bde", error))
}

#[cfg(windows)]
fn previous_versions_native(mount_point: &str) -> Result<(), FileSystemError> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};

    // The Previous Versions page is a tab of the shell's Properties sheet, and
    // the sheet is a shell COM object dispatched through the context handler:
    // both need an STA on the calling thread. Qt may not have initialized one
    // yet on the worker this runs on.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let verb = HSTRING::from("properties");
    let volume = HSTRING::from(mount_point);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(volume.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` is fully initialized, the strings outlive the call, and
    // the shell copies what it keeps.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|error| {
        FileSystemError::Internal(format!("Could not open the volume's properties: {error}"))
    })
}

#[cfg(windows)]
fn open_windows_uri(uri: &str) -> Result<(), FileSystemError> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::HSTRING;

    let result = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from(uri),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value above 32 on success.
    if result.0 as isize <= 32 {
        return Err(FileSystemError::Internal(format!("Could not open {uri}")));
    }
    Ok(())
}

/// Exactly `X:`: the form the volume path and `SHFormatDrive` both take.
#[cfg(windows)]
fn is_drive_letter(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

#[cfg(windows)]
fn summarize_bde(output: &str) -> String {
    // `manage-bde -status` prints "Conversion Status: Fully Decrypted" (or
    // "Fully Encrypted", "Encryption in Progress", …). Keep that line and the
    // protection status; the rest is dialogue about the volume.
    let mut lines = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Conversion Status")
            || trimmed.starts_with("Protection Status")
            || trimmed.starts_with("Percentage Encrypted")
        {
            lines.push(trimmed.to_owned());
        }
    }
    if lines.is_empty() {
        output.trim().to_owned()
    } else {
        lines.join("\n")
    }
}

// --------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
fn eject_native(mount_point: &str) -> Result<(), FileSystemError> {
    // Resolve before unmounting: the device is what the drive needs, and the
    // mount table loses the mount point the moment the unmount lands.
    let device = mount_device(mount_point);

    if super::udisks::available() {
        return super::udisks::safely_remove(mount_point, device.as_deref())
            .map_err(|error| FileSystemError::Internal(format!("udisks2 eject failed: {error}")));
    }

    let device = device.unwrap_or_else(|| mount_point.to_owned());
    unmount_native(mount_point)?;
    if which("eject").is_some() {
        return run("eject", &[&device])
            .map(|_| ())
            .map_err(|error| tool_error("eject", error));
    }
    Err(FileSystemError::Unsupported(
        "No eject mechanism is available (udisks2 or eject)".to_owned(),
    ))
}

#[cfg(target_os = "linux")]
fn is_gvfs_mount_path(mount_point: &str) -> bool {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    let gvfs_root = std::path::Path::new(&runtime_dir).join("gvfs");
    std::path::Path::new(mount_point).starts_with(&gvfs_root)
}

#[cfg(target_os = "linux")]
fn unmount_with_fusermount_or_umount(mount_point: &str) -> Result<(), FileSystemError> {
    if which("fusermount3").is_some() {
        return run("fusermount3", &["-u", mount_point])
            .map(|_| ())
            .map_err(|error| tool_error("fusermount3", error));
    }
    if which("fusermount").is_some() {
        return run("fusermount", &["-u", mount_point])
            .map(|_| ())
            .map_err(|error| tool_error("fusermount", error));
    }
    run("umount", &[mount_point])
        .map(|_| ())
        .map_err(|error| tool_error("umount", error))
}

#[cfg(target_os = "linux")]
fn mount_fs_type(mount_point: &str) -> Option<String> {
    let target = mount_point.trim_end_matches('/');
    let wanted = if target.is_empty() { "/" } else { target };
    super::mounts::table().ok()?.into_iter().rev().find_map(|m| {
        let current = m.mount_point.to_string_lossy();
        let current = current.trim_end_matches('/');
        let current = if current.is_empty() { "/" } else { current };
        (current == wanted).then_some(m.file_system)
    })
}

#[cfg(target_os = "linux")]
fn unmount_native(mount_point: &str) -> Result<(), FileSystemError> {
    if is_gvfs_mount_path(mount_point) {
        if which("gio").is_some() {
            return run("gio", &["mount", "-u", mount_point])
                .map(|_| ())
                .map_err(|error| tool_error("gio mount", error));
        }
        return unmount_with_fusermount_or_umount(mount_point);
    }

    if super::udisks::available() {
        // udisks performs the privileged unmount, flushes the filesystem and
        // updates its own object database; `udisksctl unmount` was the same
        // call through a child process.
        match super::udisks::unmount(mount_point) {
            Ok(()) => return Ok(()),
            // Network and user-space FUSE mounts (NFS, CIFS, sshfs, etc.) are
            // not managed by UDisks2; only fall back when UDisks2 does not
            // own the volume so real errors like busy/unauthorized surface.
            Err(error) if error.starts_with("udisks2 does not know a volume mounted at ") => {}
            Err(error) => {
                return Err(FileSystemError::Internal(format!(
                    "udisks2 unmount failed: {error}"
                )));
            }
        }
    }

    if mount_fs_type(mount_point)
        .is_some_and(|fs| fs.to_ascii_lowercase().starts_with("fuse"))
    {
        return unmount_with_fusermount_or_umount(mount_point);
    }
    run("umount", &[mount_point])
        .map(|_| ())
        .map_err(|error| tool_error("umount", error))
}

#[cfg(target_os = "linux")]
fn unlock_native(device: &str, passphrase: &str) -> Result<String, FileSystemError> {
    if !super::udisks::available() {
        return Err(FileSystemError::Unsupported(
            "udisks2 is not available, so the encrypted volume cannot be unlocked".to_owned(),
        ));
    }
    super::udisks::unlock(device, passphrase)
        .map_err(|error| FileSystemError::Internal(format!("udisks2 unlock failed: {error}")))
}

#[cfg(target_os = "linux")]
fn lock_native(mount_point: &str) -> Result<(), FileSystemError> {
    if !super::udisks::available() {
        return Err(FileSystemError::Unsupported(
            "udisks2 is not available, so the encrypted volume cannot be locked".to_owned(),
        ));
    }
    let device = mount_device(mount_point);
    super::udisks::unmount_and_lock(mount_point, device.as_deref())
        .map_err(|error| FileSystemError::Internal(format!("udisks2 lock failed: {error}")))
}

#[cfg(target_os = "linux")]
fn mount_native(target: &str) -> Result<String, FileSystemError> {
    // An unmounted volume row carries its device node; a mount point comes
    // from the fstab-style callers and is resolved back to the device.
    let device = if target.starts_with("/dev/") {
        target.to_owned()
    } else {
        mount_device(target).unwrap_or_else(|| target.to_owned())
    };

    if super::udisks::available() {
        // The reply is the mount point UDisks chose (`/run/media/<user>/<label>`),
        // so the old `Mounted … at …` stdout parse is gone with the process.
        return super::udisks::mount(&device)
            .map_err(|error| FileSystemError::Internal(format!("udisks2 mount failed: {error}")));
    }

    if target.starts_with("/dev/") {
        return Err(FileSystemError::Unsupported(
            "udisks2 is not available, so the volume cannot be mounted without root".to_owned(),
        ));
    }
    run("mount", &[target]).map_err(|error| tool_error("mount", error))?;
    Ok(target.to_owned())
}

#[cfg(target_os = "linux")]
fn format_tool() -> Option<&'static str> {
    ["gnome-disks", "partitionmanager", "gparted"]
        .into_iter()
        .find(|tool| which(tool).is_some())
}

#[cfg(not(target_os = "linux"))]
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn format_tool() -> Option<&'static str> {
    None
}

#[cfg(target_os = "linux")]
fn format_native(_mount_point: &str) -> Result<(), FileSystemError> {
    let Some(program) = format_tool() else {
        return Err(FileSystemError::Unsupported(
            "No disk utility is installed (gnome-disks, partitionmanager, or gparted)".to_owned(),
        ));
    };
    let mut child = Command::new(program)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| FileSystemError::Internal(format!("{program}: {error}")))?;
    // Reap on a detached thread so closing the disk manager does not leave a
    // zombie while dae remains open, and without blocking the caller until exit.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(target_os = "linux")]
fn cleanup_native() -> Result<(), FileSystemError> {
    Err(unsupported("Storage cleanup"))
}

#[cfg(target_os = "linux")]
pub(crate) fn block_device_and_slaves(
    class_block: &std::path::Path,
    start_name: &str,
) -> Vec<String> {
    use std::collections::{HashSet, VecDeque};

    const MAX_DEPTH: usize = 16;
    const MAX_NODES: usize = 64;

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut result = Vec::new();

    if start_name.is_empty() {
        return result;
    }
    visited.insert(start_name.to_owned());
    queue.push_back((start_name.to_owned(), 0usize));

    while let Some((name, depth)) = queue.pop_front() {
        result.push(name.clone());
        if result.len() >= MAX_NODES || depth >= MAX_DEPTH {
            continue;
        }
        let slaves_dir = class_block.join(&name).join("slaves");
        let Ok(entries) = std::fs::read_dir(slaves_dir) else {
            continue;
        };
        let mut slaves: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|slave| !slave.is_empty())
            .collect();
        slaves.sort();
        for slave in slaves {
            if result.len() + queue.len() >= MAX_NODES {
                break;
            }
            if visited.insert(slave.clone()) {
                queue.push_back((slave, depth + 1));
            }
        }
    }

    result
}

#[cfg(target_os = "linux")]
fn classify_dm_uuid(uuid: &str) -> Option<&'static str> {
    let uuid = uuid.trim();
    if uuid.starts_with("CRYPT-LUKS2-") {
        Some("LUKS2")
    } else if uuid.starts_with("CRYPT-LUKS1-") {
        Some("LUKS1")
    } else if uuid.starts_with("CRYPT-PLAIN-") {
        Some("dm-crypt")
    } else if uuid.starts_with("CRYPT-BITLK-") {
        Some("BitLocker")
    } else if uuid.starts_with("CRYPT-TCRYPT-") {
        Some("VeraCrypt / TrueCrypt")
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn encryption_status_in_sysfs(class_block: &std::path::Path, device_name: &str) -> String {
    for node in block_device_and_slaves(class_block, device_name) {
        let Ok(uuid) = std::fs::read_to_string(class_block.join(node).join("dm/uuid")) else {
            continue;
        };
        if let Some(kind) = classify_dm_uuid(&uuid) {
            return kind.to_owned();
        }
    }
    "Not encrypted".to_owned()
}

#[cfg(target_os = "linux")]
fn encryption_native(mount_point: &str) -> Result<String, FileSystemError> {
    let device = mount_device(mount_point).unwrap_or_else(|| mount_point.to_owned());
    // A btrfs subvolume source is spelled `/dev/mapper/name[/@]`; sysfs is
    // keyed by the block device without the mount-option suffix.
    let device = device
        .split_once('[')
        .map_or(device.as_str(), |(path, _)| path);
    let name = std::fs::canonicalize(device)
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .or_else(|| {
            std::path::Path::new(device)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
    let Some(name) = name else {
        return Ok("Unknown encryption status".to_owned());
    };
    Ok(encryption_status_in_sysfs(
        std::path::Path::new("/sys/class/block"),
        &name,
    ))
}

#[cfg(all(target_os = "linux", test))]
fn encryption_from_dm_uuid(uuid: &str) -> String {
    classify_dm_uuid(uuid)
        .unwrap_or("Not encrypted")
        .to_owned()
}

#[cfg(target_os = "linux")]
fn previous_versions_native(mount_point: &str) -> Result<(), FileSystemError> {
    if super::mount_info::has_snapper_support(std::path::Path::new(mount_point)) {
        Ok(())
    } else {
        Err(FileSystemError::Unsupported(
            "No Snapper snapshots or configuration found for this volume".to_owned(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn mount_device(mount_point: &str) -> Option<String> {
    super::mounts::device_for_mount_point(mount_point)
}

// --------------------------------------------------------------- macOS

#[cfg(target_os = "macos")]
fn eject_native(mount_point: &str) -> Result<(), FileSystemError> {
    run("diskutil", &["eject", mount_point])
        .map(|_| ())
        .map_err(|error| tool_error("diskutil eject", error))
}

#[cfg(target_os = "macos")]
fn unmount_native(mount_point: &str) -> Result<(), FileSystemError> {
    run("diskutil", &["unmount", mount_point])
        .map(|_| ())
        .map_err(|error| tool_error("diskutil unmount", error))
}

#[cfg(target_os = "macos")]
fn mount_native(target: &str) -> Result<String, FileSystemError> {
    let device = if target.starts_with("/dev/") {
        target.to_owned()
    } else {
        mount_device(target).unwrap_or_else(|| target.to_owned())
    };
    run("diskutil", &["mount", &device])
        .map(|_| target.to_owned())
        .map_err(|error| tool_error("diskutil mount", error))
}

#[cfg(target_os = "macos")]
fn unlock_native(_device: &str, _passphrase: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Unlocking encrypted volumes"))
}

#[cfg(target_os = "macos")]
fn lock_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Locking encrypted volumes"))
}

#[cfg(target_os = "macos")]
fn format_native(_mount_point: &str) -> Result<(), FileSystemError> {
    run("open", &["-a", "Disk Utility"])
        .map(|_| ())
        .map_err(|error| tool_error("Disk Utility", error))
}

#[cfg(target_os = "macos")]
fn cleanup_native() -> Result<(), FileSystemError> {
    Err(unsupported("Storage cleanup"))
}

#[cfg(target_os = "macos")]
fn encryption_native(_mount_point: &str) -> Result<String, FileSystemError> {
    run("/usr/bin/fdesetup", &["status"])
        .map(|output| output.trim().to_owned())
        .map_err(|error| tool_error("fdesetup", error))
}

#[cfg(target_os = "macos")]
fn previous_versions_native(_mount_point: &str) -> Result<(), FileSystemError> {
    run("open", &["-a", "Time Machine"])
        .map(|_| ())
        .map_err(|error| tool_error("Time Machine", error))
}

#[cfg(target_os = "macos")]
fn mount_device(mount_point: &str) -> Option<String> {
    // `df -P` prints the device, size, used, available, capacity and mount
    // point on one line per file system.
    let output = run("/bin/df", &["-P", mount_point]).ok()?;
    output
        .lines()
        .nth(1)?
        .split_whitespace()
        .next()
        .map(|device| device.to_owned())
}

// ------------------------------------------------- every other platform

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn eject_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Eject"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn unmount_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Unmount"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn mount_native(_target: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Mount"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn unlock_native(_device: &str, _passphrase: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Unlocking encrypted volumes"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn lock_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Locking encrypted volumes"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn format_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Formatting"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn cleanup_native() -> Result<(), FileSystemError> {
    Err(unsupported("Storage cleanup"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn encryption_native(_mount_point: &str) -> Result<String, FileSystemError> {
    Err(unsupported("Disk encryption status"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn previous_versions_native(_mount_point: &str) -> Result<(), FileSystemError> {
    Err(unsupported("Previous versions"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capability_table_matches_the_platform() {
        let capabilities = capabilities();
        assert!(capabilities.eject);
        if cfg!(windows) {
            // Windows does not expose unmount/mount as user actions.
            assert!(!capabilities.unmount && !capabilities.mount);
            assert!(capabilities.format && capabilities.cleanup);
        }
        if cfg!(target_os = "linux") {
            assert!(!capabilities.cleanup);
            assert_eq!(
                capabilities.previous_versions,
                crate::fs::mount_info::any_snapper_support()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_non_drive_path_is_rejected_before_starting_a_process() {
        let error = eject("C:/Users").expect_err("not a volume");
        assert!(matches!(error, FileSystemError::InvalidInput(_)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn classifies_dm_crypt_status_without_privileges() {
        assert_eq!(
            encryption_from_dm_uuid("CRYPT-LUKS2-abc-luks-root\n"),
            "LUKS2"
        );
        assert_eq!(
            encryption_from_dm_uuid("CRYPT-LUKS1-abc-luks-root"),
            "LUKS1"
        );
        assert_eq!(encryption_from_dm_uuid("CRYPT-PLAIN-abc-root"), "dm-crypt");
        assert_eq!(encryption_from_dm_uuid("CRYPT-BITLK-abc-win"), "BitLocker");
        assert_eq!(
            encryption_from_dm_uuid("CRYPT-TCRYPT-abc-vc"),
            "VeraCrypt / TrueCrypt"
        );
        assert_eq!(encryption_from_dm_uuid("LVM-abc-vg-root"), "Not encrypted");
        assert_eq!(encryption_from_dm_uuid(""), "Not encrypted");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_encryption_across_stacked_dm_slaves_and_handles_cycles() {
        let root = tempfile::tempdir().unwrap();
        let class_block = root.path().join("class/block");

        // Single-layer LUKS2
        std::fs::create_dir_all(class_block.join("dm-10/dm")).unwrap();
        std::fs::write(class_block.join("dm-10/dm/uuid"), "CRYPT-LUKS2-single\n").unwrap();
        assert_eq!(encryption_status_in_sysfs(&class_block, "dm-10"), "LUKS2");

        // LVM-on-LUKS: dm-1 (LVM) -> dm-0 (CRYPT-LUKS2) -> nvme0n1p2
        std::fs::create_dir_all(class_block.join("dm-1/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-1/slaves")).unwrap();
        std::fs::write(class_block.join("dm-1/dm/uuid"), "LVM-vg-root\n").unwrap();
        std::fs::create_dir_all(class_block.join("dm-0/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-0/slaves")).unwrap();
        std::fs::write(class_block.join("dm-0/dm/uuid"), "CRYPT-LUKS2-base\n").unwrap();
        std::fs::create_dir_all(class_block.join("nvme0n1p2")).unwrap();
        std::os::unix::fs::symlink(class_block.join("dm-0"), class_block.join("dm-1/slaves/dm-0"))
            .unwrap();
        std::os::unix::fs::symlink(
            class_block.join("nvme0n1p2"),
            class_block.join("dm-0/slaves/nvme0n1p2"),
        )
        .unwrap();
        assert_eq!(encryption_status_in_sysfs(&class_block, "dm-1"), "LUKS2");

        // Multi-hop DM stacking: dm-5 (LVM) -> dm-4 (LVM) -> dm-3 (BITLK)
        std::fs::create_dir_all(class_block.join("dm-5/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-5/slaves")).unwrap();
        std::fs::write(class_block.join("dm-5/dm/uuid"), "LVM-top\n").unwrap();
        std::fs::create_dir_all(class_block.join("dm-4/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-4/slaves")).unwrap();
        std::fs::write(class_block.join("dm-4/dm/uuid"), "LVM-mid\n").unwrap();
        std::fs::create_dir_all(class_block.join("dm-3/dm")).unwrap();
        std::fs::write(class_block.join("dm-3/dm/uuid"), "CRYPT-BITLK-leaf\n").unwrap();
        std::os::unix::fs::symlink(class_block.join("dm-4"), class_block.join("dm-5/slaves/dm-4"))
            .unwrap();
        std::os::unix::fs::symlink(class_block.join("dm-3"), class_block.join("dm-4/slaves/dm-3"))
            .unwrap();
        assert_eq!(
            encryption_status_in_sysfs(&class_block, "dm-5"),
            "BitLocker"
        );

        // Cycle safety: dm-20 <-> dm-21 with no encryption
        std::fs::create_dir_all(class_block.join("dm-20/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-20/slaves")).unwrap();
        std::fs::write(class_block.join("dm-20/dm/uuid"), "LVM-a\n").unwrap();
        std::fs::create_dir_all(class_block.join("dm-21/dm")).unwrap();
        std::fs::create_dir_all(class_block.join("dm-21/slaves")).unwrap();
        std::fs::write(class_block.join("dm-21/dm/uuid"), "LVM-b\n").unwrap();
        std::os::unix::fs::symlink(
            class_block.join("dm-21"),
            class_block.join("dm-20/slaves/dm-21"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            class_block.join("dm-20"),
            class_block.join("dm-21/slaves/dm-20"),
        )
        .unwrap();
        let visited = block_device_and_slaves(&class_block, "dm-20");
        assert_eq!(visited, vec!["dm-20", "dm-21"]);
        assert_eq!(
            encryption_status_in_sysfs(&class_block, "dm-20"),
            "Not encrypted"
        );

        // Ordinary unencrypted device
        std::fs::create_dir_all(class_block.join("sda1")).unwrap();
        assert_eq!(
            encryption_status_in_sysfs(&class_block, "sda1"),
            "Not encrypted"
        );
    }

    #[test]
    fn tools_that_exist_are_found_by_which() {
        let program = if cfg!(windows) { "cmd.exe" } else { "sh" };
        assert!(which(program).is_some(), "{program} should be on PATH");
        assert!(which("dae-definitely-not-a-tool").is_none());
    }
}
