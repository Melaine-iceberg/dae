//! Trash (recycle bin) browsing: listing, restoring, purging, and emptying.
//!
//! Listing the whole bin is expensive through the shell, so the delete flow
//! records `(parent, name)` pairs instead of enumerating — see
//! `commands::trash_entries` — and Windows lists, restores, purges, and empties
//! it by operating on its own `$I`/`$R` metadata files — see `recycle_bin`.
//! Other freedesktop systems keep the shell-backed operations: they are
//! user-initiated, confirmed, and progress-reported, so the shell cost is paid
//! once per operation there.
//!
//! Listing is a deliberate scan, so it runs on blocking threads; the long
//! restore/purge operations stream progress.
//!
//! Linux lists by reading the freedesktop `.trashinfo` files directly — see
//! `freedesktop` — because the `trash` crate's per-entry metadata call counts
//! a deleted directory's children only for the view to discard the count.
//! Other freedesktop systems list through the `trash` crate, whose
//! `os_limited` API only compiles on Windows and freedesktop-compliant Unix.
//! macOS keeps the Trash as a private Finder domain and the crate supports only
//! `delete` there. On macOS the four commands run directly against `~/.Trash`
//! plus the Finder put-back records in `~/.Trash/.DS_Store` — see
//! `macos_trash.rs` — so the whole trash view works there too.

use serde::Serialize;

#[cfg(all(
    unix,
    not(target_os = "macos"),
    not(target_os = "ios"),
    not(target_os = "android"),
    not(target_os = "linux")
))]
use super::types::path_to_string;

/// One entry currently sitting in the system trash.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntry {
    /// System identifier of the item inside the trash: the shell parsing
    /// name on Windows, the `.trashinfo` path on freedesktop systems.
    pub id: String,
    /// Display name of the entry as it was deleted.
    pub name: String,
    /// Folder the entry lived in before deletion; restore puts it back there.
    pub original_parent: String,
    /// Unix seconds at which the entry was deleted.
    pub time_deleted: i64,
    /// True when the entry itself is a directory.
    pub is_directory: bool,
    /// File size in bytes; `None` for directories and unknown sizes.
    pub size_bytes: Option<u64>,
}

/// Error message code reported when a restore is requested for an entry
/// whose original location is unknown (no put-back record).
#[cfg(target_os = "macos")]
const TRASH_RESTORE_NO_ORIGIN: &str = "fs.trash_restore_no_origin";

/// Linux parses the `.trashinfo` file stored beside every entry (see
/// [`freedesktop`]); the other freedesktop systems list through the `trash`
/// crate. Windows parses the recycle bin directly instead (see
/// [`recycle_bin`]); macOS keeps its Trash as a private Finder domain (see
/// [`macos_view`]).
#[cfg(all(
    unix,
    not(target_os = "macos"),
    not(target_os = "ios"),
    not(target_os = "android"),
    not(target_os = "linux")
))]
impl TrashEntry {
    fn from_item(item: &trash::TrashItem) -> Self {
        // Metadata resolution is best effort: an unreadable shell item still
        // lists (as a file of unknown size) so one bad entry cannot hide the
        // rest of the trash.
        let (is_directory, size_bytes) = match trash::os_limited::metadata(item) {
            Ok(metadata) => match metadata.size {
                trash::TrashItemSize::Bytes(bytes) => (false, Some(bytes)),
                trash::TrashItemSize::Entries(_) => (true, None),
            },
            Err(_) => (false, None),
        };

        Self {
            id: item.id.to_string_lossy().into_owned(),
            name: item.name.to_string_lossy().into_owned(),
            original_parent: path_to_string(&item.original_parent),
            time_deleted: item.time_deleted,
            is_directory,
            size_bytes,
        }
    }
}

/// Windows reads and edits the recycle bin's `$I`/`$R` pairs instead of
/// enumerating the bin through the shell; see the module for the measured
/// cost. Public to the crate so `undo` can restore and re-trash records
/// without scanning the shell's view.
#[cfg(target_os = "windows")]
pub(crate) mod recycle_bin;

/// Linux reads the freedesktop `.trashinfo` files directly and takes one
/// `symlink_metadata` per payload instead of counting deleted directories.
#[cfg(target_os = "linux")]
mod freedesktop;

/// The shell-backed implementation: restore, purge, and empty on every
/// platform the `trash` crate supports, plus the crate-backed listing on
/// freedesktop systems other than Linux.
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
mod browse {
    use super::super::error::FileSystemError;
    use super::super::progress::{
        FileOperationKind, FileOperationProgressReporter, FileOperationProgressReporterTrait,
        emit_preparing,
    };
    use super::TrashEntry;
    #[cfg(all(unix, not(target_os = "macos")))]
    use std::ffi::OsString;
    #[cfg(all(unix, not(target_os = "macos")))]
    use std::path::Path;
    #[cfg(all(unix, not(target_os = "macos")))]
    use std::path::PathBuf;

    /// See `commands::list_trash` for the contract; this half is engine-free.
    pub async fn list_trash() -> Result<Vec<TrashEntry>, FileSystemError> {
        tokio::task::spawn_blocking(|| {
            let mut entries = collect_entries()?;
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.time_deleted));
            Ok(entries)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// Every entry in the system trash, in no particular order.
    #[cfg(target_os = "windows")]
    fn collect_entries() -> Result<Vec<TrashEntry>, FileSystemError> {
        super::recycle_bin::scan()
    }

    /// Every entry in the system trash, in no particular order.
    #[cfg(target_os = "linux")]
    fn collect_entries() -> Result<Vec<TrashEntry>, FileSystemError> {
        super::freedesktop::scan()
    }

    /// Every entry in the system trash, in no particular order.
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android"),
        not(target_os = "linux")
    ))]
    fn collect_entries() -> Result<Vec<TrashEntry>, FileSystemError> {
        let items = trash::os_limited::list().map_err(trash_error)?;
        Ok(items.iter().map(TrashEntry::from_item).collect())
    }

    /// See `commands::restore_trash_entries` for the contract; this half is engine-free.
    pub async fn restore_trash_entries(
        ids: Vec<String>,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Move,
                );
                let restored = super::recycle_bin::restore(&ids, &progress)?;
                if restored == 0 {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }
                progress.finish();
                Ok(restored)
            }

            #[cfg(not(target_os = "windows"))]
            {
                let selected = take_trash_items(&ids)?;
                if selected.is_empty() {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }

                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Move,
                );
                progress.start(selected.len() as u64);

                let mut restored = 0u64;
                for item in selected {
                    let destination = restore_item(item)?;
                    restored += 1;
                    progress.advance(&destination);
                }
                progress.finish();
                Ok(restored)
            }
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// Restores selected trash entries into an explicit target directory,
    /// avoiding overwrites with the standard duplicate-name suffix.
    pub async fn restore_trash_entries_to(
        ids: Vec<String>,
        destination_dir: String,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        let target_dir = std::path::PathBuf::from(&destination_dir);
        if !target_dir.is_dir() {
            return Err(FileSystemError::NotDirectory(
                "fs.trash_destination_not_dir".into(),
            ));
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Move,
                );
                let restored = super::recycle_bin::restore_to(&ids, &target_dir, &progress)?;
                if restored == 0 {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }
                progress.finish();
                Ok(restored)
            }

            #[cfg(not(target_os = "windows"))]
            {
                let selected = take_trash_items(&ids)?;
                if selected.is_empty() {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }

                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Move,
                );
                progress.start(selected.len() as u64);

                let mut restored = 0u64;
                for item in selected {
                    let destination = restore_payload_to_dir(&item, &target_dir)?;
                    restored += 1;
                    progress.advance(&destination);
                }
                progress.finish();
                Ok(restored)
            }
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// See `commands::delete_trash_entries` for the contract; this half is engine-free.
    pub async fn delete_trash_entries(
        ids: Vec<String>,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Delete,
                );
                let purged = super::recycle_bin::purge(&ids, &progress)?;
                if purged == 0 {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }
                progress.finish();
                Ok(purged)
            }

            #[cfg(not(target_os = "windows"))]
            {
                let selected = take_trash_items(&ids)?;
                if selected.is_empty() {
                    return Err(FileSystemError::InvalidInput(
                        "fs.trash_entries_missing".into(),
                    ));
                }

                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Delete,
                );
                progress.start(selected.len() as u64);

                let mut purged = 0u64;
                for item in selected {
                    let original = item.original_path();
                    trash::os_limited::purge_all(std::iter::once(item)).map_err(trash_error)?;
                    purged += 1;
                    progress.advance(&original);
                }
                progress.finish();
                Ok(purged)
            }
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// See `commands::empty_trash` for the contract; this half is engine-free.
    pub async fn empty_trash(
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Delete,
                );
                let purged = super::recycle_bin::empty(&progress)?;
                if purged > 0 {
                    progress.finish();
                }
                Ok(purged)
            }

            #[cfg(not(target_os = "windows"))]
            {
                let items = trash::os_limited::list().map_err(trash_error)?;
                if items.is_empty() {
                    return Ok(0);
                }

                let progress = FileOperationProgressReporter::new(
                    std::sync::Arc::clone(&host),
                    operation_id,
                    FileOperationKind::Delete,
                );
                progress.start(items.len() as u64);

                let mut purged = 0u64;
                for item in items {
                    let original = item.original_path();
                    trash::os_limited::purge_all(std::iter::once(item)).map_err(trash_error)?;
                    purged += 1;
                    progress.advance(&original);
                }
                progress.finish();
                Ok(purged)
            }
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// Fetches the current trash contents and keeps only the items whose id the
    /// caller asked for. Entries purged or restored elsewhere meanwhile are
    /// silently dropped; an empty result is reported as an error by the caller.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn take_trash_items(ids: &[String]) -> Result<Vec<trash::TrashItem>, FileSystemError> {
        let wanted: Vec<OsString> = ids.iter().map(OsString::from).collect();
        let items = trash::os_limited::list().map_err(trash_error)?;
        Ok(items
            .into_iter()
            .filter(|item| wanted.contains(&item.id))
            .collect())
    }

    /// Restores one entry where the user can see it again.
    ///
    /// `trash::os_limited::restore_all` recreates the original parent, which
    /// contradicts the trash page's promise ("原位置不存在时放回主目录") and
    /// fails outright when an unplugged medium took that parent with it. The
    /// id names the payload's `.trashinfo`, so a missing parent can be
    /// redirected to the home directory.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn restore_item(item: trash::TrashItem) -> Result<PathBuf, FileSystemError> {
        let original = item.original_path();
        if item.original_parent.is_dir() {
            trash::os_limited::restore_all(std::iter::once(item)).map_err(trash_error)?;
            return Ok(original);
        }

        let home = dirs::home_dir()
            .ok_or_else(|| FileSystemError::InvalidInput("fs.trash_restore_no_home".into()))?;
        restore_payload_to_dir(&item, &home)
    }

    /// Moves one freedesktop trash payload into `directory`, under a name that
    /// does not collide with what is already there, and drops its `.trashinfo`.
    ///
    /// A rename is the normal case (the same filesystem); `copy_entry_unreported`
    /// covers a payload on a mount whose target is elsewhere, then the trash
    /// copy is removed only after the copy succeeded.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn restore_payload_to_dir(
        item: &trash::TrashItem,
        directory: &Path,
    ) -> Result<PathBuf, FileSystemError> {
        let info = PathBuf::from(&item.id);
        let stem = info
            .file_stem()
            .ok_or_else(|| FileSystemError::InvalidInput("fs.trash_entries_missing".into()))?;
        let payload = info
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| FileSystemError::InvalidInput("fs.trash_entries_missing".into()))?
            .join("files")
            .join(stem);
        let destination = unique_restore_path(directory, &item.name.to_string_lossy())?;

        if std::fs::rename(&payload, &destination).is_err() {
            crate::fs::local::copy_entry_unreported(&payload, &destination)?;
            let metadata = std::fs::symlink_metadata(&payload)?;
            if metadata.is_dir() {
                std::fs::remove_dir_all(&payload)?;
            } else {
                std::fs::remove_file(&payload)?;
            }
        }

        std::fs::remove_file(&info)?;
        Ok(destination)
    }

    /// The first free name in `home`: the entry's own name, then the UI's
    /// "副本" spelling, then numbered variants.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn unique_restore_path(home: &Path, name: &str) -> Result<PathBuf, FileSystemError> {
        let original = home.join(name);
        if !original.try_exists()? {
            return Ok(original);
        }

        let mut attempt = 0u32;
        loop {
            let candidate = home.join(crate::fs::transfer::duplicate_name(name, attempt));
            if !candidate.try_exists()? {
                return Ok(candidate);
            }
            attempt += 1;
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn trash_error(error: trash::Error) -> FileSystemError {
        FileSystemError::Internal(error.to_string())
    }

    #[cfg(all(test, unix, not(target_os = "macos")))]
    mod tests {
        use super::*;

        fn trashed_file(root: &Path, name: &str) -> trash::TrashItem {
            let folder = root.join("Trash");
            std::fs::create_dir_all(folder.join("files")).expect("files dir");
            std::fs::create_dir_all(folder.join("info")).expect("info dir");
            std::fs::write(folder.join("files").join(name), b"payload").expect("payload");
            let info = folder.join("info").join(format!("{name}.trashinfo"));
            std::fs::write(&info, "[Trash Info]\nPath=/gone/parent/file.txt\n")
                .expect("info file");
            trash::TrashItem {
                id: info.into_os_string(),
                name: name.into(),
                original_parent: root.join("gone"),
                time_deleted: 0,
            }
        }

        #[test]
        fn a_missing_parent_sends_the_payload_home_and_drops_its_info() {
            let root = tempfile::tempdir().expect("temp dir");
            let home = root.path().join("home");
            std::fs::create_dir(&home).expect("home");
            let item = trashed_file(root.path(), "report.txt");

            let restored = restore_payload_to_dir(&item, &home).expect("restore");

            assert_eq!(restored, home.join("report.txt"));
            assert_eq!(
                std::fs::read(&restored).expect("restored bytes"),
                b"payload"
            );
            assert!(!Path::new(&item.id).exists());
            assert!(!root.path().join("Trash/files/report.txt").exists());
            assert!(!root.path().join("gone").exists());
        }

        #[test]
        fn a_home_collision_uses_the_duplicate_suffix() {
            let root = tempfile::tempdir().expect("temp dir");
            let home = root.path().join("home");
            std::fs::create_dir(&home).expect("home");
            std::fs::write(home.join("report.txt"), b"old").expect("existing");
            let item = trashed_file(root.path(), "report.txt");

            let restored = restore_payload_to_dir(&item, &home).expect("restore");

            assert_eq!(
                restored,
                home.join(crate::fs::transfer::duplicate_name("report.txt", 0))
            );
            assert_eq!(std::fs::read(home.join("report.txt")).expect("old"), b"old");
            assert_eq!(std::fs::read(&restored).expect("new"), b"payload");
        }

        #[test]
        fn restore_to_custom_directory_and_rejects_non_dir() {
            let root = tempfile::tempdir().expect("temp dir");
            let target = root.path().join("target");
            std::fs::create_dir(&target).expect("target");
            let item = trashed_file(root.path(), "custom.txt");
            let restored = restore_payload_to_dir(&item, &target).expect("restore to custom");
            assert_eq!(restored, target.join("custom.txt"));
            assert_eq!(std::fs::read(&restored).expect("bytes"), b"payload");

            let not_dir = root.path().join("plain-file");
            std::fs::write(&not_dir, b"x").expect("plain file");
            let host: std::sync::Arc<dyn crate::host::Host> =
                std::sync::Arc::new(crate::host::testing::RecordingHost::default());
            let runtime = tokio::runtime::Runtime::new().expect("rt");
            let err = runtime
                .block_on(restore_trash_entries_to(
                    vec!["dummy".to_owned()],
                    not_dir.to_string_lossy().into_owned(),
                    "op-1".to_owned(),
                    host,
                ))
                .expect_err("non-directory must fail");
            assert!(matches!(err, FileSystemError::NotDirectory(_)));
        }
    }
}

#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
pub use browse::*;

/// macOS implementation: `~/.Trash` is a plain folder, so listing, purging,
/// and emptying are direct filesystem operations, and restores replay the
/// Finder "Put Back" records parsed by `macos_trash`. The command
/// signatures are identical on every platform, so the generated bindings
/// stay stable.
#[cfg(target_os = "macos")]
mod macos_view {
    use super::super::error::FileSystemError;
    use super::super::progress::{
        FileOperationKind, FileOperationProgressReporter, FileOperationProgressReporterTrait,
        emit_preparing,
    };
    use super::super::types::path_to_string;
    use super::TrashEntry;
    use crate::fs::macos_trash::{self, TrashDiskEntry};
    use std::cmp::Reverse;
    use std::path::{Path, PathBuf};

    /// See `commands::list_trash` for the contract; this half is engine-free.
    pub async fn list_trash() -> Result<Vec<TrashEntry>, FileSystemError> {
        tokio::task::spawn_blocking(|| {
            let mut entries: Vec<TrashEntry> = macos_trash::list_entries()?
                .iter()
                .map(trash_entry)
                .collect();
            entries.sort_by_key(|entry| Reverse(entry.time_deleted));
            Ok(entries)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// See `commands::restore_trash_entries` for the contract; this half is engine-free.
    pub async fn restore_trash_entries(
        ids: Vec<String>,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

        tokio::task::spawn_blocking(move || {
            let selected = take_trash_entries(&ids)?;
            if selected.is_empty() {
                return Err(FileSystemError::InvalidInput(
                    "fs.trash_entries_missing".into(),
                ));
            }

            let progress = FileOperationProgressReporter::new(
                std::sync::Arc::clone(&host),
                operation_id,
                FileOperationKind::Move,
            );
            progress.start(selected.len() as u64);

            let mut restored = 0u64;
            for entry in selected {
                let Some(destination) = entry.original_destination() else {
                    return Err(FileSystemError::Unsupported(
                        super::TRASH_RESTORE_NO_ORIGIN.into(),
                    ));
                };
                macos_trash::restore(&entry.path, &destination)?;
                restored += 1;
                progress.advance(&destination);
            }
            progress.finish();
            Ok(restored)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// Restores selected macOS trash entries into an explicit target directory.
    pub async fn restore_trash_entries_to(
        ids: Vec<String>,
        destination_dir: String,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        let target_dir = PathBuf::from(&destination_dir);
        if !target_dir.is_dir() {
            return Err(FileSystemError::NotDirectory(
                "fs.trash_destination_not_dir".into(),
            ));
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

        tokio::task::spawn_blocking(move || {
            let selected = take_trash_entries(&ids)?;
            if selected.is_empty() {
                return Err(FileSystemError::InvalidInput(
                    "fs.trash_entries_missing".into(),
                ));
            }

            let progress = FileOperationProgressReporter::new(
                std::sync::Arc::clone(&host),
                operation_id,
                FileOperationKind::Move,
            );
            progress.start(selected.len() as u64);

            let mut restored = 0u64;
            for entry in selected {
                let mut destination = target_dir.join(&entry.name);
                let mut attempt = 0u32;
                while destination.try_exists()? {
                    destination = target_dir
                        .join(crate::fs::transfer::duplicate_name(&entry.name, attempt));
                    attempt += 1;
                }
                if std::fs::rename(&entry.path, &destination).is_err() {
                    crate::fs::local::copy_entry_unreported(&entry.path, &destination)?;
                    macos_trash::purge(&entry.path)?;
                }
                restored += 1;
                progress.advance(&destination);
            }
            progress.finish();
            Ok(restored)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// See `commands::delete_trash_entries` for the contract; this half is engine-free.
    pub async fn delete_trash_entries(
        ids: Vec<String>,
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        if ids.is_empty() {
            return Ok(0);
        }

        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

        tokio::task::spawn_blocking(move || {
            let selected = take_trash_entries(&ids)?;
            if selected.is_empty() {
                return Err(FileSystemError::InvalidInput(
                    "fs.trash_entries_missing".into(),
                ));
            }

            let progress = FileOperationProgressReporter::new(
                std::sync::Arc::clone(&host),
                operation_id,
                FileOperationKind::Delete,
            );
            progress.start(selected.len() as u64);

            let mut purged = 0u64;
            for entry in selected {
                macos_trash::purge(&entry.path)?;
                purged += 1;
                progress.advance(&entry.path);
            }
            progress.finish();
            Ok(purged)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// See `commands::empty_trash` for the contract; this half is engine-free.
    pub async fn empty_trash(
        operation_id: String,
        host: std::sync::Arc<dyn crate::host::Host>,
    ) -> Result<u64, FileSystemError> {
        emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

        tokio::task::spawn_blocking(move || {
            let entries = macos_trash::list_entries()?;
            if entries.is_empty() {
                return Ok(0);
            }

            let progress = FileOperationProgressReporter::new(
                std::sync::Arc::clone(&host),
                operation_id,
                FileOperationKind::Delete,
            );
            progress.start(entries.len() as u64);

            let mut purged = 0u64;
            for entry in &entries {
                macos_trash::purge(&entry.path)?;
                purged += 1;
                progress.advance(&entry.path);
            }
            progress.finish();

            // All entries survived; stale put-back metadata can go too.
            let _ = std::fs::remove_file(macos_trash::trash_dir()?.join(".DS_Store"));
            Ok(purged)
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
    }

    /// One listed entry. The trash path doubles as the id the frontend
    /// round-trips through the restore/purge commands.
    fn trash_entry(entry: &TrashDiskEntry) -> TrashEntry {
        TrashEntry {
            id: path_to_string(&entry.path),
            name: entry.name.clone(),
            original_parent: entry.original_parent.clone().unwrap_or_default(),
            time_deleted: entry.time_modified,
            is_directory: entry.is_directory,
            size_bytes: entry.size_bytes,
        }
    }

    /// Fetches the current trash contents and keeps only the entries whose
    /// id the caller asked for. Every id must be a direct child of
    /// `~/.Trash`, so a crafted id can never touch files outside the trash.
    /// Entries purged or restored elsewhere meanwhile are reported as an
    /// error, like on the other platforms.
    fn take_trash_entries(ids: &[String]) -> Result<Vec<TrashDiskEntry>, FileSystemError> {
        let wanted: Vec<PathBuf> = ids.iter().map(PathBuf::from).collect();
        if wanted.iter().any(|path| !macos_trash::is_trash_child(path)) {
            return Err(FileSystemError::InvalidInput(
                "fs.trash_entries_missing".into(),
            ));
        }
        let entries = macos_trash::list_entries()?;
        Ok(entries
            .into_iter()
            .filter(|entry| wanted.iter().any(|path| same_path(path, &entry.path)))
            .collect())
    }

    /// `~/.Trash` resolves through `$HOME`, so plain component comparison is
    /// exact enough — no canonicalization of a possibly-vanished entry.
    fn same_path(left: &Path, right: &Path) -> bool {
        left == right
    }
}

#[cfg(target_os = "macos")]
pub use macos_view::*;
