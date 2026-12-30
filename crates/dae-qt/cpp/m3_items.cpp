#include "m3_items.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QEvent>
#include <QFont>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMatrix4x4>
#include <QPainter>
#include <QPainterPath>
#include <QPointF>
#include <QQmlEngine>
#include <QQuickAsyncImageProvider>
#include <QQuickImageProvider>
#include <QQuickTextureFactory>
#include <QQuickWindow>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QSGMaterial>
#include <QSGMaterialShader>
#include <QSGRendererInterface>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QSGVertexColorMaterial>
#include <QThread>
#include <QTime>
#include <QVector>

#include <QtCore/qtresource.h>
#include <QtMath>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstring>
#include <memory>

static void initM3ShaderResources()
{
    static const bool initialized = [] {
        Q_INIT_RESOURCE(dae_m3_shaders);
        return true;
    }();
    Q_UNUSED(initialized);
}

namespace dae_qt {

namespace {

constexpr qreal Feather = 1.0; // one logical pixel of alpha ramp at every edge
constexpr int DiscSegments = 64;
constexpr int BlobSegments = 96;

/// A tiny triangle mesh with per-vertex colour, uploaded once per repaint.
struct Mesh
{
    QVector<QSGGeometry::ColoredPoint2D> verts;
    QVector<quint16> idx;

    int vert(qreal x, qreal y, const QColor &c, qreal alpha = 1.0)
    {
        // QSGVertexColorMaterial blends with premultiplied alpha (One, OneMinusSrcAlpha).
        const qreal a = qBound(0.0, alpha * c.alphaF(), 1.0);
        QSGGeometry::ColoredPoint2D v;
        v.x = float(x);
        v.y = float(y);
        v.r = uchar(qRound(c.redF() * a * 255.0));
        v.g = uchar(qRound(c.greenF() * a * 255.0));
        v.b = uchar(qRound(c.blueF() * a * 255.0));
        v.a = uchar(qRound(a * 255.0));
        verts.append(v);
        return verts.size() - 1;
    }
    void tri(int a, int b, int c) { idx << quint16(a) << quint16(b) << quint16(c); }
    void quad(int a, int b, int c, int d) { tri(a, b, c); tri(a, c, d); }
};

/// Updates the scene-graph node for `mesh`, reusing `oldNode`'s geometry and
/// material across animation frames and only rewriting the vertex/index data.
QSGNode *updateMeshNode(QSGNode *oldNode, const Mesh &mesh)
{
    if (mesh.verts.isEmpty() || mesh.idx.isEmpty()) {
        delete oldNode;
        return nullptr;
    }
    auto *node = dynamic_cast<QSGGeometryNode *>(oldNode);
    if (!node || !node->geometry()
        || !dynamic_cast<QSGVertexColorMaterial *>(node->material())) {
        delete oldNode;
        auto *geometry = new QSGGeometry(QSGGeometry::defaultAttributes_ColoredPoint2D(),
                                         mesh.verts.size(), mesh.idx.size(),
                                         QSGGeometry::UnsignedShortType);
        geometry->setDrawingMode(QSGGeometry::DrawTriangles);
        auto *material = new QSGVertexColorMaterial;
        material->setFlag(QSGMaterial::Blending, true);
        node = new QSGGeometryNode;
        node->setGeometry(geometry);
        node->setMaterial(material);
        node->setFlag(QSGNode::OwnsGeometry, true);
        node->setFlag(QSGNode::OwnsMaterial, true);
    }
    QSGGeometry *geometry = node->geometry();
    if (geometry->vertexCount() != mesh.verts.size()
        || geometry->indexCount() != mesh.idx.size()) {
        geometry->allocate(mesh.verts.size(), mesh.idx.size());
    }
    std::memcpy(geometry->vertexDataAsColoredPoint2D(), mesh.verts.constData(),
                size_t(mesh.verts.size()) * sizeof(QSGGeometry::ColoredPoint2D));
    std::memcpy(geometry->indexDataAsUShort(), mesh.idx.constData(),
                size_t(mesh.idx.size()) * sizeof(quint16));
    geometry->markVertexDataDirty();
    geometry->markIndexDataDirty();
    node->markDirty(QSGNode::DirtyGeometry);
    return node;
}

/// A filled disc with a feathered rim: a solid inner fan plus a one-pixel
/// alpha ring, so the edge reads smooth without MSAA.
void featheredDisc(Mesh &mesh, qreal cx, qreal cy, qreal radius, const QColor &color)
{
    if (radius <= 0)
        return;
    const qreal inner = qMax(qreal(0), radius - Feather);
    const int center = mesh.vert(cx, cy, color);
    QVector<int> inRing, outRing;
    for (int i = 0; i < DiscSegments; ++i) {
        const qreal a = 2 * M_PI * i / DiscSegments;
        const qreal ca = std::cos(a), sa = std::sin(a);
        inRing << mesh.vert(cx + inner * ca, cy + inner * sa, color);
        outRing << mesh.vert(cx + radius * ca, cy + radius * sa, color, 0.0);
    }
    for (int i = 0; i < DiscSegments; ++i) {
        const int j = (i + 1) % DiscSegments;
        mesh.tri(center, inRing[i], inRing[j]);
        mesh.quad(inRing[i], outRing[i], outRing[j], inRing[j]);
    }
}

/// A constant-width stroke along a centreline, extruded along the local normal
/// and feathered on both sides, with a round cap (a disc) at each end.
void featheredStroke(Mesh &mesh, const QVector<QPointF> &line, qreal width,
                     const QColor &color)
{
    const int n = line.size();
    if (n < 2 || width <= 0)
        return;
    const qreal half = width / 2;
    const qreal inner = qMax(qreal(0), half - Feather);
    QVector<int> lin, rin, lout, rout;
    for (int i = 0; i < n; ++i) {
        QPointF tangent;
        if (i == 0)
            tangent = line[1] - line[0];
        else if (i == n - 1)
            tangent = line[n - 1] - line[n - 2];
        else
            tangent = line[i + 1] - line[i - 1];
        const qreal len = std::hypot(tangent.x(), tangent.y());
        QPointF normal = len > 1e-6 ? QPointF(-tangent.y() / len, tangent.x() / len)
                                    : QPointF(0, 1);
        const QPointF &p = line[i];
        lin << mesh.vert(p.x() + normal.x() * inner, p.y() + normal.y() * inner, color);
        rin << mesh.vert(p.x() - normal.x() * inner, p.y() - normal.y() * inner, color);
        lout << mesh.vert(p.x() + normal.x() * half, p.y() + normal.y() * half, color, 0.0);
        rout << mesh.vert(p.x() - normal.x() * half, p.y() - normal.y() * half, color, 0.0);
    }
    for (int i = 0; i < n - 1; ++i) {
        mesh.quad(lin[i], rin[i], rin[i + 1], lin[i + 1]);
        mesh.quad(lout[i], lin[i], lin[i + 1], lout[i + 1]);
        mesh.quad(rin[i], rout[i], rout[i + 1], rin[i + 1]);
    }
    featheredDisc(mesh, line.first().x(), line.first().y(), half, color);
    featheredDisc(mesh, line.last().x(), line.last().y(), half, color);
}

qreal easeOutBack(qreal t)
{
    constexpr qreal c1 = 1.70158;
    constexpr qreal c3 = c1 + 1;
    const qreal u = t - 1;
    return 1 + c3 * u * u * u + c1 * u * u;
}

qreal superellipse(qreal theta, qreal a, qreal b, qreal n)
{
    const qreal ct = std::cos(theta) / a;
    const qreal st = std::sin(theta) / b;
    return std::pow(std::pow(std::fabs(ct), n) + std::pow(std::fabs(st), n), -1.0 / n);
}

/// The seven silhouettes of the loading indicator, as polar radius functions
/// sampled at the same angles so any two can be interpolated point for point.
qreal loaderShapeRadius(int shape, qreal theta)
{
    switch (shape) {
    case 0: return 1.0 + 0.15 * std::cos(12 * theta);          // soft burst
    case 1: return 1.0 + 0.11 * std::cos(9 * theta);           // 9-sided cookie
    case 2: {                                                  // pentagon
        const qreal seg = 2 * M_PI / 5;
        const qreal a = std::fmod(theta + seg / 2, seg) - seg / 2;
        const qreal rp = std::cos(M_PI / 5) / std::cos(a);
        return 0.86 * rp + 0.14;
    }
    case 3: return superellipse(theta, 1.22, 0.82, 4.0);       // pill
    case 4: return 1.0 + 0.20 * std::cos(8 * theta);           // sunny
    case 5: return 1.0 + 0.16 * std::cos(4 * theta);           // 4-sided cookie
    default: return superellipse(theta, 1.12, 0.86, 2.0);      // oval
    }
}

} // namespace

// ── M3ProgressItem ──────────────────────────────────────────────────────────

M3ProgressItem::M3ProgressItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    m_anim.setStartValue(0.0);
    m_anim.setEndValue(1.0);
    m_anim.setDuration(1400);
    m_anim.setLoopCount(-1);
    m_anim.setEasingCurve(QEasingCurve::Linear);
    connect(&m_anim, &QVariantAnimation::valueChanged, this, [this](const QVariant &v) {
        m_clock = v.toReal();
        update();
    });
}

void M3ProgressItem::setValue(qreal value)
{
    value = qBound(qreal(0), value, qreal(1));
    if (qFuzzyCompare(m_value, value))
        return;
    m_value = value;
    emit valueChanged();
    syncAnimation();
    update();
}

void M3ProgressItem::setIndeterminate(bool on)
{
    if (m_indeterminate == on)
        return;
    m_indeterminate = on;
    emit indeterminateChanged();
    syncAnimation();
    update();
}

void M3ProgressItem::setWavy(bool on)
{
    if (m_wavy == on)
        return;
    m_wavy = on;
    emit wavyChanged();
    syncAnimation();
    update();
}

void M3ProgressItem::setAnimateWave(bool on)
{
    if (m_animateWave == on)
        return;
    m_animateWave = on;
    emit animateWaveChanged();
    syncAnimation();
    update();
}

void M3ProgressItem::setReduceMotion(bool on)
{
    if (m_reduceMotion == on)
        return;
    m_reduceMotion = on;
    emit reduceMotionChanged();
    syncAnimation();
    update();
}

void M3ProgressItem::setThickness(qreal thickness)
{
    thickness = qMax(qreal(1), thickness);
    if (qFuzzyCompare(m_thickness, thickness))
        return;
    m_thickness = thickness;
    emit thicknessChanged();
    update();
}

void M3ProgressItem::setActiveColor(const QColor &color)
{
    if (m_activeColor == color)
        return;
    m_activeColor = color;
    emit activeColorChanged();
    update();
}

void M3ProgressItem::setTrackColor(const QColor &color)
{
    if (m_trackColor == color)
        return;
    m_trackColor = color;
    emit trackColorChanged();
    update();
}

void M3ProgressItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemVisibleHasChanged) {
        syncAnimation();
        update();
    }
}

void M3ProgressItem::componentComplete()
{
    QQuickItem::componentComplete();
    syncAnimation();
    update();
}

void M3ProgressItem::syncAnimation()
{
    // Determinate bars stay static by default so steady rows cost no frames.
    // Callers showing an active long-running task opt in with `animateWave`.
    const bool animateDeterminate = m_animateWave && m_wavy && m_value > 0.001 && m_value < 0.999;
    const bool animate = isVisible() && !m_reduceMotion && (m_indeterminate || animateDeterminate);
    if (animate && m_anim.state() != QAbstractAnimation::Running)
        m_anim.start();
    else if (!animate && m_anim.state() == QAbstractAnimation::Running)
        m_anim.stop();
}

QSGNode *M3ProgressItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    const qreal w = width();
    const qreal h = height();
    if (w <= 0 || h <= 0 || !isVisible()) {
        delete oldNode;
        return nullptr;
    }

    Mesh mesh;
    const qreal mid = h / 2;
    const qreal stroke = qMin(m_thickness, h);
    const bool wavy = m_wavy && !m_reduceMotion && h >= stroke + 4;
    const qreal amplitude = wavy ? qMin(qreal(3), (h - stroke) / 2 - Feather) : 0;
    const qreal wavelength = 40;
    const qreal gap = 4;
    const qreal dotRadius = 2;

    auto waveLine = [&](qreal x0, qreal x1, qreal phase, qreal amp) {
        QVector<QPointF> line;
        if (x1 <= x0)
            return line;
        const qreal step = 2;
        for (qreal x = x0; x < x1; x += step) {
            const qreal y = mid + amp * std::sin(2 * M_PI * (x - phase) / wavelength);
            line << QPointF(x, y);
        }
        const qreal y = mid + amp * std::sin(2 * M_PI * (x1 - phase) / wavelength);
        line << QPointF(x1, y);
        return line;
    };

    if (m_indeterminate) {
        // The flat track stays behind a travelling, pulsing wave segment.
        featheredStroke(mesh, {QPointF(0, mid), QPointF(w, mid)}, stroke, m_trackColor);
        const qreal segLen = qMax(qreal(40), w * 0.35);
        qreal start, length;
        if (m_reduceMotion) {
            length = segLen;
            start = (w - length) / 2;
        } else {
            const qreal pulse = 0.6 + 0.4 * std::sin(M_PI * m_clock);
            length = segLen * pulse;
            start = -length + (w + 2 * length) * m_clock;
        }
        const qreal x0 = qMax(qreal(0), start);
        const qreal x1 = qMin(w, start + length);
        const qreal phase = m_reduceMotion ? 0 : m_clock * wavelength * 3;
        featheredStroke(mesh, waveLine(x0, x1, phase, amplitude), stroke, m_activeColor);
    } else {
        const bool complete = m_value >= 0.999;
        const qreal usable = qMax(qreal(0), w - (wavy && !complete ? 8 : 0));
        const qreal activeEnd = m_value * usable;
        // Ease wave amplitude down near 0% and 100% per M3 Expressive spec.
        const qreal edgeFade = qMin(qreal(1), qMin(m_value / 0.08, (1.0 - m_value) / 0.06));
        const qreal detAmp = amplitude * edgeFade;
        const qreal phase = (m_animateWave && !m_reduceMotion) ? m_clock * wavelength : 0;
        if (wavy) {
            featheredStroke(mesh, waveLine(0, activeEnd, phase, detAmp), stroke, m_activeColor);
            if (!complete) {
                const qreal trackStart = activeEnd > 0 ? qMin(activeEnd + gap, usable) : 0;
                if (usable > trackStart) {
                    featheredStroke(mesh, {QPointF(trackStart, mid), QPointF(usable, mid)},
                                    stroke, m_trackColor);
                }
                featheredDisc(mesh, w - dotRadius - 1, mid, dotRadius, m_activeColor);
            }
        } else {
            // Flat fallback: a rounded active bar over the full track.
            featheredStroke(mesh, {QPointF(0, mid), QPointF(w, mid)}, stroke, m_trackColor);
            if (activeEnd > 0)
                featheredStroke(mesh, {QPointF(0, mid), QPointF(activeEnd, mid)},
                                stroke, m_activeColor);
        }
    }

    return updateMeshNode(oldNode, mesh);
}

// ── M3LoaderItem ────────────────────────────────────────────────────────────

M3LoaderItem::M3LoaderItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    m_anim.setStartValue(0.0);
    m_anim.setEndValue(1.0);
    m_anim.setDuration(4200);
    m_anim.setLoopCount(-1);
    m_anim.setEasingCurve(QEasingCurve::Linear);
    connect(&m_anim, &QVariantAnimation::valueChanged, this, [this](const QVariant &v) {
        m_clock = v.toReal();
        update();
    });
}

void M3LoaderItem::setColor(const QColor &color)
{
    if (m_color == color)
        return;
    m_color = color;
    emit colorChanged();
    update();
}

void M3LoaderItem::setContainerColor(const QColor &color)
{
    if (m_containerColor == color)
        return;
    m_containerColor = color;
    emit containerColorChanged();
    update();
}

void M3LoaderItem::setRunning(bool on)
{
    if (m_running == on)
        return;
    m_running = on;
    emit runningChanged();
    syncAnimation();
    update();
}

void M3LoaderItem::setReduceMotion(bool on)
{
    if (m_reduceMotion == on)
        return;
    m_reduceMotion = on;
    emit reduceMotionChanged();
    syncAnimation();
    update();
}

void M3LoaderItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemVisibleHasChanged) {
        syncAnimation();
        update();
    }
}

void M3LoaderItem::componentComplete()
{
    QQuickItem::componentComplete();
    syncAnimation();
    update();
}

void M3LoaderItem::syncAnimation()
{
    const bool animate = isVisible() && m_running && !m_reduceMotion;
    if (animate && m_anim.state() != QAbstractAnimation::Running)
        m_anim.start();
    else if (!animate && m_anim.state() == QAbstractAnimation::Running)
        m_anim.stop();
}

QSGNode *M3LoaderItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    const qreal w = width();
    const qreal h = height();
    if (w <= 0 || h <= 0 || !isVisible()) {
        delete oldNode;
        return nullptr;
    }

    Mesh mesh;
    const qreal cx = w / 2;
    const qreal cy = h / 2;
    const qreal full = qMin(w, h) / 2 - Feather;
    const bool contained = m_containerColor.alpha() > 0;
    if (contained)
        featheredDisc(mesh, cx, cy, full, m_containerColor);
    const qreal baseRadius = contained ? full * 0.62 : full;

    constexpr qreal loopSec = 4.2;
    constexpr qreal slotSec = loopSec / 7;
    constexpr qreal morphSec = slotSec * 0.7;
    constexpr qreal baseSpeed = 1.1;
    constexpr qreal boost = 2.6;

    int from = 0, to = 0;
    qreal eased = 0, angle = 0;
    if (m_running && !m_reduceMotion) {
        const qreal pos = m_clock * 7;
        from = int(std::floor(pos)) % 7;
        to = (from + 1) % 7;
        const qreal local = pos - std::floor(pos);
        const qreal mt = qBound(qreal(0), local / 0.7, qreal(1));
        eased = easeOutBack(mt);
        const qreal elapsed = m_clock * loopSec;
        const qreal completed = from * (2.0 / M_PI) * morphSec;
        const qreal current = (1 - std::cos(M_PI * mt)) / M_PI * morphSec;
        angle = baseSpeed * elapsed + boost * (completed + current);
    }

    QVector<int> inRing, outRing;
    const int center = mesh.vert(cx, cy, m_color);
    for (int i = 0; i < BlobSegments; ++i) {
        const qreal theta = 2 * M_PI * i / BlobSegments;
        const qreal r = baseRadius * ((1 - eased) * loaderShapeRadius(from, theta)
                                      + eased * loaderShapeRadius(to, theta));
        const qreal inner = qMax(qreal(0), r - Feather);
        const qreal a = theta + angle;
        const qreal ca = std::cos(a), sa = std::sin(a);
        inRing << mesh.vert(cx + inner * ca, cy + inner * sa, m_color);
        outRing << mesh.vert(cx + r * ca, cy + r * sa, m_color, 0.0);
    }
    for (int i = 0; i < BlobSegments; ++i) {
        const int j = (i + 1) % BlobSegments;
        mesh.tri(center, inRing[i], inRing[j]);
        mesh.quad(inRing[i], outRing[i], outRing[j], inRing[j]);
    }

    return updateMeshNode(oldNode, mesh);
}

// ── ChromeTabShape ──────────────────────────────────────────────────────────

ChromeTabShape::ChromeTabShape(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
}

void ChromeTabShape::setColor(const QColor &color)
{
    if (m_color == color)
        return;
    m_color = color;
    emit colorChanged();
    update();
}

void ChromeTabShape::setBorderColor(const QColor &color)
{
    if (m_borderColor == color)
        return;
    m_borderColor = color;
    emit borderColorChanged();
    update();
}

void ChromeTabShape::setBorderWidth(qreal width)
{
    width = qMax(qreal(0), width);
    if (qFuzzyCompare(m_borderWidth, width))
        return;
    m_borderWidth = width;
    emit borderWidthChanged();
    update();
}

void ChromeTabShape::setTopRadius(qreal radius)
{
    radius = qMax(qreal(0), radius);
    if (qFuzzyCompare(m_topRadius, radius))
        return;
    m_topRadius = radius;
    emit topRadiusChanged();
    update();
}

void ChromeTabShape::setBottomRadius(qreal radius)
{
    radius = qMax(qreal(0), radius);
    if (qFuzzyCompare(m_bottomRadius, radius))
        return;
    m_bottomRadius = radius;
    emit bottomRadiusChanged();
    update();
}

void ChromeTabShape::setConnected(bool on)
{
    if (m_connected == on)
        return;
    m_connected = on;
    emit connectedChanged();
    update();
}

void ChromeTabShape::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemDevicePixelRatioHasChanged || change == ItemSceneChange
        || change == ItemVisibleHasChanged)
        update();
}

QSGNode *ChromeTabShape::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    const qreal w = width();
    const qreal h = height();
    if (w <= 2 || h <= 2 || !isVisible() || m_color.alpha() == 0) {
        delete oldNode;
        return nullptr;
    }

    const qreal dpr = window() ? qMax(qreal(1.0), window()->effectiveDevicePixelRatio()) : qreal(1.0);
    const qreal px = 1.0 / dpr;
    const qreal halfAA = 0.5 * px;

    Mesh mesh;
    const qreal rawBr = m_connected ? qMin(m_bottomRadius, qMin(w * 0.25, h * 0.5)) : 0.0;
    const qreal br = (rawBr > halfAA + 0.1) ? rawBr : 0.0;
    const qreal bodyW = qMax(qreal(2), w - 2.0 * br);
    const qreal rawTr = qMin(m_topRadius, qMin(bodyW * 0.5, h * 0.5));
    const qreal tr = (rawTr > halfAA + 0.1) ? rawTr : 0.0;
    const qreal rawCornerBottomR = m_connected ? 0.0 : qMin(m_topRadius, qMin(w * 0.5, h * 0.5));
    const qreal cornerBottomR = (rawCornerBottomR > halfAA + 0.1) ? rawCornerBottomR : 0.0;

    // Sample the left half of the symmetric silhouette top-to-bottom, recording
    // each boundary point and its outward unit normal so the 1-device-pixel AA
    // ramp is always perpendicular to the edge (including near horizontal crests
    // and concave flares).
    struct Sample {
        QPointF p;
        QPointF n;
    };
    QVector<Sample> leftSamples;
    constexpr int CornerSteps = 32;
    leftSamples.reserve(CornerSteps * 2 + 4);

    if (tr > 0) {
        for (int i = 0; i <= CornerSteps; ++i) {
            const qreal a = (M_PI / 2.0) * (1.0 - qreal(i) / CornerSteps);
            const qreal ca = std::cos(a);
            const qreal sa = std::sin(a);
            leftSamples << Sample{
                QPointF(br + tr - tr * ca, tr - tr * sa),
                QPointF(-ca, -sa)
            };
        }
    } else {
        leftSamples << Sample{QPointF(br, 0.0), QPointF(-1.0, -1.0)};
    }

    if (m_connected) {
        if (br > 0) {
            for (int i = 0; i <= CornerSteps; ++i) {
                const qreal a = (M_PI / 2.0) * qreal(i) / CornerSteps;
                const qreal ca = std::cos(a);
                const qreal sa = std::sin(a);
                // Avoid duplicating the exact wall-top corner when tr > 0 and h - br == tr.
                if (i == 0 && tr > 0 && qFuzzyCompare(h - br, tr))
                    continue;
                leftSamples << Sample{
                    QPointF(br * ca, (h - br) + br * sa),
                    QPointF(-ca, -sa)
                };
            }
        } else {
            leftSamples << Sample{QPointF(0.0, h), QPointF(-1.0, 0.0)};
        }
    } else {
        if (cornerBottomR > 0) {
            for (int i = 0; i <= CornerSteps; ++i) {
                const qreal a = (M_PI / 2.0) * qreal(i) / CornerSteps;
                const qreal ca = std::cos(a);
                const qreal sa = std::sin(a);
                if (i == 0 && tr > 0 && qFuzzyCompare(h - cornerBottomR, tr))
                    continue;
                leftSamples << Sample{
                    QPointF(cornerBottomR * (1.0 - ca), (h - cornerBottomR) + cornerBottomR * sa),
                    QPointF(-ca, sa)
                };
            }
        } else {
            leftSamples << Sample{QPointF(0.0, h), QPointF(-1.0, 1.0)};
        }
    }

    const int n = leftSamples.size();
    QVector<QPointF> inPosL(n);
    QVector<int> outL(n), inL(n), inR(n), outR(n);
    for (int i = 0; i < n; ++i) {
        const Sample &s = leftSamples[i];
        const qreal outX = s.p.x() + s.n.x() * halfAA;
        const qreal outY = s.p.y() + s.n.y() * halfAA;
        const qreal inX = qMin(w * 0.5, s.p.x() - s.n.x() * halfAA);
        const qreal rawInY = s.p.y() - s.n.y() * halfAA;
        const qreal inY = m_connected ? qMin(h, rawInY) : qBound(qreal(0), rawInY, h);

        inPosL[i] = QPointF(inX, inY);
        outL[i] = mesh.vert(outX, outY, m_color, 0.0);
        inL[i] = mesh.vert(inX, inY, m_color, 1.0);
        inR[i] = mesh.vert(w - inX, inY, m_color, 1.0);
        outR[i] = mesh.vert(w - outX, outY, m_color, 0.0);
    }

    // Top horizontal AA ramp connecting the left and right crest samples.
    mesh.quad(outL.first(), outR.first(), inR.first(), inL.first());

    for (int i = 0; i < n - 1; ++i) {
        mesh.quad(outL[i], inL[i], inL[i + 1], outL[i + 1]);
        mesh.quad(inR[i], outR[i], outR[i + 1], inR[i + 1]);
        if (inPosL[i + 1].y() > inPosL[i].y() + 1e-6)
            mesh.quad(inL[i], inR[i], inR[i + 1], inL[i + 1]);
    }

    if (!m_connected)
        mesh.quad(inL.last(), inR.last(), outR.last(), outL.last());

    // Optional hairline contour along the outer edge (left flare -> top -> right flare).
    if (m_borderWidth > 0.01 && m_borderColor.alpha() > 0) {
        QVector<Sample> contour;
        contour.reserve(n * 2);
        for (int i = n - 1; i >= 0; --i) {
            const Sample &s = leftSamples[i];
            const qreal len = std::hypot(s.n.x(), s.n.y());
            const QPointF unitN = len > 1e-6 ? (s.n / len) : QPointF(0.0, -1.0);
            contour << Sample{s.p, unitN};
        }
        for (int i = 0; i < n; ++i) {
            const Sample &s = leftSamples[i];
            const qreal len = std::hypot(s.n.x(), s.n.y());
            const QPointF unitN = len > 1e-6 ? (s.n / len) : QPointF(0.0, -1.0);
            contour << Sample{QPointF(w - s.p.x(), s.p.y()), QPointF(-unitN.x(), unitN.y())};
        }
        if (!m_connected)
            contour << contour.first();

        const qreal strokeW = m_borderWidth;
        const int cn = contour.size();
        auto clampBorderY = [&](qreal y) {
            return m_connected ? qMin(h, y) : y;
        };

        if (strokeW <= px) {
            const qreal peakAlpha = qBound(qreal(0), strokeW / px, qreal(1));
            QVector<int> bOut(cn), bMid(cn), bIn(cn);
            for (int i = 0; i < cn; ++i) {
                const QPointF center = contour[i].p - contour[i].n * (0.5 * px);
                const QPointF pOut = center + contour[i].n * px;
                const QPointF pIn = center - contour[i].n * px;
                bOut[i] = mesh.vert(pOut.x(), clampBorderY(pOut.y()), m_borderColor, 0.0);
                bMid[i] = mesh.vert(center.x(), clampBorderY(center.y()), m_borderColor, peakAlpha);
                bIn[i] = mesh.vert(pIn.x(), clampBorderY(pIn.y()), m_borderColor, 0.0);
            }
            for (int i = 0; i < cn - 1; ++i) {
                mesh.quad(bOut[i], bMid[i], bMid[i + 1], bOut[i + 1]);
                mesh.quad(bMid[i], bIn[i], bIn[i + 1], bMid[i + 1]);
            }
        } else {
            const qreal halfSolid = 0.5 * (strokeW - px);
            const qreal outerSpan = halfSolid + px;
            QVector<int> bOutF(cn), bOutS(cn), bInS(cn), bInF(cn);
            for (int i = 0; i < cn; ++i) {
                const QPointF center = contour[i].p - contour[i].n * (0.5 * strokeW);
                const QPointF pOutF = center + contour[i].n * outerSpan;
                const QPointF pOutS = center + contour[i].n * halfSolid;
                const QPointF pInS = center - contour[i].n * halfSolid;
                const QPointF pInF = center - contour[i].n * outerSpan;
                bOutF[i] = mesh.vert(pOutF.x(), clampBorderY(pOutF.y()), m_borderColor, 0.0);
                bOutS[i] = mesh.vert(pOutS.x(), clampBorderY(pOutS.y()), m_borderColor, 1.0);
                bInS[i] = mesh.vert(pInS.x(), clampBorderY(pInS.y()), m_borderColor, 1.0);
                bInF[i] = mesh.vert(pInF.x(), clampBorderY(pInF.y()), m_borderColor, 0.0);
            }
            for (int i = 0; i < cn - 1; ++i) {
                mesh.quad(bOutF[i], bOutS[i], bOutS[i + 1], bOutF[i + 1]);
                mesh.quad(bOutS[i], bInS[i], bInS[i + 1], bOutS[i + 1]);
                mesh.quad(bInS[i], bInF[i], bInF[i + 1], bInS[i + 1]);
            }
        }
    }

    return updateMeshNode(oldNode, mesh);
}

// ── InkRippleItem ───────────────────────────────────────────────────────────

namespace {

qreal rayToRoundedRect(qreal ox, qreal oy, qreal dx, qreal dy, qreal w, qreal h, qreal r)
{
    const qreal clampedR = qMax(qreal(0), qMin(r, qMin(w, h) * 0.5));
    auto rayBox = [](qreal x0, qreal y0, qreal vx, qreal vy,
                     qreal xMin, qreal yMin, qreal xMax, qreal yMax) -> qreal {
        qreal tMax = 1e9;
        if (std::fabs(vx) > 1e-6) {
            const qreal tx = (vx > 0 ? xMax - x0 : xMin - x0) / vx;
            tMax = qMin(tMax, tx);
        }
        if (std::fabs(vy) > 1e-6) {
            const qreal ty = (vy > 0 ? yMax - y0 : yMin - y0) / vy;
            tMax = qMin(tMax, ty);
        }
        return qMax(qreal(0), tMax);
    };

    const qreal t = rayBox(ox, oy, dx, dy, 0.0, 0.0, w, h);
    if (clampedR <= 0.5)
        return t;

    const qreal hx = ox + dx * t;
    const qreal hy = oy + dy * t;
    // Check if the hit on the outer box fell inside one of the four corner cutouts.
    qreal cx = -1.0, cy = -1.0;
    if (hx < clampedR && hy < clampedR) {
        cx = clampedR;
        cy = clampedR;
    } else if (hx > w - clampedR && hy < clampedR) {
        cx = w - clampedR;
        cy = clampedR;
    } else if (hx < clampedR && hy > h - clampedR) {
        cx = clampedR;
        cy = h - clampedR;
    } else if (hx > w - clampedR && hy > h - clampedR) {
        cx = w - clampedR;
        cy = h - clampedR;
    }

    if (cx < 0)
        return t;

    // Solve |(o + s*d) - c|^2 = r^2 for the positive root s.
    const qreal fx = ox - cx;
    const qreal fy = oy - cy;
    const qreal b = fx * dx + fy * dy;
    const qreal c = fx * fx + fy * fy - clampedR * clampedR;
    const qreal disc = b * b - c;
    if (disc < 0)
        return t;
    const qreal s = -b + std::sqrt(disc);
    return qBound(qreal(0), s, t);
}

} // namespace

InkRippleItem::InkRippleItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);

    m_expandAnim.setStartValue(0.0);
    m_expandAnim.setEndValue(1.0);
    m_expandAnim.setDuration(260);
    m_expandAnim.setEasingCurve(QEasingCurve::OutCubic);
    connect(&m_expandAnim, &QVariantAnimation::valueChanged, this, [this](const QVariant &v) {
        m_progress = v.toReal();
        update();
    });
    connect(&m_expandAnim, &QVariantAnimation::finished, this, [this]() {
        if (!m_pressed && m_fadeAnim.state() != QAbstractAnimation::Running)
            m_fadeAnim.start();
    });

    m_fadeAnim.setStartValue(1.0);
    m_fadeAnim.setEndValue(0.0);
    m_fadeAnim.setDuration(220);
    m_fadeAnim.setEasingCurve(QEasingCurve::OutQuad);
    connect(&m_fadeAnim, &QVariantAnimation::valueChanged, this, [this](const QVariant &v) {
        m_fade = v.toReal();
        update();
    });
    connect(&m_fadeAnim, &QVariantAnimation::finished, this, [this]() {
        m_active = false;
        m_progress = 0.0;
        m_fade = 0.0;
        update();
    });
}

void InkRippleItem::setColor(const QColor &color)
{
    if (m_color == color)
        return;
    m_color = color;
    emit colorChanged();
    update();
}

void InkRippleItem::setRadius(qreal radius)
{
    radius = qMax(qreal(0), radius);
    if (qFuzzyCompare(m_radius, radius))
        return;
    m_radius = radius;
    emit radiusChanged();
    update();
}

void InkRippleItem::setReduceMotion(bool on)
{
    if (m_reduceMotion == on)
        return;
    m_reduceMotion = on;
    emit reduceMotionChanged();
    if (on)
        stopAnimations();
}

void InkRippleItem::stopAnimations()
{
    m_expandAnim.stop();
    m_fadeAnim.stop();
    m_active = false;
    m_pressed = false;
    m_progress = 0.0;
    m_fade = 0.0;
    update();
}

void InkRippleItem::burst(qreal x, qreal y)
{
    if (m_reduceMotion || !isVisible())
        return;
    const qreal w = width();
    const qreal h = height();
    if (w <= 0 || h <= 0)
        return;
    m_originX = (x >= 0 && x <= w) ? x : w * 0.5;
    m_originY = (y >= 0 && y <= h) ? y : h * 0.5;
    m_pressed = true;
    m_active = true;
    m_fade = 1.0;
    m_progress = 0.12;
    m_fadeAnim.stop();
    m_expandAnim.stop();
    m_expandAnim.start();
    update();
}

void InkRippleItem::release()
{
    m_pressed = false;
    if (!m_active)
        return;
    if (m_expandAnim.state() != QAbstractAnimation::Running
        || m_progress > 0.55) {
        if (m_fadeAnim.state() != QAbstractAnimation::Running)
            m_fadeAnim.start();
    }
}

void InkRippleItem::pulse()
{
    burst(width() * 0.5, height() * 0.5);
    release();
}

void InkRippleItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemVisibleHasChanged && !isVisible())
        stopAnimations();
}

QSGNode *InkRippleItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    const qreal w = width();
    const qreal h = height();
    if (!m_active || m_fade <= 0.005 || w <= 1 || h <= 1 || !isVisible()) {
        delete oldNode;
        return nullptr;
    }

    const qreal ox = qBound(qreal(0), m_originX < 0 ? w * 0.5 : m_originX, w);
    const qreal oy = qBound(qreal(0), m_originY < 0 ? h * 0.5 : m_originY, h);
    const qreal maxDist = qMax(
        qMax(std::hypot(ox, oy), std::hypot(w - ox, oy)),
        qMax(std::hypot(ox, h - oy), std::hypot(w - ox, h - oy)));
    const qreal rippleR = maxDist * (0.18 + 0.92 * m_progress);

    QColor c = m_color;
    c.setAlphaF(c.alphaF() * m_fade);

    Mesh mesh;
    constexpr int Segments = 64;
    const int center = mesh.vert(ox, oy, c, 1.0);
    QVector<int> inRing, outRing;
    for (int i = 0; i < Segments; ++i) {
        const qreal a = 2.0 * M_PI * i / Segments;
        const qreal ca = std::cos(a);
        const qreal sa = std::sin(a);
        const qreal wallDist = rayToRoundedRect(ox, oy, ca, sa, w, h, m_radius);
        const qreal r = qMin(rippleR, wallDist);
        const qreal feather = qMin(r, (r < wallDist - 0.5) ? qMax(qreal(4.0), rippleR * 0.16) : 1.0);
        const qreal inner = qMax(qreal(0), r - feather);
        inRing << mesh.vert(ox + inner * ca, oy + inner * sa, c, 1.0);
        outRing << mesh.vert(ox + r * ca, oy + r * sa, c, 0.0);
    }
    for (int i = 0; i < Segments; ++i) {
        const int j = (i + 1) % Segments;
        mesh.tri(center, inRing[i], inRing[j]);
        mesh.quad(inRing[i], outRing[i], outRing[j], inRing[j]);
    }

    return updateMeshNode(oldNode, mesh);
}

// ── ChromeSpinnerItem ───────────────────────────────────────────────────────

ChromeSpinnerItem::ChromeSpinnerItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    m_anim.setStartValue(0.0);
    m_anim.setEndValue(1.0);
    m_anim.setDuration(1333);
    m_anim.setLoopCount(-1);
    m_anim.setEasingCurve(QEasingCurve::Linear);
    connect(&m_anim, &QVariantAnimation::valueChanged, this, [this](const QVariant &v) {
        m_clock = v.toReal();
        update();
    });
}

void ChromeSpinnerItem::setColor(const QColor &color)
{
    if (m_color == color)
        return;
    m_color = color;
    emit colorChanged();
    update();
}

void ChromeSpinnerItem::setStrokeWidth(qreal width)
{
    width = qMax(qreal(1), width);
    if (qFuzzyCompare(m_strokeWidth, width))
        return;
    m_strokeWidth = width;
    emit strokeWidthChanged();
    update();
}

void ChromeSpinnerItem::setRunning(bool on)
{
    if (m_running == on)
        return;
    m_running = on;
    emit runningChanged();
    syncAnimation();
    update();
}

void ChromeSpinnerItem::setReduceMotion(bool on)
{
    if (m_reduceMotion == on)
        return;
    m_reduceMotion = on;
    emit reduceMotionChanged();
    syncAnimation();
    update();
}

void ChromeSpinnerItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemVisibleHasChanged) {
        syncAnimation();
        update();
    }
}

void ChromeSpinnerItem::componentComplete()
{
    QQuickItem::componentComplete();
    syncAnimation();
    update();
}

void ChromeSpinnerItem::syncAnimation()
{
    const bool animate = isVisible() && m_running && !m_reduceMotion;
    if (animate && m_anim.state() != QAbstractAnimation::Running)
        m_anim.start();
    else if (!animate && m_anim.state() == QAbstractAnimation::Running)
        m_anim.stop();
}

QSGNode *ChromeSpinnerItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    const qreal w = width();
    const qreal h = height();
    if (w <= 2 || h <= 2 || !isVisible() || !m_running) {
        delete oldNode;
        return nullptr;
    }

    const qreal cx = w * 0.5;
    const qreal cy = h * 0.5;
    const qreal stroke = qMin(m_strokeWidth, qMin(w, h) * 0.35);
    const qreal radius = qMax(qreal(2), qMin(w, h) * 0.5 - stroke * 0.5 - Feather * 0.5);

    qreal startAngle = -M_PI * 0.5;
    qreal sweepAngle = M_PI * 1.4;
    if (!m_reduceMotion) {
        const qreal baseRot = m_clock * 2.0 * M_PI * 1.5;
        const qreal phase = std::fmod(m_clock * 2.0, 1.0);
        // Smooth Chrome/Material arc breathing: grows from 28° to 260°, then catches tail.
        const qreal grow = phase < 0.5 ? (1.0 - std::cos(M_PI * phase * 2.0)) * 0.5 : 1.0;
        const qreal shrink = phase >= 0.5 ? (1.0 - std::cos(M_PI * (phase - 0.5) * 2.0)) * 0.5 : 0.0;
        const qreal minArc = 0.45;
        const qreal maxArc = 4.4;
        startAngle = baseRot + shrink * (maxArc - minArc);
        sweepAngle = minArc + (grow - shrink) * (maxArc - minArc);
    }

    constexpr int ArcSteps = 32;
    QVector<QPointF> arc;
    arc.reserve(ArcSteps + 1);
    for (int i = 0; i <= ArcSteps; ++i) {
        const qreal a = startAngle + sweepAngle * qreal(i) / ArcSteps;
        arc << QPointF(cx + radius * std::cos(a), cy + radius * std::sin(a));
    }

    Mesh mesh;
    featheredStroke(mesh, arc, stroke + Feather, m_color);

    return updateMeshNode(oldNode, mesh);
}


// ── RowSelectionLayerItem ──────────────────────────────────────────────────
//
// One rounded-rectangle mesh per merged selection run, drawn behind the QML
// delegates in `list.contentItem`. Corners are feathered by one device pixel
// with the same inner-solid / outer-transparent vertex ring the M3 indicators
// use, so the plate stays smooth at fractional DPRs without a shader pass.

namespace {

constexpr int RoundedRingSegments = 8;

void featheredRoundedRect(Mesh &mesh,
                          qreal left, qreal top, qreal right, qreal bottom,
                          qreal topLeft, qreal topRight,
                          qreal bottomRight, qreal bottomLeft,
                          const QColor &color, qreal feather)
{
    const qreal width = right - left;
    const qreal height = bottom - top;
    if (width <= 0.0 || height <= 0.0)
        return;
    const qreal maxRadius = qMin(width, height) * 0.5;
    topLeft = qBound(0.0, topLeft, maxRadius);
    topRight = qBound(0.0, topRight, maxRadius);
    bottomRight = qBound(0.0, bottomRight, maxRadius);
    bottomLeft = qBound(0.0, bottomLeft, maxRadius);

    const qreal inset = qBound(0.0, feather, qMin(width, height) * 0.5);
    const qreal innerLeft = left + inset;
    const qreal innerTop = top + inset;
    const qreal innerRight = right - inset;
    const qreal innerBottom = bottom - inset;

    auto ring = [&](qreal l, qreal t, qreal r, qreal b,
                    qreal tl, qreal tr, qreal br, qreal bl,
                    qreal alpha) {
        QVector<int> vertices;
        vertices.reserve(4 * (RoundedRingSegments + 1));
        const struct { qreal cx, cy, radius, start, end; } corners[4] = {
            { l + tl, t + tl, qMax(qreal(0), tl), 180.0, 270.0 },
            { r - tr, t + tr, qMax(qreal(0), tr), 270.0, 360.0 },
            { r - br, b - br, qMax(qreal(0), br), 0.0, 90.0 },
            { l + bl, b - bl, qMax(qreal(0), bl), 90.0, 180.0 },
        };
        for (const auto &corner : corners) {
            for (int i = 0; i <= RoundedRingSegments; ++i) {
                const qreal angle = (corner.start
                    + (corner.end - corner.start) * qreal(i) / RoundedRingSegments)
                    * M_PI / 180.0;
                const qreal x = corner.cx + std::cos(angle) * corner.radius;
                const qreal y = corner.cy + std::sin(angle) * corner.radius;
                vertices << mesh.vert(x, y, color, alpha);
            }
        }
        return vertices;
    };

    const qreal innerTopLeft = qMax(qreal(0), topLeft - inset);
    const qreal innerTopRight = qMax(qreal(0), topRight - inset);
    const qreal innerBottomRight = qMax(qreal(0), bottomRight - inset);
    const qreal innerBottomLeft = qMax(qreal(0), bottomLeft - inset);

    const int center = mesh.vert((innerLeft + innerRight) * 0.5,
                                 (innerTop + innerBottom) * 0.5, color);
    const QVector<int> inner = ring(innerLeft, innerTop, innerRight, innerBottom,
                                    innerTopLeft, innerTopRight,
                                    innerBottomRight, innerBottomLeft, 1.0);
    const QVector<int> outer = ring(left, top, right, bottom,
                                    topLeft, topRight, bottomRight, bottomLeft, 0.0);
    const int count = inner.size();
    for (int i = 0; i < count; ++i) {
        const int j = (i + 1) % count;
        mesh.tri(center, inner[i], inner[j]);
        mesh.quad(inner[i], outer[i], outer[j], inner[j]);
    }
}

} // namespace

RowSelectionLayerItem::RowSelectionLayerItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    setAcceptedMouseButtons(Qt::NoButton);
}

void RowSelectionLayerItem::setColor(const QColor &color)
{
    if (m_color == color)
        return;
    m_color = color;
    emit colorChanged();
    update();
}

void RowSelectionLayerItem::setRadius(qreal radius)
{
    radius = qMax(qreal(0), radius);
    if (qFuzzyCompare(m_radius, radius))
        return;
    m_radius = radius;
    emit radiusChanged();
    refresh();
}

void RowSelectionLayerItem::setHorizontalInset(qreal inset)
{
    if (qFuzzyCompare(m_horizontalInset, inset))
        return;
    m_horizontalInset = inset;
    emit horizontalInsetChanged();
    refresh();
}

void RowSelectionLayerItem::setVerticalInset(qreal inset)
{
    if (qFuzzyCompare(m_verticalInset, inset))
        return;
    m_verticalInset = inset;
    emit verticalInsetChanged();
    refresh();
}

void RowSelectionLayerItem::setBleed(qreal bleed)
{
    bleed = qMax(qreal(0), bleed);
    if (qFuzzyCompare(m_bleed, bleed))
        return;
    m_bleed = bleed;
    emit bleedChanged();
    refresh();
}

void RowSelectionLayerItem::setPixelRatio(qreal ratio)
{
    ratio = qMax(qreal(1), ratio);
    if (qFuzzyCompare(m_pixelRatio, ratio))
        return;
    m_pixelRatio = ratio;
    emit pixelRatioChanged();
    update();
}

void RowSelectionLayerItem::componentComplete()
{
    QQuickItem::componentComplete();
    refresh();
}

void RowSelectionLayerItem::refresh()
{
    if (!isVisible() || !parentItem()) {
        if (!m_runs.isEmpty()) {
            m_runs.clear();
            update();
        }
        return;
    }

    struct Row {
        qreal x, y, width, height;
        bool previousSelected;
        bool nextSelected;
    };
    QVector<Row> rows;
    const QList<QQuickItem *> children = parentItem()->childItems();
    for (QQuickItem *child : children) {
        if (child == this || !child->isVisible()
            || child->width() <= 0 || child->height() <= 0)
            continue;
        const QMetaObject *meta = child->metaObject();
        if (meta->indexOfProperty("selected") < 0
            || !child->property("selected").toBool())
            continue;
        // A drag target keeps its own QML plate: its fill and 2 dp focus ring
        // are transient states that stay in the delegate.
        if (meta->indexOfProperty("dropTarget") >= 0
            && child->property("dropTarget").toBool())
            continue;
        const bool previous = meta->indexOfProperty("previousSelected") >= 0
            && child->property("previousSelected").toBool();
        const bool next = meta->indexOfProperty("nextSelected") >= 0
            && child->property("nextSelected").toBool();
        rows.append({ child->x(), child->y(), child->width(), child->height(),
                      previous, next });
    }
    std::sort(rows.begin(), rows.end(),
              [](const Row &a, const Row &b) { return a.y < b.y; });

    QVector<Run> runs;
    runs.reserve(rows.size());
    for (const Row &row : rows) {
        const qreal left = row.x + m_horizontalInset;
        const qreal right = row.x + row.width - m_horizontalInset;
        if (right <= left)
            continue;
        const qreal top = row.y + (row.previousSelected ? -m_bleed : m_verticalInset);
        const qreal bottom = row.y + row.height
            - (row.nextSelected ? -m_bleed : m_verticalInset);
        if (!runs.isEmpty()) {
            Run &last = runs.last();
            if (last.nextSelected && row.previousSelected
                && qAbs(row.y - last.bottomBase) < 0.01
                && qAbs(left - last.left) < 0.01
                && qAbs(right - last.right) < 0.01) {
                last.bottom = bottom;
                last.bottomBase = row.y + row.height;
                last.bottomLeftRadius = last.bottomRightRadius
                    = row.nextSelected ? 0.0 : m_radius;
                last.nextSelected = row.nextSelected;
                continue;
            }
        }
        Run run;
        run.left = left;
        run.top = top;
        run.right = right;
        run.bottom = bottom;
        run.topLeftRadius = run.topRightRadius
            = row.previousSelected ? 0.0 : m_radius;
        run.bottomLeftRadius = run.bottomRightRadius
            = row.nextSelected ? 0.0 : m_radius;
        run.bottomBase = row.y + row.height;
        run.nextSelected = row.nextSelected;
        runs.append(run);
    }
    m_runs = runs;
    update();
}

QSGNode *RowSelectionLayerItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    if (m_runs.isEmpty()) {
        delete oldNode;
        return nullptr;
    }
    const qreal feather = 1.0 / qMax(qreal(1), m_pixelRatio);
    Mesh mesh;
    for (const Run &run : m_runs) {
        featheredRoundedRect(mesh, run.left, run.top, run.right, run.bottom,
                             run.topLeftRadius, run.topRightRadius,
                             run.bottomRightRadius, run.bottomLeftRadius,
                             m_color, feather);
    }
    return updateMeshNode(oldNode, mesh);
}

namespace {

struct RoundedImageVertex
{
    float x, y;
    float u, v;
    float lx, ly;
};

const QSGGeometry::Attribute kRoundedImageAttributes[] = {
    QSGGeometry::Attribute::create(0, 2, QSGGeometry::FloatType, true),
    QSGGeometry::Attribute::createWithAttributeType(
        1, 2, QSGGeometry::FloatType, QSGGeometry::TexCoordAttribute),
    QSGGeometry::Attribute::createWithAttributeType(
        2, 2, QSGGeometry::FloatType, QSGGeometry::UnknownAttribute),
};

const QSGGeometry::AttributeSet kRoundedImageAttributeSet = {
    3, sizeof(RoundedImageVertex), kRoundedImageAttributes
};

class RoundedImageMaterial final : public QSGMaterial
{
public:
    RoundedImageMaterial() { setFlag(QSGMaterial::Blending, true); }

    QSGMaterialType *type() const override
    {
        static QSGMaterialType materialType;
        return &materialType;
    }

    QSGMaterialShader *createShader(QSGRendererInterface::RenderMode) const override;

    int compare(const QSGMaterial *other) const override
    {
        if (other == this)
            return 0;
        const auto *rhs = static_cast<const RoundedImageMaterial *>(other);
        const qint64 lk = m_texture ? m_texture->comparisonKey() : 0;
        const qint64 rk = rhs->m_texture ? rhs->m_texture->comparisonKey() : 0;
        if (lk != rk)
            return lk < rk ? -1 : 1;
        if (m_width != rhs->m_width)
            return m_width < rhs->m_width ? -1 : 1;
        if (m_height != rhs->m_height)
            return m_height < rhs->m_height ? -1 : 1;
        if (m_radius != rhs->m_radius)
            return m_radius < rhs->m_radius ? -1 : 1;
        if (m_dpr != rhs->m_dpr)
            return m_dpr < rhs->m_dpr ? -1 : 1;
        return 0;
    }

    QSGTexture *texture() const { return m_texture; }
    void setTexture(QSGTexture *texture) { m_texture = texture; }

    float width() const { return m_width; }
    float height() const { return m_height; }
    float radius() const { return m_radius; }
    float dpr() const { return m_dpr; }

    bool setParams(float width, float height, float radius, float dpr)
    {
        if (m_width == width && m_height == height && m_radius == radius && m_dpr == dpr)
            return false;
        m_width = width;
        m_height = height;
        m_radius = radius;
        m_dpr = dpr;
        return true;
    }

private:
    QSGTexture *m_texture = nullptr;
    float m_width = 0.0f;
    float m_height = 0.0f;
    float m_radius = 0.0f;
    float m_dpr = 1.0f;
};

class RoundedImageShader final : public QSGMaterialShader
{
public:
    RoundedImageShader()
    {
        initM3ShaderResources();
        setFlag(UpdatesGraphicsPipelineState);
        setShaderFileName(VertexStage, QStringLiteral(":/dae-m3/rounded_image.vert.qsb"));
        setShaderFileName(FragmentStage, QStringLiteral(":/dae-m3/rounded_image.frag.qsb"));
    }

    bool updateUniformData(RenderState &state, QSGMaterial *newMaterial,
                           QSGMaterial *oldMaterial) override
    {
        QByteArray *data = state.uniformData();
        if (data->size() < 84)
            return false;
        bool changed = false;
        auto *mat = static_cast<RoundedImageMaterial *>(newMaterial);
        auto *oldMat = static_cast<RoundedImageMaterial *>(oldMaterial);
        if (!oldMat || state.isMatrixDirty()) {
            const QMatrix4x4 matrix = state.combinedMatrix();
            std::memcpy(data->data(), matrix.constData(), 64);
            changed = true;
        }
        if (!oldMat || state.isOpacityDirty()) {
            const float opacity = state.opacity();
            std::memcpy(data->data() + 64, &opacity, sizeof(float));
            changed = true;
        }
        const bool matChanged = !oldMat
            || oldMat->width() != mat->width()
            || oldMat->height() != mat->height()
            || oldMat->radius() != mat->radius()
            || oldMat->dpr() != mat->dpr();
        if (matChanged) {
            const float params[4] = { mat->width(), mat->height(), mat->radius(), mat->dpr() };
            std::memcpy(data->data() + 68, params, sizeof(params));
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState &state, int binding, QSGTexture **texture,
                            QSGMaterial *newMaterial, QSGMaterial *) override
    {
        if (binding != 1)
            return;
        auto *mat = static_cast<RoundedImageMaterial *>(newMaterial);
        *texture = mat->texture();
        if (*texture)
            (*texture)->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
    }

    bool updateGraphicsPipelineState(RenderState &, GraphicsPipelineState *ps,
                                     QSGMaterial *, QSGMaterial *) override
    {
        ps->blendEnable = true;
        ps->srcColor = GraphicsPipelineState::One;
        ps->dstColor = GraphicsPipelineState::OneMinusSrcAlpha;
        ps->srcAlpha = GraphicsPipelineState::One;
        ps->dstAlpha = GraphicsPipelineState::OneMinusSrcAlpha;
        ps->opColor = GraphicsPipelineState::BlendOp::Add;
        ps->opAlpha = GraphicsPipelineState::BlendOp::Add;
        ps->separateBlendFactors = false;
        ps->cullMode = GraphicsPipelineState::CullNone;
        return true;
    }
};

QSGMaterialShader *RoundedImageMaterial::createShader(QSGRendererInterface::RenderMode) const
{
    return new RoundedImageShader;
}

class RoundedImageNode final : public QSGGeometryNode
{
public:
    std::unique_ptr<QSGTexture> texture;
    quint64 generation = 0;
    QQuickWindow *ownerWindow = nullptr;
    QSizeF itemSize;
    QRectF subRect;
};

class RoundedImageSoftwareNode final : public QSGSimpleTextureNode
{
public:
    RoundedImageSoftwareNode() { setOwnsTexture(true); }

    quint64 generation = 0;
    QQuickWindow *ownerWindow = nullptr;
    QSizeF itemSize;
    qreal radius = 0.0;
    qreal dpr = 1.0;
};

QImage normalizePremultiplied(QImage image)
{
    if (!image.isNull()
        && image.hasAlphaChannel()
        && image.format() != QImage::Format_ARGB32_Premultiplied
        && image.format() != QImage::Format_RGBA8888_Premultiplied) {
        return image.convertToFormat(QImage::Format_ARGB32_Premultiplied);
    }
    return image;
}

QRectF cropUnitRect(const QSize &imageSize, const QSizeF &itemSize)
{
    if (imageSize.width() <= 0 || imageSize.height() <= 0
        || itemSize.width() <= 0.0 || itemSize.height() <= 0.0) {
        return QRectF(0.0, 0.0, 1.0, 1.0);
    }
    const qreal imgAspect = qreal(imageSize.width()) / qreal(imageSize.height());
    const qreal itemAspect = itemSize.width() / itemSize.height();
    if (imgAspect > itemAspect) {
        const qreal uSpan = itemAspect / imgAspect;
        return QRectF((1.0 - uSpan) * 0.5, 0.0, uSpan, 1.0);
    }
    const qreal vSpan = imgAspect / itemAspect;
    return QRectF(0.0, (1.0 - vSpan) * 0.5, 1.0, vSpan);
}

} // namespace

RoundedImageItem::RoundedImageItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
}

RoundedImageItem::~RoundedImageItem()
{
    cancelPending();
}

void RoundedImageItem::setSource(const QString &source)
{
    if (m_source == source)
        return;
    m_source = source;
    emit sourceChanged();
    if (isComponentComplete())
        reload();
}

void RoundedImageItem::setSourceEdge(int edge)
{
    if (m_sourceEdge == edge)
        return;
    m_sourceEdge = edge;
    emit sourceEdgeChanged();
    if (isComponentComplete())
        reload();
}

void RoundedImageItem::setRadius(qreal radius)
{
    const qreal clamped = qMax(qreal(0.0), radius);
    if (qFuzzyCompare(m_radius + 1.0, clamped + 1.0))
        return;
    m_radius = clamped;
    emit radiusChanged();
    update();
}

void RoundedImageItem::setPixelRatio(qreal ratio)
{
    const qreal clamped = qMax(qreal(1.0), ratio);
    if (qFuzzyCompare(m_pixelRatio + 1.0, clamped + 1.0))
        return;
    m_pixelRatio = clamped;
    emit pixelRatioChanged();
    update();
}

void RoundedImageItem::setReady(bool ready)
{
    if (m_ready == ready)
        return;
    m_ready = ready;
    emit readyChanged();
}

void RoundedImageItem::cancelPending()
{
    if (m_response) {
        m_response->cancel();
        // `m_response` deletes itself via `deleteLater()` connected to
        // `QQuickImageResponse::finished` so background threads never hit a
        // destroyed response.
        m_response = nullptr;
    }
}

void RoundedImageItem::reload()
{
    cancelPending();
    m_needsReload = false;
    m_image = QImage();
    ++m_imageGeneration;
    setReady(false);
    update();

    if (m_source.isEmpty())
        return;
    if (!m_source.startsWith(QLatin1String("image://")))
        return;
    const int slash = m_source.indexOf(QLatin1Char('/'), 8);
    if (slash <= 8)
        return;

    QQmlEngine *engine = qmlEngine(this);
    if (!engine) {
        m_needsReload = true;
        return;
    }

    const QString providerId = m_source.mid(8, slash - 8);
    const QString imageId = m_source.mid(slash + 1);
    QQmlImageProviderBase *baseProvider = engine->imageProvider(providerId);
    if (!baseProvider)
        return;

    const QSize requestedSize = m_sourceEdge > 0
        ? QSize(m_sourceEdge, m_sourceEdge)
        : QSize();

    if (baseProvider->imageType() == QQmlImageProviderBase::ImageResponse) {
        auto *asyncProvider = static_cast<QQuickAsyncImageProvider *>(baseProvider);
        QQuickImageResponse *response = asyncProvider->requestImageResponse(imageId, requestedSize);
        if (!response)
            return;
        QObject::connect(response, &QQuickImageResponse::finished, response, &QObject::deleteLater);
        QObject::connect(response, &QQuickImageResponse::finished, this, [this, response]() {
            onResponseFinished(response);
        });
        m_response = response;
        return;
    }

    if (baseProvider->imageType() == QQmlImageProviderBase::Image) {
        auto *syncProvider = static_cast<QQuickImageProvider *>(baseProvider);
        QSize actualSize;
        QImage image = normalizePremultiplied(
            syncProvider->requestImage(imageId, &actualSize, requestedSize));
        if (!image.isNull()) {
            m_image = std::move(image);
            ++m_imageGeneration;
            setReady(true);
            update();
        }
    }
}

void RoundedImageItem::onResponseFinished(QQuickImageResponse *response)
{
    if (response != m_response)
        return;
    m_response = nullptr;
    if (!response->errorString().isEmpty())
        return;
    std::unique_ptr<QQuickTextureFactory> factory(response->textureFactory());
    if (!factory)
        return;
    QImage image = normalizePremultiplied(factory->image());
    if (image.isNull())
        return;
    m_image = std::move(image);
    ++m_imageGeneration;
    setReady(true);
    update();
}

void RoundedImageItem::componentComplete()
{
    QQuickItem::componentComplete();
    reload();
}

void RoundedImageItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickItem::itemChange(change, data);
    if (change == ItemSceneChange) {
        if (data.window && m_needsReload && isComponentComplete())
            reload();
        update();
    } else if (change == ItemDevicePixelRatioHasChanged) {
        update();
    }
}

QSGNode *RoundedImageItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    QQuickWindow *win = window();
    if (m_image.isNull() || width() <= 0.0 || height() <= 0.0 || !win) {
        delete oldNode;
        return nullptr;
    }

    const qreal effectiveDpr = qMax(qreal(1.0), m_pixelRatio);
    const QSizeF itemSize(width(), height());
    const QSGRendererInterface *ri = win->rendererInterface();
    const bool useRhi = ri && QSGRendererInterface::isApiRhiBased(ri->graphicsApi());

    if (!useRhi) {
        auto *node = dynamic_cast<RoundedImageSoftwareNode *>(oldNode);
        if (!node) {
            delete oldNode;
            node = new RoundedImageSoftwareNode;
            node->setFiltering(QSGTexture::Linear);
        }
        const bool dirty = node->generation != m_imageGeneration
            || node->ownerWindow != win
            || node->itemSize != itemSize
            || !qFuzzyCompare(node->radius + 1.0, m_radius + 1.0)
            || !qFuzzyCompare(node->dpr + 1.0, effectiveDpr + 1.0);
        if (dirty) {
            const int pxW = qMax(1, int(std::ceil(itemSize.width() * effectiveDpr)));
            const int pxH = qMax(1, int(std::ceil(itemSize.height() * effectiveDpr)));
            QImage canvas(pxW, pxH, QImage::Format_ARGB32_Premultiplied);
            canvas.fill(Qt::transparent);
            QPainter painter(&canvas);
            painter.setRenderHint(QPainter::Antialiasing, true);
            painter.setRenderHint(QPainter::SmoothPixmapTransform, true);
            const qreal r = qBound(qreal(0.0), m_radius,
                                   qMin(itemSize.width(), itemSize.height()) * 0.5);
            if (r > 0.0) {
                QPainterPath clipPath;
                clipPath.addRoundedRect(QRectF(0.0, 0.0, pxW, pxH),
                                        r * effectiveDpr, r * effectiveDpr);
                painter.setClipPath(clipPath);
            }
            const QRectF unit = cropUnitRect(m_image.size(), itemSize);
            const QRectF srcRect(unit.x() * m_image.width(),
                                 unit.y() * m_image.height(),
                                 unit.width() * m_image.width(),
                                 unit.height() * m_image.height());
            painter.drawImage(QRectF(0.0, 0.0, pxW, pxH), m_image, srcRect);
            painter.end();

            QSGTexture *tex = win->createTextureFromImage(
                canvas, QQuickWindow::TextureHasAlphaChannel);
            if (!tex) {
                delete node;
                return nullptr;
            }
            node->setTexture(tex);
            node->setRect(QRectF(0.0, 0.0, itemSize.width(), itemSize.height()));
            node->generation = m_imageGeneration;
            node->ownerWindow = win;
            node->itemSize = itemSize;
            node->radius = m_radius;
            node->dpr = effectiveDpr;
        }
        return node;
    }

    auto *node = dynamic_cast<RoundedImageNode *>(oldNode);
    if (!node) {
        delete oldNode;
        auto *geometry = new QSGGeometry(kRoundedImageAttributeSet, 6, 0);
        geometry->setDrawingMode(QSGGeometry::DrawTriangles);
        auto *material = new RoundedImageMaterial;
        node = new RoundedImageNode;
        node->setGeometry(geometry);
        node->setMaterial(material);
        node->setFlag(QSGNode::OwnsGeometry, true);
        node->setFlag(QSGNode::OwnsMaterial, true);
    }

    auto *material = static_cast<RoundedImageMaterial *>(node->material());
    bool materialDirty = false;

    if (node->generation != m_imageGeneration || node->ownerWindow != win || !node->texture) {
        material->setTexture(nullptr);
        QSGTexture *tex = win->createTextureFromImage(
            m_image, QQuickWindow::TextureHasAlphaChannel);
        if (!tex) {
            node->texture.reset();
            delete node;
            return nullptr;
        }
        tex->setFiltering(QSGTexture::Linear);
        tex->setHorizontalWrapMode(QSGTexture::ClampToEdge);
        tex->setVerticalWrapMode(QSGTexture::ClampToEdge);
        node->texture.reset(tex);
        material->setTexture(tex);
        node->generation = m_imageGeneration;
        node->ownerWindow = win;
        node->subRect = QRectF();
        materialDirty = true;
    }

    const QRectF sub = node->texture->normalizedTextureSubRect();
    if (node->itemSize != itemSize || node->subRect != sub || materialDirty) {
        const QRectF unit = cropUnitRect(m_image.size(), itemSize);
        const float u0 = float(sub.x() + unit.x() * sub.width());
        const float v0 = float(sub.y() + unit.y() * sub.height());
        const float u1 = float(sub.x() + (unit.x() + unit.width()) * sub.width());
        const float v1 = float(sub.y() + (unit.y() + unit.height()) * sub.height());
        const float w = float(itemSize.width());
        const float h = float(itemSize.height());

        auto *verts = static_cast<RoundedImageVertex *>(node->geometry()->vertexData());
        verts[0] = RoundedImageVertex{ 0.0f, 0.0f, u0, v0, 0.0f, 0.0f };
        verts[1] = RoundedImageVertex{ w,    0.0f, u1, v0, w,    0.0f };
        verts[2] = RoundedImageVertex{ w,    h,    u1, v1, w,    h    };
        verts[3] = RoundedImageVertex{ 0.0f, 0.0f, u0, v0, 0.0f, 0.0f };
        verts[4] = RoundedImageVertex{ w,    h,    u1, v1, w,    h    };
        verts[5] = RoundedImageVertex{ 0.0f, h,    u0, v1, 0.0f, h    };
        node->geometry()->markVertexDataDirty();
        node->markDirty(QSGNode::DirtyGeometry);
        node->itemSize = itemSize;
        node->subRect = sub;
    }

    if (material->setParams(float(itemSize.width()), float(itemSize.height()),
                            float(m_radius), float(effectiveDpr))) {
        materialDirty = true;
    }
    if (materialDirty)
        node->markDirty(QSGNode::DirtyMaterial);
    return node;
}

namespace {

std::atomic<quint64> g_appFontEpoch{ 0 };

QLocale resolveLocale(const QString &tag)
{
    if (tag.isEmpty() || tag == QLatin1String("system"))
        return QLocale();
    if (tag == QLatin1String("zh-CN"))
        return QLocale(QStringLiteral("zh_CN"));
    if (tag == QLatin1String("zh-TW"))
        return QLocale(QStringLiteral("zh_TW"));
    if (tag == QLatin1String("en"))
        return QLocale(QStringLiteral("en_US"));
    if (tag == QLatin1String("ja"))
        return QLocale(QStringLiteral("ja_JP"));
    if (tag == QLatin1String("ko"))
        return QLocale(QStringLiteral("ko_KR"));
    if (tag == QLatin1String("fr"))
        return QLocale(QStringLiteral("fr_FR"));
    if (tag == QLatin1String("de"))
        return QLocale(QStringLiteral("de_DE"));
    if (tag == QLatin1String("es"))
        return QLocale(QStringLiteral("es_ES"));
    if (tag == QLatin1String("ru"))
        return QLocale(QStringLiteral("ru_RU"));
    QString normalized = tag;
    normalized.replace(QLatin1Char('-'), QLatin1Char('_'));
    return QLocale(normalized);
}

QFontMetricsF buildFontMetrics(const QString &trimmedFamily, int pixelSize, int resolvedWeight)
{
    QFont font = QGuiApplication::font();
    if (!trimmedFamily.isEmpty()) {
        QStringList families = font.families();
        if (families.isEmpty() || families.first() != trimmedFamily) {
            families.removeAll(trimmedFamily);
            families.prepend(trimmedFamily);
            font.setFamilies(families);
        }
    }
    font.setPixelSize(pixelSize);
    font.setWeight(static_cast<QFont::Weight>(resolvedWeight));
    return QFontMetricsF(font);
}

QString formatHourMinute(const QTime &time)
{
    const int h = time.hour();
    const int m = time.minute();
    QChar buf[5] = {
        QLatin1Char('0' + (h / 10)),
        QLatin1Char('0' + (h % 10)),
        QLatin1Char(':'),
        QLatin1Char('0' + (m / 10)),
        QLatin1Char('0' + (m % 10)),
    };
    return QString(buf, 5);
}

} // namespace

void dae_qt_notify_app_font_changed()
{
    g_appFontEpoch.fetch_add(1, std::memory_order_release);
}

TextHelper::TextHelper(QObject *parent)
    : QObject(parent)
    , m_fontEpoch(g_appFontEpoch.load(std::memory_order_acquire))
{
    if (QCoreApplication *app = QCoreApplication::instance())
        app->installEventFilter(this);
}

bool TextHelper::eventFilter(QObject *watched, QEvent *event)
{
    if (event && event->type() == QEvent::ApplicationFontChange)
        m_metricsCache.clear();
    return QObject::eventFilter(watched, event);
}

double TextHelper::measureAdvance(const QString &text, int pixelSize,
                                  int weight, const QString &family)
{
    if (text.isEmpty() || pixelSize <= 0)
        return 0.0;
    if (!qobject_cast<QGuiApplication *>(QCoreApplication::instance()))
        return 0.0;

    const int resolvedWeight = weight > 0 ? weight : static_cast<int>(QFont::Normal);
    const QString trimmedFamily = family.trimmed();

    if (QThread::currentThread() != thread())
        return buildFontMetrics(trimmedFamily, pixelSize, resolvedWeight).horizontalAdvance(text);

    const quint64 epoch = g_appFontEpoch.load(std::memory_order_acquire);
    if (m_fontEpoch != epoch) {
        m_metricsCache.clear();
        m_fontEpoch = epoch;
    }

    for (const MetricsEntry &entry : m_metricsCache) {
        if (entry.pixelSize == pixelSize
            && entry.weight == resolvedWeight
            && entry.family == trimmedFamily) {
            return entry.metrics.horizontalAdvance(text);
        }
    }

    if (m_metricsCache.size() >= 16)
        m_metricsCache.removeFirst();
    m_metricsCache.append(MetricsEntry{
        trimmedFamily,
        pixelSize,
        resolvedWeight,
        buildFontMetrics(trimmedFamily, pixelSize, resolvedWeight),
    });
    return m_metricsCache.constLast().metrics.horizontalAdvance(text);
}

bool TextHelper::textExceedsBudget(const QString &text, int pixelSize,
                                   int weight, const QString &family,
                                   double budget)
{
    if (text.isEmpty())
        return false;
    if (budget <= 0.0)
        return true;
    if (pixelSize <= 0)
        return false;

    const QChar *chars = text.constData();
    const qsizetype len = text.size();
    bool allAscii = true;
    for (qsizetype i = 0; i < len; ++i) {
        const ushort u = chars[i].unicode();
        if (u < 0x20 || u >= 0x7f) {
            allAscii = false;
            break;
        }
    }
    const double factor = allAscii ? 1.0 : 2.0;
    if (double(len) * double(pixelSize) * factor <= budget)
        return false;
    return measureAdvance(text, pixelSize, weight, family) > budget;
}

void TextHelper::ensureLocale(const QString &localeTag)
{
    if (m_localeInitialized && m_localeTag == localeTag)
        return;
    m_localeTag = localeTag;
    m_localeInitialized = true;
    m_locale = resolveLocale(localeTag);
    // 2024-01-01 is a Monday (`dayOfWeek() == 1`).
    for (int i = 0; i < 7; ++i)
        m_weekdays[i] = m_locale.toString(QDate(2024, 1, 1 + i), QStringLiteral("ddd"));
    m_dateLabels.clear();
}

QString TextHelper::formatRelativeTime(double epochMillis, bool absolute,
                                       const QString &localeTag,
                                       const QString &yesterdayTemplate)
{
    if (!std::isfinite(epochMillis) || epochMillis <= 0.0 || epochMillis > 8.64e15)
        return QStringLiteral("—");
    if (absolute)
        return formatFullTimestamp(epochMillis);

    const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
    if (!m_hasDayBounds || nowMs < m_dayStartMs || nowMs >= m_nextDayStartMs) {
        const QDate today = QDateTime::fromMSecsSinceEpoch(nowMs).date();
        m_todayDate = today;
        m_dayStartMs = today.startOfDay().toMSecsSinceEpoch();
        m_nextDayStartMs = today.addDays(1).startOfDay().toMSecsSinceEpoch();
        m_hasDayBounds = true;
    }

    const QDateTime then = QDateTime::fromMSecsSinceEpoch(qint64(std::llround(epochMillis)));
    const QDate thenDate = then.date();
    const qint64 days = thenDate.daysTo(m_todayDate);
    if (days >= 0 && days < 7) {
        const QString time = formatHourMinute(then.time());
        if (days == 0)
            return time;
        if (days == 1) {
            return yesterdayTemplate.contains(QLatin1String("%1"))
                ? yesterdayTemplate.arg(time)
                : (yesterdayTemplate + QLatin1Char(' ') + time);
        }
        ensureLocale(localeTag);
        const int weekdayIdx = qBound(0, thenDate.dayOfWeek() - 1, 6);
        return m_weekdays[weekdayIdx] + QLatin1Char(' ') + time;
    }

    ensureLocale(localeTag);
    const int dayKey = thenDate.year() * 512 + (thenDate.month() - 1) * 32 + thenDate.day();
    const auto it = m_dateLabels.constFind(dayKey);
    if (it != m_dateLabels.constEnd())
        return *it;
    if (m_dateLabels.size() >= 256)
        m_dateLabels.clear();
    const QString label = m_locale.toString(thenDate, QLocale::LongFormat);
    m_dateLabels.insert(dayKey, label);
    return label;
}

QString TextHelper::formatFullTimestamp(double epochMillis) const
{
    if (!std::isfinite(epochMillis) || epochMillis <= 0.0 || epochMillis > 8.64e15)
        return QStringLiteral("—");
    return QDateTime::fromMSecsSinceEpoch(qint64(std::llround(epochMillis)))
        .toString(QStringLiteral("yyyy-MM-dd HH:mm"));
}

bool TextHelper::isRemoteUri(const QString &path) const
{
    return path.startsWith(QLatin1String("cloud://"), Qt::CaseInsensitive)
        || path.startsWith(QLatin1String("webdav://"), Qt::CaseInsensitive)
        || path.startsWith(QLatin1String("webdavs://"), Qt::CaseInsensitive)
        || path.startsWith(QLatin1String("sftp://"), Qt::CaseInsensitive)
        || path.startsWith(QLatin1String("ftp://"), Qt::CaseInsensitive)
        || path.startsWith(QLatin1String("smb://"), Qt::CaseInsensitive);
}

QVariantMap TextHelper::parseJsonObject(const QString &json) const
{
    if (json.isEmpty())
        return {};
    const QJsonDocument doc = QJsonDocument::fromJson(json.toUtf8());
    return doc.isObject() ? doc.object().toVariantMap() : QVariantMap();
}

} // namespace dae_qt
