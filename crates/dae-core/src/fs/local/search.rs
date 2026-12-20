#[cfg(not(windows))]
use super::directory::{entry_kind, entry_state_flags, modified_at_millis};
use super::ignores;
#[cfg(target_os = "linux")]
use super::{LinuxDirIter, kind_of_mode, timestamp_millis};
use crate::fs::error::FileSystemError;
use crate::fs::search::{SearchFilters, build_tag_eval_context};
use crate::fs::search_query::{QueryEvalContext, SearchCandidate, SearchQuery};
use crate::fs::types::{
    EntryKind, SearchEntry, SearchResponse, canonical_path, entry_kind_rank, path_to_string,
};
#[cfg(not(windows))]
use ignore::{WalkBuilder, WalkState};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

/// Results the caller is shown.
const MAX_SEARCH_RESULTS: usize = 200;

/// Matches collected before the walk stops.
///
/// Deliberately larger than what is displayed: the walk is parallel, so the
/// order matches arrive in is arbitrary, and collecting exactly
/// [`MAX_SEARCH_RESULTS`] then ranking them — which is what this used to do —
/// means the shown set is "whichever 200 happened to arrive first". A query
/// that matches a dependency tree as well as the project therefore dropped
/// project hits at random. Collecting a bounded multiple first and ranking
/// afterwards costs nothing where matches are sparse (the walk's cost is
/// reaching the matches, not counting them) and is what makes the shown 200
/// the best-ranked ones.
const MAX_SEARCH_CANDIDATES: usize = 5 * MAX_SEARCH_RESULTS;

/// Per-worker staging: a high-hit query would otherwise take the shared
/// results lock once per entry. Batches of this many merge in one crawl.
const SEARCH_LOCAL_BATCH: usize = 64;

pub fn search_directory_sync(
    requested_path: PathBuf,
    query: &str,
    filters: &SearchFilters,
    is_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<SearchResponse, FileSystemError> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    }

    // `canonical_path` rather than `canonicalize`: the walker hands this path to
    // `read_dir` as the base of every entry it yields, and `DirEntry::path()`
    // rebuilds the whole base when it carries the verbatim prefix (see
    // `types::canonical_path`). The walk pays that once per entry it visits.
    let path = canonical_path(&requested_path)?;
    if !fs::metadata(&path)?.is_dir() {
        return Err(FileSystemError::NotDirectory(path_to_string(&path)));
    }

    let parsed = SearchQuery::parse(query);
    if parsed.has_syntax && parsed.is_empty() {
        return Ok(SearchResponse {
            entries: Vec::new(),
            truncated: false,
        });
    }
    let tag_ctx = if parsed.referenced_tags.is_empty() {
        None
    } else {
        Some(Arc::new(build_tag_eval_context(&parsed.referenced_tags)))
    };

    let folded_query = query.to_lowercase();
    let shared = Arc::new(SearchShared {
        entries: Mutex::new(Vec::new()),
        capped: AtomicBool::new(false),
        is_current,
    });
    let filters = filters.clone();
    let root = Arc::new(path);
    let ranking_needles = parsed.ranking_needles();

    #[cfg(windows)]
    search_walk_windows(
        root.as_path(),
        &folded_query,
        &parsed,
        tag_ctx.as_deref(),
        &filters,
        &shared,
    )?;

    #[cfg(all(not(windows), not(target_os = "linux")))]
    search_walk_ignore(
        root.as_path(),
        &folded_query,
        &parsed,
        tag_ctx.clone(),
        &filters,
        &shared,
    )?;

    #[cfg(target_os = "linux")]
    if parsed.has_syntax {
        search_walk_ignore(
            root.as_path(),
            &folded_query,
            &parsed,
            tag_ctx.clone(),
            &filters,
            &shared,
        )?;
    } else {
        search_walk_linux(root.as_path(), &folded_query, &filters, &shared)?;
    }

    let candidates = shared
        .entries
        .lock()
        .expect("search results lock poisoned")
        .drain(..)
        .collect::<Vec<_>>();
    let capped = shared.capped.load(AtomicOrdering::Relaxed);

    // `truncated` says "there are matches you are not being shown", which is
    // true both when the walk was stopped early and when it finished with more
    // matches than the list carries.
    let truncated = capped || candidates.len() > MAX_SEARCH_RESULTS;

    let ranked = if parsed.has_syntax {
        rank_and_truncate_needles(candidates, &ranking_needles)
    } else {
        rank_and_truncate(candidates, &folded_query)
    };
    Ok(SearchResponse {
        entries: ranked,
        truncated,
    })
}

/// The general walker for syntax queries and for platforms without a native
/// directory primitive. Linux's plain name query no longer takes this path:
/// see [`search_walk_linux`].
#[cfg(not(windows))]
fn search_walk_ignore(
    root: &Path,
    folded_query: &str,
    parsed: &SearchQuery,
    tag_ctx: Option<Arc<QueryEvalContext>>,
    filters: &SearchFilters,
    shared: &Arc<SearchShared<'_>>,
) -> Result<(), FileSystemError> {
    let mut builder = WalkBuilder::new(root);
    builder.standard_filters(false).follow_links(false);
    builder.max_depth(filters.max_depth);
    builder.overrides(ignores::default_overrides(root)?);

    let run_shared = Arc::clone(shared);
    let run_root = Arc::new(root.to_path_buf());
    let run_query: Arc<str> = Arc::from(folded_query);
    let run_parsed = Arc::new(parsed.clone());
    let filters = filters.clone();

    builder.build_parallel().run(move || {
        let shared = Arc::clone(&run_shared);
        let root = Arc::clone(&run_root);
        let folded_query = Arc::clone(&run_query);
        let parsed = Arc::clone(&run_parsed);
        let tag_ctx = tag_ctx.clone();
        let filters = filters.clone();

        Box::new(move |result| {
            if shared.capped.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                return WalkState::Quit;
            }

            let entry = match result {
                Ok(entry) => entry,
                // Inaccessible descendants should not prevent useful partial results.
                Err(_) => return WalkState::Continue,
            };

            if entry.depth() == 0 {
                return WalkState::Continue;
            }

            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
            let rel_path = path_to_string(
                entry
                    .path()
                    .strip_prefix(root.as_ref())
                    .unwrap_or(entry.path()),
            );
            if is_dir && parsed.should_prune_dir(&name, &rel_path) {
                return WalkState::Skip;
            }
            if !parsed.has_syntax && !name.to_lowercase().contains(&*folded_query) {
                return WalkState::Continue;
            }

            let candidate = build_search_entry(&entry, &name, &root);
            if parsed.has_syntax {
                let cand_ref = SearchCandidate {
                    name: &candidate.name,
                    path: &candidate.path,
                    relative_path: &candidate.relative_path,
                    is_dir: candidate.kind == EntryKind::Directory,
                    size: candidate.size,
                    modified_at: candidate.modified_at,
                };
                if !parsed.matches(&cand_ref, tag_ctx.as_deref()) {
                    return WalkState::Continue;
                }
            }
            if !filters.keeps(&candidate) {
                return WalkState::Continue;
            }

            let should_stop = {
                let mut entries = shared.entries.lock().expect("search results lock poisoned");

                if entries.len() >= MAX_SEARCH_CANDIDATES {
                    true
                } else {
                    entries.push(candidate);
                    false
                }
            };

            if should_stop {
                shared.capped.store(true, AtomicOrdering::Relaxed);
                return WalkState::Quit;
            }

            WalkState::Continue
        })
    });
    Ok(())
}

/// Windows name search walks with the shared `FindFirstFileExW` primitive:
/// one find buffer per directory instead of a `DirEntry` per entry, and no
/// metadata call for a match — the find data already names the kind, size,
/// timestamps and attribute flags. Directories are spread across threads the
/// way the `ignore` walker spread them; the ignore rules and the depth bound
/// are applied here from the same [`ignores::default_overrides`] matcher.
#[cfg(windows)]
fn search_walk_windows(
    root: &std::path::Path,
    folded_query: &str,
    parsed: &SearchQuery,
    tag_ctx: Option<&QueryEvalContext>,
    filters: &SearchFilters,
    shared: &SearchShared<'_>,
) -> Result<(), FileSystemError> {
    use super::windows_find::FindEntries;
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY};

    let overrides = ignores::default_overrides(root)?;
    let max_depth = filters.max_depth;
    let work = SearchWork::new(root.to_path_buf());
    let folded_query = folded_query.to_owned();
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((directory, depth)) = work.next() {
                    if shared.capped.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                        work.finish(Vec::new(), true);
                        return;
                    }

                    let Ok(mut entries) = FindEntries::open(&directory) else {
                        work.finish(Vec::new(), false);
                        continue;
                    };

                    let mut children = Vec::new();
                    let mut interrupted = false;
                    let mut local: Vec<SearchEntry> = Vec::with_capacity(SEARCH_LOCAL_BATCH);
                    while let Some(entry) = entries.next_entry() {
                        if shared.capped.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                            interrupted = true;
                            break;
                        }

                        let path = directory.join(entry.name());
                        let is_dir = entry.is_directory() && !entry.is_symlink();
                        if overrides.matched(&path, is_dir).is_ignore() {
                            continue;
                        }

                        let name_os = entry.name();
                        let name = name_os.to_string_lossy();
                        let rel_path_buf = path.strip_prefix(root).unwrap_or(&path);
                        let rel_string = if parsed.has_syntax {
                            Some(path_to_string(rel_path_buf))
                        } else {
                            None
                        };

                        let kind = if entry.is_symlink() {
                            EntryKind::Symlink
                        } else if entry.is_directory() {
                            EntryKind::Directory
                        } else {
                            EntryKind::File
                        };
                        let modified_at = entry.modified_millis();
                        let size = (kind == EntryKind::File).then(|| entry.size());
                        let path_str = path_to_string(&path);
                        let rel_str = rel_string.unwrap_or_else(|| path_to_string(rel_path_buf));

                        if parsed.has_syntax && is_dir && parsed.should_prune_dir(&name, &rel_str) {
                            continue;
                        }

                        let matched = if parsed.has_syntax {
                            let cand = SearchCandidate {
                                name: &name,
                                path: &path_str,
                                relative_path: &rel_str,
                                is_dir: kind == EntryKind::Directory,
                                size,
                                modified_at,
                            };
                            parsed.matches(&cand, tag_ctx)
                        } else {
                            name.to_lowercase().contains(&folded_query)
                        };

                        if matched {
                            let candidate = SearchEntry {
                                name: name.into_owned(),
                                path: path_str,
                                relative_path: rel_str,
                                kind,
                                modified_at,
                                size,
                                hidden: entry.attributes() & FILE_ATTRIBUTE_HIDDEN.0 != 0,
                                read_only: entry.attributes() & FILE_ATTRIBUTE_READONLY.0 != 0,
                            };
                            // The filters are pure, so applying them here keeps
                            // the batch free of entries the merge would drop.
                            if filters.keeps(&candidate) {
                                local.push(candidate);
                                if local.len() >= SEARCH_LOCAL_BATCH
                                    && merge_search_results(shared, &mut local)
                                {
                                    shared.capped.store(true, AtomicOrdering::Relaxed);
                                    interrupted = true;
                                    break;
                                }
                            }
                        }

                        if is_dir && max_depth.is_none_or(|max| depth + 1 < max) {
                            children.push((path, depth + 1));
                        }
                    }

                    // Whatever the directory staged merges now, once; the cap
                    // check that came with the last in-loop flush still holds.
                    if !interrupted && merge_search_results(shared, &mut local) {
                        shared.capped.store(true, AtomicOrdering::Relaxed);
                        interrupted = true;
                    }
                    work.finish(children, interrupted);
                }
            });
        }
    });

    Ok(())
}

/// Merges a worker's staged hits into the shared list under one lock and
/// reports whether the candidate cap is now reached.
#[cfg(any(windows, target_os = "linux"))]
fn merge_search_results(shared: &SearchShared<'_>, local: &mut Vec<SearchEntry>) -> bool {
    if local.is_empty() {
        return false;
    }
    let mut entries = shared.entries.lock().expect("search results lock poisoned");
    let room = MAX_SEARCH_CANDIDATES.saturating_sub(entries.len());
    if local.len() > room {
        local.truncate(room);
        entries.append(local);
        return true;
    }
    entries.append(local);
    entries.len() >= MAX_SEARCH_CANDIDATES
}

/// The directory queue the Windows and Linux name searches share between
/// their threads.
#[cfg(any(windows, target_os = "linux"))]
struct SearchWork {
    queue: std::sync::Mutex<SearchQueue>,
    wake: std::sync::Condvar,
}

#[cfg(any(windows, target_os = "linux"))]
struct SearchQueue {
    directories: Vec<(PathBuf, usize)>,
    active: usize,
    done: bool,
}

#[cfg(any(windows, target_os = "linux"))]
impl SearchWork {
    fn new(root: PathBuf) -> Self {
        Self {
            queue: std::sync::Mutex::new(SearchQueue {
                directories: vec![(root, 0)],
                active: 0,
                done: false,
            }),
            wake: std::sync::Condvar::new(),
        }
    }

    fn next(&self) -> Option<(PathBuf, usize)> {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());

        loop {
            if queue.done {
                return None;
            }
            if let Some(item) = queue.directories.pop() {
                queue.active += 1;
                return Some(item);
            }
            if queue.active == 0 {
                queue.done = true;
                self.wake.notify_all();
                return None;
            }

            queue = self
                .wake
                .wait(queue)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    /// One worker finished the directory it popped. `stop` discards the rest of
    /// the walk — the candidate cap was reached or the query moved on.
    fn finish(&self, children: Vec<(PathBuf, usize)>, stop: bool) {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        queue.active -= 1;

        if stop {
            queue.done = true;
            queue.directories.clear();
        } else {
            queue.directories.extend(children);
        }

        if queue.done || (queue.directories.is_empty() && queue.active == 0) {
            queue.done = true;
            self.wake.notify_all();
        } else {
            self.wake.notify_one();
        }
    }
}

/// Linux's plain name search: `getdents64` + `d_type` through the shared
/// iterator, one `statx` per hit and none per visited non-match, and an
/// ASCII query folded in place instead of lowercasing every visited name.
/// Directories are spread across threads the way the `ignore` walker spread
/// them; the ignore rules and the depth bound are applied here from the same
/// [`ignores::ALWAYS_IGNORED`] basenames.
#[cfg(target_os = "linux")]
fn search_walk_linux(
    root: &Path,
    folded_query: &str,
    filters: &SearchFilters,
    shared: &SearchShared<'_>,
) -> Result<(), FileSystemError> {
    use super::ignores::is_always_ignored_name;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let max_depth = filters.max_depth;
    let root_string = path_to_string(root);
    let work = SearchWork::new(root.to_path_buf());
    let folded_query = folded_query.to_owned();
    let query_is_ascii = folded_query.is_ascii();
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());

    std::thread::scope(|scope| {
        for _ in 0..threads {
            let folded_query = &folded_query;
            let root_string = &root_string;
            let work = &work;
            scope.spawn(move || {
                while let Some((directory, depth)) = work.next() {
                    if shared.capped.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                        work.finish(Vec::new(), true);
                        return;
                    }

                    let Ok(mut entries) = LinuxDirIter::open(&directory) else {
                        work.finish(Vec::new(), false);
                        continue;
                    };
                    let directory_text = path_to_string(&directory);
                    let mut children = Vec::new();
                    let mut interrupted = false;
                    let mut local: Vec<SearchEntry> = Vec::with_capacity(SEARCH_LOCAL_BATCH);

                    while let Some(record) = entries.next() {
                        let entry = entries.entry(record);
                        if shared.capped.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                            interrupted = true;
                            break;
                        }

                        let name_bytes = entry.name();
                        if is_always_ignored_name(name_bytes) {
                            continue;
                        }
                        let kind_hint = entry.kind_hint();
                        let is_dir = match kind_hint {
                            Some(kind) => kind == EntryKind::Directory,
                            None => match entry.statx() {
                                Ok(stat) => kind_of_mode(stat.stx_mode) == EntryKind::Directory,
                                Err(_) => continue,
                            },
                        };

                        let matched = if query_is_ascii && name_bytes.is_ascii() {
                            contains_ascii_case_insensitive(name_bytes, folded_query.as_bytes())
                        } else {
                            String::from_utf8_lossy(name_bytes)
                                .to_lowercase()
                                .contains(folded_query.as_str())
                        };

                        if matched {
                            let stat = entry.statx().ok();
                            let name = String::from_utf8_lossy(name_bytes).into_owned();
                            let path = join_child(&directory_text, &name);
                            let relative_path = relative_search_path(&path, root_string);
                            let kind = kind_hint.unwrap_or_else(|| {
                                stat.as_ref()
                                    .map_or(EntryKind::Other, |stat| kind_of_mode(stat.stx_mode))
                            });
                            let (size, modified_at, hidden, read_only) = match &stat {
                                Some(stat) => {
                                    let size = (kind == EntryKind::File).then_some(stat.stx_size);
                                    let modified_at = (stat.stx_mask & libc::STATX_MTIME != 0)
                                        .then(|| timestamp_millis(&stat.stx_mtime))
                                        .flatten();
                                    let hidden = name_bytes.first() == Some(&b'.');
                                    let read_only = stat.stx_mask & libc::STATX_MODE != 0
                                        && u32::from(stat.stx_mode) & 0o200 == 0;
                                    (size, modified_at, hidden, read_only)
                                }
                                None => (None, None, false, false),
                            };
                            let candidate = SearchEntry {
                                name,
                                path,
                                relative_path,
                                kind,
                                modified_at,
                                size,
                                hidden,
                                read_only,
                            };
                            if filters.keeps(&candidate) {
                                local.push(candidate);
                                if local.len() >= SEARCH_LOCAL_BATCH
                                    && merge_search_results(shared, &mut local)
                                {
                                    shared.capped.store(true, AtomicOrdering::Relaxed);
                                    interrupted = true;
                                    break;
                                }
                            }
                        }

                        if is_dir && max_depth.is_none_or(|max| depth + 1 < max) {
                            children
                                .push((directory.join(OsStr::from_bytes(name_bytes)), depth + 1));
                        }
                    }

                    if !interrupted && merge_search_results(shared, &mut local) {
                        shared.capped.store(true, AtomicOrdering::Relaxed);
                        interrupted = true;
                    }
                    work.finish(children, interrupted);
                }
            });
        }
    });

    Ok(())
}

#[cfg(target_os = "linux")]
fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(byte, expected)| byte.to_ascii_lowercase() == *expected)
    })
}

#[cfg(target_os = "linux")]
fn join_child(parent: &str, name: &str) -> String {
    let mut path = String::with_capacity(parent.len() + 1 + name.len());
    path.push_str(parent);
    if !parent.ends_with('/') {
        path.push('/');
    }
    path.push_str(name);
    path
}

#[cfg(target_os = "linux")]
fn relative_search_path(path: &str, root: &str) -> String {
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return path.trim_start_matches('/').to_owned();
    }
    path.strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
        .to_owned()
}

struct SearchShared<'a> {
    entries: Mutex<Vec<SearchEntry>>,
    /// Set when the walk stopped because it hit [`MAX_SEARCH_CANDIDATES`].
    capped: AtomicBool,
    is_current: &'a (dyn Fn() -> bool + Send + Sync),
}

#[cfg(not(windows))]
fn build_search_entry(entry: &ignore::DirEntry, name: &str, root: &PathBuf) -> SearchEntry {
    let relative_path = entry.path().strip_prefix(root).unwrap_or(entry.path());
    let kind = entry
        .file_type()
        .map(entry_kind)
        .unwrap_or(EntryKind::Other);
    // With `follow_links(false)` this is the link's own metadata for
    // symlinks, unlike directory listings which follow the target.
    let metadata = entry.metadata().ok();
    let modified_at = metadata.as_ref().and_then(modified_at_millis);
    let size = matches!(&kind, EntryKind::File)
        .then(|| metadata.as_ref().map(|metadata| metadata.len()))
        .flatten();
    let (hidden, read_only) = metadata
        .as_ref()
        .map(|metadata| entry_state_flags(metadata, name))
        .unwrap_or_default();

    SearchEntry {
        name: name.to_owned(),
        path: path_to_string(entry.path()),
        relative_path: path_to_string(relative_path),
        kind,
        modified_at,
        size,
        hidden,
        read_only,
    }
}

/// The best [`MAX_SEARCH_RESULTS`] of `candidates`, in display order.
///
/// Each candidate's name is folded once here rather than inside the comparator:
/// the fold is what the *first* key is built from, so comparing computed it once
/// per comparison before — several thousand `to_lowercase` allocations to order
/// a few hundred rows.
pub(crate) fn rank_and_truncate(candidates: Vec<SearchEntry>, query: &str) -> Vec<SearchEntry> {
    if query.is_empty() {
        return rank_and_truncate_needles(candidates, &[]);
    }
    rank_and_truncate_needles(candidates, &[query.to_string()])
}

pub(crate) fn rank_and_truncate_needles(
    candidates: Vec<SearchEntry>,
    needles: &[String],
) -> Vec<SearchEntry> {
    let mut ranked: Vec<(String, SearchEntry)> = candidates
        .into_iter()
        .map(|entry| (entry.name.to_lowercase(), entry))
        .collect();

    ranked.sort_by(|(left_name, left), (right_name, right)| {
        best_needle_rank(left_name, needles)
            .cmp(&best_needle_rank(right_name, needles))
            .then_with(|| entry_kind_rank(&left.kind).cmp(&entry_kind_rank(&right.kind)))
            .then_with(|| left_name.cmp(right_name))
            .then_with(|| left.relative_path.cmp(&right.relative_path))
    });

    ranked
        .into_iter()
        .take(MAX_SEARCH_RESULTS)
        .map(|(_, entry)| entry)
        .collect()
}

fn best_needle_rank(name: &str, needles: &[String]) -> u8 {
    if needles.is_empty() {
        return 2;
    }
    let mut best = 2u8;
    for q in needles {
        best = best.min(match_rank(name, q));
        if best == 0 {
            break;
        }
    }
    best
}

fn match_rank(name: &str, query: &str) -> u8 {
    if name == query {
        0
    } else if name.starts_with(query) {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_nested_files_and_directories_case_insensitively() {
        let directory =
            std::env::temp_dir().join(format!("dae-file-search-test-{}", std::process::id()));
        let matching_directory = directory.join("Reports");
        let matching_file = matching_directory.join("Annual-REPORT.txt");
        let hidden_file = directory.join(".report-draft");

        fs::create_dir_all(&matching_directory).expect("create matching directory");
        fs::write(&matching_file, "report").expect("create matching file");
        fs::write(&hidden_file, "draft").expect("create hidden matching file");

        let response = search_directory_sync(
            directory.clone(),
            "report",
            &SearchFilters::default(),
            &|| true,
        )
        .expect("search test directory");
        let names = response
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["Reports", ".report-draft", "Annual-REPORT.txt"]);
        assert!(
            response
                .entries
                .iter()
                .any(|entry| entry.relative_path.contains("Annual-REPORT.txt"))
        );
        let file_entry = response
            .entries
            .iter()
            .find(|entry| entry.name == "Annual-REPORT.txt")
            .expect("matching file entry");
        assert_eq!(file_entry.size, Some(6));
        assert!(file_entry.modified_at.is_some());
        assert!(!response.truncated);

        fs::remove_dir_all(directory).expect("remove search test directory");
    }

    /// §10.7's 此文件夹 scope: a depth-one walk finds the directory's own
    /// entries and nothing below them, which is what makes the scope cheap.
    #[test]
    fn a_depth_one_search_skips_descendants() {
        let directory =
            std::env::temp_dir().join(format!("dae-search-depth-test-{}", std::process::id()));
        let nested = directory.join("reports");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::write(directory.join("report-top.txt"), "top").expect("create top file");
        fs::write(nested.join("report-deep.txt"), "deep").expect("create deep file");

        let filters = SearchFilters {
            max_depth: Some(1),
            ..SearchFilters::default()
        };
        let response = search_directory_sync(directory.clone(), "report", &filters, &|| true)
            .expect("search test directory");
        let names = response
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(names, vec!["reports", "report-top.txt"]);

        fs::remove_dir_all(directory).expect("remove search test directory");
    }

    #[test]
    fn returns_no_search_results_for_blank_queries() {
        let response = search_directory_sync(
            PathBuf::from("missing"),
            "  ",
            &SearchFilters::default(),
            &|| true,
        )
        .expect("blank search should not touch the file system");

        assert!(response.entries.is_empty());
        assert!(!response.truncated);
    }

    #[test]
    fn cancels_search_when_the_generation_is_stale() {
        let directory =
            std::env::temp_dir().join(format!("dae-search-cancel-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(directory.join("report.txt"), "content").expect("create matching file");

        let response = search_directory_sync(
            directory.clone(),
            "report",
            &SearchFilters::default(),
            &|| false,
        )
        .expect("stale search should return an empty snapshot");

        assert!(response.entries.is_empty());
        assert!(!response.truncated);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn skips_dependency_and_vcs_directories() {
        let directory =
            std::env::temp_dir().join(format!("dae-search-ignores-test-{}", std::process::id()));
        fs::create_dir_all(directory.join("node_modules").join("dep")).expect("dependency tree");
        fs::create_dir_all(directory.join(".git")).expect("git directory");
        fs::create_dir_all(directory.join("target").join("debug")).expect("build directory");
        fs::create_dir_all(directory.join(".snapshots").join("3").join("snapshot"))
            .expect("snapshot tree");
        fs::create_dir_all(directory.join("src")).expect("source directory");
        fs::write(
            directory.join("node_modules").join("dep").join("index.js"),
            "",
        )
        .expect("write");
        fs::write(directory.join(".git").join("index"), "").expect("write");
        fs::write(directory.join("target").join("debug").join("index.d"), "").expect("write");
        fs::write(
            directory
                .join(".snapshots")
                .join("3")
                .join("snapshot")
                .join("index.js"),
            "",
        )
        .expect("write");
        fs::write(directory.join("src").join("index.js"), "").expect("write");

        let response = search_directory_sync(
            directory.clone(),
            "index",
            &SearchFilters::default(),
            &|| true,
        )
        .expect("search");

        // Compared with `/` separators because `relative_path` is spelled by the
        // platform's path rules.
        let relative_paths: Vec<String> = response
            .entries
            .iter()
            .map(|entry| entry.relative_path.replace('\\', "/"))
            .collect();
        assert_eq!(relative_paths, vec!["src/index.js".to_owned()]);
        assert!(!response.truncated);

        fs::remove_dir_all(directory).expect("remove search test directory");
    }

    /// The rule is relative to the walk root, so a search *started* inside a
    /// skipped directory still finds that directory's files.
    #[test]
    fn searches_inside_a_skipped_directory_when_it_is_the_root() {
        let directory = std::env::temp_dir().join(format!(
            "dae-search-ignored-root-test-{}",
            std::process::id()
        ));
        let root = directory.join("node_modules");
        fs::create_dir_all(root.join("dep")).expect("dependency tree");
        fs::write(root.join("dep").join("index.js"), "").expect("write");

        let response = search_directory_sync(root, "index", &SearchFilters::default(), &|| true)
            .expect("search");

        assert_eq!(response.entries.len(), 1);
        assert_eq!(response.entries[0].name, "index.js");

        fs::remove_dir_all(directory).expect("remove search test directory");
    }

    /// The walk is parallel, so the order matches arrive in is arbitrary: which
    /// 200 get shown has to be decided by rank, not by arrival. This pins the
    /// contract `MAX_SEARCH_CANDIDATES` exists for — the exact match is one of
    /// `MAX_SEARCH_RESULTS + 60` rows, all of which match the query.
    #[test]
    fn keeps_the_exact_match_when_more_matches_arrive_than_fit() {
        let directory =
            std::env::temp_dir().join(format!("dae-search-ranking-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        for index in 0..MAX_SEARCH_RESULTS + 60 {
            fs::write(directory.join(format!("reporting-{index:03}.txt")), "").expect("write");
        }
        fs::write(directory.join("report.txt"), "").expect("write the exact match");

        let response = search_directory_sync(
            directory.clone(),
            "report",
            &SearchFilters::default(),
            &|| true,
        )
        .expect("search");

        assert_eq!(response.entries.len(), MAX_SEARCH_RESULTS);
        assert_eq!(response.entries[0].name, "report.txt");
        assert!(response.truncated);

        fs::remove_dir_all(directory).expect("remove search test directory");
    }

    /// Prints what one name search over a real tree costs, and where its
    /// answers came from.
    ///
    /// ```bash
    /// DAE_SEARCH_BENCH=K:/code/dae \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_a_name_search
    /// ```
    ///
    /// The tree is whatever the variable names; `DAE_SEARCH_BENCH_QUERY`
    /// overrides the query (`explorer` by default). The interesting columns are
    /// the median milliseconds and `sources` — the directories the results
    /// actually came from, which is how a search that walks dependency trees
    /// instead of the project shows up. Compare this test against itself,
    /// before and after a change; absolute numbers are per-machine.
    #[test]
    #[ignore = "prints measurements for the directory in DAE_SEARCH_BENCH"]
    fn reports_the_cost_of_a_name_search() {
        use std::collections::BTreeMap;
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_SEARCH_BENCH") else {
            panic!("set DAE_SEARCH_BENCH to a directory to search");
        };
        let root = PathBuf::from(root);
        let query = std::env::var("DAE_SEARCH_BENCH_QUERY").unwrap_or_else(|_| "explorer".into());

        let search = || {
            search_directory_sync(root.clone(), &query, &SearchFilters::default(), &|| true)
                .expect("search")
        };
        let warmup = search();

        let mut samples: Vec<u128> = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            let response = search();
            samples.push(started.elapsed().as_nanos());
            assert_eq!(response.entries.len(), warmup.entries.len());
        }
        samples.sort_unstable();

        let mut sources: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &warmup.entries {
            let source = entry
                .relative_path
                .split(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_owned();
            *sources.entry(source).or_default() += 1;
        }

        println!("root      {}", root.display());
        println!("query     {query}");
        println!(
            "results   {} truncated={}",
            warmup.entries.len(),
            warmup.truncated
        );
        println!(
            "median    {:.2} ms",
            samples[samples.len() / 2] as f64 / 1_000_000.0
        );
        println!(
            "min/max   {:.2} / {:.2} ms",
            samples[0] as f64 / 1_000_000.0,
            samples[samples.len() - 1] as f64 / 1_000_000.0
        );
        println!("sources   {sources:?}");
    }
}
