//! Fast parallel disk space analyzer and squarified treemap builder.
//!
//! Scans any local directory tree into an arena-backed in-memory hierarchy so
//! drill-down navigation, top heavy folder/file rankings, and post-delete tree
//! updates happen instantaneously without re-walking disk.

use crate::error::FileSystemError;
use crate::fs::types::{canonical_path, normalize_path_for_display};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LISTED_CHILDREN: usize = 400;
const MAX_TREEMAP_TILES: usize = 48;
const MAX_HEAVY_ITEMS: usize = 40;
const PROGRESS_INTERVAL_MS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpaceEntryKind {
    Directory,
    File,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceScanProgress {
    pub files_scanned: u64,
    pub dirs_scanned: u64,
    pub bytes_scanned: u64,
}

#[derive(Debug, Clone)]
pub struct SpaceNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub kind: SpaceEntryKind,
    pub size: u64,
    pub own_files_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub modified_at: Option<u64>,
    pub children: Vec<usize>,
    pub removed: bool,
}

/// Arena-backed scanned directory tree.
#[derive(Debug, Clone)]
pub struct SpaceTree {
    pub root_path: String,
    pub nodes: Vec<SpaceNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceBreadcrumb {
    pub node_id: usize,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceItemSummary {
    pub node_id: usize,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub share: f64,
    pub file_count: u64,
    pub dir_count: u64,
    pub modified_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreemapRect {
    pub node_id: usize,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub share: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub is_aggregate: bool,
    pub aggregate_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceSnapshot {
    pub root_path: String,
    pub focus_id: usize,
    pub focus_path: String,
    pub focus_name: String,
    pub total_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub can_go_up: bool,
    pub parent_id: usize,
    pub breadcrumbs: Vec<SpaceBreadcrumb>,
    pub children: Vec<SpaceItemSummary>,
    pub treemap_rects: Vec<TreemapRect>,
    pub top_heavy_dirs: Vec<SpaceItemSummary>,
    pub top_heavy_files: Vec<SpaceItemSummary>,
}

struct RawNode {
    name: String,
    kind: SpaceEntryKind,
    size: u64,
    own_files_size: u64,
    file_count: u64,
    dir_count: u64,
    modified_at: Option<u64>,
    children: Vec<RawNode>,
}

struct ScanCounters<'a> {
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    last_emit_ms: AtomicU64,
    started: Instant,
    cancel: &'a AtomicBool,
    on_progress: &'a (dyn Fn(&SpaceScanProgress) + Send + Sync),
}

impl<'a> ScanCounters<'a> {
    fn maybe_emit(&self, force: bool) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let elapsed = self.started.elapsed().as_millis() as u64;
        let prev = self.last_emit_ms.load(Ordering::Relaxed);
        if force || elapsed.saturating_sub(prev) >= PROGRESS_INTERVAL_MS {
            if force
                || self
                    .last_emit_ms
                    .compare_exchange(prev, elapsed, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                (self.on_progress)(&SpaceScanProgress {
                    files_scanned: self.files.load(Ordering::Relaxed),
                    dirs_scanned: self.dirs.load(Ordering::Relaxed),
                    bytes_scanned: self.bytes.load(Ordering::Relaxed),
                });
            }
        }
    }
}

/// Scans `root` recursively on a parallel thread pool, returning a [`SpaceTree`]
/// or error if cancelled/unreadable.
pub fn scan_directory_tree(
    root: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &(dyn Fn(&SpaceScanProgress) + Send + Sync),
) -> Result<SpaceTree, FileSystemError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FileSystemError::Cancelled("fs.scan_cancelled".into()));
    }
    let resolved = canonical_path(root)?;
    let root_display = normalize_path_for_display(&resolved.to_string_lossy());
    if !resolved.is_dir() {
        return Err(FileSystemError::NotFound(root_display));
    }

    let root_name = resolved
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| root_display.clone());

    let counters = ScanCounters {
        files: AtomicU64::new(0),
        dirs: AtomicU64::new(1),
        bytes: AtomicU64::new(0),
        last_emit_ms: AtomicU64::new(0),
        started: Instant::now(),
        cancel: cancel.as_ref(),
        on_progress,
    };

    let raw_root = scan_dir_node(&resolved, root_name, &counters);
    if cancel.load(Ordering::Relaxed) {
        return Err(FileSystemError::Cancelled("fs.scan_cancelled".into()));
    }
    counters.maybe_emit(true);

    let mut nodes = Vec::with_capacity(1024);
    flatten_raw(raw_root, None, &mut nodes);
    Ok(SpaceTree {
        root_path: root_display,
        nodes,
    })
}

fn scan_dir_node(dir: &Path, name: String, counters: &ScanCounters<'_>) -> RawNode {
    if counters.cancel.load(Ordering::Relaxed) {
        return RawNode {
            name,
            kind: SpaceEntryKind::Directory,
            size: 0,
            own_files_size: 0,
            file_count: 0,
            dir_count: 0,
            modified_at: None,
            children: Vec::new(),
        };
    }

    let (direct_files, subdirs) = read_dir_partitioned(dir, counters);

    let mut children: Vec<RawNode> = Vec::with_capacity(direct_files.len() + subdirs.len());
    let mut own_files_size: u64 = 0;
    let mut total_files: u64 = 0;
    let mut total_dirs: u64 = subdirs.len() as u64;
    let mut total_size: u64 = 0;

    for f in direct_files {
        own_files_size = own_files_size.saturating_add(f.size);
        total_size = total_size.saturating_add(f.size);
        total_files = total_files.saturating_add(1);
        children.push(f);
    }

    let child_dirs: Vec<RawNode> = if subdirs.len() >= 2 && !counters.cancel.load(Ordering::Relaxed) {
        subdirs
            .into_par_iter()
            .map(|(sub_path, sub_name, mtime)| {
                let mut node = scan_dir_node(&sub_path, sub_name, counters);
                if node.modified_at.is_none() {
                    node.modified_at = mtime;
                }
                node
            })
            .collect()
    } else {
        subdirs
            .into_iter()
            .map(|(sub_path, sub_name, mtime)| {
                let mut node = scan_dir_node(&sub_path, sub_name, counters);
                if node.modified_at.is_none() {
                    node.modified_at = mtime;
                }
                node
            })
            .collect()
    };

    for sub in child_dirs {
        total_size = total_size.saturating_add(sub.size);
        total_files = total_files.saturating_add(sub.file_count);
        total_dirs = total_dirs.saturating_add(sub.dir_count);
        children.push(sub);
    }

    children.sort_unstable_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    RawNode {
        name,
        kind: SpaceEntryKind::Directory,
        size: total_size,
        own_files_size,
        file_count: total_files,
        dir_count: total_dirs,
        modified_at: None,
        children,
    }
}

#[cfg(windows)]
fn read_dir_partitioned(
    dir: &Path,
    counters: &ScanCounters<'_>,
) -> (Vec<RawNode>, Vec<(PathBuf, String, Option<u64>)>) {
    use crate::fs::local::windows_find::FindEntries;

    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    let Ok(mut entries) = FindEntries::open(dir) else {
        return (files, subdirs);
    };

    while let Some(entry) = entries.next_entry() {
        if counters.cancel.load(Ordering::Relaxed) {
            break;
        }
        // Never follow symlinks / junction reparse points so mounts don't loop or double-count.
        if entry.is_symlink() {
            continue;
        }
        let name = entry.name().to_string_lossy().into_owned();
        let mtime = entry.modified_millis();
        if entry.is_directory() {
            counters.dirs.fetch_add(1, Ordering::Relaxed);
            subdirs.push((dir.join(&name), name, mtime));
        } else {
            let size = entry.size();
            counters.files.fetch_add(1, Ordering::Relaxed);
            counters.bytes.fetch_add(size, Ordering::Relaxed);
            files.push(RawNode {
                name,
                kind: SpaceEntryKind::File,
                size,
                own_files_size: 0,
                file_count: 1,
                dir_count: 0,
                modified_at: mtime,
                children: Vec::new(),
            });
        }
        counters.maybe_emit(false);
    }
    (files, subdirs)
}

#[cfg(not(windows))]
fn read_dir_partitioned(
    dir: &Path,
    counters: &ScanCounters<'_>,
) -> (Vec<RawNode>, Vec<(PathBuf, String, Option<u64>)>) {
    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    let Ok(iter) = std::fs::read_dir(dir) else {
        return (files, subdirs);
    };

    for item in iter.flatten() {
        if counters.cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(ft) = item.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            counters.dirs.fetch_add(1, Ordering::Relaxed);
            let mtime = item
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(system_time_ms);
            subdirs.push((path, name, mtime));
        } else if ft.is_file() {
            let meta = item.metadata().ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(system_time_ms);
            counters.files.fetch_add(1, Ordering::Relaxed);
            counters.bytes.fetch_add(size, Ordering::Relaxed);
            files.push(RawNode {
                name,
                kind: SpaceEntryKind::File,
                size,
                own_files_size: 0,
                file_count: 1,
                dir_count: 0,
                modified_at: mtime,
                children: Vec::new(),
            });
        }
        counters.maybe_emit(false);
    }
    (files, subdirs)
}

#[cfg(not(windows))]
fn system_time_ms(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

fn flatten_raw(raw: RawNode, parent: Option<usize>, arena: &mut Vec<SpaceNode>) -> usize {
    let id = arena.len();
    arena.push(SpaceNode {
        id,
        parent,
        name: raw.name,
        kind: raw.kind,
        size: raw.size,
        own_files_size: raw.own_files_size,
        file_count: raw.file_count,
        dir_count: raw.dir_count,
        modified_at: raw.modified_at,
        children: Vec::with_capacity(raw.children.len()),
        removed: false,
    });
    let mut child_ids = Vec::with_capacity(raw.children.len());
    for child in raw.children {
        child_ids.push(flatten_raw(child, Some(id), arena));
    }
    arena[id].children = child_ids;
    id
}

impl SpaceTree {
    /// Reconstructs the display path of node `id` by walking up to the tree root.
    pub fn node_path(&self, id: usize) -> String {
        if id == 0 || id >= self.nodes.len() {
            return self.root_path.clone();
        }
        let mut segments = Vec::new();
        let mut cursor = Some(id);
        while let Some(cur) = cursor {
            if cur == 0 {
                break;
            }
            let node = &self.nodes[cur];
            segments.push(node.name.as_str());
            cursor = node.parent;
        }
        let mut pb = PathBuf::from(&self.root_path);
        for seg in segments.into_iter().rev() {
            pb.push(seg);
        }
        normalize_path_for_display(&pb.to_string_lossy())
    }

    /// Produces a complete view snapshot (breadcrumbs, ranked children, squarified
    /// treemap layout, top heavy dirs & files) rooted at `focus_id`.
    pub fn snapshot(&self, focus_id: usize, aspect_ratio: f64) -> Option<SpaceSnapshot> {
        let mut fid = focus_id.min(self.nodes.len().saturating_sub(1));
        while fid != 0 && self.nodes[fid].removed {
            fid = self.nodes[fid].parent.unwrap_or(0);
        }
        let focus = self.nodes.get(fid)?;
        if focus.kind != SpaceEntryKind::Directory {
            fid = focus.parent.unwrap_or(0);
        }
        let focus = &self.nodes[fid];
        let total_size = focus.size;
        let denom = total_size.max(1) as f64;

        // Breadcrumbs up to root.
        let mut chain = Vec::new();
        let mut cur = Some(fid);
        while let Some(c) = cur {
            chain.push(c);
            cur = self.nodes[c].parent;
        }
        let breadcrumbs = chain
            .into_iter()
            .rev()
            .map(|id| SpaceBreadcrumb {
                node_id: id,
                name: self.nodes[id].name.clone(),
                path: self.node_path(id),
            })
            .collect();

        // Ranked immediate children.
        let active_children: Vec<&SpaceNode> = focus
            .children
            .iter()
            .filter_map(|&cid| {
                let n = &self.nodes[cid];
                (!n.removed).then_some(n)
            })
            .collect();

        let children: Vec<SpaceItemSummary> = active_children
            .iter()
            .take(MAX_LISTED_CHILDREN)
            .map(|n| SpaceItemSummary {
                node_id: n.id,
                name: n.name.clone(),
                path: self.node_path(n.id),
                is_dir: n.kind == SpaceEntryKind::Directory,
                size: n.size,
                share: n.size as f64 / denom,
                file_count: n.file_count,
                dir_count: n.dir_count,
                modified_at: n.modified_at,
            })
            .collect();

        let treemap_rects = self.build_treemap(fid, &active_children, total_size, aspect_ratio);
        let (top_heavy_dirs, top_heavy_files) = self.collect_heavy_items(fid, total_size);

        Some(SpaceSnapshot {
            root_path: self.root_path.clone(),
            focus_id: fid,
            focus_path: self.node_path(fid),
            focus_name: focus.name.clone(),
            total_size,
            file_count: focus.file_count,
            dir_count: focus.dir_count,
            can_go_up: fid != 0,
            parent_id: focus.parent.unwrap_or(0),
            breadcrumbs,
            children,
            treemap_rects,
            top_heavy_dirs,
            top_heavy_files,
        })
    }

    fn build_treemap(
        &self,
        focus_id: usize,
        active_children: &[&SpaceNode],
        total_size: u64,
        aspect_ratio: f64,
    ) -> Vec<TreemapRect> {
        let non_zero: Vec<&SpaceNode> = active_children
            .iter()
            .copied()
            .filter(|n| n.size > 0)
            .collect();
        if non_zero.is_empty() || total_size == 0 {
            return Vec::new();
        }

        let denom = total_size as f64;
        struct TileInput {
            node_id: usize,
            name: String,
            path: String,
            is_dir: bool,
            size: u64,
            is_aggregate: bool,
            aggregate_count: u64,
        }

        let mut inputs = Vec::new();
        let mut agg_size = 0u64;
        let mut agg_count = 0u64;

        for (idx, n) in non_zero.iter().enumerate() {
            let share = n.size as f64 / denom;
            if idx < MAX_TREEMAP_TILES && (idx < 12 || share >= 0.004) {
                inputs.push(TileInput {
                    node_id: n.id,
                    name: n.name.clone(),
                    path: self.node_path(n.id),
                    is_dir: n.kind == SpaceEntryKind::Directory,
                    size: n.size,
                    is_aggregate: false,
                    aggregate_count: 0,
                });
            } else {
                agg_size = agg_size.saturating_add(n.size);
                agg_count += 1;
            }
        }

        if agg_size > 0 {
            inputs.push(TileInput {
                node_id: focus_id,
                name: String::new(),
                path: self.node_path(focus_id),
                is_dir: true,
                size: agg_size,
                is_aggregate: true,
                aggregate_count: agg_count,
            });
        }

        let weights: Vec<f64> = inputs.iter().map(|t| t.size as f64).collect();
        let rects = squarify(&weights, aspect_ratio.clamp(0.25, 4.0));

        inputs
            .into_iter()
            .zip(rects)
            .map(|(t, (x, y, w, h))| TreemapRect {
                node_id: t.node_id,
                name: t.name,
                path: t.path,
                is_dir: t.is_dir,
                size: t.size,
                share: t.size as f64 / denom,
                x,
                y,
                w,
                h,
                is_aggregate: t.is_aggregate,
                aggregate_count: t.aggregate_count,
            })
            .collect()
    }

    fn collect_heavy_items(
        &self,
        focus_id: usize,
        total_size: u64,
    ) -> (Vec<SpaceItemSummary>, Vec<SpaceItemSummary>) {
        let denom = total_size.max(1) as f64;
        let mut files: Vec<&SpaceNode> = Vec::new();
        let mut dirs: Vec<&SpaceNode> = Vec::new();
        let mut stack = Vec::new();

        for &cid in &self.nodes[focus_id].children {
            stack.push(cid);
        }

        while let Some(id) = stack.pop() {
            let n = &self.nodes[id];
            if n.removed || n.size == 0 {
                continue;
            }
            if n.kind == SpaceEntryKind::File {
                files.push(n);
            } else {
                // Skip pure pass-through wrapper directories (single subdir, zero own files)
                // unless it is a leaf/cache/known heavy directory.
                let active_sub_dirs = n
                    .children
                    .iter()
                    .filter(|&&c| {
                        let cn = &self.nodes[c];
                        !cn.removed && cn.kind == SpaceEntryKind::Directory && cn.size > 0
                    })
                    .count();
                let is_leaf_dir = active_sub_dirs == 0;
                let has_significant_split = active_sub_dirs >= 2;
                let has_significant_own_files = n.own_files_size >= (n.size / 5).max(1);
                let is_cache_or_deps = is_notable_heavy_folder_name(&n.name);
                if is_leaf_dir || has_significant_split || has_significant_own_files || is_cache_or_deps
                {
                    dirs.push(n);
                }
                for &cid in &n.children {
                    stack.push(cid);
                }
            }
        }

        dirs.sort_unstable_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        files.sort_unstable_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let to_summary = |n: &SpaceNode| SpaceItemSummary {
            node_id: n.id,
            name: n.name.clone(),
            path: self.node_path(n.id),
            is_dir: n.kind == SpaceEntryKind::Directory,
            size: n.size,
            share: n.size as f64 / denom,
            file_count: n.file_count,
            dir_count: n.dir_count,
            modified_at: n.modified_at,
        };

        (
            dirs.into_iter().take(MAX_HEAVY_ITEMS).map(to_summary).collect(),
            files.into_iter().take(MAX_HEAVY_ITEMS).map(to_summary).collect(),
        )
    }

    /// Marks any nodes matching `removed_paths` (as well as their descendants) as
    /// removed, updating cumulative sizes and file/dir counts across ancestors.
    pub fn prune_removed_paths(&mut self, removed_paths: &[String]) {
        if removed_paths.is_empty() || self.nodes.is_empty() {
            return;
        }
        let removed_keys: HashSet<String> = removed_paths
            .iter()
            .map(|p| normalize_compare_key(p))
            .collect();

        // Walk top-down and prune any matching node (skipping descendants of an already pruned parent).
        let mut to_prune = Vec::new();
        let mut stack = vec![0usize];
        while let Some(id) = stack.pop() {
            if self.nodes[id].removed {
                continue;
            }
            if id != 0 && removed_keys.contains(&normalize_compare_key(&self.node_path(id))) {
                to_prune.push(id);
                continue;
            }
            let children = &self.nodes[id].children;
            for &c in children {
                stack.push(c);
            }
        }

        for id in to_prune {
            if self.nodes[id].removed {
                continue;
            }
            let delta_size = self.nodes[id].size;
            let delta_files = self.nodes[id].file_count;
            let delta_dirs = if self.nodes[id].kind == SpaceEntryKind::Directory {
                self.nodes[id].dir_count.saturating_add(1)
            } else {
                0
            };
            let is_direct_file = self.nodes[id].kind == SpaceEntryKind::File;
            let parent_opt = self.nodes[id].parent;

            // Mark subtree removed.
            let mut mark_stack = vec![id];
            while let Some(m) = mark_stack.pop() {
                if self.nodes[m].removed {
                    continue;
                }
                self.nodes[m].removed = true;
                for &c in &self.nodes[m].children {
                    mark_stack.push(c);
                }
            }

            if is_direct_file {
                if let Some(pid) = parent_opt {
                    self.nodes[pid].own_files_size =
                        self.nodes[pid].own_files_size.saturating_sub(delta_size);
                }
            }

            let mut anc = parent_opt;
            while let Some(pid) = anc {
                let pnode = &mut self.nodes[pid];
                pnode.size = pnode.size.saturating_sub(delta_size);
                pnode.file_count = pnode.file_count.saturating_sub(delta_files);
                pnode.dir_count = pnode.dir_count.saturating_sub(delta_dirs);
                anc = pnode.parent;
            }
        }

        // Re-sort active children of every surviving directory.
        let sizes: Vec<u64> = self.nodes.iter().map(|n| n.size).collect();
        for idx in 0..self.nodes.len() {
            if self.nodes[idx].removed || self.nodes[idx].children.is_empty() {
                continue;
            }
            self.nodes[idx]
                .children
                .sort_unstable_by(|&a, &b| sizes[b].cmp(&sizes[a]));
        }
    }
}

fn is_notable_heavy_folder_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "node_modules"
            | "target"
            | "build"
            | "dist"
            | ".git"
            | "cache"
            | "caches"
            | ".cache"
            | "temp"
            | "tmp"
            | "__pycache__"
            | ".venv"
            | "venv"
    )
}

fn normalize_compare_key(path: &str) -> String {
    let norm = normalize_path_for_display(path);
    let trimmed = norm.trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        trimmed.replace('\\', "/").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Squarified treemap layout (Bruls, Huizing, van Wijk) in normalized `[0.0, 1.0]^2` space.
///
/// Assumes `weights` is sorted descending and non-negative.
pub fn squarify(weights: &[f64], aspect_ratio: f64) -> Vec<(f64, f64, f64, f64)> {
    let total: f64 = weights.iter().copied().sum();
    if weights.is_empty() || total <= 0.0 {
        return Vec::new();
    }

    // Work in a rectangle of area `total` matching `aspect_ratio` (`width = sqrt(total * aspect)`, `height = total / width`).
    let rect_w = (total * aspect_ratio).sqrt();
    let rect_h = total / rect_w;

    #[derive(Clone, Copy)]
    struct BoxRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    impl BoxRect {
        fn short_side(self) -> f64 {
            self.w.min(self.h)
        }
    }

    fn worst_aspect(row: &[f64], short_side: f64) -> f64 {
        if row.is_empty() || short_side <= 0.0 {
            return f64::INFINITY;
        }
        let sum: f64 = row.iter().copied().sum();
        let s2 = short_side * short_side;
        let sum2 = sum * sum;
        let mut max_w = 0.0_f64;
        let mut min_w = f64::INFINITY;
        for &w in row {
            if w > max_w {
                max_w = w;
            }
            if w < min_w {
                min_w = w;
            }
        }
        if min_w <= 0.0 || sum2 <= 0.0 {
            return f64::INFINITY;
        }
        ((s2 * max_w) / sum2).max(sum2 / (s2 * min_w))
    }

    let mut out = Vec::with_capacity(weights.len());
    let mut area = BoxRect {
        x: 0.0,
        y: 0.0,
        w: rect_w,
        h: rect_h,
    };
    let mut idx = 0usize;

    let mut flush_row = |row: &[f64], cur: &mut BoxRect| {
        let row_sum: f64 = row.iter().copied().sum();
        if row_sum <= 0.0 || cur.w <= 0.0 || cur.h <= 0.0 {
            for _ in row {
                out.push((0.0, 0.0, 0.0, 0.0));
            }
            return;
        }
        if cur.w >= cur.h {
            // Lay out vertical strip along the left edge.
            let strip_w = (row_sum / cur.h).min(cur.w);
            let mut cy = cur.y;
            for &val in row {
                let tile_h = (val / row_sum) * cur.h;
                out.push((
                    cur.x / rect_w,
                    cy / rect_h,
                    strip_w / rect_w,
                    tile_h / rect_h,
                ));
                cy += tile_h;
            }
            cur.x += strip_w;
            cur.w = (cur.w - strip_w).max(0.0);
        } else {
            // Lay out horizontal strip along the top edge.
            let strip_h = (row_sum / cur.w).min(cur.h);
            let mut cx = cur.x;
            for &val in row {
                let tile_w = (val / row_sum) * cur.w;
                out.push((
                    cx / rect_w,
                    cur.y / rect_h,
                    tile_w / rect_w,
                    strip_h / rect_h,
                ));
                cx += tile_w;
            }
            cur.y += strip_h;
            cur.h = (cur.h - strip_h).max(0.0);
        }
    };

    let mut current_row: Vec<f64> = Vec::new();
    while idx < weights.len() {
        let w = weights[idx];
        let short = area.short_side();
        if current_row.is_empty() {
            current_row.push(w);
            idx += 1;
            continue;
        }
        let cur_worst = worst_aspect(&current_row, short);
        let mut trial = current_row.clone();
        trial.push(w);
        let next_worst = worst_aspect(&trial, short);
        if next_worst <= cur_worst {
            current_row.push(w);
            idx += 1;
        } else {
            flush_row(&current_row, &mut area);
            current_row.clear();
        }
    }
    if !current_row.is_empty() {
        flush_row(&current_row, &mut area);
    }

    out
}

/// Trashes or permanently deletes a local file or folder cleanly from disk.
pub fn remove_local_entry(path: &Path, permanent: bool) -> Result<(), FileSystemError> {
    if permanent {
        let meta = std::fs::symlink_metadata(path)?;
        if meta.is_dir() {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    trash::delete(path).map_err(|e| FileSystemError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn scans_tree_drills_down_and_prunes_deleted_entries() {
        let root = std::env::temp_dir().join(format!("dae-space-analyzer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("alpha/nested")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join("alpha/nested/huge.bin"), vec![1u8; 4096]).unwrap();
        fs::write(root.join("node_modules/pkg/bundle.js"), vec![2u8; 2048]).unwrap();
        fs::write(root.join("readme.txt"), vec![3u8; 512]).unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        let mut tree = scan_directory_tree(&root, &cancel, &|_| {}).expect("scan");
        let snap = tree.snapshot(0, 1.6).expect("root snapshot");
        assert_eq!(snap.total_size, 4096 + 2048 + 512);
        assert_eq!(snap.file_count, 3);
        assert_eq!(snap.children[0].name, "alpha");
        assert_eq!(snap.children[0].size, 4096);
        assert_eq!(snap.top_heavy_files[0].name, "huge.bin");
        assert!(
            snap.top_heavy_dirs
                .iter()
                .any(|d| d.name == "node_modules")
        );

        // Drill into `alpha`.
        let alpha_id = snap.children[0].node_id;
        let sub = tree.snapshot(alpha_id, 1.6).expect("alpha snapshot");
        assert!(sub.can_go_up);
        assert_eq!(sub.total_size, 4096);

        // Live prune `node_modules`.
        let nm_path = tree.node_path(snap.children[1].node_id);
        tree.prune_removed_paths(&[nm_path]);
        let after = tree.snapshot(0, 1.6).expect("after prune");
        assert_eq!(after.total_size, 4096 + 512);
        assert_eq!(after.file_count, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn squarify_partitions_unit_square_without_overflow() {
        let weights = [60.0, 30.0, 20.0, 10.0, 5.0, 2.0];
        let rects = squarify(&weights, 1.5);
        assert_eq!(rects.len(), weights.len());
        let sum_area: f64 = rects.iter().map(|(_, _, w, h)| w * h).sum();
        assert!((sum_area - 1.0).abs() < 1e-6, "area={sum_area}");
        for (x, y, w, h) in rects {
            assert!(x >= -1e-9 && y >= -1e-9);
            assert!(x + w <= 1.0 + 1e-6);
            assert!(y + h <= 1.0 + 1e-6);
        }
    }
}
