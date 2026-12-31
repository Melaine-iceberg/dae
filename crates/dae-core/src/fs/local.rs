//! The local-disk backend: direct `std::fs` access to drive letters, POSIX
//! paths, and UNC shares. Sibling protocol backends (smb, sftp, ...) will live
//! next to this module as they land.

mod content_cache;
mod content_search;
mod directory;
mod ignores;
mod operations;
pub(crate) mod properties;
pub(crate) mod search;
pub mod thread_qos;

#[cfg(target_os = "linux")]
pub(crate) mod linux_dir;
#[cfg(target_os = "linux")]
mod linux_directory;
#[cfg(target_os = "linux")]
mod linux_metadata;
#[cfg(target_os = "linux")]
pub(crate) mod linux_watch;
#[cfg(windows)]
mod windows_directory;
#[cfg(windows)]
pub(crate) mod windows_find;
#[cfg(windows)]
pub(crate) mod windows_relative;

pub use content_search::{
    ContentSearchParams, apply_replace_in_files_sync, preview_replace_in_files_sync,
    search_file_contents_sync, write_text_file_safe,
};
#[cfg(not(target_os = "linux"))]
pub use directory::create_directory_watcher;
pub use directory::{
    DirectoryListing, DirectoryListingCursor, build_breadcrumbs, open_canonical_listing,
    read_directory_sync, stat_named_children,
};
pub(crate) use directory::open_canonical_listing_with;
#[cfg(target_os = "linux")]
pub(crate) use directory::create_directory_watcher;
pub(crate) use directory::{
    created_at_millis, entry_state_flags, modified_at_millis, row_from,
};
pub(crate) use ignores::{ALWAYS_IGNORED, is_always_ignored_name};
#[cfg(target_os = "linux")]
pub(crate) use linux_directory::{LinuxDirIter, kind_of_mode, timestamp_millis};
#[cfg(target_os = "linux")]
pub use linux_directory::LazyMetadataReader;
#[cfg(target_os = "linux")]
pub(crate) use operations::reflink_capability_for_pair;
pub(crate) use operations::{
    copy_entries_with_metadata, copy_entry_unreported, move_entries_with_metadata,
    validate_entry_name,
};
pub use operations::{
    copy_entries_with_progress, delete_entries_with_progress, move_entries_with_progress,
    rename_entry_sync,
};
pub use properties::update_timestamps_batch;

use crate::fs::error::FileSystemError;
use crate::fs::progress::FileOperationProgressReporterTrait;
use crate::fs::types::{
    DirectoryView, EntryStat, FileProperties, NewEntryKind, PropertyChanges,
    RecursivePropertyUpdateOutcome, SearchResponse,
};
use crate::fs::vfs::{CancellationToken, Capabilities, FileSystemBackend, ListStreamHeader, ListStreamSink};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub struct LocalBackend;

impl FileSystemBackend for LocalBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities::local()
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        directory::read_directory_sync(PathBuf::from(path))
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let canonical = crate::types::canonical_path(Path::new(path))?;
        let listing =
            directory::open_canonical_listing(canonical, super::listing::FIRST_BATCH_SIZE)?;
        if !sink.on_header(ListStreamHeader {
            path: listing.view.path,
            breadcrumbs: listing.view.breadcrumbs,
        }) {
            return Ok(());
        }
        if !listing.view.entries.is_empty() && !sink.on_batch(listing.view.entries) {
            return Ok(());
        }
        let Some(mut cursor) = listing.cursor else {
            return Ok(());
        };
        let mut batch_size = super::listing::FIRST_BATCH_SIZE;
        loop {
            cancel.check()?;
            let (entries, exhausted) = cursor.take(batch_size);
            if !entries.is_empty() && !sink.on_batch(entries) {
                return Ok(());
            }
            if exhausted {
                return Ok(());
            }
            batch_size = (batch_size * 2).min(super::listing::MAX_BATCH_SIZE);
        }
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        operations::create_entry_sync(PathBuf::from(directory), name.to_owned(), kind)
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        operations::rename_entry_sync(PathBuf::from(path), new_name.to_owned())
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &super::search::SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        search::search_directory_sync(PathBuf::from(root), query, filters, is_current)
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let metadata = std::fs::symlink_metadata(PathBuf::from(path))?;

        Ok(EntryStat {
            kind: directory::entry_kind(metadata.file_type()),
            size: metadata.len(),
            modified_at: directory::modified_at_millis(&metadata),
        })
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        std::fs::create_dir(PathBuf::from(path))?;
        Ok(())
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        Ok(Box::new(std::fs::File::open(PathBuf::from(path))?))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        Ok(Box::new(std::fs::File::create(PathBuf::from(path))?))
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        use std::io::Seek;

        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(PathBuf::from(path))?;
        // Seek, not append: the engine positions the writer where its own
        // stat said the partial ends, and a sparse tail — a partial shorter
        // than the caller believed — is the resume's error to surface, not
        // a gap to write past silently.
        file.seek(std::io::SeekFrom::Start(offset))?;
        Ok(Box::new(file))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        let path = PathBuf::from(path);
        let metadata = std::fs::symlink_metadata(&path)?;

        if metadata.is_dir() {
            std::fs::remove_dir(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }

        Ok(())
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        std::fs::rename(PathBuf::from(source), PathBuf::from(destination))?;
        Ok(())
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let metadata = std::fs::symlink_metadata(source)?;
        if metadata.is_dir() {
            return Err(FileSystemError::Unsupported(format!(
                "Directory server-side copy is not supported: {source} -> {destination}"
            )));
        }
        std::fs::copy(source, destination)?;
        Ok(())
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        properties::read_properties(Path::new(path))
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        properties::update_properties(Path::new(path), changes)
    }

    fn update_properties_recursive(
        &self,
        path: &str,
        changes: &PropertyChanges,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        properties::apply_properties_recursive(Path::new(path), changes, progress)
    }
}
