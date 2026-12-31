//! Which Linux paths are user data roots, and which of them the filename index
//! is allowed to crawl.
//!
//! The two questions are one policy on purpose:
//!
//! * **Search scope** ("All locations") is `$HOME` plus writable, block-device
//!   backed data mounts outside the system tree. The root filesystem `/` is
//!   deliberately not a root: on a btrfs install `/`, `/home` and
//!   `/var/cache` share one device, so collapsing by device turned the old
//!   "all volumes" scope into a walk of `/usr` and `/var`, not of user data.
//! * **Index roots** are the same set: [`index_root_for`] maps any query or
//!   browse path up to the data root that contains it and returns `None` for
//!   system paths, so browsing `/usr` or searching `/` never starts a crawl
//!   and inotify tree for the whole system.

use super::mount_info::{MountEntry, MountTable};
use super::sidebar::is_visible_file_system;
use crate::types::path_to_string;
use std::path::{Path, PathBuf};

/// Top-level mount points whose tree is the operating system, not user data.
/// `home` is listed because `$HOME` is the data root, not the whole `/home`
/// mount (which would include every user); `/run/media` is special-cased
/// because udisks2 mounts removable media below `/run`.
const SYSTEM_MOUNT_PREFIXES: &[&str] = &[
    "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib32", "/lib64", "/nix", "/proc", "/root",
    "/run", "/sbin", "/snap", "/sys", "/tmp", "/usr", "/var",
];

/// The user's data roots, in stable order: home first, then mounted data
/// volumes ordered shallowest-first (a parent mount swallows a nested one, so
/// both are not searched twice).
pub(crate) fn data_roots() -> Vec<String> {
    let home = canonical_home();
    let table = MountTable::load();
    data_roots_for(home.as_deref(), table.entries())
}

/// The data root containing `root`, or `None` when `root` is outside every
/// data root (system tree, snapshot, network mount, ...).
///
/// This is the gate [`crate::fs::file_index::ensure`] applies before starting
/// a crawl, and what keeps a subdirectory search under `$HOME` from creating
/// a second index root for that subdirectory.
pub(crate) fn index_root_for(root: &str) -> Option<String> {
    let path = dunce::canonicalize(root).ok()?;
    let home = canonical_home();
    let table = MountTable::load();
    let roots = data_root_paths(home.as_deref(), table.entries());
    roots.into_iter().find_map(|spelled| {
        let canonical = dunce::canonicalize(&spelled).unwrap_or_else(|_| spelled.clone());
        (path == canonical || path.starts_with(&canonical)).then(|| path_to_string(&spelled))
    })
}

fn canonical_home() -> Option<PathBuf> {
    dirs::home_dir()
        .filter(|home| home.is_absolute() && home.is_dir())
        .map(|home| dunce::canonicalize(&home).unwrap_or(home))
}

fn data_roots_for(home: Option<&Path>, mounts: &[MountEntry]) -> Vec<String> {
    data_root_paths(home, mounts)
        .into_iter()
        .map(|path| path_to_string(&path))
        .collect()
}

fn data_root_paths(home: Option<&Path>, mounts: &[MountEntry]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = home.filter(|home| home.is_absolute() && *home != Path::new("/")) {
        roots.push(home.to_path_buf());
    }
    for mount in mounts {
        if is_data_mount(mount) {
            roots.push(mount.mount_point.clone());
        }
    }

    // Stable sort keeps `$HOME` first among equal depths; then a root whose
    // ancestor is already kept is dropped because walking the ancestor crosses
    // the nested mount anyway.
    roots.sort_by_key(|path| path.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if kept
            .iter()
            .any(|parent| root == *parent || root.starts_with(parent))
        {
            continue;
        }
        kept.push(root);
    }
    kept
}

fn is_data_mount(mount: &MountEntry) -> bool {
    if !mount.mount_point.is_absolute() || mount.read_only() {
        return false;
    }
    if !mount.source.starts_with("/dev/") || !is_visible_file_system(&mount.file_system) {
        return false;
    }
    !is_system_mount_point(&mount.mount_point)
}

fn is_system_mount_point(mount_point: &Path) -> bool {
    if mount_point == Path::new("/") {
        return true;
    }
    if mount_point
        .components()
        .any(|component| component.as_os_str() == ".snapshots")
    {
        return true;
    }
    if mount_point.starts_with("/run/media") {
        return false;
    }
    SYSTEM_MOUNT_PREFIXES
        .iter()
        .any(|prefix| mount_point.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(point: &str, file_system: &str, source: &str, options: &str) -> MountEntry {
        MountEntry {
            root: PathBuf::from("/"),
            mount_point: PathBuf::from(point),
            options: options.to_owned(),
            file_system: file_system.to_owned(),
            source: source.to_owned(),
            super_options: String::new(),
        }
    }

    fn sample_mounts() -> Vec<MountEntry> {
        vec![
            mount("/", "btrfs", "/dev/nvme0n1p2", "rw,subvol=/@"),
            mount("/home", "btrfs", "/dev/nvme0n1p2", "rw,subvol=/@home"),
            mount("/usr", "ext4", "/dev/nvme0n1p3", "rw"),
            mount("/boot", "vfat", "/dev/nvme0n1p1", "rw"),
            mount("/mnt/data", "ext4", "/dev/sdb1", "rw"),
            mount("/media/ada/USB", "exfat", "/dev/sdc1", "rw"),
            mount("/run/media/ada/Card", "exfat", "/dev/sdd1", "rw"),
            mount("/mnt/ro", "ext4", "/dev/sde1", "ro"),
            mount("/mnt/nfs", "nfs4", "nas:/export", "rw"),
            mount("/mnt/smb", "cifs", "//nas/share", "rw"),
            mount("/mnt/ssh", "fuse.sshfs", "alice@host:/dir", "rw"),
            mount("/run/user/1000/gvfs", "fuse.gvfsd-fuse", "gvfsd-fuse", "rw"),
            mount("/proc", "proc", "proc", "rw"),
            mount("/mnt/data/.snapshots", "btrfs", "/dev/sdb1", "rw"),
            mount("/mnt/data/nested", "ext4", "/dev/sdf1", "rw"),
        ]
    }

    #[test]
    fn data_roots_cover_home_and_data_mounts_but_not_system_mounts() {
        let roots = data_roots_for(Some(Path::new("/home/ada")), &sample_mounts());
        assert_eq!(
            roots,
            vec![
                "/home/ada",
                "/mnt/data",
                "/media/ada/USB",
                "/run/media/ada/Card"
            ],
            "root btrfs is skipped, /home is represented by $HOME, nested mounts are deduped"
        );
    }

    #[test]
    fn index_root_maps_paths_to_data_roots_and_rejects_system_paths() {
        let mounts = sample_mounts();
        let home = Some(Path::new("/home/ada"));
        let root_of = |path: &str| {
            data_root_paths(home, &mounts)
                .into_iter()
                .find(|root| Path::new(path) == root || Path::new(path).starts_with(root))
                .map(|root| path_to_string(&root))
        };
        assert_eq!(
            root_of("/home/ada/projects/a.rs").as_deref(),
            Some("/home/ada")
        );
        assert_eq!(
            root_of("/mnt/data/photos/a.jpg").as_deref(),
            Some("/mnt/data")
        );
        assert_eq!(root_of("/usr/share/doc/a.txt"), None);
        assert_eq!(root_of("/"), None);
        assert_eq!(root_of("/home/ada2/a.txt"), None);
    }
}
