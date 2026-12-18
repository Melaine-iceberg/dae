//! Flattened (branch view) local directory enumeration.
//!
//! Collects all descendant non-directory entries under a root folder in
//! breadth-first order so the explorer can flat-list every nested file in
//! a single listing while reusing `DirectoryListModel` filtering, sorting,
//! tags, and batch operations.

use super::entry_codec::ListingRow;
use super::error::FileSystemError;
use super::listing::{self, Batch, BatchTarget, FIRST_BATCH_SIZE, MAX_BATCH_SIZE};
use super::local::{build_breadcrumbs, entry_state_flags, row_from};
use super::types::{DirectoryView, EntryKind, canonical_path, path_to_string};
use super::watch;
use crate::host::Host;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;

const FLATTEN_PIPELINE_DEPTH: usize = 2;

/// State of a breadth-first subdirectory walk so reading can yield the head
/// batch immediately and stream the remainder off the caller's thread.
struct FlattenCursor {
    /// Each queued directory plus whether an ancestor directory is hidden.
    /// A hidden child row must carry that state too: files inside a hidden
    /// folder do not repeat the directory attribute, and the model filters
    /// hidden rows without re-walking the tree.
    queue: VecDeque<(PathBuf, bool)>,
    visited: HashSet<PathBuf>,
    include_hidden: bool,
    pending_entries: Vec<fs::DirEntry>,
    pending_hidden: bool,
}

impl FlattenCursor {
    fn new(root: PathBuf, include_hidden: bool) -> Self {
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        visited.insert(root.clone());
        queue.push_back((root, false));
        Self {
            queue,
            visited,
            include_hidden,
            pending_entries: Vec::new(),
            pending_hidden: false,
        }
    }

    fn take_rows(&mut self, limit: usize, cancelled: &AtomicBool) -> (Vec<ListingRow>, bool) {
        let mut out = Vec::with_capacity(limit.min(1024));
        while out.len() < limit {
            if cancelled.load(AtomicOrdering::Acquire) {
                return (out, true);
            }

            if let Some(entry) = self.pending_entries.pop() {
                let ancestor_hidden = self.pending_hidden;
                if let Some(row) = self.process_entry(entry, ancestor_hidden) {
                    out.push(row);
                }
                continue;
            }

            let Some((dir, ancestor_hidden)) = self.queue.pop_front() else {
                return (out, true);
            };
            let Ok(iter) = fs::read_dir(&dir) else {
                continue;
            };
            let mut batch: Vec<fs::DirEntry> = iter.filter_map(Result::ok).collect();
            // Popping reverses vector order, so reverse once to preserve dir order cleanly.
            batch.reverse();
            self.pending_entries = batch;
            self.pending_hidden = ancestor_hidden;
        }
        let exhausted = self.pending_entries.is_empty() && self.queue.is_empty();
        (out, exhausted)
    }

    fn process_entry(&mut self, entry: fs::DirEntry, ancestor_hidden: bool) -> Option<ListingRow> {
        let file_type = entry.file_type().ok()?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if file_type.is_dir() && !file_type.is_symlink() {
            let metadata = fs::symlink_metadata(&path).ok()?;
            let (hidden, _) = entry_state_flags(&metadata, &name);
            let row_hidden = ancestor_hidden || hidden;
            if !self.include_hidden && row_hidden {
                return None;
            }
            if let Ok(canonical) = fs::canonicalize(&path)
                && self.visited.insert(canonical)
            {
                self.queue.push_back((path, row_hidden));
            }
            return None;
        }

        let metadata = fs::symlink_metadata(&path).ok()?;
        // Regular files, shortcuts, and symlinks appear in the flattened list
        // carrying their full path so `DirectoryListModel` can derive relative
        // paths and perform batch actions across nested subfolders.
        let mut row = row_from(name, metadata);
        if row.kind == EntryKind::Directory {
            return None;
        }
        if ancestor_hidden {
            row.hidden = true;
        }
        row.path = Some(path_to_string(&path));
        Some(row)
    }
}

/// Opens a streamed flattened view for local directory `requested_path`.
pub fn open_flattened_listing(
    host: Arc<dyn Host>,
    requested_path: PathBuf,
    stream_id: String,
    watcher_id: Option<String>,
    include_hidden: bool,
    target: Arc<dyn BatchTarget>,
) -> Result<DirectoryView, FileSystemError> {
    let cancelled = listing::register_stream(&stream_id);
    let root = match canonical_path(&requested_path) {
        Ok(path) => path,
        Err(error) => {
            listing::forget_stream(&stream_id);
            return Err(error.into());
        }
    };

    let metadata = match fs::metadata(&root) {
        Ok(meta) => meta,
        Err(error) => {
            listing::forget_stream(&stream_id);
            return Err(error.into());
        }
    };
    let display = path_to_string(&root);
    if !metadata.is_dir() {
        listing::forget_stream(&stream_id);
        return Err(FileSystemError::NotDirectory(display));
    }

    if let Some(watcher_id) = &watcher_id {
        watch::arm_local_watcher(Arc::clone(&host), root.clone(), watcher_id);
    }

    let mut cursor = FlattenCursor::new(root.clone(), include_hidden);
    let (rows, exhausted) = cursor.take_rows(FIRST_BATCH_SIZE, &cancelled);
    let entries = rows.into_iter().map(|row| row.into_entry("")).collect();
    let breadcrumbs = build_breadcrumbs(&root);

    if exhausted {
        listing::forget_stream(&stream_id);
        return Ok(DirectoryView {
            path: display,
            breadcrumbs,
            entries,
            stream_id: None,
        });
    }

    let view = DirectoryView {
        path: display.clone(),
        breadcrumbs,
        entries,
        stream_id: Some(stream_id.clone()),
    };
    spawn_flatten_reader(stream_id, display, cursor, cancelled, target);
    Ok(view)
}

fn spawn_flatten_reader(
    stream_id: String,
    path: String,
    cursor: FlattenCursor,
    cancelled: Arc<AtomicBool>,
    target: Arc<dyn BatchTarget>,
) {
    let (batch_tx, batch_rx) = sync_channel::<(Vec<ListingRow>, bool)>(FLATTEN_PIPELINE_DEPTH);
    let emit_id = stream_id.clone();
    let emit_cancel = Arc::clone(&cancelled);
    thread::spawn(move || {
        while let Ok((rows, done)) = batch_rx.recv() {
            if emit_cancel.load(AtomicOrdering::Acquire) {
                return;
            }
            if !target.deliver(Batch {
                stream_id: emit_id.clone(),
                path: path.clone(),
                rows,
                done,
            }) {
                return;
            }
            if done {
                return;
            }
        }
    });

    thread::spawn(move || {
        stream_cursor(cursor, batch_tx, &cancelled);
        listing::forget_stream(&stream_id);
    });
}

fn stream_cursor(
    mut cursor: FlattenCursor,
    batches: SyncSender<(Vec<ListingRow>, bool)>,
    cancelled: &AtomicBool,
) {
    let mut batch_size = FIRST_BATCH_SIZE;
    loop {
        if cancelled.load(AtomicOrdering::Acquire) {
            return;
        }
        let (rows, exhausted) = cursor.take_rows(batch_size, cancelled);
        if batches.send((rows, exhausted)).is_err() || exhausted {
            return;
        }
        batch_size = (batch_size * 2).min(MAX_BATCH_SIZE);
    }
}

/// Derives the display relative path (with normalized separators) for a flattened
/// row given the root directory's canonical `base` (ending with a separator).
pub fn relative_display_path<'a>(base: &str, full_path: &'a str, fallback_name: &'a str) -> String {
    let base_trimmed = base.trim_end_matches(['/', '\\']);
    let full_norm = full_path.replace('\\', "/");
    let base_norm = base_trimmed.replace('\\', "/");

    #[cfg(windows)]
    let matched = full_norm
        .to_lowercase()
        .strip_prefix(&base_norm.to_lowercase())
        .is_some();
    #[cfg(not(windows))]
    let matched = full_norm.starts_with(&base_norm);

    if matched && full_norm.len() > base_norm.len() {
        let rest = full_norm[base_norm.len()..].trim_start_matches('/');
        if !rest.is_empty() {
            return rest.to_owned();
        }
    }
    fallback_name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::RecordingHost;
    use std::sync::Mutex;

    struct CollectingTarget {
        batches: Mutex<Vec<Vec<ListingRow>>>,
        done: AtomicBool,
    }

    impl CollectingTarget {
        fn new() -> Self {
            Self {
                batches: Mutex::new(Vec::new()),
                done: AtomicBool::new(false),
            }
        }
    }

    impl BatchTarget for CollectingTarget {
        fn deliver(&self, batch: Batch) -> bool {
            self.batches.lock().unwrap().push(batch.rows);
            if batch.done {
                self.done.store(true, AtomicOrdering::Release);
            }
            true
        }
    }

    #[test]
    fn flattens_nested_files_with_full_paths() {
        let root = std::env::temp_dir().join(format!("dae-flatten-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("alpha/nested")).unwrap();
        fs::create_dir_all(root.join("beta")).unwrap();
        fs::write(root.join("top.txt"), b"a").unwrap();
        fs::write(root.join("alpha/mid.txt"), b"b").unwrap();
        fs::write(root.join("alpha/nested/deep.rs"), b"c").unwrap();
        fs::write(root.join("beta/item.md"), b"d").unwrap();

        let host = Arc::new(RecordingHost::default());
        let target = Arc::new(CollectingTarget::new());
        let view = open_flattened_listing(
            host,
            root.clone(),
            "flat-1".into(),
            None,
            true,
            target.clone(),
        )
        .expect("flatten succeeds");

        let mut names: Vec<String> = view.entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, vec!["deep.rs", "item.md", "mid.txt", "top.txt"]);
        let deep = view.entries.iter().find(|e| e.name == "deep.rs").unwrap();
        let rel = relative_display_path(&view.path, &deep.path, &deep.name);
        assert_eq!(rel, "alpha/nested/deep.rs");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_hidden_subdirectories_when_hidden_excluded() {
        let root =
            std::env::temp_dir().join(format!("dae-flatten-hidden-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".hidden_dir")).unwrap();
        fs::create_dir_all(root.join("visible")).unwrap();
        fs::write(root.join("visible/keep.txt"), b"1").unwrap();
        fs::write(root.join(".hidden_dir/skip.txt"), b"2").unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW,
            };
            use windows::core::PCWSTR;
            let wide: Vec<u16> = root
                .join(".hidden_dir")
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            unsafe {
                let _ = SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_HIDDEN);
            }
        }

        let host = Arc::new(RecordingHost::default());
        let target = Arc::new(CollectingTarget::new());
        let view = open_flattened_listing(
            host,
            root.clone(),
            "flat-2".into(),
            None,
            false,
            target,
        )
        .expect("flatten succeeds");
        let names: Vec<&str> = view.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["keep.txt"]);

        // The model keeps hidden descendants in its raw cache and filters rows
        // itself; a file inside the hidden directory must carry the ancestor's
        // hidden state even though its own attribute bits do not.
        let host = Arc::new(RecordingHost::default());
        let target = Arc::new(CollectingTarget::new());
        let view = open_flattened_listing(
            host,
            root.clone(),
            "flat-2-all".into(),
            None,
            true,
            target,
        )
        .expect("flatten succeeds");
        let skip = view
            .entries
            .iter()
            .find(|entry| entry.name == "skip.txt")
            .expect("hidden descendant stays in the raw flattened rows");
        assert!(skip.hidden);
        let keep = view
            .entries
            .iter()
            .find(|entry| entry.name == "keep.txt")
            .expect("visible child is present");
        assert!(!keep.hidden);

        let _ = fs::remove_dir_all(&root);
    }
}
