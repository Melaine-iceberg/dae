//! Search commands for the explorer: recursive name search and ripgrep-backed
//! content search. Both are local-only; a network backend has no search index
//! and walking it would issue unbounded round trips. A generation counter in
//! [`FileSearchState`] cancels stale traversals when a newer query arrives.

use super::error::FileSystemError;
use super::local;
use super::local::search::{rank_and_truncate, rank_and_truncate_needles};
use super::search_query::{QueryEvalContext, SearchCandidate, SearchQuery, normalized_path_key};
use super::tags;
use super::types::{ContentSearchResponse, EntryKind, SearchEntry, SearchResponse};
use super::vfs;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

#[derive(Default)]
pub struct FileSearchState {
    generation: AtomicU64,
}

/// The process-wide generation counter. One app per process, so this is the
/// lifetime the managed state had; tests keep constructing their own.
fn state() -> &'static FileSearchState {
    static STATE: OnceLock<FileSearchState> = OnceLock::new();
    STATE.get_or_init(FileSearchState::default)
}

impl FileSearchState {
    fn begin(&self) -> u64 {
        self.generation.fetch_add(1, AtomicOrdering::AcqRel) + 1
    }

    fn cancel(&self) {
        self.generation.fetch_add(1, AtomicOrdering::AcqRel);
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(AtomicOrdering::Acquire) == generation
    }
}

/// The visibility filter a name search applies while it walks.
///
/// The shell translates its user-facing buckets into the two bounds once, so
/// "today" is the local midnight the user means rather than a 24-hour window
/// computed in a different timezone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchFilters {
    /// `all`, `folders`, `files` or `images` — the same vocabulary the
    /// listing filter uses.
    pub kind: String,
    /// Entries modified before this are skipped. `None` disables the test.
    pub modified_after: Option<u64>,
    /// Inclusive lower bound on file size, in bytes.
    pub size_min: Option<u64>,
    /// Exclusive upper bound on file size, in bytes.
    pub size_max: Option<u64>,
    /// How many levels below each root to look. `None` walks the whole tree;
    /// `Some(1)` is the "this folder" scope and only reads the directory the
    /// user is standing in.
    pub max_depth: Option<usize>,
}

impl SearchFilters {
    /// Whether `entry` survives every active bucket. Directories have no size,
    /// so the size bounds only apply to files, exactly like the listing filter.
    pub fn keeps(&self, entry: &SearchEntry) -> bool {
        if self
            .modified_after
            .is_some_and(|cutoff| cutoff > 0 && entry.modified_at.unwrap_or(0) < cutoff)
        {
            return false;
        }

        match self.kind.as_str() {
            "folders" if entry.kind != EntryKind::Directory => return false,
            "files" if entry.kind != EntryKind::File => return false,
            "images" if entry.kind != EntryKind::File || !is_image_name(&entry.name) => {
                return false;
            }
            _ => {}
        }

        if entry.kind == EntryKind::File {
            let size = entry.size.unwrap_or(0);
            if self.size_min.is_some_and(|min| size < min) {
                return false;
            }
            if self.size_max.is_some_and(|max| size >= max) {
                return false;
            }
        }

        true
    }

    /// Whether this filter needs no entry metadata beyond the name and the
    /// directory bit the index already carries: no kind restriction (telling
    /// a symlink from a file would need a stat), no size/date bounds and no
    /// depth limit.
    fn is_name_only(&self) -> bool {
        matches!(self.kind.as_str(), "" | "all")
            && self.modified_after.is_none_or(|cutoff| cutoff == 0)
            && self.size_min.is_none()
            && self.size_max.is_none()
            && self.max_depth.is_none()
    }
}

/// One search across one or more roots, optionally narrowed to tags.
///
/// `text` may carry `tag:` tokens (`tag:work`, `tag:work,home`); they are
/// stripped from the name match and resolved against the tag definitions.
/// `tags` is the same filter supplied by a click rather than by typing, so the
/// sidebar and the search field reach one implementation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchRequest {
    pub text: String,
    /// Absolute paths to walk. Every one must be local; a remote root is
    /// rejected rather than silently skipped, because a result set that
    /// quietly lacks a whole volume is worse than an error.
    pub roots: Vec<String>,
    /// Tag ids to require. `tag:` tokens in `text` are added to this.
    pub tags: Vec<String>,
    pub filters: SearchFilters,
}

/// See `commands::search_directory` for the contract; this half is engine-free.
pub async fn search(request: SearchRequest) -> Result<SearchResponse, FileSystemError> {
    let generation = state().begin();

    tokio::task::spawn_blocking(move || {
        let is_current = || state().is_current(generation);
        search_local(request, &is_current)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

pub(crate) fn build_tag_eval_context(tag_names: &[String]) -> QueryEvalContext {
    let definitions = tags::definitions();
    let mut ctx = QueryEvalContext::default();
    for raw_name in tag_names {
        let lower = raw_name.to_lowercase();
        if let Some(def) = definitions
            .iter()
            .find(|d| d.id == *raw_name || d.name.eq_ignore_ascii_case(raw_name))
        {
            let set: HashSet<String> = tags::paths_with_tags(std::slice::from_ref(&def.id))
                .into_iter()
                .map(|p| normalized_path_key(&p))
                .collect();
            for p in &set {
                ctx.tagged_paths.insert(p.clone());
            }
            ctx.per_tag_paths.push((lower, set));
        } else {
            ctx.per_tag_paths.push((lower, HashSet::new()));
        }
    }
    ctx
}

fn search_local(
    request: SearchRequest,
    is_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<SearchResponse, FileSystemError> {
    let (local_roots, non_local_roots): (Vec<String>, Vec<String>) = request
        .roots
        .iter()
        .cloned()
        .partition(|root| vfs::is_local_path(root));

    let (plain_text, typed_tags) = split_tag_tokens(&request.text);
    let parsed = SearchQuery::parse(&request.text);

    // Pure non-local roots (archive views, SFTP, SMB, WebDAV, FTP, S3, cloud):
    // dispatch straight to each backend's `search` implementation.
    if local_roots.is_empty() && !non_local_roots.is_empty() {
        let mut combined = Vec::new();
        let mut truncated = false;
        for root in &non_local_roots {
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            let backend = vfs::resolve(root)?;
            let response = backend.search(root, &request.text, &request.filters, is_current)?;
            truncated |= response.truncated;
            combined.extend(response.entries);
        }
        truncated |= combined.len() > MAX_RESULTS;
        let entries = if parsed.has_syntax {
            rank_and_truncate_needles(combined, &parsed.ranking_needles())
        } else {
            rank_and_truncate(combined, &plain_text.to_lowercase())
        };
        return Ok(SearchResponse { entries, truncated });
    }

    // Mixed roots: run local search on local roots and merge remote/archive hits.
    if !non_local_roots.is_empty() {
        let mut local_req = request.clone();
        local_req.roots = local_roots;
        let mut resp = search_local(local_req, is_current)?;
        for root in &non_local_roots {
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            if let Ok(backend) = vfs::resolve(root)
                && let Ok(remote_resp) =
                    backend.search(root, &request.text, &request.filters, is_current)
            {
                resp.truncated |= remote_resp.truncated;
                resp.entries.extend(remote_resp.entries);
            }
        }
        resp.truncated |= resp.entries.len() > MAX_RESULTS;
        resp.entries = if parsed.has_syntax {
            rank_and_truncate_needles(resp.entries, &parsed.ranking_needles())
        } else {
            rank_and_truncate(resp.entries, &plain_text.to_lowercase())
        };
        return Ok(resp);
    }

    // Pure `tag:...` + optional clicked sidebar tag without other advanced operators:
    // keep the fast index-backed tag path.
    if plain_text.is_empty() && (!typed_tags.is_empty() || !request.tags.is_empty()) {
        let Some(tag_ids) = merge_tag_ids(&request.tags, &typed_tags, &tags::definitions()) else {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        };
        return tagged_search(&tag_ids, &request);
    }

    if !parsed.has_syntax {
        let Some(tag_ids) = merge_tag_ids(&request.tags, &typed_tags, &tags::definitions()) else {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        };
        let text = plain_text;
        if text.is_empty() && tag_ids.is_empty() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }

        const INDEX_QUERY_LIMIT: usize = 5 * MAX_RESULTS;

        let folded_text = text.to_lowercase();
        let covered_flags: Vec<bool> = request
            .roots
            .iter()
            .map(|root| super::file_index::covered(root))
            .collect();
        let all_roots_covered = covered_flags.iter().all(|covered| *covered);
        // A name-only filter needs no entry metadata to rank: the index
        // supplies each row's directory bit, so up to `INDEX_QUERY_LIMIT`
        // candidates are ranked and cut to the shown 200 before the stat calls
        // that fill size/time. Other filters keep the per-row stat because the
        // filter itself reads the metadata.
        let metadata_fast_path = request.filters.is_name_only();

        let mut candidates: Vec<SearchEntry> = Vec::new();
        let mut truncated = false;
        for (root, covered) in request.roots.iter().zip(covered_flags.iter().copied()) {
            if covered {
                if metadata_fast_path {
                    let hits = super::file_index::query_with_kind(root, &text, INDEX_QUERY_LIMIT);
                    truncated |= hits.len() >= INDEX_QUERY_LIMIT;
                    for (path, is_dir) in hits {
                        if !is_current() {
                            return Ok(SearchResponse {
                                entries: Vec::new(),
                                truncated: false,
                            });
                        }
                        let name = super::types::display_name_from_path(&path);
                        if !name.to_lowercase().contains(&folded_text) {
                            continue;
                        }
                        let relative_path = relative_to(&path, root);
                        candidates.push(SearchEntry {
                            name,
                            path,
                            relative_path,
                            kind: if is_dir {
                                EntryKind::Directory
                            } else {
                                EntryKind::File
                            },
                            modified_at: None,
                            size: None,
                            hidden: false,
                            read_only: false,
                        });
                    }
                } else {
                    let paths = super::file_index::query(root, &text, INDEX_QUERY_LIMIT);
                    truncated |= paths.len() >= INDEX_QUERY_LIMIT;
                    for path in paths {
                        if !is_current() {
                            return Ok(SearchResponse {
                                entries: Vec::new(),
                                truncated: false,
                            });
                        }
                        if let Some(entry) = index_entry(&path, root, &text, &request.filters) {
                            candidates.push(entry);
                        }
                    }
                }
                continue;
            }

            let backend = vfs::resolve(root)?;
            let response = backend.search(root, &text, &request.filters, is_current)?;
            truncated |= response.truncated;
            candidates.extend(response.entries);
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            // Start indexing after the foreground walk rather than before it:
            // on Linux the feeder's crawl is another full-tree traversal with
            // inotify watches, and running both at once slows the search the
            // user is waiting on. `ensure` only spawns the feeder thread.
            super::file_index::ensure(root);
        }
        let platform_index_wanted = text.chars().count() >= 2;
        if all_roots_covered && !request.roots.is_empty() && platform_index_wanted {
            log::debug!(
                target: "dae::search",
                "platform index skipped: dae's index covers every root"
            );
        }
        if !all_roots_covered && platform_index_wanted {
            let mut seen: HashSet<String> = candidates
                .iter()
                .map(|entry| path_key(&entry.path))
                .collect();
            let mut added = 0usize;
            for hit in super::search_index::query(&text, "", MAX_RESULTS) {
                if added >= MAX_RESULTS {
                    break;
                }
                if !seen.insert(path_key(&hit.path)) {
                    continue;
                }
                let Some(root) = request
                    .roots
                    .iter()
                    .find(|root| path_is_under(&hit.path, root))
                else {
                    continue;
                };
                let Some(entry) = platform_index_entry(&hit, root, &text, &request.filters) else {
                    continue;
                };
                candidates.push(entry);
                added += 1;
            }
            if added > 0 {
                log::debug!(target: "dae::search", "index added {added} result(s)");
            }
        }

        if !tag_ids.is_empty() {
            let paths: Vec<String> = candidates.iter().map(|entry| entry.path.clone()).collect();
            let tagged: Vec<Vec<String>> = tags::tags_for(&paths)
                .into_iter()
                .map(|entry| entry.tag_ids)
                .collect();
            let mut tagged = tagged.into_iter();
            candidates.retain(|_| {
                tagged
                    .next()
                    .is_some_and(|ids| tag_ids.iter().all(|id| ids.contains(id)))
            });
        }

        truncated |= candidates.len() > MAX_RESULTS;
        let mut entries = rank_and_truncate(candidates, &folded_text);
        if metadata_fast_path {
            let mut filled = Vec::with_capacity(entries.len());
            for mut entry in entries {
                let Ok(backend) = vfs::resolve(&entry.path) else {
                    continue;
                };
                let Ok(stat) = backend.stat(&entry.path) else {
                    continue;
                };
                entry.kind = stat.kind;
                entry.size = (stat.kind == EntryKind::File).then_some(stat.size);
                entry.modified_at = stat.modified_at;
                filled.push(entry);
            }
            entries = rank_and_truncate(filled, &folded_text);
        }
        return Ok(SearchResponse { entries, truncated });
    }

    if parsed.is_empty() {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    }

    let Some(clicked_tag_ids) = merge_tag_ids(&request.tags, &[], &tags::definitions()) else {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    };
    let tag_ctx = if parsed.referenced_tags.is_empty() {
        None
    } else {
        Some(build_tag_eval_context(&parsed.referenced_tags))
    };

    const INDEX_QUERY_LIMIT: usize = 5 * MAX_RESULTS;
    let mut candidates: Vec<SearchEntry> = Vec::new();
    let mut truncated = false;
    let mut all_roots_covered = true;

    for root in &request.roots {
        let covered = super::file_index::covered(root);
        all_roots_covered &= covered;
        if covered {
            let mut cancelled = false;
            super::file_index::query_advanced(root, &parsed, |path| {
                if !is_current() {
                    cancelled = true;
                    return ControlFlow::Break(());
                }
                if let Some(entry) =
                    index_entry_parsed(path, root, &parsed, tag_ctx.as_ref(), &request.filters)
                {
                    candidates.push(entry);
                    if candidates.len() >= INDEX_QUERY_LIMIT {
                        truncated = true;
                        return ControlFlow::Break(());
                    }
                }
                ControlFlow::Continue(())
            });
            if cancelled {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            continue;
        }

        let backend = vfs::resolve(root)?;
        let response = backend.search(root, &request.text, &request.filters, is_current)?;
        truncated |= response.truncated;
        candidates.extend(response.entries);
        if !is_current() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        // See the plain-text branch: never compete with the foreground walk.
        super::file_index::ensure(root);
    }

    let hints = parsed.os_index_hints();
    let platform_hint = hints.iter().find(|h| h.chars().count() >= 2);
    if !all_roots_covered {
        if let Some(hint) = platform_hint {
            let mut seen: HashSet<String> = candidates
                .iter()
                .map(|entry| path_key(&entry.path))
                .collect();
            let mut added = 0usize;
            let conditions = parsed.os_index_conditions();
            for hit in super::search_index::query(hint, &conditions, MAX_RESULTS) {
                if added >= MAX_RESULTS {
                    break;
                }
                if !seen.insert(path_key(&hit.path)) {
                    continue;
                }
                let Some(root) = request
                    .roots
                    .iter()
                    .find(|root| path_is_under(&hit.path, root))
                else {
                    continue;
                };
                let Some(entry) = platform_index_entry_parsed(
                    &hit,
                    root,
                    &parsed,
                    tag_ctx.as_ref(),
                    &request.filters,
                ) else {
                    continue;
                };
                candidates.push(entry);
                added += 1;
            }
        }
    }

    if !clicked_tag_ids.is_empty() {
        let paths: Vec<String> = candidates.iter().map(|entry| entry.path.clone()).collect();
        let tagged: Vec<Vec<String>> = tags::tags_for(&paths)
            .into_iter()
            .map(|entry| entry.tag_ids)
            .collect();
        let mut tagged = tagged.into_iter();
        candidates.retain(|_| {
            tagged
                .next()
                .is_some_and(|ids| clicked_tag_ids.iter().all(|id| ids.contains(id)))
        });
    }

    truncated |= candidates.len() > MAX_RESULTS;
    Ok(SearchResponse {
        entries: rank_and_truncate_needles(candidates, &parsed.ranking_needles()),
        truncated,
    })
}

/// Whether `relative` is at most `depth` levels below its root. The walk is
/// bounded by the same number; this is what holds the platform index's
/// contributions to the scope the user picked.
fn depth_within(relative: &str, depth: usize) -> bool {
    let separators = relative
        .chars()
        .filter(|ch| *ch == '/' || *ch == '\\')
        .count();
    separators < depth
}

/// The results ceiling the shell shows. `local::search` ranks against the same
/// number internally; the merged set is cut here again so several roots cannot
/// multiply it.
const MAX_RESULTS: usize = 200;

/// Tag-only results: the index answers which paths carry the tags, and each
/// path is stat-ed once to fill the columns the result list paints.
fn tagged_search(
    tag_ids: &[String],
    request: &SearchRequest,
) -> Result<SearchResponse, FileSystemError> {
    let mut entries = Vec::new();
    for path in tags::paths_with_tags(tag_ids) {
        let Some(root) = request.roots.iter().find(|root| path_is_under(&path, root)) else {
            continue;
        };
        // The index outlived the file; a tag search reports what exists.
        if let Some(entry) = index_entry(&path, root, "", &request.filters) {
            entries.push(entry);
        }
    }

    let truncated = entries.len() > MAX_RESULTS;
    Ok(SearchResponse {
        entries: rank_and_truncate(entries, ""),
        truncated,
    })
}

/// One result row for a path the tag store or the platform index named.
///
/// `text` empty means "no name filter" (tag-only results). The row is stat-ed
/// once for the columns the list paints; a path that vanished contributes
/// nothing. Hidden/read-only flags are left false: the walk is the only source
/// that fills them, and a result row uses them for nothing but a badge.
fn index_entry(path: &str, root: &str, text: &str, filters: &SearchFilters) -> Option<SearchEntry> {
    index_entry_facts(path, None, root, text, filters)
}

/// An OS-index hit: the same merge, with the index's own metadata when it
/// published enough of it to skip the stat.
fn platform_index_entry(
    hit: &super::search_index::IndexHit,
    root: &str,
    text: &str,
    filters: &SearchFilters,
) -> Option<SearchEntry> {
    index_entry_facts(&hit.path, Some(hit), root, text, filters)
}

fn index_entry_facts(
    path: &str,
    hit: Option<&super::search_index::IndexHit>,
    root: &str,
    text: &str,
    filters: &SearchFilters,
) -> Option<SearchEntry> {
    let name = super::types::display_name_from_path(path);
    if !text.is_empty() && !name.to_lowercase().contains(&text.to_lowercase()) {
        return None;
    }
    let (kind, size, modified_at, hidden, read_only) = match hit.and_then(indexed_facts) {
        Some(facts) => facts,
        None => {
            let backend = vfs::resolve(path).ok()?;
            let stat = backend.stat(path).ok()?;
            (stat.kind, stat.size, stat.modified_at, false, false)
        }
    };
    let relative = relative_to(path, root);
    let entry = SearchEntry {
        name,
        path: path.to_owned(),
        relative_path: relative,
        kind,
        modified_at,
        size: (kind == EntryKind::File).then_some(size),
        hidden,
        read_only,
    };
    let in_scope = filters
        .max_depth
        .is_none_or(|depth| depth_within(&entry.relative_path, depth));
    (in_scope && filters.keeps(&entry)).then_some(entry)
}

fn index_entry_parsed(
    path: &str,
    root: &str,
    parsed: &SearchQuery,
    tag_ctx: Option<&QueryEvalContext>,
    filters: &SearchFilters,
) -> Option<SearchEntry> {
    index_entry_parsed_facts(path, None, root, parsed, tag_ctx, filters)
}

/// The syntax-query variant for an OS-index hit.
fn platform_index_entry_parsed(
    hit: &super::search_index::IndexHit,
    root: &str,
    parsed: &SearchQuery,
    tag_ctx: Option<&QueryEvalContext>,
    filters: &SearchFilters,
) -> Option<SearchEntry> {
    index_entry_parsed_facts(&hit.path, Some(hit), root, parsed, tag_ctx, filters)
}

fn index_entry_parsed_facts(
    path: &str,
    hit: Option<&super::search_index::IndexHit>,
    root: &str,
    parsed: &SearchQuery,
    tag_ctx: Option<&QueryEvalContext>,
    filters: &SearchFilters,
) -> Option<SearchEntry> {
    let name = super::types::display_name_from_path(path);
    let relative = relative_to(path, root);
    if let Some(depth) = filters.max_depth {
        if !depth_within(&relative, depth) {
            return None;
        }
    }
    let (kind, size, modified_at, hidden, read_only) = match hit.and_then(indexed_facts) {
        Some(facts) => facts,
        None => {
            let backend = vfs::resolve(path).ok()?;
            let stat = backend.stat(path).ok()?;
            (stat.kind, stat.size, stat.modified_at, false, false)
        }
    };
    let entry = SearchEntry {
        name,
        path: path.to_owned(),
        relative_path: relative,
        kind,
        modified_at,
        size: (kind == EntryKind::File).then_some(size),
        hidden,
        read_only,
    };
    let cand = SearchCandidate {
        name: &entry.name,
        path: &entry.path,
        relative_path: &entry.relative_path,
        is_dir: entry.kind == EntryKind::Directory,
        size: entry.size,
        modified_at: entry.modified_at,
    };
    (parsed.matches(&cand, tag_ctx) && filters.keeps(&entry)).then_some(entry)
}

/// Facts the index already published for a hit, or `None` when it did not
/// give enough to skip the stat. The attributes tell file from directory, the
/// size is meaningful for files only, and a missing modification time would
/// silently disable every `dm:` predicate — so any gap falls back to a stat.
#[cfg(windows)]
fn indexed_facts(
    hit: &super::search_index::IndexHit,
) -> Option<(EntryKind, u64, Option<u64>, bool, bool)> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
    };

    let attributes = hit.attributes?;
    let modified_at = hit.modified_ms?;
    let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let size = if is_dir { 0 } else { hit.size? };
    Some((
        if is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        size,
        Some(modified_at),
        attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0,
        attributes & FILE_ATTRIBUTE_READONLY.0 != 0,
    ))
}

/// The portable indexes (tracker, baloo) only name paths, so every hit is
/// stat-ed.
#[cfg(not(windows))]
fn indexed_facts(
    _hit: &super::search_index::IndexHit,
) -> Option<(EntryKind, u64, Option<u64>, bool, bool)> {
    None
}

fn path_is_under(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches(['/', '\\']);
    // The platform index answers in its own casing (`System.ItemUrl`
    // lower-cases the profile name); on a case-insensitive file system that is
    // the same directory, so the comparison folds too.
    if cfg!(any(windows, target_os = "macos")) {
        let path = path.to_lowercase();
        let root = root.to_lowercase();
        return path
            .strip_prefix(&root)
            .is_some_and(|rest| rest.starts_with(['/', '\\']))
            || path == root;
    }
    path.strip_prefix(root)
        .is_some_and(|rest| rest.starts_with(['/', '\\']))
        || path == root
}

/// `path` relative to `root`, with the platform's casing rules. The caller has
/// already established that the path is under the root; a spelling difference
/// only changes how the slice is found.
fn relative_to(path: &str, root: &str) -> String {
    let root = root.trim_end_matches(['/', '\\']);
    if let Some(rest) = path.strip_prefix(root) {
        return rest.trim_start_matches(['/', '\\']).to_owned();
    }
    let folded_root = root.to_lowercase();
    if path.to_lowercase().starts_with(&folded_root) {
        return path[root.len().min(path.len())..]
            .trim_start_matches(['/', '\\'])
            .to_owned();
    }
    path.to_owned()
}

/// Splits `tag:` tokens out of the query. Both colons are accepted: a CJK
/// keyboard's full-width colon is what a user typing Chinese actually enters.
/// Combines the ids a click supplied with the names the query typed. `None`
/// means a typed name names no definition; every requested id has to exist for
/// the filter to mean what the user asked.
fn merge_tag_ids(
    requested: &[String],
    typed_names: &[String],
    definitions: &[tags::TagDefinition],
) -> Option<Vec<String>> {
    let mut ids = requested.to_vec();
    for name in typed_names {
        let definition = definitions.iter().find(|definition| {
            definition.id == *name || definition.name.eq_ignore_ascii_case(name)
        })?;
        if !ids.contains(&definition.id) {
            ids.push(definition.id.clone());
        }
    }
    Some(ids)
}

fn split_tag_tokens(text: &str) -> (String, Vec<String>) {
    let mut words: Vec<&str> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for token in text.split_whitespace() {
        let stripped = token
            .strip_prefix("tag:")
            .or_else(|| token.strip_prefix("tag："));
        match stripped {
            Some(list) => {
                for name in list.split(',') {
                    let name = name.trim();
                    if !name.is_empty() && !tags.iter().any(|tag| tag == name) {
                        tags.push(name.to_owned());
                    }
                }
            }
            None => words.push(token),
        }
    }
    (words.join(" "), tags)
}

/// The key two spellings of one path share on this platform.
fn path_key(path: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

fn is_image_name(name: &str) -> bool {
    const IMAGE: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff", "heic", "avif",
    ];
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| {
        IMAGE
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(extension))
    })
}

/// See `commands::cancel_search` for the contract; this half is engine-free.
pub fn cancel_search() {
    state().cancel();
}

/// Bounded breadth-first name search shared by remote VFS backends (SFTP, SMB,
/// WebDAV, FTP, Cloud). Caps depth, directories visited, and result count so
/// searching a network share cannot hang or run unbounded round trips.
pub(crate) fn search_vfs_tree(
    backend: &dyn vfs::FileSystemBackend,
    root: &str,
    query: &str,
    filters: &SearchFilters,
    is_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<SearchResponse, FileSystemError> {
    use std::collections::VecDeque;

    const MAX_REMOTE_DEPTH: usize = 6;
    const MAX_REMOTE_DIRS: usize = 150;

    let query = query.trim();
    if query.is_empty() {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    }

    let parsed = SearchQuery::parse(query);
    if parsed.has_syntax && parsed.is_empty() {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    }
    let folded_query = query.to_lowercase();
    let max_depth = filters
        .max_depth
        .map_or(MAX_REMOTE_DEPTH, |d| d.min(MAX_REMOTE_DEPTH));
    let root_norm = root.trim_end_matches(['/', '\\']);

    let mut queue = VecDeque::new();
    queue.push_back((root.to_owned(), 0usize));
    let mut visited_dirs = 0usize;
    let mut candidates = Vec::new();
    let mut truncated = false;

    while let Some((dir, depth)) = queue.pop_front() {
        if !is_current() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        if visited_dirs >= MAX_REMOTE_DIRS {
            truncated = true;
            break;
        }
        visited_dirs += 1;

        let view = match backend.read_dir(&dir) {
            Ok(view) => view,
            Err(_) if depth > 0 => continue,
            Err(err) => return Err(err),
        };

        for entry in view.entries {
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            if local::is_always_ignored_name(entry.name.as_bytes()) {
                continue;
            }
            let relative = relative_to(&entry.path, root_norm);
            let is_dir = entry.kind == EntryKind::Directory;
            let matched = if parsed.has_syntax {
                let cand = SearchCandidate {
                    name: &entry.name,
                    path: &entry.path,
                    relative_path: &relative,
                    is_dir,
                    size: entry.size,
                    modified_at: entry.modified_at,
                };
                parsed.matches(&cand, None)
            } else {
                entry.name.to_lowercase().contains(&folded_query)
            };

            if matched {
                let hit = SearchEntry {
                    name: entry.name.clone(),
                    path: entry.path.clone(),
                    relative_path: relative,
                    kind: entry.kind,
                    modified_at: entry.modified_at,
                    size: entry.size,
                    hidden: entry.hidden,
                    read_only: entry.read_only,
                };
                if filters.keeps(&hit) {
                    candidates.push(hit);
                    if candidates.len() >= 5 * MAX_RESULTS {
                        truncated = true;
                        break;
                    }
                }
            }

            if is_dir && depth + 1 < max_depth {
                queue.push_back((entry.path, depth + 1));
            }
        }
        if candidates.len() >= 5 * MAX_RESULTS {
            break;
        }
    }

    truncated |= candidates.len() > MAX_RESULTS;
    let entries = if parsed.has_syntax {
        rank_and_truncate_needles(candidates, &parsed.ranking_needles())
    } else {
        rank_and_truncate(candidates, &folded_query)
    };
    Ok(SearchResponse { entries, truncated })
}

#[derive(Clone, Debug, Default)]
pub struct ContentSearchRequest {
    pub path: String,
    pub query: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub file_filter: Option<String>,
    pub exclude_filter: Option<String>,
    pub max_files: usize,
    pub max_matches_per_file: usize,
}

/// See `commands::search_file_contents` for the contract; this half is engine-free.
pub async fn search_file_contents(
    path: String,
    query: String,
    is_regex: bool,
    case_sensitive: bool,
    file_filter: Option<String>,
) -> Result<ContentSearchResponse, FileSystemError> {
    search_file_contents_with_options(ContentSearchRequest {
        path,
        query,
        is_regex,
        case_sensitive,
        whole_word: false,
        file_filter,
        exclude_filter: None,
        max_files: 0,
        max_matches_per_file: 0,
    })
    .await
}

pub async fn search_file_contents_with_options(
    request: ContentSearchRequest,
) -> Result<ContentSearchResponse, FileSystemError> {
    if !vfs::is_local_path(&request.path) {
        return Err(FileSystemError::InvalidInput(
            "fs.content_search_local_only".into(),
        ));
    }

    let generation = state().begin();

    tokio::task::spawn_blocking(move || {
        let is_current = move || state().is_current(generation);
        local::search_file_contents_sync(
            PathBuf::from(request.path),
            &local::ContentSearchParams {
                query: &request.query,
                is_regex: request.is_regex,
                case_sensitive: request.case_sensitive,
                whole_word: request.whole_word,
                file_filter: request.file_filter.as_deref(),
                exclude_filter: request.exclude_filter.as_deref(),
                max_files: request.max_files,
                max_matches_per_file: request.max_matches_per_file,
            },
            &is_current,
        )
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

pub async fn preview_replace_contents(
    request: ContentSearchRequest,
    replacement: String,
) -> Result<crate::types::ContentReplacePreview, FileSystemError> {
    if !vfs::is_local_path(&request.path) {
        return Err(FileSystemError::InvalidInput(
            "fs.content_search_local_only".into(),
        ));
    }

    let generation = state().begin();
    tokio::task::spawn_blocking(move || {
        let is_current = move || state().is_current(generation);
        local::preview_replace_in_files_sync(
            PathBuf::from(request.path),
            &local::ContentSearchParams {
                query: &request.query,
                is_regex: request.is_regex,
                case_sensitive: request.case_sensitive,
                whole_word: request.whole_word,
                file_filter: request.file_filter.as_deref(),
                exclude_filter: request.exclude_filter.as_deref(),
                max_files: request.max_files,
                max_matches_per_file: request.max_matches_per_file,
            },
            &replacement,
            &is_current,
        )
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

pub async fn apply_replace_contents(
    request: ContentSearchRequest,
    replacement: String,
    target_files: Vec<String>,
) -> Result<crate::types::ContentReplaceResult, FileSystemError> {
    for path in &target_files {
        if !vfs::is_local_path(path) {
            return Err(FileSystemError::InvalidInput(
                "fs.content_search_local_only".into(),
            ));
        }
    }
    tokio::task::spawn_blocking(move || {
        local::apply_replace_in_files_sync(
            &local::ContentSearchParams {
                query: &request.query,
                is_regex: request.is_regex,
                case_sensitive: request.case_sensitive,
                whole_word: request.whole_word,
                file_filter: request.file_filter.as_deref(),
                exclude_filter: request.exclude_filter.as_deref(),
                max_files: request.max_files,
                max_matches_per_file: request.max_matches_per_file,
            },
            &replacement,
            &target_files,
        )
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_vfs_tree_respects_depth_ignores_and_syntax() {
        use crate::fs::types::{DirectoryEntry, DirectoryView, EntryStat, NewEntryKind};
        use std::io::{Read, Write};

        struct MockBackend;
        impl vfs::FileSystemBackend for MockBackend {
            fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
                let entries = match path {
                    "mock://host" => vec![
                        DirectoryEntry {
                            name: "src".into(),
                            path: "mock://host/src".into(),
                            kind: EntryKind::Directory,
                            modified_at: None,
                            created_at: None,
                            created_fallback: false,
                            size: None,
                            hidden: false,
                            read_only: false,
                            broken_link: None,
                            attributes: 0,
                        },
                        DirectoryEntry {
                            name: "node_modules".into(),
                            path: "mock://host/node_modules".into(),
                            kind: EntryKind::Directory,
                            modified_at: None,
                            created_at: None,
                            created_fallback: false,
                            size: None,
                            hidden: false,
                            read_only: false,
                            broken_link: None,
                            attributes: 0,
                        },
                        DirectoryEntry {
                            name: "readme.md".into(),
                            path: "mock://host/readme.md".into(),
                            kind: EntryKind::File,
                            modified_at: None,
                            created_at: None,
                            created_fallback: false,
                            size: Some(12),
                            hidden: false,
                            read_only: false,
                            broken_link: None,
                            attributes: 0,
                        },
                    ],
                    "mock://host/src" => vec![DirectoryEntry {
                        name: "main.rs".into(),
                        path: "mock://host/src/main.rs".into(),
                        kind: EntryKind::File,
                        modified_at: None,
                        created_at: None,
                        created_fallback: false,
                        size: Some(256),
                        hidden: false,
                        read_only: false,
                        broken_link: None,
                        attributes: 0,
                    }],
                    "mock://host/node_modules" => vec![DirectoryEntry {
                        name: "ignored.rs".into(),
                        path: "mock://host/node_modules/ignored.rs".into(),
                        kind: EntryKind::File,
                        modified_at: None,
                        created_at: None,
                        created_fallback: false,
                        size: Some(64),
                        hidden: false,
                        read_only: false,
                        broken_link: None,
                        attributes: 0,
                    }],
                    _ => Vec::new(),
                };
                Ok(DirectoryView {
                    path: path.into(),
                    breadcrumbs: Vec::new(),
                    entries,
                    stream_id: None,
                })
            }
            fn create_entry(&self, _: &str, _: &str, _: NewEntryKind) -> Result<String, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn rename_entry(&self, _: &str, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn stat(&self, _: &str) -> Result<EntryStat, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn mkdir(&self, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn open_read(&self, _: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn open_write(&self, _: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn remove(&self, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
            fn rename_to(&self, _: &str, _: &str) -> Result<(), FileSystemError> {
                Err(FileSystemError::Unsupported("mock".into()))
            }
        }

        let backend = MockBackend;
        let res = search_vfs_tree(&backend, "mock://host", "*.rs", &SearchFilters::default(), &|| true)
            .expect("vfs tree search");
        let names: Vec<&str> = res.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["main.rs"]);

        let shallow = search_vfs_tree(
            &backend,
            "mock://host",
            "*.rs",
            &SearchFilters {
                max_depth: Some(1),
                ..SearchFilters::default()
            },
            &|| true,
        )
        .expect("shallow vfs search");
        assert!(shallow.entries.is_empty());
    }

    #[tokio::test]
    async fn content_search_keeps_its_own_rejection() {
        let error = search_file_contents(
            "smb://nas/media".to_owned(),
            "resize".to_owned(),
            false,
            false,
            None,
        )
        .await
        .expect_err("remote content search must be rejected");
        assert!(
            matches!(
                &error,
                FileSystemError::InvalidInput(message)
                    if message == "fs.content_search_local_only"
            ),
            "{error}"
        );
    }

    use crate::fs::tags::TagDefinition;

    fn definition(id: &str, name: &str) -> TagDefinition {
        TagDefinition {
            id: id.to_owned(),
            name: name.to_owned(),
            color: "#4c8dff".to_owned(),
        }
    }

    fn entry(kind: EntryKind, name: &str, size: Option<u64>, modified: Option<u64>) -> SearchEntry {
        SearchEntry {
            name: name.to_owned(),
            path: format!("C:/root/{name}"),
            relative_path: name.to_owned(),
            kind,
            modified_at: modified,
            size,
            hidden: false,
            read_only: false,
        }
    }

    #[test]
    fn tag_tokens_are_split_from_the_name_and_accept_both_colons() {
        let (text, tags) = split_tag_tokens("report tag:work,home tag：重要");
        assert_eq!(text, "report");
        assert_eq!(tags, vec!["work", "home", "重要"]);

        let (text, tags) = split_tag_tokens("tag:work");
        assert_eq!(text, "");
        assert_eq!(tags, vec!["work"]);

        let (text, tags) = split_tag_tokens("  quarterly report ");
        assert_eq!(text, "quarterly report");
        assert!(tags.is_empty());
    }

    #[test]
    fn typed_tag_names_resolve_to_ids_and_unknown_names_match_nothing() {
        let definitions = [definition("work", "Work"), definition("home", "Home")];
        let merged = merge_tag_ids(&[], &["Home".to_owned()], &definitions).expect("resolved");
        assert_eq!(merged, vec!["home"]);

        let merged = merge_tag_ids(&["work".to_owned()], &["work".to_owned()], &definitions)
            .expect("resolved");
        assert_eq!(merged, vec!["work"], "an id supplied twice is one filter");

        assert!(merge_tag_ids(&[], &["nope".to_owned()], &definitions).is_none());
    }

    #[test]
    fn filters_apply_kind_date_and_size_the_way_the_listing_does() {
        let filters = SearchFilters {
            kind: "images".to_owned(),
            modified_after: Some(1_000),
            size_min: Some(10),
            size_max: Some(100),
            ..SearchFilters::default()
        };
        assert!(filters.keeps(&entry(EntryKind::File, "a.PNG", Some(50), Some(2_000))));
        assert!(!filters.keeps(&entry(EntryKind::File, "a.txt", Some(50), Some(2_000))));
        assert!(!filters.keeps(&entry(EntryKind::File, "a.png", Some(5), Some(2_000))));
        assert!(!filters.keeps(&entry(EntryKind::File, "a.png", Some(500), Some(2_000))));
        assert!(!filters.keeps(&entry(EntryKind::File, "a.png", Some(50), Some(999))));

        let folders = SearchFilters {
            kind: "folders".to_owned(),
            ..SearchFilters::default()
        };
        assert!(folders.keeps(&entry(EntryKind::Directory, "src", None, None)));
        assert!(!folders.keeps(&entry(EntryKind::File, "src", None, None)));
    }

    /// First-search latency over an uncovered tree; used for the round 4 A/B.
    ///
    /// ```bash
    /// DAE_SEARCH_BENCH=/tmp/dae-search-bench \
    ///   cargo test -p dae-core --lib --release -- --ignored --nocapture \
    ///   reports_first_search_latency
    /// ```
    #[test]
    #[ignore = "prints first-search latency for DAE_SEARCH_BENCH"]
    fn reports_first_search_latency() {
        use super::super::file_index;
        use crate::types::path_to_string;
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_SEARCH_BENCH") else {
            panic!("set DAE_SEARCH_BENCH to a directory to measure");
        };
        let root_path = dunce::canonicalize(&root).expect("canonicalize the benchmark root");
        let root = path_to_string(&root_path);
        let db = tempfile::tempdir().expect("create the index db dir");
        file_index::use_test_dir(db.path().to_path_buf());

        let runtime = tokio::runtime::Runtime::new().expect("create the runtime");
        let started = Instant::now();
        let response = runtime
            .block_on(search(SearchRequest {
                text: "needle".to_owned(),
                roots: vec![root.clone()],
                ..SearchRequest::default()
            }))
            .expect("search the uncovered root");
        let elapsed = started.elapsed();
        println!(
            "first-search entries={} elapsed_us={}",
            response.entries.len(),
            elapsed.as_micros()
        );
    }

    #[test]
    fn tag_only_roots_match_at_a_path_boundary() {
        assert!(path_is_under(r"C:\code\dae\a.txt", r"C:\code\dae"));
        assert!(path_is_under("smb://nas/share/a.txt", "smb://nas/share"));
        assert!(!path_is_under(r"C:\code\dae-other\a.txt", r"C:\code\dae"));
    }

    #[tokio::test]
    async fn covered_root_answers_from_the_index_not_the_walk() {
        use super::super::file_index;
        use crate::types::path_to_string;
        let db = tempfile::tempdir().expect("create the index db dir");
        let tree = tempfile::tempdir().expect("create the tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize the tree");
        let root = path_to_string(&root_path);

        // The match lives under `node_modules`: the walk skips that directory,
        // so a result can only have come from the seeded index row.
        std::fs::create_dir(root_path.join("node_modules")).expect("create node_modules");
        let file_path = root_path
            .join("node_modules")
            .join("needle-in-haystack.txt");
        std::fs::write(&file_path, b"").expect("write the file");
        let file = path_to_string(&file_path);

        file_index::use_test_dir(db.path().to_path_buf());
        let store = file_index::store::Store::open(db.path()).expect("open the store");
        store
            .upsert(&[file_index::store::Entry {
                path: file.clone(),
                name: "needle-in-haystack.txt".to_owned(),
                parent: root.clone(),
                is_dir: false,
                frn: None,
            }])
            .expect("seed the row");
        store.mark_root(&root, true).expect("mark the root covered");
        drop(store);
        let platform_queries = crate::fs::search_index::query_calls();
        let response = search(SearchRequest {
            // Two characters reach the platform-index merge. Because every
            // root is covered by dae's own index, that helper must not be
            // spawned — the counter is the assertion for that, and it also
            // keeps the Windows Search provider from activating inside the
            // test process (which disturbs the icon tests' shell concurrency).
            text: "needle".to_owned(),
            roots: vec![root],
            ..SearchRequest::default()
        })
        .await
        .expect("search the covered root");
        assert!(
            response.entries.iter().any(|entry| entry.path == file),
            "the index row must answer: {response:?}"
        );
        assert_eq!(
            crate::fs::search_index::query_calls(),
            platform_queries,
            "a covered root must not spawn the platform index"
        );
    }

    #[test]
    fn supports_advanced_syntax_across_walk_and_sqlite_store() {
        use super::super::file_index::store::{Entry as IndexEntry, Store};
        use crate::types::path_to_string;

        let tree = tempfile::tempdir().expect("create test tree");
        let root_path = dunce::canonicalize(tree.path()).expect("canonicalize root");
        let root = path_to_string(&root_path);

        let src_dir = root_path.join("src");
        let docs_dir = root_path.join("docs");
        let trash_dir = root_path.join("scratch");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&docs_dir).unwrap();
        std::fs::create_dir_all(&trash_dir).unwrap();

        let main_rs = src_dir.join("main.rs");
        let big_pdf = docs_dir.join("spec.pdf");
        let small_docx = docs_dir.join("notes.docx");
        let ignored_rs = trash_dir.join("ignored.rs");

        std::fs::write(&main_rs, b"fn main() {}").unwrap();
        std::fs::write(&big_pdf, vec![b'x'; 2048]).unwrap();
        std::fs::write(&small_docx, b"tiny").unwrap();
        std::fs::write(&ignored_rs, b"fn tmp() {}").unwrap();

        // Direct walk: wildcards + exclusion (does not race with global search generation or index DB).
        let r1 = local::search::search_directory_sync(
            root_path.clone(),
            "*.rs -scratch",
            &SearchFilters::default(),
            &|| true,
        )
        .expect("wildcard walk search");
        let names1: Vec<&str> = r1.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names1, vec!["main.rs"]);

        // SQLite index store `query_advanced` + metadata post-filtering for `ext:`, `size:`, `|`.
        let db = tempfile::tempdir().expect("create index db");
        let store = Store::open(db.path()).expect("open index store");
        store
            .upsert(&[
                IndexEntry {
                    path: path_to_string(&main_rs),
                    name: "main.rs".into(),
                    parent: path_to_string(&src_dir),
                    is_dir: false,
                    frn: None,
                },
                IndexEntry {
                    path: path_to_string(&big_pdf),
                    name: "spec.pdf".into(),
                    parent: path_to_string(&docs_dir),
                    is_dir: false,
                    frn: None,
                },
                IndexEntry {
                    path: path_to_string(&small_docx),
                    name: "notes.docx".into(),
                    parent: path_to_string(&docs_dir),
                    is_dir: false,
                    frn: None,
                },
            ])
            .unwrap();

        let parsed = SearchQuery::parse("ext:pdf;docx size:>1kb | *.rs");
        let mut hits = Vec::new();
        store.query_advanced(&parsed, std::slice::from_ref(&root), |path| {
            if let Some(entry) = index_entry_parsed(path, &root, &parsed, None, &SearchFilters::default()) {
                hits.push(entry.name);
            }
            ControlFlow::Continue(())
        });
        hits.sort();
        assert_eq!(hits, vec!["main.rs", "spec.pdf"]);
    }
}
