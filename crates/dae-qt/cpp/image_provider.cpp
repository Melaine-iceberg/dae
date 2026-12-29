#include "image_provider.h"

#include "dae-qt/src/icons.rs.h"
#include "icon_image.h"
#include "jpeg_thumbnail.h"
#include "lookup.h"
#include "material_marks.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QColor>
#include <QElapsedTimer>
#include <QBuffer>
#include <QFont>
#include <QImageReader>
#include <QMutexLocker>
#include <QThreadPool>
#include <QPainter>
#include <QPainterPath>
#include <QPolygonF>
#include <QTransform>
#include <QUrl>
#include <QUrlQuery>
#include <QtEndian>
#include <QtGlobal>
#include <QtQml/QQmlApplicationEngine>

#ifdef Q_OS_WIN
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <wincodec.h>
#endif

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <string>

namespace dae_qt {

namespace {

constexpr int kDefaultSize = 256;
constexpr int kMaxSize = 4096;
constexpr qint64 kMaxSourceBytes = 64LL * 1024 * 1024;
constexpr int kCacheEntries = 256;
// Byte budget for full-resolution `preview=1` image loads so a handful of 4K
// photos never evict listing thumbnails or exhaust memory.
constexpr qsizetype kPreviewCacheMaxBytes = 96 * 1024 * 1024;
// Byte budget for rasterised PDF/document pages.
constexpr qsizetype kDocumentCacheMaxBytes = 128 * 1024 * 1024;
// Matches `dae_core::scheduler::TaskLane` discriminants; pool thread counts
// are queried from `dae_qt_scheduler_lane_limit`.
constexpr uint8_t kLaneThumbnailImage = 0;
constexpr uint8_t kLaneThumbnailSystem = 1;
constexpr uint8_t kLaneDocument = 2;
// Bump when the pixels a decoder produces for the same file and target box
// change, so older cache entries are not served.
constexpr const char* kThumbnailCacheVersion = "image-v1";
// Remote thumbnail bytes are decoded by Qt's reader (no local EXIF shortcut),
// so they carry their own version and never collide with local entries.
constexpr const char* kRemoteThumbnailCacheVersion = "remote-image-v1";

// Windows `FILE_ATTRIBUTE_*` bits that say reading the bytes will recall the
// file from the cloud. `dae_qt_file_attributes` hands over the raw mask.
constexpr quint32 kFileAttributeOffline = 0x00001000u;
constexpr quint32 kFileAttributeRecallOnOpen = 0x00040000u;
constexpr quint32 kFileAttributeRecallOnDataAccess = 0x00400000u;

/// Whether opening this file for its pixels would make the Cloud Files filter
/// driver download the whole original. The in-process decoder must not do
/// that while the user is scrolling past a 36 px tile; the cached shell
/// thumbnail (`SIIGBF_INCACHEONLY`) is the only answer allowed.
bool isCloudPlaceholder(const QString& path)
{
    const quint32 attributes = dae_qt_file_attributes(path.toStdString());
    return (attributes
            & (kFileAttributeOffline | kFileAttributeRecallOnOpen
               | kFileAttributeRecallOnDataAccess))
        != 0;
}

QString decodedPath(QString id)
{
    int query = id.indexOf(QLatin1Char('?'));
    if (query >= 0)
        id.truncate(query);
    // `image://thumbnail/<encoded path>`: QQuickImageProvider hands over
    // everything after the provider's separator, so an absolute path keeps its
    // leading slash. Stripping it made every Linux path relative to the
    // process's working directory, and the provider a miss for every local
    // file.
    return QUrl::fromPercentEncoding(id.toUtf8());
}

/// The `v=...` revision the listing put in the URL. A local file's cache key
/// re-reads mtime and size from disk; a remote source has only this stamp.
QString revisionOf(const QString& id)
{
    const int query = id.indexOf(QLatin1Char('?'));
    if (query < 0)
        return QString();
    const QUrlQuery values(id.mid(query + 1));
    return values.queryItemValue(QStringLiteral("v"));
}

/// Splits the listing's `mtime-size` revision into the two values the DAE1
/// image cache keys on. Older or hand-built URLs without both numbers skip
/// the disk cache while keeping their in-memory entry.
bool parseRevisionStamp(const QString& revision, qint64* modifiedMs, qint64* sourceSize)
{
    const int dash = revision.lastIndexOf(QLatin1Char('-'));
    if (dash <= 0 || dash >= revision.size() - 1)
        return false;
    bool ok = false;
    const qint64 modified = revision.left(dash).toLongLong(&ok);
    if (!ok || modified < 0)
        return false;
    const qint64 size = revision.mid(dash + 1).toLongLong(&ok);
    if (!ok || size <= 0)
        return false;
    *modifiedMs = modified;
    *sourceSize = size;
    return true;
}
/// Whether the URL asks for a full-resolution preview (`preview=1`): skips the
/// low-res embedded EXIF JPEG thumbnail shortcut and skips polluting the small
/// listing thumbnail disk cache.
bool isFullPreviewRequest(const QString& id)
{
    const int query = id.indexOf(QLatin1Char('?'));
    if (query < 0)
        return false;
    const QUrlQuery values(id.mid(query + 1));
    return values.queryItemValue(QStringLiteral("preview")) == QLatin1String("1");
}

int requestedDimension(const QString& id, const QSize& requestedSize)
{
    int dimension = requestedSize.isValid()
        ? qMax(requestedSize.width(), requestedSize.height())
        : 0;
    if (dimension <= 0) {
        int query = id.indexOf(QLatin1Char('?'));
        if (query >= 0) {
            QUrlQuery values(id.mid(query + 1));
            dimension = values.queryItemValue(QStringLiteral("size")).toInt();
        }
    }
    if (dimension <= 0)
        dimension = kDefaultSize;
    return qBound(1, dimension, kMaxSize);
}

/// Whether Qt's image plugins claim this file's suffix.
///
/// The provider's in-process decoder is for formats a plugin can open. A PDF
/// or a video would pay a failed plugin probe on every scroll only to fall
/// through to the desktop producer, so those skip straight to it. An empty
/// suffix is still probed: it could be an image with no extension, and there
/// is nothing cheaper to decide on.
bool qtImageReaderClaims(const QFileInfo& info)
{
    static const QList<QByteArray> formats =
        QImageReader::supportedImageFormats();
    const QByteArray suffix = info.suffix().toLower().toLatin1();
    return suffix.isEmpty() || formats.contains(suffix);
}

/// Dispatches a request to the image pool when its suffix is one Qt's image
/// plugins claim. Suffix-only and stat-free: the worker still checks
/// local-ness, size and Cloud Files attributes before opening anything.
/// Extensionless files and everything desktop-rendered stay on the system
/// pool, which also runs the Qt reader fallback.
bool imageDecodeCandidate(const QString& path)
{
    const QString suffix = QFileInfo(path).suffix().toLower();
    if (suffix.isEmpty())
        return false;
    static const QList<QByteArray> formats =
        QImageReader::supportedImageFormats();
    return formats.contains(suffix.toLatin1());
}

#if defined(Q_OS_LINUX)

/// Decodes a local PNG through the pure-Rust image crate. On the measured
/// Linux corpus this inflates/filters faster than Qt's libpng path and matches
/// its pixels; the caller still scales with QImage and stores the same cache
/// entry. Empty bytes asks the caller to fall back to QImageReader.
QImage decodePngWithRust(const QString& path)
{
    const ThumbnailImage decoded = dae_qt_decode_png_rgba(path.toStdString());
    if (decoded.bytes.empty() || !decoded.raw || decoded.width == 0
        || decoded.height == 0 || decoded.stride == 0)
        return {};
    return dae_qt::raw_image(
        reinterpret_cast<const uchar*>(decoded.bytes.data()),
        decoded.width, decoded.height, decoded.stride,
        decoded.premultiplied);
}

#elif defined(Q_OS_WIN)

/// 16-bit PNG sources must stay on Qt: WIC's 8-bit conversion rounds
/// differently, and the handful of 16-bit files in a folder are not worth
/// changing the pixels for.
bool wicFormatIsDeepColor(const WICPixelFormatGUID& format)
{
    return IsEqualGUID(format, GUID_WICPixelFormat16bppGray)
        || IsEqualGUID(format, GUID_WICPixelFormat48bppRGB)
        || IsEqualGUID(format, GUID_WICPixelFormat64bppRGBA)
        || IsEqualGUID(format, GUID_WICPixelFormat64bppPRGBA)
        || IsEqualGUID(format, GUID_WICPixelFormat16bppGrayFixedPoint)
        || IsEqualGUID(format, GUID_WICPixelFormat48bppRGBFixedPoint)
        || IsEqualGUID(format, GUID_WICPixelFormat64bppRGBAFixedPoint)
        || IsEqualGUID(format, GUID_WICPixelFormat16bppGrayHalf)
        || IsEqualGUID(format, GUID_WICPixelFormat48bppRGBHalf)
        || IsEqualGUID(format, GUID_WICPixelFormat64bppRGBAHalf)
        || IsEqualGUID(format, GUID_WICPixelFormat32bppGrayFloat);
}

QImage wicFrameImage(IWICImagingFactory* factory, IWICBitmapFrameDecode* frame,
                     UINT width, UINT height)
{
    // Ask the source transform for BGRA/RGBA directly first: PNG's native
    // 8-bit RGB/RGBA and palette sources convert without a second filter pass.
    IWICBitmapSourceTransform* transform = nullptr;
    if (SUCCEEDED(frame->QueryInterface(IID_PPV_ARGS(&transform))) && transform) {
        WICPixelFormatGUID format = GUID_WICPixelFormat32bppBGRA;
        if (SUCCEEDED(transform->GetClosestPixelFormat(&format))
            && (IsEqualGUID(format, GUID_WICPixelFormat32bppBGRA)
                || IsEqualGUID(format, GUID_WICPixelFormat32bppRGBA))) {
            const bool bgra = IsEqualGUID(format, GUID_WICPixelFormat32bppBGRA);
            QImage image(static_cast<int>(width), static_cast<int>(height),
                         bgra ? QImage::Format_ARGB32 : QImage::Format_RGBA8888);
            if (!image.isNull()) {
                const UINT stride = static_cast<UINT>(image.bytesPerLine());
                if (SUCCEEDED(transform->CopyPixels(
                        nullptr, width, height, &format, WICBitmapTransformRotate0,
                        stride, stride * height, image.bits()))) {
                    transform->Release();
                    return image;
                }
            }
        }
        transform->Release();
    }

    // Grayscale and indexed PNGs go through the format converter; it matches
    // Qt's 8-bit expansion pixel for pixel, including palette transparency.
    IWICFormatConverter* converter = nullptr;
    if (SUCCEEDED(factory->CreateFormatConverter(&converter)) && converter) {
        if (SUCCEEDED(converter->Initialize(
                frame, GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone,
                nullptr, 0, WICBitmapPaletteTypeCustom))) {
            QImage image(static_cast<int>(width), static_cast<int>(height),
                         QImage::Format_ARGB32);
            if (!image.isNull()) {
                const UINT stride = static_cast<UINT>(image.bytesPerLine());
                if (SUCCEEDED(converter->CopyPixels(
                        nullptr, stride, stride * height, image.bits()))) {
                    converter->Release();
                    return image;
                }
            }
        }
        converter->Release();
    }
    return {};
}

/// Per-thread COM apartment and WIC factory. Image requests arrive on a small
/// pool of long-lived decode threads, so rebuilding COM and
/// `CoCreateInstance(CLSID_WICImagingFactory)` for every file was paid once
/// per thumbnail. The destructor releases the factory before uninitializing
/// COM, and only uninitializes an apartment this context initialized: Qt may
/// already have put the thread in an STA (`RPC_E_CHANGED_MODE`), in which case
/// the factory simply runs in that apartment and is left alone.
struct WicThreadContext
{
    bool comInitialized = false;
    IWICImagingFactory* factory = nullptr;

    WicThreadContext()
    {
        const HRESULT com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (SUCCEEDED(com))
            comInitialized = true;
        else if (com != RPC_E_CHANGED_MODE)
            return;

        if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr,
                                    CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory)))) {
            factory = nullptr;
        }
    }

    ~WicThreadContext()
    {
        if (factory) {
            factory->Release();
            factory = nullptr;
        }
        if (comInitialized)
            CoUninitialize();
    }
};

IWICImagingFactory* threadWicFactory()
{
    thread_local WicThreadContext context;
    return context.factory;
}

/// Decodes a PNG through Windows Imaging Component. Qt's built-in PNG handler
/// ignores `ScaledSize`, so it decodes the whole bitmap with bundled libpng
/// before scaling; WIC's PNG codec is 35-55% faster on the measured corpus.
/// Returns a null image for anything WIC cannot match exactly (16-bit
/// sources, COM failure, oversized frames) so the caller falls back to Qt.
QImage decodePngWithWic(const QString& path)
{
    IWICImagingFactory* factory = threadWicFactory();
    if (!factory)
        return {};

    QImage result;
    const std::wstring wide = path.toStdWString();
    IWICBitmapDecoder* decoder = nullptr;
    HRESULT hr = factory->CreateDecoderFromFilename(wide.c_str(), nullptr, GENERIC_READ,
                                                    WICDecodeMetadataCacheOnLoad,
                                                    &decoder);
    if (SUCCEEDED(hr) && decoder) {
        IWICBitmapFrameDecode* frame = nullptr;
        if (SUCCEEDED(decoder->GetFrame(0, &frame)) && frame) {
            WICPixelFormatGUID source = {};
            UINT width = 0;
            UINT height = 0;
            if (!(SUCCEEDED(frame->GetPixelFormat(&source))
                  && wicFormatIsDeepColor(source))
                && SUCCEEDED(frame->GetSize(&width, &height))
                && width > 0 && height > 0 && width <= 32768
                && height <= 32768
                && quint64(width) * height * 4 <= 256ull * 1024 * 1024) {
                result = wicFrameImage(factory, frame, width, height);
            }
            frame->Release();
        }
        decoder->Release();
    }
    return result;
}

#else

QImage decodePngWithWic(const QString& path)
{
    Q_UNUSED(path);
    return {};
}

#endif

QImage decodePngNative(const QString& path)
{
#if defined(Q_OS_LINUX)
    return decodePngWithRust(path);
#elif defined(Q_OS_WIN)
    return decodePngWithWic(path);
#else
    Q_UNUSED(path);
    return {};
#endif
}

/// Adopts the cached pixels' own format instead of converting them: the DAE1
/// header records BGRA vs RGBA and premultiplied alpha, so a hit avoids both
/// a decode and a pixel shuffle.
QImage cachedThumbnailImage(const ThumbnailImage& cached)
{
    if (!cached.raw || cached.bytes.empty() || cached.width == 0
        || cached.height == 0 || cached.stride == 0)
        return {};
    const QImage::Format format = cached.bgra
        ? (cached.premultiplied ? QImage::Format_ARGB32_Premultiplied
                                : QImage::Format_ARGB32)
        : (cached.premultiplied ? QImage::Format_RGBA8888_Premultiplied
                                : QImage::Format_RGBA8888);
    const QImage borrowed(reinterpret_cast<const uchar*>(cached.bytes.data()),
                          int(cached.width), int(cached.height),
                          int(cached.stride), format);
    return borrowed.isNull() ? QImage() : borrowed.copy();
}

constexpr qint64 kCacheHeaderBytes = 20;
constexpr quint32 kCacheFlagPremultiplied = 1;
constexpr quint32 kCacheFlagBgra = 2;
constexpr quint32 kCacheMaxEdge = 8192;

/// Keeps the mmap'ed DAE1 file alive until the last QImage copy is destroyed.
/// QFile takes any remaining mapping down when it is destroyed; unmapping
/// explicitly keeps that true even if the object is reused later.
struct MappedCacheFile {
    QFile file;
    uchar* mapping = nullptr;

    explicit MappedCacheFile(const QString& path)
        : file(path)
    {
    }

    ~MappedCacheFile()
    {
        if (mapping != nullptr && file.isOpen())
            file.unmap(mapping);
    }
};

void releaseMappedCacheFile(void* info)
{
    delete static_cast<MappedCacheFile*>(info);
}

/// Maps a DAE1 entry straight into a QImage instead of reading its pixels into
/// a Rust Vec and copying them across the bridge. Everything the Rust reader
/// validates is checked here too: magic, geometry, flags and exact length. A
/// miss or malformed file returns a null image so the Rust path can answer
/// (and, for corruption, still report the same miss).
QImage loadMappedCachedThumbnail(const QString& path, int dimension,
                                 qint64 modifiedMs, qint64 sourceSize,
                                 const char* decoderVersion)
{
    if (modifiedMs < 0 || sourceSize <= 0)
        return {};
    const rust::String entry = dae_qt_cached_image_path(
        path.toStdString(), dimension, modifiedMs, sourceSize, decoderVersion);
    if (entry.empty())
        return {};
    const QString cachePath =
        QString::fromUtf8(entry.data(), qsizetype(entry.size()));
    auto owner = std::make_unique<MappedCacheFile>(cachePath);
    if (!owner->file.open(QIODevice::ReadOnly))
        return {};
    const qint64 fileSize = owner->file.size();
    if (fileSize < kCacheHeaderBytes)
        return {};
    uchar header[kCacheHeaderBytes];
    if (owner->file.read(reinterpret_cast<char*>(header), kCacheHeaderBytes)
        != kCacheHeaderBytes)
        return {};
    if (std::memcmp(header, "DAE1", 4) != 0)
        return {};
    const quint32 width = qFromLittleEndian<quint32>(header + 4);
    const quint32 height = qFromLittleEndian<quint32>(header + 8);
    const quint32 stride = qFromLittleEndian<quint32>(header + 12);
    const quint32 flags = qFromLittleEndian<quint32>(header + 16);
    if ((flags & ~(kCacheFlagPremultiplied | kCacheFlagBgra)) != 0
        || width == 0 || height == 0 || width > kCacheMaxEdge
        || height > kCacheMaxEdge || stride != width * 4)
        return {};
    const quint64 expected = quint64(stride) * quint64(height);
    if (quint64(fileSize) != quint64(kCacheHeaderBytes) + expected)
        return {};
    uchar* base = owner->file.map(0, fileSize);
    if (base == nullptr)
        return {};
    owner->mapping = base;
    const bool premultiplied = (flags & kCacheFlagPremultiplied) != 0;
    const bool bgra = (flags & kCacheFlagBgra) != 0;
    const QImage::Format format = bgra
        ? (premultiplied ? QImage::Format_ARGB32_Premultiplied
                         : QImage::Format_ARGB32)
        : (premultiplied ? QImage::Format_RGBA8888_Premultiplied
                         : QImage::Format_RGBA8888);
    // The header is 20 bytes, so the pixel start is 4-byte aligned on a
    // page-aligned mapping, which is what QImage requires.
    QImage image(base + kCacheHeaderBytes, int(width), int(height),
                 qsizetype(stride), format, releaseMappedCacheFile, owner.get());
    if (image.isNull())
        return {};
    owner.release();
    return image;
}

/// The original Rust read-and-copy cache path, kept as the fallback for files
/// QFile cannot map and as the baseline the mapped path is benchmarked against.
QImage loadCachedThumbnailCopy(const QString& path, int dimension,
                               qint64 modifiedMs, qint64 sourceSize,
                               const char* decoderVersion = kThumbnailCacheVersion)
{
    if (modifiedMs < 0 || sourceSize <= 0)
        return {};
    const ThumbnailImage cached = dae_qt_load_cached_image(
        path.toStdString(), dimension, modifiedMs, sourceSize, decoderVersion);
    return cachedThumbnailImage(cached);
}

/// Reads a final-size in-process thumbnail from the private DAE1 disk cache.
/// The source mtime/size and decoder version are part of the key, so an
/// edited file never serves the old frame.
QImage loadCachedThumbnail(const QString& path, int dimension, qint64 modifiedMs,
                           qint64 sourceSize,
                           const char* decoderVersion = kThumbnailCacheVersion)
{
    if (modifiedMs < 0 || sourceSize <= 0)
        return {};
    QImage mapped = loadMappedCachedThumbnail(
        path, dimension, modifiedMs, sourceSize, decoderVersion);
    if (!mapped.isNull())
        return mapped;
    return loadCachedThumbnailCopy(
        path, dimension, modifiedMs, sourceSize, decoderVersion);
}

/// Scales a thumbnail for the grid. Qt's smooth scaler wants premultiplied
/// pixels; handing it a straight-alpha image makes it convert to premultiplied
/// and back on every call (0.61 ms vs 0.12 ms for 1024² -> 256² here).
/// Converting once and keeping the premultiplied result also matches what the
/// scene graph and the DAE1 cache store anyway.
QImage scaleThumbnail(const QImage& image, int dimension)
{
    if (image.isNull()
        || (image.width() <= dimension && image.height() <= dimension))
        return image;
    const QImage premultiplied =
        image.format() == QImage::Format_ARGB32_Premultiplied
        ? image
        : image.convertToFormat(QImage::Format_ARGB32_Premultiplied);
    return premultiplied.scaled(dimension, dimension, Qt::KeepAspectRatio,
                                Qt::SmoothTransformation);
}

/// Stores a final-size in-process thumbnail in the private DAE1 disk cache.
/// Qt's decoded JPEG/PNG results are already straight BGRA (ARGB32/RGB32) on
/// little-endian hosts, so the common case stores their bytes directly instead
/// of converting every tile to RGBA8.
void storeCachedThumbnail(const QString& path, int dimension, qint64 modifiedMs,
                          qint64 sourceSize, const QImage& image,
                          const char* decoderVersion = kThumbnailCacheVersion)
{
    if (modifiedMs < 0 || sourceSize <= 0 || image.isNull())
        return;
    QImage stored = image;
    bool bgra = false;
    bool premultiplied = false;
#if Q_BYTE_ORDER == Q_LITTLE_ENDIAN
    switch (stored.format()) {
    case QImage::Format_RGB32:
    case QImage::Format_ARGB32:
        bgra = true;
        break;
    case QImage::Format_ARGB32_Premultiplied:
        bgra = true;
        premultiplied = true;
        break;
    case QImage::Format_RGBA8888:
        break;
    case QImage::Format_RGBA8888_Premultiplied:
        premultiplied = true;
        break;
    default:
        stored = stored.convertToFormat(QImage::Format_RGBA8888);
        break;
    }
#else
    stored = stored.convertToFormat(QImage::Format_RGBA8888);
#endif
    if (stored.isNull() || stored.width() <= 0 || stored.height() <= 0
        || stored.width() > 8192 || stored.height() > 8192)
        return;
    const qsizetype bytes = qsizetype(stored.bytesPerLine()) * stored.height();
    if (bytes <= 0 || bytes > qsizetype(256) * 1024 * 1024)
        return;
    const auto* pixels =
        reinterpret_cast<const uint8_t*>(stored.constBits());
    dae_qt_store_cached_image(
        path.toStdString(), dimension, modifiedMs, sourceSize,
        decoderVersion, quint32(stored.width()), quint32(stored.height()),
        quint32(stored.bytesPerLine()), premultiplied, bgra,
        rust::Slice<const uint8_t>(pixels, static_cast<size_t>(bytes)));
}

} // namespace

struct ThumbnailStore {
    QMutex mutex;
    QCache<QString, QImage> cache;
    QCache<QString, QImage> previewCache;
    QThreadPool systemPool;
    QThreadPool imagePool;

    ThumbnailStore()
    {
        cache.setMaxCost(kCacheEntries);
        previewCache.setMaxCost(int(kPreviewCacheMaxBytes / 1024));
        systemPool.setMaxThreadCount(
            qMax(1, dae_qt_scheduler_lane_limit(kLaneThumbnailSystem)));
        imagePool.setMaxThreadCount(
            qMax(1, dae_qt_scheduler_lane_limit(kLaneThumbnailImage)));
    }
};

namespace {

int imageCacheCostKiB(const QImage& image)
{
    const qsizetype bytes = image.sizeInBytes();
    return int(qMax<qsizetype>(1, (bytes + 1023) / 1024));
}

/// The remote half of the thumbnail provider: bounded bytes from the vfs
/// layer, decoded from memory the same way the local half decodes from disk.
/// The revision in the URL (`v=mtime-size`) is the only freshness fact a
/// remote source has, so it doubles as the cache key.
QImage remoteImage(const std::shared_ptr<ThumbnailStore>& store, const QString& id,
                   const QString& path, int dimension, bool fullPreview)
{
    const QString revision = revisionOf(id);
    const QString key = QStringLiteral("%1|%2|%3|remote|%4")
                            .arg(path)
                            .arg(dimension)
                            .arg(revision)
                            .arg(fullPreview ? 1 : 0);
    {
        QMutexLocker locker(&store->mutex);
        auto& targetCache = fullPreview ? store->previewCache : store->cache;
        if (const QImage* cached = targetCache.object(key))
            return *cached;
    }

    // The listing's revision is `mtime-size`, so a remote image can reuse the
    // same DAE1 disk cache as a local decode. A restart over SMB/SFTP serves
    // the screen from disk without fetching the source bytes again.
    qint64 modifiedMs = -1;
    qint64 sourceSize = 0;
    const bool diskCacheable = !fullPreview
        && parseRevisionStamp(revision, &modifiedMs, &sourceSize);
    if (diskCacheable) {
        const QImage cached = loadCachedThumbnail(
            path, dimension, modifiedMs, sourceSize, kRemoteThumbnailCacheVersion);
        if (!cached.isNull()) {
            QMutexLocker locker(&store->mutex);
            store->cache.insert(key, new QImage(cached));
            return cached;
        }
    }

    const rust::Vec<uint8_t> bytes =
        dae_qt_fetch_remote_thumbnail(path.toStdString(), kMaxSourceBytes);
    if (bytes.empty())
        return {};

    QBuffer buffer;
    buffer.setData(reinterpret_cast<const char*>(bytes.data()),
                   qint64(bytes.size()));
    buffer.open(QIODevice::ReadOnly);
    QImageReader reader(&buffer);
    reader.setAutoTransform(true);
    const QSize original = reader.size();
    if (original.isValid() && original.width() > 0 && original.height() > 0) {
        const QSize target = original.scaled(dimension, dimension, Qt::KeepAspectRatio);
        if (target.isValid())
            reader.setScaledSize(target);
    }
    QImage image = reader.read();
    image = scaleThumbnail(image, dimension);
    if (image.isNull())
        return {};
    if (diskCacheable)
        storeCachedThumbnail(path, dimension, modifiedMs, sourceSize, image,
                             kRemoteThumbnailCacheVersion);

    {
        QMutexLocker locker(&store->mutex);
        if (fullPreview)
            store->previewCache.insert(key, new QImage(image), imageCacheCostKiB(image));
        else
            store->cache.insert(key, new QImage(image));
    }
    return image;
}

QImage renderThumbnail(const std::shared_ptr<ThumbnailStore>& store, const QString& id,
                       const QSize& requestedSize)
{
    const QString path = decodedPath(id);
    const int dimension = requestedDimension(id, requestedSize);
    const bool fullPreview = isFullPreviewRequest(id);

    // A network backend is not a file QFileInfo could stat; its bytes arrive
    // bounded from the vfs layer and its revision travels in the URL.
    if (!dae_qt_is_local_path(path.toStdString()))
        return remoteImage(store, id, path, dimension, fullPreview);

    const QFileInfo info(path);
    if (!info.isFile() || !info.isReadable())
        return {};

    const QDateTime modified = info.lastModified();
    const qint64 modifiedMs =
        modified.isValid() ? modified.toMSecsSinceEpoch() : -1;
    const qint64 sourceSize = info.size();
    const QString key = QStringLiteral("%1|%2|%3|%4|%5")
                            .arg(path)
                            .arg(dimension)
                            .arg(modifiedMs)
                            .arg(sourceSize)
                            .arg(fullPreview ? 1 : 0);

    {
        QMutexLocker locker(&store->mutex);
        auto& targetCache = fullPreview ? store->previewCache : store->cache;
        if (const QImage* cached = targetCache.object(key))
            return *cached;
    }

    // A dehydrated Cloud Files placeholder reports its full cloud size, so the
    // byte cap alone would let the decoder hydrate it. Ask the attributes
    // first: no read of the original file, no download.
    const bool cloudPlaceholder = isCloudPlaceholder(path);
    const bool diskCacheable = !fullPreview;

    QImage image;
    // The in-process decode stays bounded by the byte cap, and only runs for a
    // suffix Qt's image plugins claim. A desktop-produced thumbnail runs out of
    // process, so the video this check would have rejected is still eligible
    // for a first frame — through the producer, not through a doomed probe.
    if (!cloudPlaceholder && sourceSize <= kMaxSourceBytes && qtImageReaderClaims(info)) {
        // A restart re-enters the grid through this disk cache instead of
        // decoding the same screen of thumbnails again.
        if (diskCacheable)
            image = loadCachedThumbnail(path, dimension, modifiedMs, sourceSize);
        if (image.isNull()) {
            const QString suffix = info.suffix();
            if (suffix.compare(QStringLiteral("png"), Qt::CaseInsensitive) == 0)
                image = decodePngNative(path);
            else if (!fullPreview
                     && (suffix.compare(QStringLiteral("jpg"), Qt::CaseInsensitive) == 0
                         || suffix.compare(QStringLiteral("jpeg"), Qt::CaseInsensitive) == 0
                         || suffix.compare(QStringLiteral("jpe"), Qt::CaseInsensitive) == 0))
                image = decodeJpegExifThumbnail(path, dimension);
            if (image.isNull()) {
                QImageReader reader(path);
                reader.setAutoTransform(true);
                const QSize original = reader.size();
                if (original.isValid() && original.width() > 0 && original.height() > 0) {
                    const QSize target =
                        original.scaled(dimension, dimension, Qt::KeepAspectRatio);
                    if (target.isValid())
                        reader.setScaledSize(target);
                }
                image = reader.read();
            }

            image = scaleThumbnail(image, dimension);
            if (!image.isNull() && diskCacheable)
                storeCachedThumbnail(path, dimension, modifiedMs, sourceSize, image);
        }
    }

    // PDF first pages, video frames and formats Qt has no image plugin for.
    // Linux hands back the shared cache file itself; opening it here keeps the
    // PNG out of the bridge and out of a second in-memory copy.
    if (image.isNull()) {
        const ThumbnailImage thumbnail = dae_qt_render_system_thumbnail(
            path.toStdString(), dimension, modifiedMs, cloudPlaceholder,
            fullPreview && !cloudPlaceholder);
        if (!thumbnail.path.empty()) {
            const QString cached = QString::fromUtf8(
                thumbnail.path.data(), static_cast<qsizetype>(thumbnail.path.size()));
            QImageReader reader(cached);
            reader.setAutoTransform(true);
            const QSize original = reader.size();
            if (original.isValid() && original.width() > 0 && original.height() > 0) {
                const QSize target =
                    original.scaled(dimension, dimension, Qt::KeepAspectRatio);
                if (target.isValid())
                    reader.setScaledSize(target);
            }
            image = reader.read();
            image = scaleThumbnail(image, dimension);
        } else if (!thumbnail.bytes.empty()) {
            if (thumbnail.raw) {
                image = dae_qt::raw_image(
                    reinterpret_cast<const uchar*>(thumbnail.bytes.data()),
                    thumbnail.width, thumbnail.height, thumbnail.stride,
                    thumbnail.premultiplied, thumbnail.bgra);
            } else {
                image = QImage::fromData(
                    reinterpret_cast<const uchar*>(thumbnail.bytes.data()),
                    int(thumbnail.bytes.size()));
            }
        }
    }

    image = scaleThumbnail(image, dimension);

    if (image.isNull())
        return {};

    {
        QMutexLocker locker(&store->mutex);
        if (fullPreview)
            store->previewCache.insert(key, new QImage(image), imageCacheCostKiB(image));
        else
            store->cache.insert(key, new QImage(image));
    }
    return image;
}

class ThumbnailImageResponse final : public QQuickImageResponse
{
public:
    ThumbnailImageResponse(std::shared_ptr<ThumbnailStore> store, QString id,
                           QSize requestedSize, uint64_t submitEpoch,
                           bool fullPreview, uint8_t lane)
        : m_store(std::move(store))
        , m_id(std::move(id))
        , m_requestedSize(requestedSize)
        , m_submitEpoch(submitEpoch)
        , m_fullPreview(fullPreview)
        , m_lane(lane)
    {
    }

    QQuickTextureFactory* textureFactory() const override
    {
        if (m_image.isNull())
            return nullptr;
        return QQuickTextureFactory::textureFactoryForImage(m_image);
    }

    QString errorString() const override
    {
        return m_image.isNull() ? QStringLiteral("thumbnail unavailable") : QString();
    }

    void cancel() override
    {
        m_cancelled.store(true, std::memory_order_relaxed);
    }

    void run()
    {
        if (m_cancelled.load(std::memory_order_relaxed)
            || (!m_fullPreview
                && dae_qt_is_thumbnail_cancelled(
                    decodedPath(m_id).toStdString(), m_submitEpoch))) {
            dae_qt_scheduler_record_cancelled(m_lane);
            emit finished();
            return;
        }
        dae_qt_scheduler_record_start(m_lane);
        m_image = renderThumbnail(m_store, m_id, m_requestedSize);
        dae_qt_scheduler_record_finish(
            m_lane, m_cancelled.load(std::memory_order_relaxed));
        emit finished();
    }

private:
    std::shared_ptr<ThumbnailStore> m_store;
    QString m_id;
    QSize m_requestedSize;
    uint64_t m_submitEpoch = 0;
    bool m_fullPreview = false;
    uint8_t m_lane = kLaneThumbnailSystem;
    QImage m_image;
    std::atomic<bool> m_cancelled{ false };
};

} // namespace

ThumbnailImageProvider::ThumbnailImageProvider()
    : QQuickAsyncImageProvider()
    , m_store(std::make_shared<ThumbnailStore>())
{
}

ThumbnailImageProvider::~ThumbnailImageProvider() = default;

QQuickImageResponse* ThumbnailImageProvider::requestImageResponse(
    const QString& id, const QSize& requestedSize)
{
    const bool isImage = imageDecodeCandidate(decodedPath(id));
    const bool fullPreview = isFullPreviewRequest(id);
    const uint64_t submitEpoch = dae_qt_thumbnail_epoch();
    const uint8_t lane = isImage ? kLaneThumbnailImage : kLaneThumbnailSystem;
    auto* response = new ThumbnailImageResponse(
        m_store, id, requestedSize, submitEpoch, fullPreview, lane);
    QThreadPool& pool = isImage ? m_store->imagePool : m_store->systemPool;
    const int priority = fullPreview ? 10 : 0;
    pool.start(
        [response]() {
            dae_qt_begin_background_work();
            response->run();
        },
        priority);
    return response;
}

FileIconImageProvider::FileIconImageProvider()
    : QQuickImageProvider(QQuickImageProvider::Image)
{
}

QImage FileIconImageProvider::requestImage(const QString& id, QSize* size,
                                           const QSize& requestedSize)
{
    constexpr int kDefaultIconSize = 36;
    constexpr int kMinIconSize = 16;
    constexpr int kMaxIconSize = 256;

    const int queryStart = id.indexOf(QLatin1Char('?'));
    const QString body = queryStart >= 0 ? id.left(queryStart) : id;
    const QUrlQuery query(queryStart >= 0 ? id.mid(queryStart + 1) : QString());

    int dimension = requestedSize.isValid()
        ? qMax(requestedSize.width(), requestedSize.height())
        : 0;
    if (dimension <= 0)
        dimension = query.queryItemValue(QStringLiteral("size")).toInt();
    if (dimension <= 0)
        dimension = kDefaultIconSize;
    dimension = qBound(kMinIconSize, dimension, kMaxIconSize);

    IconImage icon{};
    bool daeIcon = false;
    if (body.startsWith(QStringLiteral("type/"))) {
        const QByteArray extension =
            QUrl::fromPercentEncoding(body.mid(5).toUtf8()).toUtf8();
        icon = dae_qt_render_type_icon(
            std::string(extension.constData(), extension.size()), dimension);
    } else if (body == QStringLiteral("exec")) {
        icon = dae_qt_render_executable_icon(dimension);
    } else if (body == QStringLiteral("folder")) {
        // One shared answer for every directory without a custom icon.
        icon = dae_qt_render_folder_icon(dimension);
    } else if (body.startsWith(QStringLiteral("name/"))) {
        // A freedesktop icon name, or a colon-separated list of candidates.
        const QByteArray names =
            QUrl::fromPercentEncoding(body.mid(5).toUtf8()).toUtf8();
        icon = dae_qt_render_named_icon(
            std::string(names.constData(), names.size()), dimension);
        const QStringList candidates =
            QString::fromUtf8(names).split(QLatin1Char(':'));
        daeIcon = candidates.contains(QStringLiteral("dae"))
            || candidates.contains(QStringLiteral("dae-dark"))
            || candidates.contains(QStringLiteral("dae-symbolic"));
    } else if (body.startsWith(QStringLiteral("path/"))) {
        const QByteArray path =
            QUrl::fromPercentEncoding(body.mid(5).toUtf8()).toUtf8();
        const QByteArray version =
            query.queryItemValue(QStringLiteral("v")).toUtf8();
        const bool isDir =
            query.queryItemValue(QStringLiteral("dir")) == QStringLiteral("1");
        icon = dae_qt_render_file_icon(
            std::string(path.constData(), path.size()), isDir, dimension,
            std::string(version.constData(), version.size()));
    }

    QImage image = icon_image(icon);
    // The shared generic folder glyph is one system 32 px bitmap; the URL can
    // be requested at any device size. Scale it once here, where the provider
    // caches the answer, rather than in the list delegate.
    if (!image.isNull() && body == QStringLiteral("folder") && image.width() != dimension)
        image = image.scaled(dimension, dimension, Qt::KeepAspectRatio,
                             Qt::SmoothTransformation);
    if (image.isNull() && daeIcon) {
        // A portable build ships `dae.png` beside the executable and an
        // installed one puts it in hicolor; neither is guaranteed in a
        // development run, where the launcher's `Icon=dae` still appears in
        // the open-with list.
        image = QImage(app_icon_dark_flag().load(std::memory_order_relaxed)
                           ? QStringLiteral(":/qt/qml/dae/qml/assets/dae-icon-dark.png")
                           : QStringLiteral(":/qt/qml/dae/qml/assets/dae-icon.png"));
        if (!image.isNull() && image.width() != dimension)
            image = image.scaled(dimension, dimension, Qt::KeepAspectRatio,
                                 Qt::SmoothTransformation);
    }
    if (image.isNull())
        return {};

    if (size)
        *size = image.size();
    return image;
}

namespace {

QColor glyphColor(const QUrlQuery& query, const QString& name, const QColor& fallback)
{
    const QColor color(QStringLiteral("#") + query.queryItemValue(name));
    return color.isValid() ? color : fallback;
}

/// A Material mark mapped into `target` (in the painter's current 20-grid
/// space) and filled solid. Material Symbols live on the 960 grid with y running
/// -960..0, so the +960 shift lands them on 0..960 before the scale into the
/// target box. The same mapping the interface glyph renderer uses.
void drawMaterialInto(QPainter& painter, const QString& kind, const QRectF& target,
                      const QColor& color)
{
    const QPainterPath path = materialMarkPath(kind);
    if (path.isEmpty())
        return;
    const qreal grid = materialMarkGrid(kind);
    painter.save();
    painter.translate(target.topLeft());
    painter.scale(target.width() / grid, target.height() / grid);
    if (grid == 960.0)
        painter.translate(0, grid);
    painter.setPen(Qt::NoPen);
    painter.setBrush(color);
    painter.drawPath(path);
    painter.restore();
}

/// The same mapping, as a path the caller can clip to (the paper's body).
QPainterPath materialInto(const QString& kind, const QRectF& target)
{
    const QPainterPath path = materialMarkPath(kind);
    const qreal grid = materialMarkGrid(kind);
    QTransform transform;
    transform.translate(target.x(), target.y());
    transform.scale(target.width() / grid, target.height() / grid);
    if (grid == 960.0)
        transform.translate(0, grid);
    return transform.map(path);
}

/// The mark inside the page. One Material symbol per family, scaled into the
/// paper body; the family colour is what separates the text-bearing families,
/// exactly as the hand-drawn marks did. The caller clips to the paper.
void drawFamilyMark(QPainter& painter, const QString& family, const QColor& tint)
{
    QString kind;
    if (family == QLatin1String("code"))
        kind = QStringLiteral("famCode");
    else if (family == QLatin1String("image"))
        kind = QStringLiteral("famImage");
    else if (family == QLatin1String("video"))
        kind = QStringLiteral("famVideo");
    else if (family == QLatin1String("audio"))
        kind = QStringLiteral("famAudio");
    else if (family == QLatin1String("archive"))
        kind = QStringLiteral("famArchive");
    else if (family == QLatin1String("spreadsheet"))
        kind = QStringLiteral("famSpreadsheet");
    else if (family == QLatin1String("font"))
        kind = QStringLiteral("famFont");
    else if (family == QLatin1String("executable"))
        kind = QStringLiteral("famExecutable");
    else if (family == QLatin1String("link"))
        kind = QStringLiteral("famLink");
    else if (family == QLatin1String("file") || family == QLatin1String("other")) {
        // A plain dot, the shape the instrument keeps for an unknown type.
        painter.setPen(Qt::NoPen);
        painter.setBrush(tint);
        painter.drawEllipse(QPointF(10.0, 11.6), 1.3, 1.3);
        return;
    } else {
        // Text-bearing families: document, text, pdf, presentation. One lines
        // mark for all of them; the family colour tells them apart.
        kind = QStringLiteral("famText");
    }
    drawMaterialInto(painter, kind, QRectF(5.6, 6.6, 8.8, 8.8), tint);
}

QImage renderFileGlyph(int edge, const QString& family, const QColor& ink,
                       const QColor& tint)
{
    QImage image(edge, edge, QImage::Format_ARGB32_Premultiplied);
    image.fill(Qt::transparent);

    QPainter painter(&image);
    painter.setRenderHint(QPainter::Antialiasing, true);
    const qreal scale = edge / 20.0;
    painter.scale(scale, scale);

    // The whole 20-grid box the Material page/folder is mapped into.
    const QRectF sheet(0, 0, 20, 20);

    if (family == QLatin1String("folder")) {
        // A silhouette: the family wash carries the shape, the Material outline
        // keeps the edge — the same treatment the interface folder gets.
        QColor wash = tint;
        wash.setAlphaF(tint.alphaF() * 0.3);
        drawMaterialInto(painter, QStringLiteral("fileFolderFill"), sheet, wash);
        drawMaterialInto(painter, QStringLiteral("fileFolder"), sheet, ink);
        painter.setPen(Qt::NoPen);
        painter.setBrush(tint);
        painter.drawRoundedRect(QRectF(3.0, 12.6, 7.0, 1.6), 0.8, 0.8);
        return image;
    }

    // The page: Material's `draft` outline, the one shape every file shares.
    drawMaterialInto(painter, QStringLiteral("filePage"), sheet, ink);

    painter.save();
    painter.setClipPath(materialInto(QStringLiteral("filePageFill"), sheet));
    drawFamilyMark(painter, family, tint);
    painter.restore();

    // §6.3.2: at 20 dp and above the page also carries a 2 device-pixel family
    // bar along its bottom edge. The bar is a size signal, not a second mark,
    // so it is absent from the 18 dp listing glyph.
    if (edge >= 20) {
        QPen bar(tint);
        bar.setWidthF(2.0 / scale);
        bar.setCapStyle(Qt::RoundCap);
        painter.setPen(bar);
        painter.drawLine(QPointF(5.2, 17.6), QPointF(14.8, 17.6));
    }
    return image;
}

} // namespace

FileGlyphImageProvider::FileGlyphImageProvider()
    : QQuickImageProvider(QQuickImageProvider::Image)
{
    m_cache.setMaxCost(64);
}

namespace {

/// The raster counter from proposal §12.7: every (family, pixel edge, ink,
/// tint) is rasterised once, and the first raster of a cold start stays under
/// 8 ms. `DAE_GLYPH_PERF=1` prints one line per actual rasterisation — a cache
/// hit prints nothing — so the claim is checkable without a profiler. The
/// counter itself is always maintained and is what the sequence number in the
/// line reports.
const bool kFileGlyphPerf = qEnvironmentVariableIsSet("DAE_GLYPH_PERF");
std::atomic<quint64> fileGlyphRasters{ 0 };

} // namespace

QImage FileGlyphImageProvider::requestImage(const QString& id, QSize* size,
                                            const QSize& requestedSize)
{
    constexpr int kMinEdge = 12;
    constexpr int kMaxEdge = 128;

    const int queryStart = id.indexOf(QLatin1Char('?'));
    QString family = queryStart >= 0 ? id.left(queryStart) : id;
    while (family.startsWith(QLatin1Char('/')))
        family.remove(0, 1);
    const QUrlQuery query(queryStart >= 0 ? id.mid(queryStart + 1) : QString());

    int edge = requestedSize.isValid()
        ? qMax(requestedSize.width(), requestedSize.height())
        : 0;
    if (edge <= 0)
        edge = query.queryItemValue(QStringLiteral("size")).toInt();
    edge = qBound(kMinEdge, edge, kMaxEdge);

    const QColor ink = glyphColor(query, QStringLiteral("ink"), QColor(0x6b, 0x6d, 0x72));
    const QColor tint = glyphColor(query, QStringLiteral("fc"), QColor(0x4d, 0x63, 0x8e));
    const QString key = QStringLiteral("%1|%2|%3|%4")
                            .arg(family)
                            .arg(edge)
                            .arg(ink.name(), tint.name());

    {
        QMutexLocker locker(&m_mutex);
        if (const QImage* cached = m_cache.object(key)) {
            if (size)
                *size = cached->size();
            return *cached;
        }
    }

    QElapsedTimer timer;
    timer.start();
    const QImage image = renderFileGlyph(edge, family, ink, tint);
    const qint64 micros = timer.nsecsElapsed() / 1000;
    const quint64 raster = fileGlyphRasters.fetch_add(1) + 1;
    if (kFileGlyphPerf) {
        fprintf(stderr,
                "[fileglyph] raster #%llu %s edge=%d ink=%s fc=%s %.2f ms\n",
                static_cast<unsigned long long>(raster), qUtf8Printable(family),
                edge, qUtf8Printable(ink.name()), qUtf8Printable(tint.name()),
                double(micros) / 1000.0);
    }
    {
        QMutexLocker locker(&m_mutex);
        m_cache.insert(key, new QImage(image));
    }
    if (size)
        *size = image.size();
    return image;
}

void dae_qt_register_file_icon_provider(QQmlApplicationEngine* engine)
{
    if (engine)
        engine->addImageProvider(QStringLiteral("fileicon"),
                                 new FileIconImageProvider());
}

void dae_qt_register_file_glyph_provider(QQmlApplicationEngine* engine)
{
    if (engine)
        engine->addImageProvider(QStringLiteral("fileglyph"),
                                 new FileGlyphImageProvider());
}

GlyphImageProvider::GlyphImageProvider()
    : QQuickImageProvider(QQuickImageProvider::Image)
{
    m_cache.setMaxCost(128);
}

namespace {

/// The interface glyph counter, on the same terms as the file glyph one: one
/// line per actual rasterisation when `DAE_GLYPH_PERF=1`, nothing on a hit.
const bool kGlyphPerf = qEnvironmentVariableIsSet("DAE_GLYPH_PERF");
std::atomic<quint64> glyphRasters{ 0 };

} // namespace

QImage GlyphImageProvider::requestImage(const QString& id, QSize* size,
                                        const QSize& requestedSize)
{
    constexpr int kMinEdge = 8;
    constexpr int kMaxEdge = 128;

    const int queryStart = id.indexOf(QLatin1Char('?'));
    QString kind = queryStart >= 0 ? id.left(queryStart) : id;
    while (kind.startsWith(QLatin1Char('/')))
        kind.remove(0, 1);
    const QUrlQuery query(queryStart >= 0 ? id.mid(queryStart + 1) : QString());

    int edge = requestedSize.isValid()
        ? qMax(requestedSize.width(), requestedSize.height())
        : 0;
    if (edge <= 0)
        edge = query.queryItemValue(QStringLiteral("size")).toInt();
    edge = qBound(kMinEdge, edge, kMaxEdge);

    // The dp size the item is drawn at, not `edge / dpr`: the stroke
    // correction is defined against it (§6.3.1).
    const int dp = qBound(kMinEdge,
                          query.queryItemValue(QStringLiteral("dp")).toInt(),
                          kMaxEdge);
    const QColor ink = glyphColor(query, QStringLiteral("ink"),
                                  QColor(0x6b, 0x6d, 0x72));
    const qreal wash =
        qBound(0.0, query.queryItemValue(QStringLiteral("wash")).toDouble(), 1.0);
    const QString key = QStringLiteral("%1|%2|%3|%4|%5")
                            .arg(kind)
                            .arg(edge)
                            .arg(dp)
                            .arg(ink.name(QColor::HexArgb))
                            .arg(wash, 0, 'f', 2);

    {
        QMutexLocker locker(&m_mutex);
        if (const QImage* cached = m_cache.object(key)) {
            if (size)
                *size = cached->size();
            return *cached;
        }
    }

    QElapsedTimer timer;
    timer.start();
    const QImage image = renderMaterialMark(kind, edge, dp, ink, wash);
    const qint64 micros = timer.nsecsElapsed() / 1000;
    const quint64 raster = glyphRasters.fetch_add(1) + 1;
    if (kGlyphPerf) {
        fprintf(stderr,
                "[glyph] raster #%llu %s edge=%d dp=%d ink=%s wash=%.2f %.2f ms\n",
                static_cast<unsigned long long>(raster), qUtf8Printable(kind), edge,
                dp, qUtf8Printable(ink.name(QColor::HexArgb)), wash,
                double(micros) / 1000.0);
    }
    {
        QMutexLocker locker(&m_mutex);
        m_cache.insert(key, new QImage(image));
    }
    if (size)
        *size = image.size();
    return image;
}

void dae_qt_register_glyph_provider(QQmlApplicationEngine* engine)
{
    if (engine)
        engine->addImageProvider(QStringLiteral("glyph"),
                                 new GlyphImageProvider());
}

void dae_qt_register_thumbnail_provider(QQmlApplicationEngine* engine)
{
    if (engine)
        engine->addImageProvider(QStringLiteral("thumbnail"),
                                 new ThumbnailImageProvider());
}

struct DocumentStore {
    QMutex mutex;
    QCache<QString, QImage> cache;
    QThreadPool pool;

    DocumentStore()
    {
        cache.setMaxCost(int(kDocumentCacheMaxBytes / 1024));
        pool.setMaxThreadCount(
            qMax(1, dae_qt_scheduler_lane_limit(kLaneDocument)));
    }
};

namespace {

class DocumentPageResponse final : public QQuickImageResponse
{
public:
    DocumentPageResponse(std::shared_ptr<DocumentStore> store, QString id,
                         QSize requestedSize)
        : m_store(std::move(store))
        , m_id(std::move(id))
        , m_requestedSize(requestedSize)
    {
    }

    QQuickTextureFactory* textureFactory() const override
    {
        if (m_image.isNull())
            return nullptr;
        return QQuickTextureFactory::textureFactoryForImage(m_image);
    }

    QString errorString() const override
    {
        return m_image.isNull() ? QStringLiteral("document page unavailable") : QString();
    }

    void cancel() override
    {
        m_cancelled.store(true, std::memory_order_relaxed);
    }

    void run()
    {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            dae_qt_scheduler_record_cancelled(kLaneDocument);
            emit finished();
            return;
        }
        dae_qt_scheduler_record_start(kLaneDocument);
        const QString path = decodedPath(m_id);
        const int queryIndex = m_id.indexOf(QLatin1Char('?'));
        const QUrlQuery query(queryIndex >= 0 ? m_id.mid(queryIndex + 1) : QString());
        const uint pageIndex = uint(qMax(0, query.queryItemValue(QStringLiteral("page")).toInt()));
        int targetWidth = query.queryItemValue(QStringLiteral("w")).toInt();
        if (targetWidth <= 0 && m_requestedSize.isValid())
            targetWidth = m_requestedSize.width();
        targetWidth = qBound(32, targetWidth > 0 ? targetWidth : 1024, kMaxSize);
        const QString revision = query.queryItemValue(QStringLiteral("v"));

        const QString key = QStringLiteral("%1|%2|%3|%4")
                                .arg(path)
                                .arg(pageIndex)
                                .arg(targetWidth)
                                .arg(revision);
        {
            QMutexLocker locker(&m_store->mutex);
            if (const QImage* cached = m_store->cache.object(key)) {
                m_image = *cached;
                dae_qt_scheduler_record_finish(kLaneDocument, false);
                emit finished();
                return;
            }
        }

        const rust::Vec<uint8_t> png = dae_qt_render_document_page(
            path.toStdString(), pageIndex, uint(targetWidth));
        if (!png.empty() && !m_cancelled.load(std::memory_order_relaxed)) {
            QImage image = QImage::fromData(
                reinterpret_cast<const uchar*>(png.data()), int(png.size()), "PNG");
            if (!image.isNull()) {
                // Clamp unexpected DPI-scaled outputs from WinRT PdfDocument so
                // extreme zoom levels stay bounded in memory while keeping full
                // 4K crispness.
                const int maxEdge = qMax(targetWidth, kMaxSize);
                if (image.width() > maxEdge || image.height() > maxEdge * 2)
                    image = scaleThumbnail(image, qMin(maxEdge * 2, kMaxSize));
                m_image = image;
                QMutexLocker locker(&m_store->mutex);
                m_store->cache.insert(key, new QImage(image), imageCacheCostKiB(image));
            }
        }
        dae_qt_scheduler_record_finish(
            kLaneDocument, m_cancelled.load(std::memory_order_relaxed));
        emit finished();
    }

private:
    std::shared_ptr<DocumentStore> m_store;
    QString m_id;
    QSize m_requestedSize;
    QImage m_image;
    std::atomic<bool> m_cancelled{ false };
};

} // namespace

DocumentImageProvider::DocumentImageProvider()
    : QQuickAsyncImageProvider()
    , m_store(std::make_shared<DocumentStore>())
{
}

DocumentImageProvider::~DocumentImageProvider() = default;

QQuickImageResponse* DocumentImageProvider::requestImageResponse(
    const QString& id, const QSize& requestedSize)
{
    auto* response = new DocumentPageResponse(m_store, id, requestedSize);
    m_store->pool.start([response]() {
        dae_qt_begin_background_work();
        response->run();
    });
    return response;
}

void dae_qt_register_document_provider(QQmlApplicationEngine* engine)
{
    if (engine)
        engine->addImageProvider(QStringLiteral("document"),
                                 new DocumentImageProvider());
}

void dae_qt_register_thumbnail_provider_ptr(std::size_t enginePtr)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    dae_qt_register_thumbnail_provider(engine);
}

void dae_qt_register_document_provider_ptr(std::size_t enginePtr)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    dae_qt_register_document_provider(engine);
}

void dae_qt_register_file_icon_provider_ptr(std::size_t enginePtr)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    dae_qt_register_file_icon_provider(engine);
}

void dae_qt_register_file_glyph_provider_ptr(std::size_t enginePtr)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    dae_qt_register_file_glyph_provider(engine);
}

void dae_qt_register_glyph_provider_ptr(std::size_t enginePtr)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    dae_qt_register_glyph_provider(engine);
}

namespace {

QImage renderPngWithQtReader(const QString& path, int dimension)
{
    QImageReader reader(path);
    reader.setAutoTransform(true);
    const QSize original = reader.size();
    if (original.isValid() && original.width() > 0 && original.height() > 0) {
        const QSize target =
            original.scaled(dimension, dimension, Qt::KeepAspectRatio);
        if (target.isValid())
            reader.setScaledSize(target);
    }
    QImage image = reader.read();
    return scaleThumbnail(image, dimension);
}

QImage renderPngForBench(const QString& path, int dimension, bool native)
{
    if (!native)
        return renderPngWithQtReader(path, dimension);
    QImage image = decodePngNative(path);
    if (image.isNull())
        return renderPngWithQtReader(path, dimension);
    return scaleThumbnail(image, dimension);
}

double medianMs(QVector<double> samples)
{
    std::sort(samples.begin(), samples.end());
    return samples.isEmpty() ? 0.0 : samples[samples.size() / 2];
}

} // namespace

rust::String dae_qt_benchmark_png_thumbnail_directory_rs(
    rust::Str directory, int dimension, int rounds)
{
    const QString path = QString::fromUtf8(directory.data(), int(directory.size()));
    QDir dir(path);
    const QFileInfoList entries =
        dir.entryInfoList(QStringList() << QStringLiteral("*.png")
                                        << QStringLiteral("*.PNG"),
                          QDir::Files | QDir::NoDotAndDotDot, QDir::Name);
    if (entries.isEmpty() || dimension <= 0 || rounds <= 0)
        return rust::String("no PNG files in directory");

    QStringList files;
    for (const QFileInfo& entry : entries)
        files.append(entry.absoluteFilePath());

    // Warm the page cache and both decoder paths before timing.
    for (const QString& file : files) {
        (void)renderPngForBench(file, dimension, false);
        (void)renderPngForBench(file, dimension, true);
    }

    int mismatches = 0;
    for (const QString& file : files) {
        const QImage qt = renderPngForBench(file, dimension, false);
        const QImage native = renderPngForBench(file, dimension, true);
        if (qt.convertToFormat(QImage::Format_ARGB32)
            != native.convertToFormat(QImage::Format_ARGB32)) {
            ++mismatches;
        }
    }

    QVector<double> qtSamples;
    QVector<double> nativeSamples;
    for (int round = 0; round < rounds; ++round) {
        double qtMs = 0.0;
        double nativeMs = 0.0;
        for (const QString& file : files) {
            if (round % 2 == 0) {
                QElapsedTimer timer;
                timer.start();
                (void)renderPngForBench(file, dimension, false);
                qtMs += timer.nsecsElapsed() / 1e6;
                timer.restart();
                (void)renderPngForBench(file, dimension, true);
                nativeMs += timer.nsecsElapsed() / 1e6;
            } else {
                QElapsedTimer timer;
                timer.start();
                (void)renderPngForBench(file, dimension, true);
                nativeMs += timer.nsecsElapsed() / 1e6;
                timer.restart();
                (void)renderPngForBench(file, dimension, false);
                qtMs += timer.nsecsElapsed() / 1e6;
            }
        }
        qtSamples.append(qtMs);
        nativeSamples.append(nativeMs);
    }
    const double qtMedian = medianMs(qtSamples);
    const double nativeMedian = medianMs(nativeSamples);
    const double change = qtMedian > 0.0
        ? (nativeMedian - qtMedian) / qtMedian * 100.0
        : 0.0;
    const QString report =
        QStringLiteral(
            "files=%1 dimension=%2 rounds=%3\n"
            "qt_median=%4 ms\n"
            "native_median=%5 ms\n"
            "change=%6%\n"
            "pixel_mismatches=%7")
            .arg(files.size())
            .arg(dimension)
            .arg(rounds)
            .arg(qtMedian, 0, 'f', 2)
            .arg(nativeMedian, 0, 'f', 2)
            .arg(change, 0, 'f', 1)
            .arg(mismatches);
    const QByteArray utf8 = report.toUtf8();
    return rust::String(utf8.constData(), size_t(utf8.size()));
}

rust::String dae_qt_benchmark_thumbnail_cache_rs(
    rust::Str path, int dimension, std::int64_t modifiedMs,
    std::int64_t sourceSize, rust::Str decoderVersion, int rounds)
{
    if (rounds <= 0)
        return rust::String("invalid rounds");
    const QString file = QString::fromUtf8(path.data(), int(path.size()));
    const std::string version(decoderVersion.data(), decoderVersion.size());
    const char* decoder = version.c_str();

    const QImage mapped = loadMappedCachedThumbnail(
        file, dimension, modifiedMs, sourceSize, decoder);
    const QImage copied = loadCachedThumbnailCopy(
        file, dimension, modifiedMs, sourceSize, decoder);
    const bool mappedLoaded = !mapped.isNull();
    const bool copiedLoaded = !copied.isNull();
    int mismatches = 0;
    if (mappedLoaded && copiedLoaded) {
        const QImage left = mapped.convertToFormat(QImage::Format_ARGB32);
        const QImage right = copied.convertToFormat(QImage::Format_ARGB32);
        if (left.size() != right.size()
            || left.bytesPerLine() != right.bytesPerLine()
            || std::memcmp(left.constBits(), right.constBits(),
                           size_t(left.bytesPerLine()) * size_t(left.height()))
                != 0) {
            ++mismatches;
        }
    } else if (mappedLoaded != copiedLoaded) {
        mismatches = 1;
    }

    QVector<double> mappedSamples;
    QVector<double> copySamples;
    mappedSamples.reserve(rounds);
    copySamples.reserve(rounds);
    for (int round = 0; round < rounds; ++round) {
        QElapsedTimer timer;
        if (round % 2 == 0) {
            timer.start();
            (void)loadMappedCachedThumbnail(file, dimension, modifiedMs,
                                            sourceSize, decoder);
            mappedSamples.append(timer.nsecsElapsed() / 1e6);
            timer.restart();
            (void)loadCachedThumbnailCopy(file, dimension, modifiedMs,
                                          sourceSize, decoder);
            copySamples.append(timer.nsecsElapsed() / 1e6);
        } else {
            timer.start();
            (void)loadCachedThumbnailCopy(file, dimension, modifiedMs,
                                          sourceSize, decoder);
            copySamples.append(timer.nsecsElapsed() / 1e6);
            timer.restart();
            (void)loadMappedCachedThumbnail(file, dimension, modifiedMs,
                                            sourceSize, decoder);
            mappedSamples.append(timer.nsecsElapsed() / 1e6);
        }
    }
    const QString report =
        QStringLiteral(
            "mapped_loaded=%1\n"
            "rust_loaded=%2\n"
            "pixel_mismatches=%3\n"
            "mapped_median=%4 ms\n"
            "rust_median=%5 ms")
            .arg(mappedLoaded ? 1 : 0)
            .arg(copiedLoaded ? 1 : 0)
            .arg(mismatches)
            .arg(medianMs(mappedSamples), 0, 'f', 4)
            .arg(medianMs(copySamples), 0, 'f', 4);
    const QByteArray utf8 = report.toUtf8();
    return rust::String(utf8.constData(), size_t(utf8.size()));
}

} // namespace dae_qt
