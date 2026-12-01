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

inline QImage icon_image(const IconImage& icon)
{
    if (icon.bytes.empty())
        return {};
    if (icon.raw) {
        if (icon.width == 0 || icon.height == 0 || icon.stride == 0)
            return {};
        const QImage::Format format = icon.premultiplied
            ? QImage::Format_RGBA8888_Premultiplied
            : QImage::Format_RGBA8888;
        const QImage borrowed(reinterpret_cast<const uchar*>(icon.bytes.data()),
                              int(icon.width), int(icon.height), int(icon.stride),
                              format);
        if (borrowed.isNull())
            return {};
        // `bytes` belongs to the bridge value, which dies at the end of this
        // call; the caller keeps a texture, so take one copy here rather than
        // leaving QImage pointing into freed memory.
        return borrowed.copy();
    }
    return QImage::fromData(reinterpret_cast<const uchar*>(icon.bytes.data()),
                            int(icon.bytes.size()));
}

} // namespace dae_qt
