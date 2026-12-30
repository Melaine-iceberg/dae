// The two M3 Expressive indicators the shell cannot draw with plain QML:
// the wavy linear progress indicator and the seven-shape morphing loading
// indicator (m3.material.io/components/progress-indicators, /loading-indicator).
//
// Both are QQuickItems that build a QSGGeometryNode with per-vertex colour in
// `updatePaintNode`, so they render through the scene graph's RHI backend
// (Direct3D 11 on Windows) as one draw call each. No custom shader and no
// `.qsb` is involved: `QSGVertexColorMaterial` is a built-in material, which
// keeps a tessellated silhouette like these cheaper than a fragment shader
// would be. (The tree does ship one `.qsb` — `qml/shaders/shimmer.frag`, the
// skeleton placeholder — for the cases a per-pixel effect is the point.) Edges
// are feathered with a one-pixel alpha ring rather than relying on MSAA, so the
// wave and the blob stay smooth at every device pixel ratio.

#pragma once

#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <QColor>
#include <QDate>
#include <QElapsedTimer>
#include <QFontMetricsF>
#include <QHash>
#include <QImage>
#include <QLocale>
#include <QPointer>
#include <QQuickItem>
#include <QVariantAnimation>
#include <QVariantMap>
#include <QVector>

#include <QtQml/qqml.h>

#include "preview_host.h"

class QEvent;
class QQuickImageResponse;

namespace dae_qt {

/// The wavy linear progress indicator. Determinate: a sine-wave active track
/// (3 dp amplitude, 40 dp wavelength, 4 dp stroke) grows left to right, a 4 dp
/// gap, then the flat remaining track and a 4 dp stop dot. Indeterminate: a
/// fixed wave segment travels the track while the flat track stays behind it.
/// `wavy: false` or `reduceMotion: true` falls back to the flat M3 indicator.
/// `animateWave: true` scrolls the determinate sine wave while active.
class M3ProgressItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(qreal value READ value WRITE setValue NOTIFY valueChanged FINAL)
    Q_PROPERTY(bool indeterminate READ indeterminate WRITE setIndeterminate NOTIFY indeterminateChanged FINAL)
    Q_PROPERTY(bool wavy READ wavy WRITE setWavy NOTIFY wavyChanged FINAL)
    Q_PROPERTY(bool animateWave READ animateWave WRITE setAnimateWave NOTIFY animateWaveChanged FINAL)
    Q_PROPERTY(bool reduceMotion READ reduceMotion WRITE setReduceMotion NOTIFY reduceMotionChanged FINAL)
    Q_PROPERTY(qreal thickness READ thickness WRITE setThickness NOTIFY thicknessChanged FINAL)
    Q_PROPERTY(QColor activeColor READ activeColor WRITE setActiveColor NOTIFY activeColorChanged FINAL)
    Q_PROPERTY(QColor trackColor READ trackColor WRITE setTrackColor NOTIFY trackColorChanged FINAL)

public:
    explicit M3ProgressItem(QQuickItem *parent = nullptr);

    qreal value() const { return m_value; }
    void setValue(qreal value);
    bool indeterminate() const { return m_indeterminate; }
    void setIndeterminate(bool on);
    bool wavy() const { return m_wavy; }
    void setWavy(bool on);
    bool animateWave() const { return m_animateWave; }
    void setAnimateWave(bool on);
    bool reduceMotion() const { return m_reduceMotion; }
    void setReduceMotion(bool on);
    qreal thickness() const { return m_thickness; }
    void setThickness(qreal thickness);
    QColor activeColor() const { return m_activeColor; }
    void setActiveColor(const QColor &color);
    QColor trackColor() const { return m_trackColor; }
    void setTrackColor(const QColor &color);

signals:
    void valueChanged();
    void indeterminateChanged();
    void wavyChanged();
    void animateWaveChanged();
    void reduceMotionChanged();
    void thicknessChanged();
    void activeColorChanged();
    void trackColorChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;
    void componentComplete() override;

private:
    void syncAnimation();

    qreal m_value = 0.0;
    bool m_indeterminate = false;
    bool m_wavy = true;
    bool m_animateWave = false;
    bool m_reduceMotion = false;
    qreal m_thickness = 4.0;
    QColor m_activeColor = QColor("#6750a4");
    QColor m_trackColor = QColor("#e8def8");
    /// Loop clock in [0, 1); drives the travelling segment and the wave scroll.
    qreal m_clock = 0.0;
    QVariantAnimation m_anim;
};

/// The loading indicator: a single blob that morphs through seven Material
/// shapes on a loop while it rotates, speeding up mid-morph and overshooting
/// each silhouette with a spatial spring. Not a spinner. `reduceMotion` holds
/// one static shape; `containerColor` with alpha draws the contained variant.
class M3LoaderItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged FINAL)
    Q_PROPERTY(QColor containerColor READ containerColor WRITE setContainerColor NOTIFY containerColorChanged FINAL)
    Q_PROPERTY(bool running READ running WRITE setRunning NOTIFY runningChanged FINAL)
    Q_PROPERTY(bool reduceMotion READ reduceMotion WRITE setReduceMotion NOTIFY reduceMotionChanged FINAL)

public:
    explicit M3LoaderItem(QQuickItem *parent = nullptr);

    QColor color() const { return m_color; }
    void setColor(const QColor &color);
    QColor containerColor() const { return m_containerColor; }
    void setContainerColor(const QColor &color);
    bool running() const { return m_running; }
    void setRunning(bool on);
    bool reduceMotion() const { return m_reduceMotion; }
    void setReduceMotion(bool on);

signals:
    void colorChanged();
    void containerColorChanged();
    void runningChanged();
    void reduceMotionChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;
    void componentComplete() override;

private:
    void syncAnimation();

    QColor m_color = QColor("#6750a4");
    QColor m_containerColor = QColor(0, 0, 0, 0);
    bool m_running = true;
    bool m_reduceMotion = false;
    qreal m_clock = 0.0;
    QVariantAnimation m_anim;
};

/// Called from `dae_qt::init` before the QML engine loads, beside the terminal
/// item registration. The module is separate from `dae` for the same reason:
/// these are plain C++ QQuickItems, not cxx-qt objects.
///
/// ChromeTabShape: draws Chrome Desktop's connected active-tab silhouette
/// (rounded top corners + concave outward bottom fillets) on the RHI in a
/// single draw call with 1px feathered anti-aliasing.
class ChromeTabShape : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged FINAL)
    Q_PROPERTY(QColor borderColor READ borderColor WRITE setBorderColor NOTIFY borderColorChanged FINAL)
    Q_PROPERTY(qreal borderWidth READ borderWidth WRITE setBorderWidth NOTIFY borderWidthChanged FINAL)
    Q_PROPERTY(qreal topRadius READ topRadius WRITE setTopRadius NOTIFY topRadiusChanged FINAL)
    Q_PROPERTY(qreal bottomRadius READ bottomRadius WRITE setBottomRadius NOTIFY bottomRadiusChanged FINAL)
    Q_PROPERTY(bool connected READ connected WRITE setConnected NOTIFY connectedChanged FINAL)

public:
    explicit ChromeTabShape(QQuickItem *parent = nullptr);

    QColor color() const { return m_color; }
    void setColor(const QColor &color);
    QColor borderColor() const { return m_borderColor; }
    void setBorderColor(const QColor &color);
    qreal borderWidth() const { return m_borderWidth; }
    void setBorderWidth(qreal width);
    qreal topRadius() const { return m_topRadius; }
    void setTopRadius(qreal radius);
    qreal bottomRadius() const { return m_bottomRadius; }
    void setBottomRadius(qreal radius);
    bool connected() const { return m_connected; }
    void setConnected(bool on);

signals:
    void colorChanged();
    void borderColorChanged();
    void borderWidthChanged();
    void topRadiusChanged();
    void bottomRadiusChanged();
    void connectedChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;

private:
    QColor m_color = QColor("#ffffff");
    QColor m_borderColor = QColor(0, 0, 0, 0);
    qreal m_borderWidth = 0.0;
    qreal m_topRadius = 10.0;
    qreal m_bottomRadius = 10.0;
    bool m_connected = true;
};

/// Pointer-originated Material 3 / Chrome ink ripple rendered on the RHI.
/// The expanding radial wave is analytically clamped to the item's rounded
/// rectangle so it never bleeds past pill or card corners and costs zero draw
/// calls at rest.
class InkRippleItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged FINAL)
    Q_PROPERTY(qreal radius READ radius WRITE setRadius NOTIFY radiusChanged FINAL)
    Q_PROPERTY(bool reduceMotion READ reduceMotion WRITE setReduceMotion NOTIFY reduceMotionChanged FINAL)

public:
    explicit InkRippleItem(QQuickItem *parent = nullptr);

    QColor color() const { return m_color; }
    void setColor(const QColor &color);
    qreal radius() const { return m_radius; }
    void setRadius(qreal radius);
    bool reduceMotion() const { return m_reduceMotion; }
    void setReduceMotion(bool on);

    Q_INVOKABLE void burst(qreal x, qreal y);
    Q_INVOKABLE void release();
    Q_INVOKABLE void pulse();

signals:
    void colorChanged();
    void radiusChanged();
    void reduceMotionChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;

private:
    void stopAnimations();

    QColor m_color = QColor(0, 0, 0, 32);
    qreal m_radius = 6.0;
    bool m_reduceMotion = false;
    qreal m_originX = -1.0;
    qreal m_originY = -1.0;
    qreal m_progress = 0.0;
    qreal m_fade = 0.0;
    bool m_pressed = false;
    bool m_active = false;
    QVariantAnimation m_expandAnim;
    QVariantAnimation m_fadeAnim;
};

/// Chrome-style circular arc spinner rendered on the RHI with feathered stroke
/// and smooth variable-sweep animation.
class ChromeSpinnerItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged FINAL)
    Q_PROPERTY(qreal strokeWidth READ strokeWidth WRITE setStrokeWidth NOTIFY strokeWidthChanged FINAL)
    Q_PROPERTY(bool running READ running WRITE setRunning NOTIFY runningChanged FINAL)
    Q_PROPERTY(bool reduceMotion READ reduceMotion WRITE setReduceMotion NOTIFY reduceMotionChanged FINAL)

public:
    explicit ChromeSpinnerItem(QQuickItem *parent = nullptr);

    QColor color() const { return m_color; }
    void setColor(const QColor &color);
    qreal strokeWidth() const { return m_strokeWidth; }
    void setStrokeWidth(qreal width);
    bool running() const { return m_running; }
    void setRunning(bool on);
    bool reduceMotion() const { return m_reduceMotion; }
    void setReduceMotion(bool on);

signals:
    void colorChanged();
    void strokeWidthChanged();
    void runningChanged();
    void reduceMotionChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;
    void componentComplete() override;

private:
    void syncAnimation();

    QColor m_color = QColor("#007a7b");
    qreal m_strokeWidth = 1.8;
    bool m_running = true;
    bool m_reduceMotion = false;
    qreal m_clock = 0.0;
    QVariantAnimation m_anim;
};

/// One scene-graph node painting the visible selected-row plates of a
/// `ListView`. It is the optional P6 GPU path: instead of each recycled
/// delegate holding a QML `Rectangle` for its selection background, this item
/// is parented to `list.contentItem`, reads the visible delegates' selection
/// flags on the GUI thread in `refresh()`, merges contiguous selected rows
/// into rounded runs and uploads one vertex-colour mesh per frame. Text,
/// icons, hover, drag and rename stay in the QML delegates, so accessibility
/// and hit testing do not move.
class RowSelectionLayerItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QColor color READ color WRITE setColor NOTIFY colorChanged FINAL)
    Q_PROPERTY(qreal radius READ radius WRITE setRadius NOTIFY radiusChanged FINAL)
    Q_PROPERTY(qreal horizontalInset READ horizontalInset WRITE setHorizontalInset NOTIFY horizontalInsetChanged FINAL)
    Q_PROPERTY(qreal verticalInset READ verticalInset WRITE setVerticalInset NOTIFY verticalInsetChanged FINAL)
    Q_PROPERTY(qreal bleed READ bleed WRITE setBleed NOTIFY bleedChanged FINAL)
    Q_PROPERTY(qreal pixelRatio READ pixelRatio WRITE setPixelRatio NOTIFY pixelRatioChanged FINAL)

public:
    explicit RowSelectionLayerItem(QQuickItem *parent = nullptr);

    QColor color() const { return m_color; }
    void setColor(const QColor &color);
    qreal radius() const { return m_radius; }
    void setRadius(qreal radius);
    qreal horizontalInset() const { return m_horizontalInset; }
    void setHorizontalInset(qreal inset);
    qreal verticalInset() const { return m_verticalInset; }
    void setVerticalInset(qreal inset);
    qreal bleed() const { return m_bleed; }
    void setBleed(qreal bleed);
    qreal pixelRatio() const { return m_pixelRatio; }
    void setPixelRatio(qreal ratio);

    /// Rebuild the visible selected-row runs from the parent content item's
    /// delegate children. Called by QML when the model, selection, viewport
    /// geometry or scroll offset changes.
    Q_INVOKABLE void refresh();

signals:
    void colorChanged();
    void radiusChanged();
    void horizontalInsetChanged();
    void verticalInsetChanged();
    void bleedChanged();
    void pixelRatioChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void componentComplete() override;

private:
    struct Run
    {
        qreal left = 0;
        qreal top = 0;
        qreal right = 0;
        qreal bottom = 0;
        qreal topLeftRadius = 0;
        qreal topRightRadius = 0;
        qreal bottomRightRadius = 0;
        qreal bottomLeftRadius = 0;
        qreal bottomBase = 0;
        bool nextSelected = false;
    };

    QColor m_color = QColor("#294a5c");
    qreal m_radius = 8;
    qreal m_horizontalInset = 6;
    qreal m_verticalInset = 1;
    qreal m_bleed = 1;
    qreal m_pixelRatio = 1;
    QVector<Run> m_runs;
};

/// Batchable rounded-corner thumbnail item rendered directly with an SDF
/// fragment shader on RHI backends (zero offscreen FBOs, zero `MultiEffect`
/// passes), with a cached `QPainter` fallback on the software backend.
class RoundedImageItem : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QString source READ source WRITE setSource NOTIFY sourceChanged FINAL)
    Q_PROPERTY(int sourceEdge READ sourceEdge WRITE setSourceEdge NOTIFY sourceEdgeChanged FINAL)
    Q_PROPERTY(qreal radius READ radius WRITE setRadius NOTIFY radiusChanged FINAL)
    Q_PROPERTY(qreal pixelRatio READ pixelRatio WRITE setPixelRatio NOTIFY pixelRatioChanged FINAL)
    Q_PROPERTY(bool ready READ ready NOTIFY readyChanged FINAL)

public:
    explicit RoundedImageItem(QQuickItem *parent = nullptr);
    ~RoundedImageItem() override;

    QString source() const { return m_source; }
    void setSource(const QString &source);
    int sourceEdge() const { return m_sourceEdge; }
    void setSourceEdge(int edge);
    qreal radius() const { return m_radius; }
    void setRadius(qreal radius);
    qreal pixelRatio() const { return m_pixelRatio; }
    void setPixelRatio(qreal ratio);
    bool ready() const { return m_ready; }

signals:
    void sourceChanged();
    void sourceEdgeChanged();
    void radiusChanged();
    void pixelRatioChanged();
    void readyChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;
    void componentComplete() override;

private:
    void cancelPending();
    void reload();
    void setReady(bool ready);
    void onResponseFinished(QQuickImageResponse *response);

    QString m_source;
    int m_sourceEdge = 0;
    qreal m_radius = 0.0;
    qreal m_pixelRatio = 1.0;
    bool m_ready = false;
    bool m_needsReload = false;
    QImage m_image;
    quint64 m_imageGeneration = 0;
    QQuickImageResponse *m_response = nullptr;
};

/// Signals that the application font changed so `TextHelper` drops its cached
/// `QFontMetricsF` entries.
void dae_qt_notify_app_font_changed();

/// GUI-thread QML singleton providing cached font measurement, fast-path
/// truncation checks, day-bucketed relative timestamps, URI scheme checks, and
/// JSON object decoding without crossing the Rust/UTF-8 bridge.
class TextHelper final : public QObject
{
    Q_OBJECT

public:
    explicit TextHelper(QObject *parent = nullptr);

    Q_INVOKABLE double measureAdvance(const QString &text, int pixelSize,
                                      int weight, const QString &family);
    Q_INVOKABLE bool textExceedsBudget(const QString &text, int pixelSize,
                                       int weight, const QString &family,
                                       double budget);
    Q_INVOKABLE QString formatRelativeTime(double epochMillis, bool absolute,
                                           const QString &localeTag,
                                           const QString &yesterdayTemplate);
    Q_INVOKABLE QString formatFullTimestamp(double epochMillis) const;
    Q_INVOKABLE bool isRemoteUri(const QString &path) const;
    Q_INVOKABLE QVariantMap parseJsonObject(const QString &json) const;

protected:
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    struct MetricsEntry
    {
        QString family;
        int pixelSize = 0;
        int weight = 0;
        QFontMetricsF metrics{ QFont() };
    };

    void ensureLocale(const QString &localeTag);

    QVector<MetricsEntry> m_metricsCache;
    quint64 m_fontEpoch = 0;
    bool m_hasDayBounds = false;
    qint64 m_dayStartMs = 0;
    qint64 m_nextDayStartMs = 0;
    QDate m_todayDate;
    QString m_localeTag;
    bool m_localeInitialized = false;
    QLocale m_locale;
    QString m_weekdays[7];
    QHash<int, QString> m_dateLabels;
};

inline void dae_qt_register_m3_items()
{
    qmlRegisterType<M3ProgressItem>("dae.m3", 1, 0, "ProgressIndicator");
    qmlRegisterType<M3LoaderItem>("dae.m3", 1, 0, "LoadingIndicator");
    qmlRegisterType<ChromeTabShape>("dae.m3", 1, 0, "ChromeTabShape");
    qmlRegisterType<InkRippleItem>("dae.m3", 1, 0, "InkRippleEffect");
    qmlRegisterType<ChromeSpinnerItem>("dae.m3", 1, 0, "ChromeSpinner");
    qmlRegisterType<RowSelectionLayerItem>("dae.m3", 1, 0, "RowSelectionLayer");
    qmlRegisterType<RoundedImageItem>("dae.m3", 1, 0, "RoundedImage");
    qmlRegisterType<NativePreviewHost>("dae.m3", 1, 0, "NativePreviewHost");
    qmlRegisterSingletonType<TextHelper>(
        "dae.m3", 1, 0, "TextHelper",
        [](QQmlEngine *, QJSEngine *) -> QObject * { return new TextHelper(); });
}

} // namespace dae_qt