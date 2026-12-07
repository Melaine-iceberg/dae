// The system clipboard's text and non-file payload bridge.
//
// The Qt shell has no binding for `QClipboard`, and the file list the shell
// already writes is a different format: `CF_HDROP`/`text/uri-list` carries
// entries, "复制路径" carries one string that a chat window or a terminal is
// expected to paste. We also read clipboard images (PNG-encoded) and plain text
// when pasting into a local folder without a file list on the clipboard.

#pragma once

#include <QByteArray>
#include <QString>
#include <cstdint>

#include "rust/cxx.h"

namespace dae_qt {

/// Replaces the clipboard's text and, where the platform has a separate
/// selection buffer (X11), that too — a middle-click paste should show the
/// same path. An empty string clears the clipboard rather than leaving the
/// previous contents behind.
void dae_qt_set_clipboard_text(const QString& text);

/// Returns true when the system clipboard currently holds a non-file image or
/// non-empty plain text suitable for pasting into a folder as a new file.
bool dae_qt_clipboard_has_payload();

/// Reads a pasteable non-file clipboard payload (`1` = PNG image bytes,
/// `2` = UTF-8 text bytes, `0` = none / file URLs already present).
uint8_t dae_qt_read_clipboard_payload(QByteArray& out);

inline void dae_qt_set_clipboard_text_rs(rust::Str text)
{
    dae_qt_set_clipboard_text(
        QString::fromUtf8(text.data(), static_cast<qsizetype>(text.size())));
}

inline uint8_t dae_qt_read_clipboard_payload_rs(rust::Vec<uint8_t>& out)
{
    QByteArray bytes;
    const uint8_t kind = dae_qt_read_clipboard_payload(bytes);
    out.clear();
    if (kind != 0 && !bytes.isEmpty()) {
        out.reserve(static_cast<size_t>(bytes.size()));
        for (const char ch : bytes) {
            out.push_back(static_cast<uint8_t>(ch));
        }
    }
    return kind;
}

} // namespace dae_qt
