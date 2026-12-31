//! Direct reader for the Linux trash.
//!
//! `trash::os_limited::list()` already walks the `.trashinfo` files, but the
//! view used to call `trash::os_limited::metadata()` for every row: that
//! re-stats the payload and, for a directory, counts its children with
//! `read_dir` — a result the view immediately discards as `None`. Reading the
//! same `.trashinfo` files here and taking one `symlink_metadata` over
//! `files/<name>` keeps every displayed field identical while never
//! enumerating a deleted directory.
//!
//! The trash folders are resolved the way the spec (and the `trash` crate)
//! resolves them: `$XDG_DATA_HOME/Trash` (or `~/.local/share/Trash`) plus, on
//! every mount, a sticky non-symlink `.Trash/$UID` and `.Trash-$UID`. Ids are
//! the absolute `.trashinfo` paths the crate returns, so restore and purge
//! still resolve the rows through `trash::os_limited`.

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDateTime, TimeZone};

use super::super::error::FileSystemError;
use super::super::types::path_to_string;
use super::TrashEntry;

/// Every entry in the trash, in no particular order.
pub(super) fn scan() -> Result<Vec<TrashEntry>, FileSystemError> {
    let mounts = mount_points()?;
    let folders = trash_folders(&mounts);
    Ok(scan_folders(&folders, &mounts))
}

/// Lists every valid trash folder, given the mount table.
fn scan_folders(folders: &[PathBuf], mounts: &[PathBuf]) -> Vec<TrashEntry> {
    // The spec resolves a relative `Path=` against the mount point containing
    // the trash folder; longest prefix first, like the `trash` crate.
    let mut top_dirs: Vec<&Path> = mounts.iter().map(PathBuf::as_path).collect();
    top_dirs.sort_unstable_by_key(|path| std::cmp::Reverse(path.as_os_str().as_bytes().len()));

    let mut entries = Vec::new();
    for folder in folders {
        let top = top_dirs
            .iter()
            .copied()
            .find(|mount| folder.starts_with(mount))
            .unwrap_or(Path::new("/"));
        collect_folder(folder, top, &mut entries);
    }
    entries
}

/// Collects one trash folder's `info` directory into `out`.
fn collect_folder(folder: &Path, top_dir: &Path, out: &mut Vec<TrashEntry>) {
    let info_dir = folder.join("info");
    if !info_dir.is_dir() {
        return;
    }
    let Ok(info_files) = fs::read_dir(&info_dir) else {
        return;
    };
    let files_dir = folder.join("files");
    let directory_sizes = read_directorysize(folder);

    for info in info_files.flatten() {
        if !info.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let id = info.path();
        let Some(parsed) = parse_info(&id, top_dir) else {
            continue;
        };
        // The in-trash name is the info file's stem. An info file without one
        // cannot be resolved by the crate's restore/purge either.
        let Some(stem) = id.file_stem() else {
            continue;
        };
        let (is_directory, size_bytes) = match fs::symlink_metadata(files_dir.join(stem)) {
            Ok(metadata) if metadata.is_dir() => {
                let cached = directory_sizes.get(stem).and_then(|&(size, mtime)| {
                    let info_mtime = info.metadata().ok().map(|meta| meta.mtime())?;
                    (info_mtime == mtime).then_some(size)
                });
                (true, cached)
            }
            Ok(metadata) => (false, Some(metadata.len())),
            // A missing payload still lists, exactly as the metadata
            // failure did: one bad entry cannot hide the rest.
            Err(_) => (false, None),
        };

        out.push(TrashEntry {
            // The crate hands back the `.trashinfo` path as the trash id, so
            // ids built the same way still match in `take_trash_items`. It is
            // deliberately not normalized for display.
            id: id.to_string_lossy().into_owned(),
            name: parsed.name,
            original_parent: parsed.parent,
            time_deleted: parsed.time_deleted,
            is_directory,
            size_bytes,
        });
    }
}

struct ParsedInfo {
    name: String,
    parent: String,
    time_deleted: i64,
}

/// Reads the optional FreeDesktop Trash 1.0 `directorysize` cache file once per
/// trash root (`<size> <mtime> <percent-encoded-dir-name>`). Missing or
/// unreadable files simply return an empty map without scanning any directory.
fn read_directorysize(folder: &Path) -> HashMap<OsString, (u64, i64)> {
    fs::read(folder.join("directorysize"))
        .map(|bytes| parse_directorysize(&bytes))
        .unwrap_or_default()
}

fn parse_directorysize(bytes: &[u8]) -> HashMap<OsString, (u64, i64)> {
    let mut map = HashMap::new();
    for raw_line in bytes.split(|byte| *byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let Some(first_space) = line.iter().position(|byte| *byte == b' ') else {
            continue;
        };
        let rest = &line[first_space + 1..];
        let Some(second_space) = rest.iter().position(|byte| *byte == b' ') else {
            continue;
        };
        let size_bytes = &line[..first_space];
        let mtime_bytes = &rest[..second_space];
        let name_bytes = &rest[second_space + 1..];
        if name_bytes.is_empty() {
            continue;
        }
        let Ok(size) = std::str::from_utf8(size_bytes).ok().and_then(|s| s.parse::<u64>().ok()).ok_or(()) else {
            continue;
        };
        let Ok(mtime) = std::str::from_utf8(mtime_bytes).ok().and_then(|s| s.parse::<i64>().ok()).ok_or(()) else {
            continue;
        };
        let decoded = OsString::from_vec(percent_decode(name_bytes));
        map.insert(decoded, (size, mtime));
    }
    map
}

/// Reads the `Path=` and `DeletionDate=` fields of one `.trashinfo` file.
///
/// The first line (`[Trash Info]`) is skipped like the crate does. A relative
/// `Path=` is joined to `top_dir` before the URI escapes are decoded, so
/// `%2F` inside a component cannot change which mount it resolves against.
fn parse_info(info_path: &Path, top_dir: &Path) -> Option<ParsedInfo> {
    let file = File::open(info_path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).is_err() {
        return None;
    }

    let mut original = None;
    let mut time_deleted = -1;

    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let line = trim_ascii(&line);
        let Some(separator) = line.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let key = trim_ascii(&line[..separator]);
        let value = trim_ascii(&line[separator + 1..]);
        // The crate reads the text between the first and the second `=`; keep
        // the same split so a raw `=` cannot leak into the value.
        let value = match value.iter().position(|byte| *byte == b'=') {
            Some(second) => trim_ascii(&value[..second]),
            None => value,
        };

        if key == b"Path" {
            let raw = Path::new(OsStr::from_bytes(value));
            let absolute = if raw.is_relative() {
                top_dir.join(raw)
            } else {
                raw.to_path_buf()
            };
            original = Some(decode_uri_path(&absolute));
        } else if key == b"DeletionDate" {
            let Ok(text) = std::str::from_utf8(value) else {
                break;
            };
            let Some(naive) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").ok() else {
                // The crate drops the item when its deletion date is present
                // but malformed.
                return None;
            };
            time_deleted = Local.from_local_datetime(&naive).earliest()?.timestamp();
        }
    }

    let original = original?;
    Some(ParsedInfo {
        name: original.file_name()?.to_string_lossy().into_owned(),
        parent: original.parent().map(path_to_string).unwrap_or_default(),
        time_deleted,
    })
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(start, |index| index + 1);
    &bytes[start..end]
}

/// Decodes `%XX` escapes per component. `+` stays literal, like
/// `urlencoding::decode_binary`; malformed escapes pass through unchanged.
fn decode_uri_path(path: &Path) -> PathBuf {
    let mut decoded = PathBuf::new();
    for part in path.iter() {
        decoded.push(PathBuf::from(OsString::from_vec(percent_decode(
            part.as_bytes(),
        ))));
    }
    decoded
}

fn percent_decode(bytes: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    decoded
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The user's home trash: `$XDG_DATA_HOME/Trash`, or
/// `~/.local/share/Trash` when the variable is unset or empty.
fn home_trash() -> Option<PathBuf> {
    if let Some(data_home) = env::var_os("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        return Some(Path::new(&data_home).join("Trash"));
    }
    let home = env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(Path::new(&home).join(".local/share/Trash"))
}

fn trash_folders(mounts: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = HashSet::new();
    if let Some(home) = home_trash().filter(|folder| folder.is_dir()) {
        folders.insert(home);
    }
    // SAFETY: `getuid` takes no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    for folder in mounted_trash_folders(mounts, uid) {
        folders.insert(folder);
    }
    folders.into_iter().collect()
}

/// The per-mount trash folders the spec allows: a sticky, non-symlink
/// `.Trash/$UID` and a `.Trash-$UID`, both directly under the mount point.
fn mounted_trash_folders(mounts: &[PathBuf], uid: u32) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for mount in mounts {
        let shared = mount.join(".Trash");
        if shared.is_dir() && is_valid_shared_trash(&shared) {
            let user = shared.join(uid.to_string());
            if user.is_dir() {
                folders.push(user);
            }
        }
        let per_user = mount.join(format!(".Trash-{uid}"));
        if per_user.is_dir() {
            folders.push(per_user);
        }
    }
    folders
}

fn is_valid_shared_trash(path: &Path) -> bool {
    const STICKY: u32 = 0o1000;

    fs::symlink_metadata(path).is_ok_and(|metadata| {
        !metadata.file_type().is_symlink() && metadata.permissions().mode() & STICKY != 0
    })
}

/// Mount points from the shared Linux mount-table reader.
fn mount_points() -> Result<Vec<PathBuf>, FileSystemError> {
    super::super::mounts::points()
        .map_err(|_| FileSystemError::Internal("fs.trash_unavailable".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn write_info(folder: &Path, stem: &str, body: &str) {
        fs::create_dir_all(folder.join("info")).expect("info dir");
        fs::write(folder.join("info").join(format!("{stem}.trashinfo")), body).expect("info file");
    }

    fn local_timestamp(text: &str) -> i64 {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").expect("date");
        Local
            .from_local_datetime(&naive)
            .earliest()
            .expect("local time")
            .timestamp()
    }

    #[test]
    fn reads_absolute_path_and_one_payload_stat() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        fs::create_dir_all(folder.join("files")).expect("files dir");
        fs::write(folder.join("files/hello.txt"), b"abcde").expect("payload");
        write_info(
            &folder,
            "hello.txt",
            "[Trash Info]\nPath=/home/user/%E5%9B%BE%E7%89%87/hello%20world.txt\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(
            entry.id,
            folder
                .join("info/hello.txt.trashinfo")
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(entry.name, "hello world.txt");
        assert_eq!(entry.original_parent, "/home/user/图片");
        assert_eq!(entry.time_deleted, local_timestamp("2024-01-02T03:04:05"));
        assert!(!entry.is_directory);
        assert_eq!(entry.size_bytes, Some(5));
    }

    #[test]
    fn relative_path_resolves_against_its_mount_point() {
        let root = tempfile::tempdir().expect("temp dir");
        let mount = root.path().join("disk");
        let folder = mount.join(".Trash-1000");
        fs::create_dir_all(folder.join("files")).expect("files dir");
        write_info(
            &folder,
            "pic",
            "[Trash Info]\nPath=Notes/pic%20one.png\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), std::slice::from_ref(&mount));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "pic one.png");
        assert_eq!(
            entries[0].original_parent,
            path_to_string(&mount.join("Notes"))
        );
    }

    #[test]
    fn directory_payload_reports_no_size_without_counting_children() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        let payload = folder.join("files/reports");
        fs::create_dir_all(payload.join("inner")).expect("payload");
        write_info(
            &folder,
            "reports",
            "[Trash Info]\nPath=/tmp/reports\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_directory);
        assert_eq!(entries[0].size_bytes, None);
    }

    #[test]
    fn parses_directorysize_cache_and_matches_trashinfo_mtime() {
        let parsed = parse_directorysize(
            b"4096 1700000000 reports%20Q4\n\
              malformed line\n\
              notnum 123 foo\n\
              123 notnum foo\n\
              8192 1700000001 \n\
              2048 1700000002 %E5%9B%BE%E7%89%87+raw\n\
              9999 1700000003 dup\n\
              1234 1700000004 dup\n",
        );
        assert_eq!(
            parsed.get(OsStr::new("reports Q4")).copied(),
            Some((4096, 1_700_000_000))
        );
        assert_eq!(
            parsed.get(OsStr::new("图片+raw")).copied(),
            Some((2048, 1_700_000_002))
        );
        assert_eq!(
            parsed.get(OsStr::new("dup")).copied(),
            Some((1234, 1_700_000_004))
        );
        assert_eq!(parsed.len(), 3);

        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        fs::create_dir_all(folder.join("files/fresh dir")).expect("fresh dir");
        fs::create_dir_all(folder.join("files/stale_dir")).expect("stale dir");
        fs::write(folder.join("files/note.txt"), b"hello").expect("file");
        write_info(
            &folder,
            "fresh dir",
            "[Trash Info]\nPath=/tmp/fresh%20dir\nDeletionDate=2024-01-02T03:04:05\n",
        );
        write_info(
            &folder,
            "stale_dir",
            "[Trash Info]\nPath=/tmp/stale_dir\nDeletionDate=2024-01-02T03:04:05\n",
        );
        write_info(
            &folder,
            "note.txt",
            "[Trash Info]\nPath=/tmp/note.txt\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let fresh_mtime = fs::metadata(folder.join("info/fresh dir.trashinfo"))
            .expect("fresh info meta")
            .mtime();
        let stale_mtime = fs::metadata(folder.join("info/stale_dir.trashinfo"))
            .expect("stale info meta")
            .mtime()
            + 10;
        let note_mtime = fs::metadata(folder.join("info/note.txt.trashinfo"))
            .expect("note info meta")
            .mtime();
        fs::write(
            folder.join("directorysize"),
            format!(
                "65536 {fresh_mtime} fresh%20dir\n\
                 32768 {stale_mtime} stale_dir\n\
                 99999 {note_mtime} note.txt\n"
            ),
        )
        .expect("write directorysize");

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        let by_name: HashMap<&str, &TrashEntry> = entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry))
            .collect();
        assert_eq!(by_name["fresh dir"].is_directory, true);
        assert_eq!(by_name["fresh dir"].size_bytes, Some(65_536));
        assert_eq!(by_name["stale_dir"].is_directory, true);
        assert_eq!(by_name["stale_dir"].size_bytes, None);
        assert_eq!(by_name["note.txt"].is_directory, false);
        assert_eq!(by_name["note.txt"].size_bytes, Some(5));
    }

    #[test]
    fn symlink_payload_is_not_a_directory_and_uses_its_link_length() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        fs::create_dir_all(folder.join("files")).expect("files dir");
        symlink("target", folder.join("files/link")).expect("payload symlink");
        write_info(
            &folder,
            "link",
            "[Trash Info]\nPath=/tmp/link\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].is_directory);
        assert_eq!(entries[0].size_bytes, Some("target".len() as u64));
    }

    #[test]
    fn missing_payload_still_lists_like_a_failed_metadata_call() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        write_info(
            &folder,
            "gone.txt",
            "[Trash Info]\nPath=/tmp/gone.txt\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].is_directory);
        assert_eq!(entries[0].size_bytes, None);
    }

    #[test]
    fn missing_date_uses_minus_one_and_malformed_dates_drop_the_item() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("Trash");
        write_info(&folder, "undated", "[Trash Info]\nPath=/tmp/undated\n");
        write_info(
            &folder,
            "broken",
            "[Trash Info]\nPath=/tmp/broken\nDeletionDate=not-a-date\n",
        );
        write_info(
            &folder,
            "no-path",
            "[Trash Info]\nDeletionDate=2024-01-02T03:04:05\n",
        );

        let entries = scan_folders(std::slice::from_ref(&folder), &[]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "undated");
        assert_eq!(entries[0].time_deleted, -1);
    }

    #[test]
    fn shared_trash_requires_sticky_and_no_symlink() {
        let root = tempfile::tempdir().expect("temp dir");
        let mount = root.path().join("mnt");
        fs::create_dir(&mount).expect("mount dir");
        let shared = mount.join(".Trash");
        fs::create_dir(&shared).expect("shared trash");
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).expect("sticky");
        fs::create_dir(shared.join("1000")).expect("user trash");
        fs::create_dir(mount.join(".Trash-1000")).expect("per-user trash");

        let folders = mounted_trash_folders(std::slice::from_ref(&mount), 1000);
        assert!(folders.contains(&shared.join("1000")));
        assert!(folders.contains(&mount.join(".Trash-1000")));

        // The same layout reached through a symlink is not a valid `.Trash`.
        let linked_mount = root.path().join("linked");
        fs::create_dir(&linked_mount).expect("linked mount");
        symlink(&shared, linked_mount.join(".Trash")).expect("trash symlink");
        assert!(
            !mounted_trash_folders(std::slice::from_ref(&linked_mount), 1000)
                .contains(&linked_mount.join(".Trash/1000"))
        );

        // A plain directory without the sticky bit is not shared trash either.
        let plain_mount = root.path().join("plain");
        fs::create_dir(&plain_mount).expect("plain mount");
        let plain = plain_mount.join(".Trash");
        fs::create_dir(&plain).expect("plain trash");
        fs::create_dir(plain.join("1000")).expect("plain user trash");
        assert!(
            !mounted_trash_folders(std::slice::from_ref(&plain_mount), 1000)
                .contains(&plain.join("1000"))
        );
    }

    /// The metadata call this replaces re-stats each payload and, for
    /// directories, counts every child before the count is thrown away.
    /// Builds a synthetic trash, compares every field with the crate's own
    /// listing, and prints both costs. Ignored because it writes ~10k payload
    /// files and changes `XDG_DATA_HOME` for the process.
    #[test]
    #[ignore = "builds a synthetic trash; run with --test-threads=1"]
    fn agrees_with_the_shell_listing_and_reports_the_cost() {
        use std::time::Instant;

        let root = tempfile::tempdir().expect("temp dir");
        let data_home = root.path().join("data");
        let folder = data_home.join("Trash");
        fs::create_dir_all(folder.join("info")).expect("info dir");
        fs::create_dir_all(folder.join("files")).expect("files dir");

        let date = "2024-01-02T03:04:05";
        for dir in 0..100 {
            let payload = folder.join(format!("files/big-{dir}"));
            fs::create_dir(&payload).expect("payload dir");
            for child in 0..100 {
                fs::write(payload.join(format!("child-{child}")), b"x").expect("child");
            }
            write_info(
                &folder,
                &format!("big-{dir}"),
                &format!("[Trash Info]\nPath=/tmp/big-{dir}\nDeletionDate={date}\n"),
            );
        }
        for file in 0..1000 {
            fs::write(folder.join(format!("files/note-{file}.txt")), b"hello").expect("file");
            write_info(
                &folder,
                &format!("note-{file}.txt"),
                &format!("[Trash Info]\nPath=/tmp/note-{file}.txt\nDeletionDate={date}\n"),
            );
        }

        struct EnvGuard(Option<OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                // SAFETY: the test is ignored and run with one test thread.
                unsafe {
                    match &self.0 {
                        Some(value) => env::set_var("XDG_DATA_HOME", value),
                        None => env::remove_var("XDG_DATA_HOME"),
                    }
                }
            }
        }
        // SAFETY: the test is ignored and run with one test thread, so no
        // other test reads the environment concurrently.
        let _guard = EnvGuard(env::var_os("XDG_DATA_HOME"));
        unsafe { env::set_var("XDG_DATA_HOME", &data_home) };

        let old_run = || {
            let items = trash::os_limited::list().expect("crate listing");
            let mut entries = Vec::with_capacity(items.len());
            for item in &items {
                let (is_directory, size_bytes) = match trash::os_limited::metadata(item) {
                    Ok(metadata) => match metadata.size {
                        trash::TrashItemSize::Bytes(bytes) => (false, Some(bytes)),
                        trash::TrashItemSize::Entries(_) => (true, None),
                    },
                    Err(_) => (false, None),
                };
                entries.push(TrashEntry {
                    id: item.id.to_string_lossy().into_owned(),
                    name: item.name.to_string_lossy().into_owned(),
                    original_parent: path_to_string(&item.original_parent),
                    time_deleted: item.time_deleted,
                    is_directory,
                    size_bytes,
                });
            }
            entries
        };

        // Warm the page cache for both paths before timing.
        let old = old_run();
        let fresh = scan().expect("direct scan");
        assert_eq!(old.len(), fresh.len());
        let by_id: std::collections::HashMap<_, _> = fresh
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        for entry in &old {
            let direct = by_id
                .get(entry.id.as_str())
                .unwrap_or_else(|| panic!("missing id {}", entry.id));
            assert_eq!(direct.name, entry.name);
            assert_eq!(direct.original_parent, entry.original_parent);
            assert_eq!(direct.time_deleted, entry.time_deleted);
            assert_eq!(direct.is_directory, entry.is_directory);
            assert_eq!(direct.size_bytes, entry.size_bytes);
        }

        let started = Instant::now();
        let old = old_run();
        let old_elapsed = started.elapsed();

        let started = Instant::now();
        let fresh = scan().expect("direct scan");
        let fresh_elapsed = started.elapsed();

        println!(
            "crate list + per-entry metadata: {:?} ({} entries)",
            old_elapsed,
            old.len()
        );
        println!(
            "direct .trashinfo scan:         {:?} ({} entries)",
            fresh_elapsed,
            fresh.len()
        );
    }
}
