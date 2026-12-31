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
    /// A mapped network drive, listed even while the server is unreachable.
    pub is_network: bool,
    /// A `SUBST` (or `DefineDosDevice`) alias of a directory, not a volume.
    pub is_subst: bool,
    /// A ReFS volume: the layout Windows 11 calls a Dev Drive.
    pub is_dev_drive: bool,
    /// `"disconnected"` for a mapped drive whose server is unreachable,
    /// `"locked"` for a volume Windows refuses to open (BitLocker) or an
    /// un-unlocked Linux LUKS/BitLocker/VeraCrypt container. Empty for an
    /// ordinary mount or an unmounted device.
    pub state: String,
    /// True for a mounted Linux volume backed by an unlocked UDisks2
    /// `Encrypted` container that can be unmounted and locked.
    #[serde(default)]
    pub can_lock: bool,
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

/// Root paths the "all locations" search walks. A remote backend is never
/// included, because name search has no remote implementation.
///
/// Linux returns the user data roots from [`super::search_roots`]: `$HOME`
/// plus writable block-device data mounts outside the system tree, with nested
/// roots deduplicated. The root filesystem `/` is deliberately excluded — its
/// btrfs subvolumes share one device with `/home`, and searching it means
/// walking `/usr` and `/var` rather than user data. Other platforms keep every
/// mounted local volume.
pub fn volume_roots() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        super::search_roots::data_roots()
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
        .map(|disks| {
            disks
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
                    is_network: false,
                    is_subst: false,
                    is_dev_drive: false,
                    state: String::new(),
                    can_lock: false,
                })
                .collect()
        })
        .unwrap_or_default();

    // `sysinfo` only reports volumes it can size. A disconnected mapped drive
    // or a locked BitLocker volume has no capacity figure, so the Win32 drive
    // table fills those in — and labels ReFS/Dev Drive and SUBST rows.
    #[cfg(target_os = "windows")]
    augment_windows_volumes(&mut volumes);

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
    {
        let existing_mounts: std::collections::HashSet<String> = volumes
            .iter()
            .filter(|volume| volume.is_mounted && !volume.mount_point.is_empty())
            .map(|volume| volume.mount_point.trim_end_matches('/').to_owned())
            .collect();
        let udisks_blocks = super::udisks::block_devices();
        if let Some(blocks) = udisks_blocks.as_deref() {
            for volume in &mut volumes {
                if volume.is_mounted && !volume.is_network && volume.mount_point != "/" {
                    volume.can_lock = super::udisks::is_crypto_backed(
                        blocks,
                        &volume.device,
                        &volume.mount_point,
                    );
                }
            }
        }
        volumes.extend(unmounted_volumes_from(udisks_blocks));
        let mut seen_extra = existing_mounts;
        for volume in mounted_network_volumes(&seen_extra) {
            seen_extra.insert(volume.mount_point.trim_end_matches('/').to_owned());
            volumes.push(volume);
        }
        volumes.extend(gvfs_volumes(&seen_extra));
    }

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
fn unmounted_volumes_from(blocks: Option<Vec<super::udisks::BlockDevice>>) -> Vec<DiskVolume> {
    let Some(blocks) = blocks else {
        // No system bus or no udisksd: the sidebar still lists what is
        // mounted. Logged at debug because a machine without the daemon would
        // otherwise repeat this line on every refresh.
        log::debug!(target: "dae::volumes", "udisks2 is unavailable; unmounted volumes are unknown");
        return Vec::new();
    };

    blocks.iter().filter_map(unmounted_volume).collect()
}

#[cfg(target_os = "linux")]
fn is_system_partition_type(partition_type: Option<&str>) -> bool {
    const SYSTEM_PARTITIONS: &[&str] = &[
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", // EFI System
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac", // Windows recovery
        "21686148-6449-6e6f-744e-656564454649", // BIOS boot
        "e3c9e316-0b5c-4db8-817d-f92df00215ae", // Microsoft reserved
    ];
    partition_type.is_some_and(|partition_type| {
        SYSTEM_PARTITIONS
            .iter()
            .any(|system| partition_type.eq_ignore_ascii_case(system))
    })
}

#[cfg(target_os = "linux")]
fn encrypted_display_type(hint: &str, id_type: &str) -> String {
    let normalized = hint.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "luks2" => return "LUKS2".to_owned(),
        "luks1" => return "LUKS1".to_owned(),
        "bitlk" | "bitlocker" => return "BitLocker".to_owned(),
        "tcrypt" | "veracrypt" | "truecrypt" => return "VeraCrypt".to_owned(),
        "luks" => return "LUKS".to_owned(),
        _ => {}
    }
    let id = id_type.trim();
    if id.eq_ignore_ascii_case("crypto_luks") {
        "LUKS".to_owned()
    } else if id.eq_ignore_ascii_case("bitlocker") {
        "BitLocker".to_owned()
    } else if !id.is_empty() {
        id.to_owned()
    } else {
        "Encrypted".to_owned()
    }
}

#[cfg(target_os = "linux")]
fn unmounted_volume(block: &super::udisks::BlockDevice) -> Option<DiskVolume> {
    if block.hint_ignore {
        return None;
    }

    // Locked LUKS / BitLocker / VeraCrypt containers appear in the sidebar so
    // the user can click to unlock and mount them. Loop devices are allowed
    // here so LUKS2 disk images work alongside physical USB drives.
    if block.is_encrypted && block.id_usage == "crypto" && block.cleartext_device.is_none() {
        if is_system_partition_type(block.partition_type.as_deref()) {
            return None;
        }
        return Some(DiskVolume {
            mount_point: String::new(),
            name: block.label.clone(),
            file_system: encrypted_display_type(&block.hint_encryption_type, &block.id_type),
            total_bytes: block.size,
            available_bytes: 0,
            is_removable: block.removable,
            device: block.device.clone(),
            is_mounted: false,
            is_network: false,
            is_subst: false,
            is_dev_drive: false,
            state: "locked".to_owned(),
            can_lock: false,
        });
    }

    // `IdUsage` is udisks' own classification: only "filesystem" means the
    // device carries user data. Swap, LVM members and partition tables are
    // "other"/"raid" and have nothing a file manager can open.
    if block.id_usage != "filesystem" || !block.mount_points.is_empty() {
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
        is_network: false,
        is_subst: false,
        is_dev_drive: false,
        state: String::new(),
        can_lock: false,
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

    !is_system_partition_type(partition_type)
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
    super::drives::block_device_and_slaves(class_block, device_name)
        .into_iter()
        .any(|name| {
            let device = class_block.join(name);
            sysfs_flag(&device.join("removable")) || sysfs_flag(&device.join("../removable"))
        })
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

    let name = node.file_name()?.to_string_lossy();
    super::drives::block_device_and_slaves(Path::new("/sys/class/block"), &name)
        .into_iter()
        .skip(1)
        .find_map(|slave| {
            let node = fs::canonicalize(Path::new("/dev").join(slave)).ok()?;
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

pub(crate) fn list_wsl_distros_sync() -> Vec<WslDistro> {
    #[cfg(target_os = "windows")]
    {
        list_wsl_distros_windows()
    }

    #[cfg(not(target_os = "windows"))]
    Vec::new()
}

/// Enumerates the registered distributions out of WSL's own registry store.
///
/// `wsl.exe --list --quiet` costs a process launch and wakes `WslService` on
/// every sidebar refresh; the same list is one `HKCU` key walk, where each
/// subkey carries the `DistributionName` WSL registers. The share path is the
/// current `\\wsl.localhost\` form — `\\wsl$\` is a legacy alias.
#[cfg(target_os = "windows")]
fn list_wsl_distros_windows() -> Vec<WslDistro> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;

    const LXSS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

    let Some(root) = windows_registry::open_key(HKEY_CURRENT_USER, LXSS_KEY) else {
        // WSL never ran: there is no store to enumerate.
        return Vec::new();
    };

    let mut distros = Vec::new();
    let mut index = 0;
    while let Some(subkey) = windows_registry::enum_subkey(root, index) {
        index += 1;
        let path = format!(r"{LXSS_KEY}\{subkey}");
        let Some(key) = windows_registry::open_key(HKEY_CURRENT_USER, &path) else {
            continue;
        };
        let name = windows_registry::read_string(key, "DistributionName");
        windows_registry::close(key);
        let Some(name) = name.filter(|name| !name.trim().is_empty()) else {
            continue;
        };
        distros.push(WslDistro {
            path: format!(r"\\wsl.localhost\{name}"),
            name,
        });
    }

    windows_registry::close(root);
    distros
}

/// The small `HKCU` surface the sidebar reads: WSL registrations and mapped
/// network drives.
#[cfg(target_os = "windows")]
mod windows_registry {
    use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    pub(super) fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn open_key(hive: HKEY, path: &str) -> Option<HKEY> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `path` is null-terminated and outlives the call; `key` is a
        // valid out-pointer.
        let opened =
            unsafe { RegOpenKeyExW(hive, PCWSTR(path.as_ptr()), Some(0), KEY_READ, &mut key) };
        opened.is_ok().then_some(key)
    }

    /// Reads the `index`-th subkey name, or `None` past the last one.
    pub(super) fn enum_subkey(key: HKEY, index: u32) -> Option<String> {
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        // SAFETY: `buffer`/`length` are a matching pair; the optional outputs
        // are unrequested.
        let result = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(windows::core::PWSTR(buffer.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if result == ERROR_NO_MORE_ITEMS || result.is_err() {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..length as usize]))
    }

    /// Reads a `REG_SZ`/`REG_EXPAND_SZ` value as text.
    pub(super) fn read_string(key: HKEY, name: &str) -> Option<String> {
        let name = wide(name);
        let mut size = 0u32;
        // SAFETY: a size probe with a null buffer; `size` is a valid
        // out-pointer.
        let sized = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                None,
                None,
                Some(&mut size),
            )
        };
        if sized.is_err() || size == 0 {
            return None;
        }

        let mut buffer = vec![0u8; size as usize];
        // SAFETY: `buffer` is exactly the byte count the probe asked for.
        let read = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                None,
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if read.is_err() {
            return None;
        }

        let units: Vec<u16> = buffer[..size as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    pub(super) fn close(key: HKEY) {
        // SAFETY: the handle came from `open_key` and is closed once.
        let _ = unsafe { RegCloseKey(key) };
    }
}

/// Completes the Win32 drive table behind `sysinfo::Disks`.
///
/// `sysinfo` drops every volume it cannot size, which hides a mapped drive
/// whose server is offline and a BitLocker volume that is still locked. The
/// drive table (`GetLogicalDrives` / `GetDriveTypeW`) still names both, so the
/// rows appear with a `state` instead of vanishing. The same pass labels the
/// three volume kinds `sysinfo` cannot: `SUBST` aliases (`QueryDosDeviceW`
/// answers a path rather than `\Device\…`), ReFS (Windows 11's Dev Drive) and
/// volumes mounted only into a folder, which have no drive letter at all.
#[cfg(target_os = "windows")]
fn augment_windows_volumes(volumes: &mut Vec<DiskVolume>) {
    use windows::Win32::Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetDriveTypeW,
        GetLogicalDrives, GetVolumeInformationW, GetVolumePathNamesForVolumeNameW, QueryDosDeviceW,
    };
    use windows::core::PCWSTR;

    const NETWORK_KEY: &str = r"Network";

    // The `DRIVE_*` return values of `GetDriveTypeW`. The crate keeps them in
    // `WindowsProgramming`, whose surface this crate does not otherwise pull
    // in; the four numbers are stable ABI.
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_RAMDISK: u32 = 6;

    fn normalised(mount_point: &str) -> String {
        mount_point
            .trim_end_matches(['\\', '/'])
            .to_ascii_uppercase()
    }

    fn label_and_file_system(root: &str) -> Option<(String, String)> {
        let root = windows_registry::wide(root);
        let mut label = [0u16; 261];
        let mut file_system = [0u16; 64];
        // SAFETY: both buffers are sized as documented and live for the call.
        unsafe {
            GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                Some(&mut label),
                None,
                None,
                None,
                Some(&mut file_system),
            )
        }
        .ok()?;
        let text = |units: &[u16]| {
            let end = units
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        };
        Some((text(&label), text(&file_system)))
    }

    fn free_space(root: &str) -> Option<(u64, u64)> {
        let root = windows_registry::wide(root);
        let mut available = 0u64;
        let mut total = 0u64;
        // SAFETY: the three out-pointers are valid for the call.
        unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(root.as_ptr()),
                Some(&mut available as *mut u64),
                Some(&mut total as *mut u64),
                None,
            )
        }
        .ok()?;
        Some((total, available))
    }

    /// `Some(path)` when the DOS device is a `SUBST`/`DefineDosDevice` alias:
    /// a real volume answers `\Device\HarddiskVolumeN`, an alias a path.
    fn subst_target(letter: char) -> Option<String> {
        let device = windows_registry::wide(&format!("{letter}:"));
        let mut target = [0u16; 1024];
        // SAFETY: `target` is the capacity announced by its slice length.
        let length = unsafe { QueryDosDeviceW(PCWSTR(device.as_ptr()), Some(&mut target)) };
        if length == 0 {
            return None;
        }
        let end = target
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(length as usize);
        let target = String::from_utf16_lossy(&target[..end]);
        if target.starts_with(r"\Device\") {
            return None;
        }
        Some(target.trim_start_matches(r"\??\").to_owned())
    }

    let mut seen: std::collections::HashSet<String> = volumes
        .iter()
        .map(|volume| normalised(&volume.mount_point))
        .collect();

    let drives = unsafe { GetLogicalDrives() };
    for index in 0..26u32 {
        if drives & (1 << index) == 0 {
            continue;
        }
        let letter = char::from(b'A' + index as u8);
        // A: and B: are floppy letter reservations; probing them stalls on the
        // legacy driver for every refresh.
        if matches!(letter, 'A' | 'B') {
            continue;
        }
        let mount_point = format!("{letter}:");
        let root = format!("{mount_point}\\");
        let root_wide = windows_registry::wide(&root);
        // SAFETY: the path is null-terminated and lives for the call.
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_wide.as_ptr())) };

        let existing = volumes
            .iter_mut()
            .find(|volume| normalised(&volume.mount_point) == normalised(&mount_point));

        let subst = subst_target(letter);
        if let Some(volume) = existing {
            let file_system = volume.file_system.to_ascii_lowercase();
            volume.is_dev_drive = file_system == "refs";
            volume.is_network = drive_type == DRIVE_REMOTE;
            if let Some(target) = subst {
                volume.is_subst = true;
                if volume.name.trim().is_empty() {
                    volume.name = target;
                }
            }
            continue;
        }
        if !seen.insert(normalised(&mount_point)) {
            continue;
        }

        if drive_type == DRIVE_REMOTE {
            // The drive table names the letter; `HKCU\Network\<letter>` keeps
            // the persistent mapping, so the UNC survives a reboot with the
            // server offline. Zero capacity is what keeps it out of `sysinfo`.
            let remote = windows_registry::open_key(
                windows::Win32::System::Registry::HKEY_CURRENT_USER,
                &format!(r"{NETWORK_KEY}\{letter}"),
            )
            .and_then(|key| {
                let path = windows_registry::read_string(key, "RemotePath");
                windows_registry::close(key);
                path
            });
            volumes.push(DiskVolume {
                mount_point: mount_point.clone(),
                name: remote.unwrap_or_else(|| mount_point.clone()),
                file_system: "Network".to_owned(),
                total_bytes: 0,
                available_bytes: 0,
                is_removable: false,
                device: String::new(),
                is_mounted: false,
                is_network: true,
                is_subst: false,
                is_dev_drive: false,
                state: "disconnected".to_owned(),
                can_lock: false,
            });
            continue;
        }

        if !matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
            continue;
        }

        match label_and_file_system(&root) {
            Some((label, file_system)) => {
                let (total_bytes, available_bytes) = free_space(&root).unwrap_or_default();
                volumes.push(DiskVolume {
                    mount_point,
                    name: label,
                    is_dev_drive: file_system.eq_ignore_ascii_case("ReFS"),
                    file_system,
                    total_bytes,
                    available_bytes,
                    is_removable: drive_type == DRIVE_REMOVABLE,
                    device: String::new(),
                    is_mounted: true,
                    is_network: false,
                    is_subst: subst.is_some(),
                    state: String::new(),
                    can_lock: false,
                });
            }
            // No readable filesystem but a real drive behind the letter: a
            // locked BitLocker volume answers every information call with
            // ERROR_NOT_READY. The row states why it cannot be opened.
            None => volumes.push(DiskVolume {
                mount_point,
                name: String::new(),
                file_system: "BitLocker".to_owned(),
                total_bytes: 0,
                available_bytes: 0,
                is_removable: drive_type == DRIVE_REMOVABLE,
                device: String::new(),
                is_mounted: false,
                is_network: false,
                is_subst: false,
                is_dev_drive: false,
                state: "locked".to_owned(),
                can_lock: false,
            }),
        }
    }

    // Volumes mounted only into folders have no letter for the drive table to
    // report. `FindFirstVolumeW` yields them; the path list distinguishes the
    // folder mounts from the drive-letter ones already listed above.
    let mut name = [0u16; 1024];
    // SAFETY: `name` is the buffer the API fills, sized as documented.
    let Ok(find) = (unsafe { FindFirstVolumeW(&mut name) }) else {
        return;
    };
    loop {
        let end = name
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(name.len());
        let volume_name = String::from_utf16_lossy(&name[..end]);
        let wide_name = windows_registry::wide(&volume_name);

        let mut required = 0u32;
        // SAFETY: asking for the size with a null buffer is the documented
        // first step; `required` is a valid out-pointer.
        let _ = unsafe {
            GetVolumePathNamesForVolumeNameW(PCWSTR(wide_name.as_ptr()), None, &mut required)
        };
        if required > 0 {
            let mut paths = vec![0u16; required as usize];
            // SAFETY: `paths` is exactly `required` units, as the probe said.
            if unsafe {
                GetVolumePathNamesForVolumeNameW(
                    PCWSTR(wide_name.as_ptr()),
                    Some(&mut paths),
                    &mut required,
                )
            }
            .is_ok()
            {
                let mut start = 0usize;
                while start < paths.len() {
                    let tail = &paths[start..];
                    let Some(end) = tail.iter().position(|unit| *unit == 0) else {
                        break;
                    };
                    if end == 0 {
                        break;
                    }
                    let path = String::from_utf16_lossy(&tail[..end]);
                    start += end + 1;
                    // `X:\` is the drive-letter form the loop above covered.
                    let is_drive_root =
                        path.len() == 3 && path.ends_with(":\\") && path.as_bytes()[1] == b':';
                    if is_drive_root {
                        continue;
                    }
                    let mount_point = path.trim_end_matches('\\').to_owned();
                    if mount_point.is_empty() || !seen.insert(normalised(&mount_point)) {
                        continue;
                    }
                    let (label, file_system) = label_and_file_system(&path).unwrap_or_default();
                    let (total_bytes, available_bytes) = free_space(&path).unwrap_or_default();
                    volumes.push(DiskVolume {
                        mount_point,
                        name: label,
                        is_dev_drive: file_system.eq_ignore_ascii_case("ReFS"),
                        file_system,
                        total_bytes,
                        available_bytes,
                        is_removable: false,
                        device: String::new(),
                        is_mounted: true,
                        is_network: false,
                        is_subst: false,
                        state: String::new(),
                        can_lock: false,
                    });
                }
            }
        }

        // SAFETY: `find` came from FindFirstVolumeW; `name` is its buffer.
        if unsafe { FindNextVolumeW(find, &mut name) }.is_err() {
            break;
        }
    }
    // SAFETY: `find` is closed exactly once, after the enumeration.
    let _ = unsafe { FindVolumeClose(find) };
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

/// Network filesystems shown in the sidebar's network section rather than as
/// local physical storage or search/index roots.
pub(super) fn is_network_file_system(file_system: &str) -> bool {
    const NETWORK: &[&str] = &[
        "cifs",
        "smbfs",
        "smb",
        "smb2",
        "smb3",
        "nfs",
        "nfs4",
        "afpfs",
        "sshfs",
        "fuse.sshfs",
        "webdav",
        "davfs",
        "davfs2",
        "9p",
    ];
    let lowered = file_system.to_lowercase();
    NETWORK.iter().any(|network| lowered == *network)
}

fn is_pseudo_file_system(file_system: &str) -> bool {
    const PSEUDO: &[&str] = &[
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
        "fuse.portal",
        "fuse.gvfsd-fuse",
        "fuse.revokefs-fuse",
        "fuse.appimage",
        "fuse.snapfuse",
        "rpc_pipefs",
        "none",
    ];
    let lowered = file_system.to_lowercase();
    PSEUDO.iter().any(|pseudo| lowered == *pseudo)
}

/// True only for local physical filesystems that belong in the Disks section
/// and (when writable and outside system prefixes) in `search_roots::data_roots`.
pub(super) fn is_visible_file_system(file_system: &str) -> bool {
    !is_network_file_system(file_system) && !is_pseudo_file_system(file_system)
}

#[cfg(target_os = "linux")]
fn network_fs_label(file_system: &str) -> String {
    match file_system.to_ascii_lowercase().as_str() {
        "cifs" | "smbfs" | "smb" | "smb2" | "smb3" => "SMB".to_owned(),
        "nfs" | "nfs4" => "NFS".to_owned(),
        "sshfs" | "fuse.sshfs" => "SSHFS".to_owned(),
        "webdav" | "davfs" | "davfs2" => "WebDAV".to_owned(),
        "afpfs" => "AFP".to_owned(),
        "9p" => "9P".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(target_os = "linux")]
fn network_display_name(source: &str, mount_point: &Path) -> String {
    let trimmed = source.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("//") {
        let mut parts = rest.splitn(2, '/');
        if let (Some(host), Some(share)) = (parts.next(), parts.next())
            && !host.is_empty()
            && !share.is_empty()
        {
            return format!("{share} ({host})");
        }
    }
    if let Some((host, export)) = trimmed.split_once(':')
        && !host.is_empty()
    {
        if host.contains('@') {
            return host.to_owned();
        }
        let tail = export
            .trim_matches('/')
            .rsplit('/')
            .find(|segment| !segment.is_empty());
        if let Some(tail) = tail {
            return format!("{tail} ({host})");
        }
        return host.to_owned();
    }
    mount_point
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_to_string(mount_point))
}

#[cfg(target_os = "linux")]
fn mounted_network_volumes(
    existing_mounts: &std::collections::HashSet<String>,
) -> Vec<DiskVolume> {
    let Ok(mounts) = super::mounts::table() else {
        return Vec::new();
    };
    network_volumes_from_mounts(&mounts, existing_mounts)
}

#[cfg(target_os = "linux")]
fn network_volumes_from_mounts(
    mounts: &[super::mounts::Mount],
    existing_mounts: &std::collections::HashSet<String>,
) -> Vec<DiskVolume> {
    let mut seen = existing_mounts.clone();
    let mut volumes = Vec::new();
    for mount in mounts {
        if !is_network_file_system(&mount.file_system) {
            continue;
        }
        let mount_point = path_to_string(&mount.mount_point);
        let key = mount_point.trim_end_matches('/').to_owned();
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        volumes.push(DiskVolume {
            name: network_display_name(&mount.device, &mount.mount_point),
            mount_point,
            file_system: network_fs_label(&mount.file_system),
            total_bytes: 0,
            available_bytes: 0,
            is_removable: false,
            device: mount.device.clone(),
            is_mounted: true,
            is_network: true,
            is_subst: false,
            is_dev_drive: false,
            state: String::new(),
            can_lock: false,
        });
    }
    volumes
}

#[cfg(target_os = "linux")]
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(byte) = u8::from_str_radix(hex, 16)
            {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(target_os = "linux")]
fn parse_gvfs_name(entry_name: &str) -> (String, String, bool, bool) {
    let Some((scheme, rest)) = entry_name.split_once(':') else {
        return (entry_name.to_owned(), "GVfs".to_owned(), true, false);
    };
    let mut fields: HashMap<&str, String> = HashMap::new();
    for pair in rest.split(',') {
        if let Some((key, value)) = pair.split_once('=') {
            fields.insert(key, percent_decode(value));
        }
    }

    let (fs_label, is_network, is_removable) = match scheme {
        "mtp" => ("MTP", false, true),
        "gphoto2" => ("PTP", false, true),
        "afc" => ("AFC", false, true),
        "cdda" => ("Audio CD", false, true),
        "smb-share" => ("SMB", true, false),
        "sftp" => ("SFTP", true, false),
        "ftp" => ("FTP", true, false),
        "dav" | "dav+sd" => ("WebDAV", true, false),
        "nfs" => ("NFS", true, false),
        "afp" => ("AFP", true, false),
        "google-drive" => ("Google Drive", true, false),
        "onedrive" => ("OneDrive", true, false),
        _ => ("GVfs", true, false),
    };

    let host = fields
        .get("host")
        .or_else(|| fields.get("server"))
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let share = fields
        .get("share")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let user = fields
        .get("user")
        .map(String::as_str)
        .filter(|value| !value.is_empty());

    let display = match (scheme, host, share, user) {
        ("mtp" | "gphoto2" | "afc", Some(host), _, _) => host.to_owned(),
        (_, Some(host), Some(share), _) => format!("{share} ({host})"),
        (_, Some(host), None, Some(user)) => format!("{user}@{host}"),
        (_, Some(host), None, None) => host.to_owned(),
        _ => format!("{fs_label} ({rest})"),
    };

    (display, fs_label.to_owned(), is_network, is_removable)
}

#[cfg(target_os = "linux")]
fn gvfs_volumes(existing_mounts: &std::collections::HashSet<String>) -> Vec<DiskVolume> {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return Vec::new();
    };
    let gvfs_dir = PathBuf::from(runtime_dir).join("gvfs");
    gvfs_volumes_in(&gvfs_dir, existing_mounts)
}

#[cfg(target_os = "linux")]
fn gvfs_volumes_in(
    gvfs_dir: &Path,
    existing_mounts: &std::collections::HashSet<String>,
) -> Vec<DiskVolume> {
    let Ok(entries) = fs::read_dir(gvfs_dir) else {
        return Vec::new();
    };
    let mut seen = existing_mounts.clone();
    let mut volumes = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "fusectl" {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let mount_point = path_to_string(&path);
        let key = mount_point.trim_end_matches('/').to_owned();
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        let (display_name, file_system, is_network, is_removable) = parse_gvfs_name(&name);
        volumes.push(DiskVolume {
            mount_point,
            name: display_name,
            file_system,
            total_bytes: 0,
            available_bytes: 0,
            is_removable,
            device: String::new(),
            is_mounted: true,
            is_network,
            is_subst: false,
            is_dev_drive: false,
            state: String::new(),
            can_lock: false,
        });
    }
    volumes
}

pub(super) fn dedupe_favorites(favorites: Vec<Favorite>) -> Vec<Favorite> {
    let mut seen = std::collections::HashSet::new();

    favorites
        .into_iter()
        .filter(|favorite| seen.insert(favorite.path.clone()))
        .collect()
}

pub fn favorites_path() -> Result<PathBuf, FileSystemError> {
    // Resolved by `crate::paths`, so both shells land in the same profile
    // directory instead of each deriving it from its own window handle.
    let config_dir = crate::paths::config_dir()?;

    Ok(config_dir.join(FAVORITES_FILE_NAME))
}

pub fn hidden_places_path() -> Result<PathBuf, FileSystemError> {
    let config_dir = crate::paths::config_dir()?;

    Ok(config_dir.join(HIDDEN_PLACES_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_network_and_pseudo_file_systems() {
        assert!(is_network_file_system("cifs"));
        assert!(is_network_file_system("NFS"));
        assert!(is_network_file_system("smb3"));
        assert!(is_network_file_system("fuse.sshfs"));
        assert!(is_network_file_system("webdav"));
        assert!(!is_network_file_system("tmpfs"));
        assert!(!is_network_file_system("ext4"));

        assert!(!is_visible_file_system("cifs"));
        assert!(!is_visible_file_system("NFS"));
        assert!(!is_visible_file_system("smbfs"));
        assert!(!is_visible_file_system("fuse.sshfs"));
        assert!(!is_visible_file_system("webdav"));
        assert!(!is_visible_file_system("tmpfs"));
        assert!(!is_visible_file_system("overlay"));
        assert!(!is_visible_file_system("proc"));
        assert!(!is_visible_file_system("fuse.gvfsd-fuse"));
        assert!(!is_visible_file_system("fuse.portal"));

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
            is_network: false,
            is_subst: false,
            is_dev_drive: false,
            state: String::new(),
            can_lock: false,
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
                object_path: zbus::OwnedObjectPath::try_from(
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
                ejectable: false,
                can_power_off: false,
                mount_points: mount_points
                    .iter()
                    .map(|point| (*point).to_owned())
                    .collect(),
                partition_type: partition_type.map(str::to_owned),
                hint_ignore: false,
                is_encrypted: false,
                cleartext_device: None,
                hint_encryption_type: String::new(),
                crypto_backing_device: None,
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
            object_path: zbus::OwnedObjectPath::try_from(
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
            ejectable: false,
            can_power_off: false,
            mount_points: Vec::new(),
            partition_type: None,
            hint_ignore: true,
            is_encrypted: false,
            cleartext_device: None,
            hint_encryption_type: String::new(),
            crypto_backing_device: None,
        };

        assert!(unmounted_volume(&block).is_none());
        block.hint_ignore = false;
        assert!(unmounted_volume(&block).is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lists_locked_encrypted_volumes_including_loop_and_hides_unlocked_or_ignored() {
        use crate::fs::udisks::BlockDevice;

        let make_crypto = |device: &str, id_type: &str, hint: &str, unlocked: bool, ignore: bool| {
            BlockDevice {
                object_path: zbus::OwnedObjectPath::try_from(
                    "/org/freedesktop/UDisks2/block_devices/enc".to_owned(),
                )
                .unwrap(),
                device: device.to_owned(),
                preferred_device: String::new(),
                id_type: id_type.to_owned(),
                id_usage: "crypto".to_owned(),
                label: String::new(),
                size: 4096,
                drive: None,
                removable: true,
                ejectable: false,
                can_power_off: false,
                mount_points: Vec::new(),
                partition_type: None,
                hint_ignore: ignore,
                is_encrypted: true,
                cleartext_device: unlocked.then(|| {
                    zbus::OwnedObjectPath::try_from(
                        "/org/freedesktop/UDisks2/block_devices/dm_2d0".to_owned(),
                    )
                    .unwrap()
                }),
                hint_encryption_type: hint.to_owned(),
                crypto_backing_device: None,
            }
        };

        let blocks = [
            make_crypto("/dev/sdb1", "crypto_LUKS", "luks2", false, false),
            make_crypto("/dev/nvme0n1p5", "BitLocker", "bitlk", false, false),
            make_crypto("/dev/loop2", "crypto_LUKS", "luks2", false, false),
            make_crypto("/dev/sdc1", "crypto_LUKS", "luks2", true, false),
            make_crypto("/dev/sdd1", "crypto_LUKS", "luks2", false, true),
        ];

        let volumes: Vec<DiskVolume> = blocks.iter().filter_map(unmounted_volume).collect();
        assert_eq!(volumes.len(), 3);
        assert_eq!(volumes[0].device, "/dev/sdb1");
        assert_eq!(volumes[0].file_system, "LUKS2");
        assert_eq!(volumes[0].state, "locked");
        assert!(!volumes[0].is_mounted);
        assert_eq!(volumes[1].device, "/dev/nvme0n1p5");
        assert_eq!(volumes[1].file_system, "BitLocker");
        assert_eq!(volumes[1].state, "locked");
        assert_eq!(volumes[2].device, "/dev/loop2");
        assert_eq!(volumes[2].file_system, "LUKS2");
        assert_eq!(volumes[2].state, "locked");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn collects_mounted_network_and_gvfs_volumes_without_duplicates() {
        use crate::fs::mounts::Mount;

        let mounts = vec![
            Mount {
                device: "//nas.local/media".to_owned(),
                mount_point: PathBuf::from("/mnt/media"),
                file_system: "cifs".to_owned(),
            },
            Mount {
                device: "server:/export/data".to_owned(),
                mount_point: PathBuf::from("/mnt/nfs"),
                file_system: "nfs4".to_owned(),
            },
            Mount {
                device: "alice@devbox:/home/alice".to_owned(),
                mount_point: PathBuf::from("/mnt/ssh"),
                file_system: "fuse.sshfs".to_owned(),
            },
            Mount {
                device: "/dev/sda1".to_owned(),
                mount_point: PathBuf::from("/mnt/local"),
                file_system: "ext4".to_owned(),
            },
        ];
        let existing = std::collections::HashSet::from(["/mnt/local".to_owned()]);
        let net = network_volumes_from_mounts(&mounts, &existing);
        assert_eq!(net.len(), 3);
        assert!(net.iter().all(|v| v.is_network && v.is_mounted && v.total_bytes == 0));
        assert_eq!(net[0].name, "media (nas.local)");
        assert_eq!(net[0].file_system, "SMB");
        assert_eq!(net[1].name, "data (server)");
        assert_eq!(net[1].file_system, "NFS");
        assert_eq!(net[2].name, "alice@devbox");
        assert_eq!(net[2].file_system, "SSHFS");

        let root = tempfile::tempdir().unwrap();
        let gvfs = root.path().join("gvfs");
        fs::create_dir_all(gvfs.join("mtp:host=Google_Pixel_9")).unwrap();
        fs::create_dir_all(gvfs.join("smb-share:server=nas.local,share=docs%201")).unwrap();
        fs::create_dir_all(gvfs.join("sftp:host=dev.local,user=alice")).unwrap();
        fs::create_dir_all(gvfs.join("dav:host=cloud.example,ssl=true")).unwrap();
        fs::create_dir_all(gvfs.join("fusectl")).unwrap();
        let gvfs_vols = gvfs_volumes_in(&gvfs, &existing);
        assert_eq!(gvfs_vols.len(), 4);
        let mtp = gvfs_vols.iter().find(|v| v.file_system == "MTP").expect("mtp");
        assert!(!mtp.is_network);
        assert!(mtp.is_removable);
        let smb = gvfs_vols.iter().find(|v| v.file_system == "SMB").expect("smb");
        assert!(smb.is_network);
        assert_eq!(smb.name, "docs 1 (nas.local)");
        let sftp = gvfs_vols.iter().find(|v| v.file_system == "SFTP").expect("sftp");
        assert_eq!(sftp.name, "alice@dev.local");
        let dav = gvfs_vols.iter().find(|v| v.file_system == "WebDAV").expect("dav");
        assert_eq!(dav.name, "cloud.example");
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
