//! The Linux mount table, parsed by the callers that key data by volume.
//!
//! `/proc/self/mounts` (or `/etc/mtab`) escapes whitespace and backslashes in
//! mount points as `\040`, `\011`, `\012` and `\134`; both the trash scan and
//! the tag index need the unescaped path.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// One line of the mount table, with every escaped field decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mount {
    /// The `fs_spec` column: a device node, a mapper path or `tmpfs`/`none`.
    pub device: String,
    pub mount_point: PathBuf,
    pub file_system: String,
}

/// Every entry in `/proc/self/mounts`, falling back to `/etc/mtab`.
pub(crate) fn table() -> std::io::Result<Vec<Mount>> {
    let bytes = fs::read("/proc/self/mounts").or_else(|_| fs::read("/etc/mtab"))?;
    Ok(parse_table(&bytes))
}

/// The mount set as a comparable, order-independent key.
///
/// One tuple per line: device, mount point and filesystem type. Free space and
/// inode counters are deliberately absent — an ordinary write must not look
/// like a mount change.
pub(crate) fn signature() -> Vec<(String, String, String)> {
    let mut signature: Vec<_> = table()
        .unwrap_or_default()
        .into_iter()
        .map(|mount| {
            (
                mount.device,
                mount.mount_point.to_string_lossy().into_owned(),
                mount.file_system,
            )
        })
        .collect();
    signature.sort();
    signature
}

fn parse_table(bytes: &[u8]) -> Vec<Mount> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let mut fields = line
                .split(|byte| byte.is_ascii_whitespace())
                .filter(|field| !field.is_empty());
            let device = unescape_mount_point(fields.next()?);
            let mount_point = unescape_mount_point(fields.next()?);
            let file_system = unescape_mount_point(fields.next()?);
            Some(Mount {
                device: String::from_utf8_lossy(&device).into_owned(),
                mount_point: PathBuf::from(OsString::from_vec(mount_point)),
                file_system: String::from_utf8_lossy(&file_system).into_owned(),
            })
        })
        .collect()
}

/// Mount points from `/proc/self/mounts`, falling back to `/etc/mtab`.
pub(crate) fn points() -> std::io::Result<Vec<PathBuf>> {
    let bytes = fs::read("/proc/self/mounts").or_else(|_| fs::read("/etc/mtab"))?;
    Ok(parse(&bytes))
}

/// The device backing `mount_point`, or `None` when no matching mount exists.
///
/// Both device and mount fields in `/proc/self/mounts` escape whitespace and
/// backslashes (`\040`, `\011`, `\012`, `\134`), so volume labels containing
/// spaces must be matched against unescaped targets.
pub(crate) fn device_for_mount_point(mount_point: &str) -> Option<String> {
    let bytes = fs::read("/proc/self/mounts")
        .or_else(|_| fs::read("/etc/mtab"))
        .ok()?;
    parse_mount_device(&bytes, mount_point)
}

fn parse_mount_device(bytes: &[u8], mount_point: &str) -> Option<String> {
    let trimmed = mount_point.trim_end_matches('/');
    let wanted = if trimmed.is_empty() { "/" } else { trimmed }.as_bytes();
    // Reverse order picks the topmost mount when multiple filesystems are
    // stacked on the same mount point.
    bytes.split(|byte| *byte == b'\n').rev().find_map(|line| {
        let mut fields = line
            .split(|byte| byte.is_ascii_whitespace())
            .filter(|field| !field.is_empty());
        let source = fields.next()?;
        let mount = fields.next()?;
        (unescape_mount_point(mount).as_slice() == wanted)
            .then(|| String::from_utf8_lossy(&unescape_mount_point(source)).into_owned())
    })
}

/// The mount point is the second whitespace-separated field of every line.
fn parse(bytes: &[u8]) -> Vec<PathBuf> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let mut fields = line
                .split(|byte| byte.is_ascii_whitespace())
                .filter(|field| !field.is_empty());
            fields.next()?; // device
            let mount = fields.next()?;
            Some(PathBuf::from(OsString::from_vec(unescape_mount_point(
                mount,
            ))))
        })
        .collect()
}

fn unescape_mount_point(field: &[u8]) -> Vec<u8> {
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

    /// The table carries the device and filesystem type the sidebar's search
    /// roots and the mount watcher's signature need, with the same unescaping
    /// the mount-point-only path does.
    #[test]
    fn parses_device_mount_point_and_file_system() {
        let mounts = parse_table(
            b"/dev/sda1 /mnt/with\\040space ext4 rw 0 0\n\
              /dev/nvme0n1p2 / btrfs rw,subvol=/@ 0 0\n\
              broken-line\n",
        );

        assert_eq!(
            mounts,
            vec![
                Mount {
                    device: "/dev/sda1".to_owned(),
                    mount_point: PathBuf::from("/mnt/with space"),
                    file_system: "ext4".to_owned(),
                },
                Mount {
                    device: "/dev/nvme0n1p2".to_owned(),
                    mount_point: PathBuf::from("/"),
                    file_system: "btrfs".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn decodes_escaped_whitespace_and_backslashes() {
        let mounts = parse(
            b"/dev/sda1 /mnt/with\\040space ext4 rw 0 0\n\
              tmpfs /run/user/1000 tmpfs rw 0 0\n\
              /dev/sdb1 /mnt/back\\134slash ext4 rw 0 0\n",
        );
        assert_eq!(
            mounts,
            vec![
                PathBuf::from("/mnt/with space"),
                PathBuf::from("/run/user/1000"),
                PathBuf::from("/mnt/back\\slash"),
            ]
        );
    }

    #[test]
    fn skips_lines_without_a_mount_field() {
        assert!(parse(b"\n/dev/sda1\n").is_empty());
    }

    #[test]
    fn finds_the_device_backing_a_mount_point_including_spaces_and_root() {
        let mounts = b"/dev/nvme0n1p2 / btrfs rw 0 0\n\
                       /dev/sda1 /run/media/me/My\\040Drive ext4 rw 0 0\n";

        assert_eq!(parse_mount_device(mounts, "/").as_deref(), Some("/dev/nvme0n1p2"));
        assert_eq!(
            parse_mount_device(mounts, "/run/media/me/My Drive").as_deref(),
            Some("/dev/sda1")
        );
        assert_eq!(
            parse_mount_device(mounts, "/run/media/me/My Drive/").as_deref(),
            Some("/dev/sda1")
        );
        assert_eq!(parse_mount_device(mounts, "/mnt/missing"), None);
    }
}
