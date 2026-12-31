//! The overview page's rows and its project scan.
//!
//! The overview combines independent sources: known places and custom
//! favorites, the recent list, tags, disks, and the git repositories behind
//! recent folders. All of them read files — JSON stores, a disk
//! listing, git — so `refresh` builds the row list on the blocking pool and
//! lands it on the Qt thread; a generation counter keeps a slow build or
//! scan from overwriting a newer refresh (a tab switch or a favorites
//! change).
//!
//! Sections and row anatomy are flattened into one model on purpose: the page
//! is one scroll, and one model with section names avoids four sources with
//! four independent refresh paths. The board in `OverviewView.qml` groups the
//! rows by that `section` role itself.

use std::collections::HashSet;

use dae_core::fs::git::{self, GitEntryStatusKind};
use dae_core::fs::recents::{self, RecentItem};
use dae_core::fs::sidebar::{self, PlaceKind, SystemPlace};
use dae_core::fs::tags;
use dae_core::fs::vfs;
use dae_core::types::{EntryKind, display_name_from_path};
use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, QmlObject, qobject};

use crate::format;
use crate::runtime;

const SECTION_PROJECTS: &str = "Projects";
const SECTION_FAVORITES: &str = "Favorites";
const SECTION_RECENTS: &str = "Recent";
const SECTION_TAGS: &str = "Tags";
const SECTION_DRIVES: &str = "Drives";

const MAX_RECENTS: usize = 8;
const MAX_TAGS: usize = 6;
const MAX_DRIVES: usize = 6;
const MAX_PROJECTS: usize = 4;
const MAX_CANDIDATES: usize = 8;

const ROLE_SECTION: i32 = 0x0600;
const ROLE_KIND: i32 = 0x0601;
const ROLE_NAME: i32 = 0x0602;
const ROLE_PATH: i32 = 0x0603;
const ROLE_DETAIL: i32 = 0x0604;
const ROLE_ICON: i32 = 0x0605;
const ROLE_IS_DIR: i32 = 0x0606;
const ROLE_BRANCH: i32 = 0x0607;
const ROLE_CHANGE_TEXT: i32 = 0x0608;
const ROLE_TIME_TEXT: i32 = 0x0609;

#[derive(Clone)]
struct OverviewRow {
    section: &'static str,
    kind: &'static str,
    name: String,
    path: String,
    detail: String,
    icon: &'static str,
    is_directory: bool,
    branch: String,
    change_text: String,
    time_text: String,
}

#[derive(Clone)]
struct ProjectCandidate {
    path: String,
    accessed_at: u64,
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    /// The overview's flattened, sectioned rows.
    #[derive(Default)]
    pub struct OverviewModel {
        rows: Vec<OverviewRow>,
        base_rows: Vec<OverviewRow>,
        count: i32,
        loaded: bool,
        project_busy: bool,
        status: String,
        generation: u64,
        /// Section names the landing page must not show, comma-separated
        /// (`Projects`, `Favorites`, `Recent`, `Tags`). Set from the shell's
        /// preference so hiding a widget survives a restart; empty shows all.
        hidden_sections: String,
    }

    impl QAbstractItemModel for OverviewModel {
        fn index(&self, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex {
            if parent.is_valid() || column != 0 || row < 0 || row as usize >= self.rows.len() {
                return QModelIndex::default();
            }
            self.create_index(row, column, 0)
        }

        fn parent(&self, _child: &QModelIndex) -> QModelIndex {
            QModelIndex::default()
        }

        fn row_count(&self, parent: &QModelIndex) -> i32 {
            if parent.is_valid() {
                0
            } else {
                self.rows.len() as i32
            }
        }

        fn column_count(&self, parent: &QModelIndex) -> i32 {
            if parent.is_valid() { 0 } else { 1 }
        }

        fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
            if !index.is_valid() || index.column() != 0 || index.row() < 0 {
                return QVariant::default();
            }
            let Some(row) = self.rows.get(index.row() as usize) else {
                return QVariant::default();
            };
            match role {
                ROLE_SECTION => QVariant::from(&QString::from(row.section)),
                ROLE_KIND => QVariant::from(&QString::from(row.kind)),
                ROLE_NAME => QVariant::from(&QString::from(row.name.as_str())),
                ROLE_PATH => QVariant::from(&QString::from(row.path.as_str())),
                ROLE_DETAIL => QVariant::from(&QString::from(row.detail.as_str())),
                ROLE_ICON => QVariant::from(&QString::from(row.icon)),
                ROLE_IS_DIR => QVariant::from(&row.is_directory),
                ROLE_BRANCH => QVariant::from(&QString::from(row.branch.as_str())),
                ROLE_CHANGE_TEXT => QVariant::from(&QString::from(row.change_text.as_str())),
                ROLE_TIME_TEXT => QVariant::from(&QString::from(row.time_text.as_str())),
                _ => QVariant::default(),
            }
        }

        fn role_names(&self) -> QHash_i32_QByteArray {
            let mut roles = QHash_i32_QByteArray::default();
            roles.insert(ROLE_SECTION, QByteArray::from("section"));
            roles.insert(ROLE_KIND, QByteArray::from("kind"));
            roles.insert(ROLE_NAME, QByteArray::from("name"));
            roles.insert(ROLE_PATH, QByteArray::from("path"));
            roles.insert(ROLE_DETAIL, QByteArray::from("detail"));
            roles.insert(ROLE_ICON, QByteArray::from("icon"));
            roles.insert(ROLE_IS_DIR, QByteArray::from("isDir"));
            roles.insert(ROLE_BRANCH, QByteArray::from("branch"));
            roles.insert(ROLE_CHANGE_TEXT, QByteArray::from("changeText"));
            roles.insert(ROLE_TIME_TEXT, QByteArray::from("timeText"));
            roles
        }

        fn set_data(&mut self, _index: &QModelIndex, _value: &QVariant, _role: i32) -> bool {
            false
        }
    }

    impl OverviewModel {
        qproperty!("count", Member = count, Notify = count_changed);
        qproperty!("loaded", Member = loaded, Notify = loaded_changed);
        qproperty!(
            "projectBusy",
            Member = project_busy,
            Notify = project_busy_changed
        );
        qproperty!("status", Member = status, Notify = status_changed);

        #[qsignal]
        fn count_changed(&mut self);
        #[qsignal]
        fn loaded_changed(&mut self);
        #[qsignal]
        fn project_busy_changed(&mut self);
        #[qsignal]
        fn status_changed(&mut self);

        /// Hides the named sections and rebuilds. Unknown names are ignored,
        /// so a stale preference cannot blank the whole page.
        #[qslot]
        fn set_hidden_sections(&mut self, sections: String) {
            if self.hidden_sections == sections {
                return;
            }
            self.hidden_sections = sections;
            self.refresh();
        }

        /// Rebuilds the cheap sections, then scans the recent work trees.
        #[qslot]
        fn refresh(&mut self) {
            let generation = self.generation.wrapping_add(1);
            self.generation = generation;

            // The section sources are JSON reads and a disk listing — cheap only
            // on a warm cache, and this refresh sits on the window-creation path
            // — so the rows are built on the blocking pool and only the landing
            // runs on the Qt thread (`listing-shell-costs.md` §7). The generation
            // checked in `apply_base`/`apply_projects` drops a build from an
            // older refresh (a tab switch, a hidden-section change).
            let hidden: Vec<String> = self
                .hidden_sections
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect();
            let handle = self.get_thread_handle();
            runtime::spawn(async move {
                let Ok((mut rows, candidates)) =
                    tokio::task::spawn_blocking(Self::build_overview_base).await
                else {
                    return;
                };
                if !hidden.is_empty() {
                    rows.retain(|row| !hidden.iter().any(|name| name == row.section));
                }
                let scanning = !candidates.is_empty();
                let count = rows.len() as i32;
                handle.invoke_mut(move |model| {
                    model.apply_base(generation, count, rows, scanning);
                });
                if !scanning {
                    return;
                }
                let projects = scan_projects(candidates).await;
                handle.invoke_mut(move |model| {
                    model.apply_projects(generation, projects);
                });
            });
        }

        /// Lands the rows a background `refresh` built. Stale generations are
        /// dropped; a fresh one publishes the base rows and, when a project scan
        /// is still running, arms the busy flag the board's spinner reads.
        fn apply_base(
            &mut self,
            generation: u64,
            count: i32,
            rows: Vec<OverviewRow>,
            scanning: bool,
        ) {
            if self.generation != generation {
                return;
            }
            self.base_rows = rows.clone();
            self.replace_rows(rows);
            self.count = count;
            self.count_changed();
            self.loaded = true;
            self.loaded_changed();
            self.project_busy = scanning;
            self.project_busy_changed();
            self.status.clear();
            self.status_changed();
        }

        /// Snapshot of all rows for `CommandPalette.qml` in one bridge call.
        #[qslot]
        fn rows_json(&self) -> String {
            serialize_rows_json(&self.rows)
        }

        /// Frequently and recently visited directories ordered by decaying
        /// frecency score (JSON array for `CommandPalette.qml`).
        #[qslot]
        fn frecency_json(&self) -> String {
            let entries = dae_core::fs::frecency::ranked_directories(80).unwrap_or_default();
            serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned())
        }

        fn apply_projects(&mut self, generation: u64, projects: Vec<OverviewRow>) {
            if self.generation != generation {
                return;
            }

            let mut rows = projects;
            rows.extend(self.base_rows.iter().cloned());
            let count = rows.len() as i32;
            self.replace_rows(rows);
            self.count = count;
            self.count_changed();
            self.project_busy = false;
            self.project_busy_changed();
        }

        fn build_overview_base() -> (Vec<OverviewRow>, Vec<ProjectCandidate>) {
            let mut rows = Vec::new();
            let mut candidates = Vec::new();
            let mut seen_paths = HashSet::new();

            let places = sidebar::system_places();
            let hidden = sidebar::load_hidden_places().unwrap_or_default();
            for place in &places {
                if hidden.contains(&place.kind) {
                    continue;
                }
                push_place(&mut rows, &mut seen_paths, place);
            }

            match sidebar::load_favorites() {
                Ok(favorites) => {
                    for favorite in favorites {
                        let key = normalize_path(&favorite.path);
                        if !seen_paths.insert(key) {
                            continue;
                        }
                        rows.push(OverviewRow {
                            section: SECTION_FAVORITES,
                            kind: "favorite",
                            name: favorite.name,
                            path: favorite.path.clone(),
                            detail: favorite.path.clone(),
                            icon: "star",
                            is_directory: true,
                            branch: String::new(),
                            change_text: String::new(),
                            time_text: String::new(),
                        });
                        if candidates.len() < MAX_CANDIDATES && vfs::is_local_path(&favorite.path) {
                            candidates.push(ProjectCandidate {
                                path: favorite.path,
                                accessed_at: 0,
                            });
                        }
                    }
                }
                Err(error) => {
                    report_aux_error("overview", &error.to_string());
                }
            }

            match recents::list_recents() {
                Ok(items) => {
                    let mut shown = 0;
                    for item in items {
                        if shown >= MAX_RECENTS {
                            break;
                        }
                        rows.push(recent_row(&item));
                        shown += 1;
                        if item.kind == EntryKind::Directory
                            && candidates.len() < MAX_CANDIDATES
                            && vfs::is_local_path(&item.path)
                        {
                            candidates.push(ProjectCandidate {
                                path: item.path,
                                accessed_at: item.accessed_at,
                            });
                        }
                    }
                }
                Err(error) => {
                    report_aux_error("overview", &error.to_string());
                }
            }

            rows.extend(drive_rows(sidebar::list_disks_sync()));
            rows.extend(tag_rows(tags::definitions(), &tags::counts()));
            (rows, candidates)
        }

        fn replace_rows(&mut self, rows: Vec<OverviewRow>) {
            self.begin_reset_model();
            self.rows = rows;
            // Rows are published, but the views have not processed the reset
            // yet. A QML `onModelReset`/`onCountChanged` handler runs after the
            // view's own model connection, so it would report the layout pass
            // as the data moment; this is the split the startup timeline needs.
            crate::window::startup_mark_once("qml-first-model");
            self.end_reset_model();
        }
    }
}

pub use rows::OverviewModel;

impl QmlElement for OverviewModel {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "OverviewModel";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

/// The overview's tag widget: every definition, with how many files carry it.
/// Name goes into `path` because that is what the tag search entry point takes.
fn serialize_rows_json(rows: &[OverviewRow]) -> String {
    let entries: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            serde_json::json!({
                "kind": row.kind,
                "name": row.name,
                "path": row.path,
                "detail": row.detail,
                "isDir": row.is_directory,
            })
        })
        .collect();
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned())
}

fn tag_rows(
    definitions: Vec<tags::TagDefinition>,
    counts: &std::collections::HashMap<String, u64>,
) -> Vec<OverviewRow> {
    definitions
        .into_iter()
        .take(MAX_TAGS)
        .map(|definition| {
            let count = counts.get(&definition.id).copied().unwrap_or(0);
            OverviewRow {
                section: SECTION_TAGS,
                kind: "tag",
                name: definition.name.clone(),
                // The row opens the tag's search, whose query is built from the
                // display name; the id stays internal.
                path: definition.name,
                detail: format!("{count} item{}", if count == 1 { "" } else { "s" }),
                icon: "tag",
                is_directory: false,
                branch: String::new(),
                change_text: String::new(),
                time_text: String::new(),
            }
        })
        .collect()
}

/// The overview's drive widget, formatted like the sidebar's volume rows.
/// Only mounted local volumes with capacity: the widget answers "how much room
/// is there", so unmounted, locked, and network/GVfs entries without a size
/// figure are omitted.
fn drive_rows(volumes: Vec<sidebar::DiskVolume>) -> Vec<OverviewRow> {
    volumes
        .into_iter()
        .filter(|volume| volume.is_mounted && !volume.is_network && volume.total_bytes > 0)
        .take(MAX_DRIVES)
        .map(|volume| {
            let free = format::size(volume.available_bytes);
            let total = format::size(volume.total_bytes);
            OverviewRow {
                section: SECTION_DRIVES,
                kind: "drive",
                name: if volume.name.is_empty() {
                    volume.mount_point.clone()
                } else {
                    volume.name
                },
                path: volume.mount_point,
                detail: format!(
                    "{}{} · {} / {}",
                    volume.file_system,
                    if volume.is_dev_drive {
                        " (Dev Drive)"
                    } else {
                        ""
                    },
                    free,
                    total
                ),
                icon: "drive",
                is_directory: true,
                branch: String::new(),
                change_text: String::new(),
                time_text: String::new(),
            }
        })
        .collect()
}

fn push_place(rows: &mut Vec<OverviewRow>, seen: &mut HashSet<String>, place: &SystemPlace) {
    if !seen.insert(normalize_path(&place.path)) {
        return;
    }
    rows.push(OverviewRow {
        section: SECTION_FAVORITES,
        kind: "favorite",
        name: place_name(place.kind).to_owned(),
        path: place.path.clone(),
        detail: place.path.clone(),
        icon: place_icon(place.kind),
        is_directory: true,
        branch: String::new(),
        change_text: String::new(),
        time_text: String::new(),
    });
}

fn recent_row(item: &RecentItem) -> OverviewRow {
    let is_directory = item.kind == EntryKind::Directory;
    OverviewRow {
        section: SECTION_RECENTS,
        kind: "recent",
        name: item.name.clone(),
        path: item.path.clone(),
        detail: parent_path(&item.path),
        icon: if is_directory { "folder" } else { "file" },
        is_directory,
        branch: String::new(),
        change_text: String::new(),
        time_text: format::day_label(item.accessed_at),
    }
}

/// A broken favorites/recents file must not hide the other sections.
/// The overview keeps rendering and the failure stays in the log rather than
/// turning the landing page into an error screen.
fn report_aux_error(source: &str, error: &str) {
    log::warn!(target: "dae::overview", "overview {source} failed: {error}");
}

async fn scan_projects(candidates: Vec<ProjectCandidate>) -> Vec<OverviewRow> {
    let mut projects = Vec::new();
    let mut seen_roots = HashSet::new();

    for candidate in candidates.into_iter().take(MAX_CANDIDATES) {
        let Ok(Some(status)) = git::get_git_status(candidate.path.clone()).await else {
            continue;
        };
        let root = status.root.clone();
        if !seen_roots.insert(normalize_path(&root)) {
            continue;
        }

        let root_status = if same_path(&root, &candidate.path) {
            Some(status)
        } else {
            git::get_git_status(root.clone()).await.ok().flatten()
        };
        let (branch, entries, directory_untracked) = match root_status {
            Some(status) => (status.branch, status.entries, status.directory_untracked),
            None => continue,
        };
        if branch.is_empty() {
            continue;
        }

        let (added, modified, untracked) = count_entries(&entries);
        let change_text = if directory_untracked {
            "Untracked".to_owned()
        } else if added + modified + untracked == 0 {
            "Clean".to_owned()
        } else {
            let count = added + modified + untracked;
            format!("{count} change{}", if count == 1 { "" } else { "s" })
        };

        projects.push(OverviewRow {
            section: SECTION_PROJECTS,
            kind: "project",
            name: display_name_from_path(&root),
            path: root.clone(),
            detail: root,
            icon: "project",
            is_directory: true,
            branch,
            change_text,
            time_text: if candidate.accessed_at == 0 {
                String::new()
            } else {
                format::day_label(candidate.accessed_at)
            },
        });

        if projects.len() >= MAX_PROJECTS {
            break;
        }
    }

    projects
}

fn count_entries(entries: &[dae_core::fs::git::GitEntryStatus]) -> (usize, usize, usize) {
    let mut added = 0;
    let mut modified = 0;
    let mut untracked = 0;
    for entry in entries {
        match entry.kind {
            GitEntryStatusKind::Added => added += 1,
            GitEntryStatusKind::Modified => modified += 1,
            GitEntryStatusKind::Untracked => untracked += 1,
        }
    }
    (added, modified, untracked)
}

fn place_name(kind: PlaceKind) -> &'static str {
    match kind {
        PlaceKind::Home => "Home",
        PlaceKind::Desktop => "Desktop",
        PlaceKind::Documents => "Documents",
        PlaceKind::Downloads => "Downloads",
        PlaceKind::Pictures => "Pictures",
        PlaceKind::Music => "Music",
        PlaceKind::Videos => "Videos",
    }
}

fn place_icon(kind: PlaceKind) -> &'static str {
    match kind {
        PlaceKind::Home => "home",
        PlaceKind::Desktop => "desktop",
        PlaceKind::Documents => "documents",
        PlaceKind::Downloads => "downloads",
        PlaceKind::Pictures => "pictures",
        PlaceKind::Music => "music",
        PlaceKind::Videos => "videos",
    }
}

fn parent_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    match normalized.rfind('/') {
        Some(0) => normalized[..1].to_owned(),
        Some(index) if index >= 2 && normalized.as_bytes()[index - 1] == b':' => {
            normalized[..index + 1].to_owned()
        }
        Some(index) => normalized[..index].to_owned(),
        None => String::new(),
    }
}

fn normalize_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

fn same_path(left: &str, right: &str) -> bool {
    normalize_path(left) == normalize_path(right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dae_core::fs::recents::RecentSource;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now_millis() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
    }

    fn recent(path: &str, kind: EntryKind) -> RecentItem {
        RecentItem {
            path: path.to_owned(),
            name: display_name_from_path(path),
            kind,
            source: RecentSource::Visited,
            accessed_at: now_millis(),
        }
    }

    #[test]
    fn a_recent_directory_points_at_its_parent() {
        let row = recent_row(&recent("C:/Users/me/Documents", EntryKind::Directory));
        assert_eq!(row.kind, "recent");
        assert_eq!(row.detail, "C:/Users/me");
        assert_eq!(row.icon, "folder");
        assert!(row.is_directory);
        assert_eq!(row.time_text, "Today");
    }

    #[test]
    fn a_recent_file_keeps_its_parent_and_file_icon() {
        let row = recent_row(&recent("C:/Users/me/note.txt", EntryKind::File));
        assert_eq!(row.icon, "file");
        assert!(!row.is_directory);
        assert_eq!(row.detail, "C:/Users/me");
    }

    #[test]
    fn a_drive_root_keeps_its_slash() {
        assert_eq!(parent_path("C:/Users"), "C:/");
        assert_eq!(parent_path("C:\\Users"), "C:/");
        assert_eq!(parent_path("C:/"), "C:/");
        assert_eq!(parent_path("/home/me"), "/home");
        assert_eq!(parent_path("/home"), "/");
    }

    #[test]
    fn the_path_comparison_ignores_separator_style() {
        assert!(same_path("C:/Users/me", "C:\\Users\\me"));
    }

    #[test]
    fn entries_are_counted_by_kind() {
        use dae_core::fs::git::GitEntryStatus;

        let entries = vec![
            GitEntryStatus {
                name: "a".to_owned(),
                kind: GitEntryStatusKind::Added,
            },
            GitEntryStatus {
                name: "b".to_owned(),
                kind: GitEntryStatusKind::Modified,
            },
            GitEntryStatus {
                name: "c".to_owned(),
                kind: GitEntryStatusKind::Untracked,
            },
        ];
        assert_eq!(count_entries(&entries), (1, 1, 1));
    }

    #[test]
    fn the_tag_widget_maps_one_definition_to_one_row() {
        let definitions = vec![tags::TagDefinition {
            id: "work".to_owned(),
            name: "Work".to_owned(),
            color: "#4c8dff".to_owned(),
        }];
        let mut counts = std::collections::HashMap::new();
        counts.insert("work".to_owned(), 3u64);
        let rows = tag_rows(definitions, &counts);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].section, SECTION_TAGS);
        assert_eq!(rows[0].kind, "tag");
        assert_eq!(rows[0].name, "Work");
        assert_eq!(rows[0].path, "Work");
        assert_eq!(rows[0].detail, "3 items");
        assert!(!rows[0].is_directory);
    }

    #[test]
    fn the_drive_widget_formats_free_and_total_space() {
        let rows = drive_rows(vec![sidebar::DiskVolume {
            mount_point: "C:\\".to_owned(),
            name: "System".to_owned(),
            file_system: "NTFS".to_owned(),
            total_bytes: 500 * 1024 * 1024 * 1024,
            available_bytes: 200 * 1024 * 1024 * 1024,
            is_removable: false,
            device: "C:\\".to_owned(),
            is_mounted: true,
            is_network: false,
            is_subst: false,
            is_dev_drive: false,
            state: String::new(),
            can_lock: false,
        }]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].section, SECTION_DRIVES);
        assert_eq!(rows[0].kind, "drive");
        assert_eq!(rows[0].name, "System");
        assert_eq!(rows[0].path, "C:\\");
        assert!(rows[0].detail.starts_with("NTFS · "));
        assert!(rows[0].detail.contains(" / "));
        assert!(rows[0].is_directory);
    }

    #[test]
    fn a_nameless_volume_falls_back_to_its_mount_point() {
        let rows = drive_rows(vec![sidebar::DiskVolume {
            mount_point: "E:\\".to_owned(),
            name: String::new(),
            file_system: "exFAT".to_owned(),
            total_bytes: 1024,
            available_bytes: 512,
            is_removable: true,
            device: "E:\\".to_owned(),
            is_mounted: true,
            is_network: false,
            is_subst: false,
            is_dev_drive: false,
            state: String::new(),
            can_lock: false,
        }]);
        assert_eq!(rows[0].name, "E:\\");
    }

    #[test]
    fn the_drive_widget_skips_unmounted_and_network_or_unsized_volumes() {
        let rows = drive_rows(vec![
            sidebar::DiskVolume {
                mount_point: String::new(),
                name: String::new(),
                file_system: "ntfs".to_owned(),
                total_bytes: 500 * 1024 * 1024 * 1024,
                available_bytes: 0,
                is_removable: false,
                device: "/dev/nvme0n1p3".to_owned(),
                is_mounted: false,
                is_network: false,
                is_subst: false,
                is_dev_drive: false,
                state: String::new(),
                can_lock: false,
            },
            sidebar::DiskVolume {
                mount_point: "/mnt/nfs".to_owned(),
                name: "data (nas)".to_owned(),
                file_system: "NFS".to_owned(),
                total_bytes: 0,
                available_bytes: 0,
                is_removable: false,
                device: "nas:/data".to_owned(),
                is_mounted: true,
                is_network: true,
                is_subst: false,
                is_dev_drive: false,
                state: String::new(),
                can_lock: false,
            },
            sidebar::DiskVolume {
                mount_point: "/run/user/1000/gvfs/mtp:host=Pixel".to_owned(),
                name: "Pixel".to_owned(),
                file_system: "MTP".to_owned(),
                total_bytes: 0,
                available_bytes: 0,
                is_removable: true,
                device: String::new(),
                is_mounted: true,
                is_network: false,
                is_subst: false,
                is_dev_drive: false,
                state: String::new(),
                can_lock: false,
            },
        ]);
        assert!(rows.is_empty());
    }

    #[test]
    fn rows_json_serializes_palette_fields() {
        let rows = tag_rows(
            vec![tags::TagDefinition {
                id: "work".to_owned(),
                name: "Work".to_owned(),
                color: "#4c8dff".to_owned(),
            }],
            &std::collections::HashMap::new(),
        );
        let parsed: Vec<serde_json::Value> =
            serde_json::from_str(&serialize_rows_json(&rows)).expect("valid json");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["kind"], "tag");
        assert_eq!(parsed[0]["name"], "Work");
        assert_eq!(parsed[0]["path"], "Work");
        assert_eq!(parsed[0]["isDir"], false);
    }
}
