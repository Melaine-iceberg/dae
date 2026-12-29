//! Streaming directory listing primitives for [`super::FileSystemBackend`].

use super::types::{Breadcrumb, DirectoryEntry, DirectoryView};
use serde::{Deserialize, Serialize};

/// Header delivered once before any batches of a streamed directory listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListStreamHeader {
    pub path: String,
    pub breadcrumbs: Vec<Breadcrumb>,
}

/// Receiver for incremental batches emitted by `FileSystemBackend::list_stream`.
///
/// Returning `false` from either callback asks the backend to stop listing
/// early without treating it as an error.
pub trait ListStreamSink {
    /// Delivered once before batches (including for empty directories).
    fn on_header(&mut self, header: ListStreamHeader) -> bool;

    /// Delivered for each non-empty batch of entries.
    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool;
}

/// Collects a streamed listing into a single [`DirectoryView`].
#[derive(Default)]
pub struct VecListSink {
    header: Option<ListStreamHeader>,
    entries: Vec<DirectoryEntry>,
}

impl VecListSink {
    /// Converts the collected header and entries into a complete
    /// [`DirectoryView`], or `None` if no header was delivered (for example
    /// when cancelled before the header arrived).
    pub fn into_view(self) -> Option<DirectoryView> {
        let header = self.header?;
        Some(DirectoryView {
            path: header.path,
            breadcrumbs: header.breadcrumbs,
            entries: self.entries,
            stream_id: None,
        })
    }

    /// Returns the number of entries collected so far.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no entries have been collected yet.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl ListStreamSink for VecListSink {
    fn on_header(&mut self, header: ListStreamHeader) -> bool {
        self.header = Some(header);
        true
    }

    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
        self.entries.extend(entries);
        true
    }
}
