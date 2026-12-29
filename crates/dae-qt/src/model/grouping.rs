//! Row grouping keys, date buckets, and section label assignment.

use dae_core::types::EntryKind;

use super::row::{StoredRow, category_of, category_rank};

/// What the listing is sectioned by. The label is computed per row (see
/// `assign_groups`), so the comparator stays a pure function of precomputed
/// values and the worker sort needs no tag or timestamp lookups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GroupKey {
    #[default]
    None,
    Name,
    Modified,
    Created,
    Size,
    Type,
    Tag,
}

impl GroupKey {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "name" => Self::Name,
            "modified" => Self::Modified,
            "created" => Self::Created,
            "size" => Self::Size,
            "type" => Self::Type,
            "tag" => Self::Tag,
            _ => Self::None,
        }
    }
}

/// How precisely a date group names its bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GroupDate {
    Year,
    #[default]
    Month,
    Day,
}

impl GroupDate {
    pub(super) fn parse(value: &str) -> Self {
        match value {
            "year" => Self::Year,
            "day" => Self::Day,
            _ => Self::Month,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Grouping {
    pub(super) key: GroupKey,
    pub(super) date: GroupDate,
}

impl Grouping {
    pub(super) fn active(self) -> bool {
        self.key != GroupKey::None
    }
}

/// Filters a group by its id. The UI maps these ids to localized labels; the
/// model keeps them language-neutral so a section header is translated once,
/// not per row.
pub(super) const GROUP_TAG_LESS: i64 = i64::MAX;

/// Computes the section label and ordering rank for every row.
///
/// Runs once per grouping change (and once per streamed batch, so the rows
/// arriving under an active grouping already carry their header). The
/// comparator then reads two plain values, which is what lets the worker sort
/// stay allocation-free.
pub(super) fn assign_groups(rows: &mut [StoredRow], grouping: Grouping) {
    if !grouping.active() {
        for row in rows {
            row.group_label.clear();
            row.group_rank = 0;
        }
        return;
    }

    let definitions = if grouping.key == GroupKey::Tag {
        dae_core::fs::tags::definitions()
    } else {
        Vec::new()
    };

    for row in rows {
        let (rank, label) = group_of(row, grouping, &definitions);
        row.group_rank = rank;
        row.group_label = label;
    }
}

pub(super) fn group_of(
    row: &StoredRow,
    grouping: Grouping,
    definitions: &[dae_core::fs::tags::TagDefinition],
) -> (i64, String) {
    match grouping.key {
        GroupKey::None => (0, String::new()),
        GroupKey::Name => {
            let label = row
                .name
                .chars()
                .next()
                .map(|character| {
                    let mut folded = character.to_uppercase();
                    folded.next().unwrap_or('#').to_string()
                })
                // Digits get the `#` bucket: a numeric first character is
                // not a letter group, which is what file managers have always
                // done.
                .filter(|label| label.chars().next().is_some_and(char::is_alphabetic))
                .unwrap_or_else(|| "#".to_owned());
            (0, label)
        }
        GroupKey::Modified => date_group(row.modified_at, grouping.date),
        // A fallback value is still the best bucket the file system has; the
        // header names the grouping, and the created column carries the
        // fallback note.
        GroupKey::Created => date_group(row.created_at, grouping.date),
        GroupKey::Size => {
            if row.kind == EntryKind::Directory {
                return (3, "—".to_owned());
            }
            const MIB: u64 = 1024 * 1024;
            let size = row.size.unwrap_or(0);
            if size < MIB {
                (0, "< 1 MB".to_owned())
            } else if size < 100 * MIB {
                (1, "1–100 MB".to_owned())
            } else {
                (2, "> 100 MB".to_owned())
            }
        }
        GroupKey::Type => {
            let category = category_of(row.kind, &row.name);
            (i64::from(category_rank(category)), category.to_owned())
        }
        GroupKey::Tag => {
            if row.tags.is_empty() {
                return (GROUP_TAG_LESS, String::new());
            }
            let mut ordered: Vec<(usize, &str)> = row
                .tags
                .ids()
                .iter()
                .filter_map(|id| {
                    definitions
                        .iter()
                        .position(|definition| definition.id == *id)
                        .map(|position| (position, definitions[position].name.as_str()))
                })
                .collect();
            ordered.sort_unstable_by_key(|(position, _)| *position);
            let label = ordered
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
                .join(", ");
            let rank = row
                .tags
                .ids()
                .iter()
                .filter_map(|id| {
                    definitions
                        .iter()
                        .position(|definition| definition.id == *id)
                })
                .min()
                .map(|position| position as i64)
                .unwrap_or(GROUP_TAG_LESS - 1);
            (rank, label)
        }
    }
}

/// A date bucket's rank and label. The rank is `YYYYMMDD`-shaped so
/// lexicographic and numeric order agree; a missing timestamp sorts last.
pub(super) fn date_group(timestamp: Option<u64>, granularity: GroupDate) -> (i64, String) {
    use chrono::TimeZone;
    let Some(timestamp) = timestamp else {
        return (GROUP_TAG_LESS, "—".to_owned());
    };
    let Some(moment) = chrono::Local
        .timestamp_millis_opt(timestamp as i64)
        .single()
    else {
        return (GROUP_TAG_LESS, "—".to_owned());
    };
    use chrono::Datelike;
    let year = moment.year();
    let month = moment.month();
    let day = moment.day();
    match granularity {
        GroupDate::Year => (i64::from(year) * 10_000, format!("{year}")),
        GroupDate::Month => (
            i64::from(year) * 10_000 + i64::from(month) * 100,
            format!("{year}-{month:02}"),
        ),
        GroupDate::Day => (
            i64::from(year) * 10_000 + i64::from(month) * 100 + i64::from(day),
            format!("{year}-{month:02}-{day:02}"),
        ),
    }
}
