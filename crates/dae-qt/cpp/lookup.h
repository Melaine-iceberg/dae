// Shared window lookup by the QML `objectName`.
//
// The Rust bridge cannot name a QQuickWindow (cxx-qt-lib exposes no such
// type), so QML gives every window a stable objectName and the native half
// resolves it. Titles are not used: they are user-visible and may repeat.

#pragma once

#include <atomic>

#include <QGuiApplication>
#include <QMutex>
#include <QMutexLocker>
#include <QQuickWindow>
#include <QString>
#include <QWindow>

namespace dae_qt {

inline std::atomic<bool>& app_icon_dark_flag()
{
    static std::atomic<bool> dark{ false };
    return dark;
}

inline QMutex& pending_activation_token_mutex()
{
    static QMutex mutex;
    return mutex;
}

inline QString& pending_activation_token_storage()
{
    static QString token;
    return token;
}

inline void set_pending_activation_token(const QString& token)
{
    if (token.isEmpty())
        return;
    QMutexLocker locker(&pending_activation_token_mutex());
    pending_activation_token_storage() = token;
}

inline QString take_pending_activation_token()
{
    QMutexLocker locker(&pending_activation_token_mutex());
    QString token;
    token.swap(pending_activation_token_storage());
    return token;
}

inline QQuickWindow* find_window_by_token(const QString& token)
{
    if (token.isEmpty())
        return nullptr;
    for (QWindow* candidate : QGuiApplication::topLevelWindows()) {
        auto* quick = qobject_cast<QQuickWindow*>(candidate);
        if (quick && quick->objectName() == token)
            return quick;
    }
    return nullptr;
}

} // namespace dae_qt
