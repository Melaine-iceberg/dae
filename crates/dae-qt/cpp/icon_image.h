// Turning the bridge's icon payload into a QImage.
//
// The Linux backend sends an SVG as raw RGBA8, already at the requested edge;
// every other answer (and a PNG a theme ships) is an encoded file. Keeping the
// two cases here is what makes the image provider and the drag preview decode
// them the same way.

#pragma once

#include <QImage>

#include "dae-qt/src/icons.rs.h"

namespace dae_qt {

// Adopts raw RGBA8 pixels from a bridge value. The bytes belong to the bridge
// value, which dies at the end of the call; the caller keeps a texture, so take
// one copy here rather than leaving QImage pointing into freed memory.
inline QImage raw_image(const uchar* data, quint32 width, quint32 height,
                        quint32 stride, bool premultiplied, bool bgra = false)
{
    if (width == 0 || height == 0 || stride == 0)
        return {};
    const QImage::Format format = bgra
        ? (premultiplied ? QImage::Format_ARGB32_Premultiplied
                         : QImage::Format_ARGB32)
        : (premultiplied ? QImage::Format_RGBA8888_Premultiplied
                         : QImage::Format_RGBA8888);
    const QImage borrowed(data, int(width), int(height), int(stride), format);
    if (borrowed.isNull())
        return {};
    return borrowed.copy();
}

inline QImage icon_image(const IconImage& icon)
{
    if (icon.bytes.empty())
        return {};
    if (icon.raw) {
        return raw_image(reinterpret_cast<const uchar*>(icon.bytes.data()),
                         icon.width, icon.height, icon.stride,
                         icon.premultiplied);
    }
    return QImage::fromData(reinterpret_cast<const uchar*>(icon.bytes.data()),
                            int(icon.bytes.size()));
}

} // namespace dae_qt
