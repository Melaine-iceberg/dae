// The JPEG thumbnail shortcut.
//
// A camera JPEG usually carries a small EXIF thumbnail beside its EXIF header.
// Reading that thumbnail costs a few hundred microseconds; decoding the
// full-resolution image through Qt's DCT-scaled path costs milliseconds.
// Everything here is best-effort: a missing, malformed or too-small thumbnail
// returns a null image and the caller falls back to `QImageReader`.

#ifndef DAE_QT_JPEG_THUMBNAIL_H
#define DAE_QT_JPEG_THUMBNAIL_H

#include <QImage>
#include <QString>

namespace dae_qt {

/// Decodes the embedded EXIF thumbnail of `path`, applies the primary image's
/// EXIF orientation, and scales it to fit `dimension` (long edge, px).
/// Returns a null image unless the thumbnail is at least two thirds of the
/// requested edge (at most 1.5x upscale), so the caller keeps the full decode
/// as the fallback for missing, malformed or too-small thumbnails.
QImage decodeJpegExifThumbnail(const QString& path, int dimension);

} // namespace dae_qt

#endif // DAE_QT_JPEG_THUMBNAIL_H
