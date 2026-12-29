//! WDX custom metadata column extension contract, external runner, and cache.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::error::FileSystemError;
use crate::fs::vfs::CancellationToken;

use super::manifest::{ColumnAlign, ColumnProviderSpec, WdxProtocol, canonical_column_id};

const MAX_BATCH_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_CELL_CHARS: usize = 256;
const MAX_CACHE_ENTRIES: usize = 8_192;

/// Descriptor published to QML headers, menus, and settings persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDescriptor {
    pub id: String,
    pub label: String,
    pub default_width: i32,
    pub align: ColumnAlign,
    pub extension_id: String,
    pub extension_name: String,
}

/// Contract implemented by WDX custom metadata column providers.
pub trait MetadataColumnExtension: Send + Sync {
    fn descriptor(&self) -> &ColumnDescriptor;
    fn matches(&self, path: &str, name: &str, is_dir: bool) -> bool;
    fn fetch_batch(
        &self,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> Result<HashMap<String, String>, FileSystemError>;
}

/// External process-backed WDX custom column provider (no shell).
pub struct ExternalColumnProvider {
    descriptor: ColumnDescriptor,
    spec: ColumnProviderSpec,
}

impl ExternalColumnProvider {
    pub fn new(extension_id: &str, extension_name: &str, spec: ColumnProviderSpec) -> Self {
        let descriptor = ColumnDescriptor {
            id: canonical_column_id(extension_id, &spec.id),
            label: spec.label.clone(),
            default_width: spec.width,
            align: spec.align,
            extension_id: extension_id.to_owned(),
            extension_name: extension_name.to_owned(),
        };
        Self { descriptor, spec }
    }

    fn fetch_batch_json(
        &self,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> Result<HashMap<String, String>, FileSystemError> {
        if paths.is_empty() || cancel.is_cancelled() {
            return Ok(HashMap::new());
        }

        let payload = serde_json::json!({ "paths": paths }).to_string() + "\n";
        let mut command = Command::new(&self.spec.command);
        command
            .args(&self.spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(FileSystemError::from)?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
            drop(stdin);
        }
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(HashMap::new());
        };

        let bytes = wait_for_stdout(
            child,
            stdout,
            MAX_BATCH_STDOUT_BYTES,
            Duration::from_millis(self.spec.timeout_ms),
            cancel,
            &self.descriptor.id,
        )?;
        let Some(bytes) = bytes else {
            return Ok(HashMap::new());
        };

        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(HashMap::new());
        };
        let map_opt = value
            .get("values")
            .and_then(Value::as_object)
            .or_else(|| value.as_object());
        let Some(map) = map_opt else {
            return Ok(HashMap::new());
        };

        let mut out = HashMap::with_capacity(map.len());
        for (path, raw_value) in map {
            if let Some(text) = raw_value.as_str() {
                let cleaned = truncate_cell(text);
                if !cleaned.is_empty() {
                    out.insert(path.clone(), cleaned);
                }
            }
        }
        Ok(out)
    }

    fn fetch_per_file(
        &self,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> Result<HashMap<String, String>, FileSystemError> {
        let mut out = HashMap::new();
        for path in paths {
            if cancel.is_cancelled() {
                break;
            }
            let dir = Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let args: Vec<String> = self
                .spec
                .args
                .iter()
                .map(|arg| {
                    arg.replace("%f", path)
                        .replace("%d", &dir)
                        .replace("%n", &name)
                })
                .collect();

            let mut command = Command::new(&self.spec.command);
            command
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }

            let Ok(mut child) = command.spawn() else {
                continue;
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };

            let bytes = wait_for_stdout(
                child,
                stdout,
                4096,
                Duration::from_millis(self.spec.timeout_ms),
                cancel,
                &self.descriptor.id,
            )?;
            let Some(bytes) = bytes else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            if let Some(first_line) = text.lines().map(str::trim).find(|line| !line.is_empty()) {
                out.insert(path.clone(), truncate_cell(first_line));
            }
        }
        Ok(out)
    }
}

impl MetadataColumnExtension for ExternalColumnProvider {
    fn descriptor(&self) -> &ColumnDescriptor {
        &self.descriptor
    }

    fn matches(&self, _path: &str, name: &str, is_dir: bool) -> bool {
        if !self.spec.extensions.is_empty() {
            if is_dir {
                return false;
            }
            let ext = Path::new(name)
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase());
            let ext_hit = ext
                .as_deref()
                .is_some_and(|e| self.spec.extensions.iter().any(|allowed| allowed == e));
            if !ext_hit {
                return false;
            }
        }
        if !self.spec.categories.is_empty() {
            if is_dir {
                return self.spec.categories.iter().any(|c| c == "folder");
            }
            let cat = Path::new(name)
                .extension()
                .and_then(|ext| ext.to_str())
                .map(crate::types::category_for_extension)
                .unwrap_or("file");
            return self.spec.categories.iter().any(|c| c == cat);
        }
        true
    }

    fn fetch_batch(
        &self,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> Result<HashMap<String, String>, FileSystemError> {
        match self.spec.protocol {
            WdxProtocol::BatchJson => self.fetch_batch_json(paths, cancel),
            WdxProtocol::PerFileStdout => self.fetch_per_file(paths, cancel),
        }
    }
}

fn wait_for_stdout(
    mut child: std::process::Child,
    stdout: std::process::ChildStdout,
    limit: usize,
    timeout: Duration,
    cancel: &CancellationToken,
    provider_id: &str,
) -> Result<Option<Vec<u8>>, FileSystemError> {
    let (tx, rx) = mpsc::channel();
    let reader_handle = thread::spawn(move || {
        let mut buf = Vec::with_capacity(limit.min(32 * 1024));
        let _ = stdout.take(limit as u64).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            // Do not join reader_handle: a grandchild process may still hold stdout open.
            return Ok(None);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Do not join reader_handle: a grandchild process may still hold stdout open.
                    return Err(FileSystemError::Internal(format!(
                        "extension.column_timeout:{provider_id}"
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(FileSystemError::from(err));
            }
        }
    };

    let bytes = rx.recv_timeout(Duration::from_millis(500)).ok();
    let _ = reader_handle.join();

    if !status.success() {
        return Ok(None);
    }
    Ok(bytes)
}

fn truncate_cell(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.chars().count() <= MAX_CELL_CHARS {
        return trimmed.to_owned();
    }
    trimmed.chars().take(MAX_CELL_CHARS).collect()
}

type CacheKey = (String, String);

/// Bounded revision-stamped cache for WDX custom column cell values.
pub struct ColumnValueCache {
    max_entries: usize,
    entries: HashMap<CacheKey, (String, String)>,
    order: VecDeque<CacheKey>,
}

impl Default for ColumnValueCache {
    fn default() -> Self {
        Self::new(MAX_CACHE_ENTRIES)
    }
}

impl ColumnValueCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns the cached value when both `(column_id, path)` and `revision` match.
    pub fn get(&self, column_id: &str, path: &str, revision: &str) -> Option<String> {
        let key = (column_id.to_owned(), path.to_owned());
        self.entries
            .get(&key)
            .filter(|(cached_rev, _)| cached_rev == revision)
            .map(|(_, value)| value.clone())
    }

    /// Inserts or refreshes a cached cell value, evicting oldest entries when over budget.
    pub fn insert(&mut self, column_id: &str, path: &str, revision: &str, value: String) {
        let key = (column_id.to_owned(), path.to_owned());
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= self.max_entries {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.entries.remove(&oldest);
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, (revision.to_owned(), value));
    }

    /// Removes all cached column entries for `path`.
    pub fn invalidate_path(&mut self, path: &str) {
        self.entries.retain(|(_, p), _| p != path);
        self.order.retain(|(_, p)| p != path);
    }

    /// Clears the entire cache.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}
