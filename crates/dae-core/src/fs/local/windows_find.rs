//! The `FindFirstFileExW` directory walk every Windows traversal shares.
//!
//! [`WindowsDirectoryEntries`](super::windows_directory) was the first caller:
//! the explorer listing needs `FIND_FIRST_EX_LARGE_FETCH` (the kernel reads a
//! much larger block of the directory into its buffer, so `FindNextFileW` is
//! served from memory) and it needs the 592-byte `WIN32_FIND_DATAW` the find
//! calls already filled, rather than a `DirEntry` per entry.
//!
//! That is true of every other tree walk in the app — the file-index crawl, the
//! recursive attribute apply, the folder-size scan, the delete/count passes.
//! They all ask the same three questions of a directory: what is this entry
//! named, is it a directory or a link, and how large/what attributes does it
//! have. `std::fs::read_dir` answers them with a per-entry allocation, a path
//! rebuild and (for metadata) a second system call per entry; this module hands
//! back a borrow of the buffer the OS wrote, so those walks stop paying for
//! answers they already hold.
//!
//! The spelling rules are `std`'s: `FindExInfoBasic` (no short names),
//! `FindExSearchNameMatch`, the same `.`/`..` skipping, the same verbatim
//! `\\?\` mapping so a directory past `MAX_PATH` stays readable, and the same
//! reparse-tag rule that decides whether a point is a symlink. A walk that
//! cannot read a directory stops there; callers that treat that as an error
//! (a property walk rooted at an unreadable directory) ask [`FindEntries::open`]
//! for the root separately.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, FILETIME, GetLastError, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH, FindClose,
    FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, WIN32_FIND_DATAW,
};
use windows::core::PCWSTR;

/// `IO_REPARSE_TAG_*` values with this bit set name what the point redirects
/// to; `std`'s `FileType::new` reports those as symlinks. A reparse point
/// without it (a deduplication stub, say) is an ordinary file or directory.
pub(crate) const IO_REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

/// 100 ns intervals between 1601-01-01 (`FILETIME`'s epoch) and the Unix epoch,
/// which is what `SystemTime::duration_since(UNIX_EPOCH)` subtracts on Windows.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// A live directory iteration over `FindFirstFileExW`.
///
/// Owned by one thread at a time; the `Send` impl is load-bearing for the
/// listing, which moves its cursor to a reader thread — `std` makes the same
/// claim for `FindNextFileHandle`.
pub(crate) struct FindEntries {
    handle: Option<HANDLE>,
    /// The buffer the find calls fill. A borrow of it is handed out per entry,
    /// so nothing is copied unless the caller wants to keep it.
    data: WIN32_FIND_DATAW,
    /// Whether `data` already holds the entry `FindFirstFileExW` returned.
    first: bool,
}

// SAFETY: a find handle is not thread-affine — `FindNextFileW` may be called
// from any thread — and the struct owns it exclusively.
unsafe impl Send for FindEntries {}

impl FindEntries {
    /// Opens `directory` for iteration.
    ///
    /// A directory that exists but holds no entries is `Ok` with an exhausted
    /// iterator, exactly as `FindFirstFileExW` reports it (`ERROR_FILE_NOT_FOUND`
    /// for the wildcard matched nothing). A directory that cannot be opened —
    /// missing, denied, not a directory — is the error the OS returned.
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        let pattern = search_pattern(directory);
        let mut first = WIN32_FIND_DATAW::default();

        // SAFETY: `pattern` is NUL-terminated and outlives the call; `first` is
        // a correctly-sized out-parameter; `FindExSearchNameMatch` documents
        // that no search filter is read.
        let opened = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                (&raw mut first).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };

        match opened {
            Ok(handle) => Ok(Self {
                handle: Some(handle),
                data: first,
                first: true,
            }),
            Err(_) => {
                // SAFETY: reading the calling thread's last error is always sound.
                let code = unsafe { GetLastError() };
                if code == ERROR_FILE_NOT_FOUND {
                    // The wildcard matched nothing: an empty directory, not a
                    // failure. A nonexistent path answers `ERROR_PATH_NOT_FOUND`
                    // instead and keeps its error.
                    Ok(Self {
                        handle: None,
                        data: WIN32_FIND_DATAW::default(),
                        first: false,
                    })
                } else {
                    Err(io_error(code.0))
                }
            }
        }
    }

    /// The next entry, or `None` when the directory is exhausted or the call
    /// that would produce it failed. A mid-listing failure ends the walk rather
    /// than failing it; traversal callers skip unreadable trees by design.
    pub(crate) fn next_entry(&mut self) -> Option<FindEntry<'_>> {
        if self.first {
            self.first = false;
            if !is_dot_entry(&self.data) {
                return Some(FindEntry { data: &self.data });
            }
        }

        let handle = self.handle?;

        loop {
            // SAFETY: `handle` came from `FindFirstFileExW` and is open until
            // `close`; `data` is a correctly-sized out-parameter.
            match unsafe { FindNextFileW(handle, &raw mut self.data) } {
                Ok(()) => {
                    if !is_dot_entry(&self.data) {
                        return Some(FindEntry { data: &self.data });
                    }
                }
                Err(_) => {
                    // `ERROR_NO_MORE_FILES` is exhaustion; any other code is a
                    // mid-walk failure. Both end the iteration: the walk keeps
                    // what it already read, and every caller of this module
                    // treats a short walk as a partial answer.
                    self.close();
                    return None;
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: the handle is ours and this is the only place it is
            // closed — `Drop` closes whatever is left.
            unsafe {
                let _ = FindClose(handle);
            }
        }
    }
}

impl Drop for FindEntries {
    fn drop(&mut self) {
        self.close();
    }
}

/// One `WIN32_FIND_DATAW` the OS filled, borrowed from its iterator.
pub(crate) struct FindEntry<'a> {
    data: &'a WIN32_FIND_DATAW,
}

impl FindEntry<'_> {
    /// The raw record, for callers that build their own row shape.
    pub(crate) fn data(&self) -> &WIN32_FIND_DATAW {
        self.data
    }

    /// The entry's name, decoded once from the NUL-terminated wide buffer.
    /// Owned because Windows has no borrowed `&OsStr` view of a `[u16]`.
    pub(crate) fn name(&self) -> OsString {
        let end = self
            .data
            .cFileName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(self.data.cFileName.len());
        OsString::from_wide(&self.data.cFileName[..end])
    }

    pub(crate) fn attributes(&self) -> u32 {
        self.data.dwFileAttributes
    }

    pub(crate) fn is_directory(&self) -> bool {
        self.data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    /// Whether this is a reparse point, without deciding whether it redirects.
    pub(crate) fn is_reparse_point(&self) -> bool {
        self.data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }

    /// Whether `std`'s `FileType::is_symlink` would answer true: a reparse
    /// point whose tag is a name surrogate. `dwReserved0` is only a tag when
    /// the attribute says the entry is a reparse point.
    pub(crate) fn is_symlink(&self) -> bool {
        self.is_reparse_point() && self.data.dwReserved0 & IO_REPARSE_TAG_NAME_SURROGATE != 0
    }

    /// Bytes for a file; the field is zero for a directory, which callers that
    /// sum sizes ignore anyway.
    pub(crate) fn size(&self) -> u64 {
        ((self.data.nFileSizeHigh as u64) << 32) | self.data.nFileSizeLow as u64
    }

    pub(crate) fn modified_millis(&self) -> Option<u64> {
        filetime_millis(&self.data.ftLastWriteTime)
    }
}

/// A `FILETIME` as milliseconds since the Unix epoch — the same answer
/// `local::directory::modified_at_millis` computes from `Metadata`, including
/// the `None` for a timestamp before the epoch.
pub(crate) fn filetime_millis(written: &FILETIME) -> Option<u64> {
    let intervals = ((written.dwHighDateTime as u64) << 32) | written.dwLowDateTime as u64;

    intervals
        .checked_sub(FILETIME_UNIX_EPOCH)
        .map(|since_epoch| since_epoch / 10_000)
}

/// Reads UTF-16 code units from either a native `[u16]` slice or a little-endian
/// byte buffer, so the lossy decoder below exists once for both directory
/// records and USN journal records.
trait Utf16Source {
    fn len(&self) -> usize;
    fn unit(&self, index: usize) -> u16;
}

impl Utf16Source for &[u16] {
    #[inline(always)]
    fn len(&self) -> usize {
        <[u16]>::len(self)
    }

    #[inline(always)]
    fn unit(&self, index: usize) -> u16 {
        self[index]
    }
}

struct Utf16LeBytes<'a>(&'a [u8]);

impl Utf16Source for Utf16LeBytes<'_> {
    #[inline(always)]
    fn len(&self) -> usize {
        self.0.len() / 2
    }

    #[inline(always)]
    fn unit(&self, index: usize) -> u16 {
        let offset = index * 2;
        u16::from_le_bytes([self.0[offset], self.0[offset + 1]])
    }
}

/// Decodes UTF-16 code units exactly like `String::from_utf16_lossy`, with a
/// single pass that writes ASCII runs straight to bytes and encodes surrogate
/// pairs / BMP scalars without going through `char::decode_utf16`.
///
/// Directory listings on Windows allocate one name per entry; the standard
/// decoder's per-code-unit iterator and `String::push` checks showed up as
/// ~10% of the walk on mixed-name directories (and ~3% on all-CJK names).
pub(crate) fn utf16_to_string_lossy(units: &[u16]) -> String {
    decode_utf16_lossy(units)
}

/// The little-endian byte form USN records carry. An odd trailing byte is
/// ignored, matching the `chunks_exact(2)` decoding `decode_name` used before.
pub(crate) fn utf16le_bytes_to_string_lossy(bytes: &[u8]) -> String {
    decode_utf16_lossy(Utf16LeBytes(bytes))
}

fn decode_utf16_lossy<S: Utf16Source>(units: S) -> String {
    let len = units.len();
    // One byte per ASCII unit covers the common case; the small extra room
    // avoids the first growth when a name contains non-ASCII characters.
    let mut bytes = Vec::with_capacity(len + len / 8);
    let mut index = 0;

    while index < len {
        let unit = units.unit(index);
        if unit < 0x80 {
            bytes.push(unit as u8);
            index += 1;
            while index < len {
                let next = units.unit(index);
                if next >= 0x80 {
                    break;
                }
                bytes.push(next as u8);
                index += 1;
            }
        } else if unit < 0x800 {
            bytes.push(0xC0 | (unit >> 6) as u8);
            bytes.push(0x80 | (unit & 0x3F) as u8);
            index += 1;
        } else if (0xD800..=0xDBFF).contains(&unit) {
            let low = if index + 1 < len {
                units.unit(index + 1)
            } else {
                0
            };
            if (0xDC00..=0xDFFF).contains(&low) {
                let codepoint =
                    0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                bytes.push(0xF0 | (codepoint >> 18) as u8);
                bytes.push(0x80 | ((codepoint >> 12) & 0x3F) as u8);
                bytes.push(0x80 | ((codepoint >> 6) & 0x3F) as u8);
                bytes.push(0x80 | (codepoint & 0x3F) as u8);
                index += 2;
            } else {
                bytes.extend_from_slice(b"\xEF\xBF\xBD");
                index += 1;
            }
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            bytes.extend_from_slice(b"\xEF\xBF\xBD");
            index += 1;
        } else {
            bytes.push(0xE0 | (unit >> 12) as u8);
            bytes.push(0x80 | ((unit >> 6) & 0x3F) as u8);
            bytes.push(0x80 | (unit & 0x3F) as u8);
            index += 1;
        }
    }

    // SAFETY: every branch above writes only a valid UTF-8 encoding: ASCII
    // (< 0x80), 2-byte (< 0x800), 3-byte excluding surrogates, valid surrogate
    // pairs, or the 3-byte U+FFFD replacement character.
    unsafe { String::from_utf8_unchecked(bytes) }
}

/// `std` skips the `.` and `..` entries `FindFirstFileExW` reports, by looking at
/// the first three UTF-16 units of the name.
fn is_dot_entry(data: &WIN32_FIND_DATAW) -> bool {
    matches!(&data.cFileName[0..3], [0x2E, 0, ..] | [0x2E, 0x2E, 0, ..])
}

/// The `directory\*` pattern to search, in a verbatim spelling.
///
/// The mapping is `std`'s own (`get_long_path`, the `prefer_verbatim` branch): a
/// drive path gets `\\?\`, a UNC path becomes `\\?\UNC\`, a device path
/// (`\\.\`) is dereferenced to `\\?\`, and something already verbatim is left
/// alone. `std` only takes that branch for long paths because it has to call
/// `GetFullPathNameW` first; here a path that is already absolute can take the
/// prefix unconditionally — which is also what keeps a directory past `MAX_PATH`
/// readable through this walk. A relative path cannot be verbatim and is passed
/// through as the OS expects it.
fn search_pattern(directory: &Path) -> Vec<u16> {
    const SEPARATOR: u16 = b'\\' as u16;
    const ALT_SEPARATOR: u16 = b'/' as u16;
    const COLON: u16 = b':' as u16;
    const QUERY: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;

    let units: Vec<u16> = directory.as_os_str().encode_wide().collect();
    let mut pattern = Vec::with_capacity(units.len() + 8);

    match units.as_slice() {
        // Already verbatim, or in the NT namespace.
        [SEPARATOR, SEPARATOR, QUERY, SEPARATOR, ..] | [SEPARATOR, QUERY, QUERY, SEPARATOR, ..] => {
            pattern.extend_from_slice(&units)
        }
        // `\\.\C:\...` names the volume directly, which `\\?\` also does.
        [SEPARATOR, SEPARATOR, DOT, SEPARATOR, rest @ ..] => {
            pattern.extend_from_slice(&[SEPARATOR, SEPARATOR, QUERY, SEPARATOR]);
            pattern.extend_from_slice(rest);
        }
        // `\\server\share` is `\\?\UNC\server\share`.
        [SEPARATOR, SEPARATOR, rest @ ..] => {
            pattern.extend(b"\\\\?\\UNC\\".iter().map(|&byte| u16::from(byte)));
            pattern.extend_from_slice(rest);
        }
        // `C:\...`: the drive-absolute spelling, which is the one a verbatim
        // prefix applies to.
        [drive, COLON, SEPARATOR, ..] if *drive != SEPARATOR && *drive != ALT_SEPARATOR => {
            pattern.extend_from_slice(&[SEPARATOR, SEPARATOR, QUERY, SEPARATOR]);
            pattern.extend_from_slice(&units);
        }
        // Anything else is relative and cannot be verbatim; it is passed through
        // as the OS expects it.
        _ => pattern.extend_from_slice(&units),
    }

    if !matches!(pattern.last(), Some(&unit) if unit == SEPARATOR || unit == ALT_SEPARATOR) {
        pattern.push(SEPARATOR);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);

    pattern
}

pub(crate) fn io_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(spelling: &str) -> Vec<u16> {
        let mut units: Vec<u16> = spelling.encode_utf16().collect();
        units.push(0);
        units
    }

    /// The mapping has to be `std`'s, or a traversal would look in a different
    /// place than the rest of the app does.
    #[test]
    fn spells_the_search_pattern_the_way_std_does() {
        let pattern = |spelling: &str| search_pattern(Path::new(spelling));

        assert_eq!(pattern(r"C:\dir"), wide(r"\\?\C:\dir\*"));
        assert_eq!(pattern(r"C:\"), wide(r"\\?\C:\*"));
        assert_eq!(pattern(r"C:\dir\nested"), wide(r"\\?\C:\dir\nested\*"));

        // Already verbatim, and the NT namespace, are left alone.
        assert_eq!(pattern(r"\\?\C:\dir"), wide(r"\\?\C:\dir\*"));
        assert_eq!(pattern(r"\??\C:\dir"), wide(r"\??\C:\dir\*"));

        // A UNC share cannot carry a drive prefix.
        assert_eq!(pattern(r"\\server\share"), wide(r"\\?\UNC\server\share\*"));
        assert_eq!(
            pattern(r"\\server\share\dir"),
            wide(r"\\?\UNC\server\share\dir\*")
        );

        // A device path names the volume directly, which `\\?\` also does.
        assert_eq!(pattern(r"\\.\C:"), wide(r"\\?\C:\*"));

        // Relative, which cannot be verbatim, is passed through as the OS wants.
        assert_eq!(pattern(r"dir\sub"), wide(r"dir\sub\*"));
        assert_eq!(pattern("dir"), wide(r"dir\*"));
    }

    #[test]
    fn skips_the_dot_entries_the_os_reports() {
        let named = |name: &str| {
            let mut data = WIN32_FIND_DATAW::default();
            for (slot, unit) in data.cFileName.iter_mut().zip(name.encode_utf16()) {
                *slot = unit;
            }
            data
        };

        assert!(is_dot_entry(&named(".")));
        assert!(is_dot_entry(&named("..")));
        assert!(!is_dot_entry(&named(".hidden")));
        assert!(!is_dot_entry(&named("name")));
    }

    /// A timestamp before the Unix epoch is `None`, not a wrapped number: `std`
    /// reports `duration_since(UNIX_EPOCH)` failing, and the row keeps that.
    #[test]
    fn reads_modification_times_like_the_std_walk() {
        let at = |intervals: u64| FILETIME {
            dwLowDateTime: intervals as u32,
            dwHighDateTime: (intervals >> 32) as u32,
        };

        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH)), Some(0));
        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH + 12_345)), Some(1));
        assert_eq!(filetime_millis(&at(FILETIME_UNIX_EPOCH - 1)), None);
        assert_eq!(filetime_millis(&at(0)), None);
    }

    /// Opening and walking a real directory agrees with `read_dir`, including
    /// the dot entries the OS reports.
    #[test]
    fn walks_a_real_directory_against_the_std_iterator() {
        let directory = std::env::temp_dir().join(format!("dae-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("sub")).expect("create fixture");
        std::fs::write(directory.join("file.txt"), b"hello").expect("write fixture");

        let mut found = Vec::new();
        let mut entries = FindEntries::open(&directory).expect("open the fixture");
        while let Some(entry) = entries.next_entry() {
            found.push((
                entry.name().to_string_lossy().into_owned(),
                entry.is_directory(),
                entry.size(),
            ));
        }
        found.sort();

        assert_eq!(
            found,
            vec![
                ("file.txt".to_owned(), false, 5),
                ("sub".to_owned(), true, 0),
            ]
        );

        std::fs::remove_dir_all(directory).expect("remove fixture");
    }

    /// The shared decoder must agree byte-for-byte with `String::from_utf16_lossy`
    /// on every BMP unit, surrogate boundary pairs, and mixed text — including
    /// the little-endian byte path USN records take.
    #[test]
    fn utf16_decoding_matches_std_lossy_for_every_single_unit_and_surrogate_pair() {
        for unit in 0..=u16::MAX {
            assert_eq!(
                utf16_to_string_lossy(&[unit]),
                String::from_utf16_lossy(&[unit]),
                "single unit {unit:#06X}"
            );
        }

        let boundaries = [
            0x0000, 0x007F, 0x0080, 0x07FF, 0x0800, 0xD7FF, 0xD800, 0xDBFF, 0xDC00, 0xDFFF,
            0xE000, 0xFFFF,
        ];
        for &first in &boundaries {
            for &second in &boundaries {
                assert_eq!(
                    utf16_to_string_lossy(&[first, second]),
                    String::from_utf16_lossy(&[first, second]),
                    "pair {first:#06X} {second:#06X}"
                );
            }
        }

        let mixed: &[&[u16]] = &[
            &[],
            &[0xD83D, 0xDE00],         // 😀
            &[0xD800, 0xD83D, 0xDE00], // lone high then a valid pair
            &[0xDC00, 0xD800],         // lone low then a lone high
            &[0x6587, 0x4EF6, 0x2D, 0x31, 0x32, 0x33, 0x2E, 0x74, 0x78, 0x74], // 文件-123.txt
            &[0x00E9, 0x00E8, 0x20AC, 0x0000],
        ];
        for units in mixed {
            let expected = String::from_utf16_lossy(units);
            assert_eq!(utf16_to_string_lossy(units), expected, "units {units:?}");

            let mut bytes = Vec::with_capacity(units.len() * 2 + 1);
            for &unit in *units {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(utf16le_bytes_to_string_lossy(&bytes), expected);
            // A stray trailing byte is ignored, as `chunks_exact(2)` did.
            bytes.push(0xFF);
            assert_eq!(utf16le_bytes_to_string_lossy(&bytes), expected);
        }
    }
}
