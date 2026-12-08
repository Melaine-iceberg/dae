//! Local crash dumps for the Windows shell.
//!
//! A release build has no console and the window disappears with the process,
//! so a bug report without a dump is a poisoned well: logs name the last
//! operation, never the fault. Two seams cover both ways this shell can die:
//!
//! * **A panic.** `logging`'s hook writes a dump before the default handler
//!   prints the payload and `panic = "abort"` ends the process.
//! * **An access violation or other unhandled exception.** Qt hands the
//!   process one last filter call, and [`install`] writes the same dump there
//!   with the exception record attached.
//!
//! Dumps land beside the logs (`…/logs/crashes/`), which is the directory the
//! settings page already opens; they are small normal dumps, not full-memory
//! images, and nothing is uploaded.

use std::path::PathBuf;

/// Where crash dumps are written.
///
/// Under the log directory rather than app data root so the one "open logs"
/// action also reaches them and a bug report bundles both.
pub fn dump_directory() -> PathBuf {
    crate::logging::app_log_directory().join("crashes")
}

/// Arms the unhandled-exception filter. Safe to call more than once; later
/// calls replace the earlier filter with the same handler.
pub fn install() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
        // SAFETY: the handler only reads the exception record it is given and
        // never unwinds; the previous filter (if any) stays chained by
        // returning EXCEPTION_CONTINUE_SEARCH.
        let _ = SetUnhandledExceptionFilter(Some(unhandled_exception));
    }
}

/// Writes `label`-tagged dump of the current process.
///
/// `None` is "could not write one" — a crash path must not fail twice — and
/// the returned path is what the panic hook logs.
pub fn write_dump(label: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        write_current_process(label, None)
    }
    #[cfg(not(windows))]
    {
        let _ = label;
        None
    }
}

#[cfg(windows)]
unsafe extern "system" fn unhandled_exception(
    info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    // The dump is best-effort; the default processing (WER) still gets its
    // chance because the filter keeps searching.
    let _ = write_current_process("crash", Some(info));
    windows::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH
}

#[cfg(windows)]
fn write_current_process(
    label: &str,
    exception: Option<*const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS>,
) -> Option<PathBuf> {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{FALSE, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::{
        MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE, MiniDumpNormal, MiniDumpWithUnloadedModules,
        MiniDumpWriteDump,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    };

    let directory = dump_directory();
    std::fs::create_dir_all(&directory).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let path = directory.join(format!("dae-{label}-{stamp}.dmp"));
    let file = std::fs::File::create(&path).ok()?;

    let mut exception_info = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: unsafe { GetCurrentThreadId() },
        ExceptionPointers: std::ptr::null_mut(),
        ClientPointers: FALSE,
    };
    let exception_param = exception.map(|pointers| {
        exception_info.ExceptionPointers = pointers as *mut _;
        &exception_info as *const MINIDUMP_EXCEPTION_INFORMATION
    });

    // SAFETY: the process and file handles are valid for the call, the file
    // stays open until the write returns, and the optional exception struct
    // outlives it too.
    let written = unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle() as _),
            MINIDUMP_TYPE(MiniDumpNormal.0 | MiniDumpWithUnloadedModules.0),
            exception_param,
            None,
            None,
        )
    };
    drop(file);
    if written.is_ok() {
        Some(path)
    } else {
        let _ = std::fs::remove_file(&path);
        None
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    /// The call is the load-bearing half: a path is returned only when
    /// DbgHelp actually wrote a dump of this process.
    #[test]
    fn a_dump_is_written_for_the_running_process() {
        let path = write_dump("test").expect("a dump file");
        let bytes = std::fs::metadata(&path).expect("dump metadata").len();
        assert!(bytes > 4096, "dump is suspiciously small: {bytes} bytes");
        let _ = std::fs::remove_file(&path);
    }
}
