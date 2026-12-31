// The QML face of a forwarded launch, and the single-instance claim that must
// run before the engine is created.
//
// A macro guard rather than `#pragma once`: cxx-qt copies every moc'd header
// into the generated include tree, and `activation.cpp` reaches this file
// relatively while the generated wrapper includes that copy. `#pragma once`
// keys on the file, so it lets the second copy through and the class is
// redefined. The macro is the same in both copies and stops it.
#ifndef DAE_QT_ACTIVATION_H
#define DAE_QT_ACTIVATION_H

#include <QObject>
#include <QStringList>

#include "rust/cxx.h"

namespace dae_qt {

class ActivationServer;

/// Collects the directories named by a second launch.
///
/// A leading `open`, `reveal`, `select` or `properties` argument names the verb
/// instead of a path: `reveal` buffers `{directory, select}` pairs for QML to
/// show with the entry selected, `select` always targets the entry in its
/// parent, and `properties` also opens the inspector. Everything else keeps
/// the plain open-a-directory behaviour.
///
/// QML listens to `activated()` and pulls through `takePending()`. The pending
/// list is what makes a launch that arrives while the first window is still
/// being built survive; the signal alone would be emitted before QML connected.
class Activation final : public QObject
{
    Q_OBJECT

public:
    explicit Activation(QObject* parent = nullptr);

    /// Everything collected since the last call, oldest first.
    Q_INVOKABLE QStringList takePending();

    /// The `reveal` activations collected since the last call, as a JSON array
    /// of `{directory, select}` objects. Empty array when nothing is pending.
    Q_INVOKABLE QString takePendingReveals();

    /// The `--new-window` activations collected since the last call. Each entry
    /// is either a resolved directory path or empty string for the default path.
    Q_INVOKABLE QStringList takePendingNewWindows();

    /// Feeds a target the operating system opened for us rather than argv.
    ///
    /// macOS delivers Finder folders, documents and `dae://` URLs through
    /// `QFileOpenEvent`, not through the command line. The target goes through
    /// the same resolver as a forwarded argument, so a file becomes its parent
    /// directory and an unknown path is dropped.
    void forwardExternal(const QString& target);

    /// Queues a command line produced by the FileManager1 service.
    ///
    /// The D-Bus executor thread reaches this through `QMetaObject::invokeMethod`,
    /// so it runs on the thread that owns this object. It is public because the
    /// free C++ bridge function that receives the D-Bus call is not a friend.
    void enqueueExternal(const QStringList& args, const QString& workingDirectory)
    {
        enqueue(args, workingDirectory);
    }

signals:
    /// Emitted for every forwarded launch, including one that carried no
    /// openable path. QML then only brings the running window forward.
    void activated();

private:
    friend bool dae_qt_activation_claim();
    friend class ActivationServer;

    void enqueue(const QStringList& args, const QString& workingDirectory);
    void addPending(const QStringList& paths);
    void addPendingReveals(const QStringList& entries);
    void addPendingNewWindows(const QStringList& paths);

    QStringList m_pending;
    /// One JSON object per reveal target, kept as text so the QML side parses
    /// the whole batch once instead of the native side parsing it at all.
    QStringList m_pendingReveals;
    QStringList m_pendingNewWindows;
};

/// Claims the process-wide single-instance slot.
///
/// The first process installs the local server, makes this object available to
/// QML as `dae.activation/Activation`, and returns true. A later launch sends
/// its arguments to the owner and returns false, so `main` exits before
/// creating an engine or a window.
bool dae_qt_activation_claim();

/// The C++ half of the Rust bridge used by the FileManager1 service.
///
/// Implemented in `activation.cpp`; the declaration lives here because cxx
/// includes this header for the generated bridge.
void dae_qt_activation_enqueue(
    rust::Slice<const rust::String> args,
    rust::Str workingDirectory,
    rust::Str activationToken);

} // namespace dae_qt

#endif // DAE_QT_ACTIVATION_H
