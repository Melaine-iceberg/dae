//! Running one file operation with administrator rights.
//!
//! A file manager hits `Access Denied` on paths the user legitimately owns but
//! the process does not: `Program Files`, `System32`, another profile's
//! `Documents`. The alternative to "there is nothing I can do" is to hand that
//! one operation to an elevated copy of this binary:
//!
//! 1. The shell writes a **job** — the sources, the destination, the conflict
//!    policy — into `{config}/elevated/`.
//! 2. It launches *itself* with `--elevated-job <path>`, which is a `runas`
//!    launch on Windows, `pkexec` on Linux, and `osascript … with administrator
//!    privileges` on macOS.
//! 3. [`run_from_args`] answers in that child *before* Qt is initialised: it
//!    runs the same execution function the window's own transfers use, writes
//!    a result file — including the journal of what landed, so the parent can
//!    record the undo the child's own stack could never reach — and exits.
//!
//! Nothing else in the app is elevated. The window, the listings, the terminal
//! and the index stay at the user's own token, which is the whole point: an
//! elevated *app* would leave elevated handles and tokens lying around, and one
//! elevated *operation* leaves nothing behind but the bytes it moved.
//!
//! # How the child reports
//!
//! The child cannot reach the parent's event loop, so the two processes meet
//! over a private local channel:
//! - On Windows, a **named pipe**: the elevated child creates it with a DACL
//!   allowing only the current user SID, Administrators and SYSTEM, and the
//!   parent connects to it.
//! - On Linux, a **Unix domain socket**: the parent binds a `0600` socket
//!   inside a `0700` directory (`$XDG_RUNTIME_DIR/dae-elevated` or a private
//!   `/tmp` fallback), passes its path via `--elevated-pipe`, and both sides
//!   verify `SO_PEERCRED` (parent requires root, child requires `PKEXEC_UID`).
//!
//! Progress flows up as `\n`-delimited JSON while `pause`/`resume`/`cancel`
//! flow down. Nothing polls the disk, and no `.progress.json`/`.cancel`/
//! `.pause` files are written unless the socket/pipe channel is unavailable.
//! The final result is still a file next to the job: it is the one thing that
//! survives either process dying, and a missing result means the child never
//! got that far.
//!
//! macOS keeps the file channel: `osascript` hands over no extra handle.

use super::progress::{
    FileOperationKind, FileOperationPhase, FileOperationProgressReporterTrait,
    emit_file_operation_progress, emit_preparing,
};
use super::transfer::{self, TransferSource};
use super::transfer_control::{ControlRegistration, TransferControl};
use super::types::{TransferItem, TransferPair};
use super::vfs;
use crate::error::FileSystemError;
use crate::host::Host;
use crate::types::{DirectoryView, path_to_string};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The flag the elevated child is launched with.
pub const JOB_FLAG: &str = "--elevated-job";

/// One operation, exactly as the shell asked for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevatedJob {
    /// `"copy"`, `"move"`, `"delete"`, `"list"` or `"install_fonts"`.
    pub kind: String,
    pub sources: Vec<TransferItem>,
    /// The target directory for a copy or a move; `None` for a delete or list.
    pub destination: Option<String>,
    /// Bytes per second the child should obey, inherited from the shell's
    /// process-wide limit. Without it the child would chunk (and therefore
    /// answer pause/cancel per entry) only when it happened to have a limit of
    /// its own — which a separate process never does.
    #[serde(default)]
    pub rate_limit: Option<u64>,
    /// The parent's local-copy metadata policy. The elevated process has its
    /// own config directory, so it cannot reliably re-read the user's setting.
    #[serde(default = "default_preserve_metadata")]
    pub preserve_metadata: bool,
}

fn default_preserve_metadata() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobResult {
    ok: bool,
    /// The child was cancelled through the flag file, not broken: the shell
    /// renders a neutral "cancelled" row instead of an error.
    #[serde(default)]
    cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The one-shot directory snapshot a `"list"` job answers with. A transfer
    /// job leaves it `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    view: Option<DirectoryView>,
    /// The entries a transfer landed, kept even on partial failure: the
    /// parent records its undo from these, since the child's own undo stack
    /// dies with it.
    #[serde(default)]
    journal: Vec<TransferPair>,
    #[serde(default = "default_preserve_metadata")]
    preserve_metadata: bool,
}

/// What the child reports back: the operation's outcome, the listing a
/// `"list"` job produced, and the transfer journal. The outcome is carried
/// separately from the journal so a half-finished batch still hands over the
/// entries that did land.
pub struct JobReport {
    pub outcome: Result<(), FileSystemError>,
    pub view: Option<DirectoryView>,
    pub journal: Vec<TransferPair>,
    pub preserve_metadata: bool,
}

/// Runs the transfer in the elevated child, reporting progress and answering
/// pause/cancel while it runs.
///
/// Blocking, like every transfer: the caller runs it on a worker thread. The
/// child cannot reach this process's event loop, so progress crosses as a file
/// the child writes and this one polls, and control crosses as flag files in
/// the other direction — see [`poll_child`].
pub fn run(
    job: ElevatedJob,
    host: &dyn Host,
    operation_id: &str,
) -> Result<JobReport, FileSystemError> {
    let kind = match job.kind.as_str() {
        "move" => FileOperationKind::Move,
        "delete" => FileOperationKind::Delete,
        _ => FileOperationKind::Copy,
    };
    let (job_path, result_path) = write_job(&job)?;
    emit_preparing(host, operation_id, kind);

    // The shell's pause/cancel buttons address this control by operation id,
    // exactly as for an in-process transfer. The registration is dropped when
    // this function returns, so a late button press cannot reach a dead job.
    let (_registration, control) = ControlRegistration::new(operation_id);

    let pipe_setup = pipe::prepare();
    let progress_path = job_path.with_extension("progress.json");
    let report = launch(&job_path, pipe_setup.as_ref().map(pipe::ParentSetup::arg)).and_then(
        |mut waiter| {
            let channel = pipe_setup
                .as_ref()
                .and_then(|setup| setup.accept_or_connect(Some(&mut waiter), &progress_path));
            poll_child(
                waiter,
                &job_path,
                &control,
                host,
                operation_id,
                kind,
                channel,
            )?;
            read_result(&result_path)
        },
    );
    drop(pipe_setup);

    cleanup(&job_path, &result_path);
    let report = report?;
    if report.view.is_some() {
        return Err(FileSystemError::InvalidInput(
            "The elevated listing returned a directory view to a transfer".to_owned(),
        ));
    }
    Ok(report)
}

/// Reads one local directory with the elevated child's token.
///
/// This is the read-only counterpart of [`run`]: the window and every other
/// listing stay at the user's own token, and only this snapshot is produced by
/// the elevated process. It exists for the permission-denied empty state, where
/// "retry as administrator" is the only action that can answer.
pub fn run_list(path: &Path) -> Result<DirectoryView, FileSystemError> {
    let job = ElevatedJob {
        kind: "list".to_owned(),
        sources: vec![TransferItem {
            path: path.to_string_lossy().into_owned(),
            on_conflict: Default::default(),
        }],
        destination: None,
        rate_limit: None,
        preserve_metadata: true,
    };

    match run_job(job)?.view {
        Some(view) => Ok(view),
        None => Err(FileSystemError::Internal(
            "The elevated listing did not report a view".to_owned(),
        )),
    }
}

/// Installs font files into the system-wide font directory using an elevated
/// child process so the user gets one UAC prompt for the entire selection.
#[cfg(windows)]
pub fn run_install_fonts(paths: Vec<String>) -> Result<(), FileSystemError> {
    let sources = paths
        .into_iter()
        .map(|path| TransferItem {
            path,
            on_conflict: Default::default(),
        })
        .collect();
    let job = ElevatedJob {
        kind: "install_fonts".to_owned(),
        sources,
        destination: None,
        rate_limit: None,
        preserve_metadata: true,
    };
    run_job(job)?.outcome
}

/// The blocking, progress-free path, kept for [`run_list`]: a one-shot
/// listing has nothing to pause and finishes in a blink.
fn run_job(job: ElevatedJob) -> Result<JobReport, FileSystemError> {
    let (job_path, result_path) = write_job(&job)?;
    let outcome = launch(&job_path, None).and_then(|waiter| {
        wait_blocking(waiter)?;
        read_result(&result_path)
    });
    cleanup(&job_path, &result_path);
    outcome
}

fn write_job(job: &ElevatedJob) -> Result<(PathBuf, PathBuf), FileSystemError> {
    let directory = job_directory()?;
    fs::create_dir_all(&directory)?;

    let id = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0)
    );
    let job_path = directory.join(format!("{id}.json"));
    let result_path = directory.join(format!("{id}.result.json"));

    let contents = serde_json::to_vec_pretty(job)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    fs::write(&job_path, contents)?;
    Ok((job_path, result_path))
}

/// The job names paths the user selected; none of the files either process
/// produced has a reason to stay on disk.
fn cleanup(job_path: &Path, result_path: &Path) {
    let _ = fs::remove_file(job_path);
    let _ = fs::remove_file(result_path);
    let _ = fs::remove_file(job_path.with_extension("progress.json"));
    let _ = fs::remove_file(job_path.with_extension("cancel"));
    let _ = fs::remove_file(job_path.with_extension("pause"));
}

/// Where jobs and results live. Private to this user, which is also the check
/// [`run_from_args`] makes before it trusts a job it was handed.
pub fn job_directory() -> Result<PathBuf, FileSystemError> {
    Ok(crate::paths::config_dir()?.join("elevated"))
}

/// Answers `Some(exit_code)` when this process was started *as* an elevated
/// child, and `None` for every ordinary launch.
///
/// Called from `main` before Qt exists: an elevated child never creates a
/// window, never takes the single-instance lock, and never loads QML.
pub fn run_from_args() -> Option<i32> {
    let mut arguments = std::env::args().skip(1);
    let mut job_path: Option<PathBuf> = None;
    let mut pipe_name: Option<String> = None;

    while let Some(argument) = arguments.next() {
        if argument == JOB_FLAG {
            job_path = arguments.next().map(PathBuf::from);
            continue;
        }
        if let Some(rest) = argument.strip_prefix(&format!("{JOB_FLAG}=")) {
            job_path = Some(PathBuf::from(rest));
            continue;
        }
        if argument == pipe::ARG {
            pipe_name = arguments.next();
            continue;
        }
        if let Some(rest) = argument.strip_prefix(&format!("{}=", pipe::ARG)) {
            pipe_name = Some(rest.to_owned());
            continue;
        }
    }

    let job_path = job_path?;

    // The parent may have given up (or be an older shell); a pipe that cannot
    // be created falls back to the file reporter instead of failing the job.
    let channel = pipe_name
        .as_deref()
        .and_then(pipe::serve)
        .map(std::sync::Arc::new);

    let result_path = job_path.with_extension("result.json");
    let report = execute_job_file(&job_path, channel).unwrap_or_else(|error| JobReport {
        outcome: Err(error),
        view: None,
        journal: Vec::new(),
        preserve_metadata: true,
    });

    let payload = JobResult {
        ok: report.outcome.is_ok(),
        cancelled: matches!(report.outcome, Err(FileSystemError::Cancelled(_))),
        error: report.outcome.err().map(|error| error.to_string()),
        view: report.view,
        journal: report.journal,
        preserve_metadata: report.preserve_metadata,
    };

    if let Ok(contents) = serde_json::to_vec_pretty(&payload) {
        let _ = fs::write(&result_path, contents);
    }

    Some(if payload.ok { 0 } else { 1 })
}

fn execute_job_file(
    path: &Path,
    channel: Option<std::sync::Arc<pipe::Server>>,
) -> Result<JobReport, FileSystemError> {
    // An elevated process must not be talked into running an arbitrary job
    // file: only the directory this user's own shell writes to is accepted.
    if !is_own_job(path) {
        return Err(FileSystemError::InvalidInput(format!(
            "Refusing a job outside the dae directory: {}",
            path.display()
        )));
    }

    let contents = fs::read(path)?;
    let job: ElevatedJob = serde_json::from_slice(&contents)
        .map_err(|error| FileSystemError::InvalidInput(error.to_string()))?;

    if job.kind == "list" {
        let source = job.sources.first().ok_or_else(|| {
            FileSystemError::InvalidInput("The elevated listing has no path".to_owned())
        })?;
        return Ok(
            match super::local::read_directory_sync(PathBuf::from(&source.path)) {
                Ok(view) => JobReport {
                    outcome: Ok(()),
                    view: Some(view),
                    journal: Vec::new(),
                    preserve_metadata: true,
                },
                Err(error) => JobReport {
                    outcome: Err(error),
                    view: None,
                    journal: Vec::new(),
                    preserve_metadata: true,
                },
            },
        );
    }

    #[cfg(windows)]
    if job.kind == "install_fonts" {
        let paths: Vec<String> = job.sources.into_iter().map(|item| item.path).collect();
        return Ok(JobReport {
            outcome: super::context_actions::install_fonts_system_elevated(&paths),
            view: None,
            journal: Vec::new(),
            preserve_metadata: true,
        });
    }

    let (outcome, journal) = execute(&job, path, channel);
    Ok(JobReport {
        outcome,
        view: None,
        journal,
        preserve_metadata: job.preserve_metadata,
    })
}

/// True when `path` sits directly inside one of the user's own job directories.
fn is_own_job(path: &Path) -> bool {
    let directories = allowed_job_directories();
    if !is_job_in_directories(path, &directories) {
        return false;
    }

    #[cfg(target_os = "linux")]
    if !is_trusted_pkexec_owner(path) {
        return false;
    }

    true
}

fn is_job_in_directories(path: &Path, directories: &[PathBuf]) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent) = parent.canonicalize() else {
        return false;
    };
    directories
        .iter()
        .any(|directory| directory.canonicalize().is_ok_and(|dir| dir == parent))
}

fn allowed_job_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if let Ok(directory) = job_directory() {
        directories.push(directory);
    }

    // `pkexec` runs the child as root with a sanitized environment (`HOME=/root`,
    // `XDG_CONFIG_HOME` removed), while the parent wrote the job into the
    // invoking user's config directory. Resolve that user's directory from
    // `PKEXEC_UID` so the elevated child still recognizes its own job file.
    #[cfg(target_os = "linux")]
    if unsafe { libc::geteuid() } == 0
        && let Some(uid) = pkexec_uid()
        && let Some(home) = passwd_home_dir(uid)
        && let Some(config_root) = crate::paths::resolve_config_root(None, Some(home.as_os_str()))
    {
        let directory = config_root
            .join(crate::paths::APP_IDENTIFIER)
            .join("elevated");
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }

    directories
}

#[cfg(target_os = "linux")]
fn pkexec_uid() -> Option<u32> {
    std::env::var("PKEXEC_UID").ok()?.parse::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn is_trusted_pkexec_owner(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    if unsafe { libc::geteuid() } != 0 {
        return true;
    }
    let Some(uid) = pkexec_uid() else {
        return true;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent_meta) = fs::symlink_metadata(parent) else {
        return false;
    };
    let owner_ok = |meta: &fs::Metadata| meta.uid() == uid || meta.uid() == 0;
    if !owner_ok(&parent_meta) || (parent_meta.mode() & 0o002) != 0 {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(file_meta) => owner_ok(&file_meta),
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn passwd_home_dir(uid: u32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsString};
    use std::os::unix::ffi::OsStringExt;

    let mut buffer = vec![0u8; 4096];
    loop {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `pwd`, `buffer` and `result` are valid out-parameters for
        // `getpwuid_r`, and `buffer.len()` matches the allocated slice.
        let status = unsafe {
            libc::getpwuid_r(
                uid as libc::uid_t,
                pwd.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };
        if status == libc::ERANGE && buffer.len() < 65_536 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 || result.is_null() {
            return None;
        }
        // SAFETY: `result` is non-null and points to the initialized `pwd`,
        // whose `pw_dir` points into `buffer`.
        let dir = unsafe {
            let dir_ptr = (*result).pw_dir;
            if dir_ptr.is_null() {
                return None;
            }
            CStr::from_ptr(dir_ptr).to_bytes().to_vec()
        };
        if dir.is_empty() {
            return None;
        }
        return Some(PathBuf::from(OsString::from_vec(dir)));
    }
}

/// The transfer itself — the same execution function the window's transfers
/// run, so the journal it returns is the same record the parent would have
/// written itself. Progress goes to a file the parent polls, and a watcher
/// thread turns the parent's flag files into the same pause/cancel calls an
/// in-process transfer answers.
fn execute(
    job: &ElevatedJob,
    job_path: &Path,
    channel: Option<std::sync::Arc<pipe::Server>>,
) -> (Result<(), FileSystemError>, Vec<TransferPair>) {
    if job.sources.is_empty() {
        return (
            Err(FileSystemError::InvalidInput(
                "The elevated job carries no sources".to_owned(),
            )),
            Vec::new(),
        );
    }

    let control = Arc::new(TransferControl::new(job.rate_limit));
    let done = Arc::new(AtomicBool::new(false));
    #[cfg(any(windows, target_os = "linux"))]
    let (watcher, progress) = {
        let watcher = match channel.as_ref() {
            Some(server) => spawn_pipe_reader(Arc::clone(server), &control, &done),
            None => spawn_flag_watcher(job_path, &control, &done),
        };
        let progress = FileProgressReporter::new(
            match channel {
                Some(server) => ProgressSink::Pipe(server),
                None => ProgressSink::File(job_path.with_extension("progress.json")),
            },
            Arc::clone(&control),
        );
        (watcher, progress)
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let (watcher, progress) = {
        let _ = &channel;
        (
            spawn_flag_watcher(job_path, &control, &done),
            FileProgressReporter::new(
                ProgressSink::File(job_path.with_extension("progress.json")),
                Arc::clone(&control),
            ),
        )
    };

    let run = || match job.kind.as_str() {
        "delete" => {
            let result = job
                .sources
                .iter()
                .map(|item| {
                    Ok(TransferSource {
                        path: item.path.clone(),
                        backend: vfs::resolve(&item.path)?,
                        on_conflict: item.on_conflict,
                    })
                })
                .collect::<Result<Vec<_>, FileSystemError>>()
                .and_then(|sources| transfer::delete_entries(sources, &progress));
            (result, Vec::new())
        }
        "copy" | "move" => {
            let Some(destination) = job.destination.clone() else {
                return (
                    Err(FileSystemError::InvalidInput(
                        "The elevated job has no destination".to_owned(),
                    )),
                    Vec::new(),
                );
            };
            if job.kind == "move" {
                super::service::execute_move_with_metadata(
                    job.sources.clone(),
                    &destination,
                    &progress,
                    job.preserve_metadata,
                )
            } else {
                super::service::execute_copy_with_metadata(
                    job.sources.clone(),
                    &destination,
                    &progress,
                    job.preserve_metadata,
                )
            }
        }
        other => (
            Err(FileSystemError::InvalidInput(format!(
                "Unknown elevated job kind: {other}"
            ))),
            Vec::new(),
        ),
    };
    let probe: Vec<String> = job
        .sources
        .iter()
        .map(|item| item.path.clone())
        .chain(job.destination.clone())
        .collect();
    let (result, journal) = run();
    let result = result.map_err(|error| super::occupancy::annotate_lock_error(&probe, error));

    done.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    // Only a completed transfer forces its final reading past the throttle;
    // a cancelled or failed one keeps the last tick, where it actually stopped
    // (the engine itself only calls `finish` on its success path).
    if result.is_ok() {
        progress.finish();
    }
    (result, journal)
}

/// Turns the parent's pipe/socket commands into the same pause/cancel calls the
/// in-process transfer answers. Non-blocking peeks/reads keep the wait off the
/// disk and let the loop see `done`, which a blocking read could not.
#[cfg(any(windows, target_os = "linux"))]
fn spawn_pipe_reader(
    server: Arc<pipe::Server>,
    control: &Arc<TransferControl>,
    done: &Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    let control = Arc::clone(control);
    let done = Arc::clone(done);
    std::thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            for command in server.take_commands() {
                match command.as_str() {
                    "cancel" => control.cancel(),
                    "pause" => control.pause(),
                    "resume" => control.resume(),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    })
}

/// The fallback channel: pause/cancel flag files in the job directory.
fn spawn_flag_watcher(
    job_path: &Path,
    control: &Arc<TransferControl>,
    done: &Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    let cancel_path = job_path.with_extension("cancel");
    let pause_path = job_path.with_extension("pause");
    let control = Arc::clone(control);
    let done = Arc::clone(done);
    std::thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            if cancel_path.exists() {
                control.cancel();
            }
            if pause_path.exists() {
                control.pause();
            } else {
                control.resume();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    })
}

/// The progress file the parent polls: the same fields the UI event carries.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressFile {
    completed: u64,
    total: u64,
    current_path: Option<String>,
}

/// A reporter with no event loop to reach: it writes the progress file,
/// throttled like the in-process reporter so a 35,000-entry copy does not
/// become 35,000 file writes.
struct FileProgressReporter {
    sink: ProgressSink,
    state: Mutex<ProgressState>,
    control: Arc<TransferControl>,
}

/// Where the child publishes progress: the IPC channel when available, or a
/// file fallback.
enum ProgressSink {
    File(PathBuf),
    #[cfg(any(windows, target_os = "linux"))]
    Pipe(Arc<pipe::Server>),
}

struct ProgressState {
    completed: u64,
    total: u64,
    current_path: Option<String>,
    last_write: Option<Instant>,
}

impl FileProgressReporter {
    fn new(sink: ProgressSink, control: Arc<TransferControl>) -> Self {
        Self {
            sink,
            state: Mutex::new(ProgressState {
                completed: 0,
                total: 0,
                current_path: None,
                last_write: None,
            }),
            control,
        }
    }

    fn write(&self, force: bool) {
        let mut state = self.state.lock().expect("progress reporter lock poisoned");
        if !force
            && state
                .last_write
                .is_some_and(|last| last.elapsed() < Duration::from_millis(150))
        {
            return;
        }
        state.last_write = Some(Instant::now());
        let payload = ProgressFile {
            completed: state.completed.min(state.total),
            total: state.total,
            current_path: state.current_path.clone(),
        };
        match &self.sink {
            ProgressSink::File(path) => {
                if let Ok(bytes) = serde_json::to_vec(&payload) {
                    let _ = fs::write(path, bytes);
                }
            }
            #[cfg(any(windows, target_os = "linux"))]
            ProgressSink::Pipe(server) => server.write_progress(&payload),
        }
    }
}

impl FileOperationProgressReporterTrait for FileProgressReporter {
    fn start(&self, total: u64) {
        self.state
            .lock()
            .expect("progress reporter lock poisoned")
            .total = total;
        self.write(true);
    }

    fn begin_entry(&self, path: &Path) {
        let is_first = {
            let mut state = self.state.lock().expect("progress reporter lock poisoned");
            state.current_path = Some(path_to_string(path));
            state.completed == 0
        };
        self.write(is_first);
    }

    fn advance_by(&self, units: u64, path: &Path) {
        let is_done = {
            let mut state = self.state.lock().expect("progress reporter lock poisoned");
            state.completed = state.completed.saturating_add(units);
            state.current_path = Some(path_to_string(path));
            state.completed >= state.total
        };
        self.write(is_done);
    }

    fn finish(&self) {
        {
            let mut state = self.state.lock().expect("progress reporter lock poisoned");
            state.completed = state.total;
        }
        self.write(true);
    }

    fn control(&self) -> Option<&TransferControl> {
        Some(&self.control)
    }
}

fn read_result(path: &Path) -> Result<JobReport, FileSystemError> {
    let contents = fs::read(path).map_err(|error| {
        // The child exited without writing a result: either the user dismissed
        // the elevation prompt or the child died before it could report.
        FileSystemError::Internal(format!(
            "The elevated operation did not report back: {error}"
        ))
    })?;

    let result: JobResult = serde_json::from_slice(&contents)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;

    let outcome = if result.ok {
        Ok(())
    } else if result.cancelled {
        Err(FileSystemError::Cancelled(result.error.unwrap_or_else(
            || "The elevated operation was cancelled".to_owned(),
        )))
    } else {
        Err(FileSystemError::Internal(result.error.unwrap_or_else(
            || "The elevated operation failed".to_owned(),
        )))
    };
    Ok(JobReport {
        outcome,
        view: result.view,
        journal: result.journal,
        preserve_metadata: result.preserve_metadata,
    })
}

/// The launched child, waited on without blocking the poll loop. On Windows
/// this is the process `ShellExecuteExW` hands back; elsewhere it is the
/// launcher (`pkexec`, `osascript`), which exits when the child does.
enum Waiter {
    #[cfg(windows)]
    Windows(windows::Win32::Foundation::HANDLE),
    #[cfg(not(windows))]
    Unix(std::process::Child),
}

impl Waiter {
    fn try_wait(&mut self) -> Result<bool, FileSystemError> {
        match self {
            #[cfg(windows)]
            Self::Windows(handle) => {
                use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
                use windows::Win32::System::Threading::WaitForSingleObject;
                // SAFETY: the handle came from `ShellExecuteExW` and stays
                // open until `finish` closes it.
                let status = unsafe { WaitForSingleObject(*handle, 0) };
                if status == WAIT_OBJECT_0 {
                    Ok(true)
                } else if status == WAIT_TIMEOUT {
                    Ok(false)
                } else {
                    Err(FileSystemError::Internal(
                        "Waiting on the elevated child failed".to_owned(),
                    ))
                }
            }
            #[cfg(not(windows))]
            Self::Unix(child) => child
                .try_wait()
                .map(|status| status.is_some())
                .map_err(|error| FileSystemError::Internal(error.to_string())),
        }
    }

    /// The child has exited: release the handle, or collect the exit status
    /// the result file could not explain (a dismissed prompt, a dead binary).
    fn finish(self) -> Result<(), FileSystemError> {
        match self {
            #[cfg(windows)]
            Self::Windows(handle) => {
                use windows::Win32::Foundation::CloseHandle;
                // SAFETY: the handle came from `ShellExecuteExW` and is
                // closed exactly once, here.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                Ok(())
            }
            #[cfg(not(windows))]
            Self::Unix(mut child) => {
                let status = child
                    .wait()
                    .map_err(|error| FileSystemError::Internal(error.to_string()))?;
                #[cfg(target_os = "linux")]
                if let Some(error) = pkexec_exit_error(status.code()) {
                    return Err(error);
                }
                let result = status_to_result(status);
                #[cfg(target_os = "macos")]
                let result = result.map_err(|error| match error {
                    FileSystemError::Internal(message) if message.contains("(-128)") => {
                        FileSystemError::PermissionDenied(
                            "The elevation prompt was dismissed".to_owned(),
                        )
                    }
                    other => other,
                });
                result
            }
        }
    }
}

/// Carries progress back and control across until the child exits: the child
/// writes a progress file and watches flag files; this loop reads one and
/// writes the other. 100 ms is under the child reporter's own throttle, so no
/// boundary tick is lost, and over a UI frame, so the row stays calm.
fn poll_child(
    mut waiter: Waiter,
    job_path: &Path,
    control: &TransferControl,
    host: &dyn Host,
    operation_id: &str,
    kind: FileOperationKind,
    channel: Option<pipe::Client>,
) -> Result<(), FileSystemError> {
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(mut channel) = channel {
        return poll_child_pipe(waiter, &mut channel, control, host, operation_id, kind);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = channel;

    let progress_path = job_path.with_extension("progress.json");
    let cancel_path = job_path.with_extension("cancel");
    let pause_path = job_path.with_extension("pause");
    let mut cancel_written = false;
    let mut last: Option<(u64, Option<String>)> = None;

    loop {
        if control.is_cancelled() && !cancel_written {
            let _ = fs::write(&cancel_path, b"1");
            cancel_written = true;
        }
        if control.is_paused() {
            if !pause_path.exists() {
                let _ = fs::write(&pause_path, b"1");
            }
        } else {
            let _ = fs::remove_file(&pause_path);
        }

        if let Ok(bytes) = fs::read(&progress_path)
            && let Ok(progress) = serde_json::from_slice::<ProgressFile>(&bytes)
        {
            let tick = (progress.completed, progress.current_path.clone());
            if last.as_ref() != Some(&tick) {
                emit_file_operation_progress(
                    host,
                    operation_id,
                    kind,
                    FileOperationPhase::Running,
                    progress.completed,
                    Some(progress.total),
                    progress.current_path,
                );
                last = Some(tick);
            }
        }

        if waiter.try_wait()? {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    waiter.finish()
}

/// The pipe/socket half of [`poll_child`]: progress arrives as JSON lines,
/// control leaves as command lines. Only the channel is polled — no file is
/// read or written while the transfer runs.
#[cfg(any(windows, target_os = "linux"))]
fn poll_child_pipe(
    mut waiter: Waiter,
    channel: &mut pipe::Client,
    control: &TransferControl,
    host: &dyn Host,
    operation_id: &str,
    kind: FileOperationKind,
) -> Result<(), FileSystemError> {
    let mut cancel_written = false;
    let mut paused = false;
    let mut last: Option<(u64, Option<String>)> = None;

    let drain_progress = |channel: &mut pipe::Client, last: &mut Option<(u64, Option<String>)>| {
        for progress in channel.take_progress() {
            let tick = (progress.completed, progress.current_path.clone());
            if last.as_ref() != Some(&tick) {
                emit_file_operation_progress(
                    host,
                    operation_id,
                    kind,
                    FileOperationPhase::Running,
                    progress.completed,
                    Some(progress.total),
                    progress.current_path,
                );
                *last = Some(tick);
            }
        }
    };

    loop {
        drain_progress(channel, &mut last);

        if control.is_cancelled() && !cancel_written {
            channel.send("cancel");
            cancel_written = true;
        }
        let now_paused = control.is_paused();
        if now_paused != paused {
            channel.send(if now_paused { "pause" } else { "resume" });
            paused = now_paused;
        }

        if waiter.try_wait()? {
            drain_progress(channel, &mut last);
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    waiter.finish()
}

fn wait_blocking(mut waiter: Waiter) -> Result<(), FileSystemError> {
    while !waiter.try_wait()? {
        std::thread::sleep(Duration::from_millis(100));
    }
    waiter.finish()
}

/// Quotes one argument for `ShellExecuteExW`'s parameter string the way
/// `CommandLineToArgvW` parses it: backslashes are doubled only before a
/// quote, and a trailing backslash must be doubled so it cannot escape the
/// closing quote.
#[cfg(windows)]
fn quote_argument(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for character in value.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(character);
                backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(windows)]
fn launch(job_path: &Path, pipe_name: Option<&str>) -> Result<Waiter, FileSystemError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::PCWSTR;

    let executable =
        std::env::current_exe().map_err(|error| FileSystemError::Internal(error.to_string()))?;

    let mut file: Vec<u16> = executable.as_os_str().encode_wide().collect();
    file.push(0);

    let mut parameters = format!(
        "{JOB_FLAG} {}",
        quote_argument(job_path.to_string_lossy().as_ref())
    );
    if let Some(pipe_name) = pipe_name {
        parameters.push_str(&format!(" {} {}", pipe::ARG, quote_argument(pipe_name)));
    }
    let mut parameters: Vec<u16> = parameters.encode_utf16().collect();
    parameters.push(0);

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: windows::core::w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        // The child never creates a window; the UAC prompt comes from the
        // `runas` verb itself, not from this show state.
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    // SAFETY: `info` is fully initialised, and both string buffers outlive the
    // call; `ShellExecuteExW` copies what it needs before returning.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        // SAFETY: reading the last error of this thread cannot fail.
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            return Err(FileSystemError::PermissionDenied(
                "The elevation prompt was dismissed".to_owned(),
            ));
        }
        return Err(FileSystemError::Internal(error.to_string()));
    }

    if info.hProcess.is_invalid() {
        return Err(FileSystemError::Internal(
            "The elevation launch returned no process handle".to_owned(),
        ));
    }
    Ok(Waiter::Windows(info.hProcess))
}

#[cfg(target_os = "linux")]
fn launch(job_path: &Path, pipe_name: Option<&str>) -> Result<Waiter, FileSystemError> {
    let executable =
        std::env::current_exe().map_err(|error| FileSystemError::Internal(error.to_string()))?;

    // `pkexec` is the polkit CLI every desktop ships; without it there is no
    // supported way to raise one process's rights from inside a session.
    let mut command = std::process::Command::new("pkexec");
    command.arg(&executable).arg(JOB_FLAG).arg(job_path);
    if let Some(socket_path) = pipe_name {
        command.arg(pipe::ARG).arg(socket_path);
    }
    let child = command.spawn().map_err(|error| {
        FileSystemError::Unsupported(format!(
            "Elevation needs polkit's pkexec, which could not be started: {error}"
        ))
    })?;

    Ok(Waiter::Unix(child))
}

#[cfg(target_os = "macos")]
fn launch(job_path: &Path, _pipe_name: Option<&str>) -> Result<Waiter, FileSystemError> {
    let executable =
        std::env::current_exe().map_err(|error| FileSystemError::Internal(error.to_string()))?;

    // `quoted form of` is AppleScript's shell quoting; building the command by
    // hand would let a path with a quote break out of it.
    let script = format!(
        "do shell script (quoted form of \"{}\") & \" {JOB_FLAG} \" & (quoted form of \"{}\") with administrator privileges",
        executable.display(),
        job_path.display()
    );

    let child = std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .spawn()
        .map_err(|error| FileSystemError::Unsupported(error.to_string()))?;

    Ok(Waiter::Unix(child))
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn pkexec_exit_error(code: Option<i32>) -> Option<FileSystemError> {
    match code {
        // pkexec(1): 126 = dialog dismissed or authorization refused;
        // 127 = authentication error / no authentication agent.
        Some(126) => Some(FileSystemError::PermissionDenied(
            "The elevation prompt was dismissed".to_owned(),
        )),
        Some(127) => Some(FileSystemError::PermissionDenied(
            "Elevation failed or no polkit authentication agent is available".to_owned(),
        )),
        _ => None,
    }
}

#[cfg(not(windows))]
fn status_to_result(status: std::process::ExitStatus) -> Result<(), FileSystemError> {
    if status.success() {
        return Ok(());
    }

    // The child writes its own error into the result file; this covers the
    // cases where it never got that far (a dismissed prompt, a missing binary).
    Err(FileSystemError::Internal(format!(
        "The elevated process exited with {status}"
    )))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn launch(_job_path: &Path, _pipe_name: Option<&str>) -> Result<Waiter, FileSystemError> {
    Err(FileSystemError::Unsupported(
        "Elevation is not implemented on this platform".to_owned(),
    ))
}

/// The Windows progress/control channel between the two tokens.
///
/// The child is elevated and the parent is not, so the pipe is created by the
/// child with a DACL naming the *user* SID (present in both tokens),
/// Administrators and SYSTEM. The parent is therefore a client of the elevated
/// process, which is the only ordering that still works when the prompt is
/// dismissed: no pipe exists, and the launch error is the whole story.
mod pipe {
    /// The flag that carries the pipe name into the elevated child.
    pub(super) const ARG: &str = "--elevated-pipe";

    #[cfg(windows)]
    use super::{ProgressFile, Waiter};
    #[cfg(windows)]
    use std::sync::Mutex;
    #[cfg(windows)]
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree,
    };
    #[cfg(windows)]
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    };
    #[cfg(windows)]
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    #[cfg(windows)]
    use windows::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    #[cfg(windows)]
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    #[cfg(windows)]
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe,
    };
    #[cfg(windows)]
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    #[cfg(windows)]
    use windows::core::{PCWSTR, PWSTR};

    /// A private name; the parent passes it on the elevated child's command
    /// line and the child is the one that listens.
    ///
    /// The suffix is random rather than derived from the pid and clock: a
    /// same-user process that guesses the name could create the pipe first and
    /// pose as the elevated server.
    #[cfg(windows)]
    pub(super) fn unique_name() -> Option<String> {
        #[cfg(windows)]
        {
            use std::fmt::Write as _;

            let mut token = [0u8; 16];
            // SAFETY: `token` is a valid writable buffer and the system-
            // preferred RNG needs no algorithm handle.
            let status =
                unsafe { BCryptGenRandom(None, &mut token, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
            if status.is_err() {
                return None;
            }
            let mut suffix = String::with_capacity(token.len() * 2);
            for byte in token {
                let _ = write!(suffix, "{byte:02x}");
            }
            Some(format!(
                r"\\.\pipe\dae-elevated-{}-{suffix}",
                std::process::id()
            ))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Encodes a string for the `W` APIs.
    #[cfg(windows)]
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The current user's SID in SDDL form (`S-1-5-21-…`).
    #[cfg(windows)]
    fn current_user_sid() -> Option<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
            let mut size = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
            if size == 0 {
                let _ = CloseHandle(token);
                return None;
            }
            // The buffer holds pointers, so align it to a u64 rather than a
            // byte; the returned SID points into it.
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let read = GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                size,
                &mut size,
            );
            let _ = CloseHandle(token);
            read.ok()?;
            let user = &*(buffer.as_ptr() as *const TOKEN_USER);
            let mut sid = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut sid).ok()?;
            let text = sid.to_string().ok();
            let _ = LocalFree(Some(HLOCAL(sid.0 as *mut core::ffi::c_void)));
            text
        }
    }

    /// The child side: creates the pipe with the restricted DACL and waits for
    /// the parent's connection.
    #[cfg(windows)]
    pub(super) fn serve(name: &str) -> Option<Server> {
        let sid = current_user_sid()?;
        let sddl = wide(&format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})"));
        unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                1,
                &mut descriptor,
                None,
            )
            .ok()?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: windows::Win32::Foundation::FALSE,
            };
            let path = wide(name);
            let pipe = CreateNamedPipeW(
                PCWSTR(path.as_ptr()),
                FILE_FLAG_FIRST_PIPE_INSTANCE | PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                Some(&attributes),
            );
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
            if pipe.is_invalid() {
                return None;
            }
            // Already-connected is the normal race (the parent opened the
            // handle while this call was in flight); every other failure means
            // there is no channel, and the file reporter takes over.
            if let Err(error) = ConnectNamedPipe(pipe, None) {
                let expected =
                    windows::core::HRESULT((0x8007_0000u32 | ERROR_PIPE_CONNECTED.0) as i32);
                if error.code() != expected {
                    let _ = CloseHandle(pipe);
                    return None;
                }
            }
            Some(Server {
                handle: pipe,
                pending: Mutex::new(Vec::new()),
            })
        }
    }

    /// The parent side: waits for the child's instance and connects to it.
    #[cfg(windows)]
    pub(super) fn connect(name: &str, mut waiter: Option<&mut Waiter>) -> Option<Client> {
        let path = wide(name);
        for _ in 0..250 {
            // SAFETY: the path is null-terminated and lives for the call.
            let opened = unsafe {
                CreateFileW(
                    PCWSTR(path.as_ptr()),
                    (windows::Win32::Foundation::GENERIC_READ
                        | windows::Win32::Foundation::GENERIC_WRITE)
                        .0,
                    windows::Win32::Storage::FileSystem::FILE_SHARE_READ,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match opened {
                Ok(handle) => {
                    return Some(Client {
                        handle,
                        pending: Vec::new(),
                    });
                }
                Err(_) => {
                    if let Some(waiter) = waiter.as_mut()
                        && waiter.try_wait().ok()?
                    {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
        None
    }

    /// Progress frames the child writes and the parent reads.
    #[cfg(windows)]
    pub(super) struct Client {
        handle: HANDLE,
        pending: Vec<u8>,
    }

    #[cfg(windows)]
    impl Client {
        /// Complete JSON lines currently buffered in the pipe.
        pub(super) fn take_progress(&mut self) -> Vec<ProgressFile> {
            let mut out = Vec::new();
            loop {
                let mut available = 0u32;
                // SAFETY: a size-only peek is the documented way to ask how
                // much is ready without blocking; the handle is open.
                if unsafe { PeekNamedPipe(self.handle, None, 0, None, Some(&mut available), None) }
                    .is_err()
                    || available == 0
                {
                    break;
                }
                let mut buffer = vec![0u8; available as usize];
                let mut read = 0u32;
                // SAFETY: `buffer` is `available` bytes, matching the peek.
                if unsafe { ReadFile(self.handle, Some(&mut buffer), Some(&mut read), None) }
                    .is_err()
                {
                    break;
                }
                self.pending.extend_from_slice(&buffer[..read as usize]);
                while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = self.pending.drain(..=end).collect();
                    if let Ok(progress) =
                        serde_json::from_slice::<ProgressFile>(&line[..line.len() - 1])
                    {
                        out.push(progress);
                    }
                }
            }
            out
        }

        /// One control line for the child (`pause`, `resume`, `cancel`).
        pub(super) fn send(&mut self, command: &str) {
            let mut line = command.to_owned();
            line.push('\n');
            let mut written = 0u32;
            // SAFETY: the payload outlives the call; a failed write only loses
            // one control tick, the next loop sends the current state again.
            unsafe {
                let _ = WriteFile(self.handle, Some(line.as_bytes()), Some(&mut written), None);
            }
        }
    }

    #[cfg(windows)]
    impl Drop for Client {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateFileW and is closed once.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    /// The child's end of the same pipe.
    #[cfg(windows)]
    pub(super) struct Server {
        handle: HANDLE,
        pending: Mutex<Vec<u8>>,
    }

    #[cfg(windows)]
    impl Server {
        pub(super) fn write_progress(&self, payload: &ProgressFile) {
            let Ok(mut bytes) = serde_json::to_vec(payload) else {
                return;
            };
            bytes.push(b'\n');
            let mut written = 0u32;
            // SAFETY: the buffer outlives the call; a failed write drops one
            // tick and the reporter's next one carries the truth.
            unsafe {
                let _ = WriteFile(self.handle, Some(&bytes), Some(&mut written), None);
            }
        }

        /// Complete control lines the parent has sent.
        pub(super) fn take_commands(&self) -> Vec<String> {
            let mut out = Vec::new();
            let mut pending = self
                .pending
                .lock()
                .expect("elevated pipe buffer lock poisoned");
            loop {
                let mut available = 0u32;
                // SAFETY: see `Client::take_progress`.
                if unsafe { PeekNamedPipe(self.handle, None, 0, None, Some(&mut available), None) }
                    .is_err()
                    || available == 0
                {
                    break;
                }
                let mut buffer = vec![0u8; available as usize];
                let mut read = 0u32;
                // SAFETY: `buffer` is `available` bytes.
                if unsafe { ReadFile(self.handle, Some(&mut buffer), Some(&mut read), None) }
                    .is_err()
                {
                    break;
                }
                pending.extend_from_slice(&buffer[..read as usize]);
                while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    out.push(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
                }
            }
            out
        }
    }

    #[cfg(windows)]
    impl Drop for Server {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateNamedPipeW and is closed once.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    // The pipe handle is used from the reporter and the command reader: the
    // duplex handle is documented as safe for one reader and one writer, and
    // closing happens once when the last `Arc` drops.
    #[cfg(windows)]
    unsafe impl Send for Server {}
    #[cfg(windows)]
    unsafe impl Sync for Server {}

    /// Parent-side IPC setup created before spawning the elevated child.
    #[cfg(windows)]
    pub(super) struct ParentSetup {
        name: String,
    }

    #[cfg(windows)]
    impl ParentSetup {
        pub(super) fn arg(&self) -> &str {
            &self.name
        }

        pub(super) fn accept_or_connect(
            &self,
            waiter: Option<&mut Waiter>,
            _progress_path: &std::path::Path,
        ) -> Option<Client> {
            connect(&self.name, waiter)
        }
    }

    #[cfg(windows)]
    pub(super) fn prepare() -> Option<ParentSetup> {
        unique_name().map(|name| ParentSetup { name })
    }

    #[cfg(target_os = "linux")]
    use super::{ProgressFile, Waiter};
    #[cfg(target_os = "linux")]
    use std::io::{ErrorKind, Read, Write};
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    #[cfg(target_os = "linux")]
    use std::os::unix::net::{UnixListener, UnixStream};
    #[cfg(target_os = "linux")]
    use std::path::{Path, PathBuf};
    #[cfg(target_os = "linux")]
    use std::sync::Mutex;

    #[cfg(target_os = "linux")]
    const MAX_SUN_PATH_BYTES: usize = 100;

    #[cfg(target_os = "linux")]
    fn random_hex_8() -> Option<String> {
        use std::fmt::Write as _;

        let mut token = [0u8; 8];
        // SAFETY: `token` is a valid writable buffer of `token.len()` bytes.
        let filled = unsafe { libc::getrandom(token.as_mut_ptr().cast(), token.len(), 0) };
        if filled != token.len() as isize {
            let mut file = std::fs::File::open("/dev/urandom").ok()?;
            file.read_exact(&mut token).ok()?;
        }
        let mut hex = String::with_capacity(token.len() * 2);
        for byte in token {
            let _ = write!(hex, "{byte:02x}");
        }
        Some(hex)
    }

    #[cfg(target_os = "linux")]
    fn peer_uid(stream: &UnixStream) -> Option<u32> {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `stream` is a live Unix domain socket and `cred`/`len` match
        // `SO_PEERCRED`'s documented out-parameter contract on Linux.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc == 0 && len as usize == std::mem::size_of::<libc::ucred>() {
            Some(cred.uid)
        } else {
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn ensure_private_socket_dir(dir: &Path, owner_uid: u32) -> bool {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != owner_uid {
            return false;
        }
        if meta.mode() & 0o077 != 0
            && std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err()
        {
            return false;
        }
        std::fs::symlink_metadata(dir)
            .is_ok_and(|checked| !checked.file_type().is_symlink() && checked.is_dir() && checked.uid() == owner_uid && checked.mode() & 0o077 == 0)
    }

    #[cfg(target_os = "linux")]
    fn socket_path_candidates(euid: u32, filename: &str) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            let runtime_path = PathBuf::from(runtime_dir);
            if runtime_path.is_absolute() {
                candidates.push(runtime_path.join("dae-elevated").join(filename));
            }
        }
        candidates.push(
            PathBuf::from("/tmp")
                .join(format!("dae-elevated-{euid}"))
                .join(filename),
        );
        candidates
    }

    #[cfg(target_os = "linux")]
    pub(super) struct ParentSetup {
        listener: UnixListener,
        path: PathBuf,
        arg: String,
    }

    #[cfg(target_os = "linux")]
    impl ParentSetup {
        pub(super) fn arg(&self) -> &str {
            &self.arg
        }

        pub(super) fn accept_or_connect(
            &self,
            waiter: Option<&mut Waiter>,
            progress_path: &Path,
        ) -> Option<Client> {
            self.accept_for_uid(0, waiter, progress_path, None)
        }

        pub(super) fn accept_for_uid(
            &self,
            expected_uid: u32,
            mut waiter: Option<&mut Waiter>,
            progress_path: &Path,
            max_attempts: Option<usize>,
        ) -> Option<Client> {
            let mut attempts = 0usize;
            loop {
                if max_attempts.is_some_and(|limit| attempts >= limit) {
                    return None;
                }
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        if peer_uid(&stream) != Some(expected_uid) {
                            drop(stream);
                            attempts = attempts.saturating_add(1);
                            continue;
                        }
                        let reader = stream.try_clone().ok()?;
                        if reader.set_nonblocking(true).is_err() {
                            return None;
                        }
                        return Some(Client {
                            reader,
                            writer: stream,
                            pending: Vec::new(),
                        });
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        if progress_path.exists() {
                            return None;
                        }
                        if let Some(waiter) = waiter.as_mut()
                            && waiter.try_wait().ok()?
                        {
                            return None;
                        }
                        attempts = attempts.saturating_add(1);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(_) => return None,
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for ParentSetup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn prepare() -> Option<ParentSetup> {
        let euid = unsafe { libc::geteuid() } as u32;
        let suffix = random_hex_8()?;
        let filename = format!("e-{}-{suffix}.sock", std::process::id());
        for candidate in socket_path_candidates(euid, &filename) {
            let Some(arg) = candidate.to_str().map(str::to_owned) else {
                continue;
            };
            if arg.len() >= MAX_SUN_PATH_BYTES {
                continue;
            }
            let Some(dir) = candidate.parent() else {
                continue;
            };
            if !ensure_private_socket_dir(dir, euid) {
                continue;
            }
            let _ = std::fs::remove_file(&candidate);
            let Ok(listener) = UnixListener::bind(&candidate) else {
                continue;
            };
            if std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o600)).is_err()
                || listener.set_nonblocking(true).is_err()
            {
                drop(listener);
                let _ = std::fs::remove_file(&candidate);
                continue;
            }
            return Some(ParentSetup {
                listener,
                path: candidate,
                arg,
            });
        }
        None
    }

    #[cfg(target_os = "linux")]
    pub(super) fn serve(name: &str) -> Option<Server> {
        let euid = unsafe { libc::geteuid() } as u32;
        let expected_uid = if euid == 0 {
            super::pkexec_uid()?
        } else {
            euid
        };
        serve_for_uid(name, expected_uid)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn serve_for_uid(name: &str, expected_uid: u32) -> Option<Server> {
        let path = Path::new(name);
        if !path.is_absolute() || name.len() >= MAX_SUN_PATH_BYTES {
            return None;
        }
        let parent = path.parent()?;
        let parent_meta = std::fs::symlink_metadata(parent).ok()?;
        let owner_ok = |meta: &std::fs::Metadata| meta.uid() == expected_uid || meta.uid() == 0;
        if parent_meta.file_type().is_symlink()
            || !parent_meta.is_dir()
            || !owner_ok(&parent_meta)
            || parent_meta.mode() & 0o002 != 0
        {
            return None;
        }
        let sock_meta = std::fs::symlink_metadata(path).ok()?;
        if sock_meta.file_type().is_symlink()
            || !sock_meta.file_type().is_socket()
            || !owner_ok(&sock_meta)
        {
            return None;
        }
        let stream = UnixStream::connect(path).ok()?;
        if peer_uid(&stream) != Some(expected_uid) {
            return None;
        }
        let reader = stream.try_clone().ok()?;
        if reader.set_nonblocking(true).is_err() {
            return None;
        }
        Some(Server {
            reader: Mutex::new((reader, Vec::new())),
            writer: Mutex::new(stream),
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) struct Client {
        reader: UnixStream,
        writer: UnixStream,
        pending: Vec<u8>,
    }

    #[cfg(target_os = "linux")]
    impl Client {
        pub(super) fn take_progress(&mut self) -> Vec<ProgressFile> {
            let mut out = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                match self.reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        self.pending.extend_from_slice(&buffer[..read]);
                        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = self.pending.drain(..=end).collect();
                            if let Ok(progress) =
                                serde_json::from_slice::<ProgressFile>(&line[..line.len() - 1])
                            {
                                out.push(progress);
                            }
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            out
        }

        pub(super) fn send(&mut self, command: &str) {
            let mut line = command.to_owned();
            line.push('\n');
            let _ = self.writer.write_all(line.as_bytes());
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) struct Server {
        reader: Mutex<(UnixStream, Vec<u8>)>,
        writer: Mutex<UnixStream>,
    }

    #[cfg(target_os = "linux")]
    impl Server {
        pub(super) fn write_progress(&self, payload: &ProgressFile) {
            let Ok(mut bytes) = serde_json::to_vec(payload) else {
                return;
            };
            bytes.push(b'\n');
            if let Ok(mut writer) = self.writer.lock() {
                let _ = writer.write_all(&bytes);
            }
        }

        pub(super) fn take_commands(&self) -> Vec<String> {
            let mut out = Vec::new();
            let mut guard = self
                .reader
                .lock()
                .expect("elevated socket buffer lock poisoned");
            let (reader, pending) = &mut *guard;
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        pending.extend_from_slice(&buffer[..read]);
                        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = pending.drain(..=end).collect();
                            out.push(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            out
        }
    }

    /// Other platforms (macOS) keep the file channel; the launch path passes no
    /// pipe name, so these placeholders are never constructed.
    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) struct ParentSetup;

    #[cfg(not(any(windows, target_os = "linux")))]
    impl ParentSetup {
        pub(super) fn arg(&self) -> &str {
            ""
        }

        pub(super) fn accept_or_connect(
            &self,
            _waiter: Option<&mut super::Waiter>,
            _progress_path: &std::path::Path,
        ) -> Option<Client> {
            None
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) fn prepare() -> Option<ParentSetup> {
        None
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) struct Client;

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) struct Server;

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) fn serve(_name: &str) -> Option<Server> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::types::ConflictAction;

    #[test]
    fn a_job_round_trips_through_json() {
        let job = ElevatedJob {
            kind: "copy".to_owned(),
            sources: vec![TransferItem {
                path: r"C:\Windows\notepad.exe".to_owned(),
                on_conflict: ConflictAction::Replace,
            }],
            destination: Some(r"C:\temp".to_owned()),
            rate_limit: Some(4 * 1024 * 1024),
            preserve_metadata: true,
        };

        let encoded = serde_json::to_string(&job).expect("encode the job");
        let decoded: ElevatedJob = serde_json::from_str(&encoded).expect("decode the job");

        assert_eq!(decoded.kind, "copy");
        assert_eq!(decoded.sources.len(), 1);
        assert_eq!(decoded.sources[0].on_conflict, ConflictAction::Replace);
        assert_eq!(decoded.destination.as_deref(), Some(r"C:\temp"));
        assert_eq!(decoded.rate_limit, Some(4 * 1024 * 1024));
        assert!(decoded.preserve_metadata);
    }

    /// The pipe is the child's half of the same seam: progress goes up,
    /// control goes down, and both sides see what the other wrote.
    #[cfg(windows)]
    #[test]
    fn the_pipe_round_trips_progress_and_control() {
        let name = pipe::unique_name().expect("a pipe name");
        let server_name = name.clone();
        let server = std::thread::spawn(move || pipe::serve(&server_name));
        let mut client = pipe::connect(&name, None).expect("the parent connects");
        let server = server
            .join()
            .expect("the server thread exits")
            .expect("the server creates its pipe");

        server.write_progress(&ProgressFile {
            completed: 3,
            total: 9,
            current_path: Some(r"C:\a.txt".to_owned()),
        });
        let progress = client.take_progress();
        assert_eq!(progress.len(), 1);
        assert_eq!(progress[0].completed, 3);
        assert_eq!(progress[0].total, 9);
        assert_eq!(progress[0].current_path.as_deref(), Some(r"C:\a.txt"));

        client.send("cancel");
        let commands = server.take_commands();
        assert_eq!(commands, vec!["cancel".to_owned()]);
    }

    #[test]
    fn a_job_outside_the_dae_directory_is_refused() {
        let outside = std::env::temp_dir().join("dae-elevated-outsider.json");
        assert!(!is_own_job(&outside));
    }

    #[cfg(windows)]
    #[test]
    fn launch_arguments_are_quoted_for_command_line_to_argv() {
        assert_eq!(
            quote_argument(r"C:\plain\job.json"),
            r#""C:\plain\job.json""#
        );
        assert_eq!(
            quote_argument(r"C:\dir with space\a.json"),
            r#""C:\dir with space\a.json""#
        );
        assert_eq!(quote_argument(r#"a"b"#), r#""a\"b""#);
        assert_eq!(
            quote_argument(r"C:\dir with trailing\"),
            r#""C:\dir with trailing\\""#
        );
    }

    #[test]
    fn an_unknown_kind_is_rejected_before_any_io() {
        let job = ElevatedJob {
            kind: "rename".to_owned(),
            sources: vec![TransferItem {
                path: "/tmp/whatever".to_owned(),
                on_conflict: ConflictAction::Fail,
            }],
            destination: None,
            rate_limit: None,
            preserve_metadata: true,
        };

        let (outcome, journal) = execute(
            &job,
            &std::env::temp_dir().join("dae-elevated-unknown.json"),
            None,
        );
        assert!(
            matches!(outcome, Err(FileSystemError::InvalidInput(_))),
            "expected an invalid-input rejection, got {outcome:?}"
        );
        assert!(journal.is_empty());
    }

    #[test]
    fn a_missing_result_file_reports_that_the_child_never_answered() {
        let missing = std::env::temp_dir().join("dae-elevated-no-result.json");
        let outcome = read_result(&missing);
        assert!(matches!(outcome, Err(FileSystemError::Internal(_))));
    }

    #[test]
    fn a_failed_result_carries_the_childs_message() {
        let path =
            std::env::temp_dir().join(format!("dae-elevated-result-{}.json", std::process::id()));
        fs::write(&path, br#"{"ok":false,"error":"Access is denied"}"#).expect("write the result");

        let report = read_result(&path).expect("the result parses");
        let _ = fs::remove_file(&path);

        assert_eq!(
            report.outcome.err().map(|error| error.to_string()),
            Some(FileSystemError::Internal("Access is denied".to_owned()).to_string())
        );
        assert!(report.journal.is_empty());
    }

    /// A scratch directory unique to one test, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("dae-elevated-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("dst")).expect("scratch dirs");
            Self(dir)
        }

        fn path(&self, relative: &str) -> String {
            self.0.join(relative).to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn copy_job(scratch: &Scratch, sources: &[&str]) -> ElevatedJob {
        ElevatedJob {
            kind: "copy".to_owned(),
            sources: sources
                .iter()
                .map(|name| TransferItem {
                    path: scratch.path(name),
                    on_conflict: ConflictAction::Fail,
                })
                .collect(),
            destination: Some(scratch.path("dst")),
            rate_limit: None,
            preserve_metadata: true,
        }
    }

    #[test]
    fn a_successful_copy_reports_its_journal() {
        let scratch = Scratch::new("journal-ok");
        fs::write(scratch.path("a.txt"), b"a").expect("source a");
        fs::write(scratch.path("b.txt"), b"b").expect("source b");

        let (outcome, journal) = execute(
            &copy_job(&scratch, &["a.txt", "b.txt"]),
            &scratch.0.join("job.json"),
            None,
        );

        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(journal.len(), 2);
        assert!(journal.iter().all(|pair| pair.destination.contains("dst")));
        assert_eq!(fs::read(scratch.path("dst/a.txt")).expect("copied a"), b"a");

        // The finish tick is forced past the throttle, so the parent always
        // has a final reading to show.
        let progress: ProgressFile = serde_json::from_slice(
            &fs::read(scratch.0.join("job.progress.json")).expect("progress file"),
        )
        .expect("progress parses");
        assert_eq!(progress.total, 2);
        assert_eq!(progress.completed, 2);
    }

    #[test]
    fn a_fail_conflict_rejects_the_batch_before_any_byte_moves() {
        let scratch = Scratch::new("journal-failfast");
        fs::write(scratch.path("a.txt"), b"a").expect("source a");
        fs::write(scratch.path("b.txt"), b"new").expect("source b");
        fs::write(scratch.path("dst/b.txt"), b"old").expect("collision");

        let (outcome, journal) = execute(
            &copy_job(&scratch, &["a.txt", "b.txt"]),
            &scratch.0.join("job.json"),
            None,
        );

        // The plan check answers a Fail collision up front: nothing runs, so
        // there is nothing to undo and the destination is untouched.
        assert!(outcome.is_err());
        assert!(journal.is_empty());
        assert!(!std::path::Path::new(&scratch.path("dst/a.txt")).exists());
        assert_eq!(
            fs::read(scratch.path("dst/b.txt")).expect("untouched"),
            b"old"
        );
    }

    /// A failure *mid-batch* — here a file another process holds open, the
    /// Windows sharing violation — must still hand back the entries that
    /// landed before it, because those are what the parent can undo.
    #[cfg(windows)]
    #[test]
    fn a_partial_failure_hands_back_the_entries_that_landed() {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{CloseHandle, GENERIC_READ};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, OPEN_EXISTING,
        };
        use windows::core::PCWSTR;

        let scratch = Scratch::new("journal-partial");
        fs::write(scratch.path("a.txt"), b"a").expect("source a");
        fs::write(scratch.path("b.txt"), b"b").expect("source b");

        let wide: Vec<u16> = std::ffi::OsStr::new(&scratch.path("b.txt"))
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: the wide path is NUL-terminated and outlives the call; no
        // share mode means every other open of this file fails until close.
        let lock = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .expect("hold b.txt open");

        let (outcome, journal) = execute(
            &copy_job(&scratch, &["a.txt", "b.txt"]),
            &scratch.0.join("job.json"),
            None,
        );

        // SAFETY: the handle came from CreateFileW above and is closed once.
        unsafe {
            let _ = CloseHandle(lock);
        }

        assert!(outcome.is_err());
        assert_eq!(journal.len(), 1);
        assert!(journal[0].source.ends_with("a.txt"));
        assert_eq!(fs::read(scratch.path("dst/a.txt")).expect("copied a"), b"a");
    }

    #[test]
    fn the_result_file_round_trips_the_journal() {
        let scratch = Scratch::new("journal-wire");
        let result = JobResult {
            ok: false,
            cancelled: false,
            error: Some("halfway".to_owned()),
            view: None,
            journal: vec![TransferPair {
                source: scratch.path("a.txt"),
                destination: scratch.path("dst/a.txt"),
            }],
            preserve_metadata: true,
        };
        let path = scratch.0.join("result.json");
        fs::write(&path, serde_json::to_vec(&result).expect("encode")).expect("write");

        let report = read_result(&path).expect("the result parses");

        assert!(report.outcome.is_err());
        assert_eq!(report.journal.len(), 1);
        assert_eq!(report.journal[0].source, scratch.path("a.txt"));
    }

    #[test]
    fn a_cancelled_result_reads_back_as_cancelled_not_broken() {
        let scratch = Scratch::new("cancelled-wire");
        let path = scratch.0.join("result.json");
        fs::write(&path, br#"{"ok":false,"cancelled":true}"#).expect("write");

        let report = read_result(&path).expect("the result parses");
        assert!(
            matches!(report.outcome, Err(FileSystemError::Cancelled(_))),
            "{:?}",
            report.outcome
        );
    }

    /// The watcher is the child's half of the control seam; drive it with the
    /// same flag files the parent writes and assert the control answers.
    #[test]
    fn flag_files_reach_the_control_as_pause_and_cancel() {
        let scratch = Scratch::new("flags");
        let job_path = scratch.0.join("job.json");
        let control = Arc::new(TransferControl::new(None));
        let done = Arc::new(AtomicBool::new(false));
        let watcher = spawn_flag_watcher(&job_path, &control, &done);

        let wait_until = |predicate: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !predicate() {
                assert!(Instant::now() < deadline, "the watcher never answered");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        fs::write(job_path.with_extension("pause"), b"1").expect("pause flag");
        wait_until(&|| control.is_paused());

        fs::remove_file(job_path.with_extension("pause")).expect("clear pause");
        wait_until(&|| !control.is_paused());

        fs::write(job_path.with_extension("cancel"), b"1").expect("cancel flag");
        wait_until(&|| control.is_cancelled());

        done.store(true, Ordering::Relaxed);
        watcher.join().expect("watcher exits");
    }

    #[test]
    fn pkexec_exit_codes_map_to_permission_denied() {
        assert!(matches!(
            pkexec_exit_error(Some(126)),
            Some(FileSystemError::PermissionDenied(_))
        ));
        assert!(matches!(
            pkexec_exit_error(Some(127)),
            Some(FileSystemError::PermissionDenied(_))
        ));
        assert!(pkexec_exit_error(Some(1)).is_none());
        assert!(pkexec_exit_error(None).is_none());
    }

    #[test]
    fn job_directory_allowlist_accepts_invoking_users_directory() {
        let scratch = Scratch::new("allowlist");
        let fallback_dir = scratch.0.join("root-elevated");
        let user_dir = scratch.0.join("user-elevated");
        fs::create_dir_all(&fallback_dir).expect("root dir");
        fs::create_dir_all(&user_dir).expect("user dir");

        let job = user_dir.join("123.json");
        fs::write(&job, b"{}").expect("job file");
        assert!(is_job_in_directories(&job, &[fallback_dir, user_dir]));
        assert!(!is_job_in_directories(&job, &[scratch.0.join("other")]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolves_current_users_home_from_passwd() {
        let uid = unsafe { libc::geteuid() };
        let home = passwd_home_dir(uid).expect("passwd home directory");
        assert!(home.is_absolute(), "{home:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_uds_round_trips_progress_and_control_and_cleans_up() {
        let uid = unsafe { libc::geteuid() } as u32;
        let setup = pipe::prepare().expect("uds setup");
        let sock_path = PathBuf::from(setup.arg());
        assert!(sock_path.exists());

        let arg = setup.arg().to_owned();
        let server_thread = std::thread::spawn(move || pipe::serve_for_uid(&arg, uid));
        let mut client = setup
            .accept_for_uid(uid, None, Path::new("/nonexistent/progress.json"), Some(100))
            .expect("parent accepts client");
        let server = server_thread
            .join()
            .expect("server thread exits")
            .expect("child connects");

        server.write_progress(&ProgressFile {
            completed: 4,
            total: 10,
            current_path: Some("/tmp/example.txt".to_owned()),
        });
        let mut progress = Vec::new();
        for _ in 0..50 {
            progress.extend(client.take_progress());
            if !progress.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(progress.len(), 1);
        assert_eq!(progress[0].completed, 4);
        assert_eq!(progress[0].total, 10);
        assert_eq!(progress[0].current_path.as_deref(), Some("/tmp/example.txt"));

        client.send("pause");
        client.send("resume");
        client.send("cancel");
        let mut commands = Vec::new();
        for _ in 0..50 {
            commands.extend(server.take_commands());
            if commands.len() >= 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(commands, vec!["pause", "resume", "cancel"]);

        drop(setup);
        assert!(!sock_path.exists(), "socket file must be unlinked on drop");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_uds_rejects_mismatched_peer_uid() {
        let uid = unsafe { libc::geteuid() } as u32;
        let wrong_uid = uid.wrapping_add(1);
        let setup = pipe::prepare().expect("uds setup");
        let arg = setup.arg().to_owned();

        assert!(
            pipe::serve_for_uid(&arg, wrong_uid).is_none(),
            "child must reject unexpected parent uid"
        );

        let connector = std::thread::spawn(move || pipe::serve_for_uid(&arg, uid));
        let accepted = setup.accept_for_uid(
            wrong_uid,
            None,
            Path::new("/nonexistent/progress.json"),
            Some(15),
        );
        assert!(accepted.is_none(), "parent must reject unexpected child uid");
        let _ = connector.join();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn execute_with_uds_channel_skips_progress_file() {
        let uid = unsafe { libc::geteuid() } as u32;
        let scratch = Scratch::new("uds-no-file");
        fs::write(scratch.path("a.txt"), b"hello").expect("source a");
        let setup = pipe::prepare().expect("uds setup");
        let arg = setup.arg().to_owned();
        let server_thread = std::thread::spawn(move || pipe::serve_for_uid(&arg, uid));
        let mut client = setup
            .accept_for_uid(uid, None, Path::new("/nonexistent/progress.json"), Some(100))
            .expect("accept");
        let server = Arc::new(
            server_thread
                .join()
                .expect("server join")
                .expect("server connect"),
        );

        let job_path = scratch.0.join("job.json");
        let (outcome, journal) = execute(&copy_job(&scratch, &["a.txt"]), &job_path, Some(server));
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(journal.len(), 1);
        assert!(
            !job_path.with_extension("progress.json").exists(),
            "progress.json must not be created when UDS IPC is active"
        );

        let mut progress = Vec::new();
        for _ in 0..50 {
            progress.extend(client.take_progress());
            if progress.iter().any(|p| p.total > 0 && p.completed == p.total) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            progress.iter().any(|p| p.total > 0 && p.completed == p.total),
            "expected completed progress frame over UDS, got {:?}",
            progress
                .iter()
                .map(|p| (p.completed, p.total, &p.current_path))
                .collect::<Vec<_>>()
        );
    }
}
