use super::*;
use std::cmp::Ordering;
use dae_core::fs::entry_codec::{ListingRow, RowMetadata};
use dae_core::types::DirectoryEntry;
use qtbridge::{QObjectHolder, QmlObject};

fn entry(path: &str) -> DirectoryEntry {
    DirectoryEntry {
        name: path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
        path: path.to_owned(),
        kind: EntryKind::File,
        modified_at: Some(1_000),
        created_at: Some(900),
        created_fallback: false,
        size: Some(2_048),
        hidden: true,
        read_only: true,
        broken_link: None,
        attributes: 0,
    }
}

fn pending_listing(name: &str, metadata_token: u32) -> ListingRow {
    ListingRow {
        name: name.to_owned(),
        path: None,
        kind: EntryKind::File,
        modified_at: None,
        created_at: None,
        created_fallback: false,
        size: None,
        hidden: false,
        read_only: false,
        executable: false,
        broken_link: None,
        attributes: 0,
        metadata_loaded: false,
        metadata_token,
    }
}

#[test]
fn lazy_metadata_is_opt_in_via_exactly_one() {
    assert!(!lazy_metadata_flag(None));
    assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new(""))));
    assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new("0"))));
    assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new("true"))));
    assert!(lazy_metadata_flag(Some(std::ffi::OsStr::new("1"))));
}

#[test]
fn lazy_metadata_gate_is_opt_in_and_default_view_only() {
    let model = DirectoryListModel::default_with_attached_qobject();
    let state = model.borrow();
    assert!(!state.lazy_metadata_eligible(false, false, false, false));
    assert_eq!(
        state.lazy_metadata_eligible(true, false, false, false),
        cfg!(target_os = "linux")
    );
    assert!(!state.lazy_metadata_eligible(true, true, false, false));
    assert!(!state.lazy_metadata_eligible(true, false, true, false));
    assert!(!state.lazy_metadata_eligible(true, false, false, true));
}

#[test]
fn lazy_metadata_updates_fill_pending_rows_and_ignore_loaded_ones() {
    let mut rows = vec![
        StoredRow::from_listing(pending_listing("a.txt", 7)),
        StoredRow::from_listing(pending_listing("b.txt", 8)),
    ];
    assert!(rows.iter().all(|row| !row.metadata_loaded));
    let mut index = metadata_index_for_rows(&rows);
    assert_eq!(index.len(), 2);

    let update = RowMetadata {
        metadata_token: 7,
        modified_at: Some(1_234),
        created_at: Some(1_000),
        created_fallback: true,
        size: Some(4_096),
        read_only: true,
        executable: true,
        broken_link: None,
    };
    assert_eq!(
        apply_metadata_to_rows(&mut rows, &mut index, vec![update]),
        vec![0]
    );
    assert!(rows[0].metadata_loaded);
    assert_eq!(rows[0].size, Some(4_096));
    assert_eq!(rows[0].modified_at, Some(1_234));
    assert!(rows[0].created_fallback);
    assert!(rows[0].read_only);
    assert!(rows[0].executable);
    assert!(!rows[1].metadata_loaded, "b.txt is still waiting for its stat");

    // The watcher replaced a row while the lazy fill was in flight; the
    // delayed stat must not overwrite the newer metadata. Its token is no
    // longer in the pending index.
    let stale = RowMetadata {
        metadata_token: 7,
        size: Some(1),
        ..update
    };
    assert!(apply_metadata_to_rows(&mut rows, &mut index, vec![stale]).is_empty());
    assert_eq!(rows[0].size, Some(4_096));
}

#[test]
fn plan_viewport_metadata_prioritizes_visible_then_buffer_and_dedups_in_flight() {
    let mut rows: Vec<StoredRow> = (0..10u32)
        .map(|token| StoredRow::from_listing(pending_listing(&format!("f-{token}"), token)))
        .collect();
    rows[4].metadata_loaded = true;
    let mut in_flight = HashSet::new();
    in_flight.insert(5);
    in_flight.insert(7);

    let (visible, buffer) = plan_viewport_metadata(&rows, 3, 5, 2, &in_flight);
    assert_eq!(visible, vec![(3, "f-3".to_owned())]);
    // Outward from [3..=5] with buffer 2: distance 1 => 6, 2; distance 2 => 7 (in flight), 1.
    assert_eq!(
        buffer,
        vec![
            (6, "f-6".to_owned()),
            (2, "f-2".to_owned()),
            (1, "f-1".to_owned()),
        ]
    );
}

#[test]
fn non_metadata_sort_does_not_reload_while_metadata_is_pending() {
    let model = DirectoryListModel::default_with_attached_qobject();
    let mut state = model.borrow_mut();
    state.metadata_pending = true;
    state.order = ViewOrder {
        key: SortKey::Name,
        order: SortOrder::Asc,
        folders: FolderOrder::FoldersFirst,
        grouping: Grouping::default(),
    };
    let rows = vec![
        StoredRow::from_listing(pending_listing("a.txt", 1)),
        StoredRow::from_listing(pending_listing("b.txt", 2)),
    ];
    let order = state.order;
    state.test_install_rows(rows, order);
    state.apply_order(ViewOrder {
        key: SortKey::Name,
        order: SortOrder::Desc,
        folders: FolderOrder::FoldersFirst,
        grouping: Grouping::default(),
    });
    assert!(state.metadata_pending, "name reverse sort keeps lazy mode");
    assert_eq!(state.test_row_names(), vec!["b.txt", "a.txt"]);
}

#[test]
fn request_visible_metadata_keeps_pending_until_finished() {
    let model = DirectoryListModel::default_with_attached_qobject();
    let mut state = model.borrow_mut();
    state.metadata_pending = true;
    state.finished = false;
    state.unloaded_metadata_count = 0;
    let eager_row = StoredRow::from_entry(&entry("/tmp/head.txt"), "/tmp/");
    state.test_install_rows(vec![eager_row], ViewOrder::default());

    state.request_visible_metadata_impl(0, 10);
    assert!(
        state.metadata_pending,
        "head batch has unloaded_metadata_count == 0 while lazy remainder is still streaming"
    );

    state.finished = true;
    state.request_visible_metadata_impl(0, 10);
    assert_eq!(
        state.metadata_pending,
        !cfg!(target_os = "linux"),
        "once finished with 0 unloaded rows on Linux, metadata_pending clears"
    );
}

#[test]
fn remote_rows_thumbnail_only_the_formats_qt_decodes() {
    let row = StoredRow::from_entry(&entry("smb://nas/share/logo.png"), "smb://nas/share/");
    // A remote image is worth the wire: the fetch and the decode both
    // happen in process.
    assert!(thumbnail_url(true, "smb://nas/share/logo.png", "logo.png", &row).contains(
        "image://thumbnail/smb%3A//nas/share/logo.png"
    ));
    // A remote PDF stays a type glyph: megabytes no producer can read.
    let row = StoredRow::from_entry(&entry("smb://nas/share/report.pdf"), "smb://nas/share/");
    assert_eq!(
        thumbnail_url(true, "smb://nas/share/report.pdf", "report.pdf", &row),
        ""
    );
    // Local rows keep the desktop-produced types.
    let row = StoredRow::from_entry(&entry("K:/dae/report.pdf"), "K:/dae/");
    assert!(thumbnail_url(false, "K:/dae/report.pdf", "report.pdf", &row).contains(
        "image://thumbnail/K%3A/dae/report.pdf"
    ));
}

#[test]
fn the_summary_counts_each_kind_once_and_finds_the_newest_stamp() {
    let mut folder = StoredRow::from_entry(&entry("K:/dae/src"), "K:/dae/");
    folder.kind = EntryKind::Directory;
    let mut image = StoredRow::from_entry(&entry("K:/dae/logo.png"), "K:/dae/");
    image.modified_at = Some(5_000);
    let mut document = StoredRow::from_entry(&entry("K:/dae/readme.md"), "K:/dae/");
    document.modified_at = None;
    let mut link = StoredRow::from_entry(&entry("K:/dae/link"), "K:/dae/");
    link.kind = EntryKind::Symlink;
    link.modified_at = Some(9_000);

    folder.group_label = "A".to_owned();
    image.group_label = "A".to_owned();
    document.group_label = "B".to_owned();
    link.group_label = "B".to_owned();

    let summary = summarize(&[folder, image, document, link]);
    assert_eq!(summary.folders, 1);
    assert_eq!(summary.files, 2);
    assert_eq!(summary.images, 1);
    assert_eq!(summary.groups.get("A"), Some(&2));
    assert_eq!(summary.groups.get("B"), Some(&2));
    assert_eq!(
        groups_json(&summary.groups),
        "[{\"label\":\"A\",\"count\":2},{\"label\":\"B\",\"count\":2}]"
    );
    // A symlink is neither kind, but its stamp is still a change in this
    // directory, so the heading's "updated" date follows it.
    assert_eq!(summary.newest, 9_000);
    assert_eq!(summarize(&[]), RowSummary::default());
}

#[test]
fn rows_under_the_base_keep_only_the_name() {
    let row = StoredRow::from_entry(&entry("K:/dae/\u{6587}\u{4ef6}.txt"), "K:/dae/");
    assert!(row.path.is_none());
    assert_eq!(row.full_path("K:/dae/"), "K:/dae/\u{6587}\u{4ef6}.txt");
}

#[test]
fn rows_outside_the_base_keep_their_spelling() {
    let row = StoredRow::from_entry(&entry("K:/elsewhere/file.txt"), "K:/dae/");
    assert_eq!(row.path.as_deref(), Some("K:/elsewhere/file.txt"));
}

#[test]
fn git_badges_map_core_kinds_and_ignore_file_name_case() {
    let mut entries = HashMap::new();
    entries.insert("Readme.md".to_owned(), GitEntryStatusKind::Modified);
    entries.insert("logo.svg".to_owned(), GitEntryStatusKind::Added);
    let folded: HashMap<String, GitEntryStatusKind> = entries
        .iter()
        .map(|(name, kind)| (name.to_ascii_lowercase(), *kind))
        .collect();
    assert_eq!(git_badge(&entries, &folded, false, "Readme.md"), "modified");
    assert_eq!(git_badge(&entries, &folded, false, "readme.md"), "modified");
    assert_eq!(git_badge(&entries, &folded, false, "logo.svg"), "added");
    assert_eq!(git_badge(&entries, &folded, false, "clean.txt"), "");
    assert_eq!(git_badge(&entries, &folded, true, "clean.txt"), "untracked");
}

fn rows(names: &[&str]) -> Vec<StoredRow> {
    names
        .iter()
        .map(|name| StoredRow::from_entry(&entry(&format!("K:/dae/{name}")), "K:/dae/"))
        .collect()
}

#[test]
fn an_unchanged_listing_edits_nothing() {
    let old = rows(&["a.txt", "b.txt"]);
    assert_eq!(row_edit(&old, &old.clone()), (2, 0, 0));
}

#[test]
fn a_new_entry_is_one_insert_at_its_sorted_position() {
    let old = rows(&["a.txt", "b.txt"]);
    let new = rows(&["a.txt", "b.txt", "c.txt"]);
    assert_eq!(row_edit(&old, &new), (2, 0, 1));

    let middle = rows(&["a.txt", "ab.txt", "b.txt"]);
    assert_eq!(row_edit(&old, &middle), (1, 0, 1));
}

#[test]
fn a_deleted_entry_is_one_remove() {
    let old = rows(&["a.txt", "b.txt", "c.txt"]);
    let new = rows(&["a.txt", "c.txt"]);
    assert_eq!(row_edit(&old, &new), (1, 1, 0));
}

#[test]
fn a_changed_entry_is_one_replace() {
    let old = rows(&["a.txt", "b.txt"]);
    let mut new = old.clone();
    new[1].size = Some(4_096);
    assert_eq!(row_edit(&old, &new), (1, 1, 1));
}

#[test]
fn a_tail_shared_with_a_shorter_list_does_not_overlap_the_prefix() {
    let old = rows(&["a.txt", "b.txt"]);
    let new = rows(&["a.txt"]);
    assert_eq!(row_edit(&old, &new), (1, 1, 0));
}

fn stored(name: &str, kind: EntryKind, size: u64, modified: u64, hidden: bool) -> StoredRow {
    StoredRow {
        name: name.to_owned(),
        path: None,
        kind,
        size: (kind == EntryKind::File).then_some(size),
        modified_at: Some(modified),
        created_at: Some(modified.saturating_sub(1)),
        created_fallback: false,
        metadata_loaded: true,
        metadata_token: 0,
        hidden,
        read_only: false,
        executable: false,
        broken_link: false,
        attributes: 0,
        selected: false,
        group_label: String::new(),
        group_rank: 0,
        tags: TagAssignment::default(),
        tree_depth: 0,
        tree_parent_path: String::new(),
        tree_expanded: false,
        tree_loading: false,
    }
}

fn row_tag_ids(row: &StoredRow) -> Vec<&str> {
    row.tags.ids().iter().map(String::as_str).collect()
}

fn names(rows: &[StoredRow]) -> Vec<&str> {
    rows.iter().map(|row| row.name.as_str()).collect()
}

#[test]
fn re_sort_remaps_persistent_indexes_without_a_reset() {
    use qtbridge::QmlObject as _;

    let model = DirectoryListModel::default_with_attached_qobject();
    {
        let mut state = model.borrow_mut();
        state.test_install_rows(
            vec![
                stored("b.txt", EntryKind::File, 1, 1, false),
                stored("a.txt", EntryKind::File, 1, 1, false),
                stored("c.txt", EntryKind::File, 1, 1, false),
            ],
            ViewOrder::default(),
        );
    }
    let pointer = {
        let state = model.borrow();
        state.get_qobject_ptr() as usize
    };
    assert_ne!(pointer, 0, "the test model needs its Qt proxy attached");
    crate::model_layout::capture_persistent(pointer, 0);
    {
        let mut state = model.borrow_mut();
        state.test_resort_rows();
        assert_eq!(state.test_row_names(), ["a.txt", "b.txt", "c.txt"]);
    }
    assert_eq!(
        crate::model_layout::persistent_row(),
        1,
        "the persistent index for b.txt must follow its row through the layout change"
    );
}

#[test]
fn sort_tree_keeps_expanded_children_under_their_parent() {
    let mut parent_a = stored("alpha", EntryKind::Directory, 0, 10, false);
    parent_a.tree_expanded = true;
    let mut child_b = stored("b.txt", EntryKind::File, 200, 10, false);
    child_b.tree_depth = 1;
    child_b.tree_parent_path = "K:/root/alpha".to_owned();
    child_b.path = Some("K:/root/alpha/b.txt".to_owned());
    let mut child_a = stored("a.txt", EntryKind::File, 50, 10, false);
    child_a.tree_depth = 1;
    child_a.tree_parent_path = "K:/root/alpha".to_owned();
    child_a.path = Some("K:/root/alpha/a.txt".to_owned());
    let root_z = stored("zeta.txt", EntryKind::File, 500, 10, false);

    let order = ViewOrder::default();
    let sorted = sort_tree_preserving_hierarchy(
        vec![root_z, child_b, parent_a, child_a],
        &order,
        "K:/root/",
    );
    assert_eq!(names(&sorted), vec!["alpha", "a.txt", "b.txt", "zeta.txt"]);
}

#[test]
fn a_selection_summary_counts_files_and_skips_folders() {
    let rows = vec![
        stored("a.bin", EntryKind::File, 100, 1, false),
        stored("b.bin", EntryKind::File, 250, 2, false),
        stored("folder", EntryKind::Directory, 0, 3, false),
    ];
    assert_eq!(
        selected_size_text(&rows, &[0, 1, 2]),
        crate::format::size(350)
    );
    assert_eq!(selected_size_text(&rows, &[2]), "");
    assert_eq!(selected_size_text(&rows, &[]), "");
}

#[test]
fn natural_order_puts_file2_before_file10_and_ignores_case() {
    let mut values = ["file10", "File2", "file1", "folder"];
    values.sort_by(|left, right| natural_cmp(left, right));
    assert_eq!(values, ["file1", "File2", "file10", "folder"]);
    assert_eq!(natural_cmp("File", "file"), Ordering::Equal);
    assert_eq!(natural_cmp("file01", "file1"), Ordering::Greater);
}

/// The comparator as it was before it was made allocation-free. Kept as the
/// oracle: the fast one has to answer every pair the same way, including the
/// leading-zero tie-break, the digit-run tie-break and the folding of
/// characters whose lowercase is more than one character.
fn natural_cmp_allocating(left: &str, right: &str) -> Ordering {
    let mut left_chars = left.chars().flat_map(char::to_lowercase).peekable();
    let mut right_chars = right.chars().flat_map(char::to_lowercase).peekable();

    loop {
        match (left_chars.next(), right_chars.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_char), Some(right_char)) => {
                if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
                    let left_run = allocating_digit_run(left_char, &mut left_chars);
                    let right_run = allocating_digit_run(right_char, &mut right_chars);
                    let left_trimmed = left_run.trim_start_matches('0');
                    let right_trimmed = right_run.trim_start_matches('0');
                    let numbers = left_trimmed
                        .len()
                        .cmp(&right_trimmed.len())
                        .then_with(|| left_trimmed.cmp(right_trimmed));
                    if numbers != Ordering::Equal {
                        return numbers;
                    }
                    let zeros = left_run.len().cmp(&right_run.len());
                    if zeros != Ordering::Equal {
                        return zeros;
                    }
                } else {
                    let ordering = left_char.cmp(&right_char);
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
            }
        }
    }
}

fn allocating_digit_run<I: Iterator<Item = char>>(
    first: char,
    chars: &mut std::iter::Peekable<I>,
) -> String {
    let mut run = String::new();
    run.push(first);
    while let Some(&next) = chars.peek() {
        if next.is_ascii_digit() {
            run.push(next);
            chars.next();
        } else {
            break;
        }
    }
    run
}

/// Names whose ordering the two comparators must agree on: separators, case,
/// digit runs with and without leading zeros, and characters whose lowercase
/// is not the same character (CJK keeps its code point, `İ` expands to two).
fn oracle_names() -> Vec<&'static str> {
    let mut names = vec![
        "", " ", ".", "..", "...", "a", "A", "a b", "a-b", "a_b", "1", "01", "001", "0", "00",
        "9", "10", "010",
    ];
    names.extend([
        "file1", "file01", "file001", "file2", "file10", "File2", "FILE10",
    ]);
    names.extend(["file1.txt", "file01.txt", "file10.txt", "file2.txt"]);
    names.extend([
        "IMG_1.png",
        "IMG_01.png",
        "IMG_0001.png",
        "img_1.PNG",
        "IMG_2.png",
    ]);
    names.extend([
        "IMG_10.png",
        "a1b2c3",
        "a01b2c03",
        "a1b20c3",
        "x0y",
        "x00y",
        "x000y",
    ]);
    names.extend(["文档1.txt", "文档01.txt", "文档2.txt", "文档10.txt", "文档"]);
    names.extend(["éclair", "Éclair", "ÉCLAIR", "eclair"]);
    names.extend(["İstanbul", "istanbul", "Istanbul", "İ", "i"]);
    names.extend(["ẞ", "ß", "SS", "ss"]);
    names.extend(["🎉", "🎉1", "1🎉", "🎉01"]);
    names
}

#[test]
fn the_folded_cursor_holds_every_lowercase_expansion() {
    let mut widest = 0;
    for code in 0..=0x10FFFFu32 {
        let Some(character) = char::from_u32(code) else {
            continue;
        };
        widest = widest.max(character.to_lowercase().count());
    }
    assert!(
        widest <= FOLDED_PENDING,
        "a lowercase expansion needs {widest} chars, FOLDED_PENDING is {FOLDED_PENDING}"
    );
}

#[test]
fn natural_order_agrees_with_the_allocating_comparator() {
    let names = oracle_names();
    for left in &names {
        for right in &names {
            assert_eq!(
                natural_cmp(left, right),
                natural_cmp_allocating(left, right),
                "comparator disagreed on {left:?} vs {right:?}"
            );
        }
    }

    // The same corpus, sorted both ways: a stable sort over agreeing
    // comparators must produce the same sequence.
    let mut fast = names.clone();
    fast.sort_by(|left, right| natural_cmp(left, right));
    let mut slow = names.clone();
    slow.sort_by(|left, right| natural_cmp_allocating(left, right));
    assert_eq!(fast, slow);
}

/// Names drawn from an alphabet that mixes digits, separators, CJK,
/// accented, multi-character-folding and supplementary-plane characters,
/// so the generated sort exercises the digit cursor and the fold buffer.
fn generated_names(count: usize) -> Vec<String> {
    let alphabet: Vec<char> = "abAB01_ -.文档Ääéßİẞ🎉".chars().collect();
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % 7 + 1) as usize;
            let mut name = String::new();
            for _ in 0..len {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                name.push(alphabet[(state >> 33) as usize % alphabet.len()]);
            }
            name
        })
        .collect()
}

#[test]
fn natural_order_agrees_with_the_allocating_comparator_on_generated_names() {
    let names = generated_names(4_000);
    for left in &names[..200] {
        for right in &names[..200] {
            assert_eq!(
                natural_cmp(left, right),
                natural_cmp_allocating(left, right),
                "comparator disagreed on {left:?} vs {right:?}"
            );
        }
    }

    let mut fast = names.clone();
    fast.sort_by(|left, right| natural_cmp(left, right));
    let mut slow = names.clone();
    slow.sort_by(|left, right| natural_cmp_allocating(left, right));
    assert_eq!(fast, slow);
}

#[test]
fn the_completion_permutation_matches_the_stable_sort() {
    let mut names = generated_names(2_000);
    // Case-only ties are where a stable sort and an index permutation can
    // disagree; the tie breaker has to keep arrival order.
    names.extend([
        "README".to_owned(),
        "readme".to_owned(),
        "ReadMe".to_owned(),
    ]);
    let entries: Vec<StoredRow> = names
        .iter()
        .map(|name| StoredRow::from_entry(&entry(&format!("K:/dae/{name}")), "K:/dae/"))
        .collect();
    let order = ViewOrder::default();

    let mut sorted = entries.clone();
    sort_rows(&mut sorted, &order);

    let snapshot = sort_snapshot(&entries);
    let perm = sort_permutation(&snapshot, &order);
    assert!(is_permutation(&perm, entries.len()));
    let applied = apply_permutation(entries, &perm).expect("a permutation");

    assert_eq!(
        applied
            .iter()
            .map(|row| row.name.clone())
            .collect::<Vec<_>>(),
        sorted
            .iter()
            .map(|row| row.name.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_permutation_that_does_not_cover_every_row_is_rejected() {
    let rows = rows(&["a", "b", "c"]);
    assert!(apply_permutation(rows.clone(), &[0, 1]).is_none());
    assert!(apply_permutation(rows.clone(), &[0, 0, 2]).is_none());
    assert!(apply_permutation(rows, &[0, 1, 3]).is_none());
}

#[test]
fn a_superseded_sort_reply_is_dropped() {
    let order = ViewOrder::default();
    let ticket = SortTicket {
        generation: 7,
        rows: 3,
        order,
        request: 4,
    };
    let perm = [2, 0, 1];
    assert!(worker_sort_is_current(false, 7, 3, order, 4, ticket, &perm));
    // A newer click bumps the request while generation and rows stay put.
    assert!(!worker_sort_is_current(
        false, 7, 3, order, 5, ticket, &perm
    ));
    assert!(!worker_sort_is_current(
        false, 8, 3, order, 4, ticket, &perm
    ));
    assert!(!worker_sort_is_current(
        false, 7, 2, order, 4, ticket, &perm
    ));
    let another = ViewOrder {
        key: SortKey::Size,
        ..order
    };
    assert!(!worker_sort_is_current(
        false, 7, 3, another, 4, ticket, &perm
    ));
    assert!(!worker_sort_is_current(true, 7, 3, order, 4, ticket, &perm));
    assert!(!worker_sort_is_current(
        false,
        7,
        3,
        order,
        4,
        ticket,
        &[0, 0, 2]
    ));
}

/// Where the model's completion re-sort spends its time, on a corpus shaped
/// like a large folder's names. Ignored by default; run it with
/// `--release` so the numbers are comparable to
/// `docs/decisions/listing-shell-costs.md` §2.2:
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture reports_where_the_completion_sort_spends_its_time
/// ```
#[test]
#[ignore = "prints the completion sort's cost; run with --release --ignored --nocapture"]
fn reports_where_the_completion_sort_spends_its_time() {
    for count in [35_803usize, 120_000] {
        let names: Vec<String> = (0..count)
            .map(|index| format!("IMG_{}{}.png", index % 997, index))
            .collect();
        let mut folding = 0.0;
        let mut allocating = 0.0;
        for _ in 0..5 {
            let mut fast = names.clone();
            let start = std::time::Instant::now();
            fast.sort_by(|left, right| natural_cmp(left, right));
            folding += start.elapsed().as_secs_f64() * 1000.0;

            let mut slow = names.clone();
            let start = std::time::Instant::now();
            slow.sort_by(|left, right| natural_cmp_allocating(left, right));
            allocating += start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(fast, slow, "the two orders must agree");
        }
        println!(
            "{count:>7} names: allocating {:>7.1} ms, folded {:>7.1} ms",
            allocating / 5.0,
            folding / 5.0
        );
    }
}

/// Where the in-memory name filter spends its time over a large listing.
/// Ignored by default; the documented 120,000-row listing is the "huge"
/// fixture shape (ASCII `Bundle-…` names, no `asset-` hits). Run with:
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
///   reports_the_cost_of_filtering_rows_by_name
/// ```
#[test]
#[ignore = "prints the name filter cost; run with --release --ignored --nocapture"]
fn reports_the_cost_of_filtering_rows_by_name() {
    let count = 120_000usize;
    let raw: Vec<StoredRow> = (0..count)
        .map(|index| {
            stored(
                &format!("Bundle-{index:05}.txt"),
                EntryKind::File,
                1024,
                1_794_000_000_000,
                false,
            )
        })
        .collect();
    let order = ViewOrder::default();
    let decorate = FilterDecorate::default();
    for needle in ["asset-", "bundle-", "bd"] {
        let filter = RowFilter {
            name: Some(needle.to_owned()),
            ..RowFilter::default()
        };
        let mut times = Vec::with_capacity(5);
        let mut kept = 0usize;
        for _ in 0..5 {
            let started = std::time::Instant::now();
            kept = filter_rows_for_listing(&raw, &filter, order, &decorate, true).len();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|left, right| left.total_cmp(right));
        println!(
            "name filter {needle:?}: {kept} kept, median {:.2} ms, max {:.2} ms",
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
}

/// Prints what one screen of delegate creation pays the model's role
/// formatting, and what a full 120k-row model would pay if the same work
/// were done eagerly. Run with:
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
///   reports_the_cost_of_role_formatting
/// ```
#[test]
#[ignore = "prints the role formatting cost; run with --release --ignored --nocapture"]
fn reports_the_cost_of_role_formatting() {
    let count = 120_000usize;
    let rows: Vec<StoredRow> = (0..count)
        .map(|index| {
            let mut row = StoredRow::from_entry(
                &entry(&format!("IMG_{}{}.png", index % 997, index)),
                "K:/bench/",
            );
            row.size = Some(index as u64);
            row.modified_at = Some(1_794_000_000_000);
            row
        })
        .collect();
    let base = "K:/bench/";

    let start = std::time::Instant::now();
    let mut sink = 0usize;
    for row in &rows {
        // The five allocating roles a details-view delegate reads.
        std::hint::black_box(crate::format::size(row.size.unwrap_or(0)));
        std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
        std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
        let path = row.full_path(base);
        let version = icon_version(row);
        std::hint::black_box(crate::icons::source_for(
            &path,
            row.kind == EntryKind::Directory,
            &version,
        ));
        sink += path.len();
    }
    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "{count} rows x 5 allocating roles: {elapsed:.1} ms total ({:.3} us/row); sink {sink}",
        elapsed / count as f64
    );

    // One screen: what a delegate build actually costs the model side.
    let start = std::time::Instant::now();
    for row in rows.iter().take(165) {
        for _ in 0..13 {
            std::hint::black_box(crate::format::size(row.size.unwrap_or(0)));
            std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
            std::hint::black_box(row.full_path(base));
        }
    }
    println!(
        "165-row screen, 13 reads each: {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
}

#[test]
fn a_path_lookup_compares_borrowed_spellings() {
    let under_base = rows(&["a.txt", "b.txt"]);
    assert_eq!(
        row_for_path(&under_base, "K:/dae/", "K:/dae/b.txt"),
        Some(1)
    );
    assert_eq!(
        row_for_path(&under_base, "K:/dae/", "K:/dae/a.txt"),
        Some(0)
    );
    assert_eq!(row_for_path(&under_base, "K:/dae/", "K:/dae/c.txt"), None);
    assert_eq!(row_for_path(&under_base, "K:/dae/", "K:/dae/b.txt "), None);

    let outside = vec![StoredRow::from_entry(
        &entry("K:/elsewhere/file.txt"),
        "K:/dae/",
    )];
    assert_eq!(
        row_for_path(&outside, "K:/dae/", "K:/elsewhere/file.txt"),
        Some(0)
    );
    assert_eq!(row_for_path(&outside, "K:/dae/", "K:/dae/file.txt"), None);
}

#[test]
fn a_patch_replaces_a_changed_row_and_inserts_a_new_one() {
    let base = "K:/dae/";
    let rows = rows(&["a.txt", "b.txt", "c.txt"]);
    let mut changed = entry("K:/dae/b.txt");
    changed.size = Some(4_096);
    let names = [
        "a.txt".to_owned(),
        "b.txt".to_owned(),
        "gone.txt".to_owned(),
        "d.txt".to_owned(),
    ];
    let entries = [
        Some(entry("K:/dae/a.txt")),
        Some(changed),
        None,
        Some(entry("K:/dae/d.txt")),
    ];

    let patch = plan_patch(&rows, base, &names, &entries).expect("the patch applies in place");
    assert!(patch.removals.is_empty(), "an unknown name is not a row");
    assert_eq!(patch.replacements.len(), 1);
    assert_eq!(patch.replacements[0].0, 1);
    assert_eq!(patch.replacements[0].1.size, Some(4_096));
    assert_eq!(patch.insertions.len(), 1);
    assert_eq!(patch.insertions[0].name, "d.txt");
}

#[test]
fn a_patch_removes_a_row_whose_child_is_gone() {
    let rows = rows(&["a.txt", "b.txt"]);
    let patch = plan_patch(&rows, "K:/dae/", &["b.txt".to_owned()], &[None])
        .expect("the patch applies in place");
    assert_eq!(patch.removals, vec![1]);
    assert!(patch.replacements.is_empty());
    assert!(patch.insertions.is_empty());
}

#[test]
fn applying_a_patch_to_the_raw_cache_keeps_name_order() {
    let base = "K:/dae/";
    let mut rows = rows(&["b.txt", "c.txt"]);
    let mut changed = entry("K:/dae/c.txt");
    changed.size = Some(4_096);
    let names = [
        "b.txt".to_owned(),
        "c.txt".to_owned(),
        "a.txt".to_owned(),
        "d.txt".to_owned(),
    ];
    let entries = [
        None,
        Some(changed),
        Some(entry("K:/dae/a.txt")),
        Some(entry("K:/dae/d.txt")),
    ];
    let patch = plan_patch(&rows, base, &names, &entries).expect("the patch applies in place");
    apply_patch_to_rows(&mut rows, patch, &ViewOrder::default());

    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, vec!["a.txt", "c.txt", "d.txt"]);
    let c = rows.iter().find(|row| row.name == "c.txt").unwrap();
    assert_eq!(c.size, Some(4_096));
}

/// Prices the watcher path while a filter is active: resolving one metadata
/// change, one removal and one new child against a 120k raw cache, applying
/// the patch in name order, then filtering the patched cache with the same
/// name predicate as the filter benchmark. Run with:
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
///   reports_the_cost_of_patching_the_filtered_cache
/// ```
#[test]
#[ignore = "prints the filtered cache patch cost; run with --release --ignored --nocapture"]
fn reports_the_cost_of_patching_the_filtered_cache() {
    let count = 120_000usize;
    let base = "K:/dae/";
    let raw: Vec<StoredRow> = (0..count)
        .map(|index| {
            stored(
                &format!("Bundle-{index:05}.txt"),
                EntryKind::File,
                1024,
                1_794_000_000_000,
                false,
            )
        })
        .collect();
    let names = [
        "Bundle-00001.txt".to_owned(),
        "Bundle-00002.txt".to_owned(),
        "Bundle-00017a.txt".to_owned(),
    ];
    let mut changed = entry("K:/dae/Bundle-00001.txt");
    changed.size = Some(4_096);
    let entries = [
        Some(changed),
        None,
        Some(entry("K:/dae/Bundle-00017a.txt")),
    ];
    let order = ViewOrder::default();
    let decorate = FilterDecorate::default();
    let filter = RowFilter {
        name: Some("asset-".to_owned()),
        ..RowFilter::default()
    };
    let mut plan_times = Vec::with_capacity(7);
    let mut apply_times = Vec::with_capacity(7);
    let mut filter_times = Vec::with_capacity(7);
    let mut kept = 0usize;
    for _ in 0..7 {
        let mut work = raw.clone();
        let started = std::time::Instant::now();
        let patch = plan_patch(&work, base, &names, &entries).expect("the patch applies");
        plan_times.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = std::time::Instant::now();
        apply_patch_to_rows(&mut work, patch, &order);
        apply_times.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = std::time::Instant::now();
        kept = filter_rows_for_listing(&work, &filter, order, &decorate, true).len();
        filter_times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let median = |times: &mut Vec<f64>| {
        times.sort_by(|left, right| left.total_cmp(right));
        times[times.len() / 2]
    };
    println!(
        "filtered cache patch (120k raw, {} kept): plan {:.3} ms, apply {:.3} ms, filter {:.3} ms",
        kept,
        median(&mut plan_times),
        median(&mut apply_times),
        median(&mut filter_times)
    );
}

#[test]
fn a_child_that_changed_kind_needs_a_read() {
    let rows = rows(&["a.txt"]);
    let mut directory = entry("K:/dae/a.txt");
    directory.kind = EntryKind::Directory;
    let names = ["a.txt".to_owned()];
    assert!(plan_patch(&rows, "K:/dae/", &names, &[Some(directory)]).is_none());
}

#[test]
fn a_spelling_that_differs_only_by_case_needs_a_read() {
    let rows = rows(&["readme.md"]);
    let names = ["README.md".to_owned()];
    let entries = [Some(entry("K:/dae/README.md"))];
    assert!(plan_patch(&rows, "K:/dae/", &names, &entries).is_none());
}

#[test]
fn a_patch_resolves_names_given_out_of_row_order() {
    let rows = rows(&["a.txt", "b.txt", "c.txt", "d.txt"]);
    let names = [
        "d.txt".to_owned(),
        "b.txt".to_owned(),
        "a.txt".to_owned(),
    ];
    let entries = [None, Some(entry("K:/dae/b.txt")), None];
    let patch = plan_patch(&rows, "K:/dae/", &names, &entries).expect("the patch applies");
    let mut removals = patch.removals.clone();
    removals.sort_unstable();
    assert_eq!(removals, vec![0, 3]);
    assert!(patch.replacements.is_empty(), "an unchanged row is not replaced");
    assert!(patch.insertions.is_empty());
}

#[test]
fn a_batch_with_new_children_checks_case_folded_names_once() {
    let rows = rows(&["a.txt", "readme.md"]);
    let names = [
        "new-1.txt".to_owned(),
        "README.md".to_owned(),
        "new-2.txt".to_owned(),
    ];
    let entries = [
        Some(entry("K:/dae/new-1.txt")),
        Some(entry("K:/dae/README.md")),
        Some(entry("K:/dae/new-2.txt")),
    ];
    assert!(
        plan_patch(&rows, "K:/dae/", &names, &entries).is_none(),
        "a spelling that differs only by case still needs a re-read"
    );

    let names = ["new-1.txt".to_owned(), "new-2.txt".to_owned()];
    let entries = [
        Some(entry("K:/dae/new-1.txt")),
        Some(entry("K:/dae/new-2.txt")),
    ];
    let patch = plan_patch(&rows, "K:/dae/", &names, &entries)
        .expect("genuinely new children patch in place");
    assert_eq!(patch.insertions.len(), 2);
}

#[test]
fn a_case_folded_duplicate_still_matches_non_ascii_names() {
    let rows = rows(&["i\u{307}.txt"]);
    let names = ["\u{130}.txt".to_owned()];
    let entries = [Some(entry("K:/dae/\u{130}.txt"))];
    assert!(
        plan_patch(&rows, "K:/dae/", &names, &entries).is_none(),
        "İ folds to i + U+0307 and must still be treated as the existing row"
    );
}

#[test]
fn a_full_tag_load_asks_once_per_spelling() {
    let mut rows = rows(&["a.txt", "b.txt"]);
    // Two rows that spell the same outside path ask for it once.
    rows.push(StoredRow::from_entry(&entry("K:/elsewhere/x.txt"), "K:/dae/"));
    rows.push(StoredRow::from_entry(&entry("K:/elsewhere/x.txt"), "K:/dae/"));
    assert_eq!(
        tag_load_paths(&rows, "K:/dae/"),
        vec![
            "K:/dae/a.txt".to_owned(),
            "K:/dae/b.txt".to_owned(),
            "K:/elsewhere/x.txt".to_owned(),
        ]
    );
}

#[test]
fn replacements_keep_their_index_past_the_removals_before_them() {
    let removals = [1usize, 4, 9];
    assert_eq!(index_after_removals(0, &removals), 0);
    assert_eq!(index_after_removals(2, &removals), 1);
    assert_eq!(index_after_removals(5, &removals), 3);
    assert_eq!(index_after_removals(10, &removals), 7);
}

#[test]
fn type_ahead_finds_the_first_prefix_from_the_cursor_and_wraps() {
    let rows = rows(&["apple.txt", "banana.txt", "berry.txt", "cherry.txt"]);
    assert_eq!(find_name_prefix(&rows, 0, "b"), Some(1));
    assert_eq!(find_name_prefix(&rows, 1, "b"), Some(1));
    assert_eq!(find_name_prefix(&rows, 2, "b"), Some(2));
    assert_eq!(
        find_name_prefix(&rows, 3, "b"),
        Some(1),
        "a start past the last match wraps once"
    );
    assert_eq!(find_name_prefix(&rows, 0, "be"), Some(2));
    assert_eq!(find_name_prefix(&rows, 0, "zzz"), None);
    assert_eq!(find_name_prefix(&[], 0, "a"), None);
}

#[test]
fn a_prefix_match_ignores_case_and_folds_like_the_comparator() {
    let rows = rows(&["İstanbul.txt", "École.txt"]);
    assert_eq!(find_name_prefix(&rows, 0, "i"), Some(0));
    assert_eq!(
        find_name_prefix(&rows, 0, "istan"),
        None,
        "the folded name is i + U+0307 + stan, exactly like JS toLowerCase"
    );
    assert_eq!(find_name_prefix(&rows, 0, "i\u{307}stan"), Some(0));
    assert_eq!(find_name_prefix(&rows, 0, "école"), Some(1));
    assert!(
        !folded_starts_with("École", "ECOLE"),
        "the caller folds the needle; an unfolded one must not match"
    );
}

#[test]
fn folders_lead_in_both_directions() {
    let mut rows = vec![
        stored("b.txt", EntryKind::File, 10, 1, false),
        stored("a", EntryKind::Directory, 0, 9, false),
        stored("c.txt", EntryKind::File, 20, 2, false),
    ];
    let ascending = ViewOrder::default();
    sort_rows(&mut rows, &ascending);
    assert_eq!(names(&rows), ["a", "b.txt", "c.txt"]);

    let descending = ViewOrder {
        order: SortOrder::Desc,
        ..ascending
    };
    sort_rows(&mut rows, &descending);
    assert_eq!(
        names(&rows),
        ["a", "c.txt", "b.txt"],
        "a folder stays ahead even when the key is reversed"
    );
}

#[test]
fn files_first_is_the_mirror_of_folders_first() {
    let mut rows = vec![
        stored("a", EntryKind::Directory, 0, 1, false),
        stored("b.txt", EntryKind::File, 1, 2, false),
    ];
    sort_rows(
        &mut rows,
        &ViewOrder {
            folders: FolderOrder::FilesFirst,
            ..ViewOrder::default()
        },
    );
    assert_eq!(names(&rows), ["b.txt", "a"]);

    sort_rows(
        &mut rows,
        &ViewOrder {
            folders: FolderOrder::Mixed,
            ..ViewOrder::default()
        },
    );
    assert_eq!(names(&rows), ["a", "b.txt"], "mixed keeps the name order");
}

#[test]
fn created_time_is_its_own_sort_key() {
    let mut rows = vec![
        stored("old.txt", EntryKind::File, 1, 1, false),
        stored("new.txt", EntryKind::File, 1, 1, false),
    ];
    // `stored` derives the birth time from the modification time, so give
    // the second row a newer one explicitly.
    rows[1].created_at = Some(9_000);
    sort_rows(
        &mut rows,
        &ViewOrder {
            key: SortKey::Created,
            order: SortOrder::Desc,
            ..ViewOrder::default()
        },
    );
    assert_eq!(names(&rows), ["new.txt", "old.txt"]);
}

#[test]
fn tag_sort_reads_the_precomputed_key_and_puts_untagged_last() {
    use dae_core::fs::tags::TagDefinition;
    let definitions = vec![TagDefinition {
        id: "work".into(),
        name: "Work".into(),
        color: "#111111".into(),
    }];
    let mut tagged = stored("b.txt", EntryKind::File, 1, 1, false);
    tagged.tags = TagAssignment::new(vec!["work".to_owned()], &definitions);
    let untagged = stored("a.txt", EntryKind::File, 1, 1, false);
    let mut rows = vec![untagged, tagged];

    sort_rows(
        &mut rows,
        &ViewOrder {
            key: SortKey::Tag,
            order: SortOrder::Desc,
            ..ViewOrder::default()
        },
    );
    assert_eq!(names(&rows), ["b.txt", "a.txt"]);

    sort_rows(
        &mut rows,
        &ViewOrder {
            key: SortKey::Tag,
            order: SortOrder::Asc,
            ..ViewOrder::default()
        },
    );
    assert_eq!(names(&rows), ["b.txt", "a.txt"], "untagged stays last");
}

#[test]
fn name_grouping_uses_the_first_letter_and_puts_non_letters_under_hash() {
    let mut rows = vec![
        stored("beta.txt", EntryKind::File, 1, 1, false),
        stored("alpha.txt", EntryKind::File, 1, 1, false),
        stored("1.txt", EntryKind::File, 1, 1, false),
    ];
    assign_groups(
        &mut rows,
        Grouping {
            key: GroupKey::Name,
            date: GroupDate::Month,
        },
    );
    assert_eq!(rows[0].group_label, "B");
    assert_eq!(rows[1].group_label, "A");
    assert_eq!(rows[2].group_label, "#");

    sort_rows(
        &mut rows,
        &ViewOrder {
            grouping: Grouping {
                key: GroupKey::Name,
                date: GroupDate::Month,
            },
            ..ViewOrder::default()
        },
    );
    assert_eq!(
        names(&rows),
        ["1.txt", "alpha.txt", "beta.txt"],
        "the hash bucket leads because it sorts before letters"
    );
}

#[test]
fn date_groups_rank_chronologically_whatever_the_label_locale() {
    let mut older = stored("old.txt", EntryKind::File, 1, 1_000, false);
    older.created_at = Some(1_000);
    let mut newer = stored("new.txt", EntryKind::File, 1, 9_000_000_000_000, false);
    newer.created_at = Some(9_000_000_000_000);
    let mut rows = vec![older, newer];
    assign_groups(
        &mut rows,
        Grouping {
            key: GroupKey::Created,
            date: GroupDate::Year,
        },
    );
    assert!(rows[0].group_rank < rows[1].group_rank);
    assert!(!rows[0].group_label.is_empty());
    assert_ne!(rows[0].group_label, rows[1].group_label);
}

#[test]
fn tag_assignment_shares_ids_and_recomputes_sort_on_definition_change() {
    use dae_core::fs::tags::TagDefinition;
    let first = vec![
        TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        },
        TagDefinition {
            id: "home".into(),
            name: "Home".into(),
            color: "#222222".into(),
        },
    ];
    let tags = TagAssignment::new(vec!["home".to_owned(), "work".to_owned()], &first);
    assert_eq!(tags.sort(), "Work, Home");
    assert_eq!(tags.ids(), ["home".to_owned(), "work".to_owned()]);

    let renamed = vec![
        TagDefinition {
            id: "work".into(),
            name: "Job".into(),
            color: "#111111".into(),
        },
        TagDefinition {
            id: "home".into(),
            name: "Home".into(),
            color: "#222222".into(),
        },
    ];
    let updated = tags.with_definitions(&renamed);
    assert_eq!(updated.sort(), "Job, Home");
    assert_eq!(updated.ids(), tags.ids());
    assert!(Arc::ptr_eq(
        tags.ids.as_ref().unwrap(),
        updated.ids.as_ref().unwrap()
    ));

    assert_eq!(TagAssignment::new(Vec::new(), &first), TagAssignment::default());
}

#[test]
fn tag_groups_order_by_definition_and_untagged_last() {
    use dae_core::fs::tags::TagDefinition;
    let definitions = vec![
        TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        },
        TagDefinition {
            id: "home".into(),
            name: "Home".into(),
            color: "#222222".into(),
        },
    ];
    let mut tagged = stored("a.txt", EntryKind::File, 1, 1, false);
    tagged.tags = TagAssignment::new(
        vec!["home".to_owned(), "work".to_owned()],
        &definitions,
    );
    let untagged = stored("b.txt", EntryKind::File, 1, 1, false);
    let grouping = Grouping {
        key: GroupKey::Tag,
        date: GroupDate::Month,
    };

    let (tagged_rank, tagged_label) = group_of(&tagged, grouping, &definitions);
    let (untagged_rank, untagged_label) = group_of(&untagged, grouping, &definitions);
    assert_eq!(tagged_label, "Work, Home", "definition order, not id order");
    assert!(tagged_rank < untagged_rank, "untagged sorts last");
    assert_eq!(untagged_label, "");
}

#[test]
fn decorate_tags_matches_by_name_and_by_stored_path() {
    use dae_core::fs::tags::TagDefinition;
    let definitions = vec![TagDefinition {
        id: "work".into(),
        name: "Work".into(),
        color: "#111111".into(),
    }];
    let relative = stored("a.txt", EntryKind::File, 1, 1, false);
    let mut outside = stored("b.txt", EntryKind::File, 1, 1, false);
    outside.path = Some("D:/other/b.txt".to_owned());
    let untagged = stored("c.txt", EntryKind::File, 1, 1, false);
    let mut rows = vec![relative, outside, untagged];
    let cache = HashMap::from([
        (
            "C:/dir/a.txt".to_owned(),
            TagAssignment::new(vec!["work".to_owned()], &definitions),
        ),
        (
            "D:/other/b.txt".to_owned(),
            TagAssignment::new(vec!["work".to_owned()], &definitions),
        ),
    ]);

    decorate_tags(&mut rows, &cache, "C:/dir/");

    assert_eq!(row_tag_ids(&rows[0]), ["work"], "rows under the base match by name");
    assert_eq!(rows[0].tags.sort(), "Work");
    assert_eq!(row_tag_ids(&rows[1]), ["work"], "rows with a path match on it");
    assert!(rows[2].tags.is_empty());
}

#[test]
fn decorate_tags_does_not_match_a_sibling_prefix_or_a_subdirectory() {
    use dae_core::fs::tags::TagDefinition;
    let definitions = vec![TagDefinition {
        id: "work".into(),
        name: "Work".into(),
        color: "#111111".into(),
    }];
    let mut rows = vec![stored("a.txt", EntryKind::File, 1, 1, false)];
    let cache = HashMap::from([
        (
            "C:/dir2/a.txt".to_owned(),
            TagAssignment::new(vec!["work".to_owned()], &definitions),
        ),
        (
            "C:/dir/sub/a.txt".to_owned(),
            TagAssignment::new(vec!["work".to_owned()], &definitions),
        ),
    ]);

    decorate_tags(&mut rows, &cache, "C:/dir/");

    assert!(rows[0].tags.is_empty());
}

#[test]
fn folders_interleave_when_the_preference_is_off() {
    let mut rows = vec![
        stored("b.txt", EntryKind::File, 10, 1, false),
        stored("a", EntryKind::Directory, 0, 9, false),
    ];
    let order = ViewOrder {
        folders: FolderOrder::Mixed,
        ..ViewOrder::default()
    };
    sort_rows(&mut rows, &order);
    assert_eq!(names(&rows), ["a", "b.txt"]);
}

#[test]
fn size_and_timestamp_orders_are_directional_and_name_broken() {
    let mut rows = vec![
        stored("small.txt", EntryKind::File, 10, 30, false),
        stored("large.txt", EntryKind::File, 30, 10, false),
        stored("middle.txt", EntryKind::File, 20, 20, false),
    ];
    let by_size = ViewOrder {
        key: SortKey::Size,
        order: SortOrder::Desc,
        ..ViewOrder::default()
    };
    sort_rows(&mut rows, &by_size);
    assert_eq!(names(&rows), ["large.txt", "middle.txt", "small.txt"]);

    let by_modified = ViewOrder {
        key: SortKey::Modified,
        ..by_size
    };
    sort_rows(&mut rows, &by_modified);
    assert_eq!(names(&rows), ["small.txt", "middle.txt", "large.txt"]);
}

#[test]
fn type_order_groups_categories_and_orders_by_extension() {
    let mut rows = vec![
        stored("main.rs", EntryKind::File, 1, 1, false),
        stored("photo.png", EntryKind::File, 1, 1, false),
        stored("archive.zip", EntryKind::File, 1, 1, false),
        stored("notes.txt", EntryKind::File, 1, 1, false),
    ];
    let order = ViewOrder {
        key: SortKey::Type,
        ..ViewOrder::default()
    };
    sort_rows(&mut rows, &order);
    assert_eq!(
        names(&rows),
        ["photo.png", "notes.txt", "main.rs", "archive.zip"]
    );
}

#[test]
fn hidden_kind_modified_and_size_filters_are_applied() {
    let now = 1_800_000_000_000u64;
    let rows = vec![
        stored("hidden.txt", EntryKind::File, 10, now, true),
        stored("photo.png", EntryKind::File, 2 * 1024 * 1024, now, false),
        stored("folder", EntryKind::Directory, 0, now, false),
        stored("old.txt", EntryKind::File, 10, now - 40 * 86_400_000, false),
        stored("huge.iso", EntryKind::File, 200 * 1024 * 1024, now, false),
    ];

    let without_hidden = RowFilter {
        show_hidden: false,
        ..RowFilter::default()
    };
    let kept: Vec<&str> = rows
        .iter()
        .filter(|row| without_hidden.keeps(row, 0))
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(kept, ["photo.png", "folder", "old.txt", "huge.iso"]);

    let folders = RowFilter {
        kind: KindFilter::Folders,
        ..RowFilter::default()
    };
    assert_eq!(
        names(
            &rows
                .iter()
                .filter(|row| folders.keeps(row, 0))
                .cloned()
                .collect::<Vec<_>>()
        ),
        ["folder"]
    );

    let images = RowFilter {
        kind: KindFilter::Images,
        ..RowFilter::default()
    };
    assert_eq!(
        names(
            &rows
                .iter()
                .filter(|row| images.keeps(row, 0))
                .cloned()
                .collect::<Vec<_>>()
        ),
        ["photo.png"]
    );

    let small = RowFilter {
        size: SizeFilter::Small,
        ..RowFilter::default()
    };
    let kept: Vec<&str> = rows
        .iter()
        .filter(|row| small.keeps(row, 0))
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(
        kept,
        ["hidden.txt", "folder", "old.txt"],
        "a directory is not sized out of the listing"
    );

    let this_month = RowFilter {
        modified: ModifiedFilter::Month,
        ..RowFilter::default()
    };
    let kept: Vec<&str> = rows
        .iter()
        .filter(|row| this_month.keeps(row, now - 30 * 86_400_000))
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(kept, ["hidden.txt", "photo.png", "folder", "huge.iso"]);
}

#[test]
fn only_entry_chips_make_a_listing_narrowed() {
    assert!(!RowFilter::default().narrows_entries());
    assert!(
        !RowFilter {
            show_hidden: false,
            ..RowFilter::default()
        }
        .narrows_entries(),
        "hiding dotfiles is the default, not a narrow filter"
    );
    assert!(
        RowFilter {
            kind: KindFilter::Folders,
            ..RowFilter::default()
        }
        .narrows_entries()
    );
    assert!(
        RowFilter {
            modified: ModifiedFilter::Today,
            ..RowFilter::default()
        }
        .narrows_entries()
    );
    assert!(
        RowFilter {
            size: SizeFilter::Small,
            ..RowFilter::default()
        }
        .narrows_entries()
    );
    assert!(
        RowFilter {
            name: Some("report".to_owned()),
            ..RowFilter::default()
        }
        .narrows_entries()
    );
}

#[test]
fn a_name_filter_matches_ignoring_ascii_case() {
    let rows = vec![
        stored("Report Q3.docx", EntryKind::File, 10, 1, false),
        stored("photo.png", EntryKind::File, 10, 1, false),
        stored("report.csv", EntryKind::File, 10, 1, false),
    ];

    let filter = RowFilter {
        name: Some("report".to_owned()),
        ..RowFilter::default()
    };
    assert_eq!(
        names(
            &rows
                .iter()
                .filter(|row| filter.keeps(row, 0))
                .cloned()
                .collect::<Vec<_>>()
        ),
        ["Report Q3.docx", "report.csv"]
    );

    // An empty needle matches every name, which is why `set_filters`
    // folds it to `None` on the way in.
    let empty = RowFilter {
        name: Some(String::new()),
        ..RowFilter::default()
    };
    assert_eq!(
        rows.iter().filter(|row| empty.keeps(row, 0)).count(),
        rows.len()
    );

    // The needle arrives folded (set_filters does it); É matches as-is
    // because folding is ASCII-only, like Windows name matching.
    assert!(ascii_fold_contains("RÉSUMÉ.txt", "sumÉ"));
    assert!(ascii_fold_contains("计划报告.docx", "报告"));
    assert!(ascii_fold_contains("README", "readme"));
    assert!(!ascii_fold_contains("README", "amd"));
    assert!(ascii_fold_contains("any", ""));
}

#[test]
fn filter_cache_budget_has_hard_row_and_byte_limits() {
    assert!(filter_cache_budget_allows(120_000, 32 * 1024 * 1024));
    assert!(!filter_cache_budget_allows(FILTER_CACHE_MAX_ROWS + 1, 0));
    assert!(!filter_cache_budget_allows(1, FILTER_CACHE_MAX_BYTES + 1));

    let batch = rows(&["a.txt", "b.txt", "c.txt"]);
    let mut build = FilterCacheBuild::with_limits(2, usize::MAX);
    assert!(build.push_batch(&batch[..2]));
    assert_eq!(build.rows.len(), 2);
    assert!(!build.push_batch(&batch[2..]));
    assert_eq!(build.rows.len(), 2, "an overflowing batch is not cloned");

    let row_bytes = stored_row_bytes(&batch[0]);
    let mut build = FilterCacheBuild::with_limits(10, row_bytes);
    assert!(build.push_batch(&batch[..1]));
    assert!(!build.push_batch(&batch[1..2]));
    assert_eq!(build.rows.len(), 1);
    // The default builder accepts ordinary listings and stays under the
    // same limits the app uses.
    let mut default_build = FilterCacheBuild::default();
    assert!(default_build.push_batch(&batch));
    assert_eq!(default_build.rows.len(), 3);
}

#[test]
fn filter_rows_for_listing_applies_all_chips_and_strips_view_state() {
    let now = chrono::Local::now().timestamp_millis().max(0) as u64;
    let mut report = stored("Report.PNG", EntryKind::File, 2 * 1024 * 1024, now, false);
    report.selected = true;
    report.group_label = "Old".to_owned();
    report.group_rank = 7;
    report.tags = TagAssignment {
        ids: Some(Arc::from(vec!["stale".to_owned()])),
        sort: Some(Arc::from("Stale")),
    };
    let raw = vec![
        report,
        stored("Report-Hidden.png", EntryKind::File, 2 * 1024 * 1024, now, true),
        stored("report-folder", EntryKind::Directory, 0, now, false),
        stored(
            "report-old.png",
            EntryKind::File,
            2 * 1024 * 1024,
            now.saturating_sub(40 * 86_400_000),
            false,
        ),
        stored("report-data.bin", EntryKind::File, 4096, now, false),
    ];
    let filter = RowFilter {
        show_hidden: false,
        kind: KindFilter::Images,
        modified: ModifiedFilter::Month,
        size: SizeFilter::Medium,
        name: Some("report".to_owned()),
    };
    let kept = filter_rows_for_listing(
        &raw,
        &filter,
        ViewOrder::default(),
        &FilterDecorate::default(),
        false,
    );
    assert_eq!(names(&kept), ["Report.PNG"]);
    assert!(!kept[0].selected, "selection is not carried by the cache");
    assert!(kept[0].group_label.is_empty());
    assert_eq!(kept[0].group_rank, 0);
    assert!(kept[0].tags.is_empty());
    assert!(kept[0].tags.sort().is_empty());
}

#[test]
fn filter_rows_for_listing_sorts_unless_the_cache_is_presorted() {
    let raw = rows(&["b.txt", "a.txt", "c.txt"]);
    let order = ViewOrder::default();
    let filter = RowFilter::default();
    let decorate = FilterDecorate::default();

    let sorted = filter_rows_for_listing(&raw, &filter, order, &decorate, false);
    assert_eq!(names(&sorted), ["a.txt", "b.txt", "c.txt"]);
    let preserved = filter_rows_for_listing(&sorted, &filter, order, &decorate, true);
    assert_eq!(names(&preserved), ["a.txt", "b.txt", "c.txt"]);

    let only_b = RowFilter {
        name: Some("b".to_owned()),
        ..RowFilter::default()
    };
    let kept = filter_rows_for_listing(&raw, &only_b, order, &decorate, false);
    assert_eq!(names(&kept), ["b.txt"]);
}

#[test]
fn filter_rows_for_listing_decorates_groups_and_tags_from_the_snapshot() {
    let definitions = vec![dae_core::fs::tags::TagDefinition {
        id: "work".into(),
        name: "Work".into(),
        color: "#111111".into(),
    }];
    let mut alpha = stored("alpha.txt", EntryKind::File, 1, 1, false);
    alpha.selected = true;
    alpha.tags = TagAssignment {
        ids: Some(Arc::from(vec!["stale".to_owned()])),
        sort: None,
    };
    let raw = vec![
        alpha,
        stored("beta.txt", EntryKind::File, 1, 1, false),
        stored("1.txt", EntryKind::File, 1, 1, false),
    ];
    let grouping = Grouping {
        key: GroupKey::Name,
        date: GroupDate::Month,
    };
    let order = ViewOrder {
        key: SortKey::Name,
        grouping,
        ..ViewOrder::default()
    };
    let decorate = FilterDecorate {
        grouping,
        tags_cache: HashMap::from([(
            "K:/dae/alpha.txt".to_owned(),
            TagAssignment::new(vec!["work".to_owned()], &definitions),
        )]),
        base: "K:/dae/".to_owned(),
    };
    let kept = filter_rows_for_listing(&raw, &RowFilter::default(), order, &decorate, false);
    let alpha = kept.iter().find(|row| row.name == "alpha.txt").unwrap();
    assert_eq!(alpha.group_label, "A");
    assert_eq!(row_tag_ids(alpha), ["work"]);
    assert_eq!(alpha.tags.sort(), "Work");
    assert!(!alpha.selected);
    let beta = kept.iter().find(|row| row.name == "beta.txt").unwrap();
    assert_eq!(beta.group_label, "B");
    assert!(beta.tags.is_empty());
    let numeric = kept.iter().find(|row| row.name == "1.txt").unwrap();
    assert_eq!(numeric.group_label, "#");
}

#[test]
fn categories_cover_the_files_the_glyphs_paint() {
    assert_eq!(category_of(EntryKind::Directory, "docs"), "folder");
    assert_eq!(category_of(EntryKind::File, "photo.PNG"), "image");
    assert_eq!(category_of(EntryKind::File, "main.rs"), "code");
    assert_eq!(category_of(EntryKind::File, "Button.qml"), "code");
    assert_eq!(category_of(EntryKind::File, "song.flac"), "audio");
    assert_eq!(category_of(EntryKind::File, "bundle.7z"), "archive");
    assert_eq!(category_of(EntryKind::File, "sheet.xlsx"), "spreadsheet");
    assert_eq!(category_of(EntryKind::File, "deck.pptx"), "presentation");
    assert_eq!(category_of(EntryKind::File, "paper.pdf"), "pdf");
    assert_eq!(category_of(EntryKind::File, "README"), "file");
    assert_eq!(extension_of("README"), "");
    assert_eq!(extension_of("a.tar.gz"), "gz");
}

/// §7.1.6: the type column's label comes from the same table as the glyph,
/// and a common extension is named after its format rather than its family.
#[test]
fn type_labels_name_the_format_before_the_family() {
    assert_eq!(type_label(EntryKind::Directory, "src"), "Folder");
    assert_eq!(type_label(EntryKind::Symlink, "link"), "Link");
    assert_eq!(type_label(EntryKind::File, "Button.qml"), "QML source");
    assert_eq!(type_label(EntryKind::File, "report.docx"), "Word document");
    assert_eq!(type_label(EntryKind::File, "notes.md"), "Markdown");
    assert_eq!(type_label(EntryKind::File, "sheet.csv"), "CSV");
    assert_eq!(type_label(EntryKind::File, "holiday.jpeg"), "Image");
    assert_eq!(type_label(EntryKind::File, "README"), "File");
    assert_eq!(type_label(EntryKind::File, "thing.weird"), "File");
}

/// M1 acceptance: the tag work must stay out of the 120,000-entry listing's
/// hot path, and the listing's p95 must stay within 5% of the same pipeline
/// without it. Two hot-path variants are measured because they are the ones
/// the model actually runs: the default listing (cold tag cache, where
/// `decorate_rows` is a no-op) and a re-listing with a warm cache, where
/// `decorate_rows` builds every row's path, looks it up and stamps a hit.
/// Grouping is opt-in (`GroupKey::None` by default), so its cost is reported
/// without the listing budget; the tag read of the visible rows happens
/// after the listing on the blocking pool and is measured on its own.
///
/// Runs the real code paths — `open_canonical_listing` + growing batches,
/// `StoredRow::from_listing`, `decorate_tags`, `assign_groups`, the worker
/// sort trio — not a mirror.
///
/// Fixture: `bench/listing-pipeline prepare <dir> 120000`, then
/// `DAE_LISTING_BENCH_DIR=<dir> cargo test -p dae-qt --lib --release -- \
///   --ignored --nocapture reports_the_tag_group_listing_regression`
///
/// The test binary runs on the system heap (no mimalloc), so absolute
/// numbers differ from the app; every arm shares the heap, which is what
/// the regression ratio needs.
#[test]
#[ignore = "needs DAE_LISTING_BENCH_DIR pointing at a 120,000-entry fixture"]
fn reports_the_tag_group_listing_regression() {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    let Ok(dir) = std::env::var("DAE_LISTING_BENCH_DIR") else {
        eprintln!("DAE_LISTING_BENCH_DIR not set; skipping");
        return;
    };
    let path = std::path::PathBuf::from(&dir);

    // The enumeration half of `open_streamed_listing`: the head batch,
    // then the reader's doubling batches up to MAX_BATCH_SIZE.
    fn enumerate(path: &std::path::Path) -> (Vec<StoredRow>, String, Duration) {
        let started = Instant::now();
        let listing =
            dae_core::fs::local::open_canonical_listing(path.to_path_buf(), 512)
                .expect("fixture listing");
        // The model builds rows against `base_of(view.path)`, the string
        // that makes `base + name` the iterator's own path.
        let base = dae_core::fs::entry_codec::base_of(&listing.view.path);
        let mut rows: Vec<StoredRow> = listing
            .view
            .entries
            .iter()
            .cloned()
            .map(|entry| StoredRow::from_entry(&entry, &base))
            .collect();
        if let Some(mut cursor) = listing.cursor {
            let mut batch = 512usize;
            loop {
                let (chunk, done) = cursor.take_rows(batch);
                rows.extend(chunk.into_iter().map(StoredRow::from_listing));
                if done {
                    break;
                }
                batch = (batch * 2).min(8192);
            }
        }
        (rows, base, started.elapsed())
    }

    fn worker_sort(rows: Vec<StoredRow>, order: &ViewOrder) -> Vec<StoredRow> {
        let entries = sort_snapshot(&rows);
        let perm = sort_permutation(&entries, order);
        apply_permutation(rows, &perm).expect("permutation")
    }

    let (probe, base, _) = enumerate(&path);
    assert!(
        probe.len() >= 100_000,
        "fixture has {} entries; prepare one with 120,000",
        probe.len()
    );
    let visible_count = 512.min(probe.len());
    let visible_paths: Vec<String> = probe[..visible_count]
        .iter()
        .map(|row| row.full_path(&base))
        .collect();
    drop(probe);

    // A re-listing after the first screen has painted: the model's cache
    // holds those rows' tags, and every row in the new listing pays a path
    // build plus a lookup.
    let definitions = dae_core::fs::tags::definitions();
    let stamp = definitions
        .first()
        .map(|definition| definition.id.clone())
        .unwrap_or_else(|| "smoke".to_owned());
    let tags = TagAssignment::new(vec![stamp], &definitions);
    let cache: HashMap<String, TagAssignment> = visible_paths
        .iter()
        .map(|path| (path.clone(), tags.clone()))
        .collect();

    let plain = ViewOrder::default();
    let by_name = ViewOrder {
        grouping: Grouping {
            key: GroupKey::Name,
            date: GroupDate::Month,
        },
        ..ViewOrder::default()
    };
    let by_month = ViewOrder {
        grouping: Grouping {
            key: GroupKey::Modified,
            date: GroupDate::Month,
        },
        ..ViewOrder::default()
    };

    let mut samples: [Vec<Duration>; 4] = Default::default();
    let mut walk_samples: Vec<Duration> = Vec::new();
    let mut tag_samples: Vec<Duration> = Vec::new();
    let passes = 12;
    for pass in 0..passes + 3 {
        let measured = pass >= 3;
        // Rotate the arm order so a warming cache cannot favor one arm.
        for slot in 0..4 {
            let arm = (slot + pass) % 4;
            let (mut rows, base_now, walk) = enumerate(&path);
            let started = Instant::now();
            match arm {
                // The listing as it ships: no grouping, no cache hits.
                0 => rows = worker_sort(rows, &plain),
                // A re-listing with the first screen's tags cached.
                1 => {
                    // `decorate_rows` runs this exact pass per batch.
                    decorate_tags(&mut rows, &cache, &base_now);
                    rows = worker_sort(rows, &plain);
                }
                2 => {
                    assign_groups(&mut rows, by_name.grouping);
                    rows = worker_sort(rows, &by_name);
                }
                _ => {
                    assign_groups(&mut rows, by_month.grouping);
                    rows = worker_sort(rows, &by_month);
                }
            }
            let total = walk + started.elapsed();
            if measured {
                samples[arm].push(total);
                if arm == 0 {
                    walk_samples.push(walk);
                }
            }
            drop(rows);
        }
        if measured {
            // The post-listing tag phase: visible rows only, exactly what
            // `requestTags` asks for once the listing lands.
            let started = Instant::now();
            let tags = dae_core::fs::tags::tags_for(&visible_paths);
            tag_samples.push(started.elapsed());
            assert_eq!(tags.len(), visible_paths.len());
        }
    }

    fn median(values: &mut [Duration]) -> Duration {
        values.sort();
        values[values.len() / 2]
    }
    fn p95(values: &mut [Duration]) -> Duration {
        values.sort();
        values[(values.len() * 95).div_ceil(100) - 1]
    }
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;

    let labels = [
        "listing (baseline)",
        "listing + warm tags",
        "name groups (opt-in)",
        "month groups (opt-in)",
    ];
    println!("\n{} entries, {passes} measured passes:", probe_len(&path));
    for arm in 0..4 {
        println!(
            "  {:<22} median {:7.2} ms   p95 {:7.2} ms",
            labels[arm],
            ms(median(&mut samples[arm])),
            ms(p95(&mut samples[arm])),
        );
    }
    println!(
        "  {:<22} median {:7.2} ms (walk + row build, shared by every arm)",
        "enumeration",
        ms(median(&mut walk_samples))
    );
    println!(
        "  tags, {visible_count} visible rows after listing: median {:.2} ms, p95 {:.2} ms",
        ms(median(&mut tag_samples)),
        ms(p95(&mut tag_samples)),
    );
    let baseline = p95(&mut samples[0]);
    let tagged = p95(&mut samples[1]);
    let regression = (tagged.as_secs_f64() / baseline.as_secs_f64() - 1.0) * 100.0;
    println!("  warm-tag p95 regression: {regression:+.2}% (budget +5%)");
    assert!(
        tagged.as_secs_f64() <= baseline.as_secs_f64() * 1.05,
        "warm-cache tag decoration regressed p95 by {regression:.2}%"
    );
    // Grouping is a view the user opts into; its numbers are printed above
    // so a change that makes it pathological is visible, without applying
    // the listing budget to a deliberately heavier order.

    fn probe_len(path: &std::path::Path) -> usize {
        std::fs::read_dir(path).map(|it| it.count()).unwrap_or(0)
    }
}

/// Prices `decorate_tags` when a warm tag cache meets streamed batches:
/// `decorate_rows` calls it once per batch and each call rebuilds the
/// by-name map from the whole cache. Compares the empty cache, the visible
/// screen's 512 cached paths, and a full 120,000-path cache, both over the
/// real head + doubling batch sequence and in one whole-list pass.
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
///   reports_the_cost_of_tag_patching
/// ```
#[test]
#[ignore = "prints the tag decoration cost; run with --release --ignored --nocapture"]
fn reports_the_cost_of_tag_patching() {
    use dae_core::fs::tags::TagDefinition;
    use std::time::{Duration, Instant};

    const COUNT: usize = 120_000;
    let base = "K:/bench/";
    let definitions = vec![TagDefinition {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        color: "#111111".to_owned(),
    }];
    let names: Vec<String> = (0..COUNT)
        .map(|index| format!("file-{index:06}.txt"))
        .collect();
    let mut rows: Vec<StoredRow> = names
        .iter()
        .map(|name| {
            StoredRow::from_entry(&entry(&format!("{base}{name}")), base)
        })
        .collect();
    let assignment = TagAssignment::new(vec!["work".to_owned()], &definitions);
    let cache = |count: usize| -> HashMap<String, TagAssignment> {
        names[..count]
            .iter()
            .map(|name| (format!("{base}{name}"), assignment.clone()))
            .collect()
    };
    let empty: HashMap<String, TagAssignment> = HashMap::new();
    let visible = cache(512);
    let full = cache(COUNT);

    // The model receives the 512-row head, then doubling batches up to 8192.
    let mut spans = Vec::new();
    let mut start = 0usize;
    let mut size = 512usize;
    while start < COUNT {
        let end = (start + size).min(COUNT);
        spans.push((start, end));
        start = end;
        size = (size * 2).min(8192);
    }
    let run = |rows: &mut [StoredRow],
               cache: &HashMap<String, TagAssignment>,
               per_batch: bool| {
        if per_batch {
            for &(start, end) in &spans {
                decorate_tags(&mut rows[start..end], cache, base);
            }
        } else {
            decorate_tags(rows, cache, base);
        }
    };
    fn median(mut body: impl FnMut()) -> f64 {
        body();
        let mut samples: Vec<Duration> = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            body();
            samples.push(started.elapsed());
        }
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1e3
    }

    println!("\n{COUNT} rows, {} batches:", spans.len());
    for (label, cache, per_batch) in [
        ("empty cache, per batch", &empty, true),
        ("visible 512 cache, per batch", &visible, true),
        ("full 120k cache, per batch", &full, true),
        ("visible 512 cache, one pass", &visible, false),
        ("full 120k cache, one pass", &full, false),
    ] {
        let ms = median(|| {
            run(&mut rows, cache, per_batch);
            std::hint::black_box(&rows);
        });
        println!("  {label:<32} {ms:>8.3} ms");
    }
}

/// Prices the Qt-side half of a watcher patch: resolving 1/8/64 requested
/// children against a 120,000-row listing with `plan_patch`, after the core
/// has stat'ed the names. `replace` changes metadata on existing rows and
/// `insert` asks for children the listing does not have yet.
///
/// ```text
/// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
///   reports_the_cost_of_planning_a_watcher_patch
/// ```
#[test]
#[ignore = "prints the watcher patch plan cost; run with --release --ignored --nocapture"]
fn reports_the_cost_of_planning_a_watcher_patch() {
    use std::time::{Duration, Instant};

    const COUNT: usize = 120_000;
    let base = "K:/bench/";
    let rows: Vec<StoredRow> = (0..COUNT)
        .map(|index| {
            StoredRow::from_entry(
                &entry(&format!("{base}file-{index:06}.txt")),
                base,
            )
        })
        .collect();
    let names: Vec<String> = rows.iter().map(|row| row.name.clone()).collect();
    fn median(mut body: impl FnMut()) -> f64 {
        body();
        let mut samples: Vec<Duration> = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            body();
            samples.push(started.elapsed());
        }
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1e3
    }

    println!("\n{COUNT} rows:");
    for count in [1usize, 8, 64] {
        let requested: Vec<String> = (0..count)
            .map(|index| names[index * names.len() / count].clone())
            .collect();
        let entries: Vec<Option<DirectoryEntry>> = requested
            .iter()
            .map(|name| {
                let mut changed = entry(&format!("{base}{name}"));
                changed.size = Some(4_096);
                Some(changed)
            })
            .collect();
        let ms = median(|| {
            let patch = plan_patch(&rows, base, &requested, &entries)
                .expect("a metadata change patches in place");
            std::hint::black_box(patch);
        });
        println!("  replace {count:>2}  {ms:>8.3} ms");

        let requested: Vec<String> = (0..count)
            .map(|index| format!("new-{index:06}.txt"))
            .collect();
        let entries: Vec<Option<DirectoryEntry>> = requested
            .iter()
            .map(|name| Some(entry(&format!("{base}{name}"))))
            .collect();
        let ms = median(|| {
            let patch = plan_patch(&rows, base, &requested, &entries)
                .expect("new children patch in place");
            std::hint::black_box(patch);
        });
        println!("  insert  {count:>2}  {ms:>8.3} ms");
    }
}

#[test]
fn wildcard_matches_patterns_lists_case_and_substrings() {
    assert!(wildcard_matches("*.rs", "main.RS"));
    assert!(wildcard_matches("*.png; *.jpg", "photo.JPG"));
    assert!(wildcard_matches("report-?.csv, notes.*", "REPORT-2.csv"));
    assert!(!wildcard_matches("report-?.csv", "report-12.csv"));
    assert!(wildcard_matches("alpha", "my-ALPHA-file.txt"));
    assert!(!wildcard_matches("*.md", "notes.txt"));
    assert!(!wildcard_matches("   , ; ", "anything.txt"));
}

#[test]
fn custom_values_json_defaults_empty_and_encodes_populated_cells() {
    let model = DirectoryListModel::default();
    assert_eq!(model.custom_values_json_for("/tmp/a.rs"), "");

    let mut model = DirectoryListModel::default();
    let mut cols = std::collections::HashMap::new();
    cols.insert("ext:demo.lines".to_owned(), "42".to_owned());
    model.custom_values_cache.insert("/tmp/a.rs".to_owned(), cols);
    let json: serde_json::Value =
        serde_json::from_str(&model.custom_values_json_for("/tmp/a.rs")).expect("valid json");
    assert_eq!(json["ext:demo.lines"], "42");
    assert_eq!(model.custom_values_json_for("/tmp/empty.rs"), "");
}
