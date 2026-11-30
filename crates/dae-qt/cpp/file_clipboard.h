// The freedesktop file clipboard.
//
// `text/uri-list` is the lowest common denominator; GNOME and KDE add their
// own effect marker so a paste knows a cut from a copy. Qt owns the selection
// on X11 and the data source on Wayland, which is why this lives next to the
// event loop instead of in `dae-core`.

#pragma once

#include <QStringList>
#include <cstdint>

#include "rust/cxx.h"

#include "dae-qt/src/file_clipboard.rs.h"

namespace dae_qt {

/// Replaces the clipboard with a local-file list and the matching effect.
void dae_qt_write_file_clipboard(const QStringList& paths, bool cut);

/// The clipboard's local files, or an empty list when it holds none.
FileClipboard dae_qt_read_file_clipboard();

/// Increases whenever the clipboard changes, including our own writes.
uint32_t dae_qt_clipboard_sequence();

inline void dae_qt_write_file_clipboard_rs(rust::Slice<const rust::String> paths, bool cut)
{
    QStringList list;
    list.reserve(static_cast<qsizetype>(paths.size()));
    for (const rust::String& path : paths) {
        list.append(QString::fromUtf8(path.data(), static_cast<qsizetype>(path.size())));
    }
    dae_qt_write_file_clipboard(list, cut);
}

inline FileClipboard dae_qt_read_file_clipboard_rs()
{
    return dae_qt_read_file_clipboard();
}

inline uint32_t dae_qt_clipboard_sequence_rs()
{
    return dae_qt_clipboard_sequence();
}

} // namespace dae_qt
