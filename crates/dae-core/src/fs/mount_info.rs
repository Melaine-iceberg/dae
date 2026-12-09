//! Per-path mount and filesystem-capability facts for display (round 3, step 3).
//!
//! Everything here is read-only and process-local: the mount table comes from
//! `/proc/self/mountinfo` (the `/proc/self/mounts` fallback only when mountinfo
//! cannot be read), capacity comes from `statvfs`, and Snapper snapshots are
//! enumerated by walking `<mount>/.snapshots` — no `findmnt`, `lsblk`,
//! `btrfs` or `snapper` subprocess is ever forked for these facts. A query
//! that fails reports `None`/`Unknown`, never a fabricated "unsupported":
//! capability answers are only as strong as an actual probe result already
//! observed on this mount pair (see `local::operations` reflink registries).
//!
//! Non-Linux platforms keep the types and the pure parsers (so callers compile
//! unchanged) but [`for_path`] is `None` and [`path_is_read_only`] is `false`.

use std::path::{Path, PathBuf};

/// One mountinfo line, decoded. Field order follows
/// `proc_pid_mountinfo(5)`: id, parent, major:minor, root, mount point,
/// options, optional fields, `-`, fstype, source, super options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// Directory inside the mounted filesystem that is the mount root
    /// (`/`, `/@home`, a bind source root, …). Empty path when unknown.
    pub root: PathBuf,
    pub mount_point: PathBuf,
    /// The mount option list (`rw,noatime,…`): the `ro` token decides
    /// read-only state, `subvol=` names a Btrfs subvolume on a fallback row.
    pub options: String,
    pub file_system: String,
    /// The `fs_spec` column: a device node, a mapper path or `tmpfs`/`none`.
    pub source: String,
    /// Filesystem-specific superblock options; Btrfs carries `subvol=` here.
    pub super_options: String,
}

impl MountEntry {
    /// `true` when the mount option list carries the exact `ro` token
    /// (`rw`, `errors=remount-ro` and friends do not count).
    pub fn read_only(&self) -> bool {
        options_read_only(&self.options)
    }

    /// The Btrfs subvolume this mount was taken from, when the mount reports
    /// one (`subvol=/@home`). Other filesystems do not name one.
    pub fn subvolume(&self) -> Option<String> {
        subvolume_from(&self.super_options).or_else(|| subvolume_from(&self.options))
    }
}

/// A three-state answer. `Unknown` means "not probed on this mount yet" and
/// must be shown as such — it is not a euphemism for "unsupported".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Supported,
    Unsupported,
    Unknown,
}

impl Capability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::Supported => "supported",
            Capability::Unsupported => "unsupported",
            Capability::Unknown => "unknown",
        }
    }
}

/// `statvfs` capacity/inode figures. Byte counts use the fundamental block
/// size (falling back to the preferred block size when it is zero), matching
/// `df`. Inode counts are `None` when the filesystem reports none (Btrfs
/// reports `f_files == 0`), which is distinct from a genuine zero free count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceInfo {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub files_total: Option<u64>,
    pub files_free: Option<u64>,
}

/// One browsable Snapper snapshot: the numeric directory under
/// `<mount>/.snapshots` and its `snapshot` tree, which the shell opens like
/// any other directory. Snapshots are never created, deleted or restored
/// from here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SnapshotInfo {
    pub number: u64,
    pub path: PathBuf,
    /// The snapshot directory's mtime, milliseconds since the Unix epoch.
    pub modified_millis: Option<i64>,
}

/// Everything the properties dialog shows about the filesystem holding a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsInfo {
    pub mount_point: PathBuf,
    pub file_system: String,
    pub source: String,
    pub read_only: bool,
    /// The Btrfs subvolume name (`/@home`), when the mount reports one.
    pub subvolume: Option<String>,
    pub space: Option<SpaceInfo>,
    /// Reflink (`FICLONE`) for a copy within this mount, from an actual
    /// earlier clone attempt on this device pair. `Unknown` until one ran.
    pub reflink: Capability,
    /// Read-only Snapper snapshots of this mount, when Snapper is installed
    /// and its directory is readable; empty otherwise.
    pub snapshots: Vec<SnapshotInfo>,
    /// The queried path sits inside `<mount>/.snapshots/<n>/snapshot`.
    pub in_snapshot: bool,
}

/// Mount-table fields are byte strings (paths may be non-UTF-8); on Unix
/// they keep their exact bytes, elsewhere the lossy text is all a display
/// string needs.
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Parse `/proc/self/mountinfo` content. Malformed lines are skipped, in the
/// same spirit as [`super::mounts`]: one odd line must not lose the table.
pub fn parse_mountinfo(bytes: &[u8]) -> Vec<MountEntry> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let fields: Vec<&[u8]> = line
                .split(|byte| byte.is_ascii_whitespace())
                .filter(|field| !field.is_empty())
                .collect();
            // Six fixed fields, any number of optional fields, then `-`.
            let separator = fields.iter().position(|field| *field == b"-")?;
            if separator < 6 || fields.len() < separator + 3 {
                return None;
            }
            Some(MountEntry {
                root: path_from_bytes(unescape_octal(fields[3])),
                mount_point: path_from_bytes(unescape_octal(fields[4])),
                options: String::from_utf8_lossy(fields[5]).into_owned(),
                file_system: String::from_utf8_lossy(fields[separator + 1]).into_owned(),
                source: String::from_utf8_lossy(&unescape_octal(fields[separator + 2]))
                    .into_owned(),
                super_options: String::from_utf8_lossy(fields[separator + 3]).into_owned(),
            })
        })
        .collect()
}

/// Parse `/proc/self/mounts` content into mount entries (fallback when
/// mountinfo is unreadable; no root/super options are available there).
fn parse_mounts(bytes: &[u8]) -> Vec<MountEntry> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let mut fields = line
                .split(|byte| byte.is_ascii_whitespace())
                .filter(|field| !field.is_empty());
            let source = fields.next()?;
            let mount_point = fields.next()?;
            let file_system = fields.next()?;
            let options = fields.next().unwrap_or(b"");
            Some(MountEntry {
                root: PathBuf::from("/"),
                mount_point: path_from_bytes(unescape_octal(mount_point)),
                options: String::from_utf8_lossy(options).into_owned(),
                file_system: String::from_utf8_lossy(&unescape_octal(file_system)).into_owned(),
                source: String::from_utf8_lossy(&unescape_octal(source)).into_owned(),
                super_options: String::new(),
            })
        })
        .collect()
}

/// The mount owning `path`: the longest mount point that is a
/// component-wise prefix of it. Stacked mounts (several entries on one
/// mount point — bind mounts, overlays) resolve to the last entry, which is
/// the topmost one in mountinfo order. A relative `path` matches nothing:
/// callers pass the absolute paths the shell navigates by.
pub fn mount_for_path<'a>(mounts: &'a [MountEntry], path: &Path) -> Option<&'a MountEntry> {
    let mut best: Option<&MountEntry> = None;
    let mut best_depth = 0usize;
    for mount in mounts {
        if !mount.mount_point.is_absolute() || !path.starts_with(&mount.mount_point) {
            continue;
        }
        let depth = mount.mount_point.components().count();
        if best.is_none() || depth >= best_depth {
            best = Some(mount);
            best_depth = depth;
        }
    }
    best
}

fn options_read_only(options: &str) -> bool {
    options.split(',').any(|token| token == "ro")
}

fn subvolume_from(options: &str) -> Option<String> {
    options.split(',').find_map(|token| {
        token
            .strip_prefix("subvol=")
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

/// Pure `statvfs` field conversion, so the block-size fallback and the
/// inode-unknown rule are testable without a mount.
fn space_from_fields(
    blocks: u64,
    bfree: u64,
    bavail: u64,
    files: u64,
    ffree: u64,
    frsize: u64,
    bsize: u64,
) -> SpaceInfo {
    let unit = if frsize > 0 { frsize } else { bsize };
    let (files_total, files_free) = if files > 0 {
        (Some(files), Some(ffree))
    } else {
        (None, None)
    };
    SpaceInfo {
        total_bytes: blocks.saturating_mul(unit),
        free_bytes: bfree.saturating_mul(unit),
        available_bytes: bavail.saturating_mul(unit),
        files_total,
        files_free,
    }
}

/// Whether `path` is inside a Snapper snapshot tree mounted under
/// `mount_point`: `.snapshots/<number>/snapshot[/…]`. The match is on path
/// components, so a user folder literally named `snapshot` elsewhere does
/// not count.
pub fn is_snapshot_browse_path(mount_point: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(mount_point) else {
        return false;
    };
    let mut components = relative.components();
    let named =
        |component: &std::path::Component<'_>, wanted: &str| component.as_os_str() == wanted;
    match (components.next(), components.next(), components.next()) {
        (Some(first), Some(second), Some(third)) => {
            named(&first, ".snapshots")
                && second.as_os_str().to_string_lossy().parse::<u64>().is_ok()
                && named(&third, "snapshot")
        }
        _ => false,
    }
}

/// Snapshots under one `.snapshots` directory: numeric subdirectories that
/// hold a `snapshot` tree, oldest first. An unreadable directory (the usual
/// case for an unprivileged user facing a root-owned `/.snapshots`) yields
/// an empty list, not an error.
pub fn snapshots_in_dir(snapshots_root: &Path) -> Vec<SnapshotInfo> {
    let Ok(entries) = std::fs::read_dir(snapshots_root) else {
        return Vec::new();
    };
    let mut snapshots: Vec<SnapshotInfo> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let number: u64 = entry.file_name().to_string_lossy().parse().ok()?;
            let path = entry.path().join("snapshot");
            if !path.is_dir() {
                return None;
            }
            let modified_millis = std::fs::metadata(&path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|duration| i64::try_from(duration.as_millis()).ok());
            Some(SnapshotInfo {
                number,
                path,
                modified_millis,
            })
        })
        .collect();
    snapshots.sort_by_key(|snapshot| snapshot.number);
    snapshots
}

/// Whether a `snapper` executable is present on `path_var` — a PATH lookup
/// by `stat`, never an execution. The snapshot entries are only offered
/// when the tool that owns them is installed.
fn snapper_binary_in_path(path_var: &std::ffi::OsStr) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::env::split_paths(path_var).any(|dir| {
            let candidate = dir.join("snapper");
            std::fs::metadata(&candidate)
                .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path_var;
        false
    }
}

#[cfg(target_os = "linux")]
fn snapper_binary_present() -> bool {
    std::env::var_os("PATH")
        .map(|path| snapper_binary_in_path(&path))
        .unwrap_or(false)
}

/// The readable Snapper snapshots of `mount_point`, or empty when Snapper
/// is not installed or `<mount>/.snapshots` cannot be read. Listing is by
/// directory walk only; no command is run and nothing is written.
#[cfg(target_os = "linux")]
pub fn snapshots_for_mount(mount_point: &Path) -> Vec<SnapshotInfo> {
    if !snapper_binary_present() {
        return Vec::new();
    }
    snapshots_in_dir(&mount_point.join(".snapshots"))
}

#[cfg(target_os = "linux")]
fn mount_table() -> Vec<MountEntry> {
    if let Ok(bytes) = std::fs::read("/proc/self/mountinfo") {
        let mounts = parse_mountinfo(&bytes);
        if !mounts.is_empty() {
            return mounts;
        }
    }
    std::fs::read("/proc/self/mounts")
        .or_else(|_| std::fs::read("/etc/mtab"))
        .map(|bytes| parse_mounts(&bytes))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn space_for_path(path: &Path) -> Option<SpaceInfo> {
    use std::os::unix::ffi::OsStrExt;

    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and outlives the call; on success
    // `stats` is fully initialized by the call before it is read.
    if unsafe { libc::statvfs(c_path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    Some(space_from_fields(
        stats.f_blocks as u64,
        stats.f_bfree as u64,
        stats.f_bavail as u64,
        stats.f_files as u64,
        stats.f_ffree as u64,
        stats.f_frsize as u64,
        stats.f_bsize as u64,
    ))
}

/// The filesystem facts for `path` on Linux; `None` when no mount owns the
/// path (or off Linux). Reads the mount table and one `statvfs` — callers
/// put this beside other metadata reads, never on the listing path.
pub fn for_path(path: &Path) -> Option<FsInfo> {
    #[cfg(target_os = "linux")]
    {
        let mounts = mount_table();
        let mount = mount_for_path(&mounts, path)?;
        let device = std::fs::metadata(path)
            .map(|metadata| {
                use std::os::unix::fs::MetadataExt;
                metadata.dev()
            })
            .ok();
        Some(FsInfo {
            mount_point: mount.mount_point.clone(),
            file_system: mount.file_system.clone(),
            source: mount.source.clone(),
            read_only: mount.read_only(),
            subvolume: mount.subvolume(),
            space: space_for_path(path),
            reflink: device.map_or(Capability::Unknown, |dev| {
                super::local::reflink_capability_for_pair(dev, dev)
            }),
            snapshots: snapshots_for_mount(&mount.mount_point),
            in_snapshot: is_snapshot_browse_path(&mount.mount_point, path),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}

/// Whether writes under `path` are refused by the mount itself: the owning
/// mount is read-only, or the path is inside a read-only snapshot tree.
/// This is the cheap half of [`for_path`] (mount table only, no `statvfs`,
/// no snapshot walk) for context-menu gating; `false` off Linux and when
/// no mount owns the path.
pub fn path_is_read_only(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mounts = mount_table();
        mount_for_path(&mounts, path).is_some_and(|mount| {
            mount.read_only() || is_snapshot_browse_path(&mount.mount_point, path)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Octal escapes (`\040` space, `\011` tab, `\012` newline, `\134`
/// backslash) in mount-table fields, the same decoding `/proc/self/mounts`
/// parsing in [`super::mounts`] applies to mount points.
fn unescape_octal(field: &[u8]) -> Vec<u8> {
    let mut unescaped = Vec::with_capacity(field.len());
    let mut index = 0;
    while index < field.len() {
        if field[index] == b'\\' && index + 3 < field.len() {
            let digits = &field[index + 1..index + 4];
            if digits.iter().all(|digit| (b'0'..=b'7').contains(digit)) {
                unescaped
                    .push((digits[0] - b'0') * 64 + (digits[1] - b'0') * 8 + (digits[2] - b'0'));
                index += 4;
                continue;
            }
        }
        unescaped.push(field[index]);
        index += 1;
    }
    unescaped
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real-shaped rows from a CachyOS Btrfs install plus a tmpfs, a bind
    // mount with an escaped space, and a read-only mount.
    const SAMPLE: &str = "\
44 1 0:37 /@ / rw,noatime shared:1 - btrfs /dev/mapper/luks-abc rw,compress=zstd:1,ssd,subvolid=256,subvol=/@\n\
45 44 0:38 /@home /home rw,noatime shared:2 - btrfs /dev/mapper/luks-abc rw,compress=zstd:1,subvolid=257,subvol=/@home\n\
46 44 0:9 / /tmp rw,nosuid,nodev shared:3 - tmpfs tmpfs rw,inode64,huge=advise\n\
47 44 0:40 /data /mnt/my\\040disk ro,nosuid shared:4 - ext4 /dev/sda1 ro,errors=remount-ro\n\
48 47 0:40 /sub /home/user/bind rw shared:5 - ext4 /dev/sda1 rw\n";

    fn sample() -> Vec<MountEntry> {
        parse_mountinfo(SAMPLE.as_bytes())
    }

    #[test]
    fn mountinfo_rows_decode_root_options_and_super_options() {
        let mounts = sample();
        assert_eq!(mounts.len(), 5);
        let home = mount_for_path(&mounts, Path::new("/home/user/docs")).unwrap();
        assert_eq!(home.mount_point, Path::new("/home"));
        assert_eq!(home.root, Path::new("/@home"));
        assert_eq!(home.file_system, "btrfs");
        assert_eq!(home.subvolume().as_deref(), Some("/@home"));
        assert!(!home.read_only());
    }

    #[test]
    fn escaped_mount_points_are_unescaped_before_matching() {
        let mounts = sample();
        let mount = mount_for_path(&mounts, Path::new("/mnt/my disk/file")).unwrap();
        assert_eq!(mount.mount_point, Path::new("/mnt/my disk"));
        assert!(mount.read_only(), "the exact `ro` token");
        assert_eq!(mount.source, "/dev/sda1");
    }

    #[test]
    fn longest_prefix_wins_and_is_component_wise() {
        let mounts = sample();
        // The bind mount under /home/user beats /home and /.
        let bind = mount_for_path(&mounts, Path::new("/home/user/bind/x")).unwrap();
        assert_eq!(bind.mount_point, Path::new("/home/user/bind"));
        assert_eq!(bind.root, Path::new("/sub"));
        // /home2 is not under /home.
        let root = mount_for_path(&mounts, Path::new("/home2/x")).unwrap();
        assert_eq!(root.mount_point, Path::new("/"));
        // Relative paths match nothing.
        assert!(mount_for_path(&mounts, Path::new("home/user")).is_none());
        assert!(mount_for_path(&mounts, Path::new("/no/such/root")).is_some());
    }

    #[test]
    fn stacked_mounts_resolve_to_the_last_entry() {
        let rows = "\
1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
2 1 8:2 / / rw - tmpfs tmpfs rw\n";
        let mounts = parse_mountinfo(rows.as_bytes());
        let mount = mount_for_path(&mounts, Path::new("/x")).unwrap();
        assert_eq!(
            mount.file_system, "tmpfs",
            "topmost mount shadows the lower one"
        );
    }

    #[test]
    fn read_only_requires_the_exact_ro_token() {
        assert!(options_read_only("ro,noatime"));
        assert!(options_read_only("noatime,ro"));
        assert!(!options_read_only("rw,noatime"));
        assert!(!options_read_only("rw,errors=remount-ro"));
        assert!(!options_read_only(""));
    }

    #[test]
    fn subvolume_comes_from_super_options_then_options() {
        assert_eq!(
            subvolume_from("rw,subvolid=257,subvol=/@home"),
            Some("/@home".to_owned())
        );
        assert_eq!(subvolume_from("rw,noatime"), None);
        let mounts = parse_mounts(b"/dev/sda1 / ext4 rw,subvol=/@ 0 0\n");
        assert_eq!(mounts[0].subvolume().as_deref(), Some("/@"));
        assert_eq!(mounts[0].root, Path::new("/"));
    }

    #[test]
    fn space_conversion_falls_back_and_marks_unknown_inodes() {
        let space = space_from_fields(100, 40, 30, 0, 0, 0, 4096);
        assert_eq!(space.total_bytes, 100 * 4096);
        assert_eq!(space.available_bytes, 30 * 4096);
        assert_eq!(
            space.files_total, None,
            "f_files == 0 means unreported (Btrfs)"
        );
        let exhausted = space_from_fields(100, 40, 30, 10, 0, 512, 4096);
        assert_eq!(exhausted.total_bytes, 100 * 512, "frsize wins over bsize");
        assert_eq!(exhausted.files_free, Some(0), "exhausted is a real zero");
    }

    #[test]
    fn snapshot_browse_paths_match_only_the_snapper_layout() {
        let mount = Path::new("/");
        assert!(is_snapshot_browse_path(
            mount,
            Path::new("/.snapshots/3/snapshot")
        ));
        assert!(is_snapshot_browse_path(
            mount,
            Path::new("/.snapshots/3/snapshot/home/user")
        ));
        assert!(!is_snapshot_browse_path(mount, Path::new("/.snapshots/3")));
        assert!(!is_snapshot_browse_path(
            mount,
            Path::new("/.snapshots/abc/snapshot")
        ));
        assert!(!is_snapshot_browse_path(
            Path::new("/home"),
            Path::new("/home/user/snapshot")
        ));
        assert!(!is_snapshot_browse_path(mount, Path::new("/home/user")));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn snapshot_enumeration_keeps_only_numeric_snapshot_trees() {
        let root =
            std::env::temp_dir().join(format!("dae-mount-info-snapshots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["3", "1", "12"] {
            std::fs::create_dir_all(root.join(name).join("snapshot")).unwrap();
        }
        std::fs::create_dir_all(root.join("2")).unwrap(); // no snapshot tree
        std::fs::create_dir_all(root.join("info")).unwrap(); // not numeric
        std::fs::write(root.join("4"), b"not a directory").unwrap();

        let snapshots = snapshots_in_dir(&root);
        let numbers: Vec<u64> = snapshots.iter().map(|s| s.number).collect();
        assert_eq!(numbers, [1, 3, 12]);
        assert_eq!(snapshots[0].path, root.join("1").join("snapshot"));
        assert!(
            snapshots[0]
                .modified_millis
                .is_some_and(|millis| millis > 0)
        );

        let missing = snapshots_in_dir(&root.join("does-not-exist"));
        assert!(missing.is_empty(), "unreadable means empty, never an error");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn snapper_lookup_needs_an_executable_file_on_path() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("dae-mount-info-snapper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let binary = root.join("snapper");
        std::fs::write(&binary, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            !snapper_binary_in_path(root.as_os_str()),
            "a non-executable file named snapper is not an installed tool"
        );
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(snapper_binary_in_path(root.as_os_str()));
        assert!(!snapper_binary_in_path(
            Path::new("/nonexistent-dir").as_os_str()
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Cross-check against `findmnt`/`df` on the test machine; run manually
    /// with `--ignored --nocapture` and compare to the sampled tool output
    /// recorded in the round-3 doc. Tolerant of any host: it only prints.
    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "prints live mount facts for comparison with findmnt/df"]
    fn a_mount_info_matches_system_tools() {
        for path in ["/", "/home", "/tmp"] {
            match for_path(Path::new(path)) {
                Some(info) => eprintln!(
                    "{path}: mount={} fs={} source={} ro={} subvol={:?} reflink={} space={:?} snapshots={} in_snapshot={}",
                    info.mount_point.display(),
                    info.file_system,
                    info.source,
                    info.read_only,
                    info.subvolume,
                    info.reflink.as_str(),
                    info.space,
                    info.snapshots.len(),
                    info.in_snapshot,
                ),
                None => eprintln!("{path}: no mount"),
            }
        }
        eprintln!("snapper present: {}", snapper_binary_present());
        eprintln!(
            "snapshots at /: {:?}",
            snapshots_for_mount(Path::new("/"))
                .iter()
                .map(|s| s.number)
                .collect::<Vec<_>>()
        );
    }
}
