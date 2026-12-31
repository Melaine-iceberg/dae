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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReplaceLine {
    pub line_number: u64,
    pub before: String,
    pub after: String,
    pub match_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReplaceFilePreview {
    pub path: String,
    pub relative_path: String,
    pub match_count: usize,
    pub lines: Vec<ContentReplaceLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReplacePreview {
    pub files: Vec<ContentReplaceFilePreview>,
    pub total_matches: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReplaceResult {
    pub files_updated: usize,
    pub replacements_made: usize,
    pub failed: Vec<(String, String)>,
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
    /// Linux `FS_IMMUTABLE_FL` (`chattr +i`) read-only flag.
    #[serde(default)]
    pub immutable: bool,
    /// Linux `FS_APPEND_FL` (`chattr +a`) read-only flag.
    #[serde(default)]
    pub append_only: bool,
    /// True when extended POSIX ACL entries or a directory default ACL exist.
    #[serde(default)]
    pub has_extended_acl: bool,
    /// Formatted read-only summary lines for POSIX access/default ACLs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acl_summary: Vec<String>,
    /// Read-only `security.selinux` context string when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selinux_context: Option<String>,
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
    /// Optional creation time override (milliseconds since Unix epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    /// Optional modification time override (milliseconds since Unix epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<u64>,
    /// Optional access time override (milliseconds since Unix epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessed_at: Option<u64>,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
    /// Replaces the existing entry only when the source modification time is
    /// strictly newer than the target's (past the 2-second FAT/ZIP tolerance).
    ReplaceIfNewer,
    /// Replaces the existing entry only when the kind or byte length differs.
    ReplaceIfDifferentSize,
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

/// The display order of one entry: kind first, then the name case-insensitively
/// with digit runs compared by value (so `file2` precedes `file10`, as Explorer
/// orders them), then the name itself so two names that fold to the same key
/// still have one order regardless of the order the directory was read in.
pub fn name_sort_key(kind: EntryKind, name: &str) -> NameSortKey {
    NameSortKey {
        rank: entry_kind_rank(&kind),
        folded: name.to_lowercase(),
        name: name.to_owned(),
    }
}

/// The cached key behind [`name_sort_key`]. It keeps the same two strings the
/// caller would otherwise build (folded and raw) and compares the folded pair
/// naturally instead of lexicographically, so every backend that sorts through
/// `entry_sort_key` gets the same order as the local listing's [`name_order`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameSortKey {
    rank: u8,
    folded: String,
    name: String,
}

impl Ord for NameSortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank
            .cmp(&other.rank)
            .then_with(|| cmp_natural(&self.folded, &other.folded))
            .then_with(|| self.name.cmp(&other.name))
    }
}

impl PartialOrd for NameSortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The same order as [`name_sort_key`], compared instead of built.
///
/// The key is two `String`s per row — the lowercase form and a copy of the name —
/// both cached for the whole sort, so a 120,000 entry listing allocates 240,000
/// strings to answer a question two `&str`s already answer. `cmp_lowercase` is
/// exactly `str::to_lowercase()` followed by [`cmp_natural`], so this is the
/// same total order with nothing to allocate; `bench/listing-pipeline` measures
/// the ordering at 3.9 ms -> 2.3 ms for 120,000 entries and checks the two
/// orders are identical on real listings
/// (`the_cached_key_and_the_comparator_agree_on_order` below holds the same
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

/// Natural order on already-folded strings: digit runs compare by numeric
/// value (leading zeros ignored), everything else by code point.
fn cmp_natural(left: &str, right: &str) -> Ordering {
    if left.is_ascii() && right.is_ascii() {
        return cmp_natural_ascii(left.as_bytes(), right.as_bytes());
    }
    cmp_natural_chars(left.chars(), right.chars())
}

/// `cmp_natural(left.to_lowercase(), right.to_lowercase())`, without building
/// either string.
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
        return cmp_natural_ascii(left.as_bytes(), right.as_bytes());
    }
    cmp_natural_chars(
        left.chars().flat_map(char::to_lowercase),
        right.chars().flat_map(char::to_lowercase),
    )
}

fn cmp_natural_ascii(left: &[u8], right: &[u8]) -> Ordering {
    let mut left_index = 0;
    let mut right_index = 0;

    loop {
        match (left.get(left_index), right.get(right_index)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_byte), Some(right_byte)) => {
                let left_byte = left_byte.to_ascii_lowercase();
                let right_byte = right_byte.to_ascii_lowercase();
                if left_byte.is_ascii_digit() && right_byte.is_ascii_digit() {
                    let left_start = left_index;
                    while left_index < left.len() && left[left_index].is_ascii_digit() {
                        left_index += 1;
                    }
                    let right_start = right_index;
                    while right_index < right.len() && right[right_index].is_ascii_digit() {
                        right_index += 1;
                    }
                    let left_run = &left[left_start..left_index];
                    let right_run = &right[right_start..right_index];
                    let left_significant = left_run
                        .iter()
                        .position(|&digit| digit != b'0')
                        .unwrap_or(left_run.len());
                    let right_significant = right_run
                        .iter()
                        .position(|&digit| digit != b'0')
                        .unwrap_or(right_run.len());
                    let ordering = (left_run.len() - left_significant)
                        .cmp(&(right_run.len() - right_significant));
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                    let ordering =
                        left_run[left_significant..].cmp(&right_run[right_significant..]);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                } else {
                    let ordering = left_byte.cmp(&right_byte);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                    left_index += 1;
                    right_index += 1;
                }
            }
        }
    }
}

fn cmp_natural_chars<L, R>(left: L, right: R) -> Ordering
where
    L: Iterator<Item = char>,
    R: Iterator<Item = char>,
{
    let mut left = left.peekable();
    let mut right = right.peekable();
    let mut left_digits = DigitRun::new();
    let mut right_digits = DigitRun::new();

    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_char), Some(right_char)) => {
                if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
                    left_digits.clear();
                    right_digits.clear();
                    while let Some(digit) = left.next_if(|value| value.is_ascii_digit()) {
                        left_digits.push(digit as u8);
                    }
                    while let Some(digit) = right.next_if(|value| value.is_ascii_digit()) {
                        right_digits.push(digit as u8);
                    }
                    let ordering = cmp_digit_runs(&left_digits, &right_digits);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                } else {
                    left.next();
                    right.next();
                    let ordering = left_char.cmp(&right_char);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
            }
        }
    }
}

/// A digit run without an allocation for the ordinary short case. Runs past
/// the inline capacity spill to the heap, so a hostile 40-digit name still
/// compares numerically.
const INLINE_DIGITS: usize = 32;

struct DigitRun {
    inline: [u8; INLINE_DIGITS],
    len: usize,
    overflow: Vec<u8>,
}

impl DigitRun {
    fn new() -> Self {
        Self {
            inline: [0; INLINE_DIGITS],
            len: 0,
            overflow: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.overflow.clear();
    }

    fn push(&mut self, digit: u8) {
        if self.len < INLINE_DIGITS {
            self.inline[self.len] = digit;
        } else {
            self.overflow.push(digit);
        }
        self.len += 1;
    }

    fn get(&self, index: usize) -> u8 {
        if index < INLINE_DIGITS {
            self.inline[index]
        } else {
            self.overflow[index - INLINE_DIGITS]
        }
    }
}

fn cmp_digit_runs(left: &DigitRun, right: &DigitRun) -> Ordering {
    let left_start = (0..left.len)
        .find(|&index| left.get(index) != b'0')
        .unwrap_or(left.len);
    let right_start = (0..right.len)
        .find(|&index| right.get(index) != b'0')
        .unwrap_or(right.len);
    let left_len = left.len - left_start;
    let right_len = right.len - right_start;
    let ordering = left_len.cmp(&right_len);
    if ordering != Ordering::Equal {
        return ordering;
    }
    for offset in 0..left_len {
        let ordering = left
            .get(left_start + offset)
            .cmp(&right.get(right_start + offset));
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

pub fn entry_sort_key(entry: &DirectoryEntry) -> NameSortKey {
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
    fn digit_runs_compare_by_value_in_both_orderings() {
        let long_2 = format!("f{}2", "0".repeat(40));
        let long_2_a = format!("{long_2}a");
        let long_10 = format!("f{}10", "0".repeat(40));
        let fixture = vec![
            (EntryKind::File, "file10a"),
            (EntryKind::File, "file10"),
            (EntryKind::File, "file2b"),
            (EntryKind::File, "file2"),
            (EntryKind::File, "file1"),
            (EntryKind::File, "file01"),
            (EntryKind::File, "file001"),
            (EntryKind::File, "a10"),
            (EntryKind::File, "a9"),
            (EntryKind::File, "a1"),
            (EntryKind::File, "a01"),
            (EntryKind::File, "报告 10.txt"),
            (EntryKind::File, "报告 2.txt"),
            (EntryKind::File, long_10.as_str()),
            (EntryKind::File, long_2_a.as_str()),
            (EntryKind::File, long_2.as_str()),
        ];

        let mut keyed = fixture.clone();
        keyed.sort_by_cached_key(|(kind, name)| name_sort_key(*kind, name));
        let mut compared = fixture;
        compared.sort_unstable_by(|(left_kind, left), (right_kind, right)| {
            name_order(*left_kind, left, *right_kind, right)
        });
        assert_eq!(keyed, compared, "key and comparator must agree");

        let position = |name: &str| {
            keyed
                .iter()
                .position(|(_, candidate)| *candidate == name)
                .unwrap_or_else(|| panic!("{name} missing"))
        };
        assert!(position("file2") < position("file10"));
        assert!(position("file1") < position("file2"));
        assert!(position("file001") < position("file01"));
        assert!(position("file01") < position("file1"));
        assert!(position("file2") < position("file2b"));
        assert!(position("file2b") < position("file10"));
        assert!(position("file10") < position("file10a"));
        assert!(position("a01") < position("a1"));
        assert!(position("a1") < position("a9"));
        assert!(position("a9") < position("a10"));
        assert!(position("报告 2.txt") < position("报告 10.txt"));
        assert!(position(long_2.as_str()) < position(long_2_a.as_str()));
        assert!(position(long_2_a.as_str()) < position(long_10.as_str()));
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
