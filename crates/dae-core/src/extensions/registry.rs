//! Process-wide and test-constructible registry for WLX and WDX extensions.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use serde::Serialize;

use crate::fs::vfs::CancellationToken;

use super::manifest::{default_extensions_dir, discover_manifests};
use super::wdx::{ColumnDescriptor, ColumnValueCache, ExternalColumnProvider, MetadataColumnExtension};
use super::wlx::{ExternalPreviewer, PreviewExtension, PreviewOutput, PreviewRequest};

/// Lightweight summary of a loaded extension for UI display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub previewer_count: usize,
    pub column_count: usize,
}

struct RegistryState {
    extensions: Vec<ExtensionSummary>,
    previewers: Vec<Arc<dyn PreviewExtension>>,
    columns: Vec<Arc<dyn MetadataColumnExtension>>,
    column_index: HashMap<String, usize>,
    cache: ColumnValueCache,
}

impl RegistryState {
    fn empty() -> Self {
        Self {
            extensions: Vec::new(),
            previewers: Vec::new(),
            columns: Vec::new(),
            column_index: HashMap::new(),
            cache: ColumnValueCache::default(),
        }
    }

    fn sort_previewers(&mut self) {
        self.previewers.sort_by(|left, right| {
            right
                .priority()
                .cmp(&left.priority())
                .then_with(|| left.id().cmp(right.id()))
        });
    }

    fn load_from_dir(&mut self, dir: &Path) {
        self.extensions.clear();
        self.previewers.clear();
        self.columns.clear();
        self.column_index.clear();
        self.cache.clear();

        for loaded in discover_manifests(dir) {
            let manifest = loaded.manifest;
            let previewer_count = manifest.previewers.len();
            let column_count = manifest.columns.len();

            for spec in manifest.previewers {
                self.previewers
                    .push(Arc::new(ExternalPreviewer::new(&manifest.id, spec)));
            }
            for spec in manifest.columns {
                let provider = Arc::new(ExternalColumnProvider::new(
                    &manifest.id,
                    &manifest.name,
                    spec,
                ));
                let col_id = provider.descriptor().id.clone();
                let idx = self.columns.len();
                self.columns.push(provider);
                self.column_index.insert(col_id, idx);
            }

            self.extensions.push(ExtensionSummary {
                id: manifest.id,
                name: manifest.name,
                version: manifest.version,
                description: manifest.description,
                enabled: manifest.enabled,
                previewer_count,
                column_count,
            });
        }

        self.sort_previewers();
    }
}

/// Central registry managing discovered WLX previewers, WDX custom columns,
/// and cached column metadata values.
pub struct ExtensionRegistry {
    dir: Option<PathBuf>,
    state: RwLock<RegistryState>,
}

/// Returns the process-wide extension registry loaded lazily from
/// [`default_extensions_dir`].
pub fn global() -> &'static Arc<ExtensionRegistry> {
    ExtensionRegistry::global()
}

impl ExtensionRegistry {
    /// Returns the process-wide extension registry.
    pub fn global() -> &'static Arc<ExtensionRegistry> {
        static GLOBAL: OnceLock<Arc<ExtensionRegistry>> = OnceLock::new();
        GLOBAL.get_or_init(|| match default_extensions_dir() {
            Ok(dir) => Self::from_dir(&dir),
            Err(err) => {
                log::warn!(target: "dae::extensions", "extensions directory unavailable: {err}");
                Self::empty()
            }
        })
    }

    /// Creates an empty registry with no directory backing (useful for tests).
    pub fn empty() -> Arc<Self> {
        Arc::new(Self {
            dir: None,
            state: RwLock::new(RegistryState::empty()),
        })
    }

    /// Creates a registry loaded from `dir`.
    pub fn from_dir(dir: &Path) -> Arc<Self> {
        let mut state = RegistryState::empty();
        state.load_from_dir(dir);
        Arc::new(Self {
            dir: Some(dir.to_path_buf()),
            state: RwLock::new(state),
        })
    }

    /// Returns the directory scanned by this registry, if any.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Re-scans the backing directory and clears cached column values.
    pub fn reload(&self) {
        let Some(dir) = &self.dir else {
            return;
        };
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.load_from_dir(dir);
    }

    /// Registers an in-process WLX preview extension (primarily for tests or built-in adapters).
    pub fn register_previewer(&self, ext: Arc<dyn PreviewExtension>) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.previewers.push(ext);
        state.sort_previewers();
    }

    /// Registers an in-process WDX column extension.
    pub fn register_column(&self, ext: Arc<dyn MetadataColumnExtension>) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        let id = ext.descriptor().id.clone();
        if let Some(&idx) = state.column_index.get(&id) {
            state.columns[idx] = ext;
        } else {
            let idx = state.columns.len();
            state.columns.push(ext);
            state.column_index.insert(id, idx);
        }
    }

    /// Fast-path check indicating whether any WLX previewers are registered.
    pub fn has_previewers(&self) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        !state.previewers.is_empty()
    }

    /// Fast-path check indicating whether any WDX columns are registered.
    pub fn has_columns(&self) -> bool {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        !state.columns.is_empty()
    }

    /// Returns summaries of all discovered extensions.
    pub fn summaries(&self) -> Vec<ExtensionSummary> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state.extensions.clone()
    }

    /// Returns descriptors for all registered WDX columns.
    pub fn columns(&self) -> Vec<ColumnDescriptor> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state
            .columns
            .iter()
            .map(|provider| provider.descriptor().clone())
            .collect()
    }

    /// Runs matching override WLX previewers (`priority > 0`), highest priority first.
    pub fn preview_override(
        &self,
        req: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Option<PreviewOutput> {
        self.run_previewers(req, cancel, true)
    }

    /// Runs matching fallback WLX previewers (`priority <= 0`), highest priority first.
    pub fn preview_fallback(
        &self,
        req: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Option<PreviewOutput> {
        self.run_previewers(req, cancel, false)
    }

    fn run_previewers(
        &self,
        req: &PreviewRequest,
        cancel: &CancellationToken,
        override_tier: bool,
    ) -> Option<PreviewOutput> {
        let candidates: Vec<Arc<dyn PreviewExtension>> = {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            state
                .previewers
                .iter()
                .filter(|ext| {
                    let is_override = ext.priority() > 0;
                    is_override == override_tier
                        && ext.matches(&req.path, &req.name, &req.category)
                })
                .cloned()
                .collect()
        };

        for ext in candidates {
            if cancel.is_cancelled() {
                return None;
            }
            match ext.render(req, cancel) {
                Ok(Some(output)) => return Some(output),
                Ok(None) => continue,
                Err(err) => {
                    log::warn!(
                        target: "dae::extensions",
                        "previewer '{}' failed for {}: {err}",
                        ext.id(),
                        req.path
                    );
                }
            }
        }
        None
    }

    /// Fetches WDX custom column values for `(path, name, is_dir, revision)` entries,
    /// reusing revision-stamped cache entries and querying the provider only for misses.
    pub fn fetch_column_values(
        &self,
        column_id: &str,
        entries: &[(String, String, bool, String)],
        cancel: &CancellationToken,
    ) -> HashMap<String, String> {
        if entries.is_empty() || cancel.is_cancelled() {
            return HashMap::new();
        }

        let (provider, mut results, misses) = {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            let Some(&idx) = state.column_index.get(column_id) else {
                return HashMap::new();
            };
            let provider = Arc::clone(&state.columns[idx]);
            let mut hits = HashMap::new();
            let mut misses: Vec<(String, String)> = Vec::new();
            for (path, name, is_dir, rev) in entries {
                if !provider.matches(path, name, *is_dir) {
                    continue;
                }
                if let Some(cached) = state.cache.get(column_id, path, rev) {
                    if !cached.is_empty() {
                        hits.insert(path.clone(), cached);
                    }
                } else {
                    misses.push((path.clone(), rev.clone()));
                }
            }
            (provider, hits, misses)
        };

        if misses.is_empty() || cancel.is_cancelled() {
            return results;
        }

        let miss_paths: Vec<String> = misses.iter().map(|(path, _)| path.clone()).collect();
        let fetched = match provider.fetch_batch(&miss_paths, cancel) {
            Ok(values) => values,
            Err(err) => {
                log::warn!(
                    target: "dae::extensions",
                    "column provider '{column_id}' failed: {err}"
                );
                return results;
            }
        };

        if cancel.is_cancelled() {
            return HashMap::new();
        }

        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        for (path, rev) in misses {
            let value = fetched.get(&path).cloned().unwrap_or_default();
            state.cache.insert(column_id, &path, &rev, value.clone());
            if !value.is_empty() {
                results.insert(path, value);
            }
        }
        results
    }

    /// Invalidates cached WDX column values for `path`.
    pub fn invalidate_path(&self, path: &str) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.cache.invalidate_path(path);
    }
}
