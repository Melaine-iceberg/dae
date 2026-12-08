use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

// Backend-agnostic data types exchanged with the frontend. Every storage
// backend produces these, so they must stay free of protocol-specific types.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Breadcrumb {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
    pub modified_at: Option<u64>,
    /// Creation (birth) time. `None` when the backend cannot report one —
    /// every remote backend, and archives. On Linux a file system without
    /// `STATX_BTIME` falls back to `ctime` and sets [`Self::created_fallback`].
    pub created_at: Option<u64>,
    /// `created_at` is the inode change time standing in for a birth time.
    /// The UI labels such values rather than presenting a fallback as fact.
    pub created_fallback: bool,
    pub size: Option<u64>,
    /// OS hidden marker (DOS attribute on Windows, dot prefix on Unix-like
    /// systems). Views dim such entries and hide them entirely when the
    /// show-hidden-files preference is off.
    pub hidden: bool,
    /// Read-only marker. Directories report the raw flag too; the UI only
    /// badges files because the DOS READONLY bit on folders is vestigial.
    pub read_only: bool,
    /// Whether a symlink's target resolves, when the producer checked. `None`
    /// means the row did not carry an answer and the consumer may check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broken_link: Option<bool>,
    /// Raw Windows `FILE_ATTRIBUTE_*` bits the enumeration already read from
    /// the same kernel call that produced the row. Zero on other platforms and
    /// on backends that do not carry attributes.
    ///
    /// The Cloud Files state (`OFFLINE`, `RECALL_ON_OPEN`,
    /// `RECALL_ON_DATA_ACCESS`, `PINNED`, `UNPINNED`) and the storage flags
    /// (`SYSTEM`, `SPARSE_FILE`, `COMPRESSED`) therefore cost no extra system
    /// call anywhere in the listing pipeline. Consumers use the helpers in
    /// [`crate::fs::attributes`] rather than the raw bits.
    #[serde(default)]
    pub attributes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryView {
    /// The absolute, canonical path that was read.
    pub path: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub entries: Vec<DirectoryEntry>,
    /// Set when `entries` holds only the *first batch* of a streamed listing:
    /// the remaining entries arrive as `DirectoryEntriesBatch` events that
    /// echo this id. `None` means the view is complete — every non-local
    /// backend, a directory that fits in one batch, and the startup prefetch
    /// all answer that way.
    pub stream_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewEntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntry {
    pub name: String,
    pub path: String,
    pub relative_path: String,
    pub kind: EntryKind,
    pub modified_at: Option<u64>,
    pub size: Option<u64>,
    /// See [`DirectoryEntry::hidden`]; search rows reuse the same badges.
    pub hidden: bool,
    /// See [`DirectoryEntry::read_only`].
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub entries: Vec<SearchEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearchMatch {
    pub line_number: u64,
    pub line_text: String,
    /// Zero-based character ranges of the matches within `line_text`.
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearchFile {
    pub path: String,
    pub relative_path: String,
    pub matches: Vec<ContentSearchMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearchResponse {
    pub files: Vec<ContentSearchFile>,
    pub truncated: bool,
}

/// Cross-platform file properties for the properties dialog.
///
/// The common fields every backend can report live here; the
/// platform-specific layer (POSIX mode bits, Windows DOS attributes) rides
/// in `platform` as a tagged union so the frontend renders exactly the
/// section the current backend supports.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileProperties {
    pub path: String,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    /// Milliseconds since the Unix epoch; `None` when the file system
    /// cannot report the timestamp (e.g. birth time on Linux).
    pub created_at: Option<u64>,
    pub modified_at: Option<u64>,
    pub accessed_at: Option<u64>,
    /// Destination of a symbolic link, when `kind` is `Symlink`.
    pub target: Option<String>,
    pub platform: PlatformProperties,
}

/// The platform-specific section of [`FileProperties`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlatformProperties {
    /// POSIX mode bits and ownership (Linux, macOS).
    Unix(UnixProperties),
    /// DOS attribute flags (Windows local disks).
    Windows(WindowsProperties),
    /// Backends without a permission model (SMB today): view-only.
    Basic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnixProperties {
    /// Permission bits including the file-type mask (e.g. `0o100644`).
    /// Keep only the low 12 bits (`mode & 0o7777`) when editing.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Resolved account names; `None` when the account no longer exists.
    pub user_name: Option<String>,
    pub group_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsProperties {
    pub read_only: bool,
    pub hidden: bool,
    pub archive: bool,
    pub system: bool,
}

/// A field-set of property edits. `None` means "leave unchanged", so one
/// command can chmod, chown, or toggle DOS attributes independently.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyChanges {
    /// POSIX `chmod`: the low 12 bits (setuid/setgid/sticky included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// POSIX `chown`: account names or numeric ids; each side optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<OwnerChange>,
    /// Windows `SetFileAttributes`: read-only flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    /// Windows `SetFileAttributes`: hidden flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Windows `SetFileAttributes`: archive flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<bool>,
    /// Windows `SetFileAttributes`: system flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<bool>,
}

/// Summary of a recursive property update over a directory tree.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecursivePropertyUpdateOutcome {
    /// Entries whose properties were applied successfully (no-ops included).
    pub updated: u64,
    /// Entries that could not be updated; the walk continued past them.
    pub failed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerChange {
    /// User name or numeric uid; `None` keeps the current owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Group name or numeric gid; `None` keeps the current group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl FileProperties {
    /// Builds the view-only variant from the backend-neutral [`EntryStat`],
    /// used by backends without a permission model.
    pub fn basic(path: &str, stat: EntryStat) -> Self {
        Self {
            path: path.to_owned(),
            name: display_name_from_path(path),
            kind: stat.kind,
            size: Some(stat.size),
            created_at: None,
            modified_at: stat.modified_at,
            accessed_at: None,
            target: None,
            platform: PlatformProperties::Basic,
        }
    }
}

/// Backend-neutral metadata used by the generic transfer engine.
#[derive(Debug, Clone)]
pub struct EntryStat {
    pub kind: EntryKind,
    pub size: u64,
    /// Milliseconds since the Unix epoch; `None` when the backend cannot
    /// report it. Surfaced by the conflict dialog to compare both sides.
    pub modified_at: Option<u64>,
}

/// How a transfer resolves an existing entry at the destination.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictAction {
    /// Fails with `AlreadyExists` (the pre-dialog behavior).
    #[default]
    Fail,
    /// Leaves the destination untouched and transfers nothing for this source.
    Skip,
    /// Deletes the existing destination entry, then transfers.
    Replace,
    /// Transfers under a generated "副本" name, keeping both entries.
    KeepBoth,
    /// Writes into the existing destination tree instead of replacing it:
    /// directories are merged, and a file that is already there with the same
    /// size and modification time is skipped. Only the "continue a cancelled
    /// copy" path produces this, so the conflict dialog never offers it.
    Merge,
}

/// One source entry paired with its conflict resolution.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferItem {
    pub path: String,
    pub on_conflict: ConflictAction,
}

/// One requested rename in a batch: the entry's current full path paired
/// with the bare new name it should receive (never a path).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameRequest {
    pub path: String,
    pub new_name: String,
}

/// One executed (source, destination) pair from a copy or move batch, as
/// reported by the transfer engines' journal. Destinations reflect what
/// actually landed on disk, "副本" auto-renames included. The undo/redo
/// history is built from these pairs; an elevated child serializes them back
/// to the parent, which records the undo the child could not.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferPair {
    pub source: String,
    pub destination: String,
}

/// A name collision detected before a transfer runs, with both sides'
/// metadata so the conflict dialog can compare them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferConflict {
    pub source_path: String,
    pub target_path: String,
    pub name: String,
    pub source_kind: EntryKind,
    pub source_size: Option<u64>,
    pub source_modified_at: Option<u64>,
    pub target_kind: EntryKind,
    pub target_size: Option<u64>,
    pub target_modified_at: Option<u64>,
}

pub fn entry_kind_rank(kind: &EntryKind) -> u8 {
    match kind {
        EntryKind::Directory => 0,
        EntryKind::Symlink => 1,
        EntryKind::File => 2,
        EntryKind::Other => 3,
    }
}

/// The display order of one entry: kind first, then the name case-insensitively,
/// then the name itself so two names that fold to the same key still have one
/// order regardless of the order the directory was read in.
pub fn name_sort_key(kind: EntryKind, name: &str) -> (u8, String, String) {
    (entry_kind_rank(&kind), name.to_lowercase(), name.to_owned())
}

/// The same order as [`name_sort_key`], compared instead of built.
///
/// The key is two `String`s per row — the lowercase form and a copy of the name —
/// both cached for the whole sort, so a 120,000 entry listing allocates 240,000
/// strings to answer a question two `&str`s already answer. `cmp_lowercase` is
/// exactly `str::to_lowercase()`, so this is the same total order with nothing to
/// allocate; `bench/listing-pipeline` measures the ordering at 3.9 ms -> 2.3 ms
/// for 120,000 entries and checks the two orders are identical on real listings
/// (`sorts_the_cached_key_and_the_comparator_identically` below holds the same
/// line for the cases the fixture cannot reach).
pub fn name_order(
    left_kind: EntryKind,
    left_name: &str,
    right_kind: EntryKind,
    right_name: &str,
) -> Ordering {
    entry_kind_rank(&left_kind)
        .cmp(&entry_kind_rank(&right_kind))
        .then_with(|| cmp_lowercase(left_name, right_name))
        .then_with(|| left_name.cmp(right_name))
}

/// `left.to_lowercase().cmp(&right.to_lowercase())`, without building either.
///
/// The ASCII fast path is exact rather than approximate: for an ASCII input,
/// `str::to_lowercase()` is `to_ascii_lowercase()` byte for byte, so comparing
/// the two lowers byte by byte is the comparison the cached key makes. Anything
/// non-ASCII falls through to the `char::to_lowercase()` streams, whose
/// concatenation is what `str::to_lowercase()` returns; comparing those streams
/// code point by code point is the same order as comparing the two `String`s,
/// because UTF-8 preserves code point order.
fn cmp_lowercase(left: &str, right: &str) -> Ordering {
    if left.is_ascii() && right.is_ascii() {
        let left = left.as_bytes();
        let right = right.as_bytes();
        let shared = left.len().min(right.len());

        for index in 0..shared {
            let ordering = left[index]
                .to_ascii_lowercase()
                .cmp(&right[index].to_ascii_lowercase());
            if ordering != Ordering::Equal {
                return ordering;
            }
        }

        return left.len().cmp(&right.len());
    }

    let mut left = left.chars().flat_map(char::to_lowercase);
    let mut right = right.chars().flat_map(char::to_lowercase);

    loop {
        match (left.next(), right.next()) {
            (Some(left), Some(right)) => {
                let ordering = left.cmp(&right);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

pub fn entry_sort_key(entry: &DirectoryEntry) -> (u8, String, String) {
    name_sort_key(entry.kind, &entry.name)
}

pub fn path_to_string(path: &Path) -> String {
    normalize_path_for_display(&path.to_string_lossy())
}

/// Derives a display name from the last path segment, handling both `/` and
/// `\\` separators so it works for local, UNC, and `smb://` style paths.
/// Trailing separators are ignored (`C:\` becomes `C:`); only when nothing
/// remains (e.g. `/`) does it fall back to the full path.
pub fn display_name_from_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let separator_index = trimmed
        .rfind(['/', '\\'])
        .map(|index| index + 1)
        .unwrap_or(0);
    let name = &trimmed[separator_index..];

    if name.is_empty() {
        path.to_string()
    } else {
        name.to_string()
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn normalize_path_for_display(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{path}");
        }

        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    }

    #[cfg(not(windows))]
    path.to_owned()
}

/// Resolves `requested` into the path the local backend reads through: the
/// canonical path, spelled the way `path_to_string` shows it.
///
/// On Windows `canonicalize` answers with a verbatim path (`\\?\K:\...`), and
/// `std::fs` hands exactly that path back as the base of every
/// `DirEntry::path()` it yields. Building a child path on a verbatim base misses
/// the cheap "replace or append" arm of `PathBuf::push` and takes one that
/// rebuilds the *entire* base path (`std/src/path.rs`, "verbatim paths need .
/// and .. removed"), which measured ~6.8 extra allocations per entry — close to
/// half of what listing a large directory allocates, and paid once per entry.
///
/// The prefix is not simply trimmed off: it is kept wherever dropping it could
/// name a different entry (a volume GUID root, `CON`, a name ending in a dot or
/// a space) or run into `MAX_PATH` on paths long enough to need it. Off Windows
/// this is plain `canonicalize`.
pub fn canonical_path(requested: &Path) -> std::io::Result<PathBuf> {
    let resolved = requested.canonicalize()?;
    Ok(dunce::simplified(&resolved).to_path_buf())
}

/// The coarse file family shared across listings and custom-action filters.
pub fn category_of(kind: EntryKind, name: &str) -> &'static str {
    match kind {
        EntryKind::Directory => "folder",
        EntryKind::Symlink => "link",
        EntryKind::Other => "other",
        EntryKind::File => {
            let ext = name
                .rsplit_once('.')
                .map(|(_, extension)| extension)
                .filter(|extension| !extension.is_empty())
                .unwrap_or("");
            category_for_extension(ext)
        }
    }
}

/// Maps a file extension (without leading dot, case-insensitive) to its family id.
pub fn category_for_extension(extension: &str) -> &'static str {
    const IMAGE: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff", "heic", "avif",
    ];
    const VIDEO: &[&str] = &[
        "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg",
    ];
    const AUDIO: &[&str] = &["mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus"];
    const ARCHIVE: &[&str] = &[
        "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "vhd", "vhdx", "img",
        "dmg",
    ];
    const CODE: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "qml", "py", "go", "java", "c", "h", "cpp",
        "hpp", "cc", "cs", "rb", "php", "swift", "kt", "kts", "lua", "sh", "bash", "zsh", "ps1",
        "bat", "cmd", "sql", "html", "htm", "css", "scss", "less", "json", "yaml", "yml", "toml",
        "xml",
    ];
    const TEXT: &[&str] = &["txt", "md", "markdown", "log", "ini", "conf", "cfg"];
    const DOCUMENT: &[&str] = &["doc", "docx", "rtf", "odt", "pages"];
    const SPREADSHEET: &[&str] = &["xls", "xlsx", "xlsm", "ods", "numbers", "csv", "tsv"];
    const PRESENTATION: &[&str] = &["ppt", "pptx", "pps", "ppsx", "odp", "key"];
    const PDF: &[&str] = &["pdf", "epub"];
    const FONT: &[&str] = &["ttf", "otf", "ttc", "fon", "woff", "woff2"];
    const EXECUTABLE: &[&str] = &[
        "exe",
        "msi",
        "msix",
        "msixbundle",
        "appx",
        "appxbundle",
        "appref-ms",
        "deb",
        "rpm",
        "flatpak",
        "flatpakref",
        "appimage",
        "pkg",
    ];

    let contains = |set: &[&str]| {
        set.iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(extension))
    };
    if contains(IMAGE) {
        "image"
    } else if contains(VIDEO) {
        "video"
    } else if contains(AUDIO) {
        "audio"
    } else if contains(ARCHIVE) {
        "archive"
    } else if contains(CODE) {
        "code"
    } else if contains(TEXT) {
        "text"
    } else if contains(SPREADSHEET) {
        "spreadsheet"
    } else if contains(PRESENTATION) {
        "presentation"
    } else if contains(PDF) {
        "pdf"
    } else if contains(DOCUMENT) {
        "document"
    } else if contains(FONT) {
        "font"
    } else if contains(EXECUTABLE) {
        "executable"
    } else {
        "file"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn removes_windows_verbatim_path_prefixes() {
        assert_eq!(
            normalize_path_for_display(r"\\?\C:\Users\test"),
            r"C:\Users\test"
        );
        assert_eq!(
            normalize_path_for_display(r"\\?\UNC\server\share\folder"),
            r"\\server\share\folder"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolves_paths_without_the_verbatim_prefix() {
        // `canonicalize` on its own answers with `\\?\...`, which is what made
        // every listed entry pay for a rebuilt base path.
        let directory = std::env::temp_dir();
        assert!(
            directory
                .canonicalize()
                .expect("canonicalize the temp directory")
                .to_string_lossy()
                .starts_with(r"\\?\"),
            "the fixture no longer exercises the prefix this test is about"
        );

        let resolved = canonical_path(&directory).expect("resolve the temp directory");
        let spelling = resolved.to_string_lossy().into_owned();

        assert!(resolved.is_absolute());
        assert!(
            !spelling.starts_with(r"\\?\"),
            "a listing rooted at {spelling} would rebuild that base for every entry"
        );
    }

    #[test]
    fn places_directories_before_files_case_insensitively() {
        let mut entries = [
            DirectoryEntry {
                name: "zeta.txt".into(),
                path: "zeta.txt".into(),
                kind: EntryKind::File,
                modified_at: None,
                created_at: None,
                created_fallback: false,
                size: None,
                hidden: false,
                read_only: false,
                broken_link: None,
                attributes: 0,
            },
            DirectoryEntry {
                name: "alpha".into(),
                path: "alpha".into(),
                kind: EntryKind::Directory,
                modified_at: None,
                created_at: None,
                created_fallback: false,
                size: None,
                hidden: false,
                read_only: false,
                broken_link: None,
                attributes: 0,
            },
            DirectoryEntry {
                name: "Beta".into(),
                path: "Beta".into(),
                kind: EntryKind::Directory,
                modified_at: None,
                created_at: None,
                created_fallback: false,
                size: None,
                hidden: false,
                read_only: false,
                broken_link: None,
                attributes: 0,
            },
        ];

        entries.sort_by_cached_key(entry_sort_key);

        assert_eq!(entries[0].name, "alpha");
        assert_eq!(entries[1].name, "Beta");
        assert_eq!(entries[2].name, "zeta.txt");
    }

    /// [`name_order`] is the ordering the local listing actually uses, and
    /// [`name_sort_key`] is still the ordering the network backends use. They
    /// have to be the same order, and nothing but this compares them: the cases
    /// below are the ones a fixture of ordinary file names cannot reach — a
    /// multi-character lowercase expansion (`İ` lowercases to two code points,
    /// not one), a name that folds onto a shorter one, and a pair that folds
    /// onto the same lowercase form, which only the raw-name tie-break separates.
    #[test]
    fn the_cached_key_and_the_comparator_agree_on_order() {
        let fixture: Vec<(EntryKind, &str)> = vec![
            (EntryKind::File, "zeta.txt"),
            (EntryKind::Directory, "alpha"),
            (EntryKind::Directory, "Beta"),
            (EntryKind::File, "BETA"),
            (EntryKind::File, "beta.txt"),
            (EntryKind::File, "file1"),
            (EntryKind::File, "file2"),
            (EntryKind::File, "file10"),
            (EntryKind::Symlink, "link"),
            (EntryKind::Other, "device"),
            (EntryKind::File, "İstanbul"),
            (EntryKind::File, "i\u{307}stanbul"),
            (EntryKind::File, "istanbul"),
            (EntryKind::File, "ß"),
            (EntryKind::File, "ss"),
            (EntryKind::File, "café"),
            (EntryKind::File, "CAFÉ"),
            (EntryKind::File, "naïve-résumé"),
            (EntryKind::File, "Übersicht"),
            (EntryKind::File, "报告 2024.txt"),
            (EntryKind::File, "説明_資料"),
            (EntryKind::File, "数据备份"),
            (EntryKind::File, ""),
            (EntryKind::File, "a"),
            (EntryKind::File, "A"),
        ];

        let by_key = |entries: &mut Vec<(EntryKind, &str)>| {
            entries.sort_by_cached_key(|(kind, name)| name_sort_key(*kind, name));
        };
        let by_comparator = |entries: &mut Vec<(EntryKind, &str)>| {
            entries.sort_unstable_by(|(left_kind, left), (right_kind, right)| {
                name_order(*left_kind, left, *right_kind, right)
            });
        };

        let mut keyed = fixture.clone();
        let mut compared = fixture;
        by_key(&mut keyed);
        by_comparator(&mut compared);

        assert_eq!(
            keyed, compared,
            "the two orderings have to produce one sequence"
        );
        // And the fixture has to have something to order: a sort of equal keys
        // would agree with itself.
        assert_eq!(keyed.len(), 25);
        assert_eq!(keyed[0], (EntryKind::Directory, "alpha"));
        assert_eq!(keyed[1], (EntryKind::Directory, "Beta"));
        // `Other` ranks last, after every file.
        assert_eq!(keyed.last(), Some(&(EntryKind::Other, "device")));
    }

    #[test]
    fn display_name_from_path_handles_separators_and_roots() {
        assert_eq!(display_name_from_path(r"C:\Users\alice\docs"), "docs");
        assert_eq!(display_name_from_path("/home/alice/pictures/"), "pictures");
        assert_eq!(display_name_from_path(r"\wsl$\Ubuntu"), "Ubuntu");
        assert_eq!(display_name_from_path("smb://nas.local/media"), "media");
        // Trailing separators are ignored, so drive roots keep their letter and
        // connection roots show their host.
        assert_eq!(display_name_from_path(r"C:\"), "C:");
        assert_eq!(display_name_from_path("smb://nas.local"), "nas.local");
        assert_eq!(display_name_from_path("/"), "/");
    }
}
