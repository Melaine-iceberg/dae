// Native Windows IPreviewHandler host exposed to QML as `dae.m3/NativePreviewHost`.
//
// Explorer and PowerToys render PDF (WebView2 / Chromium PDFium), Office
// documents (Word / PowerPoint / Excel previewers), QOI, G-code, STL, etc.
// through out-of-process `IPreviewHandler` COM servers (`prevhost.exe` or the
// app's own `LocalServer32`). Hosting the exact same handler gives dae
// 1:1 ClearType vector sharpness, interactive text selection, Excel sheet tabs,
// native zoom and PowerPoint slide navigation without any bitmap resampling.
//
// Airspace safety: the child HWND is hidden whenever `active` is false,
// `occluded` is true (menus, dialogs, command palette, etc.), the item or
// window is hidden, or the handler is still initializing on the STA worker.
// On non-Windows platforms this item stays inert (`available == false`).

#ifndef DAE_QT_PREVIEW_HOST_H
#define DAE_QT_PREVIEW_HOST_H

#ifndef NOMINMAX
#define NOMINMAX
#endif

#include <QColor>
#include <QPointer>
#include <QQuickItem>
#include <QQuickWindow>
#include <QString>
#include <QTimer>

#include <atomic>
#include <memory>

namespace dae_qt {

class NativePreviewHost : public QQuickItem
{
    Q_OBJECT
    Q_PROPERTY(QString path READ path WRITE setPath NOTIFY pathChanged FINAL)
    Q_PROPERTY(bool active READ active WRITE setActive NOTIFY activeChanged FINAL)
    Q_PROPERTY(bool occluded READ occluded WRITE setOccluded NOTIFY occludedChanged FINAL)
    Q_PROPERTY(bool dark READ dark WRITE setDark NOTIFY darkChanged FINAL)
    Q_PROPERTY(QColor backgroundColor READ backgroundColor WRITE setBackgroundColor NOTIFY backgroundColorChanged FINAL)
    Q_PROPERTY(bool available READ available NOTIFY stateChanged FINAL)
    Q_PROPERTY(bool loading READ loading NOTIFY stateChanged FINAL)
    Q_PROPERTY(bool ready READ ready NOTIFY stateChanged FINAL)
    Q_PROPERTY(bool failed READ failed NOTIFY stateChanged FINAL)

public:
    explicit NativePreviewHost(QQuickItem* parent = nullptr);
    ~NativePreviewHost() override;

    QString path() const { return m_path; }
    void setPath(const QString& path);

    bool active() const { return m_active; }
    void setActive(bool active);

    bool occluded() const { return m_occluded; }
    void setOccluded(bool occluded);

    bool dark() const { return m_dark; }
    void setDark(bool dark);

    QColor backgroundColor() const { return m_backgroundColor; }
    void setBackgroundColor(const QColor& color);

    bool available() const { return m_available; }
    bool loading() const { return m_loading; }
    bool ready() const { return m_ready; }
    bool failed() const { return m_failed; }

    /// Returns true when `path` is a local file with a registered Windows
    /// `IPreviewHandler` suited for native hosting (PDF, Office, PowerToys
    /// formats like QOI/Gcode/STL, etc.). Text/code/Markdown and standard
    /// raster images stay on dae's built-in viewers.
    Q_INVOKABLE bool canPreview(const QString& path) const;

signals:
    void pathChanged();
    void activeChanged();
    void occludedChanged();
    void darkChanged();
    void backgroundColorChanged();
    void stateChanged();
    void escapePressed();
    void spacePressed();

protected:
    void componentComplete() override;
    void geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) override;
    void itemChange(ItemChange change, const ItemChangeData& value) override;

private:
    void scheduleReload();
    void syncGeometry();
    void syncVisibility();
    void setState(bool available, bool loading, bool ready, bool failed);
    void ensureHostWindow();
    void destroyHostWindow();
    void connectWindow(QQuickWindow* win);

    QString m_path;
    bool m_active = false;
    bool m_occluded = false;
    bool m_dark = true;
    QColor m_backgroundColor = QColor(0x1a, 0x1a, 0x1a);
    bool m_available = false;
    bool m_loading = false;
    bool m_ready = false;
    bool m_failed = false;

    std::atomic<quint64> m_generation{ 0 };
    QPointer<QQuickWindow> m_connectedWindow;
    QTimer m_geoTimer;

    struct PlatformState;
    std::unique_ptr<PlatformState> m_platform;
};

} // namespace dae_qt

#endif // DAE_QT_PREVIEW_HOST_H
