//! The Linux mount table, parsed by the callers that key data by volume.
//!
//! `/proc/self/mounts` (or `/etc/mtab`) escapes whitespace and backslashes in
//! mount points as `\040`, `\011`, `\012` and `\134`; both the trash scan and
//! the tag index need the unescaped path.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// Mount points from `/proc/self/mounts`, falling back to `/etc/mtab`.
pub(crate) fn points() -> std::io::Result<Vec<PathBuf>> {
    let bytes = fs::read("/proc/self/mounts").or_else(|_| fs::read("/etc/mtab"))?;
    Ok(parse(&bytes))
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
}
