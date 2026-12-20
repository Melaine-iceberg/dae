#include "jpeg_thumbnail.h"

#include <QBuffer>
#include <QFile>
#include <QImageReader>
#include <QTransform>
#include <QtGlobal>

#include <cstring>

namespace dae_qt {

namespace {

struct ExifThumbnail {
    QByteArray jpeg;
    int orientation = 1;
};

quint16 readTiff16(const uchar* bytes, bool littleEndian)
{
    if (littleEndian)
        return quint16(bytes[0] | (quint16(bytes[1]) << 8));
    return quint16((quint16(bytes[0]) << 8) | bytes[1]);
}

quint32 readTiff32(const uchar* bytes, bool littleEndian)
{
    if (littleEndian) {
        return quint32(bytes[0]) | (quint32(bytes[1]) << 8)
            | (quint32(bytes[2]) << 16) | (quint32(bytes[3]) << 24);
    }
    return (quint32(bytes[0]) << 24) | (quint32(bytes[1]) << 16)
        | (quint32(bytes[2]) << 8) | quint32(bytes[3]);
}

bool readExact(QFile& file, void* buffer, qint64 length)
{
    return file.read(static_cast<char*>(buffer), length) == length;
}

/// Parses one TIFF IFD. IFD0 contributes the orientation and the next-IFD
/// pointer; IFD1 carries the thumbnail's offset and byte length.
bool parseTiffIfd(const uchar* tiff, qsizetype size, bool littleEndian,
                  quint32 offset, bool thumbnailIfd, int* orientation,
                  quint32* jpegOffset, quint32* jpegLength, quint32* nextOffset)
{
    if (offset < 8 || quint64(offset) + 2 > quint64(size))
        return false;
    const quint16 entries = readTiff16(tiff + offset, littleEndian);
    const quint64 first = quint64(offset) + 2;
    const quint64 after = first + quint64(entries) * 12;
    if (after + 4 > quint64(size))
        return false;

    for (quint16 index = 0; index < entries; ++index) {
        const uchar* entry = tiff + first + quint64(index) * 12;
        const quint16 tag = readTiff16(entry, littleEndian);
        const quint16 type = readTiff16(entry + 2, littleEndian);
        const quint32 components = readTiff32(entry + 4, littleEndian);
        if (components != 1)
            continue;

        if (thumbnailIfd) {
            if (type != 4 && type != 3)
                continue;
            const quint32 value = type == 4
                ? readTiff32(entry + 8, littleEndian)
                : readTiff16(entry + 8, littleEndian);
            if (tag == 0x0201)
                *jpegOffset = value;
            else if (tag == 0x0202)
                *jpegLength = value;
        } else if (tag == 0x0112 && type == 3) {
            const int value = readTiff16(entry + 8, littleEndian);
            if (value >= 1 && value <= 8)
                *orientation = value;
        }
    }

    *nextOffset = readTiff32(tiff + after, littleEndian);
    return true;
}

bool parseExifThumbnail(const QByteArray& tiffData, ExifThumbnail* result)
{
    if (tiffData.size() < 8)
        return false;
    const uchar* tiff = reinterpret_cast<const uchar*>(tiffData.constData());
    bool littleEndian;
    if (tiff[0] == 'I' && tiff[1] == 'I')
        littleEndian = true;
    else if (tiff[0] == 'M' && tiff[1] == 'M')
        littleEndian = false;
    else
        return false;
    if (readTiff16(tiff + 2, littleEndian) != 42)
        return false;

    const quint32 ifd0 = readTiff32(tiff + 4, littleEndian);
    int orientation = 1;
    quint32 ifd1 = 0;
    if (!parseTiffIfd(tiff, tiffData.size(), littleEndian, ifd0, false,
                      &orientation, nullptr, nullptr, &ifd1))
        return false;
    if (ifd1 == 0)
        return false;

    quint32 jpegOffset = 0;
    quint32 jpegLength = 0;
    quint32 ignored = 0;
    if (!parseTiffIfd(tiff, tiffData.size(), littleEndian, ifd1, true,
                      &orientation, &jpegOffset, &jpegLength, &ignored))
        return false;
    if (jpegOffset == 0 || jpegLength < 4
        || quint64(jpegOffset) + quint64(jpegLength) > quint64(tiffData.size()))
        return false;
    if (jpegLength > 1024 * 1024)
        return false;
    if (tiff[jpegOffset] != 0xff || tiff[jpegOffset + 1] != 0xd8)
        return false;

    result->jpeg = tiffData.mid(qsizetype(jpegOffset), qsizetype(jpegLength));
    result->orientation = orientation;
    return true;
}

/// Walks the JPEG header segments looking for APP1/Exif, without touching the
/// entropy-coded image data. Non-APP segments (C2PA, ICC, comments) are
/// skipped by seeking.
bool readExifThumbnail(const QString& path, ExifThumbnail* result)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly))
        return false;
    const qint64 fileSize = file.size();
    if (fileSize < 4)
        return false;

    uchar soi[2];
    if (!readExact(file, soi, 2) || soi[0] != 0xff || soi[1] != 0xd8)
        return false;

    while (file.pos() + 2 <= fileSize) {
        uchar byte = 0;
        // Find the next marker prefix. Bytes before it are fill/garbage.
        do {
            if (!readExact(file, &byte, 1))
                return false;
        } while (byte != 0xff);

        // A run of 0xff bytes is one marker prefix plus fill bytes.
        do {
            if (!readExact(file, &byte, 1))
                return false;
        } while (byte == 0xff);

        if (byte == 0x00)
            continue;
        if (byte == 0xd9 || byte == 0xda)
            return false; // EOI or SOS: no EXIF before the image data
        if (byte == 0x01 || (byte >= 0xd0 && byte <= 0xd8))
            continue;     // standalone markers without a length

        uchar lengthBytes[2];
        if (!readExact(file, lengthBytes, 2))
            return false;
        const qint64 length = (qint64(lengthBytes[0]) << 8) | lengthBytes[1];
        if (length < 2)
            return false;
        const qint64 payloadLength = length - 2;
        const qint64 payloadStart = file.pos();
        if (payloadStart + payloadLength > fileSize)
            return false;

        if (byte == 0xe1 && payloadLength >= 6) {
            uchar prefix[6];
            if (!readExact(file, prefix, 6))
                return false;
            if (std::memcmp(prefix, "Exif\0\0", 6) == 0) {
                const QByteArray tiff = file.read(payloadLength - 6);
                if (tiff.size() != payloadLength - 6)
                    return false;
                if (parseExifThumbnail(tiff, result))
                    return true;
            } else if (!file.seek(payloadStart + payloadLength)) {
                return false;
            }
        } else if (!file.seek(payloadStart + payloadLength)) {
            return false;
        }
    }
    return false;
}

/// Applies the primary image's EXIF orientation exactly as
/// `QImageReader::setAutoTransform(true)` does for the same tag.
QImage applyExifOrientation(QImage image, int orientation)
{
    switch (orientation) {
    case 2:
        return image.flipped(Qt::Horizontal);
    case 3:
        return image.transformed(QTransform().rotate(180));
    case 4:
        return image.flipped(Qt::Vertical);
    case 5:
        return image.transformed(QTransform().rotate(90)).flipped(Qt::Horizontal);
    case 6:
        return image.transformed(QTransform().rotate(90));
    case 7:
        return image.flipped(Qt::Horizontal).transformed(QTransform().rotate(90));
    case 8:
        return image.transformed(QTransform().rotate(270));
    default:
        return image;
    }
}

} // namespace

QImage decodeJpegExifThumbnail(const QString& path, int dimension)
{
    if (dimension <= 0)
        return {};

    ExifThumbnail embedded;
    if (!readExifThumbnail(path, &embedded))
        return {};

    QBuffer buffer;
    buffer.setData(embedded.jpeg);
    if (!buffer.open(QIODevice::ReadOnly))
        return {};
    QImageReader reader(&buffer);
    reader.setAutoTransform(false);
    // A malformed thumbnail header must not be allowed to demand a huge
    // allocation. On the small side, allow up to 1.5x upscaling for a grid
    // tile (a 160 px camera thumbnail at a 228 px high-DPI request), but not
    // more: past that the original decode is visibly better.
    const QSize embeddedSize = reader.size();
    const int longEdge = qMax(embeddedSize.width(), embeddedSize.height());
    if (!embeddedSize.isValid() || embeddedSize.width() <= 0
        || embeddedSize.height() <= 0
        || qint64(longEdge) * 3 < qint64(dimension) * 2
        || longEdge > 16384
        || quint64(embeddedSize.width()) * quint64(embeddedSize.height())
            > 64ull * 1024 * 1024)
        return {};
    QImage image = reader.read();
    if (image.isNull())
        return {};

    image = applyExifOrientation(image, embedded.orientation);
    if (qMax(image.width(), image.height()) != dimension) {
        // SmoothTransformation is several times slower on straight-alpha
        // images because Qt converts to premultiplied and back internally.
        if (image.format() != QImage::Format_ARGB32_Premultiplied)
            image = image.convertToFormat(QImage::Format_ARGB32_Premultiplied);
        image = image.scaled(dimension, dimension, Qt::KeepAspectRatio,
                             Qt::SmoothTransformation);
    }
    return image;
}

} // namespace dae_qt
