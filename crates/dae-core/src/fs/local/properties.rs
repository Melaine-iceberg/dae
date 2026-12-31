//! Platform-aware file properties for the properties dialog.
//!
//! The permission model differs per OS: POSIX systems expose mode bits and
//! ownership (`chmod`/`chown`), Windows exposes DOS attribute flags
//! (`SetFileAttributesW`). Both are folded into the cross-platform
//! [`FileProperties`] model declared in `types.rs`.

use super::directory::entry_kind;
use crate::fs::error::FileSystemError;
use crate::fs::progress::FileOperationProgressReporterTrait;
use crate::fs::types::{
    EntryKind, FileProperties, PlatformProperties, PropertyChanges, RecursivePropertyUpdateOutcome,
    display_name_from_path, path_to_string,
};
#[cfg(target_os = "linux")]
use std::ffi::CStr;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::fd::RawFd;
use std::path::Path;

#[cfg(unix)]
use crate::fs::types::UnixProperties;
#[cfg(windows)]
use crate::fs::types::WindowsProperties;
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
};
#[cfg(windows)]
use windows::core::PCWSTR;

pub fn read_properties(path: &Path) -> Result<FileProperties, FileSystemError> {
    let metadata = fs::symlink_metadata(path)?;
    let kind = entry_kind(metadata.file_type());
    let target = (kind == EntryKind::Symlink)
        .then(|| fs::read_link(path).ok())
        .flatten()
        .map(|target| target.to_string_lossy().into_owned());

    // std's chmod/chown follow symlinks, so symlinks report the target's
    // metadata for size, timestamps, and permissions; a dangling link falls
    // back to the link itself.
    let detail = if kind == EntryKind::Symlink {
        fs::metadata(path).unwrap_or(metadata)
    } else {
        metadata
    };

    Ok(FileProperties {
        path: path_to_string(path),
        name: display_name_from_path(&path.to_string_lossy()),
        kind,
        size: matches!(kind, EntryKind::File | EntryKind::Symlink).then(|| detail.len()),
        created_at: timestamp_millis(detail.created()),
        modified_at: timestamp_millis(detail.modified()),
        accessed_at: timestamp_millis(detail.accessed()),
        target,
        platform: platform_properties(path, &detail),
    })
}

pub fn update_properties(path: &Path, changes: &PropertyChanges) -> Result<(), FileSystemError> {
    #[cfg(unix)]
    {
        update_unix(path, changes)?;
    }

    #[cfg(windows)]
    {
        update_windows(path, changes)?;
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, changes);
        return Err(FileSystemError::Unsupported(
            "Properties editing is not available on this platform".into(),
        ));
    }

    Ok(())
}

/// Applies `changes` to `root` and everything beneath it ("apply to enclosed
/// items"). Symlinks are skipped — chmod/chown and `SetFileAttributesW` all
/// follow links, so touching them would modify targets outside the tree.
/// Entries that cannot be updated are counted as failures and the walk moves
/// on; the result distinguishes the two so the UI can report partial success.
/// Directories are updated after their entries, deepest first, so a restrictive
/// POSIX mode cannot lock the walk out of the tree it is still descending.
pub fn apply_properties_recursive(
    root: &Path,
    changes: &PropertyChanges,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
    let plan = PropertyPlan::new(changes)?;
    let mut outcome = RecursivePropertyUpdateOutcome {
        updated: 0,
        failed: 0,
    };
    if plan.is_empty() {
        return Ok(outcome);
    }

    #[cfg(target_os = "linux")]
    {
        apply_properties_linux(root, &plan, progress, &mut outcome)?;
    }

    #[cfg(windows)]
    {
        apply_properties_windows(root, &plan, progress, &mut outcome)?;
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let total = count_walkable_entries(root)?;
        progress.start(total);

        let mut directories = vec![root.to_path_buf()];
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            // Entries under an unreadable directory were never included in
            // `total`, so there is nothing to advance for them either.
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };

            for entry in entries.flatten() {
                let path = entry.path();
                let file_type = match entry.file_type() {
                    Ok(file_type) => file_type,
                    Err(_) => {
                        outcome.failed += 1;
                        progress.advance(&path);
                        continue;
                    }
                };
                if file_type.is_symlink() {
                    continue;
                }

                if file_type.is_dir() {
                    stack.push(path.clone());
                    directories.push(path);
                } else {
                    process_entry(&path, &plan, progress, &mut outcome);
                }
            }
        }

        // Reversing discovery order puts every directory after all of its
        // descendants, which is what keeps a POSIX mode without the owner
        // execute bit from stranding the entries still inside.
        for dir in directories.into_iter().rev() {
            process_entry(&dir, &plan, progress, &mut outcome);
        }
    }

    if outcome.updated == 0 && outcome.failed > 0 {
        return Err(FileSystemError::Io(format!(
            "Failed to update properties on {} items",
            outcome.failed
        )));
    }

    Ok(outcome)
}

/// Linux applies and descends in the same walk. Applying a directory after its
/// children is still guaranteed — the recursion applies the child before
/// returning — but the walk no longer stats and re-reads the whole tree once
/// just to learn the progress denominator. The final `start` publishes the
/// count that was discovered; the UI shows an indeterminate label meanwhile.
#[cfg(target_os = "linux")]
fn apply_properties_linux(
    root: &Path,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) -> Result<(), FileSystemError> {
    progress.start(0);

    // A root that cannot be opened or listed still receives the change
    // itself, exactly as the old walk did.
    if let Ok(directory) = super::linux_dir::Dir::open(root)
        && let Ok(entries) = super::linux_dir::entries(directory.fd())
    {
        for entry in &entries {
            let child = super::linux_dir::child_path(root, entry.name());
            apply_properties_child(directory.fd(), entry, &child, plan, progress, outcome);
        }
    }

    // The root is applied last, after everything beneath it.
    progress.begin_entry(root);
    match plan.apply(root) {
        Ok(()) => outcome.updated += 1,
        Err(_) => outcome.failed += 1,
    }
    progress.advance(root);

    // `start` with the discovered count leaves the reporter's total equal to
    // what this operation actually advanced.
    progress.start(outcome.updated + outcome.failed);
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_properties_child(
    parent: RawFd,
    entry: &super::linux_dir::Entry,
    display: &Path,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) {
    let kind = match entry.kind(parent) {
        Ok(kind) => kind,
        Err(_) => {
            outcome.failed += 1;
            progress.advance(display);
            return;
        }
    };
    if kind == super::linux_dir::Kind::Symlink {
        return;
    }

    progress.begin_entry(display);
    if kind == super::linux_dir::Kind::Directory
        && let Ok(directory) = super::linux_dir::open_dir_at(parent, entry.name())
    {
        // An unreadable directory has no children to apply, but the directory
        // itself is still an entry the caller asked to change.
        if let Ok(children) = super::linux_dir::entries(directory.fd()) {
            for child in &children {
                let path = super::linux_dir::child_path(display, child.name());
                apply_properties_child(directory.fd(), child, &path, plan, progress, outcome);
            }
        }
    }

    let result = plan.apply_at(parent, entry.name()).and_then(|()| {
        if plan.has_timestamps() {
            apply_timestamps(display, plan.created_at, plan.modified_at, plan.accessed_at)
        } else {
            Ok(())
        }
    });
    match result {
        Ok(()) => outcome.updated += 1,
        Err(_) => outcome.failed += 1,
    }
    progress.advance(display);
}

/// Windows applies and descends in one pass through directory-relative
/// handles. Each directory is opened once and its children are named relative
/// to that handle (`NtOpenFile` + `FileBasicInfo`) instead of re-walking the
/// full path with `SetFileAttributesW` per entry. The enumeration already
/// carries each entry's DOS attributes, so the walk neither re-stats every
/// entry nor makes a separate counting pass just to learn the progress
/// denominator. Directories are applied after their children, the same order
/// the other platforms use; on Windows it is not required for traversal
/// (unlike a POSIX mode without `+x`) but keeping one order means the three
/// platform walks stay comparable.
#[cfg(windows)]
fn apply_properties_windows(
    root: &Path,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) -> Result<(), FileSystemError> {
    use super::windows_relative::DirHandle;

    progress.start(0);

    // Only the root's unreadability is an error, exactly as before: a
    // subdirectory the walk cannot list still gets its own attributes
    // applied by [`apply_properties_windows_children`].
    let directory = DirHandle::open_root(root)?;
    let entries = directory.entries()?;
    apply_properties_windows_entries(&directory, entries, root, plan, progress, outcome);
    drop(directory);
    // The root itself is applied last, after everything beneath it.
    process_entry(root, plan, progress, outcome);

    // The walk discovered its denominator as it went; publishing it now leaves
    // the reporter's total equal to what this operation actually advanced.
    progress.start(outcome.updated + outcome.failed);
    Ok(())
}

/// Applies the plan to one directory's already-listed children: files are
/// updated in place, subdirectories are recursed first and updated after
/// their descendants. Symlinks are skipped before either branch — the
/// attribute write follows links on the path API and these relative opens do
/// not want to touch a target outside the tree either, matching the other
/// platforms.
#[cfg(windows)]
fn apply_properties_windows_entries(
    parent: &super::windows_relative::DirHandle,
    entries: Vec<super::windows_find::OwnedEntry>,
    display: &Path,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    for entry in entries {
        if entry.is_symlink() {
            continue;
        }
        let child = display.join(OsString::from_wide(&entry.name));
        if entry.is_directory() {
            // A subdirectory the walk cannot list still gets its own attributes
            // applied below, exactly as the path-based walk did.
            if let Ok(directory) = parent.open_dir(&entry.name)
                && let Ok(children) = directory.entries()
            {
                apply_properties_windows_entries(
                    &directory, children, &child, plan, progress, outcome,
                );
            }
            apply_relative_entry(
                parent,
                &entry.name,
                &child,
                true,
                entry.attributes,
                plan,
                progress,
                outcome,
            );
        } else {
            apply_relative_entry(
                parent,
                &entry.name,
                &child,
                false,
                entry.attributes,
                plan,
                progress,
                outcome,
            );
        }
    }
}

/// Applies the plan to one child whose DOS attributes the parent's
/// enumeration already read. When the plan leaves the attributes unchanged no
/// handle is opened at all.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn apply_relative_entry(
    parent: &super::windows_relative::DirHandle,
    name: &[u16],
    display: &Path,
    is_dir: bool,
    attributes: u32,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) {
    progress.begin_entry(display);
    let flags = plan.apply_to_attributes(attributes);
    let result = (if flags == attributes {
        Ok(())
    } else {
        parent.set_child_attributes(name, is_dir, flags)
    })
    .and_then(|()| {
        if plan.has_timestamps() {
            apply_timestamps(display, plan.created_at, plan.modified_at, plan.accessed_at)
        } else {
            Ok(())
        }
    });
    match result {
        Ok(()) => outcome.updated += 1,
        Err(_) => outcome.failed += 1,
    }
    progress.advance(display);
}

/// Counts the entries a recursive walk reaches: `root` itself plus every
/// non-symlink beneath it. Unreadable directories stop the descent but their
/// unreadable-ness is only discovered when applying, mirroring that walk.
#[cfg(not(any(target_os = "linux", windows)))]
fn count_walkable_entries(root: &Path) -> Result<u64, FileSystemError> {
    let mut total = 1u64;
    let mut is_root = true;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if is_root => return Err(error.into()),
            Err(_) => continue,
        };
        is_root = false;

        for entry in entries.flatten() {
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    total += 1;
                    continue;
                }
            };
            if file_type.is_symlink() {
                continue;
            }

            total += 1;
            if file_type.is_dir() {
                stack.push(entry.path());
            }
        }
    }

    Ok(total)
}

#[cfg(not(target_os = "linux"))]
fn process_entry(
    path: &Path,
    plan: &PropertyPlan,
    progress: &dyn FileOperationProgressReporterTrait,
    outcome: &mut RecursivePropertyUpdateOutcome,
) {
    progress.begin_entry(path);
    match plan.apply(path) {
        Ok(()) => outcome.updated += 1,
        Err(_) => outcome.failed += 1,
    }
    progress.advance(path);
}

/// The resolved platform operations from a [`PropertyChanges`], applied
/// verbatim to each target entry. Owner names resolve once up front so a
/// recursive walk does not repeat NSS lookups per entry.
#[cfg(unix)]
struct PropertyPlan {
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
    created_at: Option<u64>,
    modified_at: Option<u64>,
    accessed_at: Option<u64>,
}

#[cfg(unix)]
impl PropertyPlan {
    fn new(changes: &PropertyChanges) -> Result<Self, FileSystemError> {
        let (uid, gid) = match &changes.owner {
            Some(owner) => (
                owner
                    .user
                    .as_deref()
                    .map(|user| resolve_account_id(user, true))
                    .transpose()?,
                owner
                    .group
                    .as_deref()
                    .map(|group| resolve_account_id(group, false))
                    .transpose()?,
            ),
            None => (None, None),
        };

        Ok(Self {
            mode: changes.mode,
            uid,
            gid,
            created_at: changes.created_at,
            modified_at: changes.modified_at,
            accessed_at: changes.accessed_at,
        })
    }

    fn has_timestamps(&self) -> bool {
        self.created_at.is_some() || self.modified_at.is_some() || self.accessed_at.is_some()
    }

    fn is_empty(&self) -> bool {
        self.mode.is_none() && self.uid.is_none() && self.gid.is_none() && !self.has_timestamps()
    }

    /// Applies the plan to one child through its parent descriptor. The
    /// symlink-following variants are deliberately unused: the walk skips
    /// symlinks, so this only ever names a file, directory or special entry.
    #[cfg(target_os = "linux")]
    fn apply_at(&self, directory: RawFd, name: &CStr) -> std::io::Result<()> {
        if let Some(mode) = self.mode {
            super::linux_dir::chmod_at(directory, name, mode & 0o7777)?;
        }
        if self.uid.is_some() || self.gid.is_some() {
            super::linux_dir::chown_at(directory, name, self.uid, self.gid)?;
        }
        Ok(())
    }

    fn apply(&self, path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        if let Some(mode) = self.mode {
            // Preserve the file-type bits; replace only the 12 permission bits.
            let permissions = fs::symlink_metadata(path)?.permissions();
            let full_mode = (permissions.mode() & !0o7777) | (mode & 0o7777);
            fs::set_permissions(path, fs::Permissions::from_mode(full_mode))?;
        }

        if self.uid.is_some() || self.gid.is_some() {
            std::os::unix::fs::chown(path, self.uid, self.gid)?;
        }

        if self.has_timestamps() {
            apply_timestamps(path, self.created_at, self.modified_at, self.accessed_at)?;
        }

        Ok(())
    }
}

#[cfg(windows)]
struct PropertyPlan {
    set_mask: u32,
    clear_mask: u32,
    created_at: Option<u64>,
    modified_at: Option<u64>,
    accessed_at: Option<u64>,
}

#[cfg(windows)]
impl PropertyPlan {
    fn new(changes: &PropertyChanges) -> Result<Self, FileSystemError> {
        let mut plan = Self {
            set_mask: 0,
            clear_mask: 0,
            created_at: changes.created_at,
            modified_at: changes.modified_at,
            accessed_at: changes.accessed_at,
        };

        for (value, flag) in [
            (changes.read_only, FILE_ATTRIBUTE_READONLY.0),
            (changes.hidden, FILE_ATTRIBUTE_HIDDEN.0),
            (changes.archive, FILE_ATTRIBUTE_ARCHIVE.0),
            (changes.system, FILE_ATTRIBUTE_SYSTEM.0),
        ] {
            match value {
                Some(true) => plan.set_mask |= flag,
                Some(false) => plan.clear_mask |= flag,
                None => {}
            }
        }

        Ok(plan)
    }

    fn has_timestamps(&self) -> bool {
        self.created_at.is_some() || self.modified_at.is_some() || self.accessed_at.is_some()
    }

    fn is_empty(&self) -> bool {
        self.set_mask == 0 && self.clear_mask == 0 && !self.has_timestamps()
    }

    fn apply_to_attributes(&self, attributes: u32) -> u32 {
        (attributes & !self.clear_mask) | self.set_mask
    }

    fn apply(&self, path: &Path) -> std::io::Result<()> {
        use std::os::windows::fs::MetadataExt;

        if self.set_mask != 0 || self.clear_mask != 0 {
            let attributes = fs::symlink_metadata(path)?.file_attributes();
            self.apply_with_attributes(path, attributes)?;
        }
        if self.has_timestamps() {
            apply_timestamps(path, self.created_at, self.modified_at, self.accessed_at)?;
        }
        Ok(())
    }

    /// The same write, with the attributes a directory enumeration already
    /// returned: no `stat` per entry on the recursive path.
    fn apply_with_attributes(&self, path: &Path, attributes: u32) -> std::io::Result<()> {
        let flags = self.apply_to_attributes(attributes);
        if flags == attributes {
            return Ok(());
        }

        set_file_attributes(path, flags)
    }
}

#[cfg(not(any(unix, windows)))]
struct PropertyPlan;

#[cfg(not(any(unix, windows)))]
impl PropertyPlan {
    fn new(_changes: &PropertyChanges) -> Result<Self, FileSystemError> {
        Err(FileSystemError::Unsupported(
            "Properties editing is not available on this platform".into(),
        ))
    }

    fn is_empty(&self) -> bool {
        true
    }

    fn apply(&self, _path: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

fn timestamp_millis(time: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    time.ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

/// Applies creation, modification, and/or access timestamps (ms since Unix epoch)
/// to a single local path. Passing `None` leaves that timestamp unchanged.
pub fn apply_timestamps(
    path: &Path,
    created_at: Option<u64>,
    modified_at: Option<u64>,
    accessed_at: Option<u64>,
) -> std::io::Result<()> {
    if created_at.is_none() && modified_at.is_none() && accessed_at.is_none() {
        return Ok(());
    }

    #[cfg(unix)]
    {
        if modified_at.is_some() || accessed_at.is_some() {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let c_path = CString::new(path.as_os_str().as_bytes())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
            let to_timespec = |ms: Option<u64>| match ms {
                Some(ms) => libc::timespec {
                    tv_sec: (ms / 1000) as _,
                    tv_nsec: ((ms % 1000) * 1_000_000) as _,
                },
                None => libc::timespec {
                    tv_sec: 0,
                    tv_nsec: libc::UTIME_OMIT as _,
                },
            };
            let times = [to_timespec(accessed_at), to_timespec(modified_at)];
            let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }

        #[cfg(target_os = "macos")]
        if let Some(cr_ms) = created_at {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let c_path = CString::new(path.as_os_str().as_bytes())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
            let mut attrlist: libc::attrlist = unsafe { std::mem::zeroed() };
            attrlist.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
            attrlist.commonattr = libc::ATTR_CMN_CRTIME;
            let ts = libc::timespec {
                tv_sec: (cr_ms / 1000) as libc::time_t,
                tv_nsec: ((cr_ms % 1000) * 1_000_000) as libc::c_long,
            };
            let rc = unsafe {
                libc::setattrlist(
                    c_path.as_ptr(),
                    &mut attrlist as *mut libc::attrlist as *mut libc::c_void,
                    &ts as *const libc::timespec as *mut libc::c_void,
                    std::mem::size_of::<libc::timespec>(),
                    0,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = created_at;
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{CloseHandle, FILETIME};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING, SetFileTime,
        };
        use windows::core::PCWSTR;

        fn ms_to_filetime(ms: u64) -> FILETIME {
            // 100-ns intervals between 1601-01-01 and 1970-01-01.
            const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
            let ticks = EPOCH_DIFF_100NS.saturating_add(ms.saturating_mul(10_000));
            FILETIME {
                dwLowDateTime: ticks as u32,
                dwHighDateTime: (ticks >> 32) as u32,
            }
        }

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR::from_raw(wide.as_ptr()),
                FILE_WRITE_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|e| std::io::Error::other(e.to_string()))?;

        let c_ft = created_at.map(ms_to_filetime);
        let a_ft = accessed_at.map(ms_to_filetime);
        let m_ft = modified_at.map(ms_to_filetime);
        let res = unsafe {
            SetFileTime(
                handle,
                c_ft.as_ref().map(|v| v as *const FILETIME),
                a_ft.as_ref().map(|v| v as *const FILETIME),
                m_ft.as_ref().map(|v| v as *const FILETIME),
            )
        };
        unsafe {
            let _ = CloseHandle(handle);
        }
        res.map_err(|e| std::io::Error::other(e.to_string()))
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, created_at, modified_at, accessed_at);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Timestamps editing is not available on this platform",
        ))
    }
}

/// Applies timestamps across a batch of paths (and recursively inside directories
/// when `recursive` is true, skipping symlinks).
pub fn update_timestamps_batch(
    paths: &[std::path::PathBuf],
    created_at: Option<u64>,
    modified_at: Option<u64>,
    accessed_at: Option<u64>,
    recursive: bool,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
    let changes = PropertyChanges {
        created_at,
        modified_at,
        accessed_at,
        ..Default::default()
    };
    let mut total = RecursivePropertyUpdateOutcome {
        updated: 0,
        failed: 0,
    };
    for path in paths {
        if recursive && path.is_dir() && !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            match apply_properties_recursive(path, &changes, progress) {
                Ok(out) => {
                    total.updated += out.updated;
                    total.failed += out.failed;
                }
                Err(_) => {
                    total.failed += 1;
                }
            }
        } else {
            progress.begin_entry(path);
            match apply_timestamps(path, created_at, modified_at, accessed_at) {
                Ok(()) => total.updated += 1,
                Err(_) => total.failed += 1,
            }
            progress.advance(path);
        }
    }
    if total.updated == 0 && total.failed > 0 {
        return Err(FileSystemError::Io(format!(
            "Failed to update timestamps on {} items",
            total.failed
        )));
    }
    Ok(total)
}

#[cfg(unix)]
fn platform_properties(path: &Path, detail: &fs::Metadata) -> PlatformProperties {
    use std::os::unix::fs::MetadataExt;

    let uid = detail.uid();
    let gid = detail.gid();

    #[cfg(target_os = "linux")]
    let (immutable, append_only, has_extended_acl, acl_summary, selinux_context) = {
        let (immutable, append_only) = read_inode_flags(path, detail);
        let (has_extended_acl, acl_summary) = read_posix_acl_summary(path, detail.is_dir());
        let selinux_context = read_selinux_context(path);
        (
            immutable,
            append_only,
            has_extended_acl,
            acl_summary,
            selinux_context,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (immutable, append_only, has_extended_acl, acl_summary, selinux_context) = {
        let _ = path;
        (false, false, false, Vec::new(), None)
    };

    PlatformProperties::Unix(UnixProperties {
        mode: detail.mode(),
        uid,
        gid,
        user_name: accounts::user_name_by_uid(uid),
        group_name: accounts::group_name_by_gid(gid),
        immutable,
        append_only,
        has_extended_acl,
        acl_summary,
        selinux_context,
    })
}

#[cfg(target_os = "linux")]
const FS_IMMUTABLE_FL: u32 = 0x0000_0010;
#[cfg(target_os = "linux")]
const FS_APPEND_FL: u32 = 0x0000_0020;

#[cfg(target_os = "linux")]
fn decode_inode_flags(flags: u32) -> (bool, bool) {
    (flags & FS_IMMUTABLE_FL != 0, flags & FS_APPEND_FL != 0)
}

#[cfg(target_os = "linux")]
fn read_inode_flags(path: &Path, detail: &fs::Metadata) -> (bool, bool) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    if !detail.is_file() && !detail.is_dir() {
        return (false, false);
    }
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    else {
        return (false, false);
    };
    let mut flags: libc::c_int = 0;
    let request = libc::_IOR::<libc::c_long>(b'f' as u32, 1);
    // SAFETY: `file` is a live fd opened with `O_NONBLOCK | O_NOFOLLOW` on a
    // regular file or directory; `FS_IOC_GETFLAGS` writes a single `int`.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), request, &mut flags) };
    if rc == 0 {
        decode_inode_flags(flags as u32)
    } else {
        (false, false)
    }
}

#[cfg(target_os = "linux")]
fn read_path_xattr(path: &Path, name: &CStr) -> Option<Vec<u8>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let read_with = |follow: bool| -> Option<Vec<u8>> {
        let mut size = 256usize;
        for _ in 0..4 {
            let mut buffer = vec![0u8; size];
            // SAFETY: `c_path` and `name` are NUL-terminated and live; `buffer`
            // is writable for `buffer.len()` bytes.
            let read = unsafe {
                if follow {
                    libc::getxattr(
                        c_path.as_ptr(),
                        name.as_ptr(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                    )
                } else {
                    libc::lgetxattr(
                        c_path.as_ptr(),
                        name.as_ptr(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                    )
                }
            };
            if read >= 0 {
                buffer.truncate(read as usize);
                return Some(buffer);
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ERANGE) {
                let needed = unsafe {
                    if follow {
                        libc::getxattr(c_path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0)
                    } else {
                        libc::lgetxattr(c_path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0)
                    }
                };
                if needed > 0 && (needed as usize) <= 64 * 1024 {
                    size = needed as usize;
                    continue;
                }
            }
            return None;
        }
        None
    };

    read_with(true).or_else(|| read_with(false))
}

#[cfg(target_os = "linux")]
fn read_selinux_context(path: &Path) -> Option<String> {
    let bytes = read_path_xattr(path, c"security.selinux")?;
    let trimmed = bytes.split(|byte| *byte == 0).next().unwrap_or(&[]);
    let text = String::from_utf8_lossy(trimmed).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(target_os = "linux")]
fn format_acl_perm(perm: u16) -> String {
    format!(
        "{}{}{}",
        if perm & 4 != 0 { 'r' } else { '-' },
        if perm & 2 != 0 { 'w' } else { '-' },
        if perm & 1 != 0 { 'x' } else { '-' }
    )
}

#[cfg(target_os = "linux")]
fn parse_posix_acl_blob(blob: &[u8]) -> Option<Vec<(u16, u16, u32)>> {
    if blob.len() < 4 || !(blob.len() - 4).is_multiple_of(8) {
        return None;
    }
    let version = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
    if version != 2 {
        return None;
    }
    let mut entries = Vec::with_capacity((blob.len() - 4) / 8);
    for chunk in blob[4..].chunks_exact(8) {
        let tag = u16::from_le_bytes([chunk[0], chunk[1]]);
        let perm = u16::from_le_bytes([chunk[2], chunk[3]]);
        let id = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        entries.push((tag, perm, id));
    }
    Some(entries)
}

#[cfg(target_os = "linux")]
fn summarize_posix_acl_blobs(access: Option<&[u8]>, default: Option<&[u8]>) -> (bool, Vec<String>) {
    const USER_OBJ: u16 = 0x01;
    const USER: u16 = 0x02;
    const GROUP_OBJ: u16 = 0x04;
    const GROUP: u16 = 0x08;
    const MASK: u16 = 0x10;
    const OTHER: u16 = 0x20;

    let format_entry = |prefix: &str, tag: u16, perm: u16, id: u32| -> String {
        let perms = format_acl_perm(perm);
        match tag {
            USER_OBJ => format!("{prefix}user::{perms}"),
            USER => {
                let name = accounts::user_name_by_uid(id).unwrap_or_else(|| id.to_string());
                format!("{prefix}user:{name}:{perms}")
            }
            GROUP_OBJ => format!("{prefix}group::{perms}"),
            GROUP => {
                let name = accounts::group_name_by_gid(id).unwrap_or_else(|| id.to_string());
                format!("{prefix}group:{name}:{perms}")
            }
            MASK => format!("{prefix}mask::{perms}"),
            OTHER => format!("{prefix}other::{perms}"),
            other => format!("{prefix}0x{other:x}:{id}:{perms}"),
        }
    };

    let mut summary = Vec::new();
    let mut has_extended = false;

    if let Some(entries) = access.and_then(parse_posix_acl_blob) {
        let extended = entries
            .iter()
            .any(|&(tag, _, _)| matches!(tag, USER | GROUP | MASK));
        if extended {
            has_extended = true;
            for (tag, perm, id) in entries {
                summary.push(format_entry("", tag, perm, id));
            }
        }
    }

    if let Some(entries) = default.and_then(parse_posix_acl_blob)
        && !entries.is_empty()
    {
        has_extended = true;
        for (tag, perm, id) in entries {
            summary.push(format_entry("default:", tag, perm, id));
        }
    }

    (has_extended, summary)
}

#[cfg(target_os = "linux")]
fn read_posix_acl_summary(path: &Path, is_dir: bool) -> (bool, Vec<String>) {
    let access = read_path_xattr(path, c"system.posix_acl_access");
    let default = if is_dir {
        read_path_xattr(path, c"system.posix_acl_default")
    } else {
        None
    };
    summarize_posix_acl_blobs(access.as_deref(), default.as_deref())
}

#[cfg(windows)]
fn platform_properties(_path: &Path, detail: &fs::Metadata) -> PlatformProperties {
    use std::os::windows::fs::MetadataExt;

    let attributes = detail.file_attributes();

    PlatformProperties::Windows(WindowsProperties {
        read_only: attributes & FILE_ATTRIBUTE_READONLY.0 != 0,
        hidden: attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0,
        archive: attributes & FILE_ATTRIBUTE_ARCHIVE.0 != 0,
        system: attributes & FILE_ATTRIBUTE_SYSTEM.0 != 0,
    })
}

#[cfg(unix)]
fn update_unix(path: &Path, changes: &PropertyChanges) -> Result<(), FileSystemError> {
    let plan = PropertyPlan::new(changes)?;
    if plan.is_empty() {
        return Ok(());
    }
    plan.apply(path).map_err(FileSystemError::from)
}

/// Resolves an owner field that accepts either a numeric id or an account
/// name, so the UI can offer a free-form input.
#[cfg(unix)]
fn resolve_account_id(value: &str, is_user: bool) -> Result<u32, FileSystemError> {
    if let Ok(id) = value.parse::<u32>() {
        return Ok(id);
    }

    let resolved = if is_user {
        accounts::uid_by_name(value)
    } else {
        accounts::gid_by_name(value)
    };

    resolved.ok_or_else(|| {
        let kind = if is_user { "user" } else { "group" };
        FileSystemError::InvalidInput(format!("Unknown {kind} account: {value}"))
    })
}

#[cfg(windows)]
fn update_windows(path: &Path, changes: &PropertyChanges) -> Result<(), FileSystemError> {
    use std::os::windows::fs::MetadataExt;

    let plan = PropertyPlan::new(changes)?;
    if plan.is_empty() {
        return Ok(());
    }

    if plan.set_mask != 0 || plan.clear_mask != 0 {
        let attributes = fs::symlink_metadata(path)?.file_attributes();
        let flags = plan.apply_to_attributes(attributes);
        if flags != attributes {
            set_file_attributes(path, flags).map_err(FileSystemError::from)?;
        }
    }

    if plan.has_timestamps() {
        apply_timestamps(path, plan.created_at, plan.modified_at, plan.accessed_at)
            .map_err(FileSystemError::from)?;
    }

    Ok(())
}

/// Raw Win32 attribute write; unlike `fs::set_permissions` it can toggle the
/// hidden/archive/system flags, not just read-only.
#[cfg(windows)]
fn set_file_attributes(path: &Path, flags: u32) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    let wide_path = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    // SAFETY: `wide_path` is nul-terminated and stays alive for the call.
    unsafe {
        SetFileAttributesW(PCWSTR(wide_path.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(flags)).map_err(
            |error| {
                // HRESULT 0x80070005 wraps Win32 ERROR_ACCESS_DENIED.
                let kind = if error.code().0 == -2147024891 {
                    std::io::ErrorKind::PermissionDenied
                } else {
                    std::io::ErrorKind::Other
                };
                std::io::Error::new(kind, error.to_string())
            },
        )
    }
}

/// NSS-aware account lookups. Names resolve through whatever the system is
/// configured with (`/etc/passwd`, SSSD, macOS Open Directory, ...), so this
/// stays correct on domain-joined machines where parsing local files fails.
#[cfg(unix)]
pub(crate) mod accounts {
    use std::ffi::{CStr, CString};

    const INITIAL_BUFFER_SIZE: usize = 1024;

    fn cstr_to_string(pointer: *const libc::c_char) -> Option<String> {
        if pointer.is_null() {
            return None;
        }

        // SAFETY: libc guarantees the pointer outlives the call and points
        // to a valid nul-terminated string.
        Some(
            unsafe { CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    pub fn user_name_by_uid(uid: u32) -> Option<String> {
        let mut buffer = vec![0 as libc::c_char; INITIAL_BUFFER_SIZE];

        loop {
            // SAFETY: `zeroed()` produces a valid all-zero `passwd`; it is a
            // plain C struct fully initialized by `getpwuid_r` on success.
            let mut passwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut result: *mut libc::passwd = std::ptr::null_mut();

            // SAFETY: all pointers reference live, correctly-sized storage.
            let code = unsafe {
                libc::getpwuid_r(
                    uid,
                    &mut passwd,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            };

            match code {
                // SAFETY: on success `result` is either null (no entry) or
                // points to `passwd`, which is still alive here; `as_ref`
                // performs the null check.
                0 => return cstr_to_string(unsafe { result.as_ref() }?.pw_name),
                libc::ERANGE => buffer.resize(buffer.len() * 2, 0),
                _ => return None,
            }
        }
    }

    pub fn uid_by_name(name: &str) -> Option<u32> {
        let name = CString::new(name).ok()?;
        let mut buffer = vec![0 as libc::c_char; INITIAL_BUFFER_SIZE];

        loop {
            // SAFETY: `zeroed()` produces a valid all-zero `passwd`; it is a
            // plain C struct fully initialized by `getpwnam_r` on success.
            let mut passwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut result: *mut libc::passwd = std::ptr::null_mut();

            // SAFETY: `name` is nul-terminated; other pointers reference
            // live, correctly-sized storage.
            let code = unsafe {
                libc::getpwnam_r(
                    name.as_ptr(),
                    &mut passwd,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            };

            match code {
                // SAFETY: on success `result` is either null (no entry) or
                // points to `passwd`, which is still alive here; `as_ref`
                // performs the null check.
                0 => return unsafe { result.as_ref() }.map(|passwd| passwd.pw_uid),
                libc::ERANGE => buffer.resize(buffer.len() * 2, 0),
                _ => return None,
            }
        }
    }

    pub fn group_name_by_gid(gid: u32) -> Option<String> {
        let mut buffer = vec![0 as libc::c_char; INITIAL_BUFFER_SIZE];

        loop {
            // SAFETY: `zeroed()` produces a valid all-zero `group`; it is a
            // plain C struct fully initialized by `getgrgid_r` on success.
            let mut group: libc::group = unsafe { std::mem::zeroed() };
            let mut result: *mut libc::group = std::ptr::null_mut();

            // SAFETY: all pointers reference live, correctly-sized storage.
            let code = unsafe {
                libc::getgrgid_r(
                    gid,
                    &mut group,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            };

            match code {
                // SAFETY: on success `result` is either null (no entry) or
                // points to `group`, which is still alive here; `as_ref`
                // performs the null check.
                0 => return cstr_to_string(unsafe { result.as_ref() }?.gr_name),
                libc::ERANGE => buffer.resize(buffer.len() * 2, 0),
                _ => return None,
            }
        }
    }

    pub fn gid_by_name(name: &str) -> Option<u32> {
        let name = CString::new(name).ok()?;
        let mut buffer = vec![0 as libc::c_char; INITIAL_BUFFER_SIZE];

        loop {
            // SAFETY: `zeroed()` produces a valid all-zero `group`; it is a
            // plain C struct fully initialized by `getgrnam_r` on success.
            let mut group: libc::group = unsafe { std::mem::zeroed() };
            let mut result: *mut libc::group = std::ptr::null_mut();

            // SAFETY: `name` is nul-terminated; other pointers reference
            // live, correctly-sized storage.
            let code = unsafe {
                libc::getgrnam_r(
                    name.as_ptr(),
                    &mut group,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            };

            match code {
                // SAFETY: on success `result` is either null (no entry) or
                // points to `group`, which is still alive here; `as_ref`
                // performs the null check.
                0 => return unsafe { result.as_ref() }.map(|group| group.gr_gid),
                libc::ERANGE => buffer.resize(buffer.len() * 2, 0),
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_support::TestProgress;
    use std::sync::atomic::Ordering as AtomicOrdering;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("dae-properties-{tag}-{}", std::process::id()))
    }

    /// `remove_dir_all` needs write and execute on every directory it walks, and
    /// the mode tests deliberately strip both.
    #[cfg(unix)]
    fn restore_traversal(paths: &[&Path]) {
        use std::os::unix::fs::PermissionsExt;

        for path in paths {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))
                .expect("restore directory permissions");
        }
    }

    #[cfg(windows)]
    fn windows_flags(properties: &FileProperties) -> &WindowsProperties {
        match &properties.platform {
            PlatformProperties::Windows(windows) => windows,
            other => panic!("expected Windows platform properties, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn toggles_archive_and_system_attributes() {
        let directory = temp_dir("attribute-toggle");
        let file = directory.join("flagged.txt");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&file, "flagged").expect("create test file");

        update_properties(
            &file,
            &PropertyChanges {
                archive: Some(true),
                system: Some(true),
                ..Default::default()
            },
        )
        .expect("set archive and system");
        let flagged = read_properties(&file).expect("read flagged properties");
        assert!(windows_flags(&flagged).archive);
        assert!(windows_flags(&flagged).system);

        update_properties(
            &file,
            &PropertyChanges {
                archive: Some(false),
                system: Some(false),
                ..Default::default()
            },
        )
        .expect("clear archive and system");
        let cleared = read_properties(&file).expect("read cleared properties");
        assert!(!windows_flags(&cleared).archive);
        assert!(!windows_flags(&cleared).system);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[cfg(windows)]
    #[test]
    fn applies_attributes_recursively() {
        let directory = temp_dir("recursive-attributes");
        let nested = directory.join("nested");
        let top_file = directory.join("top.txt");
        let nested_file = nested.join("deep.txt");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::write(&top_file, "top").expect("create top file");
        fs::write(&nested_file, "deep").expect("create nested file");

        let progress = TestProgress::new();
        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                hidden: Some(true),
                ..Default::default()
            },
            &progress,
        )
        .expect("recursive hidden apply");

        // Root + top file + nested directory + nested file.
        assert_eq!(outcome.updated, 4);
        assert_eq!(outcome.failed, 0);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );

        for path in [&directory, &top_file, &nested, &nested_file] {
            let properties = read_properties(path).expect("read properties");
            assert!(windows_flags(&properties).hidden, "{path:?} stayed visible");
        }

        let cleared = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                hidden: Some(false),
                ..Default::default()
            },
            &TestProgress::new(),
        )
        .expect("recursive hidden clear");
        assert_eq!(cleared.failed, 0);
        for path in [&directory, &top_file, &nested, &nested_file] {
            let properties = read_properties(path).expect("read properties");
            assert!(!windows_flags(&properties).hidden, "{path:?} stayed hidden");
        }

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The relative-handle walk must cover a deep tree and still apply every
    /// directory after its children, reporting the exact unit count.
    #[cfg(windows)]
    #[test]
    fn applies_attributes_through_a_deep_tree() {
        let directory = temp_dir("deep-attributes");
        let _ = fs::remove_dir_all(&directory);
        let mut current = directory.clone();
        let mut paths = vec![directory.clone()];
        for level in 0..9 {
            current = current.join(format!("level-{level}"));
            fs::create_dir_all(&current).expect("create deep directory");
            paths.push(current.clone());
            let file = current.join(format!("file-{level}.txt"));
            fs::write(&file, b"x").expect("write deep file");
            paths.push(file);
        }

        let progress = TestProgress::new();
        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                hidden: Some(true),
                ..Default::default()
            },
            &progress,
        )
        .expect("deep recursive hidden apply");
        assert_eq!(outcome.updated, 19);
        assert_eq!(outcome.failed, 0);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );
        for path in &paths {
            let properties = read_properties(path).expect("read deep properties");
            assert!(windows_flags(&properties).hidden, "{path:?} stayed visible");
        }

        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                hidden: Some(false),
                ..Default::default()
            },
            &TestProgress::new(),
        )
        .expect("deep recursive hidden clear");
        assert_eq!(outcome.updated, 19);
        assert_eq!(outcome.failed, 0);
        for path in &paths {
            let properties = read_properties(path).expect("read deep properties");
            assert!(!windows_flags(&properties).hidden, "{path:?} stayed hidden");
        }
        fs::remove_dir_all(&directory).expect("remove test directory");
    }

    /// The Windows walk must not follow a symlink into its target either.
    /// Skipped when the machine cannot create symlinks.
    #[cfg(windows)]
    #[test]
    fn recursive_apply_skips_symlinked_entries_on_windows() {
        let outside_dir = temp_dir("recursive-symlink-outside-win");
        let directory = temp_dir("recursive-symlink-tree-win");
        let _ = fs::remove_dir_all(&outside_dir);
        let _ = fs::remove_dir_all(&directory);
        let outside_file = outside_dir.join("outside.txt");
        fs::create_dir_all(&outside_dir).expect("create outside directory");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&outside_file, "outside").expect("create outside file");
        let link = directory.join("link.txt");
        if std::os::windows::fs::symlink_file(&outside_file, &link).is_err() {
            let _ = fs::remove_dir_all(&directory);
            let _ = fs::remove_dir_all(&outside_dir);
            return;
        }
        let before = read_properties(&outside_file).expect("read outside properties");

        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                hidden: Some(true),
                ..Default::default()
            },
            &TestProgress::new(),
        )
        .expect("recursive hidden apply beside a link");
        // Only the root directory: the symlink is skipped entirely.
        assert_eq!(outcome.updated, 1);
        assert_eq!(outcome.failed, 0);
        let after = read_properties(&outside_file).expect("read outside properties");
        assert_eq!(
            windows_flags(&before).hidden,
            windows_flags(&after).hidden,
            "the symlink target outside the tree was modified"
        );
        fs::remove_dir_all(&directory).expect("remove test directory");
        fs::remove_dir_all(&outside_dir).expect("remove outside directory");
    }

    #[cfg(unix)]
    #[test]
    fn applies_mode_recursively() {
        use std::os::unix::fs::MetadataExt;

        let directory = temp_dir("recursive-mode");
        let nested = directory.join("nested");
        let top_file = directory.join("top.txt");
        let nested_file = nested.join("deep.txt");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::write(&top_file, "top").expect("create top file");
        fs::write(&nested_file, "deep").expect("create nested file");

        let progress = TestProgress::new();
        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                mode: Some(0o640),
                ..Default::default()
            },
            &progress,
        )
        .expect("recursive mode apply");

        assert_eq!(outcome.updated, 4);
        assert_eq!(outcome.failed, 0);
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );

        // A mode without the execute bit leaves the caller unable to stat inside
        // the tree, so each level is checked before its traversal is handed back.
        let mode_of = |path: &Path| fs::metadata(path).expect("read metadata").mode() & 0o7777;
        assert_eq!(mode_of(&directory), 0o640);
        restore_traversal(&[&directory]);
        assert_eq!(mode_of(&top_file), 0o640, "{top_file:?} kept its mode");
        assert_eq!(mode_of(&nested), 0o640, "{nested:?} kept its mode");
        restore_traversal(&[&nested]);
        assert_eq!(
            mode_of(&nested_file),
            0o640,
            "{nested_file:?} kept its mode"
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// Windows counterpart of [`reports_recursive_property_cost`]: the same
    /// tree applied by the single-pass find walk.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture reports_recursive_property_cost_windows
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "builds a deep/wide tree and prints the recursive attribute cost"]
    fn reports_recursive_property_cost_windows() {
        use std::time::Instant;

        let directory =
            std::env::temp_dir().join(format!("dae-properties-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture root");
        for top in 0..16 {
            for middle in 0..8 {
                let parent = directory.join(format!("d{top:02}/m{middle:02}"));
                fs::create_dir_all(&parent).expect("create a nested directory");
                for file in 0..8 {
                    fs::write(parent.join(format!("f{file:02}.txt")), b"x").expect("write a file");
                }
            }
        }

        let progress = TestProgress::new();
        let started = Instant::now();
        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                archive: Some(true),
                ..Default::default()
            },
            &progress,
        )
        .expect("recursive attribute apply");
        let single_pass = started.elapsed();
        println!(
            "single-pass attributes {} entries: {:?} (updated {}, failed {})",
            outcome.updated + outcome.failed,
            single_pass,
            outcome.updated,
            outcome.failed
        );

        // The walk this replaced: count the tree first, then walk it again
        // and `symlink_metadata` every entry before deciding.
        use std::os::windows::fs::MetadataExt;
        fn apply_legacy(path: &Path) {
            let Ok(metadata) = fs::symlink_metadata(path) else {
                return;
            };
            let attributes = metadata.file_attributes();
            let flags = (attributes & !0) | FILE_ATTRIBUTE_ARCHIVE.0;
            if flags != attributes {
                let _ = set_file_attributes(path, flags);
            }
        }
        let started = Instant::now();
        let mut total = 1u64;
        let mut stack = vec![directory.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                total += 1;
                if file_type.is_dir() {
                    stack.push(entry.path());
                }
            }
        }
        let mut directories = vec![directory.clone()];
        let mut stack = vec![directory.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    directories.push(path.clone());
                    stack.push(path);
                } else {
                    apply_legacy(&path);
                }
            }
        }
        for dir in directories.into_iter().rev() {
            apply_legacy(&dir);
        }
        println!(
            "old two-pass attributes {} entries: {:?}",
            total,
            started.elapsed()
        );

        fs::remove_dir_all(&directory).expect("remove the fixture");
    }

    /// Measurement entry point for the single-pass recursive property walk.
    /// The fixture is wide and two levels deep; the mode is executable so the
    /// cleanup can still descend.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "builds a deep/wide tree and prints the recursive chmod cost"]
    fn reports_recursive_property_cost() {
        use std::time::Instant;

        let directory =
            std::env::temp_dir().join(format!("dae-properties-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create the fixture root");
        for top in 0..16 {
            for middle in 0..8 {
                let parent = directory.join(format!("d{top:02}/m{middle:02}"));
                fs::create_dir_all(&parent).expect("create a nested directory");
                for file in 0..8 {
                    fs::write(parent.join(format!("f{file:02}.txt")), b"x").expect("write a file");
                }
            }
        }

        let progress = TestProgress::new();
        let started = Instant::now();
        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                mode: Some(0o755),
                ..Default::default()
            },
            &progress,
        )
        .expect("recursive chmod");
        println!(
            "chmod {} entries: {:?} (updated {}, failed {})",
            outcome.updated + outcome.failed,
            started.elapsed(),
            outcome.updated,
            outcome.failed
        );

        fs::remove_dir_all(directory).expect("remove the fixture");
    }

    /// The walk must not follow symlinks: chmod/chown and SetFileAttributesW
    /// both dereference links, so applying through one would rewrite whatever
    /// the link points at — potentially outside the tree.
    #[cfg(unix)]
    #[test]
    fn recursive_apply_skips_symlinked_entries() {
        use std::os::unix::fs::MetadataExt;

        let outside_dir = temp_dir("recursive-symlink-outside");
        let directory = temp_dir("recursive-symlink-tree");
        let outside_file = outside_dir.join("outside.txt");
        fs::create_dir_all(&outside_dir).expect("create outside directory");
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(&outside_file, "outside").expect("create outside file");
        std::os::unix::fs::symlink(&outside_file, directory.join("link.txt"))
            .expect("create symlink");

        let outside_mode_before = fs::metadata(&outside_file).expect("read outside metadata");

        let outcome = apply_properties_recursive(
            &directory,
            &PropertyChanges {
                mode: Some(0o600),
                ..Default::default()
            },
            &TestProgress::new(),
        )
        .expect("recursive mode apply");

        // Only the root directory itself; the symlink is skipped entirely.
        assert_eq!(outcome.updated, 1);
        assert_eq!(outcome.failed, 0);

        let outside_mode_after = fs::metadata(&outside_file).expect("read outside metadata");
        assert_eq!(
            outside_mode_before.mode() & 0o7777,
            outside_mode_after.mode() & 0o7777,
            "the symlink target outside the tree was modified"
        );

        restore_traversal(&[&directory]);
        fs::remove_dir_all(directory).expect("remove test directory");
        fs::remove_dir_all(outside_dir).expect("remove outside directory");
    }

    #[test]
    fn updates_timestamps_single_and_recursive() {
        let directory = temp_dir("timestamps");
        let _ = fs::remove_dir_all(&directory);
        let nested = directory.join("nested");
        let file = nested.join("a.txt");
        fs::create_dir_all(&nested).unwrap();
        fs::write(&file, b"hello").unwrap();

        let target_ms = 1_700_000_000_000u64;
        let outcome = update_timestamps_batch(
            &[directory.clone()],
            None,
            Some(target_ms),
            Some(target_ms),
            true,
            &TestProgress::new(),
        )
        .unwrap();
        assert_eq!(outcome.updated, 3);
        assert_eq!(outcome.failed, 0);

        let props = read_properties(&file).unwrap();
        assert_eq!(props.modified_at, Some(target_ms));
        assert_eq!(props.accessed_at, Some(target_ms));

        let _ = fs::remove_dir_all(&directory);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn decodes_linux_inode_flags() {
        assert_eq!(decode_inode_flags(0), (false, false));
        assert_eq!(decode_inode_flags(FS_IMMUTABLE_FL), (true, false));
        assert_eq!(decode_inode_flags(FS_APPEND_FL), (false, true));
        assert_eq!(
            decode_inode_flags(FS_IMMUTABLE_FL | FS_APPEND_FL | 0x0008_0000),
            (true, true)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn summarizes_posix_acl_blobs_and_detects_extended_entries() {
        let make_blob = |entries: &[(u16, u16, u32)]| {
            let mut blob = Vec::with_capacity(4 + entries.len() * 8);
            blob.extend_from_slice(&2u32.to_le_bytes());
            for &(tag, perm, id) in entries {
                blob.extend_from_slice(&tag.to_le_bytes());
                blob.extend_from_slice(&perm.to_le_bytes());
                blob.extend_from_slice(&id.to_le_bytes());
            }
            blob
        };

        let basic = make_blob(&[
            (0x01, 6, 0xFFFF_FFFF),
            (0x04, 4, 0xFFFF_FFFF),
            (0x20, 4, 0xFFFF_FFFF),
        ]);
        assert_eq!(summarize_posix_acl_blobs(Some(&basic), None), (false, vec![]));

        let uid = unsafe { libc::geteuid() } as u32;
        let extended = make_blob(&[
            (0x01, 7, 0xFFFF_FFFF),
            (0x02, 5, uid),
            (0x04, 5, 0xFFFF_FFFF),
            (0x10, 5, 0xFFFF_FFFF),
            (0x20, 0, 0xFFFF_FFFF),
        ]);
        let (has_ext, summary) = summarize_posix_acl_blobs(Some(&extended), Some(&basic));
        assert!(has_ext);
        assert!(summary.iter().any(|line| line == "user::rwx"));
        assert!(summary.iter().any(|line| line.starts_with("user:") && line.ends_with(":r-x")));
        assert!(summary.iter().any(|line| line == "mask::r-x"));
        assert!(summary.iter().any(|line| line == "default:user::rw-"));
        assert_eq!(summarize_posix_acl_blobs(Some(b"bad"), None), (false, vec![]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_selinux_and_acl_xattrs_when_filesystem_supports_them() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("meta.txt");
        fs::write(&file, b"x").unwrap();

        let props = read_properties(&file).unwrap();
        assert!(matches!(props.platform, PlatformProperties::Unix(_)));

        let c_path = CString::new(file.as_os_str().as_bytes()).unwrap();
        let value = b"user.dae.probe";
        let rc = unsafe {
            libc::setxattr(
                c_path.as_ptr(),
                c"user.dae.test".as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if rc == 0 {
            assert_eq!(
                read_path_xattr(&file, c"user.dae.test").as_deref(),
                Some(value.as_slice())
            );
        }

        // Write a valid POSIX ACL with a named user entry if allowed on this FS.
        let uid = unsafe { libc::geteuid() } as u32;
        let mut acl = Vec::with_capacity(4 + 5 * 8);
        acl.extend_from_slice(&2u32.to_le_bytes());
        for &(tag, perm, id) in &[
            (0x01u16, 6u16, 0xFFFF_FFFFu32),
            (0x02, 4, uid),
            (0x04, 4, 0xFFFF_FFFF),
            (0x10, 4, 0xFFFF_FFFF),
            (0x20, 4, 0xFFFF_FFFF),
        ] {
            acl.extend_from_slice(&tag.to_le_bytes());
            acl.extend_from_slice(&perm.to_le_bytes());
            acl.extend_from_slice(&id.to_le_bytes());
        }
        let acl_rc = unsafe {
            libc::setxattr(
                c_path.as_ptr(),
                c"system.posix_acl_access".as_ptr(),
                acl.as_ptr().cast(),
                acl.len(),
                0,
            )
        };
        if acl_rc == 0 {
            let props = read_properties(&file).unwrap();
            let PlatformProperties::Unix(unix) = props.platform else {
                panic!("expected unix properties");
            };
            assert!(unix.has_extended_acl);
            assert!(unix.acl_summary.iter().any(|line| line.starts_with("mask::")));
        }
    }
}
