#include "terminal_item.h"

#include <QClipboard>
#include <QFontDatabase>
#include <QFontInfo>
#include <QFontMetricsF>
#include <QGuiApplication>
#include <QImage>
#include <QMatrix4x4>
#include <QRawFont>
#include <QHoverEvent>
#include <QInputMethod>
#include <QInputMethodEvent>
#include <QKeyEvent>
#include <QMouseEvent>
#include <QPainter>
#include <QPointer>
#include <QQuickWindow>
#include <QSGDynamicTexture>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QSGMaterial>
#include <QSGMaterialShader>
#include <QSGRendererInterface>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QSGVertexColorMaterial>
#include <QTimer>
#include <QWheelEvent>
#include <QtCore/qtresource.h>
#include <QtMath>

#include <cmath>
#include <cstring>
#include <rhi/qrhi.h>

static void initTerminalShaderResources()
{
    static const bool initialized = [] {
        Q_INIT_RESOURCE(dae_terminal_shaders);
        return true;
    }();
    Q_UNUSED(initialized);
}

static void ensureTerminalNerdFontLoaded()
{
    static const bool loaded = [] {
        const int id = QFontDatabase::addApplicationFont(
            QStringLiteral(":/fonts/SymbolsNerdFontMono-Regular.ttf"));
        if (id < 0)
            qWarning("dae: bundled terminal font not loaded: :/fonts/SymbolsNerdFontMono-Regular.ttf");
        return id >= 0;
    }();
    Q_UNUSED(loaded);
}

namespace dae_qt {

namespace {

constexpr int FrameHeader = 4 + 1 + 2 + 2 + 2 + 2 + 1 + 1 + 4 + 4 + 1 + 2;
constexpr int FrameCell = 4 + 4 + 4 + 1;
constexpr qreal ScrollbarWidth = 6.0;
constexpr qreal ScrollbarMargin = 3.0;
constexpr qreal ScrollbarMinThumb = 24.0;

quint16 readU16(const uchar* data)
{
    return quint16(data[0]) | (quint16(data[1]) << 8);
}

/// The fixed-pitch faces in resolution order: the bundled Google Sans Code,
/// then Symbols Nerd Font Mono (private-use icon glyphs only — the ones a
/// powerline/oh-my-posh prompt draws), then the platform monos. Qt walks the
/// list per glyph, so Chinese and icons reach a face that has them while every
/// cell that does have a bundled glyph keeps its advance.
QStringList bundledMonoFamilies()
{
    return QStringList{ QStringLiteral("Google Sans Code"),
                        QStringLiteral("Symbols Nerd Font Mono"),
                        QStringLiteral("Cascadia Mono"),
                        QStringLiteral("Consolas"),
                        QStringLiteral("Courier New") };
}

quint32 readU32(const uchar* data)
{
    return quint32(data[0]) | (quint32(data[1]) << 8) | (quint32(data[2]) << 16)
        | (quint32(data[3]) << 24);
}

/// One Unicode scalar as a QString. `QChar(uint)` asserts above U+FFFF, so
/// astral characters (most emoji) must go through `fromUcs4`, which produces
/// the surrogate pair the font engine expects.
QString character(quint32 codepoint)
{
    if (codepoint <= 0xffff)
        return QString(QChar(ushort(codepoint)));
    const char32_t scalar = static_cast<char32_t>(codepoint);
    return QString::fromUcs4(&scalar, 1);
}

bool wordCharacter(quint32 codepoint)
{
    return QChar::isLetterOrNumber(codepoint) || codepoint == '_' || codepoint == '-'
        || codepoint == '.' || codepoint == '/' || codepoint == '\\' || codepoint == ':'
        || codepoint == '~';
}

/// The scene-graph companions to the Rust palette. The grid's cells carry
/// their own colours; these are the surface behind it, the placeholder, and
/// the cursor/selection accent. All six values mirror `Theme.qml`: canvas, the
/// three ink steps, and the accent for both themes.
QColor terminalBackground(bool dark)
{
    return dark ? QColor(0x10, 0x12, 0x16) : QColor(0xfd, 0xfd, 0xfd);
}

QColor terminalPlaceholder(bool dark)
{
    return dark ? QColor(0x96, 0x98, 0x9d) : QColor(0x6b, 0x6d, 0x72);
}

QColor terminalInk(bool dark)
{
    return dark ? QColor(0xf7, 0xf7, 0xf9) : QColor(0x1c, 0x1e, 0x23);
}

QColor terminalAccent(bool dark)
{
    return dark ? QColor(0x6b, 0xca, 0xc9) : QColor(0x00, 0x7a, 0x7b);
}

int ghosttyMods(Qt::KeyboardModifiers modifiers)
{
    int mods = 0;
    if (modifiers.testFlag(Qt::ShiftModifier))
        mods |= 1 << 0;
    if (modifiers.testFlag(Qt::ControlModifier))
        mods |= 1 << 1;
    if (modifiers.testFlag(Qt::AltModifier))
        mods |= 1 << 2;
    if (modifiers.testFlag(Qt::MetaModifier))
        mods |= 1 << 3;
    return mods;
}

int ghosttyMouseButton(Qt::MouseButton button)
{
    switch (button) {
    case Qt::LeftButton: return 1;
    case Qt::RightButton: return 2;
    case Qt::MiddleButton: return 3;
    default: return -1;
    }
}

void mapQtKey(int qtKey, Qt::KeyboardModifiers modifiers, int& ghosttyKey, quint32& unshifted)
{
    const bool keypad = modifiers.testFlag(Qt::KeypadModifier);
    if (qtKey >= Qt::Key_A && qtKey <= Qt::Key_Z) {
        const int offset = qtKey - Qt::Key_A;
        ghosttyKey = 20 + offset;
        unshifted = quint32('a' + offset);
        return;
    }
    if (qtKey >= Qt::Key_0 && qtKey <= Qt::Key_9) {
        const int offset = qtKey - Qt::Key_0;
        ghosttyKey = (keypad ? 80 : 6) + offset;
        unshifted = quint32('0' + offset);
        return;
    }
    if (qtKey >= Qt::Key_F1 && qtKey <= Qt::Key_F24) {
        ghosttyKey = 121 + (qtKey - Qt::Key_F1);
        unshifted = 0;
        return;
    }
    unshifted = 0;
    switch (qtKey) {
    case Qt::Key_QuoteLeft: ghosttyKey = 1; unshifted = '`'; break;
    case Qt::Key_AsciiTilde: ghosttyKey = 1; unshifted = '`'; break;
    case Qt::Key_Backslash: ghosttyKey = 2; unshifted = '\\'; break;
    case Qt::Key_Bar: ghosttyKey = 2; unshifted = '\\'; break;
    case Qt::Key_BracketLeft: ghosttyKey = 3; unshifted = '['; break;
    case Qt::Key_BraceLeft: ghosttyKey = 3; unshifted = '['; break;
    case Qt::Key_BracketRight: ghosttyKey = 4; unshifted = ']'; break;
    case Qt::Key_BraceRight: ghosttyKey = 4; unshifted = ']'; break;
    case Qt::Key_Comma: ghosttyKey = 5; unshifted = ','; break;
    case Qt::Key_Less: ghosttyKey = 5; unshifted = ','; break;
    case Qt::Key_Exclam: ghosttyKey = 7; unshifted = '1'; break;
    case Qt::Key_At: ghosttyKey = 8; unshifted = '2'; break;
    case Qt::Key_NumberSign: ghosttyKey = 9; unshifted = '3'; break;
    case Qt::Key_Dollar: ghosttyKey = 10; unshifted = '4'; break;
    case Qt::Key_Percent: ghosttyKey = 11; unshifted = '5'; break;
    case Qt::Key_AsciiCircum: ghosttyKey = 12; unshifted = '6'; break;
    case Qt::Key_Ampersand: ghosttyKey = 13; unshifted = '7'; break;
    case Qt::Key_Asterisk: ghosttyKey = keypad ? 104 : 14; unshifted = keypad ? '*' : '8'; break;
    case Qt::Key_ParenLeft: ghosttyKey = 15; unshifted = '9'; break;
    case Qt::Key_ParenRight: ghosttyKey = 6; unshifted = '0'; break;
    case Qt::Key_Equal: ghosttyKey = keypad ? 98 : 16; unshifted = '='; break;
    case Qt::Key_Plus: ghosttyKey = keypad ? 90 : 16; unshifted = keypad ? '+' : '='; break;
    case Qt::Key_Minus: ghosttyKey = keypad ? 107 : 46; unshifted = '-'; break;
    case Qt::Key_Underscore: ghosttyKey = 46; unshifted = '-'; break;
    case Qt::Key_Period: ghosttyKey = keypad ? 95 : 47; unshifted = '.'; break;
    case Qt::Key_Greater: ghosttyKey = 47; unshifted = '.'; break;
    case Qt::Key_Apostrophe: ghosttyKey = 48; unshifted = '\''; break;
    case Qt::Key_QuoteDbl: ghosttyKey = 48; unshifted = '\''; break;
    case Qt::Key_Semicolon: ghosttyKey = 49; unshifted = ';'; break;
    case Qt::Key_Colon: ghosttyKey = 49; unshifted = ';'; break;
    case Qt::Key_Slash: ghosttyKey = keypad ? 96 : 50; unshifted = '/'; break;
    case Qt::Key_Question: ghosttyKey = 50; unshifted = '/'; break;
    case Qt::Key_Alt: ghosttyKey = 51; break;
    case Qt::Key_AltGr: ghosttyKey = 52; break;
    case Qt::Key_Backspace: ghosttyKey = 53; break;
    case Qt::Key_CapsLock: ghosttyKey = 54; break;
    case Qt::Key_Menu: ghosttyKey = 55; break;
    case Qt::Key_Control: ghosttyKey = 56; break;
    case Qt::Key_Return: ghosttyKey = 58; break;
    case Qt::Key_Enter: ghosttyKey = keypad ? 97 : 58; break;
    case Qt::Key_Meta: ghosttyKey = 59; break;
    case Qt::Key_Shift: ghosttyKey = 61; break;
    case Qt::Key_Space: ghosttyKey = 63; unshifted = ' '; break;
    case Qt::Key_Tab:
    case Qt::Key_Backtab: ghosttyKey = 64; break;
    case Qt::Key_Delete: ghosttyKey = 68; break;
    case Qt::Key_End: ghosttyKey = 69; break;
    case Qt::Key_Help: ghosttyKey = 70; break;
    case Qt::Key_Home: ghosttyKey = 71; break;
    case Qt::Key_Insert: ghosttyKey = 72; break;
    case Qt::Key_PageDown: ghosttyKey = 73; break;
    case Qt::Key_PageUp: ghosttyKey = 74; break;
    case Qt::Key_Down: ghosttyKey = 75; break;
    case Qt::Key_Left: ghosttyKey = 76; break;
    case Qt::Key_Right: ghosttyKey = 77; break;
    case Qt::Key_Up: ghosttyKey = 78; break;
    case Qt::Key_NumLock: ghosttyKey = 79; break;
    case Qt::Key_Escape: ghosttyKey = 120; break;
    case Qt::Key_Print: ghosttyKey = 148; break;
    case Qt::Key_ScrollLock: ghosttyKey = 149; break;
    case Qt::Key_Pause: ghosttyKey = 150; break;
    default: ghosttyKey = 0; break;
    }
}

QString printableKeyText(const QKeyEvent* event, Qt::KeyboardModifiers modifiers)
{
    if (modifiers.testFlag(Qt::ControlModifier) || modifiers.testFlag(Qt::AltModifier)
        || modifiers.testFlag(Qt::MetaModifier)) {
        return QString();
    }
    const QString text = event->text();
    if (text.isEmpty())
        return QString();
    const uint first = text.at(0).unicode();
    if (first < 0x20 || first == 0x7f || (first >= 0xf700 && first <= 0xf8ff))
        return QString();
    return text;
}

#if defined(Q_OS_WIN32)
/// Whether a Windows virtual-key code is an "extended" key in scan-code
/// terms (Set 1 E0/E1-prefixed sequences), for when Qt's native scan code
/// carries only the low byte.
bool win32ExtendedKey(quint32 virtualKey, Qt::KeyboardModifiers modifiers)
{
    switch (virtualKey) {
    case 0x13: // VK_PAUSE (E1 sequence)
    case 0x21: // VK_PRIOR (Page Up)
    case 0x22: // VK_NEXT (Page Down)
    case 0x23: // VK_END
    case 0x24: // VK_HOME
    case 0x25: // VK_LEFT
    case 0x26: // VK_UP
    case 0x27: // VK_RIGHT
    case 0x28: // VK_DOWN
    case 0x2C: // VK_SNAPSHOT (Print Screen)
    case 0x2D: // VK_INSERT
    case 0x2E: // VK_DELETE
    case 0x5B: // VK_LWIN
    case 0x5C: // VK_RWIN
    case 0x5D: // VK_APPS
    case 0x6F: // VK_DIVIDE (numpad /)
    case 0xA3: // VK_RCONTROL
    case 0xA5: // VK_RMENU
        return true;
    case 0x0D: // VK_RETURN is extended only on the keypad
        return modifiers.testFlag(Qt::KeypadModifier);
    default:
        return false;
    }
}

#endif

// ---------------------------------------------------------------------------
// Scene graph glyph pipeline
//
// The terminal used to be a QQuickPaintedItem: every frame QPainter rasterised
// the whole grid into a QImage, and Qt uploaded that image as a texture. Here
// the grid is split into three kinds of scene graph nodes:
//
//   * vertex-coloured quads for backgrounds, selection, search highlights,
//     underlines/strikeouts, cursor and scrollbar;
//   * one glyph geometry node per terminal row, sampling a shared glyph atlas;
//   * one preedit node using the same atlas and material.
//
// The frame format already carries dirty rows, so only those row geometries are
// rebuilt; cursor blinking only rebuilds the small overlay geometry.
// ---------------------------------------------------------------------------

constexpr int kAtlasPadding = 1;

struct GlyphVertex
{
    float x, y;
    float u, v;
    float r, g, b, a;
};

const QSGGeometry::Attribute kGlyphAttributes[] = {
    QSGGeometry::Attribute::create(0, 2, QSGGeometry::FloatType, true),
    QSGGeometry::Attribute::createWithAttributeType(
        1, 2, QSGGeometry::FloatType, QSGGeometry::TexCoordAttribute),
    QSGGeometry::Attribute::createWithAttributeType(
        2, 4, QSGGeometry::FloatType, QSGGeometry::ColorAttribute),
};
const QSGGeometry::AttributeSet kGlyphAttributeSet = { 3, sizeof(GlyphVertex),
                                                       kGlyphAttributes };

struct GlyphKey
{
    quint32 ch = 0;
    quint8 style = 0;
    quint8 cells = 1;
    QString family;

    bool operator==(const GlyphKey& other) const
    {
        return ch == other.ch && style == other.style && cells == other.cells
            && family == other.family;
    }
};

size_t qHash(const GlyphKey& key, size_t seed = 0) noexcept
{
    seed = ::qHash(quint32(key.ch), seed);
    seed = ::qHash(quint32(key.style), seed);
    seed = ::qHash(quint32(key.cells), seed);
    return ::qHash(key.family, seed);
}

struct GlyphInfo
{
    float u0 = 0.0f, v0 = 0.0f, u1 = 0.0f, v1 = 0.0f;
};

class TerminalGlyphMaterial : public QSGMaterial
{
public:
    TerminalGlyphMaterial() { setFlag(QSGMaterial::Blending, true); }

    QSGMaterialType* type() const override
    {
        static QSGMaterialType materialType;
        return &materialType;
    }

    QSGMaterialShader* createShader(QSGRendererInterface::RenderMode) const override;

    int compare(const QSGMaterial* other) const override
    {
        if (other == this)
            return 0;
        return this < other ? -1 : 1;
    }

    void setTexture(QSGTexture* texture) { m_texture = texture; }
    QSGTexture* texture() const { return m_texture; }

private:
    QSGTexture* m_texture = nullptr;
};

class TerminalGlyphShader : public QSGMaterialShader
{
public:
    TerminalGlyphShader()
    {
        setFlag(UpdatesGraphicsPipelineState);
        setShaderFileName(VertexStage, QStringLiteral(":/dae-terminal/terminal.vert.qsb"));
        setShaderFileName(FragmentStage, QStringLiteral(":/dae-terminal/terminal.frag.qsb"));
    }

    bool updateUniformData(RenderState& state, QSGMaterial*, QSGMaterial*) override
    {
        QByteArray* data = state.uniformData();
        if (data->size() >= 64) {
            const QMatrix4x4 matrix = state.combinedMatrix();
            std::memcpy(data->data(), matrix.constData(), 64);
        }
        if (data->size() >= 68) {
            const float opacity = state.opacity();
            std::memcpy(data->data() + 64, &opacity, sizeof(float));
        }
        return true;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial*) override
    {
        if (binding != 1)
            return;
        auto* material = static_cast<TerminalGlyphMaterial*>(newMaterial);
        *texture = material->texture();
        if (*texture)
            (*texture)->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
    }

    bool updateGraphicsPipelineState(RenderState&, GraphicsPipelineState* ps,
                                     QSGMaterial*, QSGMaterial*) override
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

QSGMaterialShader* TerminalGlyphMaterial::createShader(QSGRendererInterface::RenderMode) const
{
    return new TerminalGlyphShader;
}

class TerminalGlyphTexture final : public QSGDynamicTexture
{
public:
    TerminalGlyphTexture(QRhi* rhi, const QImage& image)
        : m_image(image)
        , m_size(image.size())
    {
        if (rhi) {
            m_texture = rhi->newTexture(QRhiTexture::RGBA8, m_size, 1, {});
            if (m_texture && !m_texture->create()) {
                delete m_texture;
                m_texture = nullptr;
            }
        }
    }

    ~TerminalGlyphTexture() override { delete m_texture; }

    bool valid() const { return m_texture != nullptr; }

    void setImage(const QImage& image)
    {
        m_image = image;
        m_rects.clear();
        m_fullUpload = true;
        m_dirty = true;
    }

    void setImageRegions(const QImage& image, const QVector<QRect>& rects)
    {
        if (rects.isEmpty())
            return;
        m_image = image;
        if (!m_dirty || !m_fullUpload)
            m_rects += rects;
        m_dirty = true;
    }

    qint64 comparisonKey() const override
    {
        return qint64(reinterpret_cast<quintptr>(this));
    }
    QSize textureSize() const override { return m_size; }
    bool hasAlphaChannel() const override { return true; }
    bool hasMipmaps() const override { return false; }
    QRhiTexture* rhiTexture() const override { return m_texture; }
    bool updateTexture() override { return m_dirty; }

    void commitTextureOperations(QRhi*, QRhiResourceUpdateBatch* resourceUpdates) override
    {
        if (!m_dirty || !m_texture || !resourceUpdates)
            return;
        if (m_fullUpload || m_rects.isEmpty()) {
            resourceUpdates->uploadTexture(m_texture, m_image);
        } else {
            QVector<QRhiTextureUploadEntry> entries;
            entries.reserve(m_rects.size());
            for (const QRect& rect : m_rects) {
                if (rect.isEmpty())
                    continue;
                QRhiTextureSubresourceUploadDescription sub(m_image);
                sub.setSourceTopLeft(rect.topLeft());
                sub.setSourceSize(rect.size());
                sub.setDestinationTopLeft(rect.topLeft());
                entries.append(QRhiTextureUploadEntry(0, 0, sub));
            }
            QRhiTextureUploadDescription description;
            description.setEntries(entries.cbegin(), entries.cend());
            resourceUpdates->uploadTexture(m_texture, description);
        }
        m_image = QImage();
        m_rects.clear();
        m_fullUpload = false;
        m_dirty = false;
    }

private:
    QRhiTexture* m_texture = nullptr;
    QImage m_image;
    QVector<QRect> m_rects;
    QSize m_size;
    bool m_dirty = true;
    bool m_fullUpload = true;
};

QSGGeometryNode* makeVertexColorNode()
{
    auto* geometry = new QSGGeometry(QSGGeometry::defaultAttributes_ColoredPoint2D(), 0, 0);
    geometry->setDrawingMode(QSGGeometry::DrawTriangles);
    geometry->setVertexDataPattern(QSGGeometry::DynamicPattern);
    auto* material = new QSGVertexColorMaterial;
    material->setFlag(QSGMaterial::Blending, true);
    auto* node = new QSGGeometryNode;
    node->setGeometry(geometry);
    node->setMaterial(material);
    node->setFlag(QSGNode::OwnsGeometry, true);
    node->setFlag(QSGNode::OwnsMaterial, true);
    return node;
}

QSGGeometryNode* makeGlyphNode(TerminalGlyphMaterial* material)
{
    auto* geometry = new QSGGeometry(kGlyphAttributeSet, 0, 0);
    geometry->setDrawingMode(QSGGeometry::DrawTriangles);
    geometry->setVertexDataPattern(QSGGeometry::DynamicPattern);
    auto* node = new QSGGeometryNode;
    node->setGeometry(geometry);
    node->setMaterial(material);
    node->setFlag(QSGNode::OwnsGeometry, true);
    return node;
}

void clearVertexGeometry(QSGGeometryNode* node)
{
    QSGGeometry* geometry = node->geometry();
    if (geometry->vertexCount() != 0) {
        geometry->allocate(0, 0);
        node->markDirty(QSGNode::DirtyGeometry);
    }
}

void clearGlyphGeometry(QSGGeometryNode* node)
{
    QSGGeometry* geometry = node->geometry();
    if (geometry->vertexCount() != 0) {
        geometry->allocate(0, 0);
        node->markDirty(QSGNode::DirtyGeometry);
    }
}

void setVertexColorGeometry(QSGGeometryNode* node,
                            const QVector<QSGGeometry::ColoredPoint2D>& vertices)
{
    QSGGeometry* geometry = node->geometry();
    if (vertices.isEmpty()) {
        clearVertexGeometry(node);
        return;
    }
    if (geometry->vertexCount() != vertices.size())
        geometry->allocate(vertices.size(), 0);
    std::memcpy(geometry->vertexData(), vertices.constData(),
                size_t(vertices.size()) * sizeof(QSGGeometry::ColoredPoint2D));
    node->markDirty(QSGNode::DirtyGeometry);
}

void setGlyphGeometry(QSGGeometryNode* node, const QVector<GlyphVertex>& vertices)
{
    QSGGeometry* geometry = node->geometry();
    if (vertices.isEmpty()) {
        clearGlyphGeometry(node);
        return;
    }
    if (geometry->vertexCount() != vertices.size())
        geometry->allocate(vertices.size(), 0);
    std::memcpy(geometry->vertexData(), vertices.constData(),
                size_t(vertices.size()) * sizeof(GlyphVertex));
    node->markDirty(QSGNode::DirtyGeometry);
}

struct Premultiplied
{
    uchar r, g, b, a;
};

Premultiplied premultiply(QRgb argb)
{
    const qreal a = qAlpha(argb) / 255.0;
    return Premultiplied{
        uchar(qRound(qRed(argb) * a)),
        uchar(qRound(qGreen(argb) * a)),
        uchar(qRound(qBlue(argb) * a)),
        uchar(qAlpha(argb)),
    };
}

void appendColoredQuad(QVector<QSGGeometry::ColoredPoint2D>& vertices, qreal x, qreal y,
                       qreal width, qreal height, QRgb argb)
{
    if (width <= 0.0 || height <= 0.0)
        return;
    const Premultiplied c = premultiply(argb);
    auto vertex = [&c](qreal px, qreal py) {
        QSGGeometry::ColoredPoint2D v;
        v.set(float(px), float(py), c.r, c.g, c.b, c.a);
        return v;
    };
    vertices.append(vertex(x, y));
    vertices.append(vertex(x + width, y));
    vertices.append(vertex(x + width, y + height));
    vertices.append(vertex(x, y));
    vertices.append(vertex(x + width, y + height));
    vertices.append(vertex(x, y + height));
}

void appendColoredTriangle(QVector<QSGGeometry::ColoredPoint2D>& vertices,
                           const QPointF& a, const QPointF& b, const QPointF& c,
                           QRgb argb)
{
    const Premultiplied color = premultiply(argb);
    auto append = [&vertices, &color](const QPointF& p) {
        QSGGeometry::ColoredPoint2D v;
        v.set(float(p.x()), float(p.y()), color.r, color.g, color.b, color.a);
        vertices.append(v);
    };
    append(a);
    append(b);
    append(c);
}

void appendRoundedRect(QVector<QSGGeometry::ColoredPoint2D>& vertices, const QRectF& rect,
                       qreal radius, QRgb argb)
{
    if (rect.width() <= 0.0 || rect.height() <= 0.0)
        return;
    const qreal r = qMin(radius, qMin(rect.width(), rect.height()) / 2.0);
    if (r <= 0.0) {
        appendColoredQuad(vertices, rect.x(), rect.y(), rect.width(), rect.height(), argb);
        return;
    }
    constexpr int Segments = 6;
    QVector<QPointF> points;
    points.reserve(4 * (Segments + 1));
    struct Corner
    {
        qreal cx, cy, start;
    };
    const Corner corners[4] = {
        { rect.left() + r, rect.top() + r, M_PI },
        { rect.right() - r, rect.top() + r, 1.5 * M_PI },
        { rect.right() - r, rect.bottom() - r, 0.0 },
        { rect.left() + r, rect.bottom() - r, 0.5 * M_PI },
    };
    for (const Corner& corner : corners) {
        for (int i = 0; i <= Segments; ++i) {
            const qreal angle = corner.start + (M_PI / 2.0) * i / Segments;
            points.append(QPointF(corner.cx + r * std::cos(angle),
                                  corner.cy + r * std::sin(angle)));
        }
    }
    const QPointF center = rect.center();
    for (int i = 0; i < points.size(); ++i)
        appendColoredTriangle(vertices, center, points[i], points[(i + 1) % points.size()],
                              argb);
}

void appendGlyphQuad(QVector<GlyphVertex>& vertices, qreal x, qreal y, qreal width,
                     qreal height, const GlyphInfo& info, QRgb argb)
{
    const qreal a = qAlpha(argb) / 255.0;
    const float r = float(qRed(argb) / 255.0 * a);
    const float g = float(qGreen(argb) / 255.0 * a);
    const float b = float(qBlue(argb) / 255.0 * a);
    const float alpha = float(a);
    auto append = [&](qreal px, qreal py, float u, float v) {
        vertices.append(GlyphVertex{ float(px), float(py), u, v, r, g, b, alpha });
    };
    append(x, y, info.u0, info.v0);
    append(x + width, y, info.u1, info.v0);
    append(x + width, y + height, info.u1, info.v1);
    append(x, y, info.u0, info.v0);
    append(x + width, y + height, info.u1, info.v1);
    append(x, y + height, info.u0, info.v1);
}

} // namespace

// Render-thread-only scene graph state. Owned by the item so updatePaintNode
// can reuse the same nodes across frames instead of rebuilding the tree.
struct TerminalItem::TerminalRenderState
{
    QSGGeometryNode* underNode = nullptr;
    QSGGeometryNode* overNode = nullptr;
    QSGGeometryNode* preeditNode = nullptr;
    QSGSimpleTextureNode* placeholderNode = nullptr;
    QVector<QSGGeometryNode*> rowNodes;
    TerminalGlyphMaterial* glyphMaterial = nullptr;
    TerminalGlyphTexture* glyphTexture = nullptr;

    QImage atlas;
    int atlasSize = 1024;
    int atlasX = 0;
    int atlasY = 0;
    int atlasRowHeight = 0;
    bool atlasDirty = true;
    bool fullUpload = true;
    QVector<QRect> pendingUploads;
    QHash<GlyphKey, GlyphInfo> glyphs;

    qreal dpr = 1.0;
    quint64 fontRevision = 0;
    int cols = 0;
    int rows = 0;

    bool placeholderActive = false;
    QString placeholderText;
    bool placeholderDark = true;
    qreal placeholderDpr = 0.0;
    QSizeF placeholderSize;

    void create(QSGNode* root);
    void sync(TerminalItem& item, QQuickWindow& window, QSGNode* root);
    void resetGlyphState(TerminalItem& item, qreal dpr);
    void resetAtlas();
    bool buildRow(TerminalItem& item, int row, QVector<GlyphVertex>& vertices);
    bool glyphFor(TerminalItem& item, quint32 ch, quint8 style, const QString& family,
                  int cells, GlyphInfo& info);
    bool buildPreedit(TerminalItem& item);
    void buildUnder(TerminalItem& item);
    void buildOver(TerminalItem& item);
    void buildPlaceholder(TerminalItem& item, QQuickWindow& window);
    void ensureRowNodes(TerminalItem& item, QSGNode* root);
    bool updateTexture(QQuickWindow& window);
};

void TerminalItem::TerminalRenderState::create(QSGNode* root)
{
    underNode = makeVertexColorNode();
    overNode = makeVertexColorNode();
    glyphMaterial = new TerminalGlyphMaterial;
    preeditNode = makeGlyphNode(glyphMaterial);
    placeholderNode = new QSGSimpleTextureNode;
    placeholderNode->setOwnsTexture(true);
    placeholderNode->setFiltering(QSGTexture::Linear);
    root->appendChildNode(underNode);
    root->appendChildNode(preeditNode);
    root->appendChildNode(overNode);
    root->appendChildNode(placeholderNode);
}

void TerminalItem::TerminalRenderState::resetAtlas()
{
    atlas = QImage(atlasSize, atlasSize, QImage::Format_RGBA8888_Premultiplied);
    atlas.fill(Qt::transparent);
    atlasX = 0;
    atlasY = 0;
    atlasRowHeight = 0;
    glyphs.clear();
    pendingUploads.clear();
    fullUpload = true;
    atlasDirty = true;
}

void TerminalItem::TerminalRenderState::resetGlyphState(TerminalItem& item, qreal newDpr)
{
    dpr = newDpr;
    fontRevision = item.m_fontRevision;
    atlasSize = dpr > 2.0 ? 2048 : 1024;
    resetAtlas();
    placeholderActive = false;
    placeholderText.clear();
    placeholderSize = QSizeF();
    item.m_allRowsDirty = true;
}

void TerminalItem::TerminalRenderState::ensureRowNodes(TerminalItem& item, QSGNode* root)
{
    if (rowNodes.size() == item.m_rows)
        return;
    for (QSGGeometryNode* node : rowNodes) {
        root->removeChildNode(node);
        delete node;
    }
    rowNodes.clear();
    rowNodes.reserve(item.m_rows);
    for (int row = 0; row < item.m_rows; ++row) {
        QSGGeometryNode* node = makeGlyphNode(glyphMaterial);
        root->insertChildNodeBefore(node, preeditNode);
        rowNodes.append(node);
    }
    item.m_allRowsDirty = true;
}

bool TerminalItem::TerminalRenderState::glyphFor(TerminalItem& item, quint32 ch, quint8 style,
                                                 const QString& family, int cells,
                                                 GlyphInfo& info)
{
    const GlyphKey key{ ch, style, quint8(cells), family };
    const auto existing = glyphs.constFind(key);
    if (existing != glyphs.constEnd()) {
        info = *existing;
        return true;
    }
    if (atlas.isNull())
        resetAtlas();

    const qreal logicalWidth = cells * item.m_cellWidth;
    const qreal logicalHeight = item.m_cellHeight;
    const int tileWidth = qMax(1, int(std::ceil(logicalWidth * dpr)) + 2 * kAtlasPadding);
    const int tileHeight = qMax(1, int(std::ceil(logicalHeight * dpr)) + 2 * kAtlasPadding);
    if (tileWidth > atlasSize || tileHeight > atlasSize)
        return true; // nothing sensible to draw; skip this glyph

    if (atlasX + tileWidth > atlasSize) {
        atlasX = 0;
        atlasY += atlasRowHeight;
        atlasRowHeight = 0;
    }
    if (atlasY + tileHeight > atlasSize) {
        resetAtlas();
        return false; // caller retries the row/frame against the fresh atlas
    }

    QImage tile(tileWidth, tileHeight, QImage::Format_RGBA8888_Premultiplied);
    tile.fill(Qt::transparent);
    {
        QPainter painter(&tile);
        painter.setRenderHint(QPainter::Antialiasing, true);
        painter.setRenderHint(QPainter::TextAntialiasing, true);
        painter.translate(kAtlasPadding, kAtlasPadding);
        painter.scale(dpr, dpr);
        const QFont font = item.glyphFont(style, family);
        painter.setFont(font);
        painter.setPen(Qt::white);
        const QString text = character(ch);
        const bool primary = item.primaryGlyph(ch);
        const QRectF rect(0, 0, logicalWidth, logicalHeight);
        const qreal natural = primary ? logicalWidth
                                      : QFontMetricsF(font).horizontalAdvance(text);
        if (natural > logicalWidth + 0.5)
            painter.scale(logicalWidth / natural, 1.0);
        painter.drawText(rect, Qt::TextSingleLine | Qt::TextDontClip | Qt::AlignLeft
                                   | Qt::AlignVCenter, text);
    }

    for (int y = 0; y < tileHeight; ++y) {
        const uchar* source = tile.constScanLine(y);
        uchar* target = atlas.scanLine(atlasY + y) + atlasX * 4;
        std::memcpy(target, source, size_t(tileWidth) * 4);
    }
    pendingUploads.append(QRect(atlasX, atlasY, tileWidth, tileHeight));
    info.u0 = float(atlasX + kAtlasPadding + 0.5) / float(atlasSize);
    info.v0 = float(atlasY + kAtlasPadding + 0.5) / float(atlasSize);
    info.u1 = float(atlasX + tileWidth - kAtlasPadding - 0.5) / float(atlasSize);
    info.v1 = float(atlasY + tileHeight - kAtlasPadding - 0.5) / float(atlasSize);
    atlasX += tileWidth;
    atlasRowHeight = qMax(atlasRowHeight, tileHeight);
    atlasDirty = true;
    glyphs.insert(key, info);
    return true;
}

bool TerminalItem::TerminalRenderState::buildRow(TerminalItem& item, int row,
                                                 QVector<GlyphVertex>& vertices)
{
    if (row < 0 || row >= item.m_rows)
        return true;
    const int columns = item.m_cols;
    const qreal cellWidth = item.m_cellWidth;
    const qreal cellHeight = item.m_cellHeight;
    vertices.reserve(columns * 6);
    for (int column = 0; column < columns;) {
        const TerminalCell& cell = item.m_cells[row * columns + column];
        if (cell.flags & TerminalItem::FlagSpacer) {
            ++column;
            continue;
        }
        const int cells = (cell.flags & TerminalItem::FlagWide) ? 2 : 1;
        if (cell.ch == 0 || cell.ch == ' ') {
            column += cells;
            continue;
        }
        const quint8 style = cell.flags & (TerminalItem::FlagBold | TerminalItem::FlagItalic);
        const QString family = item.fallbackFamily(cell.ch);
        GlyphInfo info;
        if (!glyphFor(item, cell.ch, style, family, cells, info))
            return false;
        appendGlyphQuad(vertices, column * cellWidth, row * cellHeight, cells * cellWidth,
                        cellHeight, info, cell.fg);
        column += cells;
    }
    return true;
}

bool TerminalItem::TerminalRenderState::buildPreedit(TerminalItem& item)
{
    QVector<GlyphVertex> vertices;
    if (!item.m_preedit.isEmpty() && item.m_hasFrame && item.m_cols > 0 && item.m_rows > 0) {
        const QVector<uint> codepoints = item.m_preedit.toUcs4();
        int index = 0;
        for (uint codepoint : codepoints) {
            GlyphInfo info;
            const QString family = item.fallbackFamily(codepoint);
            if (!glyphFor(item, codepoint, 0, family, 1, info))
                return false;
            appendGlyphQuad(vertices, (item.m_cursorCol + index) * item.m_cellWidth,
                            item.m_cursorRow * item.m_cellHeight, item.m_cellWidth,
                            item.m_cellHeight, info, terminalInk(item.m_dark).rgba());
            ++index;
        }
    }
    setGlyphGeometry(preeditNode, vertices);
    return true;
}

void TerminalItem::TerminalRenderState::buildUnder(TerminalItem& item)
{
    QVector<QSGGeometry::ColoredPoint2D> vertices;
    const qreal width = item.width();
    const qreal height = item.height();
    appendColoredQuad(vertices, 0.0, 0.0, width, height, terminalBackground(item.m_dark).rgba());
    if (!item.m_hasFrame || item.m_cols <= 0 || item.m_rows <= 0) {
        setVertexColorGeometry(underNode, vertices);
        return;
    }

    const int columns = item.m_cols;
    const int rows = item.m_rows;
    const qreal cellWidth = item.m_cellWidth;
    const qreal cellHeight = item.m_cellHeight;

    for (int row = 0; row < rows; ++row) {
        const qreal y = row * cellHeight;
        int column = 0;
        while (column < columns) {
            const QRgb background = item.m_cells[row * columns + column].bg;
            const int start = column;
            while (column < columns && item.m_cells[row * columns + column].bg == background)
                ++column;
            appendColoredQuad(vertices, start * cellWidth, y, (column - start) * cellWidth,
                              cellHeight, background);
        }
    }

    if (item.hasSelection()) {
        int firstRow, firstColumn, lastRow, lastColumn;
        item.selectionBounds(firstRow, firstColumn, lastRow, lastColumn);
        QColor highlight = terminalAccent(item.m_dark);
        highlight.setAlpha(70);
        for (int row = firstRow; row <= lastRow && row < rows; ++row) {
            if (row < 0)
                continue;
            const int start = row == firstRow ? firstColumn : 0;
            const int end = row == lastRow ? lastColumn : columns - 1;
            appendColoredQuad(vertices, start * cellWidth, row * cellHeight,
                              (end - start + 1) * cellWidth, cellHeight, highlight.rgba());
        }
    }

    if (!item.m_searchRects.isEmpty()) {
        QColor match = terminalAccent(item.m_dark);
        match.setAlpha(40);
        for (const SearchRect& rect : item.m_searchRects) {
            if (rect.row >= rows || rect.column >= columns)
                continue;
            const int count = qMin(int(rect.columns), columns - rect.column);
            appendColoredQuad(vertices, rect.column * cellWidth, rect.row * cellHeight,
                              count * cellWidth, cellHeight, match.rgba());
        }
    }

    const quint8 styleMask = TerminalItem::FlagBold | TerminalItem::FlagItalic
        | TerminalItem::FlagUnderline | TerminalItem::FlagStrikeout | TerminalItem::FlagHidden;
    for (int row = 0; row < rows; ++row) {
        const qreal y = row * cellHeight;
        for (int column = 0; column < columns;) {
            const TerminalCell& cell = item.m_cells[row * columns + column];
            if (cell.flags & TerminalItem::FlagSpacer) {
                ++column;
                continue;
            }
            const int cells = (cell.flags & TerminalItem::FlagWide) ? 2 : 1;
            const quint8 style = cell.flags & styleMask;
            const bool underline = (cell.flags & TerminalItem::FlagUnderline) != 0;
            const bool strikeout = (cell.flags & TerminalItem::FlagStrikeout) != 0;
            if (underline || strikeout) {
                const QString family = item.fallbackFamily(cell.ch);
                const QFontMetricsF metrics = family.isEmpty()
                    ? item.m_primaryMetrics
                    : QFontMetricsF(item.cellFont(style, family));
                const qreal baseline
                    = y + (cellHeight - (metrics.ascent() + metrics.descent())) / 2.0
                    + metrics.ascent();
                const qreal thickness = qMax(1.0, metrics.lineWidth());
                if (underline)
                    appendColoredQuad(vertices, column * cellWidth,
                                      baseline + metrics.underlinePos(), cells * cellWidth,
                                      thickness, cell.fg);
                if (strikeout)
                    appendColoredQuad(vertices, column * cellWidth,
                                      baseline + metrics.strikeOutPos(), cells * cellWidth,
                                      thickness, cell.fg);
            }
            column += cells;
        }
    }

    setVertexColorGeometry(underNode, vertices);
}

void TerminalItem::TerminalRenderState::buildOver(TerminalItem& item)
{
    QVector<QSGGeometry::ColoredPoint2D> vertices;
    if (item.m_hasFrame && item.m_cols > 0 && item.m_rows > 0) {
        const qreal cellWidth = item.m_cellWidth;
        const qreal cellHeight = item.m_cellHeight;

        if (!item.m_preedit.isEmpty()) {
            const QRectF at(item.m_cursorCol * cellWidth, item.m_cursorRow * cellHeight,
                            cellWidth * qMax(1, item.m_preedit.size()), cellHeight);
            appendColoredQuad(vertices, at.left(), at.bottom() - 1.0, at.width(), 1.0,
                              terminalInk(item.m_dark).rgba());
        }

        const bool drawCursor
            = item.m_cursorVisible && (!item.hasActiveFocus() || item.m_blinkOn);
        if (drawCursor) {
            const qreal glyphHeight = item.m_ascent + item.m_descent;
            const qreal glyphTop
                = item.m_cursorRow * cellHeight + (cellHeight - glyphHeight) / 2.0;
            const QRectF cursor(item.m_cursorCol * cellWidth, glyphTop, cellWidth,
                                glyphHeight);
            const QColor accent = terminalAccent(item.m_dark);
            switch (item.m_cursorShape) {
            case 1: // underline
                appendColoredQuad(vertices, cursor.left(), cursor.bottom() - 2.0,
                                  cursor.width(), 2.0, accent.rgba());
                break;
            case 2: // beam
                appendColoredQuad(vertices, cursor.left(), cursor.top(), 2.0,
                                  cursor.height(), accent.rgba());
                break;
            default: {
                QColor fill = accent;
                fill.setAlpha(80);
                appendColoredQuad(vertices, cursor.left(), cursor.top(), cursor.width(),
                                  cursor.height(), fill.rgba());
                const QRectF border = cursor.adjusted(0.5, 0.5, -0.5, -0.5);
                appendColoredQuad(vertices, border.left(), border.top(), border.width(), 1.0,
                                  accent.rgba());
                appendColoredQuad(vertices, border.left(), border.bottom() - 1.0,
                                  border.width(), 1.0, accent.rgba());
                appendColoredQuad(vertices, border.left(), border.top(), 1.0,
                                  border.height(), accent.rgba());
                appendColoredQuad(vertices, border.right() - 1.0, border.top(), 1.0,
                                  border.height(), accent.rgba());
                break;
            }
            }
        }

        if (item.scrollbarVisible()) {
            QColor scrollbar = terminalPlaceholder(item.m_dark);
            scrollbar.setAlpha(45);
            appendRoundedRect(vertices, item.scrollbarTrack(), ScrollbarWidth / 2.0,
                              scrollbar.rgba());
            scrollbar.setAlpha(item.m_scrollbarDrag ? 200 : 130);
            appendRoundedRect(vertices, item.scrollbarThumb(), ScrollbarWidth / 2.0,
                              scrollbar.rgba());
        }
    }
    setVertexColorGeometry(overNode, vertices);
}

void TerminalItem::TerminalRenderState::buildPlaceholder(TerminalItem& item,
                                                         QQuickWindow& window)
{
    const QString text = item.m_session ? QStringLiteral("终端") : QStringLiteral("终端未启动");
    const QSizeF size = item.size();
    const bool dark = item.m_dark;
    if (placeholderActive && placeholderText == text && placeholderDark == dark
        && qFuzzyCompare(placeholderDpr, dpr) && placeholderSize == size
        && placeholderNode->texture())
        return;

    const int pixelWidth = qMax(1, int(std::ceil(size.width() * dpr)));
    const int pixelHeight = qMax(1, int(std::ceil(size.height() * dpr)));
    QImage image(pixelWidth, pixelHeight, QImage::Format_RGBA8888_Premultiplied);
    image.fill(terminalBackground(dark));
    {
        QPainter painter(&image);
        painter.scale(dpr, dpr);
        painter.setFont(item.m_font);
        painter.setPen(terminalPlaceholder(dark));
        painter.drawText(QRectF(QPointF(0, 0), size), Qt::AlignCenter, text);
    }
    QSGTexture* texture = window.createTextureFromImage(image);
    if (!texture) {
        placeholderNode->setRect(QRectF());
        return;
    }
    placeholderNode->setTexture(texture);
    placeholderNode->setRect(QRectF(QPointF(0, 0), size));
    placeholderNode->setFiltering(QSGTexture::Linear);
    placeholderActive = true;
    placeholderText = text;
    placeholderDark = dark;
    placeholderDpr = dpr;
    placeholderSize = size;
}

bool TerminalItem::TerminalRenderState::updateTexture(QQuickWindow& window)
{
    if (!atlasDirty)
        return glyphTexture != nullptr;
    QRhi* rhi = window.rhi();
    if (!rhi)
        return false;
    if (!glyphTexture || glyphTexture->textureSize() != atlas.size()) {
        auto* texture = new TerminalGlyphTexture(rhi, atlas);
        if (!texture->valid()) {
            delete texture;
            return false;
        }
        if (glyphTexture)
            glyphTexture->deleteLater();
        glyphTexture = texture;
        glyphMaterial->setTexture(glyphTexture);
    } else if (fullUpload) {
        glyphTexture->setImage(atlas);
    } else {
        glyphTexture->setImageRegions(atlas, pendingUploads);
    }
    pendingUploads.clear();
    fullUpload = false;
    atlasDirty = false;
    return true;
}

void TerminalItem::TerminalRenderState::sync(TerminalItem& item, QQuickWindow& window,
                                             QSGNode* root)
{
    const qreal currentDpr = window.effectiveDevicePixelRatio();
    if (!qFuzzyCompare(currentDpr, dpr) || item.m_fontRevision != fontRevision)
        resetGlyphState(item, currentDpr);

    const bool placeholder = !item.m_hasFrame || item.m_cols <= 0 || item.m_rows <= 0;
    if (placeholder) {
        clearVertexGeometry(underNode);
        clearVertexGeometry(overNode);
        clearGlyphGeometry(preeditNode);
        for (QSGGeometryNode* node : rowNodes)
            clearGlyphGeometry(node);
        buildPlaceholder(item, window);
        item.m_allRowsDirty = true;
        if (!item.m_rowDirty.isEmpty())
            item.m_rowDirty.fill(0);
        return;
    }

    if (placeholderActive || !placeholderNode->rect().isEmpty()
        || !placeholderNode->texture()) {
        placeholderNode->setRect(QRectF());
        QImage blank(1, 1, QImage::Format_RGBA8888_Premultiplied);
        blank.fill(Qt::transparent);
        placeholderNode->setTexture(window.createTextureFromImage(blank));
        placeholderActive = false;
        placeholderText.clear();
        placeholderSize = QSizeF();
    }

    ensureRowNodes(item, root);
    if (cols != item.m_cols || rows != item.m_rows) {
        cols = item.m_cols;
        rows = item.m_rows;
        item.m_allRowsDirty = true;
    }
    if (item.m_rowDirty.size() != item.m_rows)
        item.m_rowDirty.resize(item.m_rows);

    bool rebuild = false;
    for (int attempt = 0; attempt < 2; ++attempt) {
        bool atlasReset = false;
        for (int row = 0; row < item.m_rows; ++row) {
            const bool dirty = item.m_allRowsDirty
                || (row < item.m_rowDirty.size() && item.m_rowDirty[row] != 0);
            if (!dirty)
                continue;
            QVector<GlyphVertex> vertices;
            if (!buildRow(item, row, vertices)) {
                atlasReset = true;
                break;
            }
            setGlyphGeometry(rowNodes[row], vertices);
        }
        if (!atlasReset) {
            rebuild = false;
            break;
        }
        rebuild = true;
        item.m_allRowsDirty = true;
        item.m_rowDirty.fill(1);
    }
    if (rebuild) {
        for (QSGGeometryNode* node : rowNodes)
            clearGlyphGeometry(node);
    }

    buildUnder(item);
    if (!buildPreedit(item)) {
        // The preedit string introduced a glyph that reset the atlas after the
        // rows were built; drop the stale row UVs and rebuild next update.
        for (QSGGeometryNode* node : rowNodes)
            clearGlyphGeometry(node);
        item.m_allRowsDirty = true;
        item.m_rowDirty.fill(1);
        rebuild = true;
    }
    buildOver(item);
    if (!updateTexture(window)) {
        item.m_allRowsDirty = true;
        item.m_rowDirty.fill(1);
        rebuild = true;
    }

    if (rebuild) {
        QTimer::singleShot(0, &item, [ptr = QPointer<TerminalItem>(&item)] {
            if (ptr)
                ptr->update();
        });
    } else {
        item.m_allRowsDirty = false;
        item.m_rowDirty.fill(0);
    }
}

TerminalItem::TerminalItem(QQuickItem* parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    initTerminalShaderResources();
    ensureTerminalNerdFontLoaded();
    setAcceptedMouseButtons(Qt::LeftButton | Qt::RightButton | Qt::MiddleButton);
    setAcceptHoverEvents(true);
    setFlag(ItemAcceptsInputMethod, true);
    setFocus(true);
    setActiveFocusOnTab(true);

    m_font.setFamilies(bundledMonoFamilies());
    m_font.setStyleHint(QFont::Monospace);
    m_font.setFixedPitch(true);
    m_font.setPixelSize(13);
    // Google Sans Code's variable default instance is Regular (wght=400),
    // which is the instance the grid is measured from. Bold cells raise the
    // same axis to 700 in `styleFont` instead of padding the face with a
    // synthetic embolden.
    // Glyphs are rasterised once per (codepoint, style, size) into the glyph
    // atlas with QPainter; hinted glyphs snap their stems to the pixel grid,
    // which reads as "no antialiasing" next to unhinted renderers. Zed's
    // terminal draws unhinted with grayscale coverage, so the grid asks for
    // the same and lets the rasteriser antialias every edge (supersedes the
    // earlier PreferVerticalHinting note).
    m_font.setHintingPreference(QFont::PreferNoHinting);
    measureCells();

    m_blink.setInterval(530);
    connect(&m_blink, &QTimer::timeout, this, [this]() {
        m_blinkOn = !m_blinkOn;
        update();
    });
    connect(this, &QQuickItem::activeFocusChanged, this, [this]() {
        if (hasActiveFocus()) {
            m_blinkOn = true;
            m_blink.start();
            QGuiApplication::inputMethod()->update(Qt::ImQueryAll);
        } else {
            m_blink.stop();
            m_blinkOn = true;
        }
        update();
    });
}

void TerminalItem::setSession(QObject* session)
{
    if (m_session.data() == session)
        return;

    if (m_updateConnection)
        QObject::disconnect(m_updateConnection);
    m_session = session;
    if (m_session) {
        m_updateConnection = connect(m_session.data(), SIGNAL(updated()), this, SLOT(refresh()));
    }
    emit sessionChanged();
    // The previous session's grid size says nothing about this one; the size
    // is re-sent so a session bound after a tab switch still learns it.
    m_hasFrame = false;
    m_allRowsDirty = true;
    m_rowDirty.clear();
    m_lastCols = -1;
    m_lastRows = -1;
    clearSelection();
    applySizeToSession();
    refresh();
}

void TerminalItem::setDark(bool dark)
{
    if (m_dark == dark)
        return;
    m_dark = dark;
    emit darkChanged();
    // The cells carry their colours, so the light/dark palette is picked when
    // the frame is pulled — a redraw alone would keep the old theme's cells.
    markAllRowsDirty();
    refresh();
}

void TerminalItem::setCopyOnSelect(bool value)
{
    if (m_copyOnSelect == value)
        return;
    m_copyOnSelect = value;
    emit copyOnSelectChanged();
}

void TerminalItem::setFontSize(int size)
{
    const int clamped = qBound(6, size, 32);
    if (m_font.pixelSize() == clamped)
        return;
    m_font.setPixelSize(clamped);
    m_fallbackFamilies.clear();
    m_fallbackCandidates.clear();
    measureCells();
    ++m_fontRevision;
    markAllRowsDirty();
    applySizeToSession();
    emit fontChanged();
    update();
}

void TerminalItem::setLineHeight(qreal factor)
{
    const qreal clamped = qBound(0.8, factor, 3.0);
    if (qFuzzyCompare(m_lineHeight, clamped))
        return;
    m_lineHeight = clamped;
    measureCells();
    ++m_fontRevision;
    markAllRowsDirty();
    applySizeToSession();
    emit fontChanged();
    update();
}

void TerminalItem::setFontFamily(const QString& family)
{
    const QString trimmed = family.trimmed();
    if (m_fontFamily == trimmed)
        return;
    m_fontFamily = trimmed;
    if (trimmed.isEmpty() || bundledMonoFamilies().contains(trimmed))
        m_font.setFamilies(bundledMonoFamilies());
    else
        // A chosen family still gets the icon face behind it: a prompt's
        // private-use glyphs are almost never in an ordinary mono, and a cell
        // that cannot be drawn is worse than one drawn from a fallback.
        m_font.setFamilies({ trimmed, QStringLiteral("Symbols Nerd Font Mono") });
    m_fallbackFamilies.clear();
    m_fallbackCandidates.clear();
    measureCells();
    ++m_fontRevision;
    markAllRowsDirty();
    applySizeToSession();
    emit fontChanged();
    update();
}

void TerminalItem::measureCells()
{
    m_primaryMetrics = QFontMetricsF(m_font);
    m_primaryRawFont = QRawFont::fromFont(m_font);
    m_primaryFixedPitch = QFontInfo(m_font).fixedPitch();
    m_primaryGlyphs.clear();
    const QFontMetricsF& metrics = m_primaryMetrics;
    m_cellWidth = qMax(1.0, metrics.horizontalAdvance(QLatin1Char('M')));
    m_cellHeight = qMax(1.0, metrics.lineSpacing() * m_lineHeight);
    m_ascent = metrics.ascent();
    m_descent = metrics.descent();
}

void TerminalItem::applySizeToSession()
{
    if (m_cellWidth <= 0.0 || m_cellHeight <= 0.0)
        measureCells();
    const int cols = qMax(1, int(width() / m_cellWidth));
    const int rows = qMax(1, int(height() / m_cellHeight));
    if (cols == m_lastCols && rows == m_lastRows)
        return;
    m_lastCols = cols;
    m_lastRows = rows;
    emit gridSizeChanged();
    if (m_session) {
        QMetaObject::invokeMethod(m_session.data(), "resize", Q_ARG(int, cols), Q_ARG(int, rows));
    }
}

void TerminalItem::refresh()
{
    // Output wakes can outpace the compositor. Pulling and decoding a frame on
    // every delivered wake keeps the GUI thread busy for the whole burst, so
    // cap the pull at one per frame and let the trailing wake draw the final
    // state instead of dropping it.
    constexpr qint64 FrameMs = 16;
    if (m_lastRefresh.isValid()) {
        const qint64 since = m_lastRefresh.elapsed();
        if (since < FrameMs) {
            if (!m_refreshQueued) {
                m_refreshQueued = true;
                QTimer::singleShot(int(FrameMs - since), Qt::PreciseTimer, this, [this] {
                    m_refreshQueued = false;
                    refresh();
                });
            }
            return;
        }
    }
    m_lastRefresh.restart();

    if (!m_session) {
        m_hasFrame = false;
        m_cells.clear();
        m_cols = 0;
        m_rows = 0;
        m_historySize = 0;
        m_displayOffset = 0;
        m_searchRects.clear();
        m_allRowsDirty = true;
        m_rowDirty.clear();
        clearSelection();
        update();
        return;
    }

    pullSearchRects();

    QList<quint8> frame;
    const char* method = m_hasFrame ? "snapshot" : "snapshotFull";
    bool pulled = QMetaObject::invokeMethod(m_session.data(), method,
                                            Q_RETURN_ARG(QList<quint8>, frame),
                                            Q_ARG(bool, m_dark));
    if (pulled && !decodeFrame(frame)) {
        if (m_hasFrame) {
            // A partial/shift frame arrived against stale dimensions; retry full.
            pulled = QMetaObject::invokeMethod(m_session.data(), "snapshotFull",
                                               Q_RETURN_ARG(QList<quint8>, frame),
                                               Q_ARG(bool, m_dark));
        }
        if (!pulled || !decodeFrame(frame)) {
            m_hasFrame = false;
            m_cells.clear();
            m_cols = 0;
            m_rows = 0;
            m_historySize = 0;
            m_displayOffset = 0;
            m_cursorVisible = false;
            m_allRowsDirty = true;
            m_rowDirty.clear();
            clearSelection();
        }
    } else if (!pulled) {
        m_hasFrame = false;
        m_cells.clear();
        m_cols = 0;
        m_rows = 0;
        m_historySize = 0;
        m_displayOffset = 0;
        m_cursorVisible = false;
        m_allRowsDirty = true;
        m_rowDirty.clear();
        clearSelection();
    }
    // Full and shift frames mark every row; dirty-row patches mark only the
    // rows they carry, so the scene graph rebuilds just those row geometries.
    update();
}

/// The session's `searchRects` payload: `u16 count`, then per rectangle
/// `row`/`column`/`columns` as `u16` each, little endian. An empty payload
/// (no session, no search) clears the highlights.
void TerminalItem::pullSearchRects()
{
    m_searchRects.clear();
    QList<quint8> payload;
    if (!QMetaObject::invokeMethod(m_session.data(), "searchRects",
                                   Q_RETURN_ARG(QList<quint8>, payload))
        || payload.size() < 2) {
        return;
    }
    const auto* data = reinterpret_cast<const uchar*>(payload.constData());
    const int count = readU16(data);
    if (payload.size() < 2 + qsizetype(count) * 6)
        return;
    m_searchRects.reserve(count);
    for (int index = 0; index < count; ++index) {
        const uchar* rect = data + 2 + index * 6;
        m_searchRects.append(SearchRect{ readU16(rect), readU16(rect + 2), readU16(rect + 4) });
    }
}

bool TerminalItem::decodeFrame(const QList<quint8>& frame)
{
    if (frame.size() < FrameHeader)
        return false;
    const auto* data = reinterpret_cast<const uchar*>(frame.constData());
    if (std::memcmp(data, "DAET", 4) != 0 || data[4] != 3)
        return false;

    const int cols = readU16(data + 5);
    const int rows = readU16(data + 7);
    if (cols <= 0 || rows <= 0 || cols > 4096 || rows > 4096)
        return false;
    const int kind = data[23];
    const int count = readU16(data + 24);

    if (kind == 1) {
        // Shift frame: the viewport scrolled up `count` lines and the
        // `count` rows that follow are the new bottom lines, top to bottom.
        const qsizetype expected =
            qsizetype(FrameHeader) + qsizetype(count) * cols * FrameCell;
        if (count <= 0 || count >= rows || frame.size() < expected)
            return false;
        if (cols != m_cols || rows != m_rows || !m_hasFrame)
            return false; // the shadow grid cannot be moved at new dimensions
        const qsizetype grid = qsizetype(cols) * rows;
        std::memmove(m_cells.data(), m_cells.data() + qsizetype(count) * cols,
                     (grid - qsizetype(count) * cols) * sizeof(TerminalCell));
        const uchar* cell = data + FrameHeader;
        TerminalCell* target = m_cells.data() + grid - qsizetype(count) * cols;
        for (int index = 0; index < count * cols; ++index) {
            target[index].ch = readU32(cell);
            target[index].fg = readU32(cell + 4);
            target[index].bg = readU32(cell + 8);
            target[index].flags = cell[12];
            cell += FrameCell;
        }
        markAllRowsDirty();
        clearSelection();
    } else if (kind == 2) {
        // Dirty-row patch: `count` rows, each `u16 row` + `cols` cells.
        const qsizetype rowStride = 2 + qsizetype(cols) * FrameCell;
        const qsizetype expected = qsizetype(FrameHeader) + qsizetype(count) * rowStride;
        if (cols != m_cols || rows != m_rows || !m_hasFrame || frame.size() < expected)
            return false;
        const uchar* cursor = data + FrameHeader;
        for (int r = 0; r < count; ++r) {
            const int rowIndex = readU16(cursor);
            cursor += 2;
            if (rowIndex >= rows)
                return false;
            TerminalCell* target = m_cells.data() + qsizetype(rowIndex) * cols;
            for (int c = 0; c < cols; ++c) {
                target[c].ch = readU32(cursor);
                target[c].fg = readU32(cursor + 4);
                target[c].bg = readU32(cursor + 8);
                target[c].flags = cursor[12];
                cursor += FrameCell;
            }
            markRowDirty(rowIndex);
        }
    } else {
        if (kind != 0 || count != 0)
            return false;
        if (frame.size() < FrameHeader + qsizetype(cols) * rows * FrameCell)
            return false;
        if (cols != m_cols || rows != m_rows)
            clearSelection();
        m_cols = cols;
        m_rows = rows;
        m_cells.resize(qsizetype(cols) * rows);
        const uchar* cell = data + FrameHeader;
        for (int index = 0; index < cols * rows; ++index) {
            TerminalCell& target = m_cells[index];
            target.ch = readU32(cell);
            target.fg = readU32(cell + 4);
            target.bg = readU32(cell + 8);
            target.flags = cell[12];
            cell += FrameCell;
        }
        markAllRowsDirty();
    }

    m_cursorCol = readU16(data + 9);
    m_cursorRow = readU16(data + 11);
    m_cursorVisible = data[13] != 0;
    m_cursorShape = data[14];
    m_displayOffset = readU32(data + 15);
    m_historySize = readU32(data + 19);

    m_hasFrame = true;
    return true;
}


void TerminalItem::markAllRowsDirty()
{
    m_allRowsDirty = true;
    if (m_rowDirty.size() != m_rows)
        m_rowDirty.resize(m_rows);
    m_rowDirty.fill(1);
}

void TerminalItem::markRowDirty(int row)
{
    if (row < 0 || row >= m_rows)
        return;
    if (m_rowDirty.size() != m_rows)
        m_rowDirty.resize(m_rows);
    m_rowDirty[row] = 1;
}

QSGNode* TerminalItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData*)
{
    QQuickWindow* quickWindow = window();
    if (!quickWindow)
        return oldNode;
    QSGNode* root = oldNode;
    if (!root) {
        root = new QSGNode;
        if (m_render)
            releaseResources();
    }
    if (!m_render) {
        m_render = std::make_unique<TerminalRenderState>();
        m_render->create(root);
    }
    m_render->sync(*this, *quickWindow, root);
    return root;
}

void TerminalItem::releaseResources()
{
    if (!m_render)
        return;
    if (m_render->glyphTexture) {
        delete m_render->glyphTexture;
        m_render->glyphTexture = nullptr;
    }
    if (m_render->glyphMaterial) {
        delete m_render->glyphMaterial;
        m_render->glyphMaterial = nullptr;
    }
    m_render.reset();
}

TerminalItem::~TerminalItem()
{
    if (m_render)
        releaseResources();
}

QFont TerminalItem::glyphFont(quint8 flags, const QString& family) const
{
    QFont font = m_font;
    const bool bold = (flags & FlagBold) != 0;
    font.setBold(bold);
    font.setItalic((flags & FlagItalic) != 0);
    font.setVariableAxis(QFont::Tag("wght"), bold ? 700.0f : 400.0f);
    if (!family.isEmpty())
        font.setFamilies({ family });
    return font;
}

void TerminalItem::keyPressEvent(QKeyEvent* event)
{
    if (!m_session) {
        QQuickItem::keyPressEvent(event);
        return;
    }

    const int key = event->key();
    const Qt::KeyboardModifiers modifiers = event->modifiers();
    const bool control = modifiers.testFlag(Qt::ControlModifier);
    const bool meta = modifiers.testFlag(Qt::MetaModifier);
    const bool alt = modifiers.testFlag(Qt::AltModifier);
    const bool shift = modifiers.testFlag(Qt::ShiftModifier);

    // The panel's find bar owns Ctrl+F; a terminal has no use for the
    // form-feed byte the shell would otherwise see.
    if (control && !alt && key == Qt::Key_F) {
        emit searchRequested();
        event->accept();
        return;
    }

    // A selection turns Ctrl+C into copy, the way Windows Terminal behaves;
    // without one it stays the interrupt byte below.
    if ((control && !alt && key == Qt::Key_C) || (meta && key == Qt::Key_C)
        || (control && key == Qt::Key_Insert)) {
        if (hasSelection()) {
            copySelection();
            event->accept();
            return;
        }
    }
    if (((control || meta) && key == Qt::Key_V) || (control && shift && key == Qt::Key_V)
        || (shift && key == Qt::Key_Insert)) {
        paste();
        event->accept();
        return;
    }
    // Any other key starts a fresh command; a highlight left from copying
    // would otherwise keep painting over the output that follows. Modifier
    // presses arrive as their own key events, and clearing on the Ctrl of
    // Ctrl+C would eat the selection before the C that copies it.
    const bool modifierKey = key == Qt::Key_Shift || key == Qt::Key_Control
        || key == Qt::Key_Alt || key == Qt::Key_Meta || key == Qt::Key_AltGr
        || key == Qt::Key_CapsLock || key == Qt::Key_NumLock;
    if (!modifierKey && hasSelection()) {
        clearSelection();
        update();
    }
    if (meta) {
        // Super/Command combinations belong to the shell UI.
        event->ignore();
        return;
    }

    const int action = event->isAutoRepeat() ? 2 : 1; // REPEAT : PRESS
    if (sendKeyEvent(action, event)) {
        event->accept();
        return;
    }
    if (!modifierKey)
        event->ignore();
    else
        event->accept();
}

void TerminalItem::keyReleaseEvent(QKeyEvent* event)
{
    if (!m_session || event->modifiers().testFlag(Qt::MetaModifier)) {
        QQuickItem::keyReleaseEvent(event);
        return;
    }
    if (sendKeyEvent(0, event)) { // RELEASE
        event->accept();
        return;
    }
    QQuickItem::keyReleaseEvent(event);
}

void TerminalItem::inputMethodEvent(QInputMethodEvent* event)
{
    if (!event->commitString().isEmpty())
        sendText(event->commitString());
    m_preedit = event->preeditString();
    update();
    event->accept();
}

QVariant TerminalItem::inputMethodQuery(Qt::InputMethodQuery query) const
{
    switch (query) {
    case Qt::ImCursorRectangle:
        return QRectF(m_cursorCol * m_cellWidth, m_cursorRow * m_cellHeight, m_cellWidth,
                      m_cellHeight);
    case Qt::ImEnabled:
        return true;
    case Qt::ImHints:
        return int(Qt::ImhNoPredictiveText);
    default:
        return QQuickItem::inputMethodQuery(query);
    }
}

void TerminalItem::wheelEvent(QWheelEvent* event)
{
    const int steps = event->angleDelta().y() / 120;
    if (steps == 0 || !m_session) {
        event->ignore();
        return;
    }
    if (!event->modifiers().testFlag(Qt::ShiftModifier) && isMouseTracking()) {
        const int button = steps > 0 ? 4 : 5;
        const int count = qAbs(steps);
        for (int i = 0; i < count; ++i) {
            sendMouseEvent(0, button, event->modifiers(), event->position(), false);
        }
        event->accept();
        return;
    }
    // The session decides: on the alternate screen (vim, less) the wheel
    // becomes arrow keys for the program; on the primary screen it walks
    // the scrollback.
    QMetaObject::invokeMethod(m_session.data(), "wheelScroll", Q_ARG(int, steps * 3));
    event->accept();
}

void TerminalItem::mousePressEvent(QMouseEvent* event)
{
    forceActiveFocus();
    if (!m_hasFrame) {
        event->accept();
        return;
    }

    // A Ctrl+Click opens the path under the pointer instead of selecting.
    if (event->button() == Qt::LeftButton && event->modifiers().testFlag(Qt::ControlModifier)) {
        openLinkAt(event->position());
        event->accept();
        return;
    }
    const QPointF position = event->position();
    if (event->button() == Qt::LeftButton && scrollbarVisible()
        && scrollbarTrack().adjusted(-ScrollbarMargin, 0.0, ScrollbarMargin, 0.0)
               .contains(position)) {
        const QRectF thumb = scrollbarThumb();
        m_scrollbarDrag = true;
        m_scrollbarGrabOffset = thumb.contains(position) ? position.y() - thumb.top()
                                                         : thumb.height() / 2.0;
        updateScrollbarDrag(position);
        event->accept();
        return;
    }
    if (!event->modifiers().testFlag(Qt::ShiftModifier) && isMouseTracking()) {
        const int button = ghosttyMouseButton(event->button());
        if (button >= 0) {
            sendMouseEvent(0, button, event->modifiers(), position,
                           event->buttons() != Qt::NoButton);
        }
        event->accept();
        return;
    }
    if (event->button() != Qt::LeftButton) {
        event->accept();
        return;
    }
    m_selecting = true;
    m_hasSelection = false;
    m_selAnchorRow = qBound(0, int(position.y() / m_cellHeight), m_rows - 1);
    m_selAnchorColumn = qBound(0, int(position.x() / m_cellWidth), m_cols - 1);
    m_selHeadRow = m_selAnchorRow;
    m_selHeadColumn = m_selAnchorColumn;
    update();
    event->accept();
}

/// Ctrl+Click opens the path or URL under the pointer. The match happens
/// on click, never per frame, so a pathological line costs nothing until
/// the user actually points at it. `path:line:col`, `path:line` and
/// `http(s)://` URLs are recognized; a relative path is resolved by the
/// QML side against the session's reported directory.
void TerminalItem::openLinkAt(const QPointF& position)
{
    const int row = qBound(0, int(position.y() / m_cellHeight), m_rows - 1);
    const int column = qBound(0, int(position.x() / m_cellWidth), m_cols - 1);

    QString text;
    text.reserve(m_cols);
    for (int x = 0; x < m_cols; ++x) {
        const TerminalCell& cell = cellAt(row, x);
        text.append(cell.ch == 0 ? QChar(u' ') : character(cell.ch));
    }

    static const QRegularExpression pattern(
        QStringLiteral("\\b(?:https?://[^\\s]+"
                       "|(?:[A-Za-z]:)?[\\w .~/\\\\-]*[\\w./\\\\-]+"
                       "(?:\\.[A-Za-z0-9]{1,5}[/\\\\]?)?)"
                       "(?::(\\d+)(?::(\\d+))?)?"),
        QRegularExpression::UseUnicodePropertiesOption);

    for (QRegularExpressionMatchIterator it = pattern.globalMatch(text); it.hasNext();) {
        const QRegularExpressionMatch match = it.next();
        if (column < match.capturedStart() || column > match.capturedEnd())
            continue;
        const QString target = match.captured(0).trimmed();
        if (target.isEmpty())
            return;
        emit linkActivated(target, match.captured(1).toInt(), match.captured(2).toInt());
        return;
    }
}

void TerminalItem::mouseMoveEvent(QMouseEvent* event)
{
    if (m_scrollbarDrag) {
        updateScrollbarDrag(event->position());
        event->accept();
        return;
    }
    if (m_selecting) {
        extendSelection(qBound(0, int(event->position().y() / m_cellHeight), m_rows - 1),
                        qBound(0, int(event->position().x() / m_cellWidth), m_cols - 1));
        event->accept();
        return;
    }
    if (!event->modifiers().testFlag(Qt::ShiftModifier) && isMouseTracking()) {
        int button = -1;
        if (event->buttons().testFlag(Qt::LeftButton))
            button = 1;
        else if (event->buttons().testFlag(Qt::RightButton))
            button = 2;
        else if (event->buttons().testFlag(Qt::MiddleButton))
            button = 3;
        sendMouseEvent(2, button, event->modifiers(), event->position(),
                       event->buttons() != Qt::NoButton);
        event->accept();
        return;
    }
    QQuickItem::mouseMoveEvent(event);
}

void TerminalItem::mouseReleaseEvent(QMouseEvent* event)
{
    if (m_scrollbarDrag) {
        m_scrollbarDrag = false;
        update();
        event->accept();
        return;
    }
    if (m_selecting) {
        m_selecting = false;
        // A click that never moved is not a selection; it is the gesture that
        // dismisses the previous one.
        if (m_selAnchorRow == m_selHeadRow && m_selAnchorColumn == m_selHeadColumn)
            clearSelection();
        // copyOnSelect: the gesture that made the selection is the one
        // that copies it, no Ctrl+C required.
        if (m_copyOnSelect && hasSelection())
            copySelection();
        update();
        event->accept();
        return;
    }
    if (!event->modifiers().testFlag(Qt::ShiftModifier) && isMouseTracking()) {
        const int button = ghosttyMouseButton(event->button());
        if (button >= 0) {
            sendMouseEvent(1, button, event->modifiers(), event->position(),
                           event->buttons() != Qt::NoButton);
        }
        event->accept();
        return;
    }
    QQuickItem::mouseReleaseEvent(event);
}

void TerminalItem::mouseDoubleClickEvent(QMouseEvent* event)
{
    if (event->button() == Qt::LeftButton && m_hasFrame
        && (event->modifiers().testFlag(Qt::ShiftModifier) || !isMouseTracking())) {
        selectWordAt(qBound(0, int(event->position().y() / m_cellHeight), m_rows - 1),
                     qBound(0, int(event->position().x() / m_cellWidth), m_cols - 1));
        event->accept();
        return;
    }
    QQuickItem::mouseDoubleClickEvent(event);
}

void TerminalItem::hoverMoveEvent(QHoverEvent* event)
{
    if (m_session && m_hasFrame && !event->modifiers().testFlag(Qt::ShiftModifier)
        && isMouseTracking()) {
        sendMouseEvent(2, -1, event->modifiers(), event->position(), false);
    }
    QQuickItem::hoverMoveEvent(event);
}

void TerminalItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    measureCells();
    applySizeToSession();
    update();
}

void TerminalItem::focusInEvent(QFocusEvent* event)
{
    QQuickItem::focusInEvent(event);
    QGuiApplication::inputMethod()->update(Qt::ImQueryAll);
    if (m_session)
        QMetaObject::invokeMethod(m_session.data(), "sendFocus", Q_ARG(bool, true));
}

void TerminalItem::focusOutEvent(QFocusEvent* event)
{
    QQuickItem::focusOutEvent(event);
    m_preedit.clear();
    if (m_session)
        QMetaObject::invokeMethod(m_session.data(), "sendFocus", Q_ARG(bool, false));
    update();
}

void TerminalItem::sendBytes(const QByteArray& bytes)
{
    if (!m_session || bytes.isEmpty())
        return;
    QList<quint8> payload;
    payload.reserve(bytes.size());
    for (char byte : bytes)
        payload.append(static_cast<quint8>(byte));
    QMetaObject::invokeMethod(m_session.data(), "writeBytes", Q_ARG(QList<quint8>, payload));
}

void TerminalItem::sendText(const QString& text)
{
    if (!m_session || text.isEmpty())
        return;
    QMetaObject::invokeMethod(m_session.data(), "write", Q_ARG(QString, text));
}

bool TerminalItem::sendKeyEvent(int action, QKeyEvent* event)
{
    if (!m_session)
        return false;
    const Qt::KeyboardModifiers modifiers = event->modifiers();
    int ghosttyKey = 0;
    quint32 unshifted = 0;
    mapQtKey(event->key(), modifiers, ghosttyKey, unshifted);
    const QString text = printableKeyText(event, modifiers);
    if (ghosttyKey == 0 && text.isEmpty())
        return false;
    const int mods = ghosttyMods(modifiers);
    const int consumedMods = (!modifiers.testFlag(Qt::ControlModifier)
                              && !modifiers.testFlag(Qt::AltModifier)
                              && modifiers.testFlag(Qt::ShiftModifier) && !text.isEmpty())
        ? (1 << 0)
        : 0;
    // win32-input-mode data: what Windows itself reported for this key, so
    // the encoder's records match conhost on every layout (VK_PROCESSKEY
    // included). Windows only — elsewhere the zeros let the encoder derive
    // the values, and mode 9001 cannot be set by a Unix program's output
    // unless it asked for the records. The scan code is the low byte only;
    // `extended` carries the E0 prefix Qt folds into the high byte on some
    // paths, with the VK identity as fallback.
    int win32Vk = 0;
    int win32Scan = 0;
    bool win32Extended = false;
    bool win32HasChar = false;
    int win32Char = 0;
#if defined(Q_OS_WIN32)
    const quint32 virtualKey = event->nativeVirtualKey();
    const quint32 nativeScan = event->nativeScanCode();
    win32Vk = int(virtualKey & 0xFFFF);
    win32Scan = int(nativeScan & 0xFF);
    win32Extended = (nativeScan & 0xFF00) != 0 || win32ExtendedKey(virtualKey, modifiers);
    if (!text.isEmpty()) {
        win32Char = int(text.at(0).unicode());
        win32HasChar = true;
        m_win32ReleaseChars[event->key()] = quint16(win32Char);
    } else if (action == 0) {
        // Releases carry no text of their own; Windows repeats the press's
        // character, so replay the cached one and drop it.
        const auto it = m_win32ReleaseChars.find(event->key());
        if (it != m_win32ReleaseChars.end()) {
            win32Char = int(it.value());
            win32HasChar = true;
            m_win32ReleaseChars.erase(it);
        }
    }
#endif
    bool sent = false;
    QMetaObject::invokeMethod(m_session.data(), "sendKey", Q_RETURN_ARG(bool, sent),
                              Q_ARG(int, action), Q_ARG(int, ghosttyKey), Q_ARG(int, mods),
                              Q_ARG(int, int(unshifted)), Q_ARG(int, consumedMods),
                              Q_ARG(QString, text), Q_ARG(bool, false), Q_ARG(int, win32Vk),
                              Q_ARG(int, win32Scan), Q_ARG(bool, win32Extended),
                              Q_ARG(bool, win32HasChar), Q_ARG(int, win32Char));
    return sent;
}

bool TerminalItem::sendMouseEvent(int action, int button, Qt::KeyboardModifiers modifiers,
                                  const QPointF& position, bool anyPressed)
{
    if (!m_session)
        return false;
    bool sent = false;
    QMetaObject::invokeMethod(
        m_session.data(), "sendMouse", Q_RETURN_ARG(bool, sent), Q_ARG(int, action),
        Q_ARG(int, button), Q_ARG(int, ghosttyMods(modifiers)), Q_ARG(double, position.x()),
        Q_ARG(double, position.y()), Q_ARG(int, qMax(1, int(qRound(width())))),
        Q_ARG(int, qMax(1, int(qRound(height())))), Q_ARG(int, qMax(1, int(qRound(m_cellWidth)))),
        Q_ARG(int, qMax(1, int(qRound(m_cellHeight)))), Q_ARG(bool, anyPressed));
    return sent;
}

bool TerminalItem::isMouseTracking() const
{
    if (!m_session)
        return false;
    bool tracking = false;
    QMetaObject::invokeMethod(m_session.data(), "mouseTracking",
                              Q_RETURN_ARG(bool, tracking));
    return tracking;
}

void TerminalItem::paste()
{
    const QString text = QGuiApplication::clipboard()->text();
    if (text.isEmpty())
        return;
    // The session encodes the paste the way the running program asked for
    // it: bracketed when it enabled mode 2004, so a vim or tmux sees one
    // paste instead of a run of Enters; otherwise newlines become carriage
    // returns.
    QMetaObject::invokeMethod(m_session.data(), "pasteText", Q_ARG(QString, text));
}

void TerminalItem::selectionBounds(int& firstRow, int& firstColumn, int& lastRow,
                                   int& lastColumn) const
{
    if (m_selAnchorRow < m_selHeadRow
        || (m_selAnchorRow == m_selHeadRow && m_selAnchorColumn <= m_selHeadColumn)) {
        firstRow = m_selAnchorRow;
        firstColumn = m_selAnchorColumn;
        lastRow = m_selHeadRow;
        lastColumn = m_selHeadColumn;
    } else {
        firstRow = m_selHeadRow;
        firstColumn = m_selHeadColumn;
        lastRow = m_selAnchorRow;
        lastColumn = m_selAnchorColumn;
    }
}

void TerminalItem::clearSelection()
{
    m_hasSelection = false;
    m_selecting = false;
}

void TerminalItem::extendSelection(int row, int column)
{
    m_selHeadRow = row;
    m_selHeadColumn = column;
    m_hasSelection = true;
    update();
}

void TerminalItem::selectWordAt(int row, int column)
{
    int start = column;
    int end = column;
    if (wordCharacter(cellAt(row, column).ch)) {
        while (start > 0 && wordCharacter(cellAt(row, start - 1).ch))
            --start;
        while (end + 1 < m_cols && wordCharacter(cellAt(row, end + 1).ch))
            ++end;
    }
    m_selAnchorRow = row;
    m_selAnchorColumn = start;
    m_selHeadRow = row;
    m_selHeadColumn = end;
    m_hasSelection = true;
    update();
}

QString TerminalItem::selectedText() const
{
    if (!m_hasSelection)
        return QString();
    int firstRow, firstColumn, lastRow, lastColumn;
    selectionBounds(firstRow, firstColumn, lastRow, lastColumn);
    firstRow = qMax(0, firstRow);
    lastRow = qMin(lastRow, m_rows - 1);
    if (lastRow < firstRow)
        return QString();
    firstColumn = qBound(0, firstColumn, m_cols - 1);
    lastColumn = qBound(0, lastColumn, m_cols - 1);

    QStringList lines;
    for (int row = firstRow; row <= lastRow; ++row) {
        const int start = row == firstRow ? firstColumn : 0;
        const int end = row == lastRow ? lastColumn : m_cols - 1;
        QString line;
        for (int column = start; column <= end; ++column) {
            const TerminalCell& cell = cellAt(row, column);
            if (cell.flags & FlagSpacer)
                continue;
            line.append(character(cell.ch));
        }
        while (line.endsWith(QLatin1Char(' ')))
            line.chop(1);
        lines.append(line);
    }
    return lines.join(QLatin1Char('\n'));
}

void TerminalItem::copySelection()
{
    const QString text = selectedText();
    if (!text.isEmpty())
        QGuiApplication::clipboard()->setText(text);
}

bool TerminalItem::scrollbarVisible() const
{
    return m_historySize > 0 && m_rows > 0 && m_cols > 0;
}

QRectF TerminalItem::scrollbarTrack() const
{
    return QRectF(width() - ScrollbarWidth - ScrollbarMargin, ScrollbarMargin, ScrollbarWidth,
                  qMax(0.0, height() - 2.0 * ScrollbarMargin));
}

QRectF TerminalItem::scrollbarThumb() const
{
    const QRectF track = scrollbarTrack();
    if (m_historySize == 0 || m_rows <= 0 || track.height() <= 0.0)
        return QRectF();
    const qreal total = qreal(m_historySize) + qreal(m_rows);
    const qreal lower = qMin(ScrollbarMinThumb, track.height());
    const qreal height = qBound(lower, track.height() * qreal(m_rows) / total, track.height());
    const qreal maxTop = qMax(0.0, track.height() - height);
    const quint32 offset = qMin<quint32>(m_displayOffset, m_historySize);
    const qreal fraction = qreal(m_historySize - offset) / qreal(m_historySize);
    return QRectF(track.left(), track.top() + maxTop * fraction, track.width(), height);
}

void TerminalItem::scrollToOffset(int offset)
{
    if (!m_session)
        return;
    QMetaObject::invokeMethod(m_session.data(), "scrollTo", Q_ARG(int, offset));
}

void TerminalItem::updateScrollbarDrag(const QPointF& position)
{
    if (m_historySize == 0)
        return;
    const QRectF track = scrollbarTrack();
    const qreal height = scrollbarThumb().height();
    const qreal maxTop = qMax(0.0, track.height() - height);
    if (maxTop <= 0.0) {
        scrollToOffset(int(m_historySize));
        return;
    }
    const qreal top = qBound(track.top(), position.y() - m_scrollbarGrabOffset,
                             track.top() + maxTop);
    const qreal fraction = (top - track.top()) / maxTop;
    scrollToOffset(int(qRound((1.0 - fraction) * qreal(m_historySize))));
}

bool TerminalItem::privateUse(quint32 codepoint)
{
    return (codepoint >= 0xe000 && codepoint <= 0xf8ff)
        || (codepoint >= 0xf0000 && codepoint <= 0xffffd)
        || (codepoint >= 0x100000 && codepoint <= 0x10fffd);
}

bool TerminalItem::primaryGlyph(quint32 codepoint)
{
    if (!m_primaryFixedPitch || !m_primaryRawFont.isValid())
        return false;
    const auto cached = m_primaryGlyphs.constFind(codepoint);
    if (cached != m_primaryGlyphs.constEnd())
        return *cached;
    const bool supported = m_primaryRawFont.supportsCharacter(codepoint);
    m_primaryGlyphs.insert(codepoint, supported);
    return supported;
}

QString TerminalItem::fallbackFamily(quint32 codepoint)
{
    if (!privateUse(codepoint))
        return QString();
    const auto cached = m_fallbackFamilies.constFind(codepoint);
    if (cached != m_fallbackFamilies.constEnd())
        return *cached;

    QString family;
    if (!m_primaryMetrics.inFontUcs4(codepoint)) {
        if (m_fallbackCandidates.isEmpty()) {
            const QStringList installed = QFontDatabase::families();
            QStringList nerd;
            QStringList rest;
            for (const QString& name : installed) {
                if (name.contains(QLatin1String("Nerd"), Qt::CaseInsensitive))
                    nerd.append(name);
                else
                    rest.append(name);
            }
            m_fallbackCandidates = nerd + rest;
        }
        const QStringList primary = m_font.families();
        for (const QString& name : m_fallbackCandidates) {
            if (primary.contains(name))
                continue;
            QFont candidate(m_font);
            candidate.setFamilies({name});
            if (QFontMetricsF(candidate).inFontUcs4(codepoint)) {
                family = name;
                break;
            }
        }
    }
    m_fallbackFamilies.insert(codepoint, family);
    return family;
}

QColor TerminalItem::colour(QRgb argb) const
{
    return QColor::fromRgba(argb);
}

QFont TerminalItem::cellFont(quint8 flags, const QString& family) const
{
    QFont font = styleFont(flags);
    if (!family.isEmpty())
        font.setFamilies({family});
    return font;
}

QFont TerminalItem::styleFont(quint8 flags) const
{
    QFont font = m_font;
    const bool bold = (flags & FlagBold) != 0;
    font.setBold(bold);
    font.setItalic((flags & FlagItalic) != 0);
    font.setUnderline((flags & FlagUnderline) != 0);
    font.setStrikeOut((flags & FlagStrikeout) != 0);
    // The bundled face is a variable font: `wght` is where its real Bold
    // instance lives, and QFont::setBold only decides which instance a
    // non-variable custom family synthesises from.
    font.setVariableAxis(QFont::Tag("wght"), bold ? 700.0f : 400.0f);
    return font;
}

const TerminalCell& TerminalItem::cellAt(int row, int column) const
{
    static const TerminalCell empty;
    if (row < 0 || row >= m_rows || column < 0 || column >= m_cols)
        return empty;
    return m_cells[row * m_cols + column];
}

} // namespace dae_qt
