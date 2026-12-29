mod cancellation;
mod capabilities;
pub mod layer;
mod stream;
#[cfg(test)]
mod tests;
pub mod worker;

pub use cancellation::CancellationToken;
pub use capabilities::Capabilities;
pub use layer::{
    BackendStack, ErrorContextLayer, Layer, RateLimitLayer, RetryLayer, RetryPolicy, TimeoutLayer,
    TimeoutPolicy,
};
pub use stream::{ListStreamHeader, ListStreamSink, VecListSink};

use super::cloud;
use super::error::{self, FileSystemError};
use super::ftp;
use super::local::LocalBackend;
use super::progress::FileOperationProgressReporterTrait;
use super::s3;
use super::sftp;
use super::smb;
use super::types::{
    self, DirectoryView, EntryStat, FileProperties, NewEntryKind, PropertyChanges,
    RecursivePropertyUpdateOutcome, SearchResponse,
};
use super::url::{self, EntryUrl, Scheme};
use super::webdav;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::LazyLock;

/// A backend handle shared between the command layer, the transfer engine,
/// and per-connection session caches.
pub type SharedBackend = Arc<dyn FileSystemBackend>;

/// Resolves the concrete in-process backend for `path`, bypassing out-of-process
/// worker isolation. Used directly by `--vfs-worker` subprocesses so they never
/// recurse into another worker.
pub fn resolve_raw(path: &str) -> Result<SharedBackend, FileSystemError> {
    static LOCAL: LazyLock<SharedBackend> = LazyLock::new(|| Arc::new(LocalBackend));

    let url = EntryUrl::parse(path)?;
    match url.scheme() {
        Scheme::Local => Ok(Arc::clone(&LOCAL)),
        Scheme::Smb => smb::open_backend(&url),
        Scheme::Sftp => sftp::open_backend(&url),
        // Both spellings reach the FTP backend; `ftps` is the one that
        // negotiates TLS, decided by the scheme the URL spelled.
        Scheme::Ftp | Scheme::Ftps => ftp::open_backend(&url),
        Scheme::WebDav | Scheme::WebDavS => webdav::open_backend(&url),
        Scheme::Cloud => cloud::open_backend(&url),
        Scheme::S3 => s3::open_backend(&url),
        // A view inside one archive file on the local disk.
        Scheme::Archive => super::archive_view::open_backend(&url),
    }
}

/// Returns the backend that serves `path`, parsed once into an
/// [`EntryUrl`]: the local backend is static, network schemes open (or
/// reuse) a session through their backend module, and schemes enabled for
/// worker isolation return a cached [`worker::WorkerBackend`].
pub fn resolve(path: &str) -> Result<SharedBackend, FileSystemError> {
    let url = EntryUrl::parse(path)?;
    if url.scheme() != Scheme::Local && worker::is_scheme_isolated(url.scheme()) {
        return worker::resolve_isolated(&url);
    }
    resolve_raw(path)
}

/// Wraps a newly created remote backend in the standard middleware stack
/// (transient `Io` retry + scheme-scoped error context). Callers wrap ONCE
/// before storing in their session cache so `Arc::ptr_eq` identity stays
/// stable across `vfs::resolve` calls.
pub(crate) fn decorate_remote(scheme: Scheme, backend: SharedBackend) -> SharedBackend {
    BackendStack::new(backend)
        .layer(RetryLayer::new(RetryPolicy::remote_default()))
        .layer(ErrorContextLayer::for_scheme(scheme))
        .finish()
}

/// Returns capability metadata for `path` without opening a network session.
pub fn capabilities_for_path(path: &str) -> Result<Capabilities, FileSystemError> {
    let url = EntryUrl::parse(path)?;
    let scheme = url.scheme();
    let mut caps = match scheme {
        Scheme::Archive => {
            Capabilities::archive(super::archive_view::is_writable_archive_path(path))
        }
        other => Capabilities::for_scheme(other),
    };
    if scheme != Scheme::Local && worker::is_scheme_isolated(scheme) {
        caps = caps.with_isolated_worker(true);
    }
    Ok(caps)
}

/// The scheme serving `path`, without parsing anything else.
pub fn scheme_of(path: &str) -> Result<Scheme, FileSystemError> {
    EntryUrl::parse(path).map(|url| url.scheme())
}

/// True when `path` addresses the local disk rather than a remote scheme.
/// A path that does not parse is not local — an unknown scheme is the
/// usual cause, and the caller will hear the error at `resolve`.
pub fn is_local_path(path: &str) -> bool {
    scheme_of(path).is_ok_and(|scheme| scheme == Scheme::Local)
}

/// One storage protocol implementation behind the explorer's path strings.
///
/// All methods are blocking; commands run them on the async runtime's blocking
/// threads. Backends only implement single-server operations; tree-shaped
/// transfers (copy/move/delete across directories and backends) are composed
/// by the generic engine in `transfer.rs` from the primitive methods below.
pub trait FileSystemBackend: Send + Sync {
    /// Declares what operations this backend supports natively.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            ..Capabilities::default()
        }
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError>;

    /// Lists `path` incrementally, delivering header and entry batches to
    /// `sink` while respecting `cancel`.
    ///
    /// The default falls back to [`Self::read_dir`] and delivers all entries
    /// in a single batch.
    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let view = self.read_dir(path)?;
        cancel.check()?;
        if !sink.on_header(ListStreamHeader {
            path: view.path,
            breadcrumbs: view.breadcrumbs,
        }) {
            return Ok(());
        }
        if !view.entries.is_empty() {
            let _ = sink.on_batch(view.entries);
        }
        Ok(())
    }

    /// Display name of the entry at `path`. Defaults to the final path
    /// segment; backends whose segments are opaque ids (cloud storage)
    /// resolve the real name instead, so cross-backend transfers name
    /// destination entries correctly.
    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        super::transfer::last_segment(path)
            .map(str::to_owned)
            .ok_or_else(|| {
                FileSystemError::InvalidInput(format!(
                    "The root of a volume has no entry name: {path}"
                ))
            })
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError>;

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError>;

    /// Recursive name search is a local-disk feature. A network backend has
    /// no index to answer it, and walking the tree would issue unbounded
    /// round trips, so every non-local backend inherits this rejection.
    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &super::search::SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        let _ = (root, query, filters, is_current);
        Err(FileSystemError::InvalidInput("fs.search_local_only".into()))
    }

    // -- Primitive operations for the generic cross-backend transfer engine --

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError>;

    /// Stats multiple paths in order, honoring `cancel` between entries.
    fn stat_batch(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
    ) -> Vec<Result<EntryStat, FileSystemError>> {
        let mut results = Vec::with_capacity(paths.len());
        for path in paths {
            if let Err(error) = cancel.check() {
                results.push(Err(error));
                continue;
            }
            results.push(self.stat(path));
        }
        results
    }

    /// Creates a directory; parents must already exist.
    fn mkdir(&self, path: &str) -> Result<(), FileSystemError>;

    /// Opens a file for reading as a byte stream.
    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError>;
    /// Creates (or truncates) a file for sequential writing.
    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError>;

    /// Opens (or creates) `path` with the writer positioned at `offset`,
    /// keeping what is already there. The byte-level resume writes the
    /// remainder of a partial destination through this. A backend that
    /// cannot position a writer inherits the default, and the engine falls
    /// back to copying the whole file.
    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let _ = offset;
        Err(FileSystemError::Unsupported(format!(
            "This storage backend does not support resuming a partial file: {path}"
        )))
    }

    /// Deletes a file or an empty directory.
    fn remove(&self, path: &str) -> Result<(), FileSystemError>;

    /// Moves an entry to another path on the same backend when the protocol
    /// supports it; the engine falls back to copy + delete on failure.
    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError>;

    /// Copies a single file within the same backend without streaming bytes
    /// through the client (for example S3 `CopyObject` or WebDAV `COPY`).
    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        Err(FileSystemError::Unsupported(format!(
            "This storage backend does not support server-side copy: {source} -> {destination}"
        )))
    }

    // -- Properties (permissions / ownership / attributes) --

    /// Full metadata for the properties dialog. Backends without a
    /// permission model inherit the default, which degrades to a view-only
    /// [`FileProperties`] built from [`FileSystemBackend::stat`].
    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        let stat = self.stat(path)?;
        Ok(FileProperties::basic(path, stat))
    }

    /// Applies permission/ownership/attribute edits. Fields left as `None`
    /// keep their current value. The default rejects every change for
    /// backends without a permission model.
    fn update_properties(
        &self,
        path: &str,
        _changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        Err(FileSystemError::Unsupported(format!(
            "This storage backend does not support editing properties: {path}"
        )))
    }

    /// Applies property edits to a directory and everything beneath it.
    /// Progress is reported through `progress`; the outcome separates
    /// successful entries from failures so the UI can surface partial
    /// success. The default rejects the operation.
    fn update_properties_recursive(
        &self,
        path: &str,
        _changes: &PropertyChanges,
        _progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
        Err(FileSystemError::Unsupported(format!(
            "This storage backend does not support editing properties: {path}"
        )))
    }
}
