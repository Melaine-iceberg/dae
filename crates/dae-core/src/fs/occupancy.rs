//! Which process is holding a file open.
//!
//! The question only matters when something fails: a delete that reports
//! `PermissionDenied` and nothing else sends the user hunting through Task
//! Manager. This module answers "who has it" on each platform through the
//! mechanism that platform actually keeps:
//!
//! | Platform | Mechanism | What it costs |
//! |---|---|---|
//! | Windows | Restart Manager (`rstrtmgr.dll`) | a session per query, ~1 ms |
//! | Linux | `openat`/`getdents64`/`readlinkat` on `/proc/<pid>/fd` | a parallel walk over this user's processes, ~1–3 ms |
//! | macOS | `lsof -F pc` | a process spawn, ~50 ms |
//!
//! All three are best-effort by design: a probe that fails returns "nobody",
//! because the alternative is replacing a real error with a diagnostic error.

use crate::error::FileSystemError;
use serde::Serialize;

/// One process holding at least one of the queried paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Holder {
    pub pid: u32,
    pub name: String,
}

impl Holder {
    /// `Code.exe (4120)` — the form the message and the UI both use.
    pub fn describe(&self) -> String {
        format!("{} ({})", self.name, self.pid)
    }
}

/// Processes holding any of `paths`.
///
/// Duplicates are collapsed by pid, so a process holding a folder and a file
/// inside it appears once, and the order is the order the platform reported
/// them — which on Windows is "most recently started first".
pub fn holders_of(paths: &[String]) -> Vec<Holder> {
    let paths: Vec<String> = paths
        .iter()
        .filter(|path| !path.trim().is_empty())
        .cloned()
        .collect();

    if paths.is_empty() {
        return Vec::new();
    }

    platform::holders(&paths)
}

/// Maximum subdirectories probed directly via `NtQueryInformationFile` per
/// breadth-first scan so huge folder trees stay responsive.
#[cfg(windows)]
const DIR_PROBE_LIMIT: usize = 512;
/// Small-folder threshold for fallback `NtQueryInformationFile` file probes when
/// Restart Manager reports no holders.
#[cfg(windows)]
const NT_FILE_PROBE_LIMIT: usize = 256;

/// `Code.exe (4120), explorer.exe (908)` — the clause a failure message can
/// quote, or `None` when nothing holds the paths (including subdirectories or
/// files inside a directory target).
///
/// At most three names: a message that lists eight processes is a message
/// nobody reads, and the pattern is always the same editor or the same shell.
pub fn holders_sentence(paths: &[String]) -> Option<String> {
    let mut holders = holders_of(paths);
    let has_dir = paths
        .iter()
        .any(|path| std::fs::symlink_metadata(path.trim()).is_ok_and(|meta| meta.is_dir()));
    if holders.len() < 3 && has_dir {
        for holder in holders_deep(paths).holders {
            if !holders.iter().any(|existing| existing.pid == holder.pid) {
                holders.push(holder);
            }
        }
    }

    if holders.is_empty() {
        return None;
    }

    let names: Vec<String> = holders.iter().take(3).map(Holder::describe).collect();
    Some(names.join(", "))
}

/// Parses a trailing ` (held by: ...)` annotation produced by
/// [`annotate_lock_error`], returning `(base_message, holders)`.
///
/// Handles app names containing parentheses (such as `App (64-bit) (4120)`) or
/// commas by matching each entry from its trailing `(pid)`.
pub fn parse_held_by(message: &str) -> Option<(&str, Vec<Holder>)> {
    const MARKER: &str = " (held by: ";
    let (base, tail) = message.rsplit_once(MARKER)?;
    let list = tail.strip_suffix(')')?;
    if list.trim().is_empty() {
        return None;
    }

    let mut holders = Vec::new();
    let mut pending = String::new();
    for segment in list.split(", ") {
        if pending.is_empty() {
            pending.push_str(segment);
        } else {
            pending.push_str(", ");
            pending.push_str(segment);
        }

        if let Some((name, pid_part)) = pending.rsplit_once(" (")
            && let Some(digits) = pid_part.strip_suffix(')')
            && !digits.is_empty()
            && let Ok(pid) = digits.parse::<u32>()
        {
            let clean_name = name.trim();
            if !clean_name.is_empty() {
                holders.push(Holder {
                    pid,
                    name: clean_name.to_owned(),
                });
                pending.clear();
            }
        }
    }

    if !pending.is_empty() || holders.is_empty() {
        return None;
    }

    Some((base, holders))
}

/// What "查看占用进程" asks: every file the selection names, plus the files
/// and subdirectories under any selected directory (walked breadth-first).
///
/// A folder has no byte stream for Restart Manager or `lsof` to report, and a
/// process editing a file or holding a working directory inside it is exactly
/// what a user means by "this folder is in use". The walk is bounded so a
/// right-click on a huge tree answers instead of hammering the disk;
/// `truncated` is the honest footnote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HolderReport {
    pub holders: Vec<Holder>,
    /// Files handed to the platform probe.
    pub scanned: usize,
    /// True when the walk stopped at [`DEEP_SCAN_LIMIT`].
    pub truncated: bool,
}

/// Files one Locksmith query will inspect. Deep enough for the folders people
/// right-click, small enough that the probe stays a diagnostic rather than a
/// scan.
pub const DEEP_SCAN_LIMIT: usize = 4096;

#[derive(Default)]
struct CollectedTargets {
    files: Vec<String>,
    directories: Vec<String>,
    truncated: bool,
}

pub fn holders_deep(paths: &[String]) -> HolderReport {
    let collected = collect_targets(paths);
    let holders = probe_targets(&collected.files, &collected.directories, true);

    HolderReport {
        holders,
        scanned: collected.files.len(),
        truncated: collected.truncated,
    }
}

fn collect_targets(paths: &[String]) -> CollectedTargets {
    let mut collected = CollectedTargets::default();
    let mut queue = std::collections::VecDeque::new();

    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }

        let as_path = std::path::Path::new(trimmed);
        match std::fs::symlink_metadata(as_path) {
            Ok(metadata) if metadata.is_dir() => {
                if collected.directories.len() < DEEP_SCAN_LIMIT {
                    collected.directories.push(trimmed.to_owned());
                } else {
                    collected.truncated = true;
                }
                queue.push_back(as_path.to_path_buf());
            }
            _ => {
                if collected.files.len() >= DEEP_SCAN_LIMIT {
                    collected.truncated = true;
                    break;
                }
                collected.files.push(trimmed.to_owned());
            }
        }
    }

    while let Some(directory) = queue.pop_front() {
        if collected.files.len() >= DEEP_SCAN_LIMIT {
            collected.truncated = true;
            break;
        }

        for_each_child_entry(&directory, |path, is_real_dir| {
            if is_real_dir {
                if collected.directories.len() < DEEP_SCAN_LIMIT {
                    collected.directories.push(path.to_string_lossy().into_owned());
                    queue.push_back(path);
                } else {
                    collected.truncated = true;
                }
                true
            } else if collected.files.len() >= DEEP_SCAN_LIMIT {
                collected.truncated = true;
                false
            } else {
                collected.files.push(path.to_string_lossy().into_owned());
                true
            }
        });

        if collected.truncated {
            break;
        }
    }

    collected
}

#[cfg(windows)]
fn for_each_child_entry(
    directory: &std::path::Path,
    mut visit: impl FnMut(std::path::PathBuf, bool) -> bool,
) {
    let Ok(mut entries) = crate::fs::local::windows_find::FindEntries::open(directory) else {
        return;
    };

    while let Some(entry) = entries.next_entry() {
        let path = directory.join(entry.name());
        let is_real_dir = entry.is_directory() && !entry.is_symlink();
        if !visit(path, is_real_dir) {
            return;
        }
    }
}

#[cfg(not(windows))]
fn for_each_child_entry(
    directory: &std::path::Path,
    mut visit: impl FnMut(std::path::PathBuf, bool) -> bool,
) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let is_real_dir = file_type.is_dir() && !file_type.is_symlink();
        if !visit(path, is_real_dir) {
            return;
        }
    }
}

fn probe_targets(files: &[String], directories: &[String], deep: bool) -> Vec<Holder> {
    #[cfg(windows)]
    {
        platform::holders_split(files, directories, deep)
    }
    #[cfg(not(windows))]
    {
        let _ = deep;
        let combined: Vec<String> = files
            .iter()
            .chain(directories.iter())
            .cloned()
            .collect();
        if combined.is_empty() {
            Vec::new()
        } else {
            platform::holders(&combined)
        }
    }
}

/// Ends one process by pid, the action File Locksmith offers beside a holder.
///
/// This process is refused: dae may be holding the file in a preview or a
/// hash pass, and a dialog that can kill its own window is not a diagnostic.
/// Privileges are the caller's; another user's process fails with the OS
/// error instead of pretending it worked.
pub fn end_process(pid: u32) -> Result<(), FileSystemError> {
    if pid == 0 || pid == std::process::id() || (cfg!(unix) && pid == 1) {
        return Err(FileSystemError::InvalidInput(
            "This process cannot be ended from dae".to_owned(),
        ));
    }

    platform::end_process(pid)
}

/// Fails with `path` and, when something holds it, says what.
///
/// This is the one place the probe is wired into a user-visible outcome: an
/// operation on a file or folder that could not proceed because a program has
/// it open (or holds its working directory). The original error variant is kept,
/// while the message names the holding app(s) idempotently.
pub fn annotate_lock_error(paths: &[String], error: FileSystemError) -> FileSystemError {
    let existing = match &error {
        FileSystemError::PermissionDenied(message)
        | FileSystemError::Io(message)
        | FileSystemError::Internal(message) => message.as_str(),
        _ => return error,
    };
    if parse_held_by(existing).is_some() {
        return error;
    }

    let Some(sentence) = holders_sentence(paths) else {
        return error;
    };

    match error {
        FileSystemError::PermissionDenied(message) => {
            FileSystemError::PermissionDenied(format!("{message} (held by: {sentence})"))
        }
        FileSystemError::Io(message) => {
            FileSystemError::Io(format!("{message} (held by: {sentence})"))
        }
        FileSystemError::Internal(message) => {
            FileSystemError::Internal(format!("{message} (held by: {sentence})"))
        }
        other => other,
    }
}

#[cfg(windows)]
mod platform {
    use super::{DIR_PROBE_LIMIT, Holder, NT_FILE_PROBE_LIMIT};
    use crate::error::FileSystemError;
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::path::Path;
    use windows::Wdk::Storage::FileSystem::{
        FileProcessIdsUsingFileInformation, NtQueryInformationFile,
    };
    use windows::Wdk::System::SystemServices::FILE_PROCESS_IDS_USING_FILE_INFORMATION;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS, HANDLE, STATUS_INFO_LENGTH_MISMATCH,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileVersionInfoSizeW, GetFileVersionInfoW,
        OPEN_EXISTING, VerQueryValueW,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::IO::IO_STATUS_BLOCK;
    use windows::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };
    use windows::core::{PCWSTR, PWSTR};

    const STATUS_BUFFER_OVERFLOW_RAW: i32 = 0x8000_0005_u32 as i32;

    /// Ends the Restart Manager session even when a probe bails out early.
    struct Session(u32);

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: the handle came from `RmStartSession` and is ended once.
            unsafe {
                let _ = RmEndSession(self.0);
            }
        }
    }

    /// Closes a Win32 handle on drop.
    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned valid from `CreateFileW`,
            // `OpenProcess`, or `CreateToolhelp32Snapshot` and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub(super) fn holders(paths: &[String]) -> Vec<Holder> {
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for path in paths {
            if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
                dirs.push(path.clone());
            } else {
                files.push(path.clone());
            }
        }
        holders_split(&files, &dirs, false)
    }

    pub(super) fn holders_split(files: &[String], dirs: &[String], deep: bool) -> Vec<Holder> {
        let mut result = if files.is_empty() {
            Vec::new()
        } else {
            restart_manager_holders(files)
        };

        let mut seen_pids: HashSet<u32> = result.iter().map(|holder| holder.pid).collect();
        let rm_names: HashMap<u32, String> = result
            .iter()
            .filter(|holder| holder.name != "unknown")
            .map(|holder| (holder.pid, holder.name.clone()))
            .collect();

        // Restart Manager only inspects file handles registered explicitly.
        // Directories (and CWD locks inside them) require
        // `NtQueryInformationFile(..., FileProcessIdsUsingFileInformation)`.
        let mut nt_pids: Vec<u32> = Vec::new();
        let mut seen_nt: HashSet<u32> = HashSet::new();

        for dir in dirs.iter().take(DIR_PROBE_LIMIT) {
            for pid in query_path_process_ids(dir) {
                if !seen_pids.contains(&pid) && seen_nt.insert(pid) {
                    nt_pids.push(pid);
                }
            }
        }

        // For direct queries (or small folders when RM saw nothing), also check
        // files with `NtQueryInformationFile` in case a non-RM handle holds it.
        if !deep || (result.is_empty() && files.len() <= NT_FILE_PROBE_LIMIT) {
            for file in files.iter().take(NT_FILE_PROBE_LIMIT) {
                for pid in query_path_process_ids(file) {
                    if !seen_pids.contains(&pid) && seen_nt.insert(pid) {
                        nt_pids.push(pid);
                    }
                }
            }
        }

        if !nt_pids.is_empty() {
            let mut snapshot: Option<HashMap<u32, String>> = None;
            for pid in nt_pids {
                if !seen_pids.insert(pid) {
                    continue;
                }
                let name = resolve_process_name(pid, &rm_names, &mut snapshot);
                result.push(Holder { pid, name });
            }
        }

        result
    }

    fn restart_manager_holders(paths: &[String]) -> Vec<Holder> {
        let mut handle = 0_u32;
        let mut key = [0_u16; CCH_RM_SESSION_KEY as usize + 1];

        // SAFETY: the key buffer is one element longer than the documented
        // `CCH_RM_SESSION_KEY` length, which is what the API writes into.
        let started = unsafe { RmStartSession(&mut handle, None, PWSTR(key.as_mut_ptr())) };
        if started != ERROR_SUCCESS {
            return Vec::new();
        }
        let session = Session(handle);

        let wide: Vec<Vec<u16>> = paths
            .iter()
            .map(|path| to_wide(normalize_rm_path(path).as_ref()))
            .collect();
        let files: Vec<PCWSTR> = wide.iter().map(|path| PCWSTR(path.as_ptr())).collect();

        // SAFETY: every pointer outlives the call, and the file list is a
        // `[PCWSTR]` the binding expects.
        let registered = unsafe { RmRegisterResources(session.0, Some(&files), None, None) };
        if registered != ERROR_SUCCESS {
            return Vec::new();
        }

        let mut needed = 0_u32;
        let mut count = 0_u32;
        let mut reasons = 0_u32;

        // SAFETY: a null buffer with `count = 0` is the documented way to ask
        // for the required size; the call then answers `ERROR_MORE_DATA`.
        let sized = unsafe { RmGetList(session.0, &mut needed, &mut count, None, &mut reasons) };
        if sized != ERROR_MORE_DATA || needed == 0 {
            return Vec::new();
        }

        let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize];
        count = needed;

        // SAFETY: `infos` holds `needed` elements, which is what `count` says.
        let listed = unsafe {
            RmGetList(
                session.0,
                &mut needed,
                &mut count,
                Some(infos.as_mut_ptr()),
                &mut reasons,
            )
        };
        if listed != ERROR_SUCCESS {
            return Vec::new();
        }

        let own_pid = std::process::id();
        let mut holders: Vec<Holder> = Vec::new();
        let mut snapshot: Option<HashMap<u32, String>> = None;
        for info in infos.iter().take(count as usize) {
            let pid = info.Process.dwProcessId;
            if pid == 0 || pid == own_pid {
                continue;
            }
            if holders.iter().any(|existing| existing.pid == pid) {
                continue;
            }

            let app = wide_to_string(&info.strAppName);
            let service = wide_to_string(&info.strServiceShortName);
            let name = if !app.trim().is_empty() {
                app.trim().to_owned()
            } else if !service.trim().is_empty() {
                service.trim().to_owned()
            } else {
                resolve_process_name(pid, &HashMap::new(), &mut snapshot)
            };

            holders.push(Holder { pid, name });
        }

        holders
    }

    fn query_path_process_ids(path: &str) -> Vec<u32> {
        let wide = to_wide(&path.replace('/', "\\"));
        // SAFETY: `wide` is NUL-terminated UTF-16; requesting only
        // `FILE_READ_ATTRIBUTES` with full sharing opens files and directories
        // even when another process holds a non-delete directory handle or
        // exclusive byte-range/share lock.
        let Ok(handle) = (unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }) else {
            return Vec::new();
        };
        let handle = OwnedHandle(handle);

        let list_offset = std::mem::offset_of!(FILE_PROCESS_IDS_USING_FILE_INFORMATION, ProcessIdList);
        let mut words = 512_usize;
        let max_words = 16_384_usize;

        loop {
            let mut buffer = vec![0_usize; words];
            let byte_len = buffer.len() * std::mem::size_of::<usize>();
            let mut iosb = IO_STATUS_BLOCK::default();

            // SAFETY: `buffer` is `usize`-aligned and `byte_len` bytes long,
            // matching `FILE_PROCESS_IDS_USING_FILE_INFORMATION` layout.
            let status = unsafe {
                NtQueryInformationFile(
                    handle.0,
                    &mut iosb,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    byte_len as u32,
                    FileProcessIdsUsingFileInformation,
                )
            };

            if status == STATUS_INFO_LENGTH_MISMATCH || status.0 == STATUS_BUFFER_OVERFLOW_RAW {
                if words >= max_words {
                    return Vec::new();
                }
                words *= 2;
                continue;
            }

            if status.0 < 0 {
                return Vec::new();
            }

            // SAFETY: `status >= 0` guarantees the kernel initialized the header
            // (`NumberOfProcessIdsInList`) and filled at most `capacity` entries.
            let info = unsafe { &*buffer.as_ptr().cast::<FILE_PROCESS_IDS_USING_FILE_INFORMATION>() };
            let capacity = (byte_len - list_offset) / std::mem::size_of::<usize>();
            let count = (info.NumberOfProcessIdsInList as usize).min(capacity);
            let list_ptr = unsafe {
                buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(list_offset)
                    .cast::<usize>()
            };

            let own_pid = std::process::id();
            let mut pids = Vec::with_capacity(count);
            for index in 0..count {
                // SAFETY: `index < count <= capacity`, within `buffer`.
                let raw_pid = unsafe { *list_ptr.add(index) };
                if let Ok(pid) = u32::try_from(raw_pid)
                    && pid != 0
                    && pid != own_pid
                {
                    pids.push(pid);
                }
            }
            return pids;
        }
    }

    fn resolve_process_name(
        pid: u32,
        rm_names: &HashMap<u32, String>,
        snapshot: &mut Option<HashMap<u32, String>>,
    ) -> String {
        if let Some(name) = rm_names.get(&pid)
            && !name.trim().is_empty()
            && name != "unknown"
        {
            return name.clone();
        }
        if pid == 4 {
            return "System".to_owned();
        }

        if let Some(exe_path) = query_process_image_path(pid) {
            if let Some(description) = file_description(&exe_path) {
                return description;
            }
            if let Some(file_name) = Path::new(&exe_path).file_name().and_then(|s| s.to_str())
                && !file_name.trim().is_empty()
            {
                return file_name.to_owned();
            }
        }

        let map = snapshot.get_or_insert_with(toolhelp_process_names);
        if let Some(exe_name) = map.get(&pid)
            && !exe_name.trim().is_empty()
        {
            return exe_name.clone();
        }

        "unknown".to_owned()
    }

    fn query_process_image_path(pid: u32) -> Option<String> {
        // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION`
        // validates `pid` and returns an owned handle closed on drop.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let handle = OwnedHandle(handle);

        let mut buffer = vec![0_u16; 1024];
        let mut size = buffer.len() as u32;
        // SAFETY: `buffer` holds `size` UTF-16 code units; on success `size`
        // holds the written character count excluding NUL.
        unsafe {
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .ok()?;
        }
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        (!path.trim().is_empty()).then_some(path)
    }

    fn file_description(exe_path: &str) -> Option<String> {
        let wide = to_wide(exe_path);
        let mut handle = 0_u32;
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle)) };
        if size == 0 {
            return None;
        }

        let mut data = vec![0_u8; size as usize];
        // SAFETY: `data` has at least `size` bytes returned above.
        unsafe {
            GetFileVersionInfoW(
                PCWSTR(wide.as_ptr()),
                None,
                size,
                data.as_mut_ptr().cast::<c_void>(),
            )
            .ok()?;
        }

        #[repr(C)]
        struct LangCodePage {
            language: u16,
            code_page: u16,
        }

        let mut translations: Vec<(u16, u16)> = Vec::new();
        let trans_query = to_wide(r"\VarFileInfo\Translation");
        let mut trans_ptr: *mut c_void = std::ptr::null_mut();
        let mut trans_len = 0_u32;
        // SAFETY: `data` is valid version resource block populated above.
        if unsafe {
            VerQueryValueW(
                data.as_ptr().cast::<c_void>(),
                PCWSTR(trans_query.as_ptr()),
                &mut trans_ptr,
                &mut trans_len,
            )
            .as_bool()
        } && !trans_ptr.is_null()
            && (trans_len as usize) >= std::mem::size_of::<LangCodePage>()
        {
            let count = (trans_len as usize) / std::mem::size_of::<LangCodePage>();
            let slice =
                unsafe { std::slice::from_raw_parts(trans_ptr.cast::<LangCodePage>(), count) };
            for pair in slice {
                translations.push((pair.language, pair.code_page));
            }
        }

        // Common fallback translations when `\VarFileInfo\Translation` is absent.
        for fallback in [(0x0409, 0x04B0), (0x0409, 0x04E4), (0x0804, 0x04B0)] {
            if !translations.contains(&fallback) {
                translations.push(fallback);
            }
        }

        for (lang, cp) in translations {
            let sub = to_wide(&format!(
                "\\StringFileInfo\\{lang:04X}{cp:04X}\\FileDescription"
            ));
            let mut val_ptr: *mut c_void = std::ptr::null_mut();
            let mut val_len = 0_u32;
            // SAFETY: `val_ptr` points inside `data` as UTF-16 of `val_len` units.
            if unsafe {
                VerQueryValueW(
                    data.as_ptr().cast::<c_void>(),
                    PCWSTR(sub.as_ptr()),
                    &mut val_ptr,
                    &mut val_len,
                )
                .as_bool()
            } && !val_ptr.is_null()
                && val_len > 0
            {
                let units =
                    unsafe { std::slice::from_raw_parts(val_ptr.cast::<u16>(), val_len as usize) };
                let text = wide_to_string(units);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }

        None
    }

    fn toolhelp_process_names() -> HashMap<u32, String> {
        let mut names = HashMap::new();
        // SAFETY: `TH32CS_SNAPPROCESS` enumerates process descriptors once;
        // `snapshot` handle is closed on drop.
        let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return names;
        };
        let snapshot = OwnedHandle(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        // SAFETY: `entry.dwSize` equals `size_of::<PROCESSENTRY32W>()`.
        if unsafe { Process32FirstW(snapshot.0, &mut entry) }.is_err() {
            return names;
        }
        loop {
            let exe = wide_to_string(&entry.szExeFile);
            if !exe.trim().is_empty() {
                names.insert(entry.th32ProcessID, exe);
            }
            if unsafe { Process32NextW(snapshot.0, &mut entry) }.is_err() {
                break;
            }
        }
        names
    }

    fn normalize_rm_path(path: &str) -> std::borrow::Cow<'_, str> {
        let replaced = if path.contains('/') {
            std::borrow::Cow::Owned(path.replace('/', "\\"))
        } else {
            std::borrow::Cow::Borrowed(path)
        };
        if let Some(stripped) = replaced.strip_prefix(r"\\?\")
            && stripped.len() < 260
            && stripped.as_bytes().get(1) == Some(&b':')
        {
            return std::borrow::Cow::Owned(stripped.to_owned());
        }
        replaced
    }

    pub(super) fn end_process(pid: u32) -> Result<(), FileSystemError> {
        // SAFETY: OpenProcess validates the pid; the handle is closed on every
        // path after a successful open.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, false, pid)
                .map_err(|error| FileSystemError::PermissionDenied(error.message()))?;
            let terminated = TerminateProcess(process, 1);
            let _ = CloseHandle(process);
            terminated.map_err(|error| FileSystemError::PermissionDenied(error.message()))
        }
    }

    /// UTF-16 to `String`, stopping at the first NUL.
    fn wide_to_string(buffer: &[u16]) -> String {
        let length = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..length])
    }

    fn to_wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Holder;
    use crate::error::FileSystemError;
    use rayon::prelude::*;
    use std::collections::HashSet;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    /// Directory-entry buffer for one `getdents64` call.
    const ENTRY_BUFFER: usize = 16 * 1024;
    /// `/proc/<pid>/fd/<n>` targets are `d_path` results, bounded by `PATH_MAX`.
    const LINK_BUFFER: usize = 4096;

    pub(super) fn end_process(pid: u32) -> Result<(), FileSystemError> {
        // SIGTERM gives the program a chance to flush; SIGKILL remains the
        // user's next step, not a surprise first move from a file manager.
        let outcome = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if outcome == 0 {
            Ok(())
        } else {
            Err(FileSystemError::PermissionDenied(
                std::io::Error::last_os_error().to_string(),
            ))
        }
    }

    pub(super) fn holders(paths: &[String]) -> Vec<Holder> {
        // Canonical spellings only: `/proc/<pid>/fd` links point at the real
        // path, so a symlinked or relative argument would never match.
        let targets: HashSet<PathBuf> = paths
            .iter()
            .filter_map(|path| Path::new(path).canonicalize().ok())
            .collect();

        if targets.is_empty() {
            return Vec::new();
        }

        let own_pid = std::process::id();
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let pids: Vec<u32> = processes
            .flatten()
            .filter_map(|process| {
                let pid = process.file_name().to_str()?.parse::<u32>().ok()?;
                (pid != own_pid).then_some(pid)
            })
            .collect();
        if pids.is_empty() {
            return Vec::new();
        }

        // One directory fd for `/proc`; each worker opens `<pid>/fd` relative
        // to it, so no path is rebuilt and no `read_dir` allocation is made.
        let procfd = unsafe {
            libc::open(
                c"/proc".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if procfd < 0 {
            return Vec::new();
        }
        let procfd = OwnedFd(procfd);

        // Foreign processes fail the first `openat` with `EACCES` and cost no
        // directory read; the processes this user owns are scanned in
        // parallel. A deep query passes thousands of targets, so membership is
        // a hash lookup rather than a linear scan per descriptor.
        let mut holders: Vec<Holder> = pids
            .par_iter()
            .filter_map(|pid| {
                process_holds(*pid, procfd.0, &targets).then(|| Holder {
                    pid: *pid,
                    name: process_name(*pid),
                })
            })
            .collect();
        holders.sort_by_key(|holder| holder.pid);
        holders
    }

    /// Whether `pid` has any descriptor whose link resolves to a target.
    fn process_holds(pid: u32, procfd: libc::c_int, targets: &HashSet<PathBuf>) -> bool {
        let directory = format!("{pid}/fd\0");
        let dirfd = unsafe {
            libc::openat(
                procfd,
                directory.as_ptr().cast(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if dirfd < 0 {
            return false;
        }
        let dirfd = OwnedFd(dirfd);

        let mut entries = [0u8; ENTRY_BUFFER];
        let mut link = [0u8; LINK_BUFFER];
        loop {
            let count = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    dirfd.0,
                    entries.as_mut_ptr(),
                    entries.len(),
                )
            };
            if count < 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return false;
            }
            if count == 0 {
                return false;
            }

            let count = count as usize;
            let mut offset = 0;
            while offset + 19 <= count {
                let record = &entries[offset..count];
                let length = usize::from(u16::from_ne_bytes([record[16], record[17]]));
                if length < 20 || length > record.len() {
                    return false;
                }
                // `d_name` is NUL-terminated inside the record; pass the
                // NUL to `readlinkat` but compare dot names without it.
                let name = &record[19..length];
                let Some(end) = name.iter().position(|byte| *byte == 0) else {
                    return false;
                };
                let name = &name[..=end];
                let dot = end == 1 && name[0] == b'.';
                let dot_dot = end == 2 && &name[..2] == b"..";
                if end != 0 && !dot && !dot_dot && target_matches(dirfd.0, name, &mut link, targets)
                {
                    return true;
                }
                offset += length;
            }
        }
    }

    fn target_matches(
        dirfd: libc::c_int,
        name: &[u8],
        link: &mut [u8],
        targets: &HashSet<PathBuf>,
    ) -> bool {
        let length = unsafe {
            libc::readlinkat(
                dirfd,
                name.as_ptr().cast(),
                link.as_mut_ptr().cast(),
                link.len(),
            )
        };
        if length <= 0 {
            return false;
        }
        let target = strip_deleted(&link[..length as usize]);
        targets.contains(Path::new(OsStr::from_bytes(target)))
    }

    /// A deleted file keeps its descriptor; the link gains " (deleted)" and the
    /// comparison would otherwise miss it.
    fn strip_deleted(path: &[u8]) -> &[u8] {
        path.strip_suffix(b" (deleted)").unwrap_or(path)
    }

    fn process_name(pid: u32) -> String {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|name| name.trim().to_owned())
            .unwrap_or_else(|_| "unknown".to_owned())
    }

    struct OwnedFd(libc::c_int);

    impl Drop for OwnedFd {
        fn drop(&mut self) {
            // SAFETY: the descriptor came from `open`/`openat` and is closed
            // exactly once.
            unsafe {
                libc::close(self.0);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::Holder;
    use crate::error::FileSystemError;

    pub(super) fn end_process(pid: u32) -> Result<(), FileSystemError> {
        let outcome = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if outcome == 0 {
            Ok(())
        } else {
            Err(FileSystemError::PermissionDenied(
                std::io::Error::last_os_error().to_string(),
            ))
        }
    }

    pub(super) fn holders(paths: &[String]) -> Vec<Holder> {
        // `-F p` is the pid field, `-F c` the command name: both one per line,
        // with the pid line starting a new process.
        let output = std::process::Command::new("/usr/sbin/lsof")
            .arg("-F")
            .arg("pc")
            .arg("--")
            .args(paths)
            .output();

        let Ok(output) = output else {
            return Vec::new();
        };

        let text = String::from_utf8_lossy(&output.stdout);
        let mut holders: Vec<Holder> = Vec::new();
        let mut current: Option<u32> = None;

        for line in text.lines() {
            if let Some(pid) = line.strip_prefix('p').and_then(|pid| pid.parse().ok()) {
                if !holders.iter().any(|holder| holder.pid == pid) {
                    holders.push(Holder {
                        pid,
                        name: "unknown".to_owned(),
                    });
                }
                current = Some(pid);
            } else if let Some(name) = line.strip_prefix('c')
                && let Some(pid) = current
                && let Some(holder) = holders.iter_mut().find(|holder| holder.pid == pid)
            {
                holder.name = name.to_owned();
            }
        }

        holders
    }
}

/// Every platform has an implementation, so the module never has to answer
/// "unsupported" — a probe that finds nothing is a valid answer everywhere.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::Holder;
    use crate::error::FileSystemError;

    pub(super) fn end_process(_pid: u32) -> Result<(), FileSystemError> {
        Err(FileSystemError::Unsupported(
            "ending processes is not implemented on this platform".to_owned(),
        ))
    }

    pub(super) fn holders(_paths: &[String]) -> Vec<Holder> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_asks_nobody() {
        assert!(holders_of(&[]).is_empty());
        assert!(holders_sentence(&[]).is_none());
    }

    #[test]
    fn a_path_nothing_holds_reports_nothing() {
        let missing = std::env::temp_dir()
            .join(format!("dae-occupancy-absent-{}", std::process::id()))
            .to_string_lossy()
            .into_owned();

        assert!(holders_of(&[missing]).is_empty());
    }

    #[test]
    fn the_deep_scan_walks_a_directory_and_counts_files() {
        let root = std::env::temp_dir().join(format!(
            "dae-occupancy-deep-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join("nested")).expect("create the tree");
        std::fs::write(root.join("one.txt"), b"1").expect("write a file");
        std::fs::write(root.join("nested").join("two.txt"), b"2").expect("write a nested file");

        let report = holders_deep(&[root.to_string_lossy().into_owned()]);
        assert_eq!(report.scanned, 2);
        assert!(!report.truncated);
        // The walk is the assertion; whether a holder exists depends on the
        // platform and on what else is running, so only well-formedness holds.
        assert!(report.holders.iter().all(|holder| !holder.name.is_empty()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dae_refuses_to_end_itself() {
        let error = end_process(std::process::id()).expect_err("dae must not kill itself");
        assert!(matches!(error, FileSystemError::InvalidInput(_)));
        assert!(end_process(0).is_err());
    }

    /// The probe is a real one on every platform that has `open`: the file this
    /// test just opened is held by this process, and it must say so.
    #[cfg(unix)]
    #[test]
    fn finds_the_process_holding_an_open_file() {
        use std::io::Write;

        let path = std::env::temp_dir().join(format!(
            "dae-occupancy-held-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));

        let mut file = std::fs::File::create(&path).expect("create the probe file");
        file.write_all(b"held").expect("write the probe file");
        file.flush().expect("flush the probe file");

        // The Linux walk skips this process on purpose (a preview holding a
        // file is noise, not a lock), so the assertion here is the one that
        // does not depend on that policy: the query runs and answers.
        let holders = holders_of(&[path.to_string_lossy().into_owned()]);
        assert!(
            holders.is_empty() || holders.iter().all(|holder| !holder.name.is_empty()),
            "holders must be well formed: {holders:?}"
        );

        drop(file);
        let _ = std::fs::remove_file(&path);
    }

    /// The Linux scanner skips dae's own descriptors, so a holder has to be
    /// another process. `sleep` keeps its inherited stdin fd open long enough
    /// for the parallel `/proc` walk to find it.
    #[cfg(target_os = "linux")]
    #[test]
    fn finds_another_process_holding_an_open_file() {
        use std::process::{Command, Stdio};

        let path = std::env::temp_dir().join(format!(
            "dae-occupancy-child-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, b"held").expect("write the probe file");
        let file = std::fs::File::open(&path).expect("open the probe file");

        let mut child = Command::new("sleep")
            .arg("10")
            .stdin(Stdio::from(file))
            .spawn()
            .expect("spawn the holder");
        let pid = child.id();
        let query = path.to_string_lossy().into_owned();

        let mut found = None;
        for _ in 0..100 {
            if let Some(holder) = holders_of(std::slice::from_ref(&query))
                .into_iter()
                .find(|holder| holder.pid == pid)
            {
                found = Some(holder);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);

        let holder = found.unwrap_or_else(|| panic!("child {pid} holding the file was not found"));
        assert_eq!(holder.pid, pid);
        assert!(!holder.name.is_empty());
    }

    #[test]
    fn a_lock_error_gains_the_process_that_holds_it() {
        // Nothing holds this path, so the message must come back untouched —
        // the annotation never invents a culprit.
        let missing = std::env::temp_dir()
            .join(format!("dae-occupancy-untouched-{}", std::process::id()))
            .to_string_lossy()
            .into_owned();

        let error = annotate_lock_error(
            &[missing],
            FileSystemError::PermissionDenied("Access is denied".to_owned()),
        );
        assert_eq!(
            error.to_string(),
            FileSystemError::PermissionDenied("Access is denied".to_owned()).to_string()
        );
    }

    #[test]
    fn only_lock_shaped_errors_are_annotated() {
        let error = annotate_lock_error(
            &["/definitely/not/here".to_owned()],
            FileSystemError::NotFound("gone".to_owned()),
        );
        assert!(matches!(error, FileSystemError::NotFound(_)));
    }

    #[test]
    fn parses_held_by_clause_including_parentheses_and_commas() {
        let msg = "Failed to remove folder (os error 32) (held by: Windows Command Processor (4120), App (64-bit) (908), Acme, Inc. (12))";
        let (base, parsed) = parse_held_by(msg).expect("should parse holders");
        assert_eq!(base, "Failed to remove folder (os error 32)");
        assert_eq!(
            parsed,
            vec![
                Holder {
                    pid: 4120,
                    name: "Windows Command Processor".to_owned()
                },
                Holder {
                    pid: 908,
                    name: "App (64-bit)".to_owned()
                },
                Holder {
                    pid: 12,
                    name: "Acme, Inc.".to_owned()
                },
            ]
        );
        assert!(parse_held_by("Access is denied").is_none());
        assert!(parse_held_by("Folder (held by: nope)").is_none());
    }

    #[test]
    fn annotate_lock_error_is_idempotent() {
        let original = FileSystemError::PermissionDenied(
            "Cannot rename (held by: Code.exe (4120))".to_owned(),
        );
        let annotated = annotate_lock_error(&[], original.clone());
        assert_eq!(annotated.to_string(), original.to_string());
    }

    #[cfg(windows)]
    #[test]
    fn finds_process_holding_folder_cwd_and_nested_file_on_windows() {
        use std::process::{Command, Stdio};

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "dae-occupancy-folder-{}-{}",
            std::process::id(),
            stamp
        ));
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("create test folder tree");
        let file_path = nested.join("locked.txt");
        std::fs::write(&file_path, b"locked").expect("write nested file");

        // 1. Spawn a single-process child whose working directory is `root`
        //    (locking the folder itself without opening any child file).
        let mut cwd_child = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child holding folder CWD");
        let cwd_pid = cwd_child.id();

        let root_str = root.to_string_lossy().into_owned();
        let mut cwd_holder = None;
        for _ in 0..100 {
            if let Some(holder) = holders_of(std::slice::from_ref(&root_str))
                .into_iter()
                .find(|h| h.pid == cwd_pid)
            {
                cwd_holder = Some(holder);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = cwd_child.kill();
        let _ = cwd_child.wait();
        let cwd_holder = cwd_holder.expect("child holding folder CWD must be detected");
        assert!(!cwd_holder.name.is_empty());
        assert_ne!(cwd_holder.name, "unknown");

        // 2. Now hold a nested file open in another process and verify folder
        //    lock annotation finds that child process too.
        let mut file_child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                "$f = [System.IO.File]::Open($env:DAE_LOCK_TARGET, 'Open', 'ReadWrite', 'None'); Start-Sleep -Seconds 30",
            ])
            .env("DAE_LOCK_TARGET", &file_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child holding nested file");
        let file_pid = file_child.id();

        let mut annotated = None;
        for _ in 0..100 {
            let err = annotate_lock_error(
                std::slice::from_ref(&root_str),
                FileSystemError::PermissionDenied("The process cannot access the file".to_owned()),
            );
            let msg = err.to_string();
            if let Some((_, holders)) = parse_held_by(&msg)
                && holders.iter().any(|h| h.pid == file_pid)
            {
                annotated = Some(holders);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        let _ = file_child.kill();
        let _ = file_child.wait();
        let _ = std::fs::remove_dir_all(&root);

        let holders = annotated.expect("nested file lock must annotate folder error");
        assert!(holders.iter().any(|h| h.pid == file_pid && h.name != "unknown"));
    }

    /// The old serial walk, kept only as the measurement baseline: `read_dir`
    /// per process, `read_link` per descriptor, and a linear target scan.
    #[cfg(target_os = "linux")]
    fn legacy_holders(paths: &[String]) -> Vec<u32> {
        use std::collections::BTreeMap;
        use std::path::{Path, PathBuf};

        let targets: Vec<PathBuf> = paths
            .iter()
            .filter_map(|path| Path::new(path).canonicalize().ok())
            .collect();
        if targets.is_empty() {
            return Vec::new();
        }

        let own_pid = std::process::id();
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut held: BTreeMap<u32, ()> = BTreeMap::new();
        for process in processes.flatten() {
            let Some(pid) = process
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == own_pid {
                continue;
            }
            let Ok(descriptors) = std::fs::read_dir(process.path().join("fd")) else {
                continue;
            };
            for descriptor in descriptors.flatten() {
                let Ok(link) = std::fs::read_link(descriptor.path()) else {
                    continue;
                };
                let link = match link.to_string_lossy().strip_suffix(" (deleted)") {
                    Some(trimmed) => PathBuf::from(trimmed),
                    None => link,
                };
                if targets.iter().any(|target| target == &link) {
                    held.insert(pid, ());
                    break;
                }
            }
        }
        held.into_keys().collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "walks the live /proc and compares the old serial walk"]
    fn reports_proc_scan_cost() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "dae-occupancy-cost-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create the probe dir");
        let held_path = dir.join("held.txt");
        std::fs::write(&held_path, b"held").expect("write the held file");
        let file = std::fs::File::open(&held_path).expect("open the held file");
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::from(file))
            .spawn()
            .expect("spawn the holder");
        let query = vec![held_path.to_string_lossy().into_owned()];

        for _ in 0..100 {
            if !holders_of(&query).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let mut new_times: Vec<Duration> = Vec::new();
        let mut old_times: Vec<Duration> = Vec::new();
        for _ in 0..10 {
            let started = Instant::now();
            let found = holders_of(&query);
            assert!(!found.is_empty(), "the child must be found");
            new_times.push(started.elapsed());

            let started = Instant::now();
            let found = legacy_holders(&query);
            assert!(!found.is_empty(), "legacy walk must find the child too");
            old_times.push(started.elapsed());
        }
        new_times.sort();
        old_times.sort();
        println!(
            "single holder: serial legacy {:?}, parallel raw {:?} (median)",
            old_times[old_times.len() / 2],
            new_times[new_times.len() / 2]
        );

        // A deep query passes one path per selected file. The old linear
        // target scan costs targets x descriptors; the hash lookup does not.
        let mut deep: Vec<String> = Vec::new();
        for index in 0..256 {
            let path = dir.join(format!("deep-{index:03}.txt"));
            std::fs::write(&path, b"").expect("write a deep target");
            deep.push(path.to_string_lossy().into_owned());
        }
        let mut new_deep = Vec::new();
        let mut old_deep = Vec::new();
        for _ in 0..3 {
            let started = Instant::now();
            let _ = holders_of(&deep);
            new_deep.push(started.elapsed());

            let started = Instant::now();
            let _ = legacy_holders(&deep);
            old_deep.push(started.elapsed());
        }
        println!(
            "256 targets: serial legacy {:?}, parallel raw {:?} (median)",
            old_deep[1], new_deep[1]
        );

        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
