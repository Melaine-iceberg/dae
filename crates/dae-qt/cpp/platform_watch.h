// Cross-platform appearance watcher installed by the Qt shell.
//
// Qt's QStyleHints follows the platform's light/dark preference on every
// supported desktop and emits `colorSchemeChanged`; the shell only has to turn
// that signal into the same Rust update the Windows registry watcher sends.

#ifndef DAE_QT_PLATFORM_WATCH_H
#define DAE_QT_PLATFORM_WATCH_H

namespace dae_qt {

/// Connects `QStyleHints::colorSchemeChanged` to `dae_qt_theme_changed`.
/// Calling it more than once is a no-op.
void dae_qt_install_theme_watcher();

/// Windows only: forwards `WM_SETTINGCHANGE` (`"ImmersiveColorSet"`) and
/// `WM_DWMCOLORIZATIONCOLORCHANGED` to Rust, which re-reads the accent and the
/// light/dark preference. The window's native filter calls this; it replaces
/// the two blocking `RegNotifyChangeKeyValue` watcher threads.
void notify_system_settings_changed();

/// Windows only: forwards a volume `WM_DEVICECHANGE` to Rust after debouncing
/// the burst one plug emits. The debounce timer lives here because the filter
/// needs the same Qt thread the window runs on.
void notify_volumes_changed();

/// Schedules a single-shot memory trim on the Qt GUI thread after `delay_ms`.
/// Subsequent calls reset the timer so bursts coalesce into one collection.
void dae_qt_schedule_memory_trim(int delay_ms);

} // namespace dae_qt

#endif // DAE_QT_PLATFORM_WATCH_H
