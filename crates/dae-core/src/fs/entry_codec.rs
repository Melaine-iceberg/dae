//! Shared row model for streamed directory listings.
//!
//! Directory enumerators hand the Qt listing model [`ListingRow`] batches
//! together with a single directory base produced by [`base_of`]. Keeping the
//! parent path out of each row avoids allocating and copying a full path string
//! per entry during enumeration; rows originating outside that directory carry
//! their own `path` spelling.

use crate::types::{DirectoryEntry, EntryKind};

/// One row emitted by a directory enumerator.
///
/// `path` is `None` for the ordinary case — a child of the directory the listing
/// was read from, whose path the consumer rebuilds as `base + name` without
/// anybody spelling it. That is what lets the listing's reader thread hand a
/// batch over without a `PathBuf` and a `String` per entry. A row that arrived
/// from somewhere else carries its whole spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingRow {
    pub name: String,
    pub path: Option<String>,
    pub kind: EntryKind,
    pub modified_at: Option<u64>,
    pub created_at: Option<u64>,
    pub created_fallback: bool,
    pub size: Option<u64>,
    pub hidden: bool,
    pub read_only: bool,
    /// True on Unix for regular files with an executable permission bit
    /// (`mode & 0o111 != 0`), so the shell can give extensionless binaries and
    /// scripts the theme's executable icon without an extra stat per row.
    pub executable: bool,
    /// Whether the row's symlink target fails to resolve, when the walk that
    /// produced the row could tell.
    ///
    /// `None` is "not checked": every producer that does not hold the directory
    /// descriptor — the `std` walk, the Windows walk, a row converted back from
    /// a `DirectoryEntry` — leaves it so, and the model keeps its own check. The
    /// Linux walk sets it because it already has the descriptor a follow-up
    /// `statx` needs, which saves the model from re-spelling the path.
    pub broken_link: Option<bool>,
    /// Raw Windows `FILE_ATTRIBUTE_*` bits; zero elsewhere.
    pub attributes: u32,
    /// False while a lazy Linux listing has emitted the row from its
    /// `getdents64` record alone and the background `statx` fill is still on
    /// its way. Every eager producer sets it true.
    pub metadata_loaded: bool,
    /// Opaque token matching this row to a later [`RowMetadata`] fill; zero
    /// on eager rows and on every platform without lazy metadata.
    pub metadata_token: u32,
}

/// The metadata a lazy listing fills in after the row itself has been
/// delivered. It carries the row's token rather than its name so the worker
/// allocates no per-entry string and the shell can patch directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowMetadata {
    pub metadata_token: u32,
    pub size: Option<u64>,
    pub modified_at: Option<u64>,
    pub created_at: Option<u64>,
    pub created_fallback: bool,
    pub read_only: bool,
    pub executable: bool,
    pub broken_link: Option<bool>,
}

impl ListingRow {
    /// Builds a row from a [`DirectoryEntry`], eliding the full path when it
    /// is simply `base + name` (matching the streamed local enumerator's shape).
    pub fn from_entry_with_base(entry: &DirectoryEntry, base: &str) -> Self {
        let path = if entry.path.strip_prefix(base) == Some(entry.name.as_str()) {
            None
        } else {
            Some(entry.path.clone())
        };
        Self {
            name: entry.name.clone(),
            path,
            kind: entry.kind,
            modified_at: entry.modified_at,
            created_at: entry.created_at,
            created_fallback: entry.created_fallback,
            size: entry.size,
            hidden: entry.hidden,
            read_only: entry.read_only,
            executable: false,
            broken_link: entry.broken_link,
            attributes: entry.attributes,
            metadata_loaded: true,
            metadata_token: 0,
        }
    }

    /// Patches lazy metadata onto a row previously emitted from `d_type`.
    pub fn apply_metadata(&mut self, meta: RowMetadata) {
        self.size = meta.size;
        self.modified_at = meta.modified_at;
        self.created_at = meta.created_at;
        self.created_fallback = meta.created_fallback;
        self.read_only = meta.read_only;
        self.executable = meta.executable;
        self.broken_link = meta.broken_link;
        self.metadata_loaded = true;
        self.metadata_token = 0;
    }

    /// The entry this row spells against `base`. A row that carries its own path
    /// keeps it whatever the base says, which is what makes an empty base the
    /// neutral answer.
    pub fn into_entry(self, base: &str) -> DirectoryEntry {
        let name = self.name;
        let path = match self.path {
            Some(path) => path,
            None => format!("{base}{name}"),
        };

        DirectoryEntry {
            name,
            path,
            kind: self.kind,
            modified_at: self.modified_at,
            created_at: self.created_at,
            created_fallback: self.created_fallback,
            size: self.size,
            hidden: self.hidden,
            read_only: self.read_only,
            broken_link: self.broken_link,
            attributes: self.attributes,
        }
    }
}

impl From<&DirectoryEntry> for ListingRow {
    fn from(entry: &DirectoryEntry) -> Self {
        Self {
            name: entry.name.clone(),
            path: Some(entry.path.clone()),
            kind: entry.kind,
            modified_at: entry.modified_at,
            created_at: entry.created_at,
            created_fallback: entry.created_fallback,
            size: entry.size,
            hidden: entry.hidden,
            read_only: entry.read_only,
            executable: false,
            broken_link: None,
            attributes: entry.attributes,
            metadata_loaded: true,
            metadata_token: 0,
        }
    }
}

/// The base a listing of `directory` is spelled against: its display path plus
/// the separator a child name is joined onto it with.
///
/// `PathBuf::push` — which is what `fs::DirEntry::path()` uses — adds a
/// separator unless the path already ends with one, and on Windows it counts
/// either spelling as one. Matching that here lets a row of a listing carry
/// just its name: `base + name` matches the string the iterator would have
/// returned, without allocating it per entry.
pub fn base_of(directory: &str) -> String {
    #[cfg(windows)]
    let ends_with_separator = directory.ends_with(['/', '\\']);
    #[cfg(not(windows))]
    let ends_with_separator = directory.ends_with(std::path::MAIN_SEPARATOR);

    if ends_with_separator {
        return directory.to_owned();
    }

    format!("{directory}{}", std::path::MAIN_SEPARATOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(name: &str, path: &str, kind: EntryKind) -> DirectoryEntry {
        DirectoryEntry {
            name: name.to_owned(),
            path: path.to_owned(),
            kind,
            modified_at: Some(1_700_000_000_000),
            created_at: Some(1_700_000_000_500),
            created_fallback: false,
            size: Some(4_096),
            hidden: true,
            read_only: true,
            broken_link: Some(false),
            attributes: 0x20,
        }
    }

    #[test]
    fn base_of_adds_separator_only_when_missing() {
        let sep = std::path::MAIN_SEPARATOR;
        let expected_with_sep = format!("/tmp/dir{sep}");
        assert_eq!(base_of("/tmp/dir"), expected_with_sep);
        assert_eq!(base_of(&expected_with_sep), expected_with_sep);
        #[cfg(windows)]
        {
            assert_eq!(base_of("C:/code/dae"), "C:/code/dae\\");
            assert_eq!(base_of("C:/code/dae/"), "C:/code/dae/");
            assert_eq!(base_of("C:\\code\\dae\\"), "C:\\code\\dae\\");
        }
    }

    #[test]
    fn into_entry_joins_relative_name_with_base() {
        let row = ListingRow {
            name: "notes.md".to_owned(),
            path: None,
            kind: EntryKind::File,
            modified_at: Some(123),
            created_at: Some(456),
            created_fallback: true,
            size: Some(789),
            hidden: false,
            read_only: true,
            executable: true,
            broken_link: Some(false),
            attributes: 7,
            metadata_loaded: true,
            metadata_token: 42,
        };
        let entry = row.into_entry("/tmp/dir/");
        assert_eq!(entry.name, "notes.md");
        assert_eq!(entry.path, "/tmp/dir/notes.md");
        assert_eq!(entry.kind, EntryKind::File);
        assert_eq!(entry.modified_at, Some(123));
        assert_eq!(entry.created_at, Some(456));
        assert!(entry.created_fallback);
        assert_eq!(entry.size, Some(789));
        assert!(!entry.hidden);
        assert!(entry.read_only);
        assert_eq!(entry.broken_link, Some(false));
        assert_eq!(entry.attributes, 7);
    }

    #[test]
    fn from_entry_preserves_explicit_path() {
        let original = sample_entry("lib.rs", "/other/path/lib.rs", EntryKind::File);
        let row = ListingRow::from(&original);
        assert_eq!(row.path.as_deref(), Some("/other/path/lib.rs"));
        assert!(row.metadata_loaded);
        assert_eq!(row.metadata_token, 0);
        assert!(!row.executable);
        assert_eq!(row.broken_link, None);

        let rebuilt = row.into_entry("/ignored/base/");
        assert_eq!(rebuilt.name, original.name);
        assert_eq!(rebuilt.path, original.path);
        assert_eq!(rebuilt.kind, original.kind);
        assert_eq!(rebuilt.modified_at, original.modified_at);
        assert_eq!(rebuilt.created_at, original.created_at);
        assert_eq!(rebuilt.created_fallback, original.created_fallback);
        assert_eq!(rebuilt.size, original.size);
        assert_eq!(rebuilt.hidden, original.hidden);
        assert_eq!(rebuilt.read_only, original.read_only);
        assert_eq!(rebuilt.attributes, original.attributes);
    }
}
