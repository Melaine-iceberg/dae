// Runs `qml/cost-probe.qml` with the product's glyph raster provider and
// measures CPU time, wall time and process memory around the scrolling phase.
// GPU dedicated memory is sampled by `run-cost.ps1` via the Windows GPU
// Process Memory counters while this process is alive.

#include <QColor>
#include <QCoreApplication>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QGuiApplication>
#include <QHash>
#include <QImage>
#include <QJsonDocument>
#include <QJsonObject>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickImageProvider>
#include <QQuickWindow>
#include <QStringList>
#include <QTextStream>
#include <QUrl>
#include <QUrlQuery>
#include <QVariantMap>

#include "material_marks.h"

#ifdef Q_OS_WIN
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <psapi.h>
#endif

namespace {

QString arg(const QStringList& args, const QString& name, const QString& fallback)
{
    const int index = args.indexOf(name);
    return index >= 0 && index + 1 < args.size() ? args.at(index + 1) : fallback;
}

QString markJson()
{
    QFile file(QStringLiteral(":/qt/qml/dae/qml/material-marks.json"));
    if (!file.open(QIODevice::ReadOnly))
        return QStringLiteral("{}");
    return QString::fromUtf8(file.readAll());
}

/// The same provider contract `GlyphImageProvider` implements in the shell,
/// reduced to the request parsing and per-URL image cache the benchmark needs.
class BenchGlyphProvider : public QQuickImageProvider
{
public:
    BenchGlyphProvider()
        : QQuickImageProvider(QQuickImageProvider::Image)
    {
    }

    QImage requestImage(const QString& id, QSize* size,
                        const QSize& requestedSize) override
    {
        if (const auto it = m_cache.constFind(id); it != m_cache.constEnd()) {
            if (size)
                *size = it->size();
            return *it;
        }

        const int queryStart = id.indexOf(QLatin1Char('?'));
        const QString kind = queryStart >= 0 ? id.left(queryStart) : id;
        const QUrlQuery query(queryStart >= 0 ? id.mid(queryStart + 1) : QString());
        int edge = requestedSize.isValid()
            ? qMax(requestedSize.width(), requestedSize.height())
            : 0;
        if (edge <= 0)
            edge = query.queryItemValue(QStringLiteral("size")).toInt();
        edge = qBound(8, edge, 128);
        const int dp = qBound(8, query.queryItemValue(QStringLiteral("dp")).toInt(), 128);
        const QColor ink(QStringLiteral("#")
                         + query.queryItemValue(QStringLiteral("ink"), QUrl::FullyDecoded));
        const qreal wash = qBound(
            0.0, query.queryItemValue(QStringLiteral("wash")).toDouble(), 1.0);
        const QImage image = dae_qt::renderMaterialMark(
            kind, edge, dp, ink.isValid() ? ink : QColor(0x6b, 0x6d, 0x72), wash);
        m_cache.insert(id, image);
        if (size)
            *size = image.size();
        return image;
    }

private:
    QHash<QString, QImage> m_cache;
};

qint64 processCpuTicks()
{
#ifdef Q_OS_WIN
    FILETIME created, exited, kernel, user;
    if (!GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel, &user))
        return 0;
    const auto value = [](const FILETIME& time) -> quint64 {
        return (quint64(time.dwHighDateTime) << 32) | time.dwLowDateTime;
    };
    return static_cast<qint64>(value(kernel) + value(user));
#else
    return 0;
#endif
}

struct Memory {
    qint64 workingSet = 0;
    qint64 privateBytes = 0;
    qint64 peakWorkingSet = 0;
};

Memory memoryNow()
{
    Memory memory;
#ifdef Q_OS_WIN
    PROCESS_MEMORY_COUNTERS_EX counters{};
    counters.cb = sizeof(counters);
    if (GetProcessMemoryInfo(GetCurrentProcess(),
                             reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters),
                             sizeof(counters))) {
        memory.workingSet = static_cast<qint64>(counters.WorkingSetSize);
        memory.privateBytes = static_cast<qint64>(counters.PrivateUsage);
        memory.peakWorkingSet = static_cast<qint64>(counters.PeakWorkingSetSize);
    }
#endif
    return memory;
}

} // namespace

int main(int argc, char** argv)
{
    QGuiApplication app(argc, argv);
    const QStringList args = QCoreApplication::arguments();

    const QString qmlPath = arg(args, "--qml", QStringLiteral("qml/cost-probe.qml"));
    const QString mode = arg(args, "--mode", QStringLiteral("image"));
    const QString view = arg(args, "--view", QStringLiteral("list"));
    const QString mark = arg(args, "--mark", QStringLiteral("file"));
    const QString renderer = arg(args, "--renderer", QStringLiteral("geometry"));
    const double seconds = arg(args, "--seconds", QStringLiteral("6")).toDouble();
    const double settleMs = arg(args, "--settle", QStringLiteral("1200")).toDouble();
    const int cacheBuffer = arg(args, "--cache", QStringLiteral("2600")).toInt();
    const QString outPath = arg(args, "--out", QString());

    QQmlApplicationEngine engine;
    engine.addImageProvider(QStringLiteral("glyph"), new BenchGlyphProvider());
    engine.rootContext()->setContextProperty(QStringLiteral("probeMode"), mode);
    engine.rootContext()->setContextProperty(QStringLiteral("probeView"), view);
    engine.rootContext()->setContextProperty(QStringLiteral("probeMark"), mark);
    engine.rootContext()->setContextProperty(QStringLiteral("probeRenderer"), renderer);
    engine.rootContext()->setContextProperty(QStringLiteral("probeSeconds"), seconds);
    engine.rootContext()->setContextProperty(QStringLiteral("probeSettleMs"), settleMs);
    engine.rootContext()->setContextProperty(QStringLiteral("probeCacheBuffer"), cacheBuffer);
    engine.rootContext()->setContextProperty(QStringLiteral("probeMarks"), markJson());

    engine.load(QUrl::fromLocalFile(QDir::current().absoluteFilePath(qmlPath)));
    if (engine.rootObjects().isEmpty()) {
        std::fprintf(stderr, "cost_probe: failed to load %s\n", qPrintable(qmlPath));
        return 1;
    }

    auto* window = qobject_cast<QQuickWindow*>(engine.rootObjects().constFirst());
    if (!window) {
        std::fprintf(stderr, "cost_probe: root is not a Window\n");
        return 1;
    }

    QElapsedTimer wall;
    wall.start();
    qint64 cpuAtFirstFrame = -1;
    qint64 cpuScrollStart = -1;
    qint64 cpuScrollEnd = -1;
    qint64 wallScrollStartNs = 0;
    qint64 wallScrollEndNs = 0;
    qint64 cpuAtFirstScrollFrame = -1;

    QObject::connect(
        window, &QQuickWindow::frameSwapped, &app,
        [&] {
            const qint64 cpu = processCpuTicks();
            if (cpuAtFirstFrame < 0)
                cpuAtFirstFrame = cpu;
            const QString phase = window->property("phase").toString();
            if (phase == QLatin1String("scroll")) {
                if (cpuScrollStart < 0) {
                    cpuScrollStart = cpu;
                    wallScrollStartNs = wall.nsecsElapsed();
                }
                cpuAtFirstScrollFrame = cpu;
            } else if (phase == QLatin1String("done")) {
                if (cpuScrollEnd < 0 && cpuScrollStart >= 0) {
                    cpuScrollEnd = cpu;
                    wallScrollEndNs = wall.nsecsElapsed();
                }
            }
        },
        Qt::QueuedConnection);

    app.exec();

    if (cpuScrollStart >= 0 && cpuScrollEnd < 0) {
        cpuScrollEnd = processCpuTicks();
        wallScrollEndNs = wall.nsecsElapsed();
    }

    QVariantMap report;
    const QVariant reportValue = window->property("report");
    if (reportValue.canConvert<QVariantMap>())
        report = reportValue.toMap();

    const Memory memory = memoryNow();
    report.insert(QStringLiteral("mode"), mode);
    report.insert(QStringLiteral("view"), view);
    report.insert(QStringLiteral("mark"), mark);
    report.insert(QStringLiteral("renderer"), renderer);
    report.insert(QStringLiteral("seconds"), seconds);
    report.insert(QStringLiteral("cpuTotalMs"), double(processCpuTicks()) / 10000.0);
    report.insert(QStringLiteral("cpuFirstFrameMs"),
                  cpuAtFirstFrame >= 0 ? double(cpuAtFirstFrame) / 10000.0 : -1.0);
    report.insert(QStringLiteral("cpuScrollMs"),
                  cpuScrollStart >= 0 && cpuScrollEnd >= 0
                      ? double(cpuScrollEnd - cpuScrollStart) / 10000.0
                      : -1.0);
    report.insert(QStringLiteral("wallScrollMs"),
                  wallScrollEndNs > wallScrollStartNs
                      ? double(wallScrollEndNs - wallScrollStartNs) / 1e6
                      : 0.0);
    report.insert(QStringLiteral("workingSetMB"), double(memory.workingSet) / (1024.0 * 1024.0));
    report.insert(QStringLiteral("privateMB"), double(memory.privateBytes) / (1024.0 * 1024.0));
    report.insert(QStringLiteral("peakWorkingSetMB"),
                  double(memory.peakWorkingSet) / (1024.0 * 1024.0));

    const QByteArray json = QJsonDocument(QJsonObject::fromVariantMap(report))
                                .toJson(QJsonDocument::Compact);
    if (!outPath.isEmpty()) {
        QFile out(outPath);
        if (out.open(QIODevice::WriteOnly)) {
            out.write(QJsonDocument(QJsonObject::fromVariantMap(report))
                          .toJson(QJsonDocument::Indented));
            out.close();
        }
    }
    std::printf("%s\n", json.constData());
    return 0;
}
