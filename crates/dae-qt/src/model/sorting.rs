//! Sort keys, natural ordering, tree-hierarchy sorting, and worker sort tickets.

use std::cmp::Ordering;
use std::collections::HashMap;

use dae_core::types::EntryKind;

use super::grouping::{GroupKey, Grouping};
use super::row::{StoredRow, TagAssignment, category_of, category_rank, extension_of};

/// The ordering the explorer shows. Mirrors the Tauri shell's
/// `ExplorerSortKey`/`ExplorerSortOrder` pair (see
/// `src/features/explorer/entry-order.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SortKey {
    Name,
    Modified,
    Created,
    Type,
    Size,
    Path,
    Tag,
}

impl SortKey {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "modified" => Self::Modified,
            "created" => Self::Created,
            "type" => Self::Type,
            "size" => Self::Size,
            "path" => Self::Path,
            "tag" => Self::Tag,
            _ => Self::Name,
        }
    }
}

/// Where folders sit relative to files at the top of every group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FolderOrder {
    #[default]
    FoldersFirst,
    FilesFirst,
    Mixed,
}

impl FolderOrder {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "filesFirst" => Self::FilesFirst,
            "mixed" => Self::Mixed,
            _ => Self::FoldersFirst,
        }
    }

    pub(super) fn rank(self, kind: EntryKind) -> u8 {
        let folder = u8::from(kind == EntryKind::Directory);
        match self {
            Self::FoldersFirst => folder ^ 1,
            Self::FilesFirst => folder,
            Self::Mixed => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub(super) fn parse(value: &str) -> Self {
        if value == "desc" {
            Self::Desc
        } else {
            Self::Asc
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewOrder {
    pub(super) key: SortKey,
    pub(super) order: SortOrder,
    pub(super) folders: FolderOrder,
    pub(super) grouping: Grouping,
}

impl Default for ViewOrder {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            order: SortOrder::Asc,
            folders: FolderOrder::FoldersFirst,
            grouping: Grouping::default(),
        }
    }
}

/// Whether this order or grouping compares/derives labels from metadata that
/// a lazy listing has not filled yet.
pub(super) fn order_uses_metadata(order: &ViewOrder) -> bool {
    matches!(order.key, SortKey::Modified | SortKey::Created | SortKey::Size)
        || matches!(
            order.grouping.key,
            GroupKey::Modified | GroupKey::Created | GroupKey::Size
        )
}

/// Lazy metadata is opt-in: the settings row writes `lazyMetadata` to the
/// explorer preferences, and `DAE_LAZY_METADATA=1` remains an environment
/// override for testing. It trades roughly 20% more process CPU for faster
/// row delivery.
pub(super) fn lazy_metadata_enabled() -> bool {
    static ENV_ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        lazy_metadata_flag(std::env::var_os("DAE_LAZY_METADATA").as_deref())
    });
    *ENV_ENABLED || crate::preferences::lazy_metadata_enabled()
}

pub(super) fn lazy_metadata_flag(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == std::ffi::OsStr::new("1"))
}

/// The fields the ordering rules read. Implemented by [`StoredRow`] and by the
/// snapshot the completion sort hands to its worker, so both use one copy of
/// the comparator.
pub(super) trait SortFields {
    fn sort_kind(&self) -> EntryKind;
    fn sort_name(&self) -> &str;
    fn sort_size(&self) -> Option<u64>;
    fn sort_modified_at(&self) -> Option<u64>;
    fn sort_created_at(&self) -> Option<u64>;
    /// The row's path suffix. Every row of one listing hangs off the same
    /// base, so comparing these is the full-path order without building a
    /// string per comparison; a patched row from another directory sorts by
    /// its own spelling, which is the only case where the base would matter.
    fn sort_path(&self) -> &str;
    fn sort_tag(&self) -> &str;
    fn sort_group(&self) -> (i64, &str);
}

/// Orders two rows for display.
///
/// The rules reproduce the Tauri shell's comparator: folders lead in both
/// directions when `foldersFirst` is on, the active key is scaled by the
/// direction, and the name breaks ties ascending so equal sizes/timestamps
/// still have one order.
pub(super) fn compare_rows<T: SortFields>(left: &T, right: &T, order: &ViewOrder) -> Ordering {
    if order.grouping.active() {
        let (left_rank, left_label) = left.sort_group();
        let (right_rank, right_label) = right.sort_group();
        let groups = left_rank
            .cmp(&right_rank)
            .then_with(|| natural_cmp(left_label, right_label));
        let groups = match order.order {
            SortOrder::Asc => groups,
            SortOrder::Desc => groups.reverse(),
        };
        if groups != Ordering::Equal {
            return groups;
        }
    }

    // Untagged rows sort after tagged ones in both directions: "no tag" is
    // not a value that belongs at either end of the tag order.
    if order.key == SortKey::Tag {
        let left_empty = left.sort_tag().is_empty();
        let right_empty = right.sort_tag().is_empty();
        if left_empty != right_empty {
            return if left_empty {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
    }

    let folders = order
        .folders
        .rank(left.sort_kind())
        .cmp(&order.folders.rank(right.sort_kind()));
    if folders != Ordering::Equal {
        return folders;
    }

    let primary = match order.key {
        SortKey::Name => natural_cmp(left.sort_name(), right.sort_name()),
        SortKey::Modified => left
            .sort_modified_at()
            .unwrap_or(0)
            .cmp(&right.sort_modified_at().unwrap_or(0)),
        SortKey::Created => left
            .sort_created_at()
            .unwrap_or(0)
            .cmp(&right.sort_created_at().unwrap_or(0)),
        SortKey::Size => left
            .sort_size()
            .unwrap_or(0)
            .cmp(&right.sort_size().unwrap_or(0)),
        SortKey::Path => natural_cmp(left.sort_path(), right.sort_path()),
        SortKey::Tag => natural_cmp(left.sort_tag(), right.sort_tag()),
        SortKey::Type => {
            let left_category = category_of(left.sort_kind(), left.sort_name());
            let right_category = category_of(right.sort_kind(), right.sort_name());
            category_rank(left_category)
                .cmp(&category_rank(right_category))
                .then_with(|| {
                    natural_cmp(
                        extension_of(left.sort_name()),
                        extension_of(right.sort_name()),
                    )
                })
        }
    };
    let primary = match order.order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    };
    if primary != Ordering::Equal {
        return primary;
    }

    natural_cmp(left.sort_name(), right.sort_name())
}

pub(super) fn sort_rows(rows: &mut [StoredRow], order: &ViewOrder) {
    rows.sort_by(|left, right| compare_rows(left, right, order));
}

/// The same stable row order, keeping each row's old index so a layout change
/// can remap Qt's persistent indexes. The tuple is `(row, old index)`; the
/// returned `old_to_new[old]` is the row's new position.
pub(super) fn sort_indexed_rows(
    mut rows: Vec<(StoredRow, u32)>,
    order: &ViewOrder,
) -> (Vec<StoredRow>, Vec<u32>) {
    rows.sort_by(|left, right| compare_rows(&left.0, &right.0, order));
    let len = rows.len();
    let mut old_to_new = vec![0u32; len];
    let mut out = Vec::with_capacity(len);
    for (new_index, (row, old_index)) in rows.into_iter().enumerate() {
        old_to_new[old_index as usize] = new_index as u32;
        out.push(row);
    }
    (out, old_to_new)
}

pub(super) fn sort_rows_with_indices(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
) -> (Vec<StoredRow>, Vec<u32>) {
    let indexed = rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| (row, index as u32))
        .collect();
    sort_indexed_rows(indexed, order)
}

pub(super) fn tree_norm_key(path: &str) -> String {
    dae_core::fs::compare::normalize_status_key(path)
}

pub(super) fn sort_tree_preserving_hierarchy(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
    base: &str,
) -> Vec<StoredRow> {
    sort_tree_preserving_hierarchy_with_indices(rows, order, base).0
}

pub(super) fn sort_tree_preserving_hierarchy_with_indices(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
    base: &str,
) -> (Vec<StoredRow>, Vec<u32>) {
    let mut top = Vec::new();
    let mut children_map: HashMap<String, Vec<(StoredRow, u32)>> = HashMap::new();
    for (index, row) in rows.into_iter().enumerate() {
        let indexed = (row, index as u32);
        if indexed.0.tree_depth <= 0 || indexed.0.tree_parent_path.is_empty() {
            top.push(indexed);
        } else {
            children_map
                .entry(tree_norm_key(&indexed.0.tree_parent_path))
                .or_default()
                .push(indexed);
        }
    }
    top.sort_by(|left, right| compare_rows(&left.0, &right.0, order));

    fn emit_subtree(
        row: (StoredRow, u32),
        order: &ViewOrder,
        base: &str,
        map: &mut HashMap<String, Vec<(StoredRow, u32)>>,
        out: &mut Vec<(StoredRow, u32)>,
    ) {
        let key = tree_norm_key(&row.0.full_path(base));
        let expanded = row.0.tree_expanded;
        out.push(row);
        if expanded {
            if let Some(mut children) = map.remove(&key) {
                children.sort_by(|left, right| compare_rows(&left.0, &right.0, order));
                for child in children {
                    emit_subtree(child, order, base, map, out);
                }
            }
        }
    }

    let mut ordered = Vec::with_capacity(top.len() + children_map.values().map(|v| v.len()).sum::<usize>());
    for root in top {
        emit_subtree(root, order, base, &mut children_map, &mut ordered);
    }
    let len = ordered.len();
    let mut old_to_new = vec![0u32; len];
    let mut out = Vec::with_capacity(len);
    for (new_index, (row, old_index)) in ordered.into_iter().enumerate() {
        old_to_new[old_index as usize] = new_index as u32;
        out.push(row);
    }
    (out, old_to_new)
}

/// One row reduced to the fields the comparator reads. The completion sort
/// hands these to a worker so the GUI thread keeps its rows (and paints them)
/// while the ordering is computed.
pub(super) struct SortEntry {
    pub(super) name: String,
    pub(super) path: Option<String>,
    pub(super) kind: EntryKind,
    pub(super) size: Option<u64>,
    pub(super) modified_at: Option<u64>,
    pub(super) created_at: Option<u64>,
    pub(super) tags: TagAssignment,
    pub(super) group_label: String,
    pub(super) group_rank: i64,
}

impl SortFields for SortEntry {
    fn sort_kind(&self) -> EntryKind {
        self.kind
    }

    fn sort_name(&self) -> &str {
        &self.name
    }

    fn sort_size(&self) -> Option<u64> {
        self.size
    }

    fn sort_modified_at(&self) -> Option<u64> {
        self.modified_at
    }

    fn sort_created_at(&self) -> Option<u64> {
        self.created_at
    }

    fn sort_path(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.name)
    }

    fn sort_tag(&self) -> &str {
        self.tags.sort()
    }

    fn sort_group(&self) -> (i64, &str) {
        (self.group_rank, &self.group_label)
    }
}

pub(super) fn sort_snapshot(rows: &[StoredRow]) -> Vec<SortEntry> {
    rows.iter()
        .map(|row| SortEntry {
            name: row.name.clone(),
            path: row.path.clone(),
            kind: row.kind,
            size: row.size,
            modified_at: row.modified_at,
            created_at: row.created_at,
            tags: row.tags.clone(),
            group_label: row.group_label.clone(),
            group_rank: row.group_rank,
        })
        .collect()
}

/// Indices into `entries`, in display order. The index comparison is the
/// stable-sort tie breaker: [`sort_rows`] keeps equal names in arrival order,
/// and an unstable sort over indices has to reproduce that explicitly.
pub(super) fn sort_permutation(entries: &[SortEntry], order: &ViewOrder) -> Vec<u32> {
    let mut perm: Vec<u32> = (0..entries.len() as u32).collect();
    // The index tie breaker makes the order total, so an unstable sort over
    // the 4-byte indices produces exactly what the stable row sort does.
    perm.sort_unstable_by(|&left, &right| {
        compare_rows(&entries[left as usize], &entries[right as usize], order)
            .then_with(|| left.cmp(&right))
    });
    perm
}

/// Identifies one worker sort: the model state it was started for and the
/// request that owns it. The request token lets a newer interactive sort
/// supersede an older one without waiting for a load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SortTicket {
    pub(super) generation: u64,
    pub(super) rows: usize,
    pub(super) order: ViewOrder,
    pub(super) request: u64,
}

/// Whether `ticket`'s permutation still describes the model. A load changes
/// the generation, a newer sort changes the request (or the order), a row edit
/// changes the row count, and a malformed permutation is refused before it can
/// lose rows.
pub(super) fn worker_sort_is_current(
    closed: bool,
    current_generation: u64,
    current_rows: usize,
    current_order: ViewOrder,
    current_request: u64,
    ticket: SortTicket,
    perm: &[u32],
) -> bool {
    !closed
        && current_generation == ticket.generation
        && current_rows == ticket.rows
        && current_order == ticket.order
        && current_request == ticket.request
        && is_permutation(perm, ticket.rows)
}

pub(super) fn is_permutation(perm: &[u32], len: usize) -> bool {
    if perm.len() != len {
        return false;
    }
    let mut seen = vec![false; len];
    for &index in perm {
        let index = index as usize;
        if index >= len || seen[index] {
            return false;
        }
        seen[index] = true;
    }
    true
}

/// Reorders `rows` so that `perm[position]` is the old index of the row that
/// lands there. Returns `None` and leaves the input alone when `perm` is not a
/// permutation, so a bad worker result cannot lose rows.
pub(super) fn apply_permutation(rows: Vec<StoredRow>, perm: &[u32]) -> Option<Vec<StoredRow>> {
    if !is_permutation(perm, rows.len()) {
        return None;
    }
    let mut slots: Vec<Option<StoredRow>> = rows.into_iter().map(Some).collect();
    Some(
        perm.iter()
            .map(|&index| slots[index as usize].take().expect("checked permutation"))
            .collect(),
    )
}

pub(super) fn rows_are_sorted(rows: &[StoredRow], order: &ViewOrder) -> bool {
    rows.windows(2)
        .all(|pair| compare_rows(&pair[0], &pair[1], order) != Ordering::Greater)
}

/// Case-insensitive natural ordering: `file2` sorts before `file10`.
///
/// `Intl.Collator` with `{numeric: true, sensitivity: "base"}` also folds
/// accents; Rust has no built-in collator here, so this covers the parts that
/// matter for file names (case, digits) and leaves diacritics compared by code
/// point.
///
/// This runs inside `sort_by` on the GUI thread, so it never allocates: the
/// lowercase form is walked from the original strings (see [`Folded`]) and a
/// digit run is compared where it sits instead of being collected into a
/// `String`. Sorting 120,000 names is 4.3× faster than the allocating version,
/// which is what the model's completion re-sort needed (see
/// `docs/decisions/listing-shell-costs.md` §2).
pub(crate) fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut left = Folded::new(left);
    let mut right = Folded::new(right);

    loop {
        // Digits are ASCII, so the folded stream carries them unchanged; a run
        // on both sides is compared as two slices of the original strings.
        if left.on_digit() && right.on_digit() {
            let ordering = left.compare_digits(&mut right);
            if ordering != Ordering::Equal {
                return ordering;
            }
            continue;
        }

        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_char), Some(right_char)) => {
                let ordering = left_char.cmp(&right_char);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

/// How many characters one source character may expand to when folded.
///
/// Unicode's SpecialCasing has a single multi-character lowercase mapping
/// (U+0130 → `i` + U+0307), so two would do; three leaves room for a case
/// mapping added later, and the tests assert the bound over every `char`.
pub(super) const FOLDED_PENDING: usize = 3;

/// A `&str` walked one **lowercase** character at a time.
///
/// `char::to_lowercase` may yield more than one character; the extras wait in
/// `pending` until the next step asks for them, which keeps the stream equal to
/// `text.chars().flat_map(char::to_lowercase)` without building it. `at` is the
/// byte offset of the next character to fold, which is what a digit run needs in
/// order to compare in place.
pub(super) struct Folded<'a> {
    pub(super) text: &'a str,
    pub(super) at: usize,
    pub(super) pending: [char; FOLDED_PENDING],
    pub(super) pending_len: usize,
    pub(super) pending_at: usize,
}

impl<'a> Folded<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            pending: ['\0'; FOLDED_PENDING],
            pending_len: 0,
            pending_at: 0,
        }
    }

    /// The next character of the lowercase stream.
    pub(super) fn next(&mut self) -> Option<char> {
        if self.pending_at < self.pending_len {
            self.pending_at += 1;
            return Some(self.pending[self.pending_at - 1]);
        }

        let character = self.text[self.at..].chars().next()?;
        self.at += character.len_utf8();
        // Every ASCII character folds to exactly one character, and most names
        // are ASCII, so this is the path the sort spends its time in.
        if character.is_ascii() {
            return Some(character.to_ascii_lowercase());
        }

        let mut len = 0;
        for folded in character.to_lowercase() {
            if len < FOLDED_PENDING {
                self.pending[len] = folded;
            }
            len += 1;
        }
        debug_assert!(
            len <= FOLDED_PENDING,
            "U+{:04X} expands to {len} lowercase characters",
            character as u32
        );
        self.pending_len = len.min(FOLDED_PENDING);
        self.pending_at = if self.pending_len == 0 { 0 } else { 1 };
        Some(self.pending[0])
    }

    /// Whether the next character is an ASCII digit and no folded expansion is
    /// still waiting — the state in which a run can be compared in place.
    fn on_digit(&self) -> bool {
        self.pending_at == self.pending_len
            && self
                .text
                .as_bytes()
                .get(self.at)
                .is_some_and(u8::is_ascii_digit)
    }

    /// Compares this side's digit run against `other`'s and advances both past
    /// it: numeric value first (length after leading zeros, then the digits),
    /// then fewer leading zeros, the way the collator breaks `file1` vs `file01`.
    fn compare_digits(&mut self, other: &mut Self) -> Ordering {
        let (left_start, left_end) = digit_run(self.text, self.at);
        let (right_start, right_end) = digit_run(other.text, other.at);
        let left = &self.text[left_start..left_end];
        let right = &other.text[right_start..right_end];
        let ordering = left
            .len()
            .cmp(&right.len())
            .then_with(|| left.cmp(right))
            .then_with(|| (left_end - self.at).cmp(&(right_end - other.at)));
        self.at = left_end;
        other.at = right_end;
        ordering
    }
}

/// The bounds of the digit run at `at`, with leading zeros excluded from the
/// start. `0` is a digit too, so a run of zeros comes back empty — its length
/// still matters for the tie-break in [`Folded::compare_digits`].
pub(super) fn digit_run(text: &str, at: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut end = at;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let mut start = at;
    while start < end && bytes[start] == b'0' {
        start += 1;
    }
    (start, end)
}

/// Listings below this size are re-sorted in place. The snapshot clone, the
/// worker and the queued reply cost more than the sort itself at that size, and
/// the reset that follows would be the whole stall anyway.
pub(super) const WORKER_SORT_MIN_ROWS: usize = 2_048;
