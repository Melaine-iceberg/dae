#include "file_clipboard.h"

#include <QClipboard>
#include <QGuiApplication>
#include <QMimeData>
#include <QObject>
#include <QUrl>

#include <atomic>

namespace dae_qt {
namespace {

constexpr auto kUriList = "text/uri-list";
constexpr auto kGnomeCopiedFiles = "x-special/gnome-copied-files";
constexpr auto kKdeCutSelection = "application/x-kde-cutselection";

std::atomic<uint32_t> g_sequence{1};

void watch_changes(QClipboard* clipboard)
{
    static bool installed = false;
    if (installed || clipboard == nullptr)
        return;
    installed = true;
    QObject::connect(clipboard, &QClipboard::dataChanged, clipboard, []() {
        g_sequence.fetch_add(1, std::memory_order_relaxed);
    });
}

/// `file://` URIs, one per line, ignoring comments and blank lines. The CR of
/// a CRLF list is trimmed before decoding.
QStringList paths_from_uris(const QByteArray& data)
{
    QStringList paths;
    const QList<QByteArray> lines = data.split('\n');
    for (QByteArray line : lines) {
        line = line.trimmed();
        if (line.isEmpty() || line.startsWith('#'))
            continue;
        const QUrl url = QUrl::fromEncoded(line);
        if (!url.isLocalFile())
            continue;
        const QString path = url.toLocalFile();
        if (!path.isEmpty())
            paths.append(path);
    }
    return paths;
}

QByteArray uri_list(const QStringList& paths)
{
    QByteArray out;
    for (const QString& path : paths) {
        out += QUrl::fromLocalFile(path).toEncoded(QUrl::FullyEncoded);
        out += "\r\n";
    }
    return out;
}

QStringList local_urls(const QMimeData* mime)
{
    QStringList paths;
    if (mime == nullptr)
        return paths;
    for (const QUrl& url : mime->urls()) {
        if (url.isLocalFile())
            paths.append(url.toLocalFile());
    }
    return paths;
}

} // namespace

void dae_qt_write_file_clipboard(const QStringList& paths, bool cut)
{
    QClipboard* clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr)
        return;
    watch_changes(clipboard);

    auto* mime = new QMimeData;
    mime->setData(QString::fromLatin1(kUriList), uri_list(paths));

    // GNOME's marker owns the effect and repeats the list; KDE's separate
    // flag answers the other half of the same question.
    QByteArray gnome = cut ? "cut\n" : "copy\n";
    gnome += uri_list(paths);
    mime->setData(QString::fromLatin1(kGnomeCopiedFiles), gnome);
    mime->setData(QString::fromLatin1(kKdeCutSelection), cut ? "1" : "0");
    mime->setData(QStringLiteral("text/plain"), paths.join(u'\n').toUtf8());

    clipboard->setMimeData(mime, QClipboard::Clipboard);
    g_sequence.fetch_add(1, std::memory_order_relaxed);
}

FileClipboard dae_qt_read_file_clipboard()
{
    FileClipboard answer{};
    QClipboard* clipboard = QGuiApplication::clipboard();
    if (clipboard == nullptr)
        return answer;
    watch_changes(clipboard);

    const QMimeData* mime = clipboard->mimeData(QClipboard::Clipboard);
    if (mime == nullptr)
        return answer;

    QStringList paths;
    bool cut = false;

    if (mime->hasFormat(QString::fromLatin1(kGnomeCopiedFiles))) {
        const QByteArray data = mime->data(QString::fromLatin1(kGnomeCopiedFiles));
        cut = data.startsWith("cut");
        const qsizetype first_newline = data.indexOf('\n');
        paths = paths_from_uris(first_newline >= 0 ? data.mid(first_newline + 1) : QByteArray());
    }

    if (paths.isEmpty())
        paths = local_urls(mime);

    if (paths.isEmpty() && mime->hasFormat(QString::fromLatin1(kUriList))) {
        paths = paths_from_uris(mime->data(QString::fromLatin1(kUriList)));
    }

    if (!cut && mime->hasFormat(QString::fromLatin1(kKdeCutSelection))) {
        const QByteArray marker = mime->data(QString::fromLatin1(kKdeCutSelection)).trimmed();
        cut = marker == "1" || marker == "cut";
    }

    answer.paths.reserve(static_cast<std::size_t>(paths.size()));
    for (const QString& path : paths)
        answer.paths.push_back(path.toStdString());
    answer.cut = cut;
    return answer;
}

uint32_t dae_qt_clipboard_sequence()
{
    if (QClipboard* clipboard = QGuiApplication::clipboard())
        watch_changes(clipboard);
    return g_sequence.load(std::memory_order_relaxed);
}

} // namespace dae_qt
