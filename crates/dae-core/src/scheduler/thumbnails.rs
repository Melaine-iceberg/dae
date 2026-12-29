//! Lock-free fast-path registry for cancelling queued directory thumbnails.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_CANCELLED_DIRS: usize = 64;

struct CancelledDir {
    dir: String,
    epoch: u64,
    recursive: bool,
}

/// Tracks recently navigated-away directories so queued thumbnail jobs in C++
/// `QThreadPool` workers can abort cheaply before decoding or spawning external
/// thumbnailers.
pub struct ThumbnailCancelRegistry {
    epoch: AtomicU64,
    entries: Mutex<VecDeque<CancelledDir>>,
}

impl Default for ThumbnailCancelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbnailCancelRegistry {
    pub fn new() -> Self {
        Self {
            epoch: AtomicU64::new(1),
            entries: Mutex::new(VecDeque::new()),
        }
    }

    /// Current monotonic cancellation epoch. Callers snapshot this when
    /// submitting a thumbnail request.
    pub fn current_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Marks `dir` as cancelled for every thumbnail submitted before this call.
    /// When `recursive` is true, descendants (e.g., flattened view rows) are
    /// cancelled as well.
    pub fn cancel_directory(&self, dir: &str, recursive: bool) {
        let normalized = normalize_dir_key(dir);
        if normalized.is_empty() {
            return;
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let new_epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        entries.retain(|entry| entry.dir != normalized);
        entries.push_back(CancelledDir {
            dir: normalized,
            epoch: new_epoch,
            recursive,
        });
        while entries.len() > MAX_CANCELLED_DIRS {
            entries.pop_front();
        }
    }

    /// Returns `true` if `file_path` belongs to a directory cancelled after
    /// `submit_epoch`.
    pub fn is_cancelled(&self, file_path: &str, submit_epoch: u64) -> bool {
        // Lock-free fast path when no directory was cancelled since submission.
        if self.epoch.load(Ordering::Acquire) <= submit_epoch {
            return false;
        }
        let Some(parent) = parent_dir_key(file_path) else {
            return false;
        };
        let normalized_file = normalize_path_slashes(file_path);
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.iter().any(|entry| {
            entry.epoch > submit_epoch
                && (entry.dir == parent
                    || (entry.recursive && is_under_dir(&normalized_file, &entry.dir)))
        })
    }
}

fn normalize_path_slashes(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}

pub(crate) fn normalize_dir_key(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut normalized = normalize_path_slashes(trimmed);

    // Handle archive roots like `archive:/tmp/a.zip!` or `archive:/tmp/a.zip!/sub/`.
    if let Some(bang) = normalized.find('!') {
        let prefix = &normalized[..=bang];
        let inner = normalized[bang + 1..].trim_end_matches('/');
        if inner.is_empty() {
            return prefix.to_owned();
        }
        if inner.starts_with('/') {
            return format!("{prefix}{inner}");
        }
        return format!("{prefix}/{inner}");
    }

    // Handle URL roots like `smb://host/share/` while preserving `scheme://`.
    if let Some(scheme_end) = normalized.find("://") {
        let min_len = scheme_end + 3;
        while normalized.len() > min_len && normalized.ends_with('/') {
            normalized.pop();
        }
        return normalized;
    }

    // Preserve POSIX root `/` and Windows drive roots like `C:/`.
    while normalized.len() > 1 && normalized.ends_with('/') {
        if normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
            break;
        }
        normalized.pop();
    }
    normalized
}

fn parent_dir_key(file_path: &str) -> Option<String> {
    let normalized = normalize_path_slashes(file_path.trim());
    if normalized.is_empty() {
        return None;
    }

    if let Some(bang) = normalized.find('!') {
        let prefix = &normalized[..=bang];
        let inner = normalized[bang + 1..].trim_end_matches('/');
        if inner.is_empty() {
            return None;
        }
        return match inner.rfind('/') {
            Some(0) | None => Some(prefix.to_owned()),
            Some(pos) => Some(format!("{prefix}{}", &inner[..pos])),
        };
    }

    if let Some(scheme_end) = normalized.find("://") {
        let min_len = scheme_end + 3;
        let trimmed = normalized.trim_end_matches('/');
        if trimmed.len() <= min_len {
            return None;
        }
        let pos = trimmed.rfind('/')?;
        if pos < min_len {
            return Some(trimmed[..min_len].to_owned());
        }
        return Some(trimmed[..pos].to_owned());
    }

    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    let pos = trimmed.rfind('/')?;
    if pos == 0 {
        return Some("/".to_owned());
    }
    if pos == 2 && trimmed.as_bytes().get(1) == Some(&b':') {
        return Some(format!("{}/", &trimmed[..2]));
    }
    Some(trimmed[..pos].to_owned())
}

fn is_under_dir(normalized_path: &str, normalized_dir: &str) -> bool {
    if normalized_dir == "/" {
        return normalized_path.starts_with('/') && normalized_path.len() > 1;
    }
    if normalized_dir.ends_with('/') || normalized_dir.ends_with('!') {
        return normalized_path.starts_with(normalized_dir)
            && normalized_path.len() > normalized_dir.len();
    }
    normalized_path
        .strip_prefix(normalized_dir)
        .is_some_and(|rest| rest.starts_with('/'))
}
