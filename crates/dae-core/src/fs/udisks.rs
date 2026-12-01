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

use std::collections::HashMap;
use std::sync::Mutex;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.UDisks2";
const MANAGER_PATH: &str = "/org/freedesktop/UDisks2";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

type Interfaces = HashMap<String, HashMap<String, OwnedValue>>;
type ManagedObjects = HashMap<OwnedObjectPath, Interfaces>;

/// One block device as the sidebar needs it.
///
/// `mount_points` is empty both for a device with no filesystem and for a
/// filesystem nobody mounted; `id_usage` tells the two apart (`"filesystem"` is
/// the only value that means "this holds user data").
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
    pub mount_points: Vec<String>,
    pub partition_type: Option<String>,
    pub hint_ignore: bool,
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
    let connection = Connection::system()?;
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
    let reply = connection
        .call_method(
            Some(SERVICE),
            MANAGER_PATH,
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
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

    let options: HashMap<&str, Value<'_>> = HashMap::new();
    let reply = connection
        .call_method(
            Some(SERVICE),
            block.object_path.as_str(),
            Some(FILESYSTEM),
            "Mount",
            &(options,),
        )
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

    let options: HashMap<&str, Value<'_>> = HashMap::new();
    connection
        .call_method(
            Some(SERVICE),
            block.object_path.as_str(),
            Some(FILESYSTEM),
            "Unmount",
            &(options,),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Ejects the drive behind `device`.
///
/// Eject belongs to the drive rather than the block device (a stick with three
/// partitions is one drive); UDisks refuses while any of its filesystems is
/// still mounted, which is the same failure `eject(1)` reports.
pub(crate) fn eject(device: &str) -> Result<(), String> {
    let connection = connection().map_err(|error| format!("udisks2: {error}"))?;
    let block = find_block(&connection, |block| {
        block.device == device || block.preferred_device == device
    })
    .ok_or_else(|| format!("udisks2 does not know {device}"))?;
    let drive = block
        .drive
        .as_ref()
        .ok_or_else(|| format!("udisks2 reports no drive for {device}"))?;

    let options: HashMap<&str, Value<'_>> = HashMap::new();
    connection
        .call_method(
            Some(SERVICE),
            drive.as_str(),
            Some(DRIVE),
            "Eject",
            &(options,),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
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
    // Drive properties are on the drive object; resolving them up front avoids
    // a map lookup per block and keeps the per-object pass allocation-free.
    let mut removable: HashMap<&str, bool> = HashMap::new();
    for (path, interfaces) in objects {
        if let Some(properties) = interfaces.get(DRIVE) {
            removable.insert(
                path.as_str(),
                bool_property(properties, "Removable").unwrap_or(false),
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
            drive: drive.clone(),
            removable: drive
                .as_ref()
                .and_then(|drive| removable.get(drive.as_str()).copied())
                .unwrap_or(false),
            mount_points,
            partition_type: interfaces
                .get(PARTITION)
                .and_then(|partition| string_property(partition, "Type")),
            hint_ignore: bool_property(block, "HintIgnore").unwrap_or(false),
        });
    }
    devices
}

fn string_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<String> {
    let value = properties.get(name)?;
    let text = value.downcast_ref::<&str>().ok()?;
    Some(text.to_owned())
}

fn u64_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<u64> {
    u64::try_from(properties.get(name)?).ok()
}

fn bool_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<bool> {
    bool::try_from(properties.get(name)?).ok()
}

/// An `ay` property such as `Device`, which is a NUL-terminated path.
fn byte_array_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<Vec<u8>> {
    let Value::Array(array) = &**properties.get(name)? else {
        return None;
    };
    array
        .inner()
        .iter()
        .map(|value| u8::try_from(value).ok())
        .collect()
}

/// An `aay` property such as `MountPoints`.
fn byte_array_array_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Vec<Vec<u8>> {
    let Some(value) = properties.get(name) else {
        return Vec::new();
    };
    let Value::Array(array) = &**value else {
        return Vec::new();
    };
    array
        .inner()
        .iter()
        .filter_map(|value| {
            let Value::Array(inner) = value else {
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
    properties: &HashMap<String, OwnedValue>,
    name: &str,
) -> Option<OwnedObjectPath> {
    OwnedObjectPath::try_from(properties.get(name)?.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Array, ObjectPath, Signature};

    fn properties(entries: &[(&str, Value<'static>)]) -> HashMap<String, OwnedValue> {
        entries
            .iter()
            .map(|(name, value)| {
                (
                    (*name).to_owned(),
                    OwnedValue::try_from(value.try_clone().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    fn object_path(text: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(text.to_owned()).unwrap()
    }

    fn object_path_value(text: &'static str) -> Value<'static> {
        Value::ObjectPath(ObjectPath::from_static_str(text).unwrap())
    }

    /// An `ay` value, as `Device` and each `MountPoints` element arrive.
    fn bytes_value(bytes: &'static [u8]) -> Value<'static> {
        Value::from(bytes)
    }

    /// An `aay` value, as `MountPoints` arrives.
    fn paths_value(paths: &[&'static [u8]]) -> Value<'static> {
        let mut array = Array::new(&Signature::array(Signature::U8));
        for path in paths {
            array.append(bytes_value(path)).unwrap();
        }
        Value::Array(array)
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
                properties(&[("Removable", Value::from(true))]),
            )]),
        );
        objects.insert(
            object_path(block),
            HashMap::from([
                (
                    BLOCK.to_owned(),
                    properties(&[
                        ("Device", bytes_value(b"/dev/sda1\0")),
                        ("IdType", Value::from("exfat")),
                        ("IdUsage", Value::from("filesystem")),
                        ("IdLabel", Value::from("TUF C:")),
                        ("Size", Value::from(32_000u64)),
                        ("Drive", object_path_value(drive)),
                        ("HintIgnore", Value::from(false)),
                    ]),
                ),
                (
                    FILESYSTEM.to_owned(),
                    properties(&[("MountPoints", paths_value(&[b"/run/media/me/TUF C:\0"]))]),
                ),
                (
                    PARTITION.to_owned(),
                    properties(&[("Type", Value::from("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7"))]),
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
                    ("Size", Value::from(1000u64)),
                    ("Drive", object_path_value("/")),
                ]),
            )]),
        );

        let devices = parse_objects(&objects);

        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device, "/dev/nvme0n1");
        assert!(devices[0].mount_points.is_empty());
        assert!(!devices[0].removable);
        assert_eq!(devices[0].id_usage, "");
        assert!(devices[0].drive.is_none());
    }
}
