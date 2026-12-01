use super::error::FileSystemError;
use super::types::path_to_string;
use crate::fs::atomic::write_atomic;
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use sysinfo::Disks;

const FAVORITES_FILE_NAME: &str = "sidebar-favorites.json";
const HIDDEN_PLACES_FILE_NAME: &str = "sidebar-hidden-places.json";

/// Well-known directories that are always offered in the sidebar's places section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemPlace {
    pub kind: PlaceKind,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Favorite {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskVolume {
    pub mount_point: String,
    pub name: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub is_removable: bool,
    /// The block-device node (`/dev/nvme0n1p3`). Empty where the platform
    /// names volumes rather than devices.
    pub device: String,
    /// `false` for a device that is present but not mounted: `mount_point` is
    /// empty and the sidebar offers to mount it.
    pub is_mounted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDistro {
    pub name: String,
    pub path: String,
}

/// The sidebar's well-known directories, resolved once per call.
///
/// Tauri's shell asked `tauri::Manager::path`; that resolver is `dirs` plus a
/// bundle-directory layer, and only the first half is needed here. Both shells
/// therefore produce the same seven entries on the same machine, which matters
/// because the list is also what `recent-items.json` is keyed against.
pub fn system_places() -> Vec<SystemPlace> {
    let candidates = [
        (PlaceKind::Home, dirs::home_dir()),
        (PlaceKind::Desktop, dirs::desktop_dir()),
        (PlaceKind::Documents, dirs::document_dir()),
        (PlaceKind::Downloads, dirs::download_dir()),
        (PlaceKind::Pictures, dirs::picture_dir()),
        (PlaceKind::Music, dirs::audio_dir()),
        (PlaceKind::Videos, dirs::video_dir()),
    ];

    collect_system_places(candidates)
}

/// Filters unresolvable directories out. Kept separate so the filtering rule
/// can be tested without depending on the machine's home directory.
fn collect_system_places(candidates: [(PlaceKind, Option<PathBuf>); 7]) -> Vec<SystemPlace> {
    candidates
        .into_iter()
        .filter_map(|(kind, resolved)| {
            resolved.map(|path| SystemPlace {
                kind,
                path: path_to_string(&path),
            })
        })
        .collect()
}

/// Root paths of the mounted local volumes, in the order the sidebar shows
/// them. "Search all volumes" walks these; a remote backend is never included,
/// because name search has no remote implementation.
///
/// Linux answers from the mount table alone. It used to go through
/// [`list_disks_sync`], which also asks UDisks2 for every unmounted device and
/// resolves udev labels — work that cannot change the set of *mounted* roots.
/// Only block-device-backed mounts count (`/dev/…` `fs_spec`): the document
/// portal, gvfs and other FUSE mounts are not storage this shell searches.
/// The filesystem is the unit, so the several subvolume mounts of one btrfs
/// filesystem (`/`, `/home`, `/var/cache`, …) collapse to the shallowest one,
/// exactly as [`collapse_duplicate_mounts`] does for the sidebar list.
pub fn volume_roots() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let mut mounts: Vec<_> = super::mounts::table()
            .unwrap_or_default()
            .into_iter()
            .filter(|mount| {
                mount.device.starts_with("/dev/") && is_visible_file_system(&mount.file_system)
            })
            .collect();
        mounts.sort_by_key(|mount| mount.mount_point.components().count());

        let mut seen = std::collections::HashSet::with_capacity(mounts.len());
        mounts
            .into_iter()
            .filter(|mount| seen.insert(mount.device.clone()))
            .map(|mount| path_to_string(&mount.mount_point))
            .collect()
    }

    #[cfg(not(target_os = "linux"))]
    {
        list_disks_sync()
            .into_iter()
            .filter(|volume| volume.is_mounted && !volume.mount_point.is_empty())
            .map(|volume| volume.mount_point)
            .collect()
    }
}

/// The mounted filesystems as a comparable key.
///
/// The Linux mount watcher asks this after every `/proc/self/mountinfo` event:
/// it must change when something is mounted, unmounted or renamed, and must not
/// touch UDisks2, the udev label directory or `sysinfo` — the refresh the
/// watcher triggers does that work once. Device, mount point and filesystem
/// type are the fields a mount event moves.
#[cfg(target_os = "linux")]
pub fn mount_signature() -> Vec<(String, String, String)> {
    super::mounts::signature()
}

/// See `commands::list_disks` for the contract; this half is engine-free.
pub async fn list_disks() -> Result<Vec<DiskVolume>, FileSystemError> {
    tokio::task::spawn_blocking(list_disks_sync)
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))
}

/// See `commands::list_wsl_distros` for the contract; this half is engine-free.
pub async fn list_wsl_distros() -> Result<Vec<WslDistro>, FileSystemError> {
    tokio::task::spawn_blocking(list_wsl_distros_sync)
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))
}

/// See `commands::load_favorites` for the contract; this half is engine-free.
pub fn load_favorites() -> Result<Vec<Favorite>, FileSystemError> {
    if let Some(favorites) = super::prefetch::state().take_favorites() {
        return Ok(favorites);
    }
    let path = favorites_path()?;

    match fs::read_to_string(&path) {
        Ok(contents) => {
            let favorites: Vec<Favorite> = serde_json::from_str(&contents)
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
            Ok(favorites)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// See `commands::save_favorites` for the contract; this half is engine-free.
pub fn save_favorites(favorites: Vec<Favorite>) -> Result<(), FileSystemError> {
    let path = favorites_path()?;
    let favorites = dedupe_favorites(favorites);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let contents = serde_json::to_string_pretty(&favorites)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(&path, contents.as_bytes())
}

/// The system places the user has hidden from the sidebar.
///
/// The Tauri shell kept this list in the webview's localStorage; the Qt shell
/// has no localStorage, so it lives next to the favourites file where both
/// shells can read it. A missing file means nothing is hidden.
pub fn load_hidden_places() -> Result<Vec<PlaceKind>, FileSystemError> {
    let path = hidden_places_path()?;

    match fs::read_to_string(&path) {
        Ok(contents) => {
            let places: Vec<PlaceKind> = serde_json::from_str(&contents)
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
            Ok(places)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub fn save_hidden_places(places: Vec<PlaceKind>) -> Result<(), FileSystemError> {
    let path = hidden_places_path()?;
    let mut seen = std::collections::HashSet::new();
    let places: Vec<PlaceKind> = places
        .into_iter()
        .filter(|place| seen.insert(*place))
        .collect();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let contents = serde_json::to_string_pretty(&places)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(&path, contents.as_bytes())
}

/// The volumes the sidebar shows, synchronously. The overview's drive widget
/// and the sidebar both need this on a thread that already owns the work;
/// callers that cannot block use [`list_disks`].
///
/// Linux also lists block devices that are present but not mounted. `sysinfo`
/// reads `/proc/mounts`, so a Windows partition on a dual-boot machine and a
/// freshly inserted USB stick are invisible until something mounts them —
/// which is exactly the gap GNOME's file manager does not have, because it
/// asks the device database rather than the mount table. The extra rows carry
/// an empty `mount_point` and the sidebar mounts them on demand.
pub fn list_disks_sync() -> Vec<DiskVolume> {
    let mut volumes: Vec<DiskVolume> = Disks::new_with_refreshed_list()
        .iter()
        .filter(|disk| {
            let file_system = disk.file_system().to_string_lossy();
            disk.total_space() > 0 && is_visible_file_system(&file_system)
        })
        .map(|disk| DiskVolume {
            mount_point: path_to_string(disk.mount_point()),
            name: disk.name().to_string_lossy().into_owned(),
            file_system: disk.file_system().to_string_lossy().into_owned(),
            total_bytes: disk.total_space(),
            available_bytes: disk.available_space(),
            is_removable: disk.is_removable(),
            // Only Linux exposes the `fs_spec` device through `Disk::name()`;
            // the other platforms hand `sysinfo` a volume rather than a node.
            device: if cfg!(target_os = "linux") {
                disk.name().to_string_lossy().into_owned()
            } else {
                String::new()
            },
            is_mounted: true,
        })
        .collect();

    #[cfg(target_os = "linux")]
    collapse_duplicate_mounts(&mut volumes);

    // `sysinfo` compares whole-disk USB IDs with partition device names, so a
    // mounted `/dev/sda1` is reported as fixed. Sysfs exposes the removable flag
    // on the parent disk and is readable without privileges.
    #[cfg(target_os = "linux")]
    refresh_removable_from_sysfs(&mut volumes);

    // After collapsing, while `name` still identifies the device to look up.
    #[cfg(target_os = "linux")]
    replace_devices_with_labels(&mut volumes);

    #[cfg(target_os = "linux")]
    volumes.extend(unmounted_volumes());

    volumes.sort_by(|a, b| {
        is_system_volume(b)
            .cmp(&is_system_volume(a))
            .then_with(|| b.is_mounted.cmp(&a.is_mounted))
            .then_with(|| {
                a.mount_point
                    .to_lowercase()
                    .cmp(&b.mount_point.to_lowercase())
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    volumes
}

/// A comparable key for the volume set the sidebar shows.
///
/// The sidebar's macOS watcher asks this every couple of seconds, and the Linux
/// watcher after every mount-table event: it must change when a device is
/// mounted, unmounted, plugged in or renamed, but must stay put when free space
/// moves after an ordinary write. Mount point, display name, filesystem and
/// total size answer those questions without pulling in a platform event loop
/// just to compare two lists.
pub fn disk_signature() -> Vec<(String, String, String, u64)> {
    let mut signature: Vec<_> = list_disks_sync()
        .into_iter()
        .map(|volume| {
            (
                volume.mount_point,
                volume.name,
                volume.file_system,
                volume.total_bytes,
            )
        })
        .collect();
    signature.sort();
    signature
}

/// A block device that is present but not mounted.
///
/// The mount table only knows mounted filesystems, so a Windows partition on a
/// dual-boot machine and a freshly inserted USB stick are invisible until
/// something mounts them. UDisks2 — the daemon GNOME Files and every other
/// udisks-aware file manager asks — already holds that database: one
/// `GetManagedObjects` across the process-wide system-bus connection replaces
/// the `lsblk --json` fork and its JSON parse.
#[cfg(target_os = "linux")]
fn unmounted_volumes() -> Vec<DiskVolume> {
    let Some(blocks) = super::udisks::block_devices() else {
        // No system bus or no udisksd: the sidebar still lists what is
        // mounted. Logged at debug because a machine without the daemon would
        // otherwise repeat this line on every refresh.
        log::debug!(target: "dae::volumes", "udisks2 is unavailable; unmounted volumes are unknown");
        return Vec::new();
    };

    blocks.iter().filter_map(unmounted_volume).collect()
}

#[cfg(target_os = "linux")]
fn unmounted_volume(block: &super::udisks::BlockDevice) -> Option<DiskVolume> {
    // `IdUsage` is udisks' own classification: only "filesystem" means the
    // device carries user data. Swap, LUKS/LVM members and partition tables
    // are "other"/"crypto"/"raid" and have nothing a file manager can open.
    if block.id_usage != "filesystem" || !block.mount_points.is_empty() || block.hint_ignore {
        return None;
    }
    // Loop devices are squashfs images (snaps, AppImages) mounted elsewhere or
    // not at all; the kernel's own device list is not user storage.
    if block.device.starts_with("/dev/loop") {
        return None;
    }
    if !is_user_volume(&block.id_type, block.partition_type.as_deref()) {
        return None;
    }

    Some(DiskVolume {
        mount_point: String::new(),
        name: block.label.clone(),
        file_system: block.id_type.trim().to_owned(),
        total_bytes: block.size,
        available_bytes: 0,
        is_removable: block.removable,
        device: block.device.clone(),
        is_mounted: false,
    })
}

/// Whether a filesystem a device carries is one a file manager should offer.
///
/// A partition with no filesystem has nothing to open. Container formats
/// (LUKS, LVM, mdraid) are reached through their opened mapping, and the
/// EFI/recovery partitions are firmware and installer storage rather than user
/// volumes.
#[cfg(target_os = "linux")]
fn is_user_volume(file_system: &str, partition_type: Option<&str>) -> bool {
    let file_system = file_system.trim();
    if file_system.is_empty() || !is_visible_file_system(file_system) {
        return false;
    }

    const CONTAINERS: &[&str] = &[
        "swap",
        "crypto_luks",
        "crypto_plain",
        "lvm2_member",
        "linux_raid_member",
        "isw_raid_member",
        "ddf_raid_member",
        "zfs_member",
        "bcache",
        "drbd",
    ];
    if CONTAINERS
        .iter()
        .any(|container| file_system.eq_ignore_ascii_case(container))
    {
        return false;
    }

    const SYSTEM_PARTITIONS: &[&str] = &[
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", // EFI System
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac", // Windows recovery
        "21686148-6449-6e6f-744e-656564454649", // BIOS boot
        "e3c9e316-0b5c-4db8-817d-f92df00215ae", // Microsoft reserved
    ];
    !partition_type.is_some_and(|partition_type| {
        SYSTEM_PARTITIONS
            .iter()
            .any(|system| partition_type.eq_ignore_ascii_case(system))
    })
}

/// Keeps one sidebar entry per underlying filesystem.
///
/// `sysinfo` builds one disk per `/proc/mounts` line and exposes the `fs_spec`
/// column through `Disk::name()`, so a btrfs filesystem mounted as several
/// subvolumes — openSUSE and CachyOS mount `/`, `/home`, `/var/log`, … that way —
/// or reached through extra bind mounts is listed once per mount point, each time
/// with the same capacity. Windows enumerates volumes rather than mounts, which
/// is why only Linux shows the duplicates.
#[cfg(target_os = "linux")]
fn collapse_duplicate_mounts(volumes: &mut Vec<DiskVolume>) {
    use std::collections::HashSet;

    // Sort shallowest first so the survivor is the mount whose tree contains all
    // the others (`/` rather than `/var/log`); the sort is stable, so equal depths
    // keep the kernel's mount order.
    volumes.sort_by_key(|volume| {
        std::path::Path::new(&volume.mount_point)
            .components()
            .count()
    });

    // Total size is part of the key because one device node can back
    // differently-sized views (ZFS datasets report their quota), and those are
    // worth listing separately.
    let mut filesystems = HashSet::with_capacity(volumes.len());
    volumes.retain(|volume| filesystems.insert((volume.name.clone(), volume.total_bytes)));
}

#[cfg(target_os = "linux")]
fn refresh_removable_from_sysfs(volumes: &mut [DiskVolume]) {
    for volume in volumes {
        if volume.device.is_empty() {
            continue;
        }
        let device = volume
            .device
            .split_once('[')
            .map_or(volume.device.as_str(), |(path, _)| path);
        let name = fs::canonicalize(device)
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .or_else(|| {
                Path::new(device)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            });
        if let Some(name) = name {
            volume.is_removable = block_is_removable(Path::new("/sys/class/block"), &name);
        }
    }
}

#[cfg(target_os = "linux")]
fn block_is_removable(class_block: &Path, device_name: &str) -> bool {
    let device = class_block.join(device_name);
    sysfs_flag(&device.join("removable")) || sysfs_flag(&device.join("../removable"))
}

#[cfg(target_os = "linux")]
fn sysfs_flag(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|value| value.trim() == "1")
}

/// Replaces the `fs_spec` device path in `name` with the volume label, leaving it
/// empty where the filesystem has none so the sidebar can name the mount instead.
///
/// `/proc/mounts` carries no label, and pulling one from the super block would
/// mean `blkid`, so labels come from udev's `/dev/disk/by-label` symlinks: the
/// file name is the label and the target is the device carrying it.
#[cfg(target_os = "linux")]
fn replace_devices_with_labels(volumes: &mut [DiskVolume]) {
    let labels = udev_volume_labels();

    for volume in volumes {
        volume.name = label_for_device(Path::new(&volume.name), &labels).unwrap_or_default();
    }
}

#[cfg(target_os = "linux")]
fn udev_volume_labels() -> HashMap<PathBuf, String> {
    let Ok(entries) = fs::read_dir("/dev/disk/by-label") else {
        return HashMap::new();
    };

    entries
        .flatten()
        .filter_map(|entry| {
            let device = fs::canonicalize(entry.path()).ok()?;
            let label = decode_udev_name(&entry.file_name().as_os_str().as_bytes());
            Some((device, label))
        })
        .collect()
}

/// Resolves a mount's device to its label, following stacked devices downward:
/// a LUKS or BitLocker container is mounted through its mapper node, while the
/// label sits on the partition it was opened from.
#[cfg(target_os = "linux")]
fn label_for_device(device: &Path, labels: &HashMap<PathBuf, String>) -> Option<String> {
    let node = fs::canonicalize(device).ok()?;
    if let Some(label) = labels.get(&node) {
        return Some(label.clone());
    }

    let slaves = Path::new("/sys/class/block")
        .join(node.file_name()?)
        .join("slaves");
    fs::read_dir(slaves).ok()?.flatten().find_map(|slave| {
        let node = fs::canonicalize(Path::new("/dev").join(slave.file_name())).ok()?;
        labels.get(&node).cloned()
    })
}

/// Turns udev's file-name escaping back into text: characters it cannot put in a
/// link name survive as `\xNN` (`TUF\x20C:` is `TUF C:`).
#[cfg(target_os = "linux")]
fn decode_udev_name(bytes: &[u8]) -> String {
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());

    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' if index + 3 < bytes.len() && bytes[index + 1] == b'x' => {
                let hex = std::str::from_utf8(&bytes[index + 2..index + 4]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        decoded.push(byte);
                        index += 4;
                    }
                    // Not an escape after all: keep the backslash.
                    None => {
                        decoded.push(b'\\');
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

pub(super) fn list_wsl_distros_sync() -> Vec<WslDistro> {
    #[cfg(target_os = "windows")]
    {
        list_wsl_distros_windows()
    }

    #[cfg(not(target_os = "windows"))]
    Vec::new()
}

#[cfg(target_os = "windows")]
fn list_wsl_distros_windows() -> Vec<WslDistro> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    // Without CREATE_NO_WINDOW a console flashes every time the sidebar refreshes.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = Command::new("wsl.exe")
        .args(["--list", "--quiet"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        // WSL not installed, or no distributions registered.
        return Vec::new();
    }

    decode_wsl_output(&output.stdout)
        .lines()
        .map(|line| line.trim_matches('\0').trim())
        .filter(|line| !line.is_empty())
        .map(|name| WslDistro {
            name: name.to_owned(),
            path: format!(r"\\wsl$\{name}"),
        })
        .collect()
}

/// `wsl.exe` emits UTF-16LE (with or without a BOM) when piped; raw UTF-8 otherwise.
#[cfg(target_os = "windows")]
fn decode_wsl_output(bytes: &[u8]) -> String {
    let has_bom = bytes.starts_with(&[0xFF, 0xFE]);
    let looks_utf16 = has_bom || bytes.iter().skip(1).step_by(2).any(|&byte| byte == 0);
    if !looks_utf16 {
        return String::from_utf8_lossy(bytes).into_owned();
    }

    let payload = if has_bom { &bytes[2..] } else { bytes };
    let units: Vec<u16> = payload
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// The volume holding the OS: the Windows %SystemDrive% volume, or the root volume elsewhere.
fn is_system_volume(volume: &DiskVolume) -> bool {
    #[cfg(target_os = "windows")]
    {
        let Some(system_drive) = std::env::var("SystemDrive").ok() else {
            return false;
        };

        let prefix = format!("{}:", system_drive.trim_end_matches(':')).to_ascii_uppercase();
        volume.mount_point.to_ascii_uppercase().starts_with(&prefix)
    }

    #[cfg(not(target_os = "windows"))]
    {
        volume.mount_point == "/"
    }
}

/// Hides network shares and pseudo file systems that are not real storage volumes.
pub(super) fn is_visible_file_system(file_system: &str) -> bool {
    const HIDDEN: &[&str] = &[
        // Network file systems (network storage is out of scope).
        "cifs",
        "smbfs",
        "smb",
        "smb2",
        "nfs",
        "nfs4",
        "afpfs",
        "sshfs",
        "fuse.sshfs",
        "webdav",
        "davfs",
        "davfs2",
        "9p",
        // Pseudo file systems without meaningful capacity.
        "proc",
        "procfs",
        "sysfs",
        "tmpfs",
        "devtmpfs",
        "devpts",
        "ramfs",
        "overlay",
        "squashfs",
        "efivarfs",
        "securityfs",
        "debugfs",
        "tracefs",
        "cgroup",
        "cgroup2",
        "autofs",
        "mqueue",
        "hugetlbfs",
        "pstore",
        "configfs",
        "fusectl",
        "binfmt_misc",
        "nsfs",
        "fuse.lxcfs",
        "rpc_pipefs",
        "none",
    ];

    let lowered = file_system.to_lowercase();
    !HIDDEN.iter().any(|hidden| lowered == *hidden)
}

pub(super) fn dedupe_favorites(favorites: Vec<Favorite>) -> Vec<Favorite> {
    let mut seen = std::collections::HashSet::new();

    favorites
        .into_iter()
        .filter(|favorite| seen.insert(favorite.path.clone()))
        .collect()
}

fn favorites_path() -> Result<PathBuf, FileSystemError> {
    // Resolved by `crate::paths`, so both shells land in the same profile
    // directory instead of each deriving it from its own window handle.
    let config_dir = crate::paths::config_dir()?;

    Ok(config_dir.join(FAVORITES_FILE_NAME))
}

fn hidden_places_path() -> Result<PathBuf, FileSystemError> {
    let config_dir = crate::paths::config_dir()?;

    Ok(config_dir.join(HIDDEN_PLACES_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_network_and_pseudo_file_systems() {
        assert!(!is_visible_file_system("cifs"));
        assert!(!is_visible_file_system("NFS"));
        assert!(!is_visible_file_system("smbfs"));
        assert!(!is_visible_file_system("fuse.sshfs"));
        assert!(!is_visible_file_system("webdav"));
        assert!(!is_visible_file_system("tmpfs"));
        assert!(!is_visible_file_system("overlay"));
        assert!(!is_visible_file_system("proc"));

        assert!(is_visible_file_system("NTFS"));
        assert!(is_visible_file_system("ext4"));
        assert!(is_visible_file_system("apfs"));
        assert!(is_visible_file_system("btrfs"));
        assert!(is_visible_file_system("FAT32"));
        assert!(is_visible_file_system("exFAT"));
        assert!(is_visible_file_system("iso9660"));
    }

    #[cfg(target_os = "linux")]
    fn volume(mount_point: &str, name: &str, total_bytes: u64) -> DiskVolume {
        DiskVolume {
            mount_point: mount_point.into(),
            name: name.into(),
            file_system: "btrfs".into(),
            total_bytes,
            available_bytes: total_bytes / 2,
            is_removable: false,
            device: String::new(),
            is_mounted: true,
        }
    }

    /// The mount table of a btrfs install: one device, seven subvolume mounts.
    #[cfg(target_os = "linux")]
    #[test]
    fn keeps_the_shallowest_mount_of_a_repeatedly_mounted_filesystem() {
        let mut volumes = vec![
            volume("/home", "/dev/mapper/luks-root", 1_000),
            volume("/var/log", "/dev/mapper/luks-root", 1_000),
            volume("/", "/dev/mapper/luks-root", 1_000),
            volume("/boot", "/dev/nvme1n1p1", 4_000),
        ];

        collapse_duplicate_mounts(&mut volumes);

        let mount_points: Vec<&str> = volumes.iter().map(|v| v.mount_point.as_str()).collect();
        assert_eq!(mount_points, ["/", "/boot"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn keeps_views_that_report_their_own_capacity() {
        let mut volumes = vec![
            volume("/data", "/dev/zfs", 500),
            volume("/quota", "/dev/zfs", 100),
        ];

        collapse_duplicate_mounts(&mut volumes);

        assert_eq!(volumes.len(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_a_removable_partition_from_its_parent_disk() {
        let root = tempfile::tempdir().unwrap();
        let class_block = root.path().join("class/block");
        fs::create_dir_all(class_block.join("sda/sda1")).unwrap();
        fs::create_dir_all(class_block.join("nvme0n1/nvme0n1p3")).unwrap();
        fs::write(class_block.join("sda/removable"), "1\n").unwrap();
        fs::write(class_block.join("sda/sda1/partition"), "1\n").unwrap();
        fs::write(class_block.join("nvme0n1/removable"), "0\n").unwrap();
        fs::write(class_block.join("nvme0n1/nvme0n1p3/partition"), "3\n").unwrap();
        std::os::unix::fs::symlink(class_block.join("sda/sda1"), class_block.join("sda1")).unwrap();
        std::os::unix::fs::symlink(
            class_block.join("nvme0n1/nvme0n1p3"),
            class_block.join("nvme0n1p3"),
        )
        .unwrap();

        assert!(block_is_removable(&class_block, "sda1"));
        assert!(!block_is_removable(&class_block, "nvme0n1p3"));
    }

    /// The dual-boot disk of the machine this was reported on: an EFI System
    /// partition, Microsoft reserved space, the Windows volume and its recovery
    /// partition, with nothing mounted. Only the Windows volume is user storage.
    /// A USB stick formatted without a partition table and a LUKS container
    /// round out the list. (UDisks2 reports the same devices `lsblk` did; the
    /// test pins the filter, not the transport.)
    #[cfg(target_os = "linux")]
    #[test]
    fn lists_unmounted_user_volumes_and_skips_system_partitions() {
        use crate::fs::udisks::BlockDevice;

        fn block(
            device: &str,
            label: &str,
            file_system: &str,
            usage: &str,
            size: u64,
            removable: bool,
            mount_points: &[&str],
            partition_type: Option<&str>,
        ) -> BlockDevice {
            BlockDevice {
                object_path: zbus::zvariant::OwnedObjectPath::try_from(
                    "/org/freedesktop/UDisks2/block_devices/test".to_owned(),
                )
                .unwrap(),
                device: device.to_owned(),
                preferred_device: String::new(),
                id_type: file_system.to_owned(),
                id_usage: usage.to_owned(),
                label: label.to_owned(),
                size,
                drive: None,
                removable,
                mount_points: mount_points
                    .iter()
                    .map(|point| (*point).to_owned())
                    .collect(),
                partition_type: partition_type.map(str::to_owned),
                hint_ignore: false,
            }
        }

        let blocks = [
            block(
                "/dev/zram0",
                "zram0",
                "swap",
                "other",
                1000,
                false,
                &[],
                None,
            ),
            block("/dev/nvme0n1", "", "", "", 1000, false, &[], None),
            block(
                "/dev/nvme0n1p1",
                "",
                "vfat",
                "filesystem",
                200,
                false,
                &[],
                Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"),
            ),
            block(
                "/dev/nvme0n1p2",
                "",
                "",
                "",
                16,
                false,
                &[],
                Some("e3c9e316-0b5c-4db8-817d-f92df00215ae"),
            ),
            block(
                "/dev/nvme0n1p3",
                "",
                "ntfs",
                "filesystem",
                510_000,
                false,
                &[],
                Some("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"),
            ),
            block(
                "/dev/nvme0n1p4",
                "Recovery",
                "ntfs",
                "filesystem",
                1000,
                false,
                &[],
                Some("de94bba4-06d1-4d40-a16a-bfd50179d6ac"),
            ),
            block(
                "/dev/sda",
                "TUF C:",
                "exfat",
                "filesystem",
                32_000,
                true,
                &[],
                None,
            ),
            block(
                "/dev/sdb1",
                "",
                "crypto_LUKS",
                "crypto",
                9000,
                false,
                &[],
                None,
            ),
            block(
                "/dev/sdc1",
                "Data",
                "ext4",
                "filesystem",
                4000,
                false,
                &["/mnt/data"],
                None,
            ),
            block(
                "/dev/loop0",
                "",
                "squashfs",
                "filesystem",
                100,
                false,
                &[],
                None,
            ),
        ];

        let volumes: Vec<DiskVolume> = blocks.iter().filter_map(unmounted_volume).collect();

        assert_eq!(volumes.len(), 2);
        assert_eq!(volumes[0].device, "/dev/nvme0n1p3");
        assert_eq!(volumes[0].file_system, "ntfs");
        assert_eq!(volumes[0].total_bytes, 510_000);
        assert!(!volumes[0].is_mounted);
        assert!(volumes[0].mount_point.is_empty());
        assert_eq!(volumes[1].device, "/dev/sda");
        assert_eq!(volumes[1].name, "TUF C:");
        assert!(volumes[1].is_removable);
        assert_eq!(volumes[1].available_bytes, 0);
    }

    /// A device udisks hides from its own file-manager consumers must stay
    /// hidden here too, even when it carries a readable filesystem.
    #[cfg(target_os = "linux")]
    #[test]
    fn skips_devices_udisks_asks_to_ignore() {
        use crate::fs::udisks::BlockDevice;

        let mut block = BlockDevice {
            object_path: zbus::zvariant::OwnedObjectPath::try_from(
                "/org/freedesktop/UDisks2/block_devices/test".to_owned(),
            )
            .unwrap(),
            device: "/dev/sdd1".to_owned(),
            preferred_device: String::new(),
            id_type: "ext4".to_owned(),
            id_usage: "filesystem".to_owned(),
            label: String::new(),
            size: 1,
            drive: None,
            removable: false,
            mount_points: Vec::new(),
            partition_type: None,
            hint_ignore: true,
        };

        assert!(unmounted_volume(&block).is_none());
        block.hint_ignore = false;
        assert!(unmounted_volume(&block).is_some());
    }

    /// A BitLocker volume labelled `TUF C: 2026/9/26` reaches udev's directory
    /// as `TUF\x20C:\x202026\x2f9\x2f26`, because `/` cannot be in a file name.
    #[cfg(target_os = "linux")]
    #[test]
    fn decodes_udev_label_escapes() {
        assert_eq!(
            decode_udev_name(br"TUF\x20C:\x202026\x2f9\x2f26"),
            "TUF C: 2026/9/26"
        );
        assert_eq!(decode_udev_name(b"DATA"), "DATA");
        assert_eq!(decode_udev_name(br"BAD\x2g"), "BAD\\x2g");
    }

    #[test]
    fn dedupes_favorites_keeping_the_first_entry_per_path() {
        let favorites = vec![
            Favorite {
                path: "/a".into(),
                name: "First".into(),
            },
            Favorite {
                path: "/b".into(),
                name: "B".into(),
            },
            Favorite {
                path: "/a".into(),
                name: "Duplicate".into(),
            },
        ];

        let deduped = dedupe_favorites(favorites);

        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].path, "/a");
        assert_eq!(deduped[0].name, "First");
        assert_eq!(deduped[1].path, "/b");
    }

    /// A directory the OS cannot name is skipped, not shown as an empty row.
    #[test]
    fn system_places_skip_unresolved_directories() {
        let home = PathBuf::from("/home/example");
        let places = collect_system_places([
            (PlaceKind::Home, Some(home.clone())),
            (PlaceKind::Desktop, None),
            (PlaceKind::Documents, Some(home.join("Documents"))),
            (PlaceKind::Downloads, None),
            (PlaceKind::Pictures, None),
            (PlaceKind::Music, None),
            (PlaceKind::Videos, Some(home.join("Videos"))),
        ]);

        let kinds: Vec<PlaceKind> = places.iter().map(|place| place.kind).collect();
        assert_eq!(
            kinds,
            [PlaceKind::Home, PlaceKind::Documents, PlaceKind::Videos]
        );
        assert_eq!(places[0].path, path_to_string(&home));
    }
}
