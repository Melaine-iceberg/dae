#include "platform_watch.h"

#include <QGuiApplication>
#include <QObject>
#include <QStyleHints>
#include <QTimer>

// Declares dae_qt_theme_changed, the Rust half of the bridge.
#include "dae-qt/src/workspace.rs.h"

namespace dae_qt {
namespace {

class ThemeWatcher final : public QObject
{
public:
    ThemeWatcher()
        : QObject(qApp)
    {
        QObject::connect(QGuiApplication::styleHints(),
                         &QStyleHints::colorSchemeChanged, this,
                         [](Qt::ColorScheme) { report(); });
        // The startup value is already read by Workspace; reporting once more
        // closes the gap between singleton construction and watcher install.
        report();
    }

private:
    static void report()
    {
        const Qt::ColorScheme scheme =
            QGuiApplication::styleHints()->colorScheme();
        if (scheme == Qt::ColorScheme::Unknown)
            return; // the platform has no preference; keep the current reading
        dae_qt_theme_changed(scheme == Qt::ColorScheme::Dark);
    }
};

} // namespace

void dae_qt_install_theme_watcher()
{
    static ThemeWatcher* watcher = nullptr;
    if (watcher == nullptr)
        watcher = new ThemeWatcher();
}

void notify_system_settings_changed()
{
    dae_qt_system_settings_changed();
}

void notify_volumes_changed()
{
    // One plug produces a burst of drive, volume and mount events; collapse
    // them into one re-list so the sidebar does not run several overlapping
    // disk probes whose results can land out of order. The timer lives on the
    // GUI thread the filter already runs on, so no cross-thread hop is needed.
    static QTimer* debounce = nullptr;
    if (debounce == nullptr) {
        debounce = new QTimer(qApp);
        debounce->setSingleShot(true);
        debounce->setInterval(350);
        QObject::connect(debounce, &QTimer::timeout, qApp,
                         [] { dae_qt_system_volumes_changed(); });
    }
    debounce->start();
}

} // namespace dae_qt
