//! Refresh staging, lazy metadata fill, and incremental watcher row patching.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use dae_core::fs::entry_codec::RowMetadata;
use dae_core::types::DirectoryEntry;

use super::row::{StoredRow, folded_into, folded_name};
use super::sorting::{SortTicket, ViewOrder, compare_rows};

/// Rows collected while the directory already on screen is re-read. The old
/// rows stay visible until this is complete, so the view never shows an empty
/// model between the two listings.
#[derive(Default)]
pub(super) struct RefreshStage {
    pub(super) rows: Vec<StoredRow>,
    pub(super) base: String,
    pub(super) path: String,
}

/// A completed refresh whose rows are waiting for a worker to order them.
/// The ticket travels with the stage: an interactive re-sort may take the
/// request token mid-flight, and the reply must re-launch under the new order
/// rather than drop the refresh — the re-read still has to land.
pub(super) struct RefreshSort {
    pub(super) stage: RefreshStage,
    pub(super) ticket: SortTicket,
}

/// One coalesced watcher burst for the directory a model displays.
///
/// The core reports the children the OS event named, so a rename or a save can
/// be applied to the rows on screen instead of re-reading a directory of tens
/// of thousands of entries. `names` is `None` when the event could not be
/// pinned to children — the core's documented "re-read, something differs"
/// answer — and the only safe response then is a full reload.
pub(super) struct Change {
    pub(super) path: String,
    pub(super) names: Option<Vec<String>>,
}

impl Change {
    pub(super) fn from_event(path: String, names: Vec<String>) -> Self {
        // An empty list is the core's "something differs, re-read" signal, not
        // "nothing changed".
        if names.is_empty() {
            return Self { path, names: None };
        }
        // One event can name the same child twice (a rename reports the old and
        // the new path); a patch plans row edits by name, so duplicates would
        // edit the same row twice.
        let mut names = names;
        names.sort_unstable();
        names.dedup();
        Self {
            path,
            names: Some(names),
        }
    }

    /// Folds a later event of the same burst into this one. Names are unioned
    /// because every one of them has to be patched; one unattributable event
    /// makes the whole burst a re-read.
    pub(super) fn merge(&mut self, next: Change) {
        if self.path != next.path {
            // The burst spans a navigation: only the newest directory has rows
            // on screen, and the older names address rows that are gone.
            *self = next;
            return;
        }
        match (&mut self.names, next.names) {
            (Some(mine), Some(mut theirs)) => {
                mine.append(&mut theirs);
                mine.sort_unstable();
                mine.dedup();
            }
            _ => self.names = None,
        }
    }
}

/// How many children one burst may patch before the re-read wins. `plan_patch`
/// resolves every requested name in one pass over the rows; keeping the burst
/// small bounds the row edits and the single folded-name confirmation pass, so
/// a big copy or extraction is cheaper to answer with the streamed reader than
/// with a row edit per name.
pub(super) const PATCH_LIMIT: usize = 64;

/// The smallest single block of rows that has to change to turn `old` into
/// `new`: everything before the common prefix and after the common suffix is
/// kept. Returns `(prefix, removed, added)`.
///
/// A create or delete therefore costs one insert or one remove — the rest of
/// the view keeps its delegates — instead of the whole-model reset that made
/// the list flicker. A change spread across the listing widens the block, but
/// it is still a legal edit: the rows in it are removed and re-inserted.
pub(super) fn row_edit(old: &[StoredRow], new: &[StoredRow]) -> (usize, usize, usize) {
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(old, new)| old == new)
        .count();
    // The suffix must not overlap the prefix when the lists share a tail that
    // is longer than what is left after the prefix.
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(old, new)| old == new)
        .count();

    (
        prefix,
        old.len() - prefix - suffix,
        new.len() - prefix - suffix,
    )
}

/// Whether `row` is the entry `row_for_path` would call `path` under `base`.
pub(super) fn row_matches_path(row: &StoredRow, base: &str, path: &str) -> bool {
    match &row.path {
        Some(full) => full == path,
        None => path.strip_prefix(base) == Some(row.name.as_str()),
    }
}

/// The row whose full path is `path`, or `None`.
///
/// The normal row shape is `(base, name)`, so the comparison is a borrowed
/// `strip_prefix` instead of building `base + name` for every row: a lookup on
/// a 120,000-row listing used to allocate 120,000 `String`s, and it sits at the
/// end of every model reset and on every Shift-click anchor. Strip the base
/// once instead of comparing its prefix against every row.
pub(super) fn row_for_path(rows: &[StoredRow], base: &str, path: &str) -> Option<usize> {
    let under_base = path.strip_prefix(base);
    rows.iter().position(|row| match &row.path {
        // A row outside the listing base carries its whole spelling.
        Some(full) => full == path,
        None => under_base == Some(row.name.as_str()),
    })
}

/// The row edits a watcher patch resolves to.
pub(super) struct RowPatch {
    /// Indices of rows that no longer exist, ascending.
    pub(super) removals: Vec<usize>,
    /// Rows whose metadata changed, with their index in the current rows.
    pub(super) replacements: Vec<(usize, StoredRow)>,
    /// Children that were not on screen yet, in no particular order.
    pub(super) insertions: Vec<StoredRow>,
}

impl RowPatch {
    pub(super) fn is_empty(&self) -> bool {
        self.removals.is_empty() && self.replacements.is_empty() && self.insertions.is_empty()
    }
}

/// Builds the token → row position map for the rows still waiting on a lazy
/// metadata fill. Eager rows are skipped, so their zero token never collides.
pub(super) fn metadata_index_for_rows(rows: &[StoredRow]) -> HashMap<u32, usize> {
    let mut index = HashMap::with_capacity(rows.len());
    for (position, row) in rows.iter().enumerate() {
        if !row.metadata_loaded {
            index.insert(row.metadata_token, position);
        }
    }
    index
}

/// Plans viewport-prioritized lazy metadata work: visible rows `[first..=last]`
/// first, then buffer rows radiating outward up to `buffer` rows on each side.
/// Already-loaded rows and tokens already `in_flight` are skipped.
pub(super) fn plan_viewport_metadata(
    rows: &[StoredRow],
    first: usize,
    last: usize,
    buffer: usize,
    in_flight: &HashSet<u32>,
) -> (Vec<(u32, String)>, Vec<(u32, String)>) {
    if rows.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let max_idx = rows.len() - 1;
    let clamped_first = first.min(max_idx);
    let clamped_last = last.max(clamped_first).min(max_idx);

    let mut visible = Vec::new();
    for row in &rows[clamped_first..=clamped_last] {
        if !row.metadata_loaded && !in_flight.contains(&row.metadata_token) {
            visible.push((row.metadata_token, row.name.clone()));
        }
    }

    let buf_start = clamped_first.saturating_sub(buffer);
    let buf_end = clamped_last.saturating_add(buffer).min(max_idx);
    let mut buf_items = Vec::new();
    for dist in 1..=buffer {
        if clamped_last + dist <= buf_end {
            let row = &rows[clamped_last + dist];
            if !row.metadata_loaded && !in_flight.contains(&row.metadata_token) {
                buf_items.push((row.metadata_token, row.name.clone()));
            }
        }
        if clamped_first >= dist && clamped_first - dist >= buf_start {
            let row = &rows[clamped_first - dist];
            if !row.metadata_loaded && !in_flight.contains(&row.metadata_token) {
                buf_items.push((row.metadata_token, row.name.clone()));
            }
        }
    }

    (visible, buf_items)
}

/// Applies a lazy listing's metadata fill to the rows named by its tokens.
/// A row whose `metadata_loaded` is already true came from a newer read (the
/// watcher patched it while the fill was in flight), so its values win.
pub(super) fn apply_metadata_to_rows(
    rows: &mut [StoredRow],
    index: &mut HashMap<u32, usize>,
    updates: Vec<RowMetadata>,
) -> Vec<usize> {
    let mut changed = Vec::with_capacity(updates.len());
    for update in updates {
        let Some(position) = index.remove(&update.metadata_token) else {
            continue;
        };
        let Some(row) = rows.get_mut(position) else {
            continue;
        };
        if row.metadata_loaded || row.metadata_token != update.metadata_token {
            continue;
        }
        row.metadata_loaded = true;
        row.size = update.size;
        row.modified_at = update.modified_at;
        row.created_at = update.created_at;
        row.created_fallback = update.created_fallback;
        row.read_only = update.read_only;
        row.executable = update.executable;
        if let Some(broken) = update.broken_link {
            row.broken_link = broken;
        }
        changed.push(position);
    }
    changed
}

/// Applies a watcher patch to a raw cache sorted under `order` without model
/// signals. The cache keeps the plain name order, so a changed row stays at
/// its index and a new child lands at its sorted position.
pub(super) fn apply_patch_to_rows(rows: &mut Vec<StoredRow>, patch: RowPatch, order: &ViewOrder) {
    let RowPatch {
        mut removals,
        replacements,
        mut insertions,
    } = patch;
    removals.sort_unstable();
    for &index in removals.iter().rev() {
        rows.remove(index);
    }
    for (index, row) in replacements {
        rows[index_after_removals(index, &removals)] = row;
    }
    insertions.sort_by(|left, right| compare_rows(left, right, order));
    for row in insertions {
        let at = rows.partition_point(|existing| {
            compare_rows(existing, &row, order) != Ordering::Greater
        });
        rows.insert(at, row);
    }
}

/// Resolves a watcher patch into row edits, or `None` when it cannot be applied
/// in place.
///
/// `names` is the request and `entries` its answer, index for index; `None` in
/// `entries` is a child that no longer exists. The caller has restricted this to
/// the name order, so a metadata change keeps its row where it is. Two cases
/// still need the reader: a child that changed *kind* (folders lead, so its
/// place in the listing moved) and a name that differs from a row only by case.
/// The second one is not a rename on every platform — a case-insensitive
/// filesystem can report a spelling the listing did not, and matching it would
/// duplicate the row where the names are distinct, while missing it would add a
/// second row where they are not.
pub(super) fn plan_patch(
    rows: &[StoredRow],
    base: &str,
    names: &[String],
    entries: &[Option<DirectoryEntry>],
) -> Option<RowPatch> {
    debug_assert_eq!(names.len(), entries.len());
    let mut patch = RowPatch {
        removals: Vec::new(),
        replacements: Vec::new(),
        insertions: Vec::new(),
    };
    // One pass over the rows resolves every requested name. A `position`
    // scan per name is O(names × rows): 64 names over a 120k-row listing is
    // millions of string comparisons on the Qt thread. The map holds only
    // the request, so the pass is a cheap membership test per row.
    let mut wanted: HashMap<&str, usize> = HashMap::with_capacity(names.len());
    for (slot, name) in names.iter().enumerate() {
        wanted.insert(name.as_str(), slot);
    }
    let mut found: Vec<Option<usize>> = vec![None; names.len()];
    for (index, row) in rows.iter().enumerate() {
        if let Some(&slot) = wanted.get(row.name.as_str()) {
            found[slot] = Some(index);
        }
    }
    let mut missing = Vec::new();
    for (slot, (name, entry)) in names.iter().zip(entries).enumerate() {
        match (found[slot], entry) {
            (Some(index), None) => patch.removals.push(index),
            (Some(index), Some(entry)) => {
                let row = StoredRow::from_entry(entry, base);
                if row.kind != rows[index].kind {
                    return None;
                }
                if row != rows[index] {
                    patch.replacements.push((index, row));
                }
            }
            (None, entry) => {
                missing.push(name.as_str());
                if let Some(entry) = entry {
                    patch.insertions.push(StoredRow::from_entry(entry, base));
                }
            }
        }
    }
    // A requested name the rows do not spell exactly may still name a row
    // that differs only by case. Confirming that used to scan every row once
    // per missing name (64 new children over 120k rows was 7.7M folded
    // comparisons on the Qt thread); fold the missing names once and scan the
    // rows once with a reused buffer instead.
    if !missing.is_empty() {
        let mut folded_names: HashSet<String> = HashSet::with_capacity(missing.len());
        for name in missing {
            folded_names.insert(folded_name(name));
        }
        let folded_lengths: HashSet<usize> =
            folded_names.iter().map(String::len).collect();
        let mut row_name = String::new();
        for row in rows {
            // ASCII folds byte for byte, so a row whose name length no
            // requested name shares cannot match without folding it.
            if row.name.is_ascii() && !folded_lengths.contains(&row.name.len()) {
                continue;
            }
            folded_into(&row.name, &mut row_name);
            if folded_names.contains(row_name.as_str()) {
                return None;
            }
        }
    }
    Some(patch)
}

/// The index a row has once the removals before it have been applied.
pub(super) fn index_after_removals(index: usize, removals: &[usize]) -> usize {
    index - removals.partition_point(|&removed| removed < index)
}
