// Renders the current `material://` reference rasters through the product's
// own `renderMaterialMark`, so the QML Shape probe is compared against the
// pixels the shell ships, not against a second rasterizer.
//
// Output is raw RGB over white (8-byte little-endian header, then w*h*3
// bytes) plus a manifest JSON. `check.mjs` reads both; the C++ side does no
// image-codec round trip.

#include <QColor>
#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QPainter>
#include <QPainterPath>
#include <QStringList>
#include <QTextStream>

#include "material_marks.h"

#include <algorithm>
#include <cstdio>

namespace {

QString argument(const QStringList& args, const QString& name,
                 const QString& fallback)
{
    const int index = args.indexOf(name);
    if (index >= 0 && index + 1 < args.size())
        return args.at(index + 1);
    return fallback;
}

QByteArray rawRgbOverWhite(const QImage& source)
{
    QImage composed(source.size(), QImage::Format_RGB888);
    composed.fill(Qt::white);
    {
        QPainter painter(&composed);
        painter.drawImage(0, 0, source);
    }
    QByteArray bytes;
    bytes.reserve(8 + composed.width() * composed.height() * 3);
    const quint32 width = static_cast<quint32>(composed.width());
    const quint32 height = static_cast<quint32>(composed.height());
    for (int shift = 0; shift < 32; shift += 8)
        bytes.append(static_cast<char>((width >> shift) & 0xff));
    for (int shift = 0; shift < 32; shift += 8)
        bytes.append(static_cast<char>((height >> shift) & 0xff));
    for (int y = 0; y < composed.height(); ++y)
        bytes.append(reinterpret_cast<const char*>(composed.constScanLine(y)),
                     composed.width() * 3);
    return bytes;
}


QImage scanFill(const QString& kind, Qt::FillRule rule)
{
    const QImage blank(256, 256, QImage::Format_ARGB32_Premultiplied);
    QImage image = blank;
    image.fill(Qt::transparent);
    QPainterPath path = dae_qt::materialMarkPath(kind);
    if (path.isEmpty())
        return image;
    path.setFillRule(rule);
    const qreal grid = dae_qt::materialMarkGrid(kind);
    QPainter painter(&image);
    painter.setRenderHint(QPainter::Antialiasing, true);
    painter.scale(256.0 / grid, 256.0 / grid);
    if (grid == 960.0)
        painter.translate(0, grid);
    painter.setPen(Qt::NoPen);
    painter.setBrush(QColor(0, 0, 0));
    painter.drawPath(path);
    return image;
}

int scanFillRules(const QString& outDir)
{
    QFile json(QStringLiteral(":/qt/qml/dae/qml/material-marks.json"));
    if (!json.open(QIODevice::ReadOnly)) {
        std::fprintf(stderr, "raster_probe: cannot read mark table\n");
        return 1;
    }
    const QJsonObject table = QJsonDocument::fromJson(json.readAll()).object();
    QJsonArray entries;
    QStringList kinds;
    for (auto it = table.begin(); it != table.end(); ++it) {
        if (!it.key().startsWith(QLatin1Char('_')))
            kinds.append(it.key());
    }
    kinds.sort();
    for (const QString& kind : kinds) {
        const QImage winding = scanFill(kind, Qt::WindingFill);
        const QImage oddEven = scanFill(kind, Qt::OddEvenFill);
        int diffPixels = 0;
        double windingArea = 0;
        double oddEvenArea = 0;
        for (int y = 0; y < winding.height(); ++y) {
            for (int x = 0; x < winding.width(); ++x) {
                const int wa = qAlpha(winding.pixel(x, y));
                const int oa = qAlpha(oddEven.pixel(x, y));
                if (qAbs(wa - oa) > 8)
                    ++diffPixels;
                windingArea += wa / 255.0;
                oddEvenArea += oa / 255.0;
            }
        }
        QJsonObject entry;
        entry.insert(QStringLiteral("kind"), kind);
        entry.insert(QStringLiteral("diffPixels"), diffPixels);
        entry.insert(QStringLiteral("windingArea"), windingArea);
        entry.insert(QStringLiteral("oddEvenArea"), oddEvenArea);
        entries.append(entry);
        if (diffPixels > 0)
            std::printf("%-16s diff=%d winding=%.1f oddEven=%.1f\n",
                        qPrintable(kind), diffPixels, windingArea, oddEvenArea);
    }
    QDir dir(outDir);
    dir.mkpath(QStringLiteral("."));
    QFile out(dir.filePath(QStringLiteral("fill-scan.json")));
    if (!out.open(QIODevice::WriteOnly))
        return 1;
    out.write(QJsonDocument(entries).toJson(QJsonDocument::Indented));
    std::printf("raster_probe: scanned %d marks, wrote %s\n",
                static_cast<int>(entries.size()),
                qPrintable(out.fileName()));
    return 0;
}

} // namespace

int main(int argc, char** argv)
{
    QGuiApplication app(argc, argv);
    const QStringList args = QCoreApplication::arguments();

    const QString outDir = argument(args, "--out", "out/raster");
    const QString marksArg = argument(
        args, "--marks",
        "folder,chevron,file,gear,info,search,home,tag,windowClose,filePage");
    const QString sizesArg = argument(args, "--sizes", "8,12,16,28");
    const QString dprsArg = argument(args, "--dprs", "1,1.25,1.5");
    const QString inkArg = argument(args, "--ink", "202020");
    const qreal wash = argument(args, "--wash", "0.30").toDouble();
    const int overrideEdge = argument(args, "--edge", "").toInt();

    if (args.contains(QStringLiteral("--scan-fill")))
        return scanFillRules(outDir);

    QDir dir(outDir);
    if (!dir.mkpath(QStringLiteral("."))) {
        std::fprintf(stderr, "raster_probe: cannot create %s\n", qPrintable(outDir));
        return 1;
    }

    const QColor ink(QStringLiteral("#") + inkArg);
    const QStringList marks = marksArg.split(QLatin1Char(','), Qt::SkipEmptyParts);
    const QStringList sizes = sizesArg.split(QLatin1Char(','), Qt::SkipEmptyParts);
    const QStringList dprs = dprsArg.split(QLatin1Char(','), Qt::SkipEmptyParts);

    QJsonArray entries;
    for (const QString& mark : marks) {
        for (const QString& sizeText : sizes) {
            const int dp = std::max(8, sizeText.toInt());
            for (const QString& dprText : dprs) {
                const qreal dpr = dprText.toDouble();
                const int edge = std::max(8, int(std::lround(dp * dpr)));
                const int renderedEdge = overrideEdge > 0 ? overrideEdge : edge;
                const QImage image = dae_qt::renderMaterialMark(
                    mark, renderedEdge, dp, ink, wash);
                if (image.isNull()) {
                    std::fprintf(stderr, "raster_probe: empty %s\n", qPrintable(mark));
                    return 1;
                }
                const QString name = QStringLiteral("%1-dp%2-w%3.rgb")
                                         .arg(mark)
                                         .arg(dp)
                                         .arg(renderedEdge);
                QFile file(dir.filePath(name));
                if (!file.open(QIODevice::WriteOnly)) {
                    std::fprintf(stderr, "raster_probe: cannot write %s\n",
                                 qPrintable(file.fileName()));
                    return 1;
                }
                file.write(rawRgbOverWhite(image));
                file.close();

                QJsonObject entry;
                entry.insert(QStringLiteral("mark"), mark);
                entry.insert(QStringLiteral("dp"), dp);
                entry.insert(QStringLiteral("dpr"), dprText.toDouble());
                entry.insert(QStringLiteral("edge"), renderedEdge);
                entry.insert(QStringLiteral("file"), name);
                entries.append(entry);
            }
        }
    }

    QJsonObject manifest;
    manifest.insert(QStringLiteral("ink"), inkArg);
    manifest.insert(QStringLiteral("wash"), wash);
    manifest.insert(QStringLiteral("entries"), entries);
    QFile manifestFile(dir.filePath(QStringLiteral("manifest.json")));
    if (!manifestFile.open(QIODevice::WriteOnly)) {
        std::fprintf(stderr, "raster_probe: cannot write manifest\n");
        return 1;
    }
    manifestFile.write(QJsonDocument(manifest).toJson(QJsonDocument::Indented));
    manifestFile.close();

    std::printf("raster_probe: wrote %d rasters to %s\n",
                static_cast<int>(entries.size()), qPrintable(outDir));
    return 0;
}
