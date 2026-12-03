//! Operation history model for `StatusCenter.qml`.
//!
//! `Workspace` records finished operations into a shared in-memory store and
//! exposes scalar `operationCount` and `operationsRevision` properties.
//! `StatusCenter.qml` binds `OperationModel` directly instead of serializing
//! and parsing `operationsJson` across the bridge on every finished operation.

use std::cmp::Reverse;
use std::sync::{Mutex, OnceLock};

use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, qobject};
use serde::{Deserialize, Serialize};

const ROLE_RECORD_ID: i32 = 0x0800;
const ROLE_KIND: i32 = 0x0801;
const ROLE_LABEL: i32 = 0x0802;
const ROLE_FINISHED: i32 = 0x0803;
const ROLE_STATUS: i32 = 0x0804;
const ROLE_DETAIL: i32 = 0x0805;
const ROLE_RETRYABLE: i32 = 0x0806;
const ROLE_ELEVATABLE: i32 = 0x0807;

/// One line of the status center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OperationRecord {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub started: u64,
    pub finished: u64,
    /// `ok`, `failed` or `cancelled`; a running operation is only ever on the
    /// progress row.
    pub status: String,
    pub detail: String,
    pub retryable: bool,
    /// The call arguments a retry needs, as JSON. Empty when not retryable.
    pub retry: String,
    /// Whether "retry with administrator rights" applies to this row.
    pub elevatable: bool,
}

#[derive(Default)]
struct OperationStore {
    revision: i32,
    records: Vec<OperationRecord>,
}

static STORE: OnceLock<Mutex<OperationStore>> = OnceLock::new();

fn store() -> &'static Mutex<OperationStore> {
    STORE.get_or_init(|| Mutex::new(OperationStore::default()))
}

/// Orders oldest-first `records` into newest-first display order, breaking
/// same-millisecond ties by placing the more recently appended record first.
fn newest_first(records: &[OperationRecord]) -> Vec<OperationRecord> {
    let mut ordered: Vec<OperationRecord> = records.iter().rev().cloned().collect();
    ordered.sort_by_key(|record| Reverse(record.finished));
    ordered
}

/// Publishes the latest operation history from `Workspace` and returns
/// `(count, revision)`.
pub(crate) fn publish_operations(records: &[OperationRecord]) -> (i32, i32) {
    let ordered = newest_first(records);
    let count = ordered.len().min(i32::MAX as usize) as i32;
    let mut guard = store().lock().expect("operation store poisoned");
    guard.records = ordered;
    guard.revision = guard.revision.wrapping_add(1);
    (count, guard.revision)
}

fn snapshot() -> (i32, Vec<OperationRecord>) {
    let guard = store().lock().expect("operation store poisoned");
    (guard.revision, guard.records.clone())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SyncPlan {
    NoChange,
    PrependHead,
    RotateRing,
    ResetAll,
}

fn plan_sync(current: &[OperationRecord], next: &[OperationRecord]) -> SyncPlan {
    if current == next {
        return SyncPlan::NoChange;
    }
    if next.len() == current.len() + 1 && next[1..] == current[..] {
        return SyncPlan::PrependHead;
    }
    if !current.is_empty()
        && next.len() == current.len()
        && next[1..] == current[..current.len() - 1]
    {
        return SyncPlan::RotateRing;
    }
    SyncPlan::ResetAll
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    /// Newest-first operation log model for `StatusCenter.qml`.
    #[derive(Default)]
    pub struct OperationModel {
        rows: Vec<OperationRecord>,
        revision: i32,
        count: i32,
    }

    impl QAbstractItemModel for OperationModel {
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
                ROLE_RECORD_ID => QVariant::from(&QString::from(row.id.as_str())),
                ROLE_KIND => QVariant::from(&QString::from(row.kind.as_str())),
                ROLE_LABEL => QVariant::from(&QString::from(row.label.as_str())),
                ROLE_FINISHED => QVariant::from(&(row.finished as f64)),
                ROLE_STATUS => QVariant::from(&QString::from(row.status.as_str())),
                ROLE_DETAIL => QVariant::from(&QString::from(row.detail.as_str())),
                ROLE_RETRYABLE => QVariant::from(&row.retryable),
                ROLE_ELEVATABLE => QVariant::from(&row.elevatable),
                _ => QVariant::default(),
            }
        }

        fn role_names(&self) -> QHash_i32_QByteArray {
            let mut roles = QHash_i32_QByteArray::default();
            roles.insert(ROLE_RECORD_ID, QByteArray::from("recordId"));
            roles.insert(ROLE_KIND, QByteArray::from("kind"));
            roles.insert(ROLE_LABEL, QByteArray::from("label"));
            roles.insert(ROLE_FINISHED, QByteArray::from("finished"));
            roles.insert(ROLE_STATUS, QByteArray::from("status"));
            roles.insert(ROLE_DETAIL, QByteArray::from("detail"));
            roles.insert(ROLE_RETRYABLE, QByteArray::from("retryable"));
            roles.insert(ROLE_ELEVATABLE, QByteArray::from("elevatable"));
            roles
        }

        fn set_data(&mut self, _index: &QModelIndex, _value: &QVariant, _role: i32) -> bool {
            false
        }
    }

    impl OperationModel {
        qproperty!("count", Member = count, Notify = count_changed);

        #[qsignal]
        fn count_changed(&mut self);

        /// Synchronizes with the latest snapshot published by `Workspace`.
        #[qslot]
        fn sync(&mut self) {
            let (revision, next_rows) = snapshot();
            if self.revision == revision {
                return;
            }
            self.revision = revision;

            match plan_sync(&self.rows, &next_rows) {
                SyncPlan::NoChange => return,
                SyncPlan::PrependHead => {
                    let parent = QModelIndex::default();
                    self.begin_insert_rows(&parent, 0, 0);
                    self.rows.insert(0, next_rows[0].clone());
                    self.end_insert_rows();
                }
                SyncPlan::RotateRing => {
                    let parent = QModelIndex::default();
                    let last = (self.rows.len() - 1) as i32;
                    self.begin_remove_rows(&parent, last, last);
                    self.rows.pop();
                    self.end_remove_rows();
                    self.begin_insert_rows(&parent, 0, 0);
                    self.rows.insert(0, next_rows[0].clone());
                    self.end_insert_rows();
                }
                SyncPlan::ResetAll => {
                    self.begin_reset_model();
                    self.rows = next_rows;
                    self.end_reset_model();
                }
            }

            let next_count = self.rows.len().min(i32::MAX as usize) as i32;
            if self.count != next_count {
                self.count = next_count;
                self.count_changed();
            }
        }
    }
}

pub use rows::OperationModel;

impl QmlElement for OperationModel {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "OperationModel";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, finished: u64) -> OperationRecord {
        OperationRecord {
            id: id.to_owned(),
            kind: "copy".to_owned(),
            label: id.to_owned(),
            started: finished,
            finished,
            status: "ok".to_owned(),
            detail: "Copied".to_owned(),
            retryable: false,
            retry: String::new(),
            elevatable: false,
        }
    }

    #[test]
    fn newest_first_orders_descending_and_breaks_same_ms_ties_newest_first() {
        let rows = vec![record("a", 100), record("b", 100), record("c", 200)];
        let ordered = newest_first(&rows);
        let ids: Vec<&str> = ordered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "b", "a"]);
    }

    #[test]
    fn sync_plan_detects_prepend_rotation_and_reset() {
        let old = vec![record("2", 200), record("1", 100)];
        assert_eq!(plan_sync(&old, &old), SyncPlan::NoChange);
        assert_eq!(
            plan_sync(&old, &[record("3", 300), record("2", 200), record("1", 100)]),
            SyncPlan::PrependHead
        );
        assert_eq!(
            plan_sync(&old, &[record("3", 300), record("2", 200)]),
            SyncPlan::RotateRing
        );
        assert_eq!(plan_sync(&old, &[]), SyncPlan::ResetAll);
    }
}
