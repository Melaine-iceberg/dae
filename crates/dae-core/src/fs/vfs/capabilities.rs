//! Explicit capability descriptors for storage backends.
//!
//! Upper layers (transfer engine, listing pipeline, properties UI, trash) can
//! query [`Capabilities`] instead of scattering `is_local_path` checks or
//! relying on trial-and-error `Unsupported` fallbacks.

use super::url::Scheme;
use serde::{Deserialize, Serialize};

/// What operations a storage backend supports natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// True when entries live directly on the local filesystem.
    pub is_local: bool,
    pub read: bool,
    pub write: bool,
    pub rename: bool,
    pub delete: bool,
    /// Supports positioned writes (`open_write_at`) for byte-level resume.
    pub resumable_write: bool,
    /// Supports copying a single file within the same backend without
    /// streaming bytes through the client (`server_side_copy`).
    pub server_side_copy: bool,
    /// `list_stream` emits entries incrementally rather than in one shot.
    pub stream_list: bool,
    /// Supports `search(...)` (possibly via generic tree walk).
    pub search: bool,
    /// Supports OS-level change notifications instead of polling.
    pub native_watch: bool,
    /// Supports editing permissions / ownership / attributes.
    pub edit_properties: bool,
    /// Supports recursive property updates with progress reporting.
    pub edit_properties_recursive: bool,
    /// Supports moving entries to the OS trash / recycle bin.
    pub trash: bool,
    /// Provides a native or optimized `stat_batch` implementation.
    pub batch_stat: bool,
    /// True when operations are executed inside an isolated `--vfs-worker`
    /// subprocess instead of the main shell process.
    pub isolated_worker: bool,
}

impl Capabilities {
    /// Full capability set of the local disk backend.
    pub const fn local() -> Self {
        Self {
            is_local: true,
            read: true,
            write: true,
            rename: true,
            delete: true,
            resumable_write: true,
            server_side_copy: true,
            stream_list: true,
            search: true,
            native_watch: true,
            edit_properties: true,
            edit_properties_recursive: true,
            trash: true,
            batch_stat: true,
            isolated_worker: false,
        }
    }

    /// Baseline capabilities shared by read/write network backends.
    pub const fn remote_default() -> Self {
        Self {
            is_local: false,
            read: true,
            write: true,
            rename: true,
            delete: true,
            resumable_write: false,
            server_side_copy: false,
            stream_list: false,
            search: true,
            native_watch: false,
            edit_properties: false,
            edit_properties_recursive: false,
            trash: false,
            batch_stat: false,
            isolated_worker: false,
        }
    }

    /// Capabilities of an archive view backend. Only ZIP archives are writable.
    pub const fn archive(writable: bool) -> Self {
        Self {
            is_local: false,
            read: true,
            write: writable,
            rename: writable,
            delete: writable,
            resumable_write: false,
            server_side_copy: false,
            stream_list: true,
            search: true,
            native_watch: false,
            edit_properties: false,
            edit_properties_recursive: false,
            trash: false,
            batch_stat: false,
            isolated_worker: false,
        }
    }

    /// Static, I/O-free capability lookup for a URL scheme.
    ///
    /// For [`Scheme::Archive`] this conservatively reports read-only; callers
    /// with a full path should use `super::capabilities_for_path` so ZIP
    /// archives report writability accurately.
    pub const fn for_scheme(scheme: Scheme) -> Self {
        match scheme {
            Scheme::Local => Self::local(),
            Scheme::S3 => Self {
                server_side_copy: true,
                stream_list: true,
                ..Self::remote_default()
            },
            Scheme::WebDav | Scheme::WebDavS => Self {
                server_side_copy: true,
                ..Self::remote_default()
            },
            Scheme::Smb | Scheme::Ftp | Scheme::Ftps => Self {
                resumable_write: true,
                ..Self::remote_default()
            },
            Scheme::Sftp => Self {
                resumable_write: true,
                edit_properties: true,
                ..Self::remote_default()
            },
            Scheme::Cloud => Self::remote_default(),
            Scheme::Archive => Self::archive(false),
        }
    }

    /// Returns a copy with [`Self::isolated_worker`] set to `isolated`.
    pub const fn with_isolated_worker(mut self, isolated: bool) -> Self {
        self.isolated_worker = isolated;
        self
    }
}
