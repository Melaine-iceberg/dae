//! Descriptor-relative directory work on Linux.
//!
//! The listing already reads a directory with `getdents64` and stats its
//! children with `statx(dirfd, name, ...)`. The recursive operations — delete,
//! count, property changes, folder size — used to fall back to `std::fs` and a
//! full `PathBuf` per entry for every one of those calls. Resolving the same
//! path again for each child is the expensive half on a deep tree, and it is
//! exactly what a directory descriptor avoids.
//!
//! This module is the small syscall seam: read the names once, use `d_type`
//! where the kernel provides it, and reach the entry through the descriptor
//! that is already open. It deliberately does not know about progress,
//! ordering, or the cross-platform error type; callers keep their own policy.

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Bytes read per `getdents64`, matching the listing walk's 128 KiB window.
const BUFFER_BYTES: usize = 128 * 1024;

/// `struct linux_dirent64`'s fixed prefix: `d_ino: u64`, `d_off: i64`,
/// `d_reclen: u16`, `d_type: u8`.
const DIRENT_HEADER_BYTES: usize = 8 + 8 + 2 + 1;
const RECLEN_OFFSET: usize = 8 + 8;
const DTYPE_OFFSET: usize = 8 + 8 + 2;

/// The kind the kernel reported for an entry, resolved through `statx` when
/// `d_type` is `DT_UNKNOWN`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Directory,
    File,
    Symlink,
    Other,
}

/// One directory entry as `getdents64` reports it.
pub(crate) struct Entry {
    name: Box<[u8]>,
    kind: u8,
}

impl Entry {
    pub(crate) fn name(&self) -> &CStr {
        // The bytes always end in the NUL copied by `for_each_entry`.
        CStr::from_bytes_with_nul(&self.name).expect("a dirent name is NUL-terminated")
    }

    pub(crate) fn kind(&self, directory: RawFd) -> io::Result<Kind> {
        resolved_kind(directory, self.name(), self.kind)
    }
}

/// A directory held open for relative calls.
pub(crate) struct Dir {
    file: File,
}

impl Dir {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;

        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(path)?;
        Ok(Self { file })
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
}

/// Reads every entry of `directory`, one `getdents64` window at a time.
///
/// `visit` borrows the name from the window for the duration of the call; the
/// caller copies or resolves it before returning.
pub(crate) fn for_each_entry(
    directory: RawFd,
    mut visit: impl FnMut(&CStr, u8) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut filled = 0usize;
    let mut position = 0usize;

    loop {
        if position >= filled {
            loop {
                // SAFETY: `buffer` is a live, writable allocation of
                // `buffer.len()` bytes for the call and the descriptor is
                // owned by the caller for the duration of the walk.
                let read = unsafe {
                    libc::syscall(
                        libc::SYS_getdents64,
                        directory,
                        buffer.as_mut_ptr(),
                        buffer.len(),
                    )
                };
                if read >= 0 {
                    filled = read as usize;
                    break;
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            if filled == 0 {
                return Ok(());
            }
            position = 0;
        }

        let remaining = filled - position;
        if remaining < DIRENT_HEADER_BYTES {
            return Ok(());
        }
        let record = &buffer[position..];
        let length =
            u16::from_ne_bytes([record[RECLEN_OFFSET], record[RECLEN_OFFSET + 1]]) as usize;
        if length < DIRENT_HEADER_BYTES + 1 || length > remaining {
            // The kernel never splits a record; a short one means this window
            // is not what `getdents64` wrote, so end rather than spin.
            return Ok(());
        }
        let d_type = record[DTYPE_OFFSET];
        let name_field = &record[DIRENT_HEADER_BYTES..length];
        let Some(nul) = name_field.iter().position(|&byte| byte == 0) else {
            return Ok(());
        };
        position += length;

        if nul == 1 && name_field[0] == b'.' || nul == 2 && &name_field[..2] == b".." {
            continue;
        }
        let name = CStr::from_bytes_with_nul(&name_field[..=nul])
            .expect("the record's terminator ends the name");
        visit(name, d_type)?;
    }
}

/// Collects every entry with its raw `d_type`, for the callers that split the
/// batch across threads. `d_type::UNKNOWN` still needs a `statx` per entry.
pub(crate) fn entries(directory: RawFd) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for_each_entry(directory, |name, kind| {
        entries.push(Entry {
            name: name.to_bytes_with_nul().into(),
            kind,
        });
        Ok(())
    })?;
    Ok(entries)
}

/// The kind of `name`, using `d_type` and falling back to `statx` only when
/// the kernel did not provide one.
pub(crate) fn resolved_kind(directory: RawFd, name: &CStr, d_type: u8) -> io::Result<Kind> {
    match d_type {
        libc::DT_DIR => Ok(Kind::Directory),
        libc::DT_REG => Ok(Kind::File),
        libc::DT_LNK => Ok(Kind::Symlink),
        libc::DT_UNKNOWN => {
            // Only the mode is needed; do not ask for timestamps or a birth
            // time the recursion will never read.
            let mut stat: libc::statx = unsafe { std::mem::zeroed() };
            // SAFETY: same contract as `statx_at`.
            let status = unsafe {
                libc::statx(
                    directory,
                    name.as_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW | libc::AT_STATX_SYNC_AS_STAT,
                    libc::STATX_MODE,
                    &mut stat,
                )
            };
            if status != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(kind_of_mode(stat.stx_mode))
        }
        _ => Ok(Kind::Other),
    }
}

/// `statx` for a caller that only needs size/kind, without asking the file
/// system for a birth time it will not use.
pub(crate) fn statx_size_at(directory: RawFd, name: &CStr) -> io::Result<libc::statx> {
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: same contract as `statx_at`; the mask omits `STATX_BTIME`.
    let status = unsafe {
        libc::statx(
            directory,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW | libc::AT_STATX_SYNC_AS_STAT,
            libc::STATX_BASIC_STATS,
            &mut stat,
        )
    };
    if status == 0 {
        Ok(stat)
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(crate) fn kind_of_mode(mode: u16) -> Kind {
    match u32::from(mode) & libc::S_IFMT {
        libc::S_IFDIR => Kind::Directory,
        libc::S_IFREG => Kind::File,
        libc::S_IFLNK => Kind::Symlink,
        _ => Kind::Other,
    }
}

/// Opens a child directory without following a symlink.
pub(crate) fn open_dir_at(directory: RawFd, name: &CStr) -> io::Result<Dir> {
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let fd = unsafe {
        libc::openat(
            directory,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a descriptor this call now owns.
    Ok(Dir {
        file: unsafe { File::from_raw_fd(fd) },
    })
}

/// Removes one child. `directory` names a directory entry; `remove_dir` must
/// be set for a directory and clear for every other kind.
pub(crate) fn unlink_at(directory: RawFd, name: &CStr, remove_dir: bool) -> io::Result<()> {
    let flags = if remove_dir { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: `name` is NUL-terminated and outlives the call.
    if unsafe { libc::unlinkat(directory, name.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Replaces the permission bits of `name` (symlinks are never passed here).
pub(crate) fn chmod_at(directory: RawFd, name: &CStr, mode: u32) -> io::Result<()> {
    // SAFETY: `name` is NUL-terminated and outlives the call.
    if unsafe { libc::fchmodat(directory, name.as_ptr(), mode as libc::mode_t, 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Changes the owner of `name` without following a symlink.
pub(crate) fn chown_at(
    directory: RawFd,
    name: &CStr,
    uid: Option<u32>,
    gid: Option<u32>,
) -> io::Result<()> {
    // `-1` is the kernel's "leave this field alone".
    let uid = uid.map_or(!0, |uid| uid as libc::uid_t);
    let gid = gid.map_or(!0, |gid| gid as libc::gid_t);
    // SAFETY: `name` is NUL-terminated and outlives the call.
    if unsafe {
        libc::fchownat(
            directory,
            name.as_ptr(),
            uid,
            gid,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The path a child is displayed as, built from the parent's spelling and the
/// entry's own bytes. The syscalls never use it; progress reporting does.
pub(crate) fn child_path(parent: &Path, name: &CStr) -> std::path::PathBuf {
    parent.join(std::ffi::OsStr::from_bytes(name.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn reads_entries_and_resolves_their_kinds() {
        let directory =
            std::env::temp_dir().join(format!("dae-linux-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("sub")).expect("create sub");
        std::fs::write(directory.join("file"), b"x").expect("write file");
        std::os::unix::fs::symlink("file", directory.join("link")).expect("create link");

        let dir = Dir::open(&directory).expect("open directory");
        let mut names = Vec::new();
        for_each_entry(dir.fd(), |name, d_type| {
            let kind = resolved_kind(dir.fd(), name, d_type).expect("resolve kind");
            names.push((name.to_string_lossy().into_owned(), kind));
            Ok(())
        })
        .expect("walk entries");

        names.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            names,
            vec![
                ("file".to_owned(), Kind::File),
                ("link".to_owned(), Kind::Symlink),
                ("sub".to_owned(), Kind::Directory),
            ]
        );

        let stat = statx_size_at(dir.fd(), c"file").expect("statx a file");
        assert_eq!(stat.stx_size, 1);
        assert_eq!(
            stat.stx_ino,
            std::fs::metadata(directory.join("file")).unwrap().ino()
        );

        std::fs::remove_dir_all(directory).expect("remove fixture");
    }

    #[test]
    fn unlinkat_removes_files_and_directories() {
        let directory =
            std::env::temp_dir().join(format!("dae-linux-unlink-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("sub")).expect("create sub");
        std::fs::write(directory.join("file"), b"x").expect("write file");

        let dir = Dir::open(&directory).expect("open");
        unlink_at(dir.fd(), c"file", false).expect("unlink file");
        unlink_at(dir.fd(), c"sub", true).expect("unlink directory");
        unlink_at(dir.fd(), c"absent", false).unwrap_err();

        std::fs::remove_dir_all(directory).expect("remove fixture");
    }
}
