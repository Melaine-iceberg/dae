//! UDisks2 over the system bus: the device database the desktop's own file
//! manager reads.
//!
//! The mount table (`/proc/self/mounts`) answers which volumes are *mounted*;
//! it cannot answer which block devices exist, what they are called or whether
//! one is removable. `lsblk` used to fill that gap by forking util-linux and
//! parsing JSON on every sidebar refresh. UDisks2 keeps the same udev data in
//! memory and publishes it as D-Bus objects, so one `GetManagedObjects` call
//! over the already-running daemon replaces the process, and its signals
//! replace the recursive `/dev/disk` inotify watch.
//!
//! Nothing here caches the object list. A refresh is one D-Bus round trip on a
//! connection kept for the process lifetime, which is cheaper than the old
//! fork+exec+JSON path by an order of magnitude, and a cache would only add a
//! staleness window to the sidebar.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{Ordering, compiler_fence};
use std::time::Duration;

use zbus::Connection;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

const SERVICE: &str = "org.freedesktop.UDisks2";
const MANAGER_PATH: &str = "/org/freedesktop/UDisks2";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

/// Overwrites a secret string's backing buffer before clearing it so plain
/// passphrases do not linger in freed heap pages.
pub fn zeroize_string(secret: &mut String) {
    // SAFETY: writing zeros keeps the buffer valid UTF-8.
    unsafe {
        for byte in secret.as_bytes_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
    secret.clear();
}

type Interfaces = HashMap<String, HashMap<String, OwnedVariant>>;
type ManagedObjects = HashMap<OwnedObjectPath, Interfaces>;

/// One block device as the sidebar needs it.
///
/// `mount_points` is empty both for a device with no filesystem and for a
/// filesystem nobody mounted; `id_usage` tells the two apart (`"filesystem"`
/// holds user data directly, `"crypto"` is an encrypted container when
/// `is_encrypted` is true).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockDevice {
    pub object_path: OwnedObjectPath,
    pub device: String,
    /// The `/dev/mapper/…` (or other stable) alias, which is what the mount
    /// table records for a mapped device even though `Device` is `/dev/dm-N`.
    pub preferred_device: String,
    pub id_type: String,
    pub id_usage: String,
    pub label: String,
    pub size: u64,
    pub drive: Option<OwnedObjectPath>,
    pub removable: bool,
    pub ejectable: bool,
    pub can_power_off: bool,
    pub mount_points: Vec<String>,
    pub partition_type: Option<String>,
    pub hint_ignore: bool,
    pub is_encrypted: bool,
    pub cleartext_device: Option<OwnedObjectPath>,
    pub hint_encryption_type: String,
    pub crypto_backing_device: Option<OwnedObjectPath>,
}

/// The process-wide system-bus connection.
///
/// One handshake for the volume list and every mount/unmount/eject action; a
/// closed connection (daemon restart, bus restart) is replaced on the next
/// call rather than left to fail forever.
static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);

pub(crate) fn connection() -> Result<Connection, zbus::Error> {
    let mut cached = CONNECTION
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(connection) = cached.as_ref()
        && !connection.is_closed()
    {
        return Ok(connection.clone());
    }
    let connection = zbus::block_on(Connection::system())?;
    *cached = Some(connection.clone());
    Ok(connection)
}

/// The process-wide system-bus connection, for the shell's device watcher.
///
/// The sidebar's unmounted-volume query and the `InterfacesAdded/Removed`
/// subscription have to share one handshake: they watch the same daemon, and a
/// second `Connection::system()` per startup is a second auth exchange and a
/// second match-rule table. `None` means the system bus is not reachable.
pub fn system_connection() -> Option<Connection> {
    connection().ok()
}

/// Whether the system bus is reachable at all.
///
/// This is the gate between the UDisks2 path and the util-linux fallbacks: a
/// failure from a live daemon (usually "Not authorized") has to be reported as
/// itself, not retried through a tool that would fail the same way.
pub(crate) fn available() -> bool {
    connection().is_ok()
}

/// Every block device UDisks2 knows about, with its drive's removable flag.
///
/// `None` means the daemon or the system bus is not available; callers degrade
/// to the mount table instead of failing the sidebar.
pub(crate) fn block_devices() -> Option<Vec<BlockDevice>> {
    let connection = connection().ok()?;
    managed_objects(&connection).map(|objects| parse_objects(&objects))
}

fn managed_objects(connection: &Connection) -> Option<ManagedObjects> {
    let reply = zbus::block_on(connection.call_method(
        Some(SERVICE),
        MANAGER_PATH,
        Some(OBJECT_MANAGER),
        "GetManagedObjects",
        &(),
    ))
    .ok()?;
    reply.body().deserialize().ok()
}

/// Mounts the filesystem on `device` and returns the mount point UDisks chose.
///
/// This is `udisksctl mount -b` without the process: the daemon performs the
/// privileged mount, picks the `/run/media/…` path and records it in its object
/// database before the reply lands.
pub(crate) fn mount(device: &str) -> Result<String, String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let block = find_block(&connection, |block| {
        block.device == device || block.preferred_device == device
    })
    .ok_or_else(|| format!("udisks2 does not know {device}"))?;

    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    let reply = zbus::block_on(connection.call_method(
        Some(SERVICE),
        block.object_path.as_str(),
        Some(FILESYSTEM),
        "Mount",
        &(options,),
    ))
    .map_err(|error| error.to_string())?;
    reply
        .body()
        .deserialize::<String>()
        .map_err(|error| error.to_string())
}

/// Unmounts the filesystem mounted at `mount_point`.
pub(crate) fn unmount(mount_point: &str) -> Result<(), String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let wanted = mount_point.trim_end_matches('/');
    let block = find_block(&connection, |block| {
        block
            .mount_points
            .iter()
            .any(|point| point.trim_end_matches('/') == wanted)
    })
    .ok_or_else(|| format!("udisks2 does not know a volume mounted at {mount_point}"))?;

    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    zbus::block_on(connection.call_method(
        Some(SERVICE),
        block.object_path.as_str(),
        Some(FILESYSTEM),
        "Unmount",
        &(options,),
    ))
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LockPlan {
    unmount_targets: Vec<(OwnedObjectPath, String)>,
    encrypted_object_path: OwnedObjectPath,
}

fn find_target_block<'a>(
    blocks: &'a [BlockDevice],
    mount_point: &str,
    device_hint: Option<&str>,
) -> Option<&'a BlockDevice> {
    let wanted_mount = mount_point.trim_end_matches('/');
    blocks
        .iter()
        .find(|block| {
            !wanted_mount.is_empty()
                && block
                    .mount_points
                    .iter()
                    .any(|point| point.trim_end_matches('/') == wanted_mount)
        })
        .or_else(|| {
            let hint = device_hint.filter(|hint| !hint.is_empty())?;
            blocks
                .iter()
                .find(|block| block.device == hint || block.preferred_device == hint)
        })
        .or_else(|| {
            (!mount_point.is_empty())
                .then_some(mount_point)
                .and_then(|hint| {
                    blocks
                        .iter()
                        .find(|block| block.device == hint || block.preferred_device == hint)
                })
        })
}

fn sort_unmounts_deepest_first(mounted: &mut Vec<&BlockDevice>) {
    mounted.sort_by(|left, right| {
        let depth = |block: &&BlockDevice| {
            block
                .mount_points
                .iter()
                .map(|point| std::path::Path::new(point).components().count())
                .max()
                .unwrap_or(0)
        };
        depth(right)
            .cmp(&depth(left))
            .then_with(|| left.object_path.as_str().cmp(right.object_path.as_str()))
    });
}

fn backing_encrypted_object(
    blocks: &[BlockDevice],
    target: &BlockDevice,
) -> Option<OwnedObjectPath> {
    if let Some(backing) = target.crypto_backing_device.as_ref() {
        return blocks
            .iter()
            .find(|block| block.is_encrypted && block.object_path == *backing)
            .map(|block| block.object_path.clone());
    }
    if let Some(encrypted) = blocks.iter().find(|block| {
        block.is_encrypted && block.cleartext_device.as_ref() == Some(&target.object_path)
    }) {
        return Some(encrypted.object_path.clone());
    }
    target
        .is_encrypted
        .then(|| target.object_path.clone())
}

/// True when the mounted block behind `device` or `mount_point` sits on a
/// UDisks2 `Encrypted` container that can be unmounted and locked.
pub(crate) fn is_crypto_backed(
    blocks: &[BlockDevice],
    device: &str,
    mount_point: &str,
) -> bool {
    let device_hint = (!device.is_empty()).then_some(device);
    let Some(target) = find_target_block(blocks, mount_point, device_hint) else {
        return false;
    };
    if target.mount_points.is_empty() && mount_point.is_empty() {
        return false;
    }
    backing_encrypted_object(blocks, target).is_some()
}

fn lock_plan(
    blocks: &[BlockDevice],
    mount_point: &str,
    device_hint: Option<&str>,
) -> Result<LockPlan, String> {
    let target = find_target_block(blocks, mount_point, device_hint)
        .ok_or_else(|| format!("udisks2 does not know a volume for {mount_point}"))?;
    let encrypted_object_path = backing_encrypted_object(blocks, target)
        .ok_or_else(|| format!("{} is not backed by an encrypted container", target.device))?;
    let cleartext = blocks
        .iter()
        .find(|block| block.object_path == encrypted_object_path)
        .and_then(|block| block.cleartext_device.as_ref());

    let mut mounted: Vec<&BlockDevice> = blocks
        .iter()
        .filter(|block| {
            !block.mount_points.is_empty()
                && (block.crypto_backing_device.as_ref() == Some(&encrypted_object_path)
                    || cleartext.is_some_and(|path| block.object_path == *path))
        })
        .collect();
    sort_unmounts_deepest_first(&mut mounted);

    let unmount_targets = mounted
        .into_iter()
        .map(|block| (block.object_path.clone(), block.device.clone()))
        .collect();

    Ok(LockPlan {
        unmount_targets,
        encrypted_object_path,
    })
}

fn is_transient_mount_error(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(name, _, _) => {
            let name = name.as_str();
            name == "org.freedesktop.DBus.Error.UnknownObject"
                || name == "org.freedesktop.DBus.Error.UnknownInterface"
        }
        _ => false,
    }
}

/// Unlocks an encrypted block device with `passphrase` and mounts the
/// resulting cleartext filesystem when UDisks2 exposes one.
///
/// Returns an empty string when unlocking succeeded without a direct
/// filesystem (for example, an LVM physical volume inside LUKS) so the sidebar
/// can refresh and display the unlocked logical volumes.
pub(crate) fn unlock(device: &str, passphrase: &str) -> Result<String, String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let block = find_block(&connection, |block| {
        block.is_encrypted && (block.device == device || block.preferred_device == device)
    })
    .ok_or_else(|| format!("udisks2 does not know an encrypted volume {device}"))?;

    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    let reply = zbus::block_on(connection.call_method(
        Some(SERVICE),
        block.object_path.as_str(),
        Some(ENCRYPTED),
        "Unlock",
        &(passphrase, &options),
    ))
    .map_err(|error| error.to_string())?;
    let cleartext: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|error| error.to_string())?;

    // udev may take a moment after `Unlock` to publish the `Filesystem`
    // interface on the newly created dm-crypt node.
    for attempt in 0..5 {
        let mount_options: HashMap<&str, Variant<'_>> = HashMap::new();
        match zbus::block_on(connection.call_method(
            Some(SERVICE),
            cleartext.as_str(),
            Some(FILESYSTEM),
            "Mount",
            &(mount_options,),
        )) {
            Ok(mount_reply) => {
                return mount_reply
                    .body()
                    .deserialize::<String>()
                    .map_err(|error| error.to_string());
            }
            Err(error) if is_transient_mount_error(&error) && attempt < 4 => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) if is_transient_mount_error(&error) => {
                return Ok(String::new());
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(String::new())
}

/// Unmounts every filesystem backed by the encrypted container behind
/// `mount_point` (or `device_hint`) and locks the container.
pub(crate) fn unmount_and_lock(
    mount_point: &str,
    device_hint: Option<&str>,
) -> Result<(), String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let objects = managed_objects(&connection)
        .ok_or_else(|| format!("udisks2 could not enumerate volumes for {mount_point}"))?;
    let blocks = parse_objects(&objects);
    let plan = lock_plan(&blocks, mount_point, device_hint)?;

    for (object_path, device) in &plan.unmount_targets {
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        zbus::block_on(connection.call_method(
            Some(SERVICE),
            object_path.as_str(),
            Some(FILESYSTEM),
            "Unmount",
            &(options,),
        ))
        .map_err(|error| format!("unmount {device}: {error}"))?;
    }

    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    zbus::block_on(connection.call_method(
        Some(SERVICE),
        plan.encrypted_object_path.as_str(),
        Some(ENCRYPTED),
        "Lock",
        &(options,),
    ))
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SafeRemoveAction {
    PowerOff,
    Eject,
    UnmountedOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SafeRemovePlan {
    unmount_targets: Vec<(OwnedObjectPath, String)>,
    lock_targets: Vec<(OwnedObjectPath, String)>,
    drive: Option<OwnedObjectPath>,
    action: SafeRemoveAction,
}

fn safe_remove_plan(
    blocks: &[BlockDevice],
    mount_point: &str,
    device_hint: Option<&str>,
) -> Result<SafeRemovePlan, String> {
    let target = find_target_block(blocks, mount_point, device_hint)
        .ok_or_else(|| format!("udisks2 does not know a volume for {mount_point}"))?;

    // When `target` is an unlocked cleartext mapper node, its own `Drive` is
    // typically absent; resolve through the backing encrypted partition so all
    // sibling partitions on the same physical USB stick are removed together.
    let drive_owner = backing_encrypted_object(blocks, target)
        .and_then(|path| blocks.iter().find(|block| block.object_path == path))
        .filter(|backing| backing.drive.is_some())
        .unwrap_or(target);
    let drive = drive_owner.drive.clone();

    let mut lock_targets: Vec<(OwnedObjectPath, String)> = Vec::new();
    let mut lock_paths: HashSet<OwnedObjectPath> = HashSet::new();
    let mut cleartext_paths: HashSet<OwnedObjectPath> = HashSet::new();

    if let Some(drive_path) = drive.as_ref() {
        for block in blocks {
            if block.drive.as_ref() == Some(drive_path)
                && block.is_encrypted
                && let Some(cleartext) = block.cleartext_device.as_ref()
            {
                if lock_paths.insert(block.object_path.clone()) {
                    lock_targets.push((block.object_path.clone(), block.device.clone()));
                }
                cleartext_paths.insert(cleartext.clone());
            }
        }
    } else if let Some(backing_path) = backing_encrypted_object(blocks, target)
        && let Some(backing) = blocks.iter().find(|block| block.object_path == backing_path)
        && let Some(cleartext) = backing.cleartext_device.as_ref()
    {
        if lock_paths.insert(backing.object_path.clone()) {
            lock_targets.push((backing.object_path.clone(), backing.device.clone()));
        }
        cleartext_paths.insert(cleartext.clone());
    }

    let mut mounted: Vec<&BlockDevice> = if let Some(drive_path) = drive.as_ref() {
        blocks
            .iter()
            .filter(|block| {
                !block.mount_points.is_empty()
                    && (block.drive.as_ref() == Some(drive_path)
                        || cleartext_paths.contains(&block.object_path)
                        || block
                            .crypto_backing_device
                            .as_ref()
                            .is_some_and(|path| lock_paths.contains(path)))
            })
            .collect()
    } else if !cleartext_paths.is_empty() || !lock_paths.is_empty() {
        blocks
            .iter()
            .filter(|block| {
                !block.mount_points.is_empty()
                    && (block.object_path == target.object_path
                        || cleartext_paths.contains(&block.object_path)
                        || block
                            .crypto_backing_device
                            .as_ref()
                            .is_some_and(|path| lock_paths.contains(path)))
            })
            .collect()
    } else if !target.mount_points.is_empty() {
        vec![target]
    } else {
        Vec::new()
    };

    // Unmount deeper mount paths before shallower ones to respect nested mounts.
    sort_unmounts_deepest_first(&mut mounted);

    let unmount_targets = mounted
        .into_iter()
        .map(|block| (block.object_path.clone(), block.device.clone()))
        .collect();

    let action = if drive.is_some() {
        if drive_owner.can_power_off {
            SafeRemoveAction::PowerOff
        } else if drive_owner.ejectable {
            SafeRemoveAction::Eject
        } else {
            SafeRemoveAction::UnmountedOnly
        }
    } else {
        SafeRemoveAction::UnmountedOnly
    };

    Ok(SafeRemovePlan {
        unmount_targets,
        lock_targets,
        drive,
        action,
    })
}

/// Unmounts every mounted partition on the drive behind `mount_point` (or
/// `device_hint`), locks any unlocked encrypted containers on that drive, then
/// powers off the drive when supported or ejects it when the medium is ejectable.
pub(crate) fn safely_remove(mount_point: &str, device_hint: Option<&str>) -> Result<(), String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let objects = managed_objects(&connection)
        .ok_or_else(|| format!("udisks2 could not enumerate volumes for {mount_point}"))?;
    let blocks = parse_objects(&objects);
    let plan = safe_remove_plan(&blocks, mount_point, device_hint)?;

    for (object_path, device) in &plan.unmount_targets {
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        zbus::block_on(connection.call_method(
            Some(SERVICE),
            object_path.as_str(),
            Some(FILESYSTEM),
            "Unmount",
            &(options,),
        ))
        .map_err(|error| format!("unmount {device}: {error}"))?;
    }

    for (object_path, device) in &plan.lock_targets {
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        zbus::block_on(connection.call_method(
            Some(SERVICE),
            object_path.as_str(),
            Some(ENCRYPTED),
            "Lock",
            &(options,),
        ))
        .map_err(|error| format!("lock {device}: {error}"))?;
    }

    match (plan.action, plan.drive.as_ref()) {
        (SafeRemoveAction::PowerOff, Some(drive)) => {
            let options: HashMap<&str, Variant<'_>> = HashMap::new();
            zbus::block_on(connection.call_method(
                Some(SERVICE),
                drive.as_str(),
                Some(DRIVE),
                "PowerOff",
                &(options,),
            ))
            .map(|_| ())
            .map_err(|error| error.to_string())
        }
        (SafeRemoveAction::Eject, Some(drive)) => {
            let options: HashMap<&str, Variant<'_>> = HashMap::new();
            zbus::block_on(connection.call_method(
                Some(SERVICE),
                drive.as_str(),
                Some(DRIVE),
                "Eject",
                &(options,),
            ))
            .map(|_| ())
            .map_err(|error| error.to_string())
        }
        _ => Ok(()),
    }
}

fn find_block(
    connection: &Connection,
    predicate: impl Fn(&BlockDevice) -> bool,
) -> Option<BlockDevice> {
    let objects = managed_objects(connection)?;
    parse_objects(&objects)
        .into_iter()
        .find(|block| predicate(block))
}

fn parse_objects(objects: &ManagedObjects) -> Vec<BlockDevice> {
    #[derive(Clone, Copy, Default)]
    struct DriveFlags {
        removable: bool,
        ejectable: bool,
        can_power_off: bool,
    }

    // Drive properties are on the drive object; resolving them up front avoids
    // a map lookup per block and keeps the per-object pass allocation-free.
    let mut drives: HashMap<&str, DriveFlags> = HashMap::new();
    for (path, interfaces) in objects {
        if let Some(properties) = interfaces.get(DRIVE) {
            drives.insert(
                path.as_str(),
                DriveFlags {
                    removable: bool_property(properties, "Removable").unwrap_or(false),
                    ejectable: bool_property(properties, "Ejectable").unwrap_or(false),
                    can_power_off: bool_property(properties, "CanPowerOff").unwrap_or(false),
                },
            );
        }
    }

    let mut devices = Vec::with_capacity(objects.len());
    for (path, interfaces) in objects {
        let Some(block) = interfaces.get(BLOCK) else {
            continue;
        };
        let Some(device) = byte_array_property(block, "Device")
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|device| device.trim_end_matches('\0').to_owned())
        else {
            continue;
        };
        let drive = object_path_property(block, "Drive").filter(|path| path.as_str() != "/");
        let mount_points = interfaces
            .get(FILESYSTEM)
            .map(|filesystem| byte_array_array_property(filesystem, "MountPoints"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|bytes| String::from_utf8(bytes).ok())
            .map(|mount_point| mount_point.trim_end_matches('\0').to_owned())
            .filter(|mount_point| !mount_point.is_empty())
            .collect();

        let drive_flags = drive
            .as_ref()
            .and_then(|drive| drives.get(drive.as_str()).copied())
            .unwrap_or_default();
        let encrypted = interfaces.get(ENCRYPTED);
        devices.push(BlockDevice {
            object_path: path.clone(),
            device,
            preferred_device: byte_array_property(block, "PreferredDevice")
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|device| device.trim_end_matches('\0').to_owned())
                .unwrap_or_default(),
            id_type: string_property(block, "IdType").unwrap_or_default(),
            id_usage: string_property(block, "IdUsage").unwrap_or_default(),
            label: string_property(block, "IdLabel").unwrap_or_default(),
            size: u64_property(block, "Size").unwrap_or(0),
            drive,
            removable: drive_flags.removable,
            ejectable: drive_flags.ejectable,
            can_power_off: drive_flags.can_power_off,
            mount_points,
            partition_type: interfaces
                .get(PARTITION)
                .and_then(|partition| string_property(partition, "Type")),
            hint_ignore: bool_property(block, "HintIgnore").unwrap_or(false),
            is_encrypted: encrypted.is_some(),
            cleartext_device: encrypted
                .and_then(|props| object_path_property(props, "CleartextDevice"))
                .filter(|path| path.as_str() != "/"),
            hint_encryption_type: encrypted
                .and_then(|props| string_property(props, "HintEncryptionType"))
                .unwrap_or_default(),
            crypto_backing_device: object_path_property(block, "CryptoBackingDevice")
                .filter(|path| path.as_str() != "/"),
        });
    }
    devices
}

fn string_property(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<String> {
    let value = properties.get(name)?;
    let text = value.downcast_ref::<&str>().ok()?;
    Some(text.to_owned())
}

fn u64_property(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<u64> {
    u64::try_from(properties.get(name)?).ok()
}

fn bool_property(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<bool> {
    bool::try_from(properties.get(name)?).ok()
}

/// An `ay` property such as `Device`, which is a NUL-terminated path.
fn byte_array_property(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<Vec<u8>> {
    let Variant::Array(array) = &**properties.get(name)? else {
        return None;
    };
    array
        .inner()
        .iter()
        .map(|value| u8::try_from(value).ok())
        .collect()
}

/// An `aay` property such as `MountPoints`.
fn byte_array_array_property(properties: &HashMap<String, OwnedVariant>, name: &str) -> Vec<Vec<u8>> {
    let Some(value) = properties.get(name) else {
        return Vec::new();
    };
    let Variant::Array(array) = &**value else {
        return Vec::new();
    };
    array
        .inner()
        .iter()
        .filter_map(|value| {
            let Variant::Array(inner) = value else {
                return None;
            };
            inner
                .inner()
                .iter()
                .map(|value| u8::try_from(value).ok())
                .collect()
        })
        .collect()
}

fn object_path_property(
    properties: &HashMap<String, OwnedVariant>,
    name: &str,
) -> Option<OwnedObjectPath> {
    OwnedObjectPath::try_from(properties.get(name)?.try_clone().ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{Array, ObjectPath, Signature};

    fn properties(entries: &[(&str, Variant<'static>)]) -> HashMap<String, OwnedVariant> {
        entries
            .iter()
            .map(|(name, value)| {
                (
                    (*name).to_owned(),
                    OwnedVariant::try_from(value.try_clone().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    fn object_path(text: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(text.to_owned()).unwrap()
    }

    fn object_path_value(text: &'static str) -> Variant<'static> {
        Variant::ObjectPath(ObjectPath::from_static_str(text).unwrap())
    }

    /// An `ay` value, as `Device` and each `MountPoints` element arrive.
    fn bytes_value(bytes: &'static [u8]) -> Variant<'static> {
        Variant::from(bytes)
    }

    /// An `aay` value, as `MountPoints` arrives.
    fn paths_value(paths: &[&'static [u8]]) -> Variant<'static> {
        let mut array = Array::new(&Signature::array(Signature::U8));
        for path in paths {
            array.append(bytes_value(path)).unwrap();
        }
        Variant::Array(array)
    }

    /// The object layout `GetManagedObjects` returns for one USB stick: a
    /// drive, the block device and its filesystem.
    #[test]
    fn reads_block_drive_and_filesystem_properties() {
        let drive = "/org/freedesktop/UDisks2/drives/Stick";
        let block = "/org/freedesktop/UDisks2/block_devices/sda1";
        let mut objects = ManagedObjects::new();
        objects.insert(
            object_path(drive),
            HashMap::from([(
                DRIVE.to_owned(),
                properties(&[
                    ("Removable", Variant::from(true)),
                    ("Ejectable", Variant::from(false)),
                    ("CanPowerOff", Variant::from(true)),
                ]),
            )]),
        );
        objects.insert(
            object_path(block),
            HashMap::from([
                (
                    BLOCK.to_owned(),
                    properties(&[
                        ("Device", bytes_value(b"/dev/sda1\0")),
                        ("IdType", Variant::from("exfat")),
                        ("IdUsage", Variant::from("filesystem")),
                        ("IdLabel", Variant::from("TUF C:")),
                        ("Size", Variant::from(32_000u64)),
                        ("Drive", object_path_value(drive)),
                        ("HintIgnore", Variant::from(false)),
                    ]),
                ),
                (
                    FILESYSTEM.to_owned(),
                    properties(&[("MountPoints", paths_value(&[b"/run/media/me/TUF C:\0"]))]),
                ),
                (
                    PARTITION.to_owned(),
                    properties(&[("Type", Variant::from("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"))]),
                ),
            ]),
        );

        let devices = parse_objects(&objects);

        assert_eq!(devices.len(), 1);
        let device = &devices[0];
        assert_eq!(device.object_path, object_path(block));
        assert_eq!(device.device, "/dev/sda1");
        assert_eq!(device.id_type, "exfat");
        assert_eq!(device.label, "TUF C:");
        assert_eq!(device.size, 32_000);
        assert!(device.removable);
        assert!(!device.ejectable);
        assert!(device.can_power_off);
        assert_eq!(device.mount_points, ["/run/media/me/TUF C:"]);
        assert_eq!(
            device.partition_type.as_deref(),
            Some("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7")
        );
        assert!(!device.hint_ignore);
    }

    /// A block with no filesystem has no `Filesystem` object and no drive
    /// answer for its removable flag; both degrade to empty/false rather than
    /// dropping the device. UDisks reports "no drive" as the root path, which
    /// is not a drive object.
    #[test]
    fn keeps_a_block_without_a_filesystem_or_drive() {
        let mut objects = ManagedObjects::new();
        objects.insert(
            object_path("/org/freedesktop/UDisks2/block_devices/nvme0n1"),
            HashMap::from([(
                BLOCK.to_owned(),
                properties(&[
                    ("Device", bytes_value(b"/dev/nvme0n1\0")),
                    ("Size", Variant::from(1000u64)),
                    ("Drive", object_path_value("/")),
                ]),
            )]),
        );

        let devices = parse_objects(&objects);

        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device, "/dev/nvme0n1");
        assert!(devices[0].mount_points.is_empty());
        assert!(!devices[0].removable);
        assert!(!devices[0].ejectable);
        assert!(!devices[0].can_power_off);
        assert_eq!(devices[0].id_usage, "");
        assert!(devices[0].drive.is_none());
    }

    fn test_block(
        path: &str,
        device: &str,
        drive: Option<&str>,
        mount_points: &[&str],
        ejectable: bool,
        can_power_off: bool,
    ) -> BlockDevice {
        BlockDevice {
            object_path: object_path(path),
            device: device.to_owned(),
            preferred_device: String::new(),
            id_type: "exfat".to_owned(),
            id_usage: "filesystem".to_owned(),
            label: String::new(),
            size: 1000,
            drive: drive.map(object_path),
            removable: true,
            ejectable,
            can_power_off,
            mount_points: mount_points.iter().map(|p| (*p).to_owned()).collect(),
            partition_type: None,
            hint_ignore: false,
            is_encrypted: false,
            cleartext_device: None,
            hint_encryption_type: String::new(),
            crypto_backing_device: None,
        }
    }

    #[test]
    fn parses_locked_and_unlocked_encrypted_objects() {
        let locked_path = "/org/freedesktop/UDisks2/block_devices/sdb1";
        let unlocked_path = "/org/freedesktop/UDisks2/block_devices/sdc1";
        let dm_path = "/org/freedesktop/UDisks2/block_devices/dm_2d0";

        let mut objects = ManagedObjects::new();
        objects.insert(
            object_path(locked_path),
            HashMap::from([
                (
                    BLOCK.to_owned(),
                    properties(&[
                        ("Device", bytes_value(b"/dev/sdb1\0")),
                        ("IdType", Variant::from("crypto_LUKS")),
                        ("IdUsage", Variant::from("crypto")),
                        ("IdLabel", Variant::from("Vault")),
                        ("Size", Variant::from(64_000u64)),
                        ("Drive", object_path_value("/")),
                    ]),
                ),
                (
                    ENCRYPTED.to_owned(),
                    properties(&[
                        ("CleartextDevice", object_path_value("/")),
                        ("HintEncryptionType", Variant::from("luks2")),
                    ]),
                ),
            ]),
        );
        objects.insert(
            object_path(unlocked_path),
            HashMap::from([
                (
                    BLOCK.to_owned(),
                    properties(&[
                        ("Device", bytes_value(b"/dev/sdc1\0")),
                        ("IdType", Variant::from("BitLocker")),
                        ("IdUsage", Variant::from("crypto")),
                        ("Size", Variant::from(128_000u64)),
                        ("Drive", object_path_value("/")),
                    ]),
                ),
                (
                    ENCRYPTED.to_owned(),
                    properties(&[
                        ("CleartextDevice", object_path_value(dm_path)),
                        ("HintEncryptionType", Variant::from("bitlk")),
                    ]),
                ),
            ]),
        );
        objects.insert(
            object_path(dm_path),
            HashMap::from([
                (
                    BLOCK.to_owned(),
                    properties(&[
                        ("Device", bytes_value(b"/dev/dm-0\0")),
                        ("PreferredDevice", bytes_value(b"/dev/mapper/bitlk-win\0")),
                        ("IdType", Variant::from("ntfs")),
                        ("IdUsage", Variant::from("filesystem")),
                        ("CryptoBackingDevice", object_path_value(unlocked_path)),
                        ("Size", Variant::from(128_000u64)),
                        ("Drive", object_path_value("/")),
                    ]),
                ),
                (
                    FILESYSTEM.to_owned(),
                    properties(&[("MountPoints", paths_value(&[b"/run/media/me/Win\0"]))]),
                ),
            ]),
        );

        let devices = parse_objects(&objects);
        let locked = devices
            .iter()
            .find(|b| b.device == "/dev/sdb1")
            .expect("locked");
        assert!(locked.is_encrypted);
        assert!(locked.cleartext_device.is_none());
        assert_eq!(locked.hint_encryption_type, "luks2");

        let unlocked = devices
            .iter()
            .find(|b| b.device == "/dev/sdc1")
            .expect("unlocked");
        assert!(unlocked.is_encrypted);
        assert_eq!(unlocked.cleartext_device, Some(object_path(dm_path)));
        assert_eq!(unlocked.hint_encryption_type, "bitlk");

        let dm = devices
            .iter()
            .find(|b| b.device == "/dev/dm-0")
            .expect("dm");
        assert!(!dm.is_encrypted);
        assert_eq!(dm.crypto_backing_device, Some(object_path(unlocked_path)));
        assert!(is_crypto_backed(&devices, "/dev/dm-0", "/run/media/me/Win"));
        assert!(!is_crypto_backed(&devices, "/dev/sdb1", ""));
    }

    #[test]
    fn lock_plan_unmounts_deepest_first_and_rejects_unencrypted_volume() {
        let backing_path = "/org/freedesktop/UDisks2/block_devices/sdb1";
        let dm_path = "/org/freedesktop/UDisks2/block_devices/dm_2d0";
        let sub_path = "/org/freedesktop/UDisks2/block_devices/dm_2d1";
        let plain_path = "/org/freedesktop/UDisks2/block_devices/sda1";

        let mut backing = test_block(backing_path, "/dev/sdb1", None, &[], false, true);
        backing.id_type = "crypto_LUKS".to_owned();
        backing.id_usage = "crypto".to_owned();
        backing.is_encrypted = true;
        backing.cleartext_device = Some(object_path(dm_path));

        let mut dm = test_block(dm_path, "/dev/dm-0", None, &["/run/media/me/vault"], false, false);
        dm.crypto_backing_device = Some(object_path(backing_path));

        let mut sub = test_block(
            sub_path,
            "/dev/dm-1",
            None,
            &["/run/media/me/vault/nested"],
            false,
            false,
        );
        sub.crypto_backing_device = Some(object_path(backing_path));

        let plain = test_block(plain_path, "/dev/sda1", None, &["/run/media/me/usb"], false, true);
        let blocks = vec![backing, dm, sub, plain];

        let plan = lock_plan(&blocks, "/run/media/me/vault", None).expect("lock plan");
        assert_eq!(plan.encrypted_object_path, object_path(backing_path));
        assert_eq!(
            plan.unmount_targets,
            vec![
                (object_path(sub_path), "/dev/dm-1".to_owned()),
                (object_path(dm_path), "/dev/dm-0".to_owned()),
            ]
        );
        assert!(lock_plan(&blocks, "/run/media/me/usb", None).is_err());
    }

    #[test]
    fn safe_remove_plan_locks_unlocked_encrypted_usb_before_power_off() {
        let drive = "/org/freedesktop/UDisks2/drives/EncryptedStick";
        let backing_path = "/org/freedesktop/UDisks2/block_devices/sdb1";
        let dm_path = "/org/freedesktop/UDisks2/block_devices/dm_2d0";
        let sibling_path = "/org/freedesktop/UDisks2/block_devices/sdb2";

        let mut backing = test_block(backing_path, "/dev/sdb1", Some(drive), &[], false, true);
        backing.id_type = "crypto_LUKS".to_owned();
        backing.id_usage = "crypto".to_owned();
        backing.is_encrypted = true;
        backing.cleartext_device = Some(object_path(dm_path));

        let mut dm = test_block(dm_path, "/dev/dm-0", None, &["/run/media/me/vault"], false, false);
        dm.crypto_backing_device = Some(object_path(backing_path));

        let sibling = test_block(
            sibling_path,
            "/dev/sdb2",
            Some(drive),
            &["/run/media/me/public"],
            false,
            true,
        );
        let blocks = vec![backing, dm, sibling];

        let plan = safe_remove_plan(&blocks, "/run/media/me/vault", None).expect("safe remove");
        assert_eq!(plan.action, SafeRemoveAction::PowerOff);
        assert_eq!(plan.drive, Some(object_path(drive)));
        assert_eq!(
            plan.lock_targets,
            vec![(object_path(backing_path), "/dev/sdb1".to_owned())]
        );
        assert_eq!(plan.unmount_targets.len(), 2);
    }

    #[test]
    fn zeroize_string_clears_buffer() {
        let mut secret = "super-secret-passphrase".to_owned();
        zeroize_string(&mut secret);
        assert!(secret.is_empty());
    }

    #[test]
    fn safe_remove_plan_unmounts_all_partitions_and_prefers_power_off() {
        let drive = "/org/freedesktop/UDisks2/drives/UsbStick";
        let blocks = vec![
            test_block(
                "/org/freedesktop/UDisks2/block_devices/sda1",
                "/dev/sda1",
                Some(drive),
                &["/run/media/me/data"],
                false,
                true,
            ),
            test_block(
                "/org/freedesktop/UDisks2/block_devices/sda2",
                "/dev/sda2",
                Some(drive),
                &["/run/media/me/data/sub"],
                false,
                true,
            ),
            test_block(
                "/org/freedesktop/UDisks2/block_devices/sda3",
                "/dev/sda3",
                Some(drive),
                &[],
                false,
                true,
            ),
            test_block(
                "/org/freedesktop/UDisks2/block_devices/sdb1",
                "/dev/sdb1",
                Some("/org/freedesktop/UDisks2/drives/Other"),
                &["/run/media/me/other"],
                false,
                true,
            ),
        ];

        let plan = safe_remove_plan(&blocks, "/run/media/me/data/", None).expect("plan");
        assert_eq!(plan.action, SafeRemoveAction::PowerOff);
        assert_eq!(plan.drive, Some(object_path(drive)));
        assert_eq!(
            plan.unmount_targets,
            vec![
                (
                    object_path("/org/freedesktop/UDisks2/block_devices/sda2"),
                    "/dev/sda2".to_owned()
                ),
                (
                    object_path("/org/freedesktop/UDisks2/block_devices/sda1"),
                    "/dev/sda1".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn safe_remove_plan_falls_back_to_eject_or_unmount_only_and_matches_device_hint() {
        let optical_drive = "/org/freedesktop/UDisks2/drives/Dvd";
        let optical = vec![test_block(
            "/org/freedesktop/UDisks2/block_devices/sr0",
            "/dev/sr0",
            Some(optical_drive),
            &["/run/media/me/disc"],
            true,
            false,
        )];
        let plan = safe_remove_plan(&optical, "/nonexistent", Some("/dev/sr0")).expect("plan");
        assert_eq!(plan.action, SafeRemoveAction::Eject);
        assert_eq!(plan.unmount_targets.len(), 1);

        let fixed = vec![test_block(
            "/org/freedesktop/UDisks2/block_devices/sdc1",
            "/dev/sdc1",
            Some("/org/freedesktop/UDisks2/drives/Card"),
            &["/run/media/me/card"],
            false,
            false,
        )];
        let plan = safe_remove_plan(&fixed, "/run/media/me/card", None).expect("plan");
        assert_eq!(plan.action, SafeRemoveAction::UnmountedOnly);
        assert_eq!(plan.unmount_targets.len(), 1);
    }
}
