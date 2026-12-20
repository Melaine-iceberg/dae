// Qt layout-change helpers for the directory model.
//
// The bridge (qtbridge 0.4.1) exposes beginInsertRows / beginResetModel but not
// layoutAboutToBeChanged / layoutChanged or changePersistentIndexList. The
// model's re-sorts want the layout path so QML keeps its delegates and
// persistent indexes while rows change order; these inline entry points wrap
// the missing Qt calls.

#pragma once

#include <QtCore/QAbstractItemModel>
#include <QtCore/QMetaObject>
#include <QtCore/QModelIndex>
#include <QtCore/QPersistentModelIndex>

#include <cstddef>
#include <cstdint>

#include "rust/cxx.h"

namespace dae_qt {

// The Qt methods below are protected on QAbstractItemModel. A using
// declaration in a derived type makes their member-function pointers
// accessible on the base pointer the bridge hands us.
struct ModelAccess : QAbstractItemModel
{
    using QAbstractItemModel::persistentIndexList;
    using QAbstractItemModel::changePersistentIndexList;
    using QAbstractItemModel::createIndex;
};

namespace model_layout_detail {

inline QModelIndexList& savedIndexes()
{
    static thread_local QModelIndexList indexes;
    return indexes;
}

inline QPersistentModelIndex& probeIndex()
{
    static thread_local QPersistentModelIndex index;
    return index;
}

} // namespace model_layout_detail

/// Emits layoutAboutToBeChanged and records the persistent indexes the view or
/// proxy holds, so the caller can remap them after reordering the rows.
inline void dae_qt_model_layout_begin_rs(std::size_t modelPtr)
{
    auto* model = reinterpret_cast<QAbstractItemModel*>(modelPtr);
    auto& saved = model_layout_detail::savedIndexes();
    saved.clear();
    if (!model)
        return;
    model->layoutAboutToBeChanged(QList<QPersistentModelIndex>(),
                                  QAbstractItemModel::VerticalSortHint);
    const auto list = &ModelAccess::persistentIndexList;
    saved = (model->*list)();
}

/// Remaps every persistent index from its old row through `oldToNew` and emits
/// layoutChanged. A row outside the permutation is invalidated rather than
/// left pointing at an unrelated row.
inline void dae_qt_model_layout_end_rs(std::size_t modelPtr,
                                       rust::Slice<const std::uint32_t> oldToNew)
{
    auto* model = reinterpret_cast<QAbstractItemModel*>(modelPtr);
    auto& oldIndexes = model_layout_detail::savedIndexes();
    if (!model) {
        oldIndexes.clear();
        return;
    }

    // The model is a flat list: every parent is invalid and createIndex is
    // the protected non-virtual index constructor. Calling the proxy's virtual
    // index()/parent() here would re-enter the Rust model while the callback
    // that owns this layout change still holds its mutable borrow.
    const auto makeIndex = static_cast<QModelIndex (QAbstractItemModel::*)(
        int, int, quintptr) const>(&ModelAccess::createIndex);
    QModelIndexList newIndexes;
    newIndexes.reserve(oldIndexes.size());
    const auto* mapping = oldToNew.data();
    const std::size_t len = oldToNew.size();
    for (const QModelIndex& old : oldIndexes) {
        const int row = old.row();
        if (row >= 0 && std::size_t(row) < len && mapping[row] < len) {
            newIndexes.append(
                (model->*makeIndex)(int(mapping[row]), old.column(), old.internalId()));
        } else {
            newIndexes.append(QModelIndex());
        }
    }
    const auto change = &ModelAccess::changePersistentIndexList;
    (model->*change)(oldIndexes, newIndexes);
    oldIndexes.clear();
    // QQmlDelegateModel's layoutChanged handler calls model->index(), which
    // re-enters Rust while the callback that triggered this sort still holds
    // the model's mutable borrow. Deliver layoutChanged from the event loop
    // once that borrow is gone; Qt's persistent indexes were already remapped
    // above, and the queued call is context-bound so a deleted model drops it.
    QMetaObject::invokeMethod(
        model,
        [model]() {
            model->layoutChanged(QList<QPersistentModelIndex>(),
                                 QAbstractItemModel::VerticalSortHint);
        },
        Qt::QueuedConnection);
}

/// Test seam: keep a persistent index for `row` across a layout change.
inline void dae_qt_model_layout_probe_capture_rs(std::size_t modelPtr, int row)
{
    auto* model = reinterpret_cast<QAbstractItemModel*>(modelPtr);
    if (!model) {
        model_layout_detail::probeIndex() = QPersistentModelIndex();
        return;
    }
    model_layout_detail::probeIndex() = QPersistentModelIndex(model->index(row, 0));
}

/// Test seam: the row the captured persistent index points at now, or -1.
inline int dae_qt_model_layout_probe_row_rs()
{
    const QPersistentModelIndex& index = model_layout_detail::probeIndex();
    return index.isValid() ? index.row() : -1;
}

} // namespace dae_qt
