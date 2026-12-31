#include "platform_watch.h"

#include <QGuiApplication>
#include <QObject>
#include <QStyleHints>
#include <QTimer>
#include <QWindow>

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
        QObject::connect(qGuiApp, &QGuiApplication::applicationStateChanged,
                         this, [](Qt::ApplicationState state) {
                             if (state == Qt::ApplicationHidden
                                 || state == Qt::ApplicationSuspended) {
                                 dae_qt_schedule_memory_trim(500);
                                 return;
                             }
                             if (state != Qt::ApplicationInactive)
                                 return;
                             const auto windows =
                                 QGuiApplication::topLevelWindows();
                             bool all_hidden_or_minimized = true;
                             for (QWindow* window : windows) {
                                 if (window->isVisible()
                                     && (window->windowStates()
                                         & Qt::WindowMinimized)
                                         == 0) {
                                     all_hidden_or_minimized = false;
                                     break;
                                 }
                             }
                             if (all_hidden_or_minimized)
                                 dae_qt_schedule_memory_trim(500);
                         });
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

void dae_qt_schedule_memory_trim(int delay_ms)
{
    if (qApp == nullptr)
        return;
    static QTimer* trim_timer = nullptr;
    if (trim_timer == nullptr) {
        trim_timer = new QTimer(qApp);
        trim_timer->setSingleShot(true);
        QObject::connect(trim_timer, &QTimer::timeout, qApp,
                         [] { dae_qt_run_memory_trim(); });
    }
    trim_timer->start(qMax(0, delay_ms));
}

} // namespace dae_qt
