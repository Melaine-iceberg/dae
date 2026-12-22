//! Directory enumeration on Windows, through the shared walk in
//! [`windows_find`](super::windows_find).
//!
//! The primary walk is `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation)`
//! into a pooled 1 MiB buffer, with `FindFirstFileExW` +
//! `FIND_FIRST_EX_LARGE_FETCH` as its fallback. The measurements below are the
//! historical `FindFirstFileExW` walk and row-builder numbers; round 2 numbers
//! live in `docs/decisions/windows-performance-opportunities-round2.md`.
//!
//! `std::fs::read_dir` on Windows already asks for `FindExInfoBasic`, and its
//! source says why it stops there (`library/std/src/sys/fs/windows.rs`):
//!
//! ```text
//! We can pass FIND_FIRST_EX_LARGE_FETCH to dwAdditionalFlags to speed up things
//! more, but as we don't know user's use profile of this function, lets be
//! conservative.
//! ```
//!
//! A file manager opening a 35,000-entry folder *is* the use profile that flag
//! exists for, and it is the only difference this module makes to the system
//! calls: the same `FindExInfoBasic`, the same `FindExSearchNameMatch`, the same
//! entries in the same order. The flag asks the kernel to read a much larger
//! block of the directory into its own buffer, so the per-entry `FindNextFileW`
//! calls are served from memory rather than each costing a trip to the
//! filesystem.
//!
//! Two things make this faster than `std::fs::read_dir` rather than merely
//! different, and `bench/listing-pipeline` measures them apart:
//!
//! - `FIND_FIRST_EX_LARGE_FETCH`, above. On a 35,803 entry directory the walk
//!   goes 12.8 ms -> 9.4 ms (~26%); on 120,000 entries, 35.6 ms -> 27.1 ms
//!   (~24%).
//! - No `DirEntry` per entry. `std` clones an `Arc<PathBuf>` and copies the
//!   592-byte `WIN32_FIND_DATAW` for every entry it yields, and the row then
//!   costs `file_name()`'s wide -> `OsString` -> `String` round trip. The row
//!   here is written straight from the buffer `FindNextFileW` filled.
//!
//! Together the full listing pipeline (walk + rows + ordering) goes
//! 18.8 ms -> 13.8 ms on 35,803 entries and 51.5 ms -> 38.5 ms on 120,000.
//! What the user waits for *first* — the 512-entry head — is all but unchanged:
//! at 250 entries the two walks measured the same 0.05 ms, which is why this is
//! about the listing completing rather than the pane opening.
//!
//! # The path this opens
//!
//! A verbatim (`\\?\`) spelling, which is what `GetFullPathNameW` +
//! `prefer_verbatim` produce in `std`'s own `get_long_path`, and which the
//! listing has already resolved once: `types::canonical_path` canonicalizes and
//! then drops the prefix only where dropping it cannot change which entry is
//! named. Opening the verbatim spelling directly is what keeps a directory whose
//! path exceeds `MAX_PATH` readable — the same reason that function keeps the
//! prefix for such a path — and it means the walk never has to rebuild a path or
//! ask the OS to normalize one.
//!
//! # Why the rows are built here
//!
//! [`WindowsDirectoryEntries::take_rows`] returns the same [`ListingRow`]s
//! `local::directory` builds from a `DirEntry`, field for field: the kind from
//! the same attribute bits `std`'s `FileType` reads (including the reparse-tag
//! rule that makes a symlink a symlink), the size only for files, the same two
//! DOS attribute flags, and the modification time from the same `FILETIME`
//! `Metadata::modified` reports. `the_two_walks_build_the_same_rows` in
//! `directory.rs` pins that down against the `std` walk on a real directory,
//! because nothing else would notice if the two drifted.

use super::windows_find::{FindEntries, FindEntry, utf16_to_string_lossy};
use crate::fs::entry_codec::ListingRow;
use crate::fs::error::FileSystemError;
use crate::fs::types::EntryKind;
use std::path::Path;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY};

/// Ceiling for the rows one batch reserves up front, so a huge batch size cannot
/// ask the allocator for gigabytes before a single entry has been read. Mirrors
/// the constant the `std` walk reserves against in `local::directory`.
const MAX_BATCH_RESERVE: usize = 8192;

/// A live directory iteration, owning the shared find walk.
///
/// Owned by one thread at a time and moved to the listing's reader thread; the
/// shared walker is `Send` for the same reason `std`'s find handle is.
pub struct WindowsDirectoryEntries {
    entries: FindEntries,
}

impl WindowsDirectoryEntries {
    /// Opens `directory`, which must be canonical: the same requirement
    /// [`local::directory::open_canonical_listing`] already documents for its caller.
    pub fn open(directory: &Path) -> Result<Self, FileSystemError> {
        Ok(Self {
            entries: FindEntries::open(directory)?,
        })
    }

    /// Pulls up to `count` entries as rows, and whether the directory ran out.
    ///
    /// Same contract as `DirectoryListingCursor::take_rows`: at most `count`
    /// entries are consumed, an entry that cannot be read ends the listing
    /// rather than failing it, and the call after the last entry reports
    /// exhaustion.
    pub fn take_rows(&mut self, count: usize) -> (Vec<ListingRow>, bool) {
        let mut rows = Vec::with_capacity(count.min(MAX_BATCH_RESERVE));

        while rows.len() < count {
            let Some(entry) = self.entries.next_entry() else {
                // A mid-listing failure ends the enumeration the same way an
                // exhausted directory does; the `std` walk reports an error and
                // then exhaustion, which the listing treats identically.
                return (rows, true);
            };
            rows.push(row_from_entry(&entry));
        }

        (rows, false)
    }
}

/// The row for one decoded entry, spelled the way `local::directory::row_from`
/// spells it from the `std::fs::Metadata` that holds the same attributes.
fn row_from_entry(entry: &FindEntry<'_>) -> ListingRow {
    let attributes = entry.attributes();

    // The same sequence `local::directory::entry_kind` runs over `FileType`:
    // `is_dir` and `is_file` are both false for a symlink, whatever it points at.
    let kind = if entry.is_symlink() {
        EntryKind::Symlink
    } else if entry.is_directory() {
        EntryKind::Directory
    } else {
        EntryKind::File
    };

    let size = matches!(kind, EntryKind::File).then_some(entry.size());

    ListingRow {
        name: utf16_to_string_lossy(entry.name_units()),
        // A child of the directory being listed: the packet names the base once.
        path: None,
        kind,
        modified_at: entry.modified_millis(),
        created_at: entry.created_millis(),
        created_fallback: false,
        size,
        hidden: attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0,
        read_only: attributes & FILE_ATTRIBUTE_READONLY.0 != 0,
        executable: false,
        // The enumeration does not say whether a reparse point's target
        // resolves, and asking would cost a per-symlink open. The model checks it.
        broken_link: None,
        // Cloud Files state, SYSTEM, compression and sparse are all in the
        // same kernel-filled mask; handing it on costs one integer per row.
        attributes,
        metadata_loaded: true,
        metadata_token: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;

    /// The kind rules are the ones with the most ways to be subtly wrong, and
    /// they are the ones `std`'s `FileType` decides from the same two fields.
    #[test]
    fn reads_the_kind_from_the_same_bits_std_reads() {
        let entry = |attributes: u32, reparse_tag: u32| {
            FindEntry::test_entry(&[], attributes, reparse_tag, 0)
        };

        let directory = FILE_ATTRIBUTE_DIRECTORY.0;
        let reparse = windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0;
        // `IO_REPARSE_TAG_SYMLINK`, which is a name surrogate;
        // `IO_REPARSE_TAG_DEDUP` is not.
        let symlink_tag = 0xA000_000C;
        let dedup_tag = 0x8000_0013;

        assert_eq!(
            row_from_entry(&entry(directory, 0)).kind,
            EntryKind::Directory
        );
        assert_eq!(row_from_entry(&entry(0, 0)).kind, EntryKind::File);
        // A reparse point that is not a name surrogate is an ordinary entry.
        assert_eq!(
            row_from_entry(&entry(directory, dedup_tag)).kind,
            EntryKind::Directory
        );
        assert_eq!(
            row_from_entry(&entry(0, dedup_tag)).kind,
            EntryKind::File
        );
        // A name surrogate is a symlink whatever it points at — `FileType::is_dir`
        // is false for one, so a directory symlink must not report as a directory.
        assert_eq!(
            row_from_entry(&entry(reparse | directory, symlink_tag)).kind,
            EntryKind::Symlink
        );
        assert_eq!(
            row_from_entry(&entry(reparse, symlink_tag)).kind,
            EntryKind::Symlink
        );
        // The reserved field is only a tag when the attribute says so.
        assert_eq!(
            row_from_entry(&entry(directory, symlink_tag)).kind,
            EntryKind::Directory
        );
    }

    /// Size is reported for files and for nothing else, and the two attribute
    /// flags come from the DOS bits — both as `row_from` does it.
    #[test]
    fn reads_size_and_flags_like_the_std_walk() {
        let data = FindEntry::test_entry(
            &[],
            FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_READONLY.0,
            0,
            (1 << 32) | 2,
        );

        let row = row_from_entry(&data);
        assert_eq!(row.size, Some((1 << 32) | 2));
        assert!(row.hidden);
        assert!(row.read_only);
        assert_eq!(row.kind, EntryKind::File);

        let directory = FindEntry::test_entry(&[], FILE_ATTRIBUTE_DIRECTORY.0, 0, (1 << 32) | 2);
        assert_eq!(row_from_entry(&directory).size, None);
    }

    /// The full DOS mask travels on the row: the same kernel-filled field
    /// carries the Cloud Files state and SYSTEM, and the UI reads both without
    /// a second `CreateFileW` per entry.
    #[test]
    fn carries_the_whole_attribute_mask() {
        let data = FindEntry::test_entry(&[], 0x0040_0004, 0, 0);

        let row = row_from_entry(&data);
        assert_eq!(row.attributes, 0x0040_0004);
        assert!(crate::fs::attributes::is_cloud_placeholder(row.attributes));
        assert_eq!(
            crate::fs::attributes::cloud_state(row.attributes),
            "online"
        );
    }
}
