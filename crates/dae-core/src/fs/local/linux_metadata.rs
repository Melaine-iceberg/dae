//! fd-level Linux metadata capture and application for local copies.

use std::ffi::{CStr, CString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, Ordering};

const ACL_ACCESS: &[u8] = b"system.posix_acl_access";
const ACL_DEFAULT: &[u8] = b"system.posix_acl_default";
const INITIAL_XATTR_LIST_BYTES: usize = 256;
const INITIAL_XATTR_VALUE_BYTES: usize = 256;

#[derive(Debug)]
struct Xattr {
    name: CString,
    value: Vec<u8>,
}

#[derive(Debug, Default)]
pub(crate) struct MetadataSnapshot {
    mode: Option<u32>,
    user_xattrs: Vec<Xattr>,
    acl_access: Option<Vec<u8>>,
    acl_default: Option<Vec<u8>>,
    atime: Option<(i64, i64)>,
    mtime: Option<(i64, i64)>,
}

impl MetadataSnapshot {
    pub(crate) fn capture(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self::from_metadata(file.as_raw_fd(), &metadata))
    }

    pub(crate) fn capture_counted(file: &File, fallback: &MetadataFallback) -> io::Result<Self> {
        fallback.record_attempt();
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                fallback.record_failure("fstat", &error);
                return Err(error);
            }
        };
        Ok(Self::from_metadata_counted(
            file.as_raw_fd(),
            &metadata,
            fallback,
        ))
    }

    pub(crate) fn capture_counted_with_metadata(
        file: &File,
        metadata: &Metadata,
        fallback: &MetadataFallback,
    ) -> Self {
        fallback.record_attempt();
        Self::from_metadata_counted(file.as_raw_fd(), metadata, fallback)
    }

    fn from_metadata(fd: RawFd, metadata: &Metadata) -> Self {
        Self::from_metadata_inner(fd, metadata, None)
    }

    fn from_metadata_counted(fd: RawFd, metadata: &Metadata, fallback: &MetadataFallback) -> Self {
        Self::from_metadata_inner(fd, metadata, Some(fallback))
    }

    fn from_metadata_inner(
        fd: RawFd,
        metadata: &Metadata,
        fallback: Option<&MetadataFallback>,
    ) -> Self {
        if !metadata.is_file() && !metadata.is_dir() {
            return Self::default();
        }

        let mut snapshot = Self {
            mode: Some((metadata.mode() & 0o7777) as u32),
            atime: Some((metadata.atime(), metadata.atime_nsec())),
            mtime: Some((metadata.mtime(), metadata.mtime_nsec())),
            ..Self::default()
        };
        let is_directory = metadata.is_dir();
        let names = match list_xattr_names(fd) {
            Ok(names) => names,
            Err(error) => {
                if let Some(fallback) = fallback {
                    fallback.record_attempt();
                    fallback.record_failure("flistxattr", &error);
                } else {
                    log::warn!("Linux metadata capture: flistxattr failed: {error}");
                }
                return snapshot;
            }
        };

        for name in names {
            if !is_copied_xattr(&name, is_directory) {
                continue;
            }
            let name = match CString::new(name) {
                Ok(name) => name,
                Err(error) => {
                    log::warn!("Linux metadata capture: invalid xattr name: {error}");
                    continue;
                }
            };
            match read_xattr(fd, &name) {
                Ok(Some(value)) => {
                    if name.as_bytes() == ACL_ACCESS {
                        snapshot.acl_access = Some(value);
                    } else if name.as_bytes() == ACL_DEFAULT {
                        snapshot.acl_default = Some(value);
                    } else {
                        snapshot.user_xattrs.push(Xattr { name, value });
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if let Some(fallback) = fallback {
                        fallback.record_attempt();
                        fallback.record_failure(
                            &format!("fgetxattr({})", name.to_string_lossy()),
                            &error,
                        );
                    } else {
                        log::warn!(
                            "Linux metadata capture: fgetxattr({}) failed: {error}",
                            name.to_string_lossy()
                        );
                    }
                }
            }
        }
        snapshot
            .user_xattrs
            .sort_by(|left, right| left.name.cmp(&right.name));
        snapshot
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.mode.is_none()
            && self.user_xattrs.is_empty()
            && self.acl_access.is_none()
            && self.acl_default.is_none()
            && self.atime.is_none()
            && self.mtime.is_none()
    }

    pub(crate) fn apply(&self, file: &File, is_directory: bool) {
        // The uncounted entry point also accepts arbitrary descriptors in
        // tests. Keep its non-regular-file guard; the counted copy path already
        // owns a verified descriptor and avoids this extra stat.
        if self.is_empty() {
            return;
        }
        if let Ok(metadata) = file.metadata()
            && (metadata.is_file() || metadata.is_dir())
        {
            self.apply_inner(file, is_directory && metadata.is_dir(), None);
        }
    }

    pub(crate) fn apply_counted(
        &self,
        file: &File,
        is_directory: bool,
        fallback: &MetadataFallback,
    ) {
        self.apply_inner(file, is_directory, Some(fallback));
    }

    fn apply_inner(&self, file: &File, is_directory: bool, fallback: Option<&MetadataFallback>) {
        if self.is_empty() {
            return;
        }
        // The caller opens regular files/directories with O_NOFOLLOW (and
        // O_DIRECTORY for directories) and keeps that descriptor through the
        // copy. Do not stat it again here: the descriptor already pins the
        // object whose metadata is being applied.
        let fd = file.as_raw_fd();

        report(
            remove_xattr(fd, ACL_ACCESS),
            "fremovexattr(system.posix_acl_access)",
            fallback,
        );
        if is_directory {
            report(
                remove_xattr(fd, ACL_DEFAULT),
                "fremovexattr(system.posix_acl_default)",
                fallback,
            );
        }

        for xattr in &self.user_xattrs {
            report(
                set_xattr(fd, xattr.name.as_bytes(), &xattr.value),
                &format!("fsetxattr({})", xattr.name.to_string_lossy()),
                fallback,
            );
        }

        if let Some(value) = &self.acl_access {
            report(
                set_xattr(fd, ACL_ACCESS, value),
                "fsetxattr(system.posix_acl_access)",
                fallback,
            );
        }
        if is_directory && let Some(value) = &self.acl_default {
            report(
                set_xattr(fd, ACL_DEFAULT, value),
                "fsetxattr(system.posix_acl_default)",
                fallback,
            );
        }

        if let Some(mode) = self.mode {
            report(set_mode(fd, mode), "fchmod", fallback);
        }
        if self.atime.is_some() || self.mtime.is_some() {
            report(set_times(fd, self.atime, self.mtime), "futimens", fallback);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct MetadataFallback {
    attempted: AtomicU64,
    failures: AtomicU64,
}

impl MetadataFallback {
    pub(crate) fn attempted(&self) -> u64 {
        self.attempted.load(Ordering::Relaxed)
    }

    pub(crate) fn failures(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }

    pub(crate) fn counter(&self) -> u64 {
        self.failures()
    }

    pub(crate) fn record_attempt(&self) {
        self.attempted.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_failure(&self, operation: &str, error: &io::Error) {
        self.failures.fetch_add(1, Ordering::Relaxed);
        log::warn!("Linux metadata fallback: {operation} failed: {error}");
    }
}

fn report(result: io::Result<()>, operation: &str, fallback: Option<&MetadataFallback>) {
    if let Some(fallback) = fallback {
        fallback.attempted.fetch_add(1, Ordering::Relaxed);
    }
    if let Err(error) = result {
        if let Some(fallback) = fallback {
            fallback.record_failure(operation, &error);
        } else {
            log::warn!("Linux metadata fallback: {operation} failed: {error}");
        }
    }
}

fn is_copied_xattr(name: &[u8], is_directory: bool) -> bool {
    name.starts_with(b"user.") || name == ACL_ACCESS || is_directory && name == ACL_DEFAULT
}

fn list_xattr_names(fd: RawFd) -> io::Result<Vec<Vec<u8>>> {
    let mut size = INITIAL_XATTR_LIST_BYTES;
    loop {
        let mut buffer = vec![0u8; size];
        // SAFETY: the descriptor is borrowed for the call and the buffer is a
        // live writable allocation of `size` bytes.
        let read = unsafe { libc::flistxattr(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if read >= 0 {
            let used = read as usize;
            return Ok(buffer[..used]
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
                .map(<[u8]>::to_vec)
                .collect());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if error.raw_os_error() != Some(libc::ERANGE) {
            return Err(error);
        }

        // SAFETY: a null pointer with a zero length is the documented size query.
        let needed = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0) };
        if needed < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if needed == 0 {
            return Ok(Vec::new());
        }
        size = usize::try_from(needed)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "xattr list is too large"))?;
    }
}

fn read_xattr(fd: RawFd, name: &CStr) -> io::Result<Option<Vec<u8>>> {
    let mut size = INITIAL_XATTR_VALUE_BYTES;
    loop {
        let mut buffer = vec![0u8; size];
        // SAFETY: the name is NUL-terminated and the buffer is a live writable
        // allocation of `size` bytes.
        let read =
            unsafe { libc::fgetxattr(fd, name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if read >= 0 {
            let used = read as usize;
            return Ok(Some(buffer[..used].to_vec()));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENODATA) {
            return Ok(None);
        }
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if error.raw_os_error() != Some(libc::ERANGE) {
            return Err(error);
        }

        // SAFETY: a null pointer with a zero length is the documented size query.
        let needed = unsafe { libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
        if needed < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENODATA) {
                return Ok(None);
            }
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if needed == 0 {
            return Ok(Some(Vec::new()));
        }
        size = usize::try_from(needed)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "xattr value is too large"))?;
    }
}

fn set_xattr(fd: RawFd, name: &[u8], value: &[u8]) -> io::Result<()> {
    let name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "xattr name contains NUL"))?;
    // SAFETY: the name is NUL-terminated and the value remains live for the call.
    if unsafe { libc::fsetxattr(fd, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn remove_xattr(fd: RawFd, name: &[u8]) -> io::Result<()> {
    let name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "xattr name contains NUL"))?;
    // SAFETY: the name is NUL-terminated and the descriptor is borrowed for the call.
    if unsafe { libc::fremovexattr(fd, name.as_ptr()) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENODATA) {
        Ok(())
    } else {
        Err(error)
    }
}

fn set_mode(fd: RawFd, mode: u32) -> io::Result<()> {
    let mode = libc::mode_t::try_from(mode)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "mode is out of range"))?;
    // SAFETY: the descriptor is borrowed for the call.
    if unsafe { libc::fchmod(fd, mode) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn set_times(fd: RawFd, atime: Option<(i64, i64)>, mtime: Option<(i64, i64)>) -> io::Result<()> {
    let times = [timestamp(atime)?, timestamp(mtime)?];
    // SAFETY: both timestamps are initialized and remain live for the call.
    if unsafe { libc::futimens(fd, times.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn timestamp(value: Option<(i64, i64)>) -> io::Result<libc::timespec> {
    match value {
        Some((seconds, nanoseconds)) => Ok(libc::timespec {
            tv_sec: libc::time_t::try_from(seconds).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "timestamp is out of range")
            })?,
            tv_nsec: libc::c_long::try_from(nanoseconds).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "nanoseconds are out of range")
            })?,
        }),
        None => Ok(libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let serial = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "dae-linux-metadata-{label}-{}-{serial}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("create test directory");
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn create_file(path: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .expect("create test file")
    }

    fn open_directory(path: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .expect("open test directory")
    }

    fn set_xattr_for_test(file: &File, name: &str, value: &[u8]) {
        let name = CString::new(name).expect("xattr name");
        // SAFETY: the name is NUL-terminated and the value is live for the call.
        let result = unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        assert_eq!(
            result,
            0,
            "setxattr {name:?}: {}",
            io::Error::last_os_error()
        );
    }

    fn get_xattr_for_test(file: &File, name: &str) -> Option<Vec<u8>> {
        let name = CString::new(name).expect("xattr name");
        let mut buffer = vec![0u8; 1024 * 1024];
        // SAFETY: the name is NUL-terminated and the buffer is live and writable.
        let read = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if read < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENODATA) {
                return None;
            }
            panic!("getxattr {name:?}: {error}");
        }
        Some(buffer[..read as usize].to_vec())
    }

    fn set_mode_for_test(file: &File, mode: u32) {
        // SAFETY: the descriptor is borrowed for the call.
        assert_eq!(
            unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) },
            0,
            "fchmod: {}",
            io::Error::last_os_error()
        );
    }

    fn set_times_for_test(file: &File, atime: (i64, i64), mtime: (i64, i64)) {
        let times = [
            libc::timespec {
                tv_sec: atime.0 as libc::time_t,
                tv_nsec: atime.1 as libc::c_long,
            },
            libc::timespec {
                tv_sec: mtime.0 as libc::time_t,
                tv_nsec: mtime.1 as libc::c_long,
            },
        ];
        // SAFETY: both timestamps are initialized and live for the call.
        assert_eq!(
            unsafe { libc::futimens(file.as_raw_fd(), times.as_ptr()) },
            0,
            "futimens: {}",
            io::Error::last_os_error()
        );
    }

    fn acl_blob(entries: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut blob = Vec::with_capacity(4 + entries.len() * 8);
        blob.extend_from_slice(&2u32.to_le_bytes());
        for &(tag, permission, id) in entries {
            blob.extend_from_slice(&tag.to_le_bytes());
            blob.extend_from_slice(&permission.to_le_bytes());
            blob.extend_from_slice(&id.to_le_bytes());
        }
        blob
    }

    fn test_acl(named_user_permission: u16) -> Vec<u8> {
        // Kernels validate named-user IDs against the current user namespace;
        // an arbitrary hard-coded ID is not portable (notably inside containers).
        let current_uid = u32::try_from(unsafe { libc::getuid() }).expect("uid fits in u32");
        acl_blob(&[
            (0x01, 7, 0xFFFF_FFFF),
            (0x02, named_user_permission, current_uid),
            (0x04, 5, 0xFFFF_FFFF),
            (0x10, 5, 0xFFFF_FFFF),
            (0x20, 1, 0xFFFF_FFFF),
        ])
    }

    #[test]
    fn captures_and_applies_binary_and_large_user_xattrs() {
        let directory = TestDir::new("xattr-values");
        let source = create_file(&directory.join("source"));
        let binary = vec![0, 1, 2, 0, 255, 0, 128];
        // Large enough to exercise the ERANGE resize without exceeding the
        // per-inode inline xattr budget on Btrfs when combined with the others.
        let large: Vec<u8> = (0..(3 * 1024 + 137))
            .map(|index| ((index * 37 + 11) % 251) as u8)
            .collect();
        set_xattr_for_test(&source, "user.dae.tags", b"alpha\0beta");
        set_xattr_for_test(&source, "user.binary", &binary);
        set_xattr_for_test(&source, "user.large", &large);

        let snapshot = MetadataSnapshot::capture(&source).expect("capture");
        assert!(!snapshot.is_empty());
        assert_eq!(snapshot.user_xattrs.len(), 3);
        assert!(large.len() > INITIAL_XATTR_VALUE_BYTES);

        let destination = create_file(&directory.join("destination"));
        set_xattr_for_test(&destination, "user.dae.tags", b"stale");
        snapshot.apply(&destination, false);

        assert_eq!(
            get_xattr_for_test(&destination, "user.dae.tags").as_deref(),
            Some(b"alpha\0beta".as_slice())
        );
        assert_eq!(
            get_xattr_for_test(&destination, "user.binary").as_deref(),
            Some(binary.as_slice())
        );
        assert_eq!(
            get_xattr_for_test(&destination, "user.large").as_deref(),
            Some(large.as_slice())
        );
    }

    #[test]
    fn xattr_list_resizes_when_names_exceed_the_initial_buffer() {
        let directory = TestDir::new("xattr-list");
        let source = create_file(&directory.join("source"));
        for index in 0..24u8 {
            set_xattr_for_test(&source, &format!("user.dae.metadata.{index:02}"), &[index]);
        }

        let snapshot = MetadataSnapshot::capture(&source).expect("capture");
        assert_eq!(snapshot.user_xattrs.len(), 24);
        let destination = create_file(&directory.join("destination"));
        snapshot.apply(&destination, false);
        for index in 0..24u8 {
            assert_eq!(
                get_xattr_for_test(&destination, &format!("user.dae.metadata.{index:02}")),
                Some(vec![index])
            );
        }
    }

    #[test]
    fn xattr_filter_excludes_unowned_namespaces_and_file_default_acl() {
        assert!(is_copied_xattr(b"user.dae.tags", false));
        assert!(is_copied_xattr(ACL_ACCESS, false));
        assert!(!is_copied_xattr(ACL_DEFAULT, false));
        assert!(is_copied_xattr(ACL_DEFAULT, true));
        assert!(!is_copied_xattr(b"security.capability", true));
        assert!(!is_copied_xattr(b"trusted.example", true));
        assert!(!is_copied_xattr(b"system.other", true));
    }

    #[test]
    fn preserves_special_mode_and_nanosecond_timestamps() {
        let directory = TestDir::new("file-times");
        let mut source = create_file(&directory.join("source"));
        source.write_all(b"metadata").expect("write source");
        let atime = (1_600_000_000, 123_456_789);
        let mtime = (1_600_000_123, 987_654_321);
        set_times_for_test(&source, atime, mtime);
        set_mode_for_test(&source, 0o6751);

        let snapshot = MetadataSnapshot::capture(&source).expect("capture");
        let destination = create_file(&directory.join("destination"));
        snapshot.apply(&destination, false);

        let metadata = destination.metadata().expect("destination metadata");
        assert_eq!(metadata.mode() & 0o7777, 0o6751);
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
    }

    #[test]
    fn preserves_acl_blobs_and_directory_defaults() {
        let directory = TestDir::new("acls");
        let source_file = create_file(&directory.join("source-file"));
        let source_acl = test_acl(3);
        set_xattr_for_test(&source_file, "system.posix_acl_access", &source_acl);
        let file_snapshot = MetadataSnapshot::capture(&source_file).expect("capture file");
        assert_eq!(
            file_snapshot.acl_access.as_deref(),
            Some(source_acl.as_slice())
        );

        let destination_file = create_file(&directory.join("destination-file"));
        set_xattr_for_test(&destination_file, "system.posix_acl_access", &test_acl(1));
        file_snapshot.apply(&destination_file, false);
        assert_eq!(
            get_xattr_for_test(&destination_file, "system.posix_acl_access"),
            Some(source_acl)
        );

        let source_directory_path = directory.join("source-directory");
        std::fs::create_dir(&source_directory_path).expect("create source directory");
        let source_directory = open_directory(&source_directory_path);
        let atime = (1_600_000_200, 111_222_333);
        let mtime = (1_600_000_300, 444_555_666);
        set_times_for_test(&source_directory, atime, mtime);
        set_mode_for_test(&source_directory, 0o750);
        let access_acl = test_acl(2);
        let default_acl = test_acl(4);
        set_xattr_for_test(&source_directory, "system.posix_acl_access", &access_acl);
        set_xattr_for_test(&source_directory, "system.posix_acl_default", &default_acl);

        let directory_snapshot = MetadataSnapshot::capture(&source_directory).expect("capture dir");
        assert_eq!(
            directory_snapshot.acl_access.as_deref(),
            Some(access_acl.as_slice())
        );
        assert_eq!(
            directory_snapshot.acl_default.as_deref(),
            Some(default_acl.as_slice())
        );

        let destination_directory_path = directory.join("destination-directory");
        std::fs::create_dir(&destination_directory_path).expect("create destination directory");
        let destination_directory = open_directory(&destination_directory_path);
        set_xattr_for_test(
            &destination_directory,
            "system.posix_acl_access",
            &test_acl(6),
        );
        set_xattr_for_test(
            &destination_directory,
            "system.posix_acl_default",
            &test_acl(7),
        );
        directory_snapshot.apply(&destination_directory, true);

        assert_eq!(
            get_xattr_for_test(&destination_directory, "system.posix_acl_access"),
            Some(access_acl)
        );
        assert_eq!(
            get_xattr_for_test(&destination_directory, "system.posix_acl_default"),
            Some(default_acl)
        );
        let metadata = destination_directory
            .metadata()
            .expect("directory metadata");
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
    }

    #[test]
    fn clears_inherited_acls_when_the_source_has_none() {
        let directory = TestDir::new("inherited-acls");
        let parent_path = directory.join("parent");
        std::fs::create_dir(&parent_path).expect("create parent");
        let parent = open_directory(&parent_path);
        set_xattr_for_test(&parent, "system.posix_acl_default", &test_acl(3));

        let source_file = create_file(&directory.join("source-file"));
        let destination_file = create_file(&parent_path.join("destination-file"));
        assert!(get_xattr_for_test(&destination_file, "system.posix_acl_access").is_some());
        let file_snapshot = MetadataSnapshot::capture(&source_file).expect("capture file");
        file_snapshot.apply(&destination_file, false);
        assert_eq!(
            get_xattr_for_test(&destination_file, "system.posix_acl_access"),
            None
        );

        let source_directory_path = directory.join("source-directory");
        std::fs::create_dir(&source_directory_path).expect("create source directory");
        let source_directory = open_directory(&source_directory_path);
        let destination_directory_path = parent_path.join("destination-directory");
        std::fs::create_dir(&destination_directory_path).expect("create destination directory");
        let destination_directory = open_directory(&destination_directory_path);
        assert!(get_xattr_for_test(&destination_directory, "system.posix_acl_access").is_some());
        assert!(get_xattr_for_test(&destination_directory, "system.posix_acl_default").is_some());

        let directory_snapshot =
            MetadataSnapshot::capture(&source_directory).expect("capture directory");
        directory_snapshot.apply(&destination_directory, true);
        assert_eq!(
            get_xattr_for_test(&destination_directory, "system.posix_acl_access"),
            None
        );
        assert_eq!(
            get_xattr_for_test(&destination_directory, "system.posix_acl_default"),
            None
        );
    }

    #[test]
    fn enumeration_failure_keeps_mode_and_timestamps() {
        let directory = TestDir::new("enumeration-failure");
        let source = create_file(&directory.join("source"));
        let atime = (1_600_000_400, 222_333_444);
        let mtime = (1_600_000_500, 555_666_777);
        set_times_for_test(&source, atime, mtime);
        set_mode_for_test(&source, 0o640);
        let metadata = source.metadata().expect("source metadata");

        let snapshot = MetadataSnapshot::from_metadata(-1, &metadata);
        assert!(!snapshot.is_empty());
        assert_eq!(snapshot.mode, Some(0o640));
        assert!(snapshot.user_xattrs.is_empty());
        assert!(snapshot.acl_access.is_none());

        let destination = create_file(&directory.join("destination"));
        snapshot.apply(&destination, false);
        let metadata = destination.metadata().expect("destination metadata");
        assert_eq!(metadata.mode() & 0o7777, 0o640);
        assert_eq!((metadata.atime(), metadata.atime_nsec()), atime);
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), mtime);
    }

    #[test]
    fn counted_apply_records_failures_and_continues() {
        let directory = TestDir::new("fallback");
        let mut source = create_file(&directory.join("source"));
        source.write_all(b"fallback").expect("write source");
        set_xattr_for_test(&source, "user.dae.tags", b"tags");
        let snapshot = MetadataSnapshot::capture(&source).expect("capture");

        let destination_path = directory.join("destination");
        let destination = create_file(&destination_path);
        set_mode_for_test(&destination, 0o444);
        drop(destination);
        let destination = File::open(destination_path).expect("open read-only destination");
        let fallback = MetadataFallback::default();

        snapshot.apply_counted(&destination, false, &fallback);

        assert!(fallback.attempted() >= 4);
        assert!(fallback.failures() >= 1);
        assert_eq!(fallback.counter(), fallback.failures());
        assert_eq!(
            destination.metadata().expect("metadata").mode() & 0o7777,
            snapshot.mode.expect("mode")
        );
    }

    #[test]
    fn symlinks_are_empty_and_never_modified() {
        let directory = TestDir::new("symlink");
        let target = create_file(&directory.join("target"));
        set_xattr_for_test(&target, "user.dae.tags", b"target-tags");
        set_times_for_test(
            &target,
            (1_600_000_600, 777_888_999),
            (1_600_000_700, 111_222_333),
        );
        set_mode_for_test(&target, 0o751);
        let link_path = directory.join("link");
        std::os::unix::fs::symlink("target", &link_path).expect("create symlink");
        let link = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&link_path)
            .expect("open symlink without following");

        assert!(
            link.metadata()
                .expect("link metadata")
                .file_type()
                .is_symlink()
        );
        let empty = MetadataSnapshot::capture(&link).expect("capture symlink");
        assert!(empty.is_empty());

        let snapshot = MetadataSnapshot::capture(&target).expect("capture target");
        let before = target.metadata().expect("target metadata");
        snapshot.apply(&link, false);
        let after = target.metadata().expect("target metadata after apply");
        assert_eq!(before.mode(), after.mode());
        assert_eq!(before.atime(), after.atime());
        assert_eq!(before.atime_nsec(), after.atime_nsec());
        assert_eq!(before.mtime(), after.mtime());
        assert_eq!(before.mtime_nsec(), after.mtime_nsec());
        assert_eq!(
            get_xattr_for_test(&target, "user.dae.tags").as_deref(),
            Some(b"target-tags".as_slice())
        );
    }
}
