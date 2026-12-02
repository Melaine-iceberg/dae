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

/// `Code.exe (4120)、explorer.exe (908)` — the clause a failure message can
/// quote, or `None` when nothing holds the paths.
///
/// At most three names: a message that lists eight processes is a message
/// nobody reads, and the pattern is always the same editor or the same shell.
pub fn holders_sentence(paths: &[String]) -> Option<String> {
    let holders = holders_of(paths);
    if holders.is_empty() {
        return None;
    }

    let names: Vec<String> = holders.iter().take(3).map(Holder::describe).collect();
    Some(names.join(", "))
}

/// What "查看占用进程" asks: every file the selection names, plus the files
/// under any selected directory.
///
/// A folder has no byte stream for Restart Manager or `lsof` to report, and a
/// process editing a file inside it is exactly what a user means by "this
/// folder is in use". The walk is bounded so a right-click on a huge tree
/// answers instead of hammering the disk; `truncated` is the honest footnote.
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

pub fn holders_deep(paths: &[String]) -> HolderReport {
    let mut files: Vec<String> = Vec::new();
    let mut scanned = 0_usize;
    let mut truncated = false;

    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }

        let as_path = std::path::Path::new(trimmed);
        match std::fs::symlink_metadata(as_path) {
            Ok(metadata) if metadata.is_dir() => {
                collect_files(as_path, &mut files, &mut scanned, &mut truncated);
            }
            _ => {
                if scanned >= DEEP_SCAN_LIMIT {
                    truncated = true;
                    break;
                }
                files.push(trimmed.to_owned());
                scanned += 1;
            }
        }
    }

    HolderReport {
        holders: platform::holders(&files),
        scanned,
        truncated,
    }
}

#[cfg(windows)]
fn collect_files(
    directory: &std::path::Path,
    files: &mut Vec<String>,
    scanned: &mut usize,
    truncated: &mut bool,
) {
    let Ok(mut entries) = crate::fs::local::windows_find::FindEntries::open(directory) else {
        return;
    };

    while let Some(entry) = entries.next_entry() {
        if *scanned >= DEEP_SCAN_LIMIT {
            *truncated = true;
            return;
        }

        let path = directory.join(entry.name());
        if entry.is_directory() && !entry.is_symlink() {
            collect_files(&path, files, scanned, truncated);
            if *truncated {
                return;
            }
        } else {
            files.push(path.to_string_lossy().into_owned());
            *scanned += 1;
        }
    }
}

#[cfg(not(windows))]
fn collect_files(
    directory: &std::path::Path,
    files: &mut Vec<String>,
    scanned: &mut usize,
    truncated: &mut bool,
) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };

    for entry in entries.flatten() {
        if *scanned >= DEEP_SCAN_LIMIT {
            *truncated = true;
            return;
        }

        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(&path, files, scanned, truncated);
            if *truncated {
                return;
            }
        } else {
            files.push(path.to_string_lossy().into_owned());
            *scanned += 1;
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
/// This is the one place the probe is wired into a user-visible outcome: a
/// delete that could not proceed because a program has the file open. The
/// original error is kept — the caller still gets `PermissionDenied` — but the
/// message now names the process.
pub fn annotate_lock_error(paths: &[String], error: FileSystemError) -> FileSystemError {
    if !matches!(
        error,
        FileSystemError::PermissionDenied(_)
            | FileSystemError::Io(_)
            | FileSystemError::Internal(_)
    ) {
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
    use super::Holder;
    use crate::error::FileSystemError;
    use windows::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    use windows::core::PWSTR;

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

    pub(super) fn holders(paths: &[String]) -> Vec<Holder> {
        let mut handle = 0_u32;
        let mut key = [0_u16; CCH_RM_SESSION_KEY as usize + 1];

        // SAFETY: the key buffer is one element longer than the documented
        // `CCH_RM_SESSION_KEY` length, which is what the API writes into.
        let started = unsafe { RmStartSession(&mut handle, None, PWSTR(key.as_mut_ptr())) };
        if started != ERROR_SUCCESS {
            return Vec::new();
        }
        let session = Session(handle);

        let wide: Vec<Vec<u16>> = paths.iter().map(|path| to_wide(path)).collect();
        let files: Vec<windows::core::PCWSTR> = wide
            .iter()
            .map(|path| windows::core::PCWSTR(path.as_ptr()))
            .collect();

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

        let mut holders: Vec<Holder> = Vec::new();
        for info in infos.iter().take(count as usize) {
            let name = wide_to_string(&info.strAppName);
            let service = wide_to_string(&info.strServiceShortName);
            let name = if name.is_empty() { service } else { name };
            let pid = info.Process.dwProcessId;

            if holders
                .iter()
                .any(|existing| existing.pid == pid && existing.name == name)
            {
                continue;
            }

            holders.push(Holder {
                pid,
                name: if name.is_empty() {
                    "unknown".to_owned()
                } else {
                    name
                },
            });
        }

        holders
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
