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
pub fn volume_roots() -> Vec<String> {
    list_disks_sync()
        .into_iter()
        .map(|volume| volume.mount_point)
        .collect()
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

/// The mounted volumes, synchronously. The overview's drive widget and the
/// sidebar both need this on a thread that already owns the work; callers that
/// cannot block use [`list_disks`].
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
        })
        .collect();

    #[cfg(target_os = "linux")]
    collapse_duplicate_mounts(&mut volumes);

    // After collapsing, while `name` still identifies the device to look up.
    #[cfg(target_os = "linux")]
    replace_devices_with_labels(&mut volumes);

    volumes.sort_by(|a, b| {
        is_system_volume(b).cmp(&is_system_volume(a)).then_with(|| {
            a.mount_point
                .to_lowercase()
                .cmp(&b.mount_point.to_lowercase())
        })
    });

    volumes
}

/// A comparable key for the mounted-volume set.
///
/// The sidebar's macOS watcher asks this every couple of seconds, and the Linux
/// watcher after every mount-table event: it must change when a device is
/// mounted, unmounted or renamed, but must stay put when free space moves after
/// an ordinary write. Mount point, display name, filesystem and total size
/// answer those questions without pulling in a platform event loop just to
/// compare two lists.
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
