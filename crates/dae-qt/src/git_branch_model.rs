//! The Git branch dropdown's flattened model (`GitPanel.qml`).
//!
//! Previously `GitPanel.qml` rebuilt a fresh JS array twice on every property
//! notification (`branchRows()` and `rowsHeight()`), mixing section headers,
//! empty placeholders and branch items into one monolithic delegate. Keeping
//! the flattened list in a `QAbstractListModel` lets `GitPanel.qml` bind a
//! `ListView` with `DelegateChooser` and `reuseItems: true`, while preserving
//! O(1) height calculation via `preferredHeight`.

use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, qobject};

const ROLE_KIND: i32 = 0x0700;
const ROLE_NAME: i32 = 0x0701;
const ROLE_REMOTE: i32 = 0x0702;
const ROLE_CURRENT: i32 = 0x0703;

const SECTION_ROW_HEIGHT: i32 = 22;
const BRANCH_ROW_HEIGHT: i32 = 26;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BranchRowKind {
    Section,
    Empty,
    Branch,
}

impl BranchRowKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Empty => "empty",
            Self::Branch => "branch",
        }
    }

    fn row_height(self) -> i32 {
        match self {
            Self::Branch => BRANCH_ROW_HEIGHT,
            Self::Section | Self::Empty => SECTION_ROW_HEIGHT,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct BranchRow {
    kind: BranchRowKind,
    name: String,
    remote: bool,
    current: bool,
}

fn build_rows(
    has_repo: bool,
    local: &[String],
    remote: &[String],
    current: &str,
) -> (Vec<BranchRow>, i32) {
    if !has_repo {
        return (Vec::new(), 0);
    }

    let mut rows = Vec::with_capacity(local.len() + remote.len() + 3);
    rows.push(BranchRow {
        kind: BranchRowKind::Section,
        name: "local".to_owned(),
        remote: false,
        current: false,
    });
    if local.is_empty() {
        rows.push(BranchRow {
            kind: BranchRowKind::Empty,
            name: "local".to_owned(),
            remote: false,
            current: false,
        });
    } else {
        for name in local {
            rows.push(BranchRow {
                kind: BranchRowKind::Branch,
                current: name == current,
                name: name.clone(),
                remote: false,
            });
        }
    }

    if !remote.is_empty() {
        rows.push(BranchRow {
            kind: BranchRowKind::Section,
            name: "remote".to_owned(),
            remote: true,
            current: false,
        });
        for name in remote {
            rows.push(BranchRow {
                kind: BranchRowKind::Branch,
                name: name.clone(),
                remote: true,
                current: false,
            });
        }
    }

    let height = rows.iter().map(|row| row.kind.row_height()).sum();
    (rows, height)
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    /// Flattened branch list (`section` / `empty` / `branch`) for `GitPanel.qml`.
    #[derive(Default)]
    pub struct GitBranchModel {
        rows: Vec<BranchRow>,
        count: i32,
        preferred_height: i32,
    }

    impl QAbstractItemModel for GitBranchModel {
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
                self.rows.len().min(i32::MAX as usize) as i32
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
                ROLE_KIND => QVariant::from(&QString::from(row.kind.as_str())),
                ROLE_NAME => QVariant::from(&QString::from(row.name.as_str())),
                ROLE_REMOTE => QVariant::from(&row.remote),
                ROLE_CURRENT => QVariant::from(&row.current),
                _ => QVariant::default(),
            }
        }

        fn role_names(&self) -> QHash_i32_QByteArray {
            let mut roles = QHash_i32_QByteArray::default();
            roles.insert(ROLE_KIND, QByteArray::from("kind"));
            roles.insert(ROLE_NAME, QByteArray::from("name"));
            roles.insert(ROLE_REMOTE, QByteArray::from("remote"));
            roles.insert(ROLE_CURRENT, QByteArray::from("current"));
            roles
        }

        fn set_data(&mut self, _index: &QModelIndex, _value: &QVariant, _role: i32) -> bool {
            false
        }
    }

    impl GitBranchModel {
        qproperty!("count", Member = count, Notify = count_changed);
        qproperty!(
            "preferredHeight",
            Member = preferred_height,
            Notify = preferred_height_changed
        );

        #[qsignal]
        fn count_changed(&mut self);
        #[qsignal]
        fn preferred_height_changed(&mut self);

        /// Replaces or updates the flattened branch list from the active listing's
        /// Git properties, skipping resets when nothing changed or when only the
        /// `current` highlight moved.
        #[qslot]
        fn sync(
            &mut self,
            has_repo: bool,
            local: Vec<String>,
            remote: Vec<String>,
            current: String,
        ) {
            let (next_rows, next_height) = build_rows(has_repo, &local, &remote, &current);
            if next_rows == self.rows {
                return;
            }

            if next_rows.len() == self.rows.len()
                && next_rows.iter().zip(self.rows.iter()).all(|(next, prev)| {
                    next.kind == prev.kind
                        && next.name == prev.name
                        && next.remote == prev.remote
                })
            {
                let mut changed: Option<(usize, usize)> = None;
                for (index, next) in next_rows.into_iter().enumerate() {
                    if self.rows[index].current != next.current {
                        self.rows[index].current = next.current;
                        changed = Some(match changed {
                            Some((first, _)) => (first, index),
                            None => (index, index),
                        });
                    }
                }
                if let Some((first, last)) = changed {
                    let parent = QModelIndex::default();
                    let top = self.index(first as i32, 0, &parent);
                    let bottom = self.index(last as i32, 0, &parent);
                    self.data_changed(&top, &bottom);
                }
                return;
            }

            let next_count = next_rows.len().min(i32::MAX as usize) as i32;
            self.begin_reset_model();
            self.rows = next_rows;
            self.end_reset_model();

            if self.count != next_count {
                self.count = next_count;
                self.count_changed();
            }
            if self.preferred_height != next_height {
                self.preferred_height = next_height;
                self.preferred_height_changed();
            }
        }
    }
}

pub use rows::GitBranchModel;

impl QmlElement for GitBranchModel {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "GitBranchModel";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_repo_yields_empty_rows_and_zero_height() {
        let (rows, height) = build_rows(false, &["main".into()], &[], "main");
        assert!(rows.is_empty());
        assert_eq!(height, 0);
    }

    #[test]
    fn empty_local_branches_show_section_and_empty_row() {
        let (rows, height) = build_rows(true, &[], &[], "");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind.as_str(), "section");
        assert_eq!(rows[0].name, "local");
        assert_eq!(rows[1].kind.as_str(), "empty");
        assert_eq!(rows[1].name, "local");
        assert_eq!(height, SECTION_ROW_HEIGHT * 2);
    }

    #[test]
    fn local_and_remote_branches_preserve_sections_current_flag_and_height() {
        let local = vec!["main".into(), "feat/step5".into()];
        let remote = vec!["origin/main".into()];
        let (rows, height) = build_rows(true, &local, &remote, "feat/step5");
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].kind.as_str(), "section");
        assert_eq!(rows[1].name, "main");
        assert!(!rows[1].current);
        assert_eq!(rows[2].name, "feat/step5");
        assert!(rows[2].current);
        assert_eq!(rows[3].kind.as_str(), "section");
        assert_eq!(rows[3].name, "remote");
        assert_eq!(rows[4].name, "origin/main");
        assert!(rows[4].remote);
        assert_eq!(height, SECTION_ROW_HEIGHT * 2 + BRANCH_ROW_HEIGHT * 3);
    }
}
