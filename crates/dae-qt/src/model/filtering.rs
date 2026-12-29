//! Row filters, bounded unfiltered cache, tag decoration, and instant/wildcard matching.

use std::collections::HashMap;

use dae_core::types::EntryKind;

use super::grouping::{Grouping, assign_groups};
use super::row::{StoredRow, TagAssignment, category_of, folded_starts_with};
use super::sorting::{ViewOrder, sort_rows};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KindFilter {
    All,
    Folders,
    Files,
    Images,
}

impl KindFilter {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "folders" => Self::Folders,
            "files" => Self::Files,
            "images" => Self::Images,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModifiedFilter {
    Any,
    Today,
    Week,
    Month,
}

impl ModifiedFilter {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "today" => Self::Today,
            "week" => Self::Week,
            "month" => Self::Month,
            _ => Self::Any,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SizeFilter {
    Any,
    Small,
    Medium,
    Large,
}

impl SizeFilter {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "small" => Self::Small,
            "medium" => Self::Medium,
            "large" => Self::Large,
            _ => Self::Any,
        }
    }
}

/// Which rows a listing shows. Kept as a value so a batch can be filtered
/// against one snapshot of the preferences rather than re-reading the model
/// settings per row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RowFilter {
    pub(super) show_hidden: bool,
    pub(super) kind: KindFilter,
    pub(super) modified: ModifiedFilter,
    pub(super) size: SizeFilter,
    /// What the filter menu's name box typed, folded to lowercase on the way
    /// in. `None` means the box was empty and every name matches.
    pub(super) name: Option<String>,
}

impl Default for RowFilter {
    fn default() -> Self {
        Self {
            show_hidden: true,
            kind: KindFilter::All,
            modified: ModifiedFilter::Any,
            size: SizeFilter::Any,
            name: None,
        }
    }
}

impl RowFilter {
    pub(super) fn keeps(&self, row: &StoredRow, modified_cutoff: u64) -> bool {
        if !self.show_hidden && row.hidden {
            return false;
        }
        if let Some(needle) = &self.name
            && !row_name_matches_needle(&row.name, needle)
        {
            return false;
        }

        match self.kind {
            KindFilter::All => {}
            KindFilter::Folders => {
                if row.kind != EntryKind::Directory {
                    return false;
                }
            }
            KindFilter::Files => {
                if row.kind != EntryKind::File {
                    return false;
                }
            }
            KindFilter::Images => {
                if row.kind != EntryKind::File || category_of(row.kind, &row.name) != "image" {
                    return false;
                }
            }
        }

        if modified_cutoff > 0 && row.modified_at.unwrap_or(0) < modified_cutoff {
            return false;
        }

        if let Some((low, high)) = self.size_range()
            && row.kind == EntryKind::File
        {
            let size = row.size.unwrap_or(0);
            if size < low || size >= high {
                return false;
            }
        }

        true
    }

    /// True when a name/kind/date/size chip can hide a row. The hidden-file
    /// switch is deliberately not counted: hiding dotfiles is the default and
    /// must not turn an actually empty folder into "no matches".
    pub(super) fn narrows_entries(&self) -> bool {
        self.kind != KindFilter::All
            || self.modified != ModifiedFilter::Any
            || self.size != SizeFilter::Any
            || self.name.is_some()
    }

    pub(super) fn size_range(&self) -> Option<(u64, u64)> {
        const MIB: u64 = 1024 * 1024;
        match self.size {
            SizeFilter::Any => None,
            SizeFilter::Small => Some((0, MIB)),
            SizeFilter::Medium => Some((MIB, 100 * MIB)),
            SizeFilter::Large => Some((100 * MIB, u64::MAX)),
        }
    }

    /// Milliseconds before which an entry is outside the modified bucket.
    /// Computed once per batch; `None` maps to `0`, which disables the test.
    pub(super) fn modified_cutoff(&self) -> u64 {
        let now = chrono::Local::now();
        let millis = match self.modified {
            ModifiedFilter::Any => 0,
            ModifiedFilter::Today => now
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|midnight| {
                    use chrono::TimeZone;
                    chrono::Local.from_local_datetime(&midnight).earliest()
                })
                .map(|midnight| midnight.timestamp_millis().max(0) as u64)
                .unwrap_or(0),
            ModifiedFilter::Week => {
                (now - chrono::Duration::days(7)).timestamp_millis().max(0) as u64
            }
            ModifiedFilter::Month => {
                (now - chrono::Duration::days(30)).timestamp_millis().max(0) as u64
            }
        };
        millis
    }
}

/// Hard bounds for the unfiltered rows kept in memory so a filter change can
/// run on a worker instead of re-reading the directory. 120k-row listings fit
/// comfortably under both limits; a larger view falls back to the existing
/// reload path instead of keeping an unbounded second copy of the listing.
pub(super) const FILTER_CACHE_MAX_ROWS: usize = 150_000;

pub(super) const FILTER_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn stored_row_bytes(row: &StoredRow) -> usize {
    std::mem::size_of::<StoredRow>()
        + row.name.capacity()
        + row.path.as_ref().map_or(0, String::capacity)
        + row.group_label.capacity()
        + row.tags.sort().len()
        + row.tags.ids().iter().map(String::capacity).sum::<usize>()
        + row.tree_parent_path.capacity()
}

pub(super) fn filter_cache_budget_allows(row_count: usize, bytes: usize) -> bool {
    row_count <= FILTER_CACHE_MAX_ROWS && bytes <= FILTER_CACHE_MAX_BYTES
}

pub(super) fn rows_fit_filter_cache(rows: &[StoredRow]) -> bool {
    if rows.len() > FILTER_CACHE_MAX_ROWS {
        return false;
    }
    let mut bytes = 0usize;
    for row in rows {
        bytes = bytes.saturating_add(stored_row_bytes(row));
        if bytes > FILTER_CACHE_MAX_BYTES {
            return false;
        }
    }
    filter_cache_budget_allows(rows.len(), bytes)
}

/// Accumulates the raw rows of a filtered streaming load within the cache
/// bounds. A batch that would cross either limit makes the builder refuse it,
/// and the caller drops the whole cache for that listing.
pub(super) struct FilterCacheBuild {
    pub(super) rows: Vec<StoredRow>,
    pub(super) bytes: usize,
    pub(super) max_rows: usize,
    pub(super) max_bytes: usize,
}

impl Default for FilterCacheBuild {
    fn default() -> Self {
        Self::with_limits(FILTER_CACHE_MAX_ROWS, FILTER_CACHE_MAX_BYTES)
    }
}

impl FilterCacheBuild {
    pub(super) fn with_limits(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            max_rows,
            max_bytes,
        }
    }

    pub(super) fn push_batch(&mut self, rows: &[StoredRow]) -> bool {
        if self.rows.len().saturating_add(rows.len()) > self.max_rows {
            return false;
        }
        let extra: usize = rows
            .iter()
            .fold(0usize, |total, row| total.saturating_add(stored_row_bytes(row)));
        if self.bytes.saturating_add(extra) > self.max_bytes {
            return false;
        }
        self.rows.extend(rows.iter().cloned());
        self.bytes += extra;
        true
    }
}

/// Identifies one in-memory filter run. A load, a newer filter request, an
/// order change or a newer filter run supersedes it without touching rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FilterTicket {
    pub(super) generation: u64,
    pub(super) request: u64,
    pub(super) order: ViewOrder,
    pub(super) filter: RowFilter,
    pub(super) raw_rows: usize,
}

/// The decoration snapshot a filter worker applies to the rows it keeps. The
/// model's tags/grouping state is copied once per filter switch, not per row,
/// so the worker can decorate and order without touching the Qt thread.
#[derive(Clone, Default)]
pub(super) struct FilterDecorate {
    pub(super) grouping: Grouping,
    pub(super) tags_cache: HashMap<String, TagAssignment>,
    pub(super) base: String,
}

pub(super) fn decorate_rows_snapshot(
    rows: &mut [StoredRow],
    grouping: Grouping,
    tags_cache: &HashMap<String, TagAssignment>,
    base: &str,
) {
    if grouping.active() {
        assign_groups(rows, grouping);
    }
    if !tags_cache.is_empty() {
        decorate_tags(rows, tags_cache, base);
        if grouping.active() {
            assign_groups(rows, grouping);
        }
    }
}

/// The pure half of the in-memory filter switch: clone the rows the filter
/// keeps, strip stale view state (selection, group/tag decoration), decorate
/// them for the current view, and order them. `presorted` skips the sort when
/// filtering a cache that is already in the current metadata order, which
/// preserves the relative order of the kept rows.
pub(super) fn filter_rows_for_listing(
    raw: &[StoredRow],
    filter: &RowFilter,
    order: ViewOrder,
    decorate: &FilterDecorate,
    presorted: bool,
) -> Vec<StoredRow> {
    let cutoff = filter.modified_cutoff();
    let mut rows = Vec::new();
    for row in raw {
        if !filter.keeps(row, cutoff) {
            continue;
        }
        let mut kept = row.clone();
        kept.selected = false;
        kept.group_label.clear();
        kept.group_rank = 0;
        kept.tags = TagAssignment::default();
        rows.push(kept);
    }
    decorate_rows_snapshot(
        &mut rows,
        decorate.grouping,
        &decorate.tags_cache,
        &decorate.base,
    );
    if !presorted {
        sort_rows(&mut rows, &order);
    }
    rows
}

/// ASCII-case-insensitive substring test for the name filter. The needle is
/// already folded; the haystack is scanned without allocating a lowercased
/// copy, because the predicate runs once per row per batch, and the rows
/// arrive on the enumeration hot path. Non-ASCII bytes compare as-is: Windows
/// name matching is ASCII case rules, and a CJK filename has no case to fold.
pub(super) fn ascii_fold_contains(haystack: &str, needle: &str) -> bool {
    let hay = haystack.as_bytes();
    let ned = needle.as_bytes();
    if ned.is_empty() {
        return true;
    }
    if hay.len() < ned.len() {
        return false;
    }
    'windows: for start in 0..=hay.len() - ned.len() {
        for offset in 0..ned.len() {
            if hay[start + offset].to_ascii_lowercase() != ned[offset] {
                continue 'windows;
            }
        }
        return true;
    }
    false
}

/// Name-chip predicate. The needle is folded by [`set_filters`]; an all-ASCII
/// name/needle pair has no Hanzi for the Pinyin matcher to match, so every
/// whitespace-separated token is just an ASCII-folded substring. Skipping
/// `matches_query` avoids repeating that scan and the Pinyin bookkeeping for
/// every non-matching row.
pub(super) fn row_name_matches_needle(name: &str, needle: &str) -> bool {
    if name.is_ascii() && needle.is_ascii() {
        if !needle
            .as_bytes()
            .iter()
            .any(|byte| byte.is_ascii_whitespace())
        {
            return ascii_fold_contains(name, needle);
        }
        return needle
            .split_whitespace()
            .all(|token| ascii_fold_contains(name, token));
    }
    ascii_fold_contains(name, needle) || dae_core::pinyin::matches_query(name, needle)
}

/// Stamps the tags already read onto a batch. A row under `base` is matched
/// either through a by-name map built over the cache (when the cache is smaller
/// than the batch) or through a `base + name` lookup in one reused buffer (when
/// a full cache would make rebuilding that map cost more than scanning the
/// batch). The second path keeps decorating a batch proportional to its own
/// rows: a 120k cache no longer charges every streamed batch a fresh map build.
/// Rows that spell their own path look that path up directly.
pub(super) fn decorate_tags(
    rows: &mut [StoredRow],
    cache: &HashMap<String, TagAssignment>,
    base: &str,
) {
    if cache.is_empty() {
        return;
    }
    let by_name: Option<HashMap<&str, &TagAssignment>> = (cache.len() < rows.len()).then(|| {
        cache
            .iter()
            .filter_map(|(path, tags)| path.strip_prefix(base).map(|name| (name, tags)))
            .collect()
    });
    let mut key = String::new();
    for row in rows.iter_mut() {
        let tags = match &row.path {
            Some(path) => cache.get(path),
            None => match &by_name {
                Some(by_name) => by_name.get(row.name.as_str()).copied(),
                None => {
                    key.clear();
                    key.push_str(base);
                    key.push_str(&row.name);
                    cache.get(key.as_str())
                }
            },
        };
        if let Some(tags) = tags
            && row.tags != *tags
        {
            row.tags = tags.clone();
        }
    }
}

/// Case-insensitive wildcard matcher supporting `*` and `?`, plus comma- or
/// semicolon-separated pattern lists. Patterns without wildcards match as a
/// case-insensitive substring.
pub(crate) fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let text: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let mut saw_pattern = false;
    for raw in pattern.split([',', ';']) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        saw_pattern = true;
        let pat: Vec<char> = trimmed.chars().flat_map(char::to_lowercase).collect();
        if pat.contains(&'*') || pat.contains(&'?') {
            if single_wildcard_matches(&pat, &text) {
                return true;
            }
        } else if pat.len() <= text.len()
            && text.windows(pat.len()).any(|window| window == pat.as_slice())
        {
            return true;
        }
    }
    let _ = saw_pattern;
    false
}

pub(super) fn single_wildcard_matches(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_t = 0usize;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            match_t = t;
            p += 1;
        } else if let Some(star_idx) = star {
            p = star_idx + 1;
            match_t += 1;
            t = match_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// The first row at or after `start`, wrapping once past the end, whose name
/// begins with `needle`, or `None`.
///
/// This is the type-ahead scan. It runs over the rows in Rust so a miss — the
/// common case — costs no cxx-qt call, no `QString` and no JS `toLowerCase` per
/// row. `needle` must already be lowercase; [`folded_starts_with`] folds the
/// row names as it compares.
pub(super) fn row_matches_instant(row: &StoredRow, query: &str) -> bool {
    dae_core::pinyin::matches_query(&row.name, query)
        || row
            .path
            .as_deref()
            .is_some_and(|p| dae_core::pinyin::matches_query(p, query))
}

pub(super) fn find_name_prefix(rows: &[StoredRow], start: usize, needle: &str) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let start = start % rows.len();
    (start..rows.len())
        .chain(0..start)
        .find(|&index| {
            folded_starts_with(&rows[index].name, needle)
                || dae_core::pinyin::matches_prefix(&rows[index].name, needle)
        })
}
