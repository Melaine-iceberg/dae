//! Out-of-process VFS worker (`--vfs-worker`), modeled after KDE KIO workers
//! and reusing the same-binary early-exit launch pattern as `--elevated-job`.
//!
//! When a scheme is enabled via [`ISOLATED_SCHEMES_ENV`] or
//! [`set_isolated_schemes`], [`super::resolve`] routes requests through a
//! [`WorkerBackend`] communicating over newline-delimited JSON (NDJSON) on
//! stdin/stdout. A hung, cancelled, or crashing worker is killed cleanly and
//! respawned transparently on the next call without taking down the UI process.

use super::super::search::SearchFilters;
use super::error::FileSystemError;
use super::types::{
    DirectoryEntry, DirectoryView, EntryStat, FileProperties, NewEntryKind, SearchResponse,
};
use super::url::{EntryUrl, Location, Scheme};
use super::{
    CancellationToken, Capabilities, FileSystemBackend, ListStreamHeader, ListStreamSink,
    SharedBackend,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

/// CLI flag selecting VFS worker mode before Qt or single-instance locks init.
pub const WORKER_FLAG: &str = "--vfs-worker";

/// Comma-separated list of schemes to run out of process (for example
/// `archive,smb` or `all`). Empty by default so in-process sessions and test
/// binaries stay untouched unless opted in.
pub const ISOLATED_SCHEMES_ENV: &str = "DAE_VFS_WORKER_SCHEMES";

const POLL_SLICE: Duration = Duration::from_millis(50);
const DEFAULT_READ_CHUNK_SIZE: usize = 64 * 1024;
const MAX_READ_CHUNK_SIZE: usize = 256 * 1024;

static IN_WORKER_PROCESS: AtomicBool = AtomicBool::new(false);
static ISOLATED_OVERRIDE: LazyLock<RwLock<Option<Vec<Scheme>>>> =
    LazyLock::new(|| RwLock::new(None));
static ENV_ISOLATED: LazyLock<Vec<Scheme>> = LazyLock::new(|| {
    std::env::var(ISOLATED_SCHEMES_ENV)
        .map(|spec| parse_isolated_schemes(&spec))
        .unwrap_or_default()
});
static WORKER_CACHE: LazyLock<Mutex<HashMap<String, Arc<WorkerBackend>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Parses a comma-separated isolation spec (`archive,smb`, `all`, etc.).
pub fn parse_isolated_schemes(spec: &str) -> Vec<Scheme> {
    let mut schemes = Vec::new();
    for raw in spec.split(',') {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        match token.as_str() {
            "none" | "off" | "0" => {}
            "all" | "*" => {
                for scheme in [
                    Scheme::Archive,
                    Scheme::Smb,
                    Scheme::Sftp,
                    Scheme::Ftp,
                    Scheme::Ftps,
                    Scheme::WebDav,
                    Scheme::WebDavS,
                    Scheme::S3,
                    Scheme::Cloud,
                ] {
                    if !schemes.contains(&scheme) {
                        schemes.push(scheme);
                    }
                }
            }
            "archive" => push_unique(&mut schemes, Scheme::Archive),
            "smb" => push_unique(&mut schemes, Scheme::Smb),
            "sftp" => push_unique(&mut schemes, Scheme::Sftp),
            "ftp" => push_unique(&mut schemes, Scheme::Ftp),
            "ftps" => push_unique(&mut schemes, Scheme::Ftps),
            "webdav" => {
                push_unique(&mut schemes, Scheme::WebDav);
                push_unique(&mut schemes, Scheme::WebDavS);
            }
            "webdavs" => push_unique(&mut schemes, Scheme::WebDavS),
            "s3" => push_unique(&mut schemes, Scheme::S3),
            "cloud" => push_unique(&mut schemes, Scheme::Cloud),
            other => {
                log::warn!("Ignoring unknown scheme in {ISOLATED_SCHEMES_ENV}: {other}");
            }
        }
    }
    schemes
}

fn push_unique(list: &mut Vec<Scheme>, scheme: Scheme) {
    if !list.contains(&scheme) {
        list.push(scheme);
    }
}

/// Overrides the set of isolated schemes programmatically.
pub fn set_isolated_schemes(schemes: Vec<Scheme>) {
    *ISOLATED_OVERRIDE
        .write()
        .unwrap_or_else(|error| error.into_inner()) = Some(schemes);
}

/// Clears any programmatic override installed via [`set_isolated_schemes`].
pub fn clear_isolated_schemes_override() {
    *ISOLATED_OVERRIDE
        .write()
        .unwrap_or_else(|error| error.into_inner()) = None;
}

/// Enables the default `archive` out-of-process worker canary unless
/// [`ISOLATED_SCHEMES_ENV`] is explicitly set in the environment (for example
/// `DAE_VFS_WORKER_SCHEMES=none` to opt out / roll back immediately).
///
/// Must only be called by the GUI shell *after* [`run_from_args`] has handled
/// the `--vfs-worker` child-process branch.
pub fn enable_default_archive_canary() -> bool {
    if let Some(explicit) = std::env::var_os(ISOLATED_SCHEMES_ENV) {
        log::info!(
            target: "dae::vfs_worker",
            "Using explicit {ISOLATED_SCHEMES_ENV}={}",
            explicit.to_string_lossy()
        );
        return false;
    }
    set_isolated_schemes(vec![Scheme::Archive]);
    log::info!(
        target: "dae::vfs_worker",
        "Archive out-of-process VFS worker canary enabled (set {ISOLATED_SCHEMES_ENV}=none to disable)"
    );
    true
}

/// Returns `true` when `scheme` is configured to run in a `--vfs-worker` child.
pub fn is_scheme_isolated(scheme: Scheme) -> bool {
    if scheme == Scheme::Local {
        return false;
    }
    let guard = ISOLATED_OVERRIDE
        .read()
        .unwrap_or_else(|error| error.into_inner());
    match guard.as_deref() {
        Some(override_list) => override_list.contains(&scheme),
        None => ENV_ISOLATED.contains(&scheme),
    }
}

/// Resolves (or reuses) a cached [`WorkerBackend`] for an isolated URL.
pub fn resolve_isolated(url: &EntryUrl) -> Result<SharedBackend, FileSystemError> {
    let key = isolation_key(url);
    let mut cache = WORKER_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(existing) = cache.get(&key) {
        return Ok(Arc::clone(existing) as SharedBackend);
    }

    let program = std::env::current_exe().map_err(|error| {
        FileSystemError::Internal(format!("Could not locate current executable: {error}"))
    })?;
    let base_capabilities = match url.scheme() {
        Scheme::Archive => Capabilities::archive(
            super::super::archive_view::is_writable_archive_path(&url.to_string()),
        ),
        other => Capabilities::for_scheme(other),
    };
    let backend = Arc::new(WorkerBackend::new(WorkerConfig {
        program,
        extra_args: vec![WORKER_FLAG.to_owned()],
        request_timeout: Duration::from_secs(30),
        list_timeout: Duration::from_secs(60),
        base_capabilities,
    }));
    cache.insert(key, Arc::clone(&backend));
    Ok(backend as SharedBackend)
}

/// Invalidates the cached index for `target` in any live isolated archive
/// worker process. No-op when running inside `--vfs-worker` or when no worker
/// is active for `target`.
pub(crate) fn notify_archive_mutated(target: &Path) {
    if IN_WORKER_PROCESS.load(Ordering::Acquire) {
        return;
    }
    let raw_text = target.to_string_lossy();
    let raw_key = format!("archive:{raw_text}");
    let canonical_key = EntryUrl::parse(&format!("archive:{raw_text}!"))
        .ok()
        .map(|url| isolation_key(&url));

    let backend = {
        let cache = WORKER_CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache
            .get(&raw_key)
            .or_else(|| canonical_key.as_ref().and_then(|key| cache.get(key)))
            .cloned()
    };

    if let Some(backend) = backend {
        backend.invalidate_archive_cache(target);
    }
}

fn isolation_key(url: &EntryUrl) -> String {
    match url.location() {
        Location::Archive { target, .. } => format!("archive:{}", target),
        _ => match url.server() {
            Some(server) => format!("{}:{}", url.scheme().as_str(), server.authority_text()),
            None => format!("{}:{}", url.scheme().as_str(), url.with_segments(Vec::new())),
        },
    }
}

// ---------------------------------------------------------------------------
// NDJSON RPC Protocol
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkerRequest {
    Ping,
    Shutdown,
    Capabilities { path: String },
    SetArchivePassword { target: String, password: Option<String> },
    InvalidateArchiveCache { target: String },
    ReadDir { path: String },
    ListStream { path: String },
    Search { root: String, query: String, filters: SearchFilters },
    Stat { path: String },
    StatBatch { paths: Vec<String> },
    EntryName { path: String },
    CreateEntry { directory: String, name: String, kind: NewEntryKind },
    RenameEntry { path: String, new_name: String },
    Mkdir { path: String },
    Remove { path: String },
    RenameTo { source: String, destination: String },
    ServerSideCopy { source: String, destination: String },
    Properties { path: String },
    ReadFile { path: String, chunk_size: usize },
    WriteFileStart { path: String, offset: Option<u64> },
    WriteFileChunk { data_b64: String },
    WriteFileFinish,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "value", rename_all = "snake_case")]
pub enum StatBatchItem {
    Ok(EntryStat),
    Err(FileSystemError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    Pong,
    Ok,
    Capabilities { capabilities: Capabilities },
    DirectoryView { view: DirectoryView },
    ListHeader { header: ListStreamHeader },
    ListBatch { entries: Vec<DirectoryEntry> },
    ListDone,
    SearchResponse { response: SearchResponse },
    Stat { stat: EntryStat },
    StatBatch { results: Vec<StatBatchItem> },
    String { value: String },
    Properties { properties: FileProperties },
    DataChunk { data_b64: String },
    Eof,
    Error { error: FileSystemError },
}

fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    writer.write_all(b"\n")?;
    writer.flush()
}

// ---------------------------------------------------------------------------
// Server side (`--vfs-worker`)
// ---------------------------------------------------------------------------

/// Entry point checked at the top of `main()` before Qt or single-instance
/// initialization. Returns `Some(exit_code)` when `--vfs-worker` is present.
pub fn run_from_args() -> Option<i32> {
    if !std::env::args().skip(1).any(|arg| arg == WORKER_FLAG) {
        return None;
    }

    IN_WORKER_PROCESS.store(true, Ordering::Release);

    // Best-effort registry init so saved connection metadata and cloud
    // accounts are visible inside the worker process.
    let _ = super::super::connections::init();
    let _ = super::super::cloud::accounts::init();

    let stdin = io::stdin();
    let stdout = io::stdout();
    let outcome = serve_stdio(stdin.lock(), stdout.lock(), super::resolve_raw);
    Some(if outcome.is_ok() { 0 } else { 1 })
}

struct StdioListSink<'a, W: Write> {
    writer: &'a mut W,
    write_error: Option<io::Error>,
}

impl<W: Write> ListStreamSink for StdioListSink<'_, W> {
    fn on_header(&mut self, header: ListStreamHeader) -> bool {
        if let Err(error) = write_json_line(self.writer, &WorkerResponse::ListHeader { header }) {
            self.write_error = Some(error);
            return false;
        }
        true
    }

    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
        if let Err(error) = write_json_line(self.writer, &WorkerResponse::ListBatch { entries }) {
            self.write_error = Some(error);
            return false;
        }
        true
    }
}

/// Runs the NDJSON worker server loop over any `BufRead` / `Write` pair.
pub fn serve_stdio<R, W, F>(mut reader: R, mut writer: W, resolver: F) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    F: Fn(&str) -> Result<SharedBackend, FileSystemError>,
{
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let request: WorkerRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(error) => {
                write_json_line(
                    &mut writer,
                    &WorkerResponse::Error {
                        error: FileSystemError::InvalidInput(format!(
                            "Invalid VFS worker request: {error}"
                        )),
                    },
                )?;
                continue;
            }
        };

        match request {
            WorkerRequest::Ping => {
                write_json_line(&mut writer, &WorkerResponse::Pong)?;
            }
            WorkerRequest::Shutdown => {
                write_json_line(&mut writer, &WorkerResponse::Ok)?;
                return Ok(());
            }
            WorkerRequest::Capabilities { path } => match resolver(&path) {
                Ok(backend) => {
                    write_json_line(
                        &mut writer,
                        &WorkerResponse::Capabilities {
                            capabilities: backend.capabilities(),
                        },
                    )?;
                }
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::SetArchivePassword { target, password } => {
                match password {
                    Some(pw) => {
                        super::super::archive_view::set_archive_password(Path::new(&target), &pw);
                    }
                    None => {
                        super::super::archive_view::clear_archive_password(Path::new(&target));
                    }
                }
                write_json_line(&mut writer, &WorkerResponse::Ok)?;
            }
            WorkerRequest::InvalidateArchiveCache { target } => {
                super::super::archive_view::invalidate_cache(Path::new(&target));
                write_json_line(&mut writer, &WorkerResponse::Ok)?;
            }
            WorkerRequest::Search {
                root,
                query,
                filters,
            } => match resolver(&root).and_then(|b| b.search(&root, &query, &filters, &|| true)) {
                Ok(response) => {
                    write_json_line(&mut writer, &WorkerResponse::SearchResponse { response })?;
                }
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::ReadDir { path } => match resolver(&path).and_then(|b| b.read_dir(&path))
            {
                Ok(view) => {
                    write_json_line(&mut writer, &WorkerResponse::DirectoryView { view })?;
                }
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::ListStream { path } => match resolver(&path) {
                Ok(backend) => {
                    let cancel = CancellationToken::new();
                    let mut sink = StdioListSink {
                        writer: &mut writer,
                        write_error: None,
                    };
                    let result = backend.list_stream(&path, &cancel, &mut sink);
                    if let Some(io_error) = sink.write_error {
                        return Err(io_error);
                    }
                    match result {
                        Ok(()) => write_json_line(&mut writer, &WorkerResponse::ListDone)?,
                        Err(error) => {
                            write_json_line(&mut writer, &WorkerResponse::Error { error })?;
                        }
                    }
                }
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::Stat { path } => match resolver(&path).and_then(|b| b.stat(&path)) {
                Ok(stat) => write_json_line(&mut writer, &WorkerResponse::Stat { stat })?,
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::StatBatch { paths } => {
                let Some(first) = paths.first() else {
                    write_json_line(
                        &mut writer,
                        &WorkerResponse::StatBatch {
                            results: Vec::new(),
                        },
                    )?;
                    continue;
                };
                match resolver(first) {
                    Ok(backend) => {
                        let cancel = CancellationToken::new();
                        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
                        let results = backend
                            .stat_batch(&refs, &cancel)
                            .into_iter()
                            .map(|item| match item {
                                Ok(stat) => StatBatchItem::Ok(stat),
                                Err(error) => StatBatchItem::Err(error),
                            })
                            .collect();
                        write_json_line(&mut writer, &WorkerResponse::StatBatch { results })?;
                    }
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::EntryName { path } => {
                match resolver(&path).and_then(|b| b.entry_name(&path)) {
                    Ok(value) => write_json_line(&mut writer, &WorkerResponse::String { value })?,
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::CreateEntry {
                directory,
                name,
                kind,
            } => match resolver(&directory).and_then(|b| b.create_entry(&directory, &name, kind)) {
                Ok(value) => write_json_line(&mut writer, &WorkerResponse::String { value })?,
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::RenameEntry { path, new_name } => {
                match resolver(&path).and_then(|b| b.rename_entry(&path, &new_name)) {
                    Ok(()) => write_json_line(&mut writer, &WorkerResponse::Ok)?,
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::Mkdir { path } => match resolver(&path).and_then(|b| b.mkdir(&path)) {
                Ok(()) => write_json_line(&mut writer, &WorkerResponse::Ok)?,
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::Remove { path } => match resolver(&path).and_then(|b| b.remove(&path)) {
                Ok(()) => write_json_line(&mut writer, &WorkerResponse::Ok)?,
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::RenameTo {
                source,
                destination,
            } => match resolver(&source).and_then(|b| b.rename_to(&source, &destination)) {
                Ok(()) => write_json_line(&mut writer, &WorkerResponse::Ok)?,
                Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
            },
            WorkerRequest::ServerSideCopy {
                source,
                destination,
            } => {
                let cancel = CancellationToken::new();
                match resolver(&source)
                    .and_then(|b| b.server_side_copy(&source, &destination, &cancel))
                {
                    Ok(()) => write_json_line(&mut writer, &WorkerResponse::Ok)?,
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::Properties { path } => {
                match resolver(&path).and_then(|b| b.properties(&path)) {
                    Ok(properties) => {
                        write_json_line(&mut writer, &WorkerResponse::Properties { properties })?;
                    }
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::ReadFile { path, chunk_size } => {
                let size = chunk_size.clamp(4096, MAX_READ_CHUNK_SIZE);
                match resolver(&path).and_then(|b| b.open_read(&path)) {
                    Ok(mut file_reader) => {
                        let mut buf = vec![0u8; size];
                        loop {
                            match file_reader.read(&mut buf) {
                                Ok(0) => {
                                    write_json_line(&mut writer, &WorkerResponse::Eof)?;
                                    break;
                                }
                                Ok(n) => {
                                    let data_b64 = BASE64.encode(&buf[..n]);
                                    write_json_line(
                                        &mut writer,
                                        &WorkerResponse::DataChunk { data_b64 },
                                    )?;
                                }
                                Err(error) => {
                                    write_json_line(
                                        &mut writer,
                                        &WorkerResponse::Error {
                                            error: FileSystemError::from(error),
                                        },
                                    )?;
                                    break;
                                }
                            }
                        }
                    }
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::WriteFileStart { path, offset } => {
                let opened = resolver(&path).and_then(|backend| match offset {
                    Some(off) if off > 0 => backend.open_write_at(&path, off),
                    _ => backend.open_write(&path),
                });
                match opened {
                    Ok(file_writer) => {
                        write_json_line(&mut writer, &WorkerResponse::Ok)?;
                        serve_write_stream(&mut reader, &mut writer, file_writer)?;
                    }
                    Err(error) => write_json_line(&mut writer, &WorkerResponse::Error { error })?,
                }
            }
            WorkerRequest::WriteFileChunk { .. } | WorkerRequest::WriteFileFinish => {
                write_json_line(
                    &mut writer,
                    &WorkerResponse::Error {
                        error: FileSystemError::InvalidInput(
                            "Unexpected write stream frame without write_file_start".into(),
                        ),
                    },
                )?;
            }
        }
    }
}

fn serve_write_stream<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    mut file_writer: Box<dyn Write + Send>,
) -> io::Result<()> {
    let mut line = String::new();
    let mut write_error: Option<FileSystemError> = None;

    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: WorkerRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(error) => {
                write_json_line(
                    writer,
                    &WorkerResponse::Error {
                        error: FileSystemError::InvalidInput(format!(
                            "Invalid write stream request: {error}"
                        )),
                    },
                )?;
                return Ok(());
            }
        };
        match request {
            WorkerRequest::WriteFileChunk { data_b64 } => {
                if write_error.is_some() {
                    continue;
                }
                match BASE64.decode(data_b64) {
                    Ok(bytes) => {
                        if let Err(error) = file_writer.write_all(&bytes) {
                            write_error = Some(FileSystemError::from(error));
                        }
                    }
                    Err(error) => {
                        write_error = Some(FileSystemError::InvalidInput(format!(
                            "Invalid base64 payload: {error}"
                        )));
                    }
                }
            }
            WorkerRequest::WriteFileFinish => {
                if write_error.is_none()
                    && let Err(error) = file_writer.flush()
                {
                    write_error = Some(FileSystemError::from(error));
                }
                match write_error {
                    Some(error) => write_json_line(writer, &WorkerResponse::Error { error })?,
                    None => write_json_line(writer, &WorkerResponse::Ok)?,
                }
                return Ok(());
            }
            WorkerRequest::Shutdown => {
                write_json_line(writer, &WorkerResponse::Ok)?;
                return Ok(());
            }
            other => {
                write_json_line(
                    writer,
                    &WorkerResponse::Error {
                        error: FileSystemError::InvalidInput(format!(
                            "Unexpected request during write stream: {other:?}"
                        )),
                    },
                )?;
                return Ok(());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Client side (`WorkerBackend`)
// ---------------------------------------------------------------------------

/// Launch configuration for a [`WorkerBackend`].
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub program: PathBuf,
    pub extra_args: Vec<String>,
    pub request_timeout: Duration,
    pub list_timeout: Duration,
    pub base_capabilities: Capabilities,
}

struct WorkerProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<io::Result<String>>,
    synced_archive_passwords: HashMap<String, Option<String>>,
}

impl WorkerProcess {
    fn spawn(config: &WorkerConfig) -> Result<Self, FileSystemError> {
        let mut child = Command::new(&config.program)
            .args(&config.extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                FileSystemError::Io(format!(
                    "Could not spawn VFS worker {}: {error}",
                    config.program.display()
                ))
            })?;

        log::info!(
            target: "dae::vfs_worker",
            "Spawned VFS worker: {}",
            config.program.display()
        );

        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            FileSystemError::Internal("VFS worker stdout pipe missing".into())
        })?;

        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("dae-vfs-worker-rx".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if tx.send(Ok(line.clone())).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                FileSystemError::Internal(format!("Could not spawn VFS worker reader: {error}"))
            })?;

        Ok(Self {
            child,
            stdin,
            lines: rx,
            synced_archive_passwords: HashMap::new(),
        })
    }

    fn sync_archive_password(
        &mut self,
        path: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        let Some((target, password)) = super::super::archive_view::password_state_for_url(path)
        else {
            return Ok(());
        };
        let needs_sync = match self.synced_archive_passwords.get(&target) {
            Some(synced) => synced != &password,
            None => password.is_some(),
        };
        if !needs_sync {
            return Ok(());
        }
        self.send(&WorkerRequest::SetArchivePassword {
            target: target.clone(),
            password: password.clone(),
        })?;
        match self.recv_response(timeout, cancel)? {
            WorkerResponse::Ok => {
                self.synced_archive_passwords.insert(target, password);
                Ok(())
            }
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker password sync response: {other:?}"
            ))),
        }
    }

    fn send(&mut self, request: &WorkerRequest) -> Result<(), FileSystemError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| FileSystemError::Io("VFS worker stdin closed".into()))?;
        write_json_line(stdin, request)
            .map_err(|error| FileSystemError::Io(format!("VFS worker write failed: {error}")))
    }

    fn recv_response(
        &self,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<WorkerResponse, FileSystemError> {
        let is_current = cancel.as_is_current();
        self.recv_response_while(timeout, &is_current)?
            .ok_or_else(|| FileSystemError::Cancelled("The operation was cancelled".to_owned()))
    }

    fn recv_response_while(
        &self,
        timeout: Duration,
        is_current: &dyn Fn() -> bool,
    ) -> Result<Option<WorkerResponse>, FileSystemError> {
        let deadline = Instant::now() + timeout;
        loop {
            if !is_current() {
                return Ok(None);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(FileSystemError::Io(format!(
                    "VFS worker request timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            match self.lines.recv_timeout(remaining.min(POLL_SLICE)) {
                Ok(Ok(line)) => {
                    return serde_json::from_str(line.trim())
                        .map(Some)
                        .map_err(|error| {
                            FileSystemError::Internal(format!(
                                "Invalid VFS worker response: {error}"
                            ))
                        });
                }
                Ok(Err(error)) => {
                    return Err(FileSystemError::Io(format!(
                        "VFS worker read failed: {error}"
                    )));
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(FileSystemError::Io(
                        "VFS worker exited unexpectedly".into(),
                    ));
                }
            }
        }
    }

    fn shutdown_and_kill(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.shutdown_and_kill();
    }
}

/// [`FileSystemBackend`] proxy forwarding all operations to a child process.
pub struct WorkerBackend {
    config: WorkerConfig,
    process: Mutex<Option<WorkerProcess>>,
}

impl WorkerBackend {
    pub fn new(config: WorkerConfig) -> Self {
        Self {
            config,
            process: Mutex::new(None),
        }
    }

    fn call(
        &self,
        sync_path: Option<&str>,
        request: &WorkerRequest,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<WorkerResponse, FileSystemError> {
        cancel.check()?;
        let mut guard = self
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.config)?);
        }
        let proc = guard.as_mut().expect("worker spawned above");
        if let Some(path) = sync_path
            && let Err(error) = proc.sync_archive_password(path, self.config.request_timeout, cancel)
        {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after password sync failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }
        if let Err(error) = proc.send(request) {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after send failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }
        match proc.recv_response(timeout, cancel) {
            Ok(response) => Ok(response),
            Err(error) => {
                log::warn!(
                    target: "dae::vfs_worker",
                    "Killing VFS worker and clearing for respawn: {error}"
                );
                if let Some(mut dead) = guard.take() {
                    dead.shutdown_and_kill();
                }
                Err(error)
            }
        }
    }

    fn invalidate_archive_cache(&self, target: &Path) {
        let mut guard = self
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(proc) = guard.as_mut() else {
            return;
        };
        let req = WorkerRequest::InvalidateArchiveCache {
            target: target.to_string_lossy().into_owned(),
        };
        let ok = proc.send(&req).is_ok()
            && matches!(
                proc.recv_response(self.config.request_timeout, &CancellationToken::new()),
                Ok(WorkerResponse::Ok)
            );
        if !ok {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after archive cache invalidation failure"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
        }
    }

    fn expect_ok(
        &self,
        sync_path: Option<&str>,
        request: &WorkerRequest,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        match self.call(sync_path, request, timeout, cancel)? {
            WorkerResponse::Ok => Ok(()),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }
}

struct WorkerReadAdapter {
    process: Option<WorkerProcess>,
    timeout: Duration,
    buffer: Vec<u8>,
    position: usize,
    eof: bool,
}

impl Read for WorkerReadAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let never = CancellationToken::new();
        while self.position >= self.buffer.len() {
            if self.eof {
                return Ok(0);
            }
            let Some(proc) = self.process.as_ref() else {
                return Ok(0);
            };
            match proc.recv_response(self.timeout, &never) {
                Ok(WorkerResponse::DataChunk { data_b64 }) => {
                    self.buffer = BASE64
                        .decode(data_b64)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    self.position = 0;
                }
                Ok(WorkerResponse::Eof) => {
                    self.eof = true;
                    if let Some(mut done) = self.process.take() {
                        done.shutdown_and_kill();
                    }
                    return Ok(0);
                }
                Ok(WorkerResponse::Error { error }) => {
                    if let Some(mut done) = self.process.take() {
                        done.shutdown_and_kill();
                    }
                    return Err(io::Error::other(error.to_string()));
                }
                Ok(other) => {
                    if let Some(mut done) = self.process.take() {
                        done.shutdown_and_kill();
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Unexpected VFS read frame: {other:?}"),
                    ));
                }
                Err(error) => {
                    if let Some(mut done) = self.process.take() {
                        done.shutdown_and_kill();
                    }
                    return Err(io::Error::other(error.to_string()));
                }
            }
        }
        let count = (self.buffer.len() - self.position).min(buf.len());
        buf[..count].copy_from_slice(&self.buffer[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

struct WorkerWriteAdapter {
    process: Option<WorkerProcess>,
    timeout: Duration,
    finished: bool,
}

impl WorkerWriteAdapter {
    fn finish(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let Some(mut proc) = self.process.take() else {
            return Ok(());
        };
        proc.send(&WorkerRequest::WriteFileFinish)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let response = proc
            .recv_response(self.timeout, &CancellationToken::new())
            .map_err(|error| io::Error::other(error.to_string()))?;
        proc.shutdown_and_kill();
        match response {
            WorkerResponse::Ok => Ok(()),
            WorkerResponse::Error { error } => Err(io::Error::other(error.to_string())),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unexpected VFS write finish frame: {other:?}"),
            )),
        }
    }
}

impl Write for WorkerWriteAdapter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Some(proc) = self.process.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "VFS write stream already closed",
            ));
        };
        let data_b64 = BASE64.encode(buf);
        if let Err(error) = proc.send(&WorkerRequest::WriteFileChunk { data_b64 }) {
            self.finished = true;
            if let Some(mut dead) = self.process.take() {
                dead.shutdown_and_kill();
            }
            return Err(io::Error::other(error.to_string()));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.finish()
    }
}

impl Drop for WorkerWriteAdapter {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

impl FileSystemBackend for WorkerBackend {
    fn capabilities(&self) -> Capabilities {
        self.config.base_capabilities.with_isolated_worker(true)
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        match self.call(
            Some(path),
            &WorkerRequest::ReadDir {
                path: path.to_owned(),
            },
            self.config.list_timeout,
            &CancellationToken::new(),
        )? {
            WorkerResponse::DirectoryView { view } => Ok(view),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        if !is_current() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let mut guard = self
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.config)?);
        }
        let proc = guard.as_mut().expect("worker spawned above");
        if let Err(error) = proc.sync_archive_password(
            root,
            self.config.request_timeout,
            &CancellationToken::new(),
        ) {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after search password sync failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }
        if let Err(error) = proc.send(&WorkerRequest::Search {
            root: root.to_owned(),
            query: query.to_owned(),
            filters: filters.clone(),
        }) {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after search send failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }
        match proc.recv_response_while(self.config.list_timeout, is_current) {
            Ok(None) => {
                log::info!(
                    target: "dae::vfs_worker",
                    "Killing VFS worker after cancelled search"
                );
                if let Some(mut dead) = guard.take() {
                    dead.shutdown_and_kill();
                }
                Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                })
            }
            Ok(Some(WorkerResponse::SearchResponse { response })) => Ok(response),
            Ok(Some(WorkerResponse::Error { error })) => Err(error),
            Ok(Some(other)) => {
                if let Some(mut dead) = guard.take() {
                    dead.shutdown_and_kill();
                }
                Err(FileSystemError::Internal(format!(
                    "Unexpected VFS worker search response: {other:?}"
                )))
            }
            Err(error) => {
                log::warn!(
                    target: "dae::vfs_worker",
                    "Killing VFS worker after search error: {error}"
                );
                if let Some(mut dead) = guard.take() {
                    dead.shutdown_and_kill();
                }
                Err(error)
            }
        }
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let mut guard = self
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.config)?);
        }
        let proc = guard.as_mut().expect("worker spawned above");
        if let Err(error) = proc.sync_archive_password(path, self.config.request_timeout, cancel) {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after list_stream password sync failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }
        if let Err(error) = proc.send(&WorkerRequest::ListStream {
            path: path.to_owned(),
        }) {
            log::warn!(
                target: "dae::vfs_worker",
                "Killing VFS worker after list_stream send failure: {error}"
            );
            if let Some(mut dead) = guard.take() {
                dead.shutdown_and_kill();
            }
            return Err(error);
        }

        let deadline = Instant::now() + self.config.list_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if let Some(mut dead) = guard.take() {
                    dead.shutdown_and_kill();
                }
                return Err(FileSystemError::Io(format!(
                    "VFS worker list_stream timed out after {}ms",
                    self.config.list_timeout.as_millis()
                )));
            }
            match proc.recv_response(remaining, cancel) {
                Ok(WorkerResponse::ListHeader { header }) => {
                    if !sink.on_header(header) {
                        if let Some(mut dead) = guard.take() {
                            dead.shutdown_and_kill();
                        }
                        return Ok(());
                    }
                }
                Ok(WorkerResponse::ListBatch { entries }) => {
                    if !sink.on_batch(entries) {
                        if let Some(mut dead) = guard.take() {
                            dead.shutdown_and_kill();
                        }
                        return Ok(());
                    }
                }
                Ok(WorkerResponse::ListDone) => return Ok(()),
                Ok(WorkerResponse::Error { error }) => return Err(error),
                Ok(other) => {
                    if let Some(mut dead) = guard.take() {
                        dead.shutdown_and_kill();
                    }
                    return Err(FileSystemError::Internal(format!(
                        "Unexpected VFS worker list frame: {other:?}"
                    )));
                }
                Err(error) => {
                    if let Some(mut dead) = guard.take() {
                        dead.shutdown_and_kill();
                    }
                    return Err(error);
                }
            }
        }
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        match self.call(
            Some(path),
            &WorkerRequest::EntryName {
                path: path.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )? {
            WorkerResponse::String { value } => Ok(value),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        match self.call(
            Some(directory),
            &WorkerRequest::CreateEntry {
                directory: directory.to_owned(),
                name: name.to_owned(),
                kind,
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )? {
            WorkerResponse::String { value } => Ok(value),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        self.expect_ok(
            Some(path),
            &WorkerRequest::RenameEntry {
                path: path.to_owned(),
                new_name: new_name.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        match self.call(
            Some(path),
            &WorkerRequest::Stat {
                path: path.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )? {
            WorkerResponse::Stat { stat } => Ok(stat),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }

    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        let count = paths.len();
        let sync_path = paths.first().copied();
        let owned: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        match self.call(
            sync_path,
            &WorkerRequest::StatBatch { paths: owned },
            self.config.list_timeout,
            cancel,
        ) {
            Ok(WorkerResponse::StatBatch { results }) => results
                .into_iter()
                .map(|item| match item {
                    StatBatchItem::Ok(stat) => Ok(stat),
                    StatBatchItem::Err(error) => Err(error),
                })
                .collect(),
            Ok(WorkerResponse::Error { error }) => {
                (0..count).map(|_| Err(error.clone())).collect()
            }
            Ok(other) => {
                let err = FileSystemError::Internal(format!(
                    "Unexpected VFS worker response: {other:?}"
                ));
                (0..count).map(|_| Err(err.clone())).collect()
            }
            Err(error) => (0..count).map(|_| Err(error.clone())).collect(),
        }
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        self.expect_ok(
            Some(path),
            &WorkerRequest::Mkdir {
                path: path.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let mut proc = WorkerProcess::spawn(&self.config)?;
        if let Err(error) =
            proc.sync_archive_password(path, self.config.request_timeout, &CancellationToken::new())
        {
            proc.shutdown_and_kill();
            return Err(error);
        }
        proc.send(&WorkerRequest::ReadFile {
            path: path.to_owned(),
            chunk_size: DEFAULT_READ_CHUNK_SIZE,
        })?;
        Ok(Box::new(WorkerReadAdapter {
            process: Some(proc),
            timeout: self.config.list_timeout,
            buffer: Vec::new(),
            position: 0,
            eof: false,
        }))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let mut proc = WorkerProcess::spawn(&self.config)?;
        if let Err(error) =
            proc.sync_archive_password(path, self.config.request_timeout, &CancellationToken::new())
        {
            proc.shutdown_and_kill();
            return Err(error);
        }
        proc.send(&WorkerRequest::WriteFileStart {
            path: path.to_owned(),
            offset: None,
        })?;
        match proc.recv_response(self.config.request_timeout, &CancellationToken::new())? {
            WorkerResponse::Ok => Ok(Box::new(WorkerWriteAdapter {
                process: Some(proc),
                timeout: self.config.list_timeout,
                finished: false,
            })),
            WorkerResponse::Error { error } => {
                proc.shutdown_and_kill();
                Err(error)
            }
            other => {
                proc.shutdown_and_kill();
                Err(FileSystemError::Internal(format!(
                    "Unexpected VFS worker response: {other:?}"
                )))
            }
        }
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let mut proc = WorkerProcess::spawn(&self.config)?;
        if let Err(error) =
            proc.sync_archive_password(path, self.config.request_timeout, &CancellationToken::new())
        {
            proc.shutdown_and_kill();
            return Err(error);
        }
        proc.send(&WorkerRequest::WriteFileStart {
            path: path.to_owned(),
            offset: Some(offset),
        })?;
        match proc.recv_response(self.config.request_timeout, &CancellationToken::new())? {
            WorkerResponse::Ok => Ok(Box::new(WorkerWriteAdapter {
                process: Some(proc),
                timeout: self.config.list_timeout,
                finished: false,
            })),
            WorkerResponse::Error { error } => {
                proc.shutdown_and_kill();
                Err(error)
            }
            other => {
                proc.shutdown_and_kill();
                Err(FileSystemError::Internal(format!(
                    "Unexpected VFS worker response: {other:?}"
                )))
            }
        }
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        self.expect_ok(
            Some(path),
            &WorkerRequest::Remove {
                path: path.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        self.expect_ok(
            Some(source),
            &WorkerRequest::RenameTo {
                source: source.to_owned(),
                destination: destination.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        self.expect_ok(
            Some(source),
            &WorkerRequest::ServerSideCopy {
                source: source.to_owned(),
                destination: destination.to_owned(),
            },
            self.config.list_timeout,
            cancel,
        )
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        match self.call(
            Some(path),
            &WorkerRequest::Properties {
                path: path.to_owned(),
            },
            self.config.request_timeout,
            &CancellationToken::new(),
        )? {
            WorkerResponse::Properties { properties } => Ok(properties),
            WorkerResponse::Error { error } => Err(error),
            other => Err(FileSystemError::Internal(format!(
                "Unexpected VFS worker response: {other:?}"
            ))),
        }
    }
}
