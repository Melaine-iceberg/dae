//! Shortcuts for the Alt-drop side of drag and drop: `.lnk` on Windows,
//! symbolic links on Unix.
//!
//! This is the engine-free half of the Tauri shell's `create_shortcuts`. It
//! lives here now because the Qt shell needs the same operation for a link
//! drop, and the shortcut is a property of the file system rather than of a
//! window or a webview.

use super::error::FileSystemError;
use serde::{Deserialize, Serialize};

/// Link type for explicit link creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkKind {
    Symlink,
    Hardlink,
    Junction,
}

/// Explicitly creates a symbolic link, hard link, or Windows directory junction
/// at `link_path` pointing to `target`.
pub fn create_link(
    target: &str,
    link_path: &str,
    kind: LinkKind,
) -> Result<String, FileSystemError> {
    let target = target.trim();
    let link_path = link_path.trim();
    if target.is_empty() || link_path.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Target and link paths cannot be empty".into(),
        ));
    }
    if !super::vfs::is_local_path(target) || !super::vfs::is_local_path(link_path) {
        return Err(FileSystemError::InvalidInput(
            "Links can only be created on local file systems".into(),
        ));
    }

    let link = std::path::Path::new(link_path);
    if std::fs::symlink_metadata(link).is_ok() {
        return Err(FileSystemError::AlreadyExists(link_path.to_owned()));
    }
    let Some(parent) = link.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(FileSystemError::InvalidInput(format!(
            "Invalid link location: {link_path}"
        )));
    };
    if !parent.is_dir() {
        return Err(FileSystemError::NotFound(
            parent.to_string_lossy().into_owned(),
        ));
    }

    let target_path = std::path::Path::new(target);
    match kind {
        LinkKind::Hardlink => {
            let meta = std::fs::metadata(target_path)?;
            if meta.is_dir() {
                return Err(FileSystemError::InvalidInput(
                    "fs.hardlink_dir_unsupported".into(),
                ));
            }
            std::fs::hard_link(target_path, link)?;
        }
        LinkKind::Symlink => {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target_path, link)?;
            }
            #[cfg(windows)]
            {
                if target_path.is_dir() {
                    std::os::windows::fs::symlink_dir(target_path, link)?;
                } else {
                    std::os::windows::fs::symlink_file(target_path, link)?;
                }
            }
        }
        LinkKind::Junction => {
            #[cfg(windows)]
            {
                create_junction_windows(target_path, link)?;
            }
            #[cfg(not(windows))]
            {
                let _ = target_path;
                return Err(FileSystemError::Unsupported(
                    "fs.junction_windows_only".into(),
                ));
            }
        }
    }

    Ok(link_path.to_owned())
}

/// Retargets an existing symbolic link atomically (Unix) or with rollback (Windows).
/// Refuses to touch anything that is not a symbolic link.
pub fn retarget_symlink(link_path: &str, new_target: &str) -> Result<(), FileSystemError> {
    let link_path = link_path.trim();
    let new_target = new_target.trim();
    if link_path.is_empty() || new_target.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Link path and new target cannot be empty".into(),
        ));
    }
    if !super::vfs::is_local_path(link_path) {
        return Err(FileSystemError::InvalidInput(
            "Only local symbolic links can be edited".into(),
        ));
    }
    let link = std::path::Path::new(link_path);
    let meta = std::fs::symlink_metadata(link)?;
    if !meta.file_type().is_symlink() {
        return Err(FileSystemError::InvalidInput(
            "The selected entry is not a symbolic link".into(),
        ));
    }

    #[cfg(unix)]
    {
        let parent = link
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let name = link
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("link");
        let tmp = parent.join(format!(
            ".{name}.dae-relink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::os::unix::fs::symlink(new_target, &tmp)?;
        if let Err(err) = std::fs::rename(&tmp, link) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        let is_dir_link = meta.file_type().is_symlink_dir()
            || std::fs::metadata(link).is_ok_and(|m| m.is_dir());
        let old_target = std::fs::read_link(link)?;
        if is_dir_link {
            std::fs::remove_dir(link)?;
        } else {
            std::fs::remove_file(link)?;
        }
        let create_res = if is_dir_link || std::path::Path::new(new_target).is_dir() {
            std::os::windows::fs::symlink_dir(new_target, link)
        } else {
            std::os::windows::fs::symlink_file(new_target, link)
        };
        if let Err(err) = create_res {
            let _ = if is_dir_link {
                std::os::windows::fs::symlink_dir(&old_target, link)
            } else {
                std::os::windows::fs::symlink_file(&old_target, link)
            };
            return Err(err.into());
        }
        Ok(())
    }
}

#[cfg(windows)]
fn create_junction_windows(
    target: &std::path::Path,
    link: &std::path::Path,
) -> Result<(), FileSystemError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows::core::PCWSTR;

    if !target.is_dir() {
        return Err(FileSystemError::InvalidInput(
            "Directory junctions require an existing folder target".into(),
        ));
    }
    let abs_target = crate::types::canonical_path(target).unwrap_or_else(|_| target.to_path_buf());
    let target_str = abs_target.to_string_lossy().into_owned();
    let substitute = if target_str.starts_with(r"\\?\") {
        target_str.replace(r"\\?\", r"\??\")
    } else {
        format!(r"\??\{target_str}")
    };
    let print_name = target_str.strip_prefix(r"\\?\").unwrap_or(&target_str);

    let sub_utf16: Vec<u16> = substitute.encode_utf16().collect();
    let print_utf16: Vec<u16> = print_name.encode_utf16().collect();
    let sub_bytes = (sub_utf16.len() * 2) as u16;
    let print_bytes = (print_utf16.len() * 2) as u16;

    // REPARSE_DATA_BUFFER for IO_REPARSE_TAG_MOUNT_POINT (0xA0000003).
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    let path_buf_len = (sub_bytes + 2 + print_bytes + 2) as usize;
    let mut buf = Vec::with_capacity(16 + path_buf_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(8u16 + path_buf_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buf.extend_from_slice(&sub_bytes.to_le_bytes()); // SubstituteNameLength
    buf.extend_from_slice(&(sub_bytes + 2).to_le_bytes()); // PrintNameOffset
    buf.extend_from_slice(&print_bytes.to_le_bytes()); // PrintNameLength
    for u in sub_utf16 {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in print_utf16 {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    std::fs::create_dir(link)?;
    let link_wide: Vec<u16> = link
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            PCWSTR::from_raw(link_wide.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match handle {
        Ok(h) => h,
        Err(err) => {
            let _ = std::fs::remove_dir(link);
            return Err(FileSystemError::Io(err.to_string()));
        }
    };
    let mut returned = 0u32;
    let res = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            Some(buf.as_ptr() as *const _),
            buf.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if let Err(err) = res {
        let _ = std::fs::remove_dir(link);
        return Err(FileSystemError::Io(err.to_string()));
    }
    Ok(())
}

/// Creates one shortcut per source inside `destination`, returning their paths.
///
/// Windows writes `.lnk` files that carry the source as path and description,
/// named `name - Shortcut.lnk`, `name - Shortcut (2).lnk`, … the way Explorer
/// does. Unix creates symbolic links named `Link to name`, the desktop
/// convention; the collision counter goes before the extension
/// (`Link to name (2).txt`) so the file type stays readable.
pub fn create_shortcuts(
    sources: &[String],
    destination: &str,
) -> Result<Vec<String>, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry to link".into(),
        ));
    }

    #[cfg(windows)]
    {
        create_shortcuts_windows(sources, destination)
    }
    #[cfg(unix)]
    {
        create_shortcuts_unix(sources, destination)
    }
}

#[cfg(windows)]
fn create_shortcuts_windows(
    sources: &[String],
    destination: &str,
) -> Result<Vec<String>, FileSystemError> {
    use std::iter::once;

    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HRESULT, Interface, PCWSTR};

    /// RAII COM apartment. `owned` records whether this call initialized COM:
    /// S_FALSE (0x1) means the thread already had an apartment, so dropping
    /// must not uninitialize it.
    struct CoApartment {
        owned: bool,
    }
    impl CoApartment {
        fn enter() -> Result<Self, FileSystemError> {
            let result: HRESULT =
                unsafe { CoInitializeEx(Some(std::ptr::null()), COINIT_APARTMENTTHREADED) };
            match result.0 {
                0 => Ok(Self { owned: true }),
                1 => Ok(Self { owned: false }),
                _ => Err(FileSystemError::Internal(format!(
                    "CoInitializeEx failed with HRESULT {:#010x}",
                    result.0
                ))),
            }
        }
    }
    impl Drop for CoApartment {
        fn drop(&mut self) {
            if self.owned {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(once(0)).collect()
    }

    let _apartment = CoApartment::enter()?;

    let mut created = Vec::new();
    for source in sources {
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;

        let source_wide = wide_null(source);
        unsafe {
            link.SetPath(PCWSTR::from_raw(source_wide.as_ptr()))
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
            // Explorer-style description so the shortcut's tooltip mirrors
            // what the shell itself would have written.
            link.SetDescription(PCWSTR::from_raw(source_wide.as_ptr()))
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        }

        let stem = std::path::Path::new(source)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                FileSystemError::InvalidInput(format!("Cannot derive a name from {source}"))
            })?;
        let link_path = unique_shortcut_path(destination, stem);

        let persist: IPersistFile = link
            .cast::<IPersistFile>()
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        let link_wide = wide_null(&link_path);
        unsafe {
            persist
                .Save(PCWSTR::from_raw(link_wide.as_ptr()), true)
                .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        }

        created.push(link_path);
    }

    Ok(created)
}

/// `{destination}/Link to {name}`, appending ` (2)`, ` (3)`… while the name
/// is taken. The counter goes before the extension so type detection still
/// sees it; `symlink_metadata` also counts broken links as taken names.
#[cfg(unix)]
fn unique_link_path(destination: &str, name: &str) -> String {
    let base = if destination.ends_with('/') {
        destination.to_string()
    } else {
        format!("{destination}/")
    };

    let mut candidate = format!("{base}Link to {name}");
    let mut counter = 2u32;
    while std::fs::symlink_metadata(&candidate).is_ok() {
        candidate = match name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => {
                format!("{base}Link to {stem} ({counter}).{extension}")
            }
            _ => format!("{base}Link to {name} ({counter})"),
        };
        counter += 1;
    }
    candidate
}

#[cfg(unix)]
fn create_shortcuts_unix(
    sources: &[String],
    destination: &str,
) -> Result<Vec<String>, FileSystemError> {
    let mut created = Vec::new();
    for source in sources {
        let name = std::path::Path::new(source)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                FileSystemError::InvalidInput(format!("Cannot derive a name from {source}"))
            })?;
        let link_path = unique_link_path(destination, name);
        std::os::unix::fs::symlink(source, &link_path)?;
        created.push(link_path);
    }
    Ok(created)
}

/// `{destination}\{stem} - Shortcut.lnk`, appending ` (2)`, ` (3)`… while the
/// name is taken — the same scheme Explorer uses.
#[cfg(windows)]
fn unique_shortcut_path(destination: &str, stem: &str) -> String {
    let separator = if destination.contains('\\') && !destination.contains('/') {
        '\\'
    } else {
        '/'
    };
    let base = if destination.ends_with('\\') || destination.ends_with('/') {
        destination.to_string()
    } else {
        format!("{destination}{separator}")
    };

    let mut candidate = format!("{base}{stem} - Shortcut.lnk");
    let mut counter = 2u32;
    while std::path::Path::new(&candidate).exists() {
        candidate = format!("{base}{stem} - Shortcut ({counter}).lnk");
        counter += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn shortcut_names_grow_until_they_are_free() {
        let directory =
            std::env::temp_dir().join(format!("dae-shortcut-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create test directory");
        let destination = directory.to_string_lossy().into_owned();

        let first = unique_shortcut_path(&destination, "report.txt");
        assert!(first.ends_with("report.txt - Shortcut.lnk"));
        std::fs::write(&first, b"").expect("occupy the first name");

        let second = unique_shortcut_path(&destination, "report.txt");
        assert!(second.ends_with("report.txt - Shortcut (2).lnk"));

        std::fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[cfg(unix)]
    #[test]
    fn link_names_grow_until_they_are_free() {
        let directory =
            std::env::temp_dir().join(format!("dae-link-name-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create test directory");
        let destination = directory.to_string_lossy().into_owned();

        let first = unique_link_path(&destination, "report.txt");
        assert!(first.ends_with("Link to report.txt"));
        std::fs::write(&first, b"").expect("occupy the first name");

        let second = unique_link_path(&destination, "report.txt");
        assert!(second.ends_with("Link to report (2).txt"));
        std::fs::write(&second, b"").expect("occupy the second name");

        // A broken symlink still occupies its name.
        let broken = directory.join("Link to report (3).txt");
        std::os::unix::fs::symlink(directory.join("missing"), &broken).expect("broken link");
        let fourth = unique_link_path(&destination, "report.txt");
        assert!(fourth.ends_with("Link to report (4).txt"));

        // Extensionless names take the counter at the end.
        let plain = unique_link_path(&destination, "README");
        assert!(plain.ends_with("Link to README"));
        std::fs::write(&plain, b"").expect("occupy the plain name");
        let plain_second = unique_link_path(&destination, "README");
        assert!(plain_second.ends_with("Link to README (2)"));

        std::fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[cfg(unix)]
    #[test]
    fn creates_real_symbolic_links() {
        let root = std::env::temp_dir().join(format!("dae-link-test-{}", std::process::id()));
        let file = root.join("source.txt");
        let folder = root.join("folder");
        let destination = root.join("links");
        std::fs::create_dir_all(&destination).expect("create destination");
        std::fs::create_dir_all(&folder).expect("create source folder");
        std::fs::write(&file, b"payload").expect("write source");

        let sources = vec![
            file.to_string_lossy().into_owned(),
            folder.to_string_lossy().into_owned(),
        ];
        let destination = destination.to_string_lossy().into_owned();
        let created = create_shortcuts(&sources, &destination).expect("create links");

        assert_eq!(created.len(), 2);
        assert!(created[0].ends_with("Link to source.txt"));
        assert!(created[1].ends_with("Link to folder"));
        for (path, target) in created.iter().zip([&file, &folder]) {
            let metadata = std::fs::symlink_metadata(path).expect("link exists");
            assert!(metadata.file_type().is_symlink());
            assert_eq!(std::fs::read_link(path).expect("read link"), *target);
        }
        assert_eq!(
            std::fs::read(&created[0]).expect("read through link"),
            b"payload"
        );

        // Linking the same source again grows the name instead of failing.
        let again = create_shortcuts(&sources[..1], &destination).expect("create second link");
        assert!(again[0].ends_with("Link to source (2).txt"));

        std::fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn creates_links_and_retargets_symlink() {
        let root = std::env::temp_dir().join(format!("dae-explicit-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file_a = root.join("a.txt");
        let file_b = root.join("b.txt");
        let folder = root.join("dir");
        std::fs::write(&file_a, b"aaa").unwrap();
        std::fs::write(&file_b, b"bbb").unwrap();
        std::fs::create_dir_all(&folder).unwrap();

        // Hardlink to file works; hardlink to directory is rejected.
        let hard = root.join("hard.txt");
        create_link(
            file_a.to_str().unwrap(),
            hard.to_str().unwrap(),
            LinkKind::Hardlink,
        )
        .unwrap();
        assert_eq!(std::fs::read(&hard).unwrap(), b"aaa");
        assert!(
            create_link(
                folder.to_str().unwrap(),
                root.join("hard_dir").to_str().unwrap(),
                LinkKind::Hardlink
            )
            .is_err()
        );

        // Collision rejected.
        assert!(
            create_link(
                file_b.to_str().unwrap(),
                hard.to_str().unwrap(),
                LinkKind::Hardlink
            )
            .is_err()
        );

        // Retarget refuses regular files.
        assert!(retarget_symlink(file_a.to_str().unwrap(), file_b.to_str().unwrap()).is_err());

        #[cfg(unix)]
        {
            let sym = root.join("sym.txt");
            create_link(
                file_a.to_str().unwrap(),
                sym.to_str().unwrap(),
                LinkKind::Symlink,
            )
            .unwrap();
            assert_eq!(std::fs::read(&sym).unwrap(), b"aaa");
            retarget_symlink(sym.to_str().unwrap(), file_b.to_str().unwrap()).unwrap();
            assert_eq!(std::fs::read(&sym).unwrap(), b"bbb");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn writes_a_real_windows_shortcut() {
        let root = std::env::temp_dir().join(format!("dae-shortcut-com-{}", std::process::id()));
        let target = root.join("source.txt");
        let destination = root.join("links");
        std::fs::create_dir_all(&destination).expect("create destination");
        std::fs::write(&target, b"payload").expect("write source");

        let created = create_shortcuts(
            &[target.to_string_lossy().into_owned()],
            &destination.to_string_lossy(),
        )
        .expect("create shortcut");

        assert_eq!(created.len(), 1);
        assert!(created[0].ends_with("source - Shortcut.lnk"));
        let metadata = std::fs::metadata(&created[0]).expect("shortcut exists");
        assert!(metadata.len() > 0);

        std::fs::remove_dir_all(root).expect("remove test directory");
    }
}
