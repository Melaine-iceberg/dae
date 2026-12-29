use super::content_cache;
use super::ignores;
use crate::fs::error::FileSystemError;
use crate::fs::types::{
    ContentReplaceFilePreview, ContentReplaceLine, ContentReplacePreview, ContentReplaceResult,
    ContentSearchFile, ContentSearchMatch, ContentSearchResponse, canonical_path, path_to_string,
};
#[cfg(windows)]
use crate::fs::types::normalize_path_for_display;
use grep_matcher::Matcher as _;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, MmapChoice, SearcherBuilder};
use ignore::{WalkBuilder, WalkState};
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::UNIX_EPOCH;

/// Files larger than this are skipped so a single huge artifact cannot stall
/// the traversal behind the UI's request.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_MAX_MATCHED_FILES: usize = 200;
const HARD_MAX_MATCHED_FILES: usize = 2_000;
const DEFAULT_MAX_MATCHES_PER_FILE: usize = 100;
const HARD_MAX_MATCHES_PER_FILE: usize = 500;
const MAX_REPLACE_PREVIEW_LINES_PER_FILE: usize = 30;
const MAX_RANGES_PER_LINE: usize = 20;
const MAX_LINE_CHARS: usize = 320;
/// Cap on the verdicts one walk buffers for the cache, so a tree of millions
/// of files cannot turn the buffer into the search's memory bill. Beyond it
/// the walk simply stops extending the cache.
const MAX_PENDING_ROWS: usize = 250_000;

pub struct ContentSearchParams<'a> {
    pub query: &'a str,
    /// When false the query is escaped and matched literally.
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Comma/semicolon-separated include globs or bare extensions, e.g. `"*.ts, .rs"`.
    pub file_filter: Option<&'a str>,
    /// Comma/semicolon-separated exclude globs or bare directory names, e.g. `"*.min.js, dist"`.
    pub exclude_filter: Option<&'a str>,
    /// Max matched files to return (`0` uses [`DEFAULT_MAX_MATCHED_FILES`], clamped to `1..=2000`).
    pub max_files: usize,
    /// Max matches kept per file (`0` uses [`DEFAULT_MAX_MATCHES_PER_FILE`], clamped to `1..=500`).
    pub max_matches_per_file: usize,
}

impl<'a> ContentSearchParams<'a> {
    fn effective_max_files(&self) -> usize {
        if self.max_files == 0 {
            DEFAULT_MAX_MATCHED_FILES
        } else {
            self.max_files.clamp(1, HARD_MAX_MATCHED_FILES)
        }
    }

    fn effective_max_matches_per_file(&self) -> usize {
        if self.max_matches_per_file == 0 {
            DEFAULT_MAX_MATCHES_PER_FILE
        } else {
            self.max_matches_per_file
                .clamp(1, HARD_MAX_MATCHES_PER_FILE)
        }
    }
}

/// The searcher one walk thread reuses across the files it visits.
///
/// A function so the measurement harness prices exactly the searcher the search
/// uses instead of a copy of its configuration.
fn build_searcher() -> grep_searcher::Searcher {
    // The P2 scope is Linux; other platforms keep the safe read path. On
    // Windows a mapped file cannot be deleted or truncated until the mapping
    // is gone, so mapping every searched file would turn a background search
    // into a lock build jobs can trip over — and it is slower as well: the
    // measurement test below priced `auto` 46–105% above `never` on this
    // machine's source tree. `never()` is the decision there.
    #[cfg(not(target_os = "linux"))]
    let mmap = MmapChoice::never();
    // SAFETY: every file handed to this searcher passed the regular-file and
    // `MAX_FILE_BYTES` checks in the walk, and `MmapChoice::auto` still falls
    // back to `read` when a mapping is not advantageous or cannot be made.
    // The remaining contract is the usual mmap one: another process
    // truncating the file mid-search can fault. That is the same trade
    // ripgrep ships for local code search, and the size cap bounds the map.
    #[cfg(target_os = "linux")]
    let mmap = unsafe { MmapChoice::auto() };
    build_searcher_with_mmap(mmap)
}

/// The one searcher configuration, with the mapping strategy left to the
/// caller so the measurement test can price `auto` against `never` on the same
/// file set.
fn build_searcher_with_mmap(mmap: MmapChoice) -> grep_searcher::Searcher {
    SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .line_number(true)
        .memory_map(mmap)
        .build()
}

/// Searches file contents beneath one local directory using ripgrep's core
/// crates: `ignore` walks in parallel (honoring `.gitignore` plus the forced
/// skips), while `grep-searcher` quits early on binary files.
pub fn search_file_contents_sync(
    requested_path: PathBuf,
    params: &ContentSearchParams<'_>,
    is_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<ContentSearchResponse, FileSystemError> {
    let query = params.query.trim();
    if query.is_empty() {
        return Ok(ContentSearchResponse {
            files: Vec::new(),
            truncated: false,
        });
    }

    // `canonical_path` rather than `canonicalize`, for the same reason as
    // `search::search_directory_sync`: the walker reads every directory through
    // this base. `OverrideBuilder` takes the same root, so the ignores keep
    // matching relative to the walked tree.
    let root = canonical_path(&requested_path)?;
    if !fs::metadata(&root)?.is_dir() {
        return Err(FileSystemError::NotDirectory(path_to_string(&root)));
    }

    let max_files = params.effective_max_files();
    let max_matches_per_file = params.effective_max_matches_per_file();

    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(!params.case_sensitive)
        .fixed_strings(!params.is_regex)
        .word(params.whole_word)
        .build(query)
        .map_err(|error| {
            FileSystemError::InvalidInput(format!("fs.invalid_search_query: {error}"))
        })?;

    let shared = Arc::new(ContentSearchShared {
        files: Mutex::new(Vec::new()),
        pending: Mutex::new(Vec::new()),
        truncated: AtomicBool::new(false),
        max_files,
        is_current,
    });

    // The cache key is built from the trimmed query the matcher uses, so a
    // cached verdict and a fresh search of the same bytes answer identically.
    let cache_key = content_cache::QueryKey {
        query: query.into(),
        is_regex: params.is_regex,
        case_sensitive: params.case_sensitive,
        whole_word: params.whole_word,
        file_filter: params.file_filter.map(Into::into),
        exclude_filter: params.exclude_filter.map(Into::into),
        max_matches_per_file,
    };

    // One statement for every verdict this tree can reuse: the per-file arm
    // below then answers from memory instead of querying once per file. The
    // snapshot is taken before the walk, which matches the old shape — this
    // search's own verdicts are only written after it.
    let lookups = Arc::new(content_cache::load(&root, &cache_key));

    let mut builder = WalkBuilder::new(&root);
    builder.standard_filters(true).follow_links(false);
    builder.overrides(ignores::build_overrides(
        &root,
        params.file_filter,
        params.exclude_filter,
    )?);

    builder.build_parallel().run({
        let shared = Arc::clone(&shared);
        let root = Arc::new(root);
        let matcher = Arc::new(matcher);
        let lookups = Arc::clone(&lookups);

        move || {
            crate::fs::local::thread_qos::begin_background_work();
            let shared = Arc::clone(&shared);
            let root = Arc::clone(&root);
            let matcher = Arc::clone(&matcher);
            // Owned per thread so the boxed closure below is `'static`.
            let lookups = Arc::clone(&lookups);

            // One searcher per *thread*, built here rather than per file in the
            // loop below. Everything a `Searcher` owns is a buffer — the read
            // buffer, the line buffer, the transcoding scratch — and the state a
            // per-file answer depends on is either built by each search (the
            // `Core` holding the line counter) or cleared on entry
            // (`LineBufferReader::new` resets the line buffer, binary offset
            // included), so reuse is what the type is for. Building one per file
            // allocated and freed those buffers for every file the walk visited.
            let mut searcher = build_searcher();

            Box::new(move |result| {
                if shared.truncated.load(AtomicOrdering::Relaxed) || !(shared.is_current)() {
                    return WalkState::Quit;
                }

                let entry = match result {
                    Ok(entry) => entry,
                    // Inaccessible descendants should not prevent partial results.
                    Err(_) => return WalkState::Continue,
                };

                if !entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_file())
                {
                    return WalkState::Continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    return WalkState::Continue;
                };
                let size = metadata.len();
                if size > MAX_FILE_BYTES {
                    return WalkState::Continue;
                }
                // A file whose mtime cannot be read cannot be keyed safely, so
                // it is searched fresh every time and never cached.
                let mtime_ms = metadata
                    .modified()
                    .ok()
                    .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
                    .map(|elapsed| elapsed.as_millis() as i64)
                    .unwrap_or(-1);
                let entry_path = entry.path();
                // The walker hands back a path; the cache is keyed by the
                // display spelling path_to_string would produce. On Unix the
                // UTF-8 path borrows straight into the map lookup, so a cached
                // verdict costs no allocation at all.
                let lookup_path = display_path(entry_path);

                if mtime_ms >= 0 {
                    // A hit replays exactly what a fresh search of these bytes
                    // produced: same key, same file, no read.
                    if let Some(matches) = lookups.matches(&lookup_path, mtime_ms, size) {
                        if !matches.is_empty()
                            && record_file(
                                &shared,
                                entry_path,
                                &root,
                                lookup_path.as_ref(),
                                matches,
                            )
                        {
                            return WalkState::Quit;
                        }
                        return WalkState::Continue;
                    }
                }

                let mut matches = Vec::new();

                let sink = grep_searcher::sinks::UTF8(|line_number, line| {
                    if matches.len() >= max_matches_per_file {
                        return Ok(false);
                    }
                    matches.push(build_match(line_number, line, matcher.as_ref()));
                    Ok(true)
                });

                // Unreadable, binary, or non-UTF-8-heavy files are skipped quietly.
                let _ = searcher.search_path(matcher.as_ref(), entry.path(), sink);

                // Only a file that was actually read is written back, and
                // only then is the owned spelling paid for.
                let record_path = lookup_path.as_ref();
                let pending_path = (mtime_ms >= 0).then(|| record_path.to_owned());
                if let Some(path) = &pending_path {
                    let Ok(mut pending) = shared.pending.lock() else {
                        return WalkState::Continue;
                    };
                    if pending.len() < MAX_PENDING_ROWS {
                        pending.push(PendingRow {
                            path: path.clone(),
                            mtime_ms,
                            size,
                            matches: matches.clone(),
                        });
                    }
                }

                if matches.is_empty() {
                    return WalkState::Continue;
                }

                if record_file(&shared, entry_path, &root, record_path, matches) {
                    return WalkState::Quit;
                }
                WalkState::Continue
            })
        }
    });

    let mut files = shared
        .files
        .lock()
        .expect("content search lock poisoned")
        .drain(..)
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));

    // The reads this walk actually performed become the next search's hits.
    // One transaction: a killed dae either caches the whole batch or nothing.
    let pending = shared
        .pending
        .lock()
        .expect("content search pending lock poisoned")
        .drain(..)
        .collect::<Vec<_>>();
    if !pending.is_empty() {
        let rows: Vec<content_cache::CacheRow<'_>> = pending
            .iter()
            .map(|row| content_cache::CacheRow {
                path: row.path.as_str(),
                mtime_ms: row.mtime_ms,
                size: row.size,
                key: &cache_key,
                matches: &row.matches,
            })
            .collect();
        content_cache::store_rows(&rows);
    }

    Ok(ContentSearchResponse {
        files,
        truncated: shared.truncated.load(AtomicOrdering::Relaxed),
    })
}

struct ContentSearchShared<'a> {
    files: Mutex<Vec<ContentSearchFile>>,
    /// Verdicts the walk actually read, buffered for one cache transaction.
    pending: Mutex<Vec<PendingRow>>,
    truncated: AtomicBool,
    max_files: usize,
    is_current: &'a (dyn Fn() -> bool + Send + Sync),
}

/// One read file's answer, waiting to become a cache row after the walk.
struct PendingRow {
    path: String,
    mtime_ms: i64,
    size: u64,
    matches: Vec<ContentSearchMatch>,
}

/// Appends a matched file under the configured `max_files` cap, or flags the
/// truncation when the cap is already full. Returns whether the walk should
/// stop. Shared by the cached and the freshly searched paths so the two
/// produce byte-identical responses.
fn record_file(
    shared: &ContentSearchShared<'_>,
    entry_path: &Path,
    root: &Path,
    path: &str,
    matches: Vec<ContentSearchMatch>,
) -> bool {
    let relative_path = entry_path.strip_prefix(root).unwrap_or(entry_path);
    let should_stop = {
        let mut files = shared.files.lock().expect("content search lock poisoned");
        if files.len() >= shared.max_files {
            true
        } else {
            files.push(ContentSearchFile {
                path: path.to_owned(),
                relative_path: path_to_string(relative_path),
                matches,
            });
            false
        }
    };
    if should_stop {
        shared.truncated.store(true, AtomicOrdering::Relaxed);
    }
    should_stop
}

/// The display spelling `path_to_string` would allocate, borrowed when the
/// bytes allow it. Unix paths that are UTF-8 cost nothing; Windows strips the
/// verbatim prefix in place and only allocates for UNC or lossy spellings.
fn display_path(path: &Path) -> Cow<'_, str> {
    let lossy = path.to_string_lossy();
    #[cfg(windows)]
    {
        return match lossy {
            Cow::Borrowed(text) => {
                if let Some(rest) = text.strip_prefix(r"\\?\") {
                    if let Some(unc) = rest.strip_prefix(r"UNC\") {
                        Cow::Owned(format!(r"\\{unc}"))
                    } else {
                        Cow::Borrowed(rest)
                    }
                } else {
                    Cow::Borrowed(text)
                }
            }
            Cow::Owned(text) => {
                if let Some(rest) = text.strip_prefix(r"\\?\") {
                    if let Some(unc) = rest.strip_prefix(r"UNC\") {
                        Cow::Owned(format!(r"\\{unc}"))
                    } else {
                        Cow::Owned(rest.to_owned())
                    }
                } else {
                    Cow::Owned(normalize_path_for_display(&text))
                }
            }
        };
    }
    #[cfg(not(windows))]
    lossy
}

/// Builds one trimmed, length-capped match row with character-based ranges so
/// the frontend can highlight without re-decoding bytes.
fn build_match(
    line_number: u64,
    line: &str,
    matcher: &grep_regex::RegexMatcher,
) -> ContentSearchMatch {
    let char_count = line.chars().count();
    let keep_chars = char_count.min(MAX_LINE_CHARS);

    let mut ranges = Vec::new();
    let _ = matcher.find_iter(line.as_bytes(), |found| {
        let start = char_offset(line, found.start());
        if start < keep_chars {
            let end = char_offset(line, found.end()).min(keep_chars);
            ranges.push((start, end));
        }
        ranges.len() < MAX_RANGES_PER_LINE
    });

    let line_text = if keep_chars == char_count {
        line.trim_end().to_owned()
    } else {
        let mut truncated: String = line.chars().take(keep_chars).collect();
        truncated.push('…');
        truncated.trim_end().to_owned()
    };

    ContentSearchMatch {
        line_number,
        line_text,
        ranges,
    }
}

fn char_offset(line: &str, byte_offset: usize) -> usize {
    line.as_bytes()[..byte_offset]
        .iter()
        .filter(|byte| (*byte & 0xC0) != 0x80)
        .count()
}

/// Builds the compiled regex used for cross-file replace preview and apply.
pub fn build_replace_regex(
    query: &str,
    is_regex: bool,
    case_sensitive: bool,
    whole_word: bool,
) -> Result<regex::Regex, FileSystemError> {
    let mut pattern = if is_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    if whole_word {
        pattern = format!(r"(?:\b(?:{pattern})\b)");
    }
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .build()
        .map_err(|error| {
            FileSystemError::InvalidInput(format!("fs.invalid_search_query: {error}"))
        })
}

fn clip_preview_line(line: &str) -> String {
    let count = line.chars().count();
    if count <= MAX_LINE_CHARS {
        line.to_owned()
    } else {
        let mut clipped: String = line.chars().take(MAX_LINE_CHARS).collect();
        clipped.push('…');
        clipped
    }
}

/// Previews a cross-file find-and-replace without modifying any files on disk.
pub fn preview_replace_in_files_sync(
    requested_path: PathBuf,
    params: &ContentSearchParams<'_>,
    replacement: &str,
    is_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<ContentReplacePreview, FileSystemError> {
    let query = params.query.trim();
    if query.is_empty() {
        return Ok(ContentReplacePreview {
            files: Vec::new(),
            total_matches: 0,
            truncated: false,
        });
    }
    let re = build_replace_regex(
        query,
        params.is_regex,
        params.case_sensitive,
        params.whole_word,
    )?;
    let search = search_file_contents_sync(requested_path, params, is_current)?;

    let mut files = Vec::new();
    let mut total_matches = 0usize;
    let mut truncated = search.truncated;

    for matched in search.files {
        if !is_current() {
            break;
        }
        let Ok(meta) = fs::metadata(&matched.path) else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES || !meta.is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&matched.path) else {
            continue;
        };
        let mut lines = Vec::new();
        let mut file_matches = 0usize;
        for (idx, raw_line) in text.lines().enumerate() {
            let count = re.find_iter(raw_line).count();
            if count == 0 {
                continue;
            }
            file_matches += count;
            if lines.len() < MAX_REPLACE_PREVIEW_LINES_PER_FILE {
                let after = if params.is_regex {
                    re.replace_all(raw_line, replacement).into_owned()
                } else {
                    re.replace_all(raw_line, regex::NoExpand(replacement))
                        .into_owned()
                };
                lines.push(ContentReplaceLine {
                    line_number: (idx + 1) as u64,
                    before: clip_preview_line(raw_line),
                    after: clip_preview_line(&after),
                    match_count: count,
                });
            } else {
                truncated = true;
            }
        }
        if file_matches > 0 {
            total_matches += file_matches;
            files.push(ContentReplaceFilePreview {
                path: matched.path,
                relative_path: matched.relative_path,
                match_count: file_matches,
                lines,
            });
        }
    }

    Ok(ContentReplacePreview {
        files,
        total_matches,
        truncated,
    })
}

/// Writes `content` to `path` via a unique sibling temporary file preserving
/// permissions, with a direct-write fallback if atomic rename fails.
pub fn write_text_file_safe(path: &Path, content: &str) -> Result<(), FileSystemError> {
    use std::io::Write;
    let orig_perms = fs::metadata(path).ok().map(|m| m.permissions());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("dae");
    let nanos = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{stem}.dae-tmp-{}-{nanos}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all().ok();
        drop(file);
        if let Some(perms) = orig_perms {
            let _ = fs::set_permissions(&tmp_path, perms);
        }
        fs::rename(&tmp_path, path)
    })();

    if write_res.is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(&tmp_path);
    fs::write(path, content.as_bytes()).map_err(FileSystemError::from)
}

/// Applies cross-file find-and-replace to the explicitly selected UTF-8 files.
pub fn apply_replace_in_files_sync(
    params: &ContentSearchParams<'_>,
    replacement: &str,
    target_files: &[String],
) -> Result<ContentReplaceResult, FileSystemError> {
    let query = params.query.trim();
    if query.is_empty() || target_files.is_empty() {
        return Ok(ContentReplaceResult {
            files_updated: 0,
            replacements_made: 0,
            failed: Vec::new(),
        });
    }
    let re = build_replace_regex(
        query,
        params.is_regex,
        params.case_sensitive,
        params.whole_word,
    )?;

    let mut files_updated = 0usize;
    let mut replacements_made = 0usize;
    let mut failed = Vec::new();

    for path_str in target_files {
        let path = Path::new(path_str);
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(err) => {
                failed.push((path_str.clone(), err.to_string()));
                continue;
            }
        };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            failed.push((path_str.clone(), "Skipped: not a readable regular file".to_owned()));
            continue;
        }
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(err) => {
                failed.push((path_str.clone(), err.to_string()));
                continue;
            }
        };
        let count = re.find_iter(&text).count();
        if count == 0 {
            continue;
        }
        let updated = if params.is_regex {
            re.replace_all(&text, replacement).into_owned()
        } else {
            re.replace_all(&text, regex::NoExpand(replacement))
                .into_owned()
        };
        match write_text_file_safe(path, &updated) {
            Ok(()) => {
                files_updated += 1;
                replacements_made += count;
            }
            Err(err) => failed.push((path_str.clone(), err.to_string())),
        }
    }

    Ok(ContentReplaceResult {
        files_updated,
        replacements_made,
        failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Points the process's cache store at a throwaway dir, before any search
    /// can open the real config-dir one. First caller wins and the dir is
    /// shared; rows are keyed by absolute path, so distinct fixture roots
    /// cannot see each other's rows.
    fn isolate_cache() {
        let dir = std::env::temp_dir().join(format!("dae-content-cache-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("cache test dir");
        content_cache::use_test_dir(dir);
    }

    fn write_content_search_fixture(root: &Path) {
        isolate_cache();
        let src = root.join("src");
        fs::create_dir_all(src.join("nested")).expect("create src tree");
        fs::create_dir_all(root.join("node_modules")).expect("create node_modules");
        fs::create_dir_all(root.join("target")).expect("create target");

        fs::write(
            src.join("notes.txt"),
            "hello TODO world\ntodo again\nplain line\n",
        )
        .expect("write notes.txt");
        fs::write(
            src.join("nested").join("main.rs"),
            "fn main() { let n = 42; }\n",
        )
        .expect("write main.rs");
        fs::write(root.join("node_modules").join("dep.js"), "TODO in deps\n")
            .expect("write dep.js");
        fs::write(
            root.join("target").join("build.log"),
            "TODO in build output\n",
        )
        .expect("write build.log");
    }

    #[test]
    fn searches_contents_with_regex_and_reports_match_ranges() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-regex-{}", std::process::id()));
        write_content_search_fixture(&root);

        let params = ContentSearchParams {
            query: r"T[OD]DO",
            is_regex: true,
            case_sensitive: false,
            whole_word: false,
            file_filter: None,
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let response = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("regex content search");

        let paths = response
            .files
            .iter()
            .map(|file| file.relative_path.as_str())
            .collect::<Vec<_>>();
        let expected_notes = Path::new("src")
            .join("notes.txt")
            .to_string_lossy()
            .into_owned();
        assert_eq!(paths, vec![expected_notes.as_str()]);
        assert!(!response.truncated);

        let notes = &response.files[0];
        assert_eq!(notes.matches.len(), 2);
        assert_eq!(notes.matches[0].line_number, 1);
        assert_eq!(notes.matches[0].line_text, "hello TODO world");
        assert_eq!(notes.matches[0].ranges, vec![(6, 10)]);
        assert_eq!(notes.matches[1].line_number, 2);

        fs::remove_dir_all(root).expect("remove content search fixture");
    }

    #[test]
    fn fixed_string_search_respects_case_sensitivity() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-case-{}", std::process::id()));
        write_content_search_fixture(&root);

        let sensitive = ContentSearchParams {
            query: "todo",
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: None,
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let response = search_file_contents_sync(root.clone(), &sensitive, &|| true)
            .expect("case-sensitive content search");
        assert_eq!(response.files.len(), 1);
        assert_eq!(response.files[0].matches.len(), 1);
        assert_eq!(response.files[0].matches[0].line_number, 2);

        let regex_metacharacters = ContentSearchParams {
            query: "main()",
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: None,
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let response = search_file_contents_sync(root.clone(), &regex_metacharacters, &|| true)
            .expect("literal content search");
        assert_eq!(response.files.len(), 1);
        assert!(response.files[0].relative_path.ends_with("main.rs"));

        fs::remove_dir_all(root).expect("remove content search fixture");
    }

    #[test]
    fn content_search_filters_by_file_type() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-types-{}", std::process::id()));
        write_content_search_fixture(&root);

        let params = ContentSearchParams {
            query: "TODO",
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: Some("*.rs, js"),
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let response = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("typed content search");

        // node_modules is force-ignored even though dep.js matches the filter.
        assert!(response.files.is_empty());

        let params = ContentSearchParams {
            query: "42",
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: Some("rs"),
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let response = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("extension-alias content search");
        assert_eq!(response.files.len(), 1);
        assert!(response.files[0].relative_path.ends_with("main.rs"));

        fs::remove_dir_all(root).expect("remove content search fixture");
    }

    /// The repeat search must answer byte-identically (whether it replayed
    /// the cache or re-read the tree), and a file that changed since must be
    /// re-searched, not replayed: the cache key is (mtime, size), so the
    /// rewritten notes.txt is a miss and its new line shows up.
    #[test]
    fn repeat_search_answers_identically_and_tracks_changes() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-repeat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        write_content_search_fixture(&root);

        let params = ContentSearchParams {
            query: "TODO",
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: None,
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let first = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("first content search");
        let second = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("repeat content search");
        assert_eq!(first, second, "a repeat search changed its answer");
        assert_eq!(second.files.len(), 1);

        fs::write(
            root.join("src").join("notes.txt"),
            "hello TODO world\ntodo again\nplain line\nanother TODO\n",
        )
        .expect("rewrite notes.txt");
        let third = search_file_contents_sync(root.clone(), &params, &|| true)
            .expect("search after an edit");
        assert_eq!(third.files.len(), 1);
        // Case-sensitive: line 2's lowercase "todo" never matched; the
        // rewrite's contribution is the second hit, on line 4.
        assert_eq!(third.files[0].matches.len(), 2);
        assert_eq!(third.files[0].matches[1].line_number, 4);
        assert_eq!(third.files[0].matches[1].line_text, "another TODO");

        fs::remove_dir_all(root).expect("remove content search fixture");
    }

    /// Counts the files a content search would visit, with the same walker and
    /// the same forced ignores, so a measurement can report the tree's size
    /// beside its cost.
    fn count_searchable_files(root: &Path) -> u64 {
        let mut builder = WalkBuilder::new(root);
        builder.standard_filters(true).follow_links(false);
        builder.overrides(ignores::default_overrides(root).expect("ignore rules"));

        builder
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
            .count() as u64
    }

    /// Prints what one content search over a real tree costs.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_CONTENT_SEARCH_BENCH=K:/dae-listing-bench/big \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_a_content_search
    /// ```
    ///
    /// The tree is whatever the variable names; `DAE_CONTENT_SEARCH_BENCH_QUERY`
    /// overrides the query (`needle` by default). The query has to be rare
    /// enough that the walk is not stopped by `MAX_MATCHED_FILES`, or the number
    /// measures the first hundred matches instead of the tree — the test refuses
    /// to report a truncated one. `files` is how many files the walk visits, so
    /// the per-file fixed cost is the total divided by it; a tree of empty files
    /// is the sharpest instrument for that, since nothing else is happening per
    /// file. With the result cache, `fresh` prices the first search and
    /// `cached` the repeat, where every visited file is a hit; compare both
    /// against the same test before and after a change. Absolute
    /// milliseconds are per-machine.
    #[test]
    #[ignore = "prints measurements for the directory in DAE_CONTENT_SEARCH_BENCH"]
    fn reports_the_cost_of_a_content_search() {
        let Some(root) = std::env::var_os("DAE_CONTENT_SEARCH_BENCH") else {
            panic!("set DAE_CONTENT_SEARCH_BENCH to a directory to search");
        };
        let root = PathBuf::from(root);
        let query =
            std::env::var("DAE_CONTENT_SEARCH_BENCH_QUERY").unwrap_or_else(|_| "needle".into());

        let params = ContentSearchParams {
            query: &query,
            is_regex: false,
            case_sensitive: true,
            whole_word: false,
            file_filter: None,
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        // The bench's cache is its own throwaway store, wiped at start, so a
        // run measures a genuinely cold cache and never pollutes the real one.
        let cache_dir =
            std::env::temp_dir().join(format!("dae-content-cache-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&cache_dir);
        fs::create_dir_all(&cache_dir).expect("bench cache dir");
        content_cache::use_test_dir(cache_dir);

        let search =
            || search_file_contents_sync(root.clone(), &params, &|| true).expect("content search");

        let started = std::time::Instant::now();
        let response = search();
        let fresh = started.elapsed().as_nanos();
        assert!(
            !response.truncated,
            "the query matched {DEFAULT_MAX_MATCHED_FILES} files, so the walk stopped early; pick a rarer \
             one with DAE_CONTENT_SEARCH_BENCH_QUERY"
        );

        let mut samples = Vec::new();
        for _ in 0..7 {
            let started = std::time::Instant::now();
            search();
            samples.push(started.elapsed().as_nanos());
        }
        samples.sort_unstable();

        let files = count_searchable_files(&root);
        println!("root      {}", root.display());
        println!("query     {query}");
        println!("files     {files}");
        println!("matched   {}", response.files.len());
        println!(
            "fresh     {:.2} ms  (cold cache: walk + read + one store transaction)",
            fresh as f64 / 1_000_000.0
        );
        println!(
            "cached    {:.2} ms  (median of 7 repeats, every file a hit)",
            samples[samples.len() / 2] as f64 / 1_000_000.0
        );
        println!(
            "min/max   {:.2} / {:.2} ms",
            samples[0] as f64 / 1_000_000.0,
            samples[samples.len() - 1] as f64 / 1_000_000.0
        );

        // The per-file fixed cost the reuse removes, with no file read in the
        // way: the shipped searcher built once per file in the tree.
        let mut samples = Vec::new();
        for _ in 0..7 {
            let started = std::time::Instant::now();
            for _ in 0..files {
                std::hint::black_box(build_searcher());
            }
            samples.push(started.elapsed().as_nanos());
        }
        samples.sort_unstable();
        println!(
            "build     {:>8.2} ms  ({files} x build_searcher, no I/O)",
            samples[samples.len() / 2] as f64 / 1_000_000.0
        );
    }

    /// Prices `MmapChoice::auto` against `never` on the same file set, with the
    /// shipped searcher configuration.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_CONTENT_SEARCH_MMAP_BENCH=K:/code/dae \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_mmap_content_search
    /// ```
    ///
    /// The two strategies alternate runs, so page-cache drift lands on both.
    /// `auto` maps every visited regular file (up to `MAX_FILE_BYTES`) for the
    /// duration of its search; on Windows that mapping keeps another process
    /// from deleting or truncating the file until the search drops it.
    #[test]
    #[ignore = "prints an mmap vs read measurement for the directory in DAE_CONTENT_SEARCH_MMAP_BENCH"]
    fn reports_the_cost_of_mmap_content_search() {
        let Some(root) = std::env::var_os("DAE_CONTENT_SEARCH_MMAP_BENCH") else {
            panic!("set DAE_CONTENT_SEARCH_MMAP_BENCH to a directory to search");
        };
        let root = PathBuf::from(root);
        let matcher = RegexMatcherBuilder::new()
            .fixed_strings(true)
            .case_insensitive(false)
            .build("fn ")
            .expect("matcher");

        let files: Vec<PathBuf> = WalkBuilder::new(&root)
            .standard_filters(false)
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
            .filter(|entry| {
                entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.len() <= MAX_FILE_BYTES)
            })
            .map(|entry| entry.into_path())
            .collect();
        assert!(
            !files.is_empty(),
            "the bench directory has no searchable files"
        );
        let total_bytes: u64 = files
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();

        let run = |mmap: MmapChoice| -> (u128, u64) {
            let mut searcher = build_searcher_with_mmap(mmap);
            let mut matches = 0u64;
            let started = std::time::Instant::now();
            for path in &files {
                let sink = grep_searcher::sinks::UTF8(|_, _| {
                    matches += 1;
                    Ok(true)
                });
                searcher.search_path(&matcher, path, sink).expect("search");
            }
            (started.elapsed().as_nanos(), matches)
        };

        // One untimed pass each, alternating, to settle the searcher on the
        // file set; the reported sample is the median of seven.
        let warm_never = run(MmapChoice::never());
        let warm_auto = run(unsafe { MmapChoice::auto() });
        assert_eq!(
            warm_never.1, warm_auto.1,
            "the mapping strategy must not change what matches"
        );

        let mut never = Vec::with_capacity(7);
        let mut auto = Vec::with_capacity(7);
        for round in 0..7 {
            let (first, second) = if round % 2 == 0 {
                (run(MmapChoice::never()), run(unsafe { MmapChoice::auto() }))
            } else {
                (run(unsafe { MmapChoice::auto() }), run(MmapChoice::never()))
            };
            let (auto_sample, never_sample) = if round % 2 == 0 {
                (second, first)
            } else {
                (first, second)
            };
            never.push(never_sample.0);
            auto.push(auto_sample.0);
        }
        never.sort_unstable();
        auto.sort_unstable();

        let ms = |nanos: u128| nanos as f64 / 1_000_000.0;
        let median_never = ms(never[never.len() / 2]);
        let median_auto = ms(auto[auto.len() / 2]);
        println!("root      {}", root.display());
        println!("files     {}", files.len());
        println!("bytes     {total_bytes}");
        println!("matches   {}", warm_never.1);
        println!("never     {median_never:.2} ms");
        println!("auto      {median_auto:.2} ms");
        println!(
            "delta     {:+.2}%  (auto vs never, median of 7 alternating runs)",
            (median_auto - median_never) / median_never * 100.0
        );
    }

    /// A searcher is reused across files, so each `search_path` has to reset the
    /// state a per-file answer depends on — the line counter first of all. The
    /// same searcher runs both files here, longest first, which is the order the
    /// walk's threads take and the one a carried-over counter would show in.
    #[test]
    fn a_reused_searcher_reports_each_files_own_line_numbers() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-reuse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create fixture");
        fs::write(root.join("first.txt"), "plain\nTODO first\nplain\n").expect("write first.txt");
        fs::write(root.join("second.txt"), "TODO second\nplain\n").expect("write second.txt");

        let matcher = RegexMatcherBuilder::new()
            .fixed_strings(true)
            .case_insensitive(false)
            .build("TODO")
            .expect("matcher");
        let mut searcher = build_searcher();

        let matches_in = |searcher: &mut grep_searcher::Searcher, name: &str| {
            let mut lines: Vec<(u64, String)> = Vec::new();
            let sink = grep_searcher::sinks::UTF8(|line_number, line| {
                lines.push((line_number, line.trim_end().to_owned()));
                Ok(true)
            });
            searcher
                .search_path(&matcher, root.join(name), sink)
                .expect("search");
            lines
        };

        assert_eq!(
            matches_in(&mut searcher, "first.txt"),
            vec![(2, "TODO first".to_owned())]
        );
        assert_eq!(
            matches_in(&mut searcher, "second.txt"),
            vec![(1, "TODO second".to_owned())]
        );
        // And back to the first file, to catch state that only resets once.
        assert_eq!(
            matches_in(&mut searcher, "first.txt"),
            vec![(2, "TODO first".to_owned())]
        );

        fs::remove_dir_all(root).expect("remove fixture");
    }

    /// The same contract through the shipped entry point, across a whole walk.
    #[test]
    fn a_content_search_reports_each_files_own_line_numbers() {
        let root =
            std::env::temp_dir().join(format!("dae-content-search-walk-{}", std::process::id()));
        isolate_cache();
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create fixture");
        fs::write(root.join("first.txt"), "plain\nTODO first\nplain\n").expect("write first.txt");
        fs::write(root.join("second.txt"), "TODO second\nplain\n").expect("write second.txt");

        let response = search_file_contents_sync(
            root.clone(),
            &ContentSearchParams {
                query: "TODO",
                is_regex: false,
                case_sensitive: true,
                whole_word: false,
                file_filter: None,
                exclude_filter: None,
                max_files: 0,
                max_matches_per_file: 0,
            },
            &|| true,
        )
        .expect("content search");

        let file = |name: &str| {
            response
                .files
                .iter()
                .find(|file| file.relative_path.ends_with(name))
                .unwrap_or_else(|| panic!("{name} should match"))
        };
        assert_eq!(file("first.txt").matches[0].line_number, 2);
        assert_eq!(file("first.txt").matches[0].line_text, "TODO first");
        assert_eq!(file("second.txt").matches[0].line_number, 1);
        assert_eq!(file("second.txt").matches[0].line_text, "TODO second");

        fs::remove_dir_all(root).expect("remove fixture");
    }

    #[test]
    fn blank_content_search_returns_empty_response() {
        let response = search_file_contents_sync(
            PathBuf::from("missing"),
            &ContentSearchParams {
                query: "   ",
                is_regex: true,
                case_sensitive: false,
                whole_word: false,
                file_filter: None,
                exclude_filter: None,
                max_files: 0,
                max_matches_per_file: 0,
            },
            &|| true,
        )
        .expect("blank content search should not touch the file system");

        assert!(response.files.is_empty());
        assert!(!response.truncated);
    }

    #[test]
    fn whole_word_include_exclude_pagination_and_replace_work() {
        let dir = tempfile::tempdir().expect("temp dir");
        isolate_cache();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();

        fs::write(root.join("src/app.js"), "const foo = 1;\nconst foobar = 2;\n").unwrap();
        fs::write(root.join("src/app.min.js"), "const foo=1;\n").unwrap();
        fs::write(root.join("dist/bundle.js"), "const foo = 3;\n").unwrap();
        fs::write(root.join("node_modules/pkg.js"), "const foo = 4;\n").unwrap();
        fs::write(root.join("src/a.txt"), "foo alpha\n").unwrap();
        fs::write(root.join("src/b.txt"), "foo beta\n").unwrap();
        fs::write(root.join("src/c.txt"), "foo gamma\n").unwrap();

        // Whole word + include *.js + exclude *.min.js, dist
        let res = search_file_contents_sync(
            root.to_path_buf(),
            &ContentSearchParams {
                query: "foo",
                is_regex: false,
                case_sensitive: true,
                whole_word: true,
                file_filter: Some("*.js"),
                exclude_filter: Some("*.min.js; dist"),
                max_files: 0,
                max_matches_per_file: 0,
            },
            &|| true,
        )
        .expect("filtered search");
        let rels: Vec<&str> = res.files.iter().map(|f| f.relative_path.as_str()).collect();
        assert_eq!(rels.len(), 1);
        assert!(rels[0].ends_with("app.js"));
        assert_eq!(res.files[0].matches.len(), 1);
        assert_eq!(res.files[0].matches[0].line_number, 1);

        // Pagination cap via max_files
        let paged = search_file_contents_sync(
            root.to_path_buf(),
            &ContentSearchParams {
                query: "foo",
                is_regex: false,
                case_sensitive: true,
                whole_word: true,
                file_filter: Some("*.txt"),
                exclude_filter: None,
                max_files: 2,
                max_matches_per_file: 0,
            },
            &|| true,
        )
        .expect("paged search");
        assert_eq!(paged.files.len(), 2);
        assert!(paged.truncated);

        let more = search_file_contents_sync(
            root.to_path_buf(),
            &ContentSearchParams {
                query: "foo",
                is_regex: false,
                case_sensitive: true,
                whole_word: true,
                file_filter: Some("*.txt"),
                exclude_filter: None,
                max_files: 10,
                max_matches_per_file: 0,
            },
            &|| true,
        )
        .expect("expanded search");
        assert_eq!(more.files.len(), 3);
        assert!(!more.truncated);

        // Replace preview (literal, whole word) leaves foobar untouched
        let params = ContentSearchParams {
            query: "foo",
            is_regex: false,
            case_sensitive: true,
            whole_word: true,
            file_filter: Some("*app.js"),
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let preview = preview_replace_in_files_sync(root.to_path_buf(), &params, "bar", &|| true)
            .expect("replace preview");
        assert_eq!(preview.total_matches, 1);
        assert_eq!(preview.files[0].lines[0].before, "const foo = 1;");
        assert_eq!(preview.files[0].lines[0].after, "const bar = 1;");

        let targets: Vec<String> = preview.files.iter().map(|f| f.path.clone()).collect();
        let applied = apply_replace_in_files_sync(&params, "bar", &targets).expect("apply replace");
        assert_eq!(applied.files_updated, 1);
        assert_eq!(applied.replacements_made, 1);
        assert!(applied.failed.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("src/app.js")).unwrap(),
            "const bar = 1;\nconst foobar = 2;\n"
        );

        // Regex capture group replace
        let rx_params = ContentSearchParams {
            query: r"bar (\w+)",
            is_regex: true,
            case_sensitive: true,
            whole_word: false,
            file_filter: Some("*.txt"),
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let lit_params = ContentSearchParams {
            query: "foo",
            is_regex: false,
            case_sensitive: true,
            whole_word: true,
            file_filter: Some("*.txt"),
            exclude_filter: None,
            max_files: 0,
            max_matches_per_file: 0,
        };
        let a_txt = path_to_string(&root.join("src/a.txt"));
        apply_replace_in_files_sync(&lit_params, "bar", std::slice::from_ref(&a_txt)).unwrap();
        let rx_res =
            apply_replace_in_files_sync(&rx_params, "$1!", std::slice::from_ref(&a_txt)).unwrap();
        assert_eq!(rx_res.files_updated, 1);
        assert_eq!(fs::read_to_string(root.join("src/a.txt")).unwrap(), "alpha!\n");
    }
}
