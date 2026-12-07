#include "clipboard.h"

#include <QBuffer>
#include <QClipboard>
#include <QGuiApplication>
#include <QImage>
#include <QIODevice>
#include <QMimeData>
#include <QUrl>

namespace dae_qt {
namespace {

bool has_local_file_urls(const QMimeData* mime)
{
    if (mime == nullptr || !mime->hasUrls()) {
        return false;
    }
    for (const QUrl& url : mime->urls()) {
        if (url.isLocalFile()) {
            return true;
        }
    }
    return false;
}

} // namespace

void dae_qt_set_clipboard_text(const QString& text)
{
    QClipboard* clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr) {
        return;
    }

    clipboard->setText(text, QClipboard::Clipboard);
    // X11 keeps the selection buffer next to the clipboard; a middle-click
    // paste reads the former. Everywhere else `supportsSelection()` is false.
    if (clipboard->supportsSelection()) {
        clipboard->setText(text, QClipboard::Selection);
    }
}

bool dae_qt_clipboard_has_payload()
{
    const QClipboard* clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr) {
        return false;
    }
    const QMimeData* mime = clipboard->mimeData(QClipboard::Clipboard);
    if (mime == nullptr || has_local_file_urls(mime)) {
        return false;
    }
    if (mime->hasImage()) {
        return true;
    }
    return mime->hasText() && !clipboard->text(QClipboard::Clipboard).isEmpty();
}

uint8_t dae_qt_read_clipboard_payload(QByteArray& out)
{
    out.clear();
    const QClipboard* clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr) {
        return 0;
    }
    const QMimeData* mime = clipboard->mimeData(QClipboard::Clipboard);
    if (mime == nullptr || has_local_file_urls(mime)) {
        return 0;
    }

    if (mime->hasImage()) {
        const QImage image = clipboard->image(QClipboard::Clipboard);
        if (!image.isNull()) {
            QBuffer buffer(&out);
            if (buffer.open(QIODevice::WriteOnly) && image.save(&buffer, "PNG") && !out.isEmpty()) {
                return 1;
            }
            out.clear();
        }
    }

    if (mime->hasText()) {
        const QString text = clipboard->text(QClipboard::Clipboard);
        if (!text.isEmpty()) {
            out = text.toUtf8();
            if (!out.isEmpty()) {
                return 2;
            }
        }
    }
    return 0;
}

} // namespace dae_qt
