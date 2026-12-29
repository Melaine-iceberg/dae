//! Composable middleware layers for [`FileSystemBackend`] (inspired by Apache
//! OpenDAL's `Layer` architecture).
//!
//! Each layer wraps a [`SharedBackend`] and explicitly delegates every trait
//! method so capabilities, streaming listings, resumable writes, server-side
//! copies, and property editing remain intact across any stack depth.

use super::super::progress::FileOperationProgressReporterTrait;
use super::super::search::SearchFilters;
use super::super::transfer_control::TransferControl;
use super::error::FileSystemError;
use super::types::{
    DirectoryEntry, DirectoryView, EntryStat, FileProperties, NewEntryKind, PropertyChanges,
    RecursivePropertyUpdateOutcome, SearchResponse,
};
use super::url::Scheme;
use super::{
    CancellationToken, Capabilities, FileSystemBackend, ListStreamHeader, ListStreamSink,
    SharedBackend,
};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::thread;
use std::time::{Duration, Instant};

/// A composable middleware decorator over a [`SharedBackend`].
pub trait Layer: Send + Sync {
    fn layer(&self, inner: SharedBackend) -> SharedBackend;
}

/// Fluent builder for stacking [`Layer`] decorators onto a backend.
///
/// Layers are applied inside-out: calling `.layer(A).layer(B)` executes `B` on
/// the outside and `A` around the inner backend.
pub struct BackendStack {
    backend: SharedBackend,
}

impl BackendStack {
    pub fn new(backend: SharedBackend) -> Self {
        Self { backend }
    }

    pub fn layer<L: Layer>(mut self, layer: L) -> Self {
        self.backend = layer.layer(self.backend);
        self
    }

    pub fn finish(self) -> SharedBackend {
        self.backend
    }
}

// ---------------------------------------------------------------------------
// ErrorContextLayer
// ---------------------------------------------------------------------------

type ErrorAnnotator =
    Arc<dyn Fn(&str, &[&str], FileSystemError) -> FileSystemError + Send + Sync>;

/// Decorates backend errors with `[<label> <op>]` context while preserving
/// [`FileSystemError`] variants and leaving `fs.*` UI i18n keys untouched.
#[derive(Clone)]
pub struct ErrorContextLayer {
    label: String,
    annotator: Option<ErrorAnnotator>,
}

impl ErrorContextLayer {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            annotator: None,
        }
    }

    pub fn for_scheme(scheme: Scheme) -> Self {
        let label = match scheme {
            Scheme::Ftp | Scheme::Ftps => "ftp",
            Scheme::WebDav | Scheme::WebDavS => "webdav",
            other => other.as_str(),
        };
        Self::new(label)
    }

    pub fn with_annotator<F>(mut self, annotator: F) -> Self
    where
        F: Fn(&str, &[&str], FileSystemError) -> FileSystemError + Send + Sync + 'static,
    {
        self.annotator = Some(Arc::new(annotator));
        self
    }
}

impl Layer for ErrorContextLayer {
    fn layer(&self, inner: SharedBackend) -> SharedBackend {
        Arc::new(ErrorContextBackend {
            inner,
            label: self.label.clone(),
            annotator: self.annotator.clone(),
        })
    }
}

struct ErrorContextBackend {
    inner: SharedBackend,
    label: String,
    annotator: Option<ErrorAnnotator>,
}

impl ErrorContextBackend {
    fn wrap(&self, op: &str, paths: &[&str], error: FileSystemError) -> FileSystemError {
        let error = match &self.annotator {
            Some(annotator) => annotator(op, paths, error),
            None => error,
        };
        let prefix = format!("[{} ", self.label);
        map_error_message(error, |msg| {
            // Keep UI translation keys and already-tagged errors intact.
            if msg.starts_with("fs.") || msg.contains("fs.") || msg.starts_with(&prefix) {
                msg
            } else {
                format!("[{} {op}] {msg}", self.label)
            }
        })
    }
}

fn map_error_message(
    error: FileSystemError,
    transform: impl FnOnce(String) -> String,
) -> FileSystemError {
    match error {
        FileSystemError::NotFound(m) => FileSystemError::NotFound(transform(m)),
        FileSystemError::PermissionDenied(m) => FileSystemError::PermissionDenied(transform(m)),
        FileSystemError::NotDirectory(m) => FileSystemError::NotDirectory(transform(m)),
        FileSystemError::Io(m) => FileSystemError::Io(transform(m)),
        FileSystemError::AlreadyExists(m) => FileSystemError::AlreadyExists(transform(m)),
        FileSystemError::InvalidInput(m) => FileSystemError::InvalidInput(transform(m)),
        FileSystemError::WrongPassword(m) => FileSystemError::WrongPassword(transform(m)),
        FileSystemError::Unsupported(m) => FileSystemError::Unsupported(transform(m)),
        FileSystemError::Cancelled(m) => FileSystemError::Cancelled(transform(m)),
        FileSystemError::Internal(m) => FileSystemError::Internal(transform(m)),
    }
}

impl FileSystemBackend for ErrorContextBackend {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        self.inner
            .read_dir(path)
            .map_err(|e| self.wrap("read_dir", &[path], e))
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        self.inner
            .list_stream(path, cancel, sink)
            .map_err(|e| self.wrap("list_stream", &[path], e))
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        self.inner
            .entry_name(path)
            .map_err(|e| self.wrap("entry_name", &[path], e))
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        self.inner
            .create_entry(directory, name, kind)
            .map_err(|e| self.wrap("create_entry", &[directory, name], e))
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        self.inner
            .rename_entry(path, new_name)
            .map_err(|e| self.wrap("rename_entry", &[path, new_name], e))
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        self.inner
            .search(root, query, filters, is_current)
            .map_err(|e| self.wrap("search", &[root], e))
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        self.inner
            .stat(path)
            .map_err(|e| self.wrap("stat", &[path], e))
    }

    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        self.inner
            .stat_batch(paths, cancel)
            .into_iter()
            .zip(paths.iter())
            .map(|(res, path)| res.map_err(|e| self.wrap("stat", &[*path], e)))
            .collect()
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        self.inner
            .mkdir(path)
            .map_err(|e| self.wrap("mkdir", &[path], e))
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        self.inner
            .open_read(path)
            .map_err(|e| self.wrap("open_read", &[path], e))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.inner
            .open_write(path)
            .map_err(|e| self.wrap("open_write", &[path], e))
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.inner
            .open_write_at(path, offset)
            .map_err(|e| self.wrap("open_write_at", &[path], e))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        self.inner
            .remove(path)
            .map_err(|e| self.wrap("remove", &[path], e))
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        self.inner
            .rename_to(source, destination)
            .map_err(|e| self.wrap("rename_to", &[source, destination], e))
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        self.inner
            .server_side_copy(source, destination, cancel)
            .map_err(|e| self.wrap("server_side_copy", &[source, destination], e))
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        self.inner
            .properties(path)
            .map_err(|e| self.wrap("properties", &[path], e))
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        self.inner
            .update_properties(path, changes)
            .map_err(|e| self.wrap("update_properties", &[path], e))
    }

    fn update_properties_recursive(
        &self,
        path: &str,
        changes: &PropertyChanges,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        self.inner
            .update_properties_recursive(path, changes, progress)
            .map_err(|e| self.wrap("update_properties_recursive", &[path], e))
    }
}

// ---------------------------------------------------------------------------
// RetryLayer
// ---------------------------------------------------------------------------

const RETRY_SLEEP_SLICE: Duration = Duration::from_millis(25);

/// Backoff configuration for [`RetryLayer`].
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_retries: usize,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub backoff_factor: f64,
    /// When `false` (the default), only read and idempotent operations are
    /// retried automatically.
    pub retry_writes: bool,
}

impl RetryPolicy {
    pub fn remote_default() -> Self {
        Self {
            max_retries: 2,
            initial_backoff: Duration::from_millis(150),
            max_backoff: Duration::from_secs(2),
            backoff_factor: 2.0,
            retry_writes: false,
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::remote_default()
    }
}

/// Retries transient [`FileSystemError::Io`] errors with exponential backoff.
#[derive(Debug, Clone)]
pub struct RetryLayer {
    policy: RetryPolicy,
}

impl RetryLayer {
    pub fn new(policy: RetryPolicy) -> Self {
        Self { policy }
    }
}

impl Layer for RetryLayer {
    fn layer(&self, inner: SharedBackend) -> SharedBackend {
        Arc::new(RetryBackend {
            inner,
            policy: self.policy.clone(),
        })
    }
}

struct RetryBackend {
    inner: SharedBackend,
    policy: RetryPolicy,
}

impl RetryBackend {
    fn is_retryable(error: &FileSystemError) -> bool {
        matches!(error, FileSystemError::Io(_))
    }

    fn backoff_for(&self, attempt: usize) -> Duration {
        let factor = self.policy.backoff_factor.max(1.0).powi(attempt as i32);
        let secs = self.policy.initial_backoff.as_secs_f64() * factor;
        Duration::from_secs_f64(secs).min(self.policy.max_backoff)
    }

    fn sleep_cancellable(delay: Duration, cancel: &CancellationToken) -> Result<(), FileSystemError> {
        let deadline = Instant::now() + delay;
        loop {
            cancel.check()?;
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            thread::sleep((deadline - now).min(RETRY_SLEEP_SLICE));
        }
    }

    fn run_read<T>(
        &self,
        cancel: &CancellationToken,
        mut op: impl FnMut() -> Result<T, FileSystemError>,
    ) -> Result<T, FileSystemError> {
        let mut attempt = 0;
        loop {
            cancel.check()?;
            match op() {
                Ok(value) => return Ok(value),
                Err(error) if Self::is_retryable(&error) && attempt < self.policy.max_retries => {
                    Self::sleep_cancellable(self.backoff_for(attempt), cancel)?;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn run_write<T>(
        &self,
        mut op: impl FnMut() -> Result<T, FileSystemError>,
    ) -> Result<T, FileSystemError> {
        if !self.policy.retry_writes {
            return op();
        }
        let never = CancellationToken::new();
        self.run_read(&never, op)
    }
}

struct TrackingSink<'a> {
    inner: &'a mut dyn ListStreamSink,
    header_sent: bool,
    emitted_batch: bool,
}

impl ListStreamSink for TrackingSink<'_> {
    fn on_header(&mut self, header: ListStreamHeader) -> bool {
        if self.header_sent {
            return true;
        }
        self.header_sent = true;
        self.inner.on_header(header)
    }

    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
        if !entries.is_empty() {
            self.emitted_batch = true;
        }
        self.inner.on_batch(entries)
    }
}

impl FileSystemBackend for RetryBackend {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        let never = CancellationToken::new();
        self.run_read(&never, || self.inner.read_dir(path))
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        let mut header_sent = false;
        let mut attempt = 0;
        loop {
            cancel.check()?;
            let mut tracker = TrackingSink {
                inner: sink,
                header_sent,
                emitted_batch: false,
            };
            let result = self.inner.list_stream(path, cancel, &mut tracker);
            header_sent = tracker.header_sent;
            let emitted_batch = tracker.emitted_batch;
            match result {
                Ok(()) => return Ok(()),
                Err(error)
                    if !emitted_batch
                        && Self::is_retryable(&error)
                        && attempt < self.policy.max_retries =>
                {
                    Self::sleep_cancellable(self.backoff_for(attempt), cancel)?;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        let never = CancellationToken::new();
        self.run_read(&never, || self.inner.entry_name(path))
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        self.run_write(|| self.inner.create_entry(directory, name, kind))
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        self.run_write(|| self.inner.rename_entry(path, new_name))
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        self.inner.search(root, query, filters, is_current)
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let never = CancellationToken::new();
        self.run_read(&never, || self.inner.stat(path))
    }

    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        let mut results = self.inner.stat_batch(paths, cancel);
        for (slot, path) in results.iter_mut().zip(paths.iter()) {
            let needs_retry = matches!(slot, Err(error) if Self::is_retryable(error));
            if needs_retry {
                let mut attempt = 0;
                loop {
                    if let Err(cancelled) = cancel.check() {
                        *slot = Err(cancelled);
                        break;
                    }
                    if attempt >= self.policy.max_retries {
                        break;
                    }
                    if let Err(cancelled) =
                        Self::sleep_cancellable(self.backoff_for(attempt), cancel)
                    {
                        *slot = Err(cancelled);
                        break;
                    }
                    attempt += 1;
                    match self.inner.stat(path) {
                        Ok(stat) => {
                            *slot = Ok(stat);
                            break;
                        }
                        Err(error) if Self::is_retryable(&error) => {
                            *slot = Err(error);
                        }
                        Err(error) => {
                            *slot = Err(error);
                            break;
                        }
                    }
                }
            }
        }
        results
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        self.run_write(|| self.inner.mkdir(path))
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let never = CancellationToken::new();
        self.run_read(&never, || self.inner.open_read(path))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.run_write(|| self.inner.open_write(path))
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.run_write(|| self.inner.open_write_at(path, offset))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        self.run_write(|| self.inner.remove(path))
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        self.run_write(|| self.inner.rename_to(source, destination))
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        self.run_read(cancel, || {
            self.inner.server_side_copy(source, destination, cancel)
        })
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        let never = CancellationToken::new();
        self.run_read(&never, || self.inner.properties(path))
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        self.inner.update_properties(path, changes)
    }

    fn update_properties_recursive(
        &self,
        path: &str,
        changes: &PropertyChanges,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        self.inner
            .update_properties_recursive(path, changes, progress)
    }
}

// ---------------------------------------------------------------------------
// TimeoutLayer
// ---------------------------------------------------------------------------

const TIMEOUT_POLL_SLICE: Duration = Duration::from_millis(50);

/// Wall-clock deadline policy for [`TimeoutLayer`].
#[derive(Debug, Clone, Copy)]
pub struct TimeoutPolicy {
    pub metadata_timeout: Duration,
    pub list_timeout: Duration,
    pub io_open_timeout: Duration,
}

impl TimeoutPolicy {
    pub const fn remote_default() -> Self {
        Self {
            metadata_timeout: Duration::from_secs(30),
            list_timeout: Duration::from_secs(60),
            io_open_timeout: Duration::from_secs(45),
        }
    }
}

impl Default for TimeoutPolicy {
    fn default() -> Self {
        Self::remote_default()
    }
}

/// Enforces hard wall-clock deadlines on blocking VFS calls by running them
/// on a helper thread and polling a bounded channel against the deadline and
/// [`CancellationToken`].
#[derive(Debug, Clone, Copy)]
pub struct TimeoutLayer {
    policy: TimeoutPolicy,
}

impl TimeoutLayer {
    pub fn new(policy: TimeoutPolicy) -> Self {
        Self { policy }
    }
}

impl Layer for TimeoutLayer {
    fn layer(&self, inner: SharedBackend) -> SharedBackend {
        Arc::new(TimeoutBackend {
            inner,
            policy: self.policy,
        })
    }
}

struct TimeoutBackend {
    inner: SharedBackend,
    policy: TimeoutPolicy,
}

impl TimeoutBackend {
    fn run_with_timeout<T: Send + 'static>(
        &self,
        op: &str,
        path: &str,
        timeout: Duration,
        cancel: &CancellationToken,
        task: impl FnOnce(CancellationToken) -> Result<T, FileSystemError> + Send + 'static,
    ) -> Result<T, FileSystemError> {
        cancel.check()?;
        let child_cancel = cancel.child();
        let worker_cancel = child_cancel.clone();
        let (tx, rx) = sync_channel(1);
        thread::Builder::new()
            .name("dae-vfs-timeout".into())
            .spawn(move || {
                let result = task(worker_cancel);
                let _ = tx.send(result);
            })
            .map_err(|error| {
                FileSystemError::Internal(format!("Could not spawn timeout worker: {error}"))
            })?;

        let deadline = Instant::now() + timeout;
        loop {
            if let Err(cancelled) = cancel.check() {
                child_cancel.cancel();
                return Err(cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                child_cancel.cancel();
                return Err(FileSystemError::Io(format!(
                    "VFS operation timed out after {}ms ({op}: {path})",
                    timeout.as_millis()
                )));
            }
            match rx.recv_timeout(remaining.min(TIMEOUT_POLL_SLICE)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(FileSystemError::Internal(format!(
                        "VFS timeout worker exited unexpectedly ({op}: {path})"
                    )));
                }
            }
        }
    }
}

enum TimeoutStreamMessage {
    Header(ListStreamHeader),
    Batch(Vec<DirectoryEntry>),
    Done(Result<(), FileSystemError>),
}

struct ChannelStreamSink {
    tx: std::sync::mpsc::SyncSender<TimeoutStreamMessage>,
}

impl ListStreamSink for ChannelStreamSink {
    fn on_header(&mut self, header: ListStreamHeader) -> bool {
        self.tx.send(TimeoutStreamMessage::Header(header)).is_ok()
    }

    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
        self.tx.send(TimeoutStreamMessage::Batch(entries)).is_ok()
    }
}

impl FileSystemBackend for TimeoutBackend {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "read_dir",
            path,
            self.policy.list_timeout,
            &CancellationToken::new(),
            move |_| inner.read_dir(&owned),
        )
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let child_cancel = cancel.child();
        let worker_cancel = child_cancel.clone();
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        let (tx, rx) = sync_channel(4);
        thread::Builder::new()
            .name("dae-vfs-timeout".into())
            .spawn(move || {
                let mut bridge = ChannelStreamSink { tx: tx.clone() };
                let result = inner.list_stream(&owned, &worker_cancel, &mut bridge);
                let _ = tx.send(TimeoutStreamMessage::Done(result));
            })
            .map_err(|error| {
                FileSystemError::Internal(format!("Could not spawn timeout worker: {error}"))
            })?;

        let timeout = self.policy.list_timeout;
        let deadline = Instant::now() + timeout;
        loop {
            if let Err(cancelled) = cancel.check() {
                child_cancel.cancel();
                return Err(cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                child_cancel.cancel();
                return Err(FileSystemError::Io(format!(
                    "VFS operation timed out after {}ms (list_stream: {path})",
                    timeout.as_millis()
                )));
            }
            match rx.recv_timeout(remaining.min(TIMEOUT_POLL_SLICE)) {
                Ok(TimeoutStreamMessage::Header(header)) => {
                    if !sink.on_header(header) {
                        child_cancel.cancel();
                        return Ok(());
                    }
                }
                Ok(TimeoutStreamMessage::Batch(entries)) => {
                    if !sink.on_batch(entries) {
                        child_cancel.cancel();
                        return Ok(());
                    }
                }
                Ok(TimeoutStreamMessage::Done(result)) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(FileSystemError::Internal(format!(
                        "VFS timeout worker exited unexpectedly (list_stream: {path})"
                    )));
                }
            }
        }
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "entry_name",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.entry_name(&owned),
        )
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let dir = directory.to_owned();
        let entry = name.to_owned();
        self.run_with_timeout(
            "create_entry",
            directory,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.create_entry(&dir, &entry, kind),
        )
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        let name = new_name.to_owned();
        self.run_with_timeout(
            "rename_entry",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.rename_entry(&owned, &name),
        )
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        self.inner.search(root, query, filters, is_current)
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "stat",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.stat(&owned),
        )
    }

    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        let inner = Arc::clone(&self.inner);
        let owned: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        let count = owned.len();
        let outcome = self.run_with_timeout(
            "stat_batch",
            paths.first().copied().unwrap_or(""),
            self.policy.list_timeout,
            cancel,
            move |worker_cancel| {
                let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
                Ok(inner.stat_batch(&refs, &worker_cancel))
            },
        );
        match outcome {
            Ok(results) => results,
            Err(error) => (0..count).map(|_| Err(error.clone())).collect(),
        }
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "mkdir",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.mkdir(&owned),
        )
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "open_read",
            path,
            self.policy.io_open_timeout,
            &CancellationToken::new(),
            move |_| inner.open_read(&owned),
        )
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "open_write",
            path,
            self.policy.io_open_timeout,
            &CancellationToken::new(),
            move |_| inner.open_write(&owned),
        )
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "open_write_at",
            path,
            self.policy.io_open_timeout,
            &CancellationToken::new(),
            move |_| inner.open_write_at(&owned, offset),
        )
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "remove",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.remove(&owned),
        )
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let src = source.to_owned();
        let dst = destination.to_owned();
        self.run_with_timeout(
            "rename_to",
            source,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.rename_to(&src, &dst),
        )
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let src = source.to_owned();
        let dst = destination.to_owned();
        self.run_with_timeout(
            "server_side_copy",
            source,
            self.policy.list_timeout,
            cancel,
            move |worker_cancel| inner.server_side_copy(&src, &dst, &worker_cancel),
        )
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        self.run_with_timeout(
            "properties",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.properties(&owned),
        )
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        let inner = Arc::clone(&self.inner);
        let owned = path.to_owned();
        let owned_changes = changes.clone();
        self.run_with_timeout(
            "update_properties",
            path,
            self.policy.metadata_timeout,
            &CancellationToken::new(),
            move |_| inner.update_properties(&owned, &owned_changes),
        )
    }

    fn update_properties_recursive(
        &self,
        path: &str,
        changes: &PropertyChanges,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        self.inner
            .update_properties_recursive(path, changes, progress)
    }
}

// ---------------------------------------------------------------------------
// RateLimitLayer
// ---------------------------------------------------------------------------

/// Throttles `open_read`, `open_write`, and `open_write_at` byte streams using
/// a shared [`TransferControl`] token bucket.
///
/// Not attached by default in `vfs::decorate_remote` because `transfer.rs`
/// already meters its streaming pipeline against `progress.control()`.
#[derive(Clone)]
pub struct RateLimitLayer {
    control: Arc<TransferControl>,
}

impl RateLimitLayer {
    pub fn new(control: Arc<TransferControl>) -> Self {
        Self { control }
    }

    pub fn bytes_per_second(rate: u64) -> Self {
        Self {
            control: Arc::new(TransferControl::new(Some(rate))),
        }
    }
}

impl Layer for RateLimitLayer {
    fn layer(&self, inner: SharedBackend) -> SharedBackend {
        Arc::new(RateLimitBackend {
            inner,
            control: Arc::clone(&self.control),
        })
    }
}

struct RateLimitBackend {
    inner: SharedBackend,
    control: Arc<TransferControl>,
}

fn map_control_io_error(error: FileSystemError) -> io::Error {
    match error {
        FileSystemError::Cancelled(msg) => io::Error::new(io::ErrorKind::Interrupted, msg),
        other => io::Error::other(other.to_string()),
    }
}

struct ThrottledReader {
    inner: Box<dyn Read + Send>,
    control: Arc<TransferControl>,
}

impl Read for ThrottledReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.control.gate().map_err(map_control_io_error)?;
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.control
                .advance(n as u64)
                .map_err(map_control_io_error)?;
        }
        Ok(n)
    }
}

struct ThrottledWriter {
    inner: Box<dyn Write + Send>,
    control: Arc<TransferControl>,
}

impl Write for ThrottledWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.control.gate().map_err(map_control_io_error)?;
        let n = self.inner.write(buf)?;
        if n > 0 {
            self.control
                .advance(n as u64)
                .map_err(map_control_io_error)?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl FileSystemBackend for RateLimitBackend {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        self.inner.read_dir(path)
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        self.inner.list_stream(path, cancel, sink)
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        self.inner.entry_name(path)
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        self.inner.create_entry(directory, name, kind)
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        self.inner.rename_entry(path, new_name)
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        self.inner.search(root, query, filters, is_current)
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        self.inner.stat(path)
    }

    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        self.inner.stat_batch(paths, cancel)
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        self.inner.mkdir(path)
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let inner = self.inner.open_read(path)?;
        Ok(Box::new(ThrottledReader {
            inner,
            control: Arc::clone(&self.control),
        }))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let inner = self.inner.open_write(path)?;
        Ok(Box::new(ThrottledWriter {
            inner,
            control: Arc::clone(&self.control),
        }))
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let inner = self.inner.open_write_at(path, offset)?;
        Ok(Box::new(ThrottledWriter {
            inner,
            control: Arc::clone(&self.control),
        }))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        self.inner.remove(path)
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        self.inner.rename_to(source, destination)
    }

    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        self.inner.server_side_copy(source, destination, cancel)
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        self.inner.properties(path)
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        self.inner.update_properties(path, changes)
    }

    fn update_properties_recursive(
        &self,
        path: &str,
        changes: &PropertyChanges,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        self.inner
            .update_properties_recursive(path, changes, progress)
    }
}
