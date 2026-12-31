//! Per-path mount and filesystem-capability facts for display (round 3, step 3),
//! plus the Snapper snapshot write operations behind the filesystem tab.
//!
//! The facts are read-only and process-local: the mount table comes from
//! `/proc/self/mountinfo` (the `/proc/self/mounts` fallback only when mountinfo
//! cannot be read), capacity comes from `statvfs`, and Snapper snapshots are
//! enumerated by walking `<mount>/.snapshots` — no `findmnt`, `lsblk` or
//! `btrfs` subprocess is ever forked for these facts. A query
//! that fails reports `None`/`Unknown`, never a fabricated "unsupported":
//! capability answers are only as strong as an actual probe result already
//! observed on this mount pair (see `local::operations` reflink registries).
//!
//! Writes are the one deliberate exception: creating, deleting or rolling
//! back a snapshot runs the `snapper` CLI. snapperd itself does no polkit
//! authorization (only a config's `ALLOW_USERS`/`ALLOW_GROUPS`, else
//! `No permissions.`), so the D-Bus attempt falls back to
//! `pkexec snapper --no-dbus …` for the system prompt when denied; as
//! root it goes straight to `--no-dbus`. Everything is argv-built and
//! validated — config name, snapshot number, description — before any
//! process is forked, and the config governing a path is resolved here from
//! `/etc/snapper/configs`, never trusted from the caller.
//!
//! The module is compiled on every platform so the property page and sidebar
//! can query it; only Linux has a runtime implementation. Tests still exercise
//! the parsers on the other hosts, hence the allowance is scoped to non-test
//! builds off Linux.
#![cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]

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
/// any other directory. Creating, deleting and rolling back snapshots goes
/// through the `snapper` write operations at the bottom of this module.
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
    /// The Snapper config governing this mount (`root` for `SUBVOLUME="/"`),
    /// when Snapper is installed and a config in `/etc/snapper/configs`
    /// matches the mount's subvolume (or mount point). This is what enables
    /// the filesystem tab's create/delete/rollback actions; `None` on
    /// non-Linux, without Snapper, or when no config governs the mount.
    pub snapper_config: Option<String>,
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
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            // Split on single spaces without dropping empty fields: the kernel
            // emits `- <fstype>  <super_options>` when a mount source is empty
            // (seen on tmpfs/proc inside namespaces).
            let fields: Vec<&[u8]> = line.split(|byte| *byte == b' ').collect();
            // Six fixed fields, any number of optional fields, `-`, fstype,
            // source, and super_options.
            let separator = fields.iter().position(|field| *field == b"-")?;
            if separator < 6 || fields.len() < separator + 4 {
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

/// An executable named `name` on `path_var`, if any — a PATH lookup by
/// `stat`, never an execution.
#[cfg(target_os = "linux")]
fn executable_in_path(path_var: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_var).find_map(|dir| {
        let candidate = dir.join(name);
        std::fs::metadata(&candidate)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .then_some(candidate)
    })
}

/// The `snapper` executable on `path_var`, if any. Snapshot entries are
/// only offered when the tool that owns them is installed, and write
/// operations run this exact binary.
#[cfg(target_os = "linux")]
fn snapper_binary_path_in(path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    executable_in_path(path_var, "snapper")
}

#[cfg(target_os = "linux")]
fn pkexec_binary_path() -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| executable_in_path(&path, "pkexec"))
}

/// Whether a `snapper` executable is present on `path_var` — a PATH lookup
/// by `stat`, never an execution. The snapshot entries are only offered
/// when the tool that owns them is installed.
fn snapper_binary_in_path(path_var: &std::ffi::OsStr) -> bool {
    #[cfg(target_os = "linux")]
    {
        snapper_binary_path_in(path_var).is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path_var;
        false
    }
}

#[cfg(target_os = "linux")]
fn snapper_binary_path() -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| snapper_binary_path_in(&path))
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

/// One Snapper config: the file name under `/etc/snapper/configs` and the
/// subvolume it snapshots. World-readable by design, so resolution needs no
/// privilege and no subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapperConfig {
    pub name: String,
    pub subvolume: PathBuf,
}

/// Config names become a `snapper -c <name>` argument, so they must be a
/// single path-safe token: no separators, no whitespace, no dot-specials.
pub fn valid_snapper_config_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn subvolume_from_config_text(text: &str) -> Option<PathBuf> {
    for line in text.lines() {
        let Some(value) = line.trim().strip_prefix("SUBVOLUME=") else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// Every config in one `/etc/snapper/configs` directory, sorted by name.
/// Entries that are not regular files, have an unusable name, or carry no
/// `SUBVOLUME=` are skipped; an unreadable directory yields an empty list.
pub fn snapper_configs_in_dir(dir: &Path) -> Vec<SnapperConfig> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut configs: Vec<SnapperConfig> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_snapper_config_name(&name) || !entry.metadata().ok()?.is_file() {
                return None;
            }
            let text = std::fs::read_to_string(entry.path()).ok()?;
            Some(SnapperConfig {
                subvolume: subvolume_from_config_text(&text)?,
                name,
            })
        })
        .collect();
    configs.sort_by(|a, b| a.name.cmp(&b.name));
    configs
}

/// The config governing `mount`: exact subvolume match first (the usual
/// `root` → `/@` pairing), then mount-point equality. `None` when no config
/// snapshots this mount — writes through Snapper are then not offered.
pub fn snapper_config_for_mount(mount: &MountEntry, configs: &[SnapperConfig]) -> Option<String> {
    if let Some(subvolume) = mount.subvolume() {
        if let Some(config) = configs
            .iter()
            .find(|config| config.subvolume == Path::new(&subvolume))
        {
            return Some(config.name.clone());
        }
    }
    configs
        .iter()
        .find(|config| config.subvolume == mount.mount_point)
        .map(|config| config.name.clone())
}

/// Whether a mount has Snapper support (either a matching config or readable snapshots).
pub fn has_snapper_support_with(
    mount: &MountEntry,
    configs: &[SnapperConfig],
    snapshots: &[SnapshotInfo],
) -> bool {
    snapper_config_for_mount(mount, configs).is_some() || !snapshots.is_empty()
}

/// True when `path`'s mount has a Snapper config or readable snapshots.
pub fn has_snapper_support(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        if !snapper_binary_present() {
            return false;
        }
        let mounts = mount_table();
        let Some(mount) = mount_for_path(&mounts, path) else {
            return false;
        };
        let configs = snapper_configs();
        let snapshots = snapshots_for_mount(&mount.mount_point);
        has_snapper_support_with(mount, &configs, &snapshots)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// True when Snapper is installed and at least one config or readable snapshot tree exists.
pub fn any_snapper_support() -> bool {
    #[cfg(target_os = "linux")]
    {
        if !snapper_binary_present() {
            return false;
        }
        if !snapper_configs().is_empty() {
            return true;
        }
        mount_table()
            .iter()
            .any(|mount| !snapshots_for_mount(&mount.mount_point).is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn snapper_configs() -> Vec<SnapperConfig> {
    snapper_configs_in_dir(Path::new("/etc/snapper/configs"))
}

/// One Snapper write operation. `Create` makes a read-only `single`
/// snapshot; `Rollback` is Snapper's restore: it records the chosen
/// snapshot as the default (a new writable snapshot) without touching the
/// running system, effective from the next boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapperOp {
    Create { description: String },
    Delete { number: u64 },
    Rollback { number: u64 },
}

const MAX_SNAPSHOT_DESCRIPTION_CHARS: usize = 200;

fn sanitize_snapshot_description(
    description: &str,
) -> Result<String, crate::error::FileSystemError> {
    let description = description.trim();
    if description.chars().count() > MAX_SNAPSHOT_DESCRIPTION_CHARS
        || description.chars().any(|c| c.is_control())
    {
        return Err(crate::error::FileSystemError::InvalidInput(format!(
            "Invalid snapshot description (max {MAX_SNAPSHOT_DESCRIPTION_CHARS} characters, no control characters)"
        )));
    }
    Ok(description.to_owned())
}

/// Snapshot 0 is the running system itself, never a deletable/rollable
/// snapshot, so every numbered operation refuses it here, before any fork.
fn validate_snapshot_number(number: u64) -> Result<u64, crate::error::FileSystemError> {
    if number == 0 {
        return Err(crate::error::FileSystemError::InvalidInput(
            "Snapshot number 0 is the running system, not a snapshot".into(),
        ));
    }
    Ok(number)
}

/// The `snapper` argv for one operation. `-c <config>` (and `--no-dbus` when
/// already root) are global options, so they precede the subcommand. Pure
/// and validated — the test surface for everything a write can do.
pub fn snapper_command_args(
    config: &str,
    op: &SnapperOp,
    no_dbus: bool,
) -> Result<Vec<String>, crate::error::FileSystemError> {
    use crate::error::FileSystemError;
    if !valid_snapper_config_name(config) {
        return Err(FileSystemError::InvalidInput(format!(
            "Invalid Snapper config name: {config:?}"
        )));
    }
    let mut args = vec!["-c".to_owned(), config.to_owned()];
    if no_dbus {
        args.push("--no-dbus".to_owned());
    }
    match op {
        SnapperOp::Create { description } => {
            let description = sanitize_snapshot_description(description)?;
            args.extend([
                "create".to_owned(),
                "--type".to_owned(),
                "single".to_owned(),
                "--read-only".to_owned(),
                "--print-number".to_owned(),
            ]);
            if !description.is_empty() {
                args.push("--description".to_owned());
                args.push(description);
            }
        }
        SnapperOp::Delete { number } => {
            args.push("delete".to_owned());
            args.push(validate_snapshot_number(*number)?.to_string());
        }
        SnapperOp::Rollback { number } => {
            args.extend(["rollback".to_owned(), "--print-number".to_owned()]);
            args.push(validate_snapshot_number(*number)?.to_string());
        }
    }
    Ok(args)
}

fn run_snapper_binary(
    binary: &Path,
    args: &[String],
) -> Result<String, crate::error::FileSystemError> {
    use crate::error::FileSystemError;
    let output = std::process::Command::new(binary)
        .args(args)
        // snapper localizes its messages (e.g. zh_CN prints 无权限。 for
        // "No permissions."); pinning C keeps the permission-denied
        // detection in `execute_snapper` deterministic across locales.
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| {
            FileSystemError::Io(format!("Failed to run {}: {error}", binary.display()))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        return Err(FileSystemError::Io(if stderr.is_empty() {
            format!("snapper exited with {}", output.status)
        } else {
            format!("snapper exited with {}: {stderr}", output.status)
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// snapperd does no polkit authorization of its own: it only honors a
/// config's `ALLOW_USERS`/`ALLOW_GROUPS` (plus root) and otherwise makes
/// the CLI print `No permissions.` — verified against this distro's
/// snapperd, which contains no polkit action at all. Authorization is
/// therefore checked before any work happens, which makes one retry
/// through `pkexec --no-dbus` safe: a denied first attempt created,
/// deleted and rolled back nothing.
fn snapper_permission_denied(error: &crate::error::FileSystemError) -> bool {
    // `LC_ALL=C` on the child makes this the English text, but match the
    // zh_CN wording too in case a snapper build ignores the locale pin.
    matches!(error, crate::error::FileSystemError::Io(message) if message.contains("No permissions") || message.contains("无权限"))
}

/// The argv `pkexec` runs: the absolute snapper path first (pkexec
/// requires it), then snapper's own globally-prefixed args in
/// `--no-dbus` form.
#[cfg(target_os = "linux")]
fn pkexec_snapper_argv(
    snapper: &Path,
    config: &str,
    op: &SnapperOp,
) -> Result<Vec<String>, crate::error::FileSystemError> {
    let mut args = vec![snapper.to_string_lossy().into_owned()];
    args.extend(snapper_command_args(config, op, true)?);
    Ok(args)
}

/// pkexec exits 126 when authentication fails or no agent answers, 127 on
/// other exec errors; its stderr says `Not authorized` in the same cases.
/// Either way the actionable fact is the same, so say it in the error.
fn with_pkexec_hint(message: String) -> String {
    if message.contains("Not authorized")
        || message.contains("exit status: 126")
        || message.contains("exit status: 127")
    {
        format!(
            "{message} (no polkit authentication agent answered — launch dae from within \
             your graphical desktop session, or add your user to ALLOW_USERS in the \
             Snapper config)"
        )
    } else {
        message
    }
}

/// Run one Snapper operation: as root directly with `--no-dbus`; otherwise
/// via snapperd first (passwordless when the config's allow-list covers
/// this user), falling back to `pkexec` (the system polkit prompt) when
/// snapperd denies permission.
#[cfg(target_os = "linux")]
fn execute_snapper(
    snapper: &Path,
    pkexec: Option<&Path>,
    config: &str,
    op: &SnapperOp,
    no_dbus: bool,
) -> Result<String, crate::error::FileSystemError> {
    use crate::error::FileSystemError;
    if no_dbus {
        let args = snapper_command_args(config, op, true)?;
        return run_snapper_binary(snapper, &args);
    }
    let args = snapper_command_args(config, op, false)?;
    match run_snapper_binary(snapper, &args) {
        Ok(stdout) => Ok(stdout),
        Err(error) if snapper_permission_denied(&error) => match pkexec {
            Some(pkexec) => {
                let args = pkexec_snapper_argv(snapper, config, op)?;
                run_snapper_binary(pkexec, &args).map_err(|error| match error {
                    FileSystemError::Io(message) => FileSystemError::Io(with_pkexec_hint(message)),
                    other => other,
                })
            }
            None => Err(FileSystemError::Io(format!(
                "{error} (pkexec is not installed, so administrator authorization \
                 cannot be requested)"
            ))),
        },
        Err(error) => Err(error),
    }
}

/// The snapshot number `snapper --print-number` reported (last numeric
/// line); other chatter on stdout must not break the parse.
fn parse_printed_number(stdout: &str) -> Result<u64, crate::error::FileSystemError> {
    stdout
        .lines()
        .rev()
        .find_map(|line| line.trim().parse::<u64>().ok())
        .filter(|number| *number > 0)
        .ok_or_else(|| {
            crate::error::FileSystemError::Io(format!(
                "snapper did not report a snapshot number: {}",
                stdout.trim()
            ))
        })
}

#[cfg(target_os = "linux")]
fn snapper_no_dbus() -> bool {
    // SAFETY: geteuid takes no arguments and cannot fail.
    (unsafe { libc::geteuid() }) == 0
}

/// Resolve everything a write needs for `path`, refusing the shapes that
/// must never reach `snapper`: unowned/read-only mounts, paths inside a
/// snapshot tree, mounts no config governs, and a missing `snapper`.
#[cfg(target_os = "linux")]
fn snapper_write_target(path: &Path) -> Result<(String, PathBuf), crate::error::FileSystemError> {
    use crate::error::FileSystemError;
    let mounts = mount_table();
    let mount = mount_for_path(&mounts, path)
        .ok_or_else(|| FileSystemError::NotFound(format!("No mount owns {}", path.display())))?;
    if mount.read_only() {
        return Err(FileSystemError::PermissionDenied(format!(
            "Mount {} is read-only",
            mount.mount_point.display()
        )));
    }
    if is_snapshot_browse_path(&mount.mount_point, path) {
        return Err(FileSystemError::PermissionDenied(
            "Snapshots are managed from the live system, not from inside a snapshot".into(),
        ));
    }
    let config = snapper_config_for_mount(mount, &snapper_configs()).ok_or_else(|| {
        FileSystemError::Unsupported(format!(
            "No Snapper config governs {}",
            mount.mount_point.display()
        ))
    })?;
    let binary = snapper_binary_path()
        .ok_or_else(|| FileSystemError::Unsupported("snapper is not installed".into()))?;
    Ok((config, binary))
}

#[cfg(target_os = "linux")]
fn run_snapper_op(path: &Path, op: &SnapperOp) -> Result<String, crate::error::FileSystemError> {
    let (config, binary) = snapper_write_target(path)?;
    let no_dbus = snapper_no_dbus();
    let pkexec = (!no_dbus).then(pkexec_binary_path).flatten();
    execute_snapper(&binary, pkexec.as_deref(), &config, op, no_dbus)
}

#[cfg(not(target_os = "linux"))]
fn run_snapper_op(path: &Path, op: &SnapperOp) -> Result<String, crate::error::FileSystemError> {
    let _ = (path, op);
    Err(crate::error::FileSystemError::Unsupported(
        "Snapper snapshots are Linux-only".into(),
    ))
}

/// Create a read-only snapshot of the filesystem holding `path`; returns
/// the new snapshot number. Authorization: passwordless when the config's
/// `ALLOW_USERS`/`ALLOW_GROUPS` covers this user (snapperd D-Bus mode),
/// otherwise one `pkexec` prompt from the desktop's polkit agent — never
/// a password typed into this app. See `execute_snapper`.
pub fn create_snapshot(
    path: &Path,
    description: &str,
) -> Result<u64, crate::error::FileSystemError> {
    let description = sanitize_snapshot_description(description)?;
    let stdout = run_snapper_op(path, &SnapperOp::Create { description })?;
    parse_printed_number(&stdout)
}

/// Delete snapshot `number` of the filesystem holding `path`.
pub fn delete_snapshot(path: &Path, number: u64) -> Result<(), crate::error::FileSystemError> {
    validate_snapshot_number(number)?;
    run_snapper_op(path, &SnapperOp::Delete { number })?;
    Ok(())
}

/// Restore snapshot `number` as the default snapshot of the filesystem
/// holding `path` (`snapper rollback`). The running system is not modified;
/// the restored snapshot becomes the default from the next boot. Returns
/// the number of the new writable snapshot Snapper creates for that.
pub fn rollback_snapshot(path: &Path, number: u64) -> Result<u64, crate::error::FileSystemError> {
    validate_snapshot_number(number)?;
    let stdout = run_snapper_op(path, &SnapperOp::Rollback { number })?;
    parse_printed_number(&stdout)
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
            snapper_config: snapper_binary_present()
                .then(|| snapper_config_for_mount(mount, &snapper_configs()))
                .flatten(),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}

/// One parsed snapshot of the process's mount table, for callers that answer
/// several paths in one refresh (the sidebar's volume rows).
///
/// [`for_path`] re-reads the table per call because the properties dialog asks
/// about one path; a sidebar refresh used to do that for every mounted volume
/// and also paid `statvfs`, snapshot enumeration and a Snapper probe only to
/// keep `read_only || in_snapshot`. Loading once and asking every path here
/// keeps the single mount-table parse.
#[derive(Debug, Clone, Default)]
pub struct MountTable {
    mounts: Vec<MountEntry>,
}

impl MountTable {
    /// Reads `/proc/self/mountinfo` (or its fallback) once.
    pub fn load() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self {
                mounts: mount_table(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self { mounts: Vec::new() }
        }
    }

    /// The parsed mount entries this snapshot holds, for the Linux data-root
    /// policy (`search_roots`). Empty off Linux.
    pub(crate) fn entries(&self) -> &[MountEntry] {
        &self.mounts
    }

    /// Whether writes under `path` are refused by the mount itself: the owning
    /// mount is read-only, or the path is inside a snapshot tree.
    pub fn path_is_read_only(&self, path: &Path) -> bool {
        #[cfg(target_os = "linux")]
        {
            mount_for_path(&self.mounts, path).is_some_and(|mount| {
                mount.read_only() || is_snapshot_browse_path(&mount.mount_point, path)
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            false
        }
    }
}

/// Whether writes under `path` are refused by the mount itself: the owning
/// mount is read-only, or the path is inside a read-only snapshot tree.
/// This is the cheap half of [`for_path`] (mount table only, no `statvfs`,
/// no snapshot walk) for context-menu gating; `false` off Linux and when
/// no mount owns the path.
pub fn path_is_read_only(path: &Path) -> bool {
    MountTable::load().path_is_read_only(path)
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

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn escaped_mount_points_are_unescaped_before_matching() {
        let mounts = sample();
        let mount = mount_for_path(&mounts, Path::new("/mnt/my disk/file")).unwrap();
        assert_eq!(mount.mount_point, Path::new("/mnt/my disk"));
        assert!(mount.read_only(), "the exact `ro` token");
        assert_eq!(mount.source, "/dev/sda1");
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn mountinfo_handles_empty_source_and_skips_truncated_rows() {
        let rows = "\
542 39 0:160 / / ro,relatime - tmpfs  rw,uid=1000\n\
543 39 0:161 / /short rw - ext4 /dev/sda1\n";
        let mounts = parse_mountinfo(rows.as_bytes());
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].mount_point, Path::new("/"));
        assert_eq!(mounts[0].file_system, "tmpfs");
        assert_eq!(mounts[0].source, "");
        assert_eq!(mounts[0].super_options, "rw,uid=1000");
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
                    "{path}: mount={} fs={} source={} ro={} subvol={:?} reflink={} space={:?} snapshots={} in_snapshot={} snapper_config={:?}",
                    info.mount_point.display(),
                    info.file_system,
                    info.source,
                    info.read_only,
                    info.subvolume,
                    info.reflink.as_str(),
                    info.space,
                    info.snapshots.len(),
                    info.in_snapshot,
                    info.snapper_config,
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

    #[test]
    fn snapper_config_names_are_single_safe_tokens() {
        for valid in ["root", "home-config", "a.b_c9"] {
            assert!(valid_snapper_config_name(valid), "{valid}");
        }
        for invalid in ["", ".", "..", "a/b", "a\\b", "a b", "-c", "a:b"] {
            assert!(!valid_snapper_config_name(invalid), "{invalid:?}");
        }
    }

    #[test]
    fn snapper_config_dir_parses_subvolumes_and_skips_the_rest() {
        let root =
            std::env::temp_dir().join(format!("dae-mount-info-configs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("root"),
            "# subvolume to snapshot\nSUBVOLUME=\"/@\"\nFSTYPE=\"btrfs\"\n",
        )
        .unwrap();
        std::fs::write(root.join("home"), "SUBVOLUME=/@home\n").unwrap();
        std::fs::write(root.join("broken"), "FSTYPE=\"btrfs\"\n").unwrap();
        std::fs::write(root.join("bad name"), "SUBVOLUME=\"/@x\"\n").unwrap();
        std::fs::create_dir_all(root.join("nested")).unwrap();

        let configs = snapper_configs_in_dir(&root);
        let names: Vec<&str> = configs.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["home", "root"]);
        assert_eq!(configs[1].subvolume, Path::new("/@"));
        assert!(snapper_configs_in_dir(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn snapper_config_resolution_prefers_subvolume_then_mount_point() {
        let mounts = sample();
        let configs = vec![
            SnapperConfig {
                name: "root".into(),
                subvolume: PathBuf::from("/@"),
            },
            SnapperConfig {
                name: "home".into(),
                subvolume: PathBuf::from("/home"),
            },
            SnapperConfig {
                name: "at-home".into(),
                subvolume: PathBuf::from("/@home"),
            },
        ];
        let root_mount = mount_for_path(&mounts, Path::new("/etc")).unwrap();
        assert_eq!(
            snapper_config_for_mount(root_mount, &configs).as_deref(),
            Some("root")
        );
        // /@home (subvolume) beats /home (mount point) for the home mount.
        let home_mount = mount_for_path(&mounts, Path::new("/home/user")).unwrap();
        assert_eq!(
            snapper_config_for_mount(home_mount, &configs).as_deref(),
            Some("at-home")
        );
        let tmp_mount = mount_for_path(&mounts, Path::new("/tmp")).unwrap();
        assert_eq!(snapper_config_for_mount(tmp_mount, &configs), None);
    }

    #[test]
    fn snapper_argv_places_global_options_before_the_subcommand() {
        let create = snapper_command_args(
            "root",
            &SnapperOp::Create {
                description: "before upgrade".into(),
            },
            false,
        )
        .unwrap();
        assert_eq!(
            create,
            [
                "-c",
                "root",
                "create",
                "--type",
                "single",
                "--read-only",
                "--print-number",
                "--description",
                "before upgrade"
            ]
        );
        // No description: the flag is omitted entirely, never passed empty.
        let bare = snapper_command_args(
            "root",
            &SnapperOp::Create {
                description: "  ".into(),
            },
            true,
        )
        .unwrap();
        assert_eq!(bare[0..3], ["-c", "root", "--no-dbus"]);
        assert!(!bare.iter().any(|arg| arg == "--description"));
        let delete = snapper_command_args("root", &SnapperOp::Delete { number: 7 }, false).unwrap();
        assert_eq!(delete, ["-c", "root", "delete", "7"]);
        let rollback =
            snapper_command_args("root", &SnapperOp::Rollback { number: 7 }, false).unwrap();
        assert_eq!(rollback, ["-c", "root", "rollback", "--print-number", "7"]);
    }

    #[test]
    fn snapper_argv_rejects_unsafe_inputs_before_any_fork() {
        for config in ["", "../root", "a b", "-c"] {
            assert!(
                snapper_command_args(config, &SnapperOp::Delete { number: 1 }, false).is_err(),
                "config {config:?}"
            );
        }
        // 0 is the running system, never a deletable/rollable snapshot.
        assert!(snapper_command_args("root", &SnapperOp::Delete { number: 0 }, false).is_err());
        assert!(snapper_command_args("root", &SnapperOp::Rollback { number: 0 }, false).is_err());
        assert!(validate_snapshot_number(0).is_err());
        let newline = SnapperOp::Create {
            description: "one\ntwo".into(),
        };
        assert!(snapper_command_args("root", &newline, false).is_err());
        let long = SnapperOp::Create {
            description: "x".repeat(201),
        };
        assert!(snapper_command_args("root", &long, false).is_err());
    }

    #[test]
    fn printed_number_is_the_last_numeric_line() {
        assert_eq!(parse_printed_number("42\n").unwrap(), 42);
        assert_eq!(
            parse_printed_number("Creating snapshot...\n7\n").unwrap(),
            7
        );
        assert!(parse_printed_number("no number here\n").is_err());
        assert!(parse_printed_number("0\n").is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn snapper_runner_executes_the_binary_and_surfaces_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("dae-mount-info-runner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let record = root.join("argv.txt");
        let script = root.join("snapper");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\necho 42\n",
                record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let args = snapper_command_args(
            "root",
            &SnapperOp::Create {
                description: String::new(),
            },
            false,
        )
        .unwrap();
        let stdout = run_snapper_binary(&script, &args).unwrap();
        assert_eq!(parse_printed_number(&stdout).unwrap(), 42);
        let recorded = std::fs::read_to_string(&record).unwrap();
        assert_eq!(recorded.lines().collect::<Vec<_>>(), args);

        std::fs::write(&script, "#!/bin/sh\necho 'No permissions.' >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = run_snapper_binary(&script, &args).unwrap_err();
        assert!(
            error.to_string().contains("No permissions."),
            "stderr must ride along: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn pkexec_argv_puts_the_absolute_snapper_path_first() {
        let argv = pkexec_snapper_argv(
            Path::new("/usr/bin/snapper"),
            "root",
            &SnapperOp::Delete { number: 3 },
        )
        .unwrap();
        assert_eq!(
            argv,
            ["/usr/bin/snapper", "-c", "root", "--no-dbus", "delete", "3"]
        );
    }

    #[test]
    fn permission_denied_and_pkexec_hint_detection() {
        use crate::error::FileSystemError;
        let denied =
            FileSystemError::Io("snapper exited with exit status: 1: No permissions.".into());
        assert!(snapper_permission_denied(&denied));
        // zh_CN locale wording (snapper before the LC_ALL=C pin existed).
        let denied_zh = FileSystemError::Io("snapper exited with exit status: 1: 无权限。".into());
        assert!(snapper_permission_denied(&denied_zh));
        let other = FileSystemError::Io("snapper exited with exit status: 1: boom".into());
        assert!(!snapper_permission_denied(&other));
        assert!(
            with_pkexec_hint("pkexec exited with exit status: 126".into())
                .contains("polkit authentication agent")
        );
        assert!(
            with_pkexec_hint("Error executing command as another user: Not authorized".into())
                .contains("ALLOW_USERS")
        );
        assert_eq!(with_pkexec_hint("plain failure".into()), "plain failure");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn execute_snapper_falls_back_to_pkexec_when_snapperd_denies() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("dae-mount-info-pkexec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let record = root.join("pkexec-argv.txt");
        // Fake snapper: allows --no-dbus (root/pkexec path) or an explicit
        // allow marker in the environment, denies everything else the way
        // snapperd does for a user outside ALLOW_USERS.
        let snapper = root.join("snapper");
        std::fs::write(
            &snapper,
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = \"--no-dbus\" ] && { echo 42; exit 0; }; done\n\
             [ \"$DAE_FAKE_ALLOW\" = \"1\" ] && { echo 42; exit 0; }\n\
             echo 'No permissions.' >&2; exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&snapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pkexec = root.join("pkexec");
        std::fs::write(
            &pkexec,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nDAE_FAKE_ALLOW=1 exec \"$@\"\n",
                record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&pkexec, std::fs::Permissions::from_mode(0o755)).unwrap();

        let op = SnapperOp::Create {
            description: String::new(),
        };
        // D-Bus denied -> pkexec retry succeeds and ran snapper absolute.
        let stdout = execute_snapper(&snapper, Some(&pkexec), "root", &op, false).unwrap();
        assert_eq!(parse_printed_number(&stdout).unwrap(), 42);
        let recorded = std::fs::read_to_string(&record).unwrap();
        let recorded: Vec<&str> = recorded.lines().collect();
        assert_eq!(recorded[0], snapper.to_string_lossy());
        assert_eq!(recorded[1], "-c");
        assert!(recorded.contains(&"--no-dbus") && recorded.contains(&"create"));
        // No pkexec available -> the denial surfaces with guidance.
        let error = execute_snapper(&snapper, None, "root", &op, false).unwrap_err();
        assert!(error.to_string().contains("No permissions"), "{error}");
        assert!(
            error.to_string().contains("pkexec is not installed"),
            "{error}"
        );
        // Root path: straight --no-dbus, no pkexec involved.
        let stdout = execute_snapper(&snapper, None, "root", &op, true).unwrap();
        assert_eq!(parse_printed_number(&stdout).unwrap(), 42);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn mount_table_snapshot_answers_read_only_paths() {
        let table = MountTable { mounts: sample() };
        assert!(table.path_is_read_only(Path::new("/mnt/my disk/file")));
        assert!(!table.path_is_read_only(Path::new("/home/user/docs")));
        assert!(table.path_is_read_only(Path::new("/.snapshots/3/snapshot/home")));
        assert!(!table.path_is_read_only(Path::new("/home/user/bind/x")));
    }

    /// Measures what the sidebar refresh used to pay per mounted volume: a
    /// full [`for_path`] (mount table read, `statvfs`, snapshot walk, Snapper
    /// probe) only to read `read_only || in_snapshot`.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture \
    ///   reports_sidebar_read_only_resolution_cost
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints per-volume for_path vs one-table read-only resolution cost"]
    fn reports_sidebar_read_only_resolution_cost() {
        use std::hint::black_box;
        use std::time::Instant;

        let paths: Vec<PathBuf> = ["/", "/home", "/tmp", "/var", "/usr", "/etc", "/opt", "/run"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        // Warm the PATH/cache globals before timing.
        let _ = for_path(&paths[0]);

        let mut old_samples = Vec::new();
        let mut new_samples = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            let flags: Vec<bool> = paths
                .iter()
                .map(|path| for_path(path).is_some_and(|info| info.read_only || info.in_snapshot))
                .collect();
            old_samples.push(started.elapsed());
            black_box(flags);

            let started = Instant::now();
            let table = MountTable::load();
            let flags: Vec<bool> = paths
                .iter()
                .map(|path| table.path_is_read_only(path))
                .collect();
            new_samples.push(started.elapsed());
            black_box(flags);
        }
        old_samples.sort_unstable();
        new_samples.sort_unstable();
        let median = |samples: &[std::time::Duration]| samples[samples.len() / 2];
        println!(
            "volumes={} per_path_for_path={:?} one_table={:?}",
            paths.len(),
            median(&old_samples),
            median(&new_samples)
        );
    }

    #[test]
    fn snapper_support_detects_matching_config_or_snapshots() {
        let mount = MountEntry {
            root: PathBuf::from("/@home"),
            mount_point: PathBuf::from("/home"),
            options: "rw".into(),
            file_system: "btrfs".into(),
            source: "/dev/sda2".into(),
            super_options: "subvol=/@home".into(),
        };
        let other_cfg = SnapperConfig {
            name: "root".into(),
            subvolume: PathBuf::from("/"),
        };
        let home_cfg = SnapperConfig {
            name: "home".into(),
            subvolume: PathBuf::from("/@home"),
        };
        let snap = SnapshotInfo {
            number: 1,
            path: PathBuf::from("/home/.snapshots/1/snapshot"),
            modified_millis: None,
        };

        assert!(!has_snapper_support_with(&mount, &[other_cfg.clone()], &[]));
        assert!(has_snapper_support_with(&mount, &[home_cfg], &[]));
        assert!(has_snapper_support_with(&mount, &[other_cfg], &[snap]));
    }
}
