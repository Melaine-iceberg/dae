#include "activation.h"

#include "dae-qt/src/activation.rs.h"
#include "lookup.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDataStream>
#include <QDir>
#include <QFileOpenEvent>
#include <QLocalServer>
#include <QLocalSocket>
#include <QLockFile>
#include <QMetaObject>
#include <QSet>
#include <QStandardPaths>
#include <QThread>
#include <QUrl>
#include <QUuid>
#include <QtQml/qqml.h>

#include <limits>

#ifdef Q_OS_WIN
#  ifndef NOMINMAX
#    define NOMINMAX
#  endif
#  include <windows.h>
#endif

namespace dae_qt {

namespace {

constexpr int kMaxForwardedArgs = 32;
constexpr int kMaxPendingPaths = 64;
constexpr int kMaxPayloadBytes = 64 * 1024;
constexpr char kBufferProperty[] = "dae_activation_buffer";
constexpr char kFinishedProperty[] = "dae_activation_finished";

Activation* g_activation = nullptr;
QLockFile* g_lock = nullptr;
ActivationServer* g_server = nullptr;
bool g_claimed = false;

QString protocolMagic()
{
    return QStringLiteral("dae-qt-activation-v1");
}

/// A deterministic per-user key. `qHash` is salted per process in Qt 6, so it
/// cannot be used here; the digest of the home directory differs between users
/// and stays the same across launches.
QString instanceKey()
{
    const QByteArray digest = QCryptographicHash::hash(
        QDir::homePath().toUtf8(), QCryptographicHash::Sha256).toHex().left(12);
    return QStringLiteral("dae-qt-activation-%1").arg(QString::fromLatin1(digest));
}

QString runtimeDirectory()
{
#if defined(Q_OS_LINUX)
    const QString runtime = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation);
    if (!runtime.isEmpty() && QDir::isAbsolutePath(runtime)) {
        const QDir dir(runtime);
        if (dir.exists() || dir.mkpath(QStringLiteral(".")))
            return runtime;
    }
#endif
    QString directory = QStandardPaths::writableLocation(QStandardPaths::TempLocation);
    if (directory.isEmpty())
        directory = QDir::tempPath();
    return directory;
}

QString lockPath(const QString& key)
{
    return QDir(runtimeDirectory()).filePath(key + QStringLiteral(".lock"));
}

QString socketServerName(const QString& key)
{
#if defined(Q_OS_LINUX)
    const QString path = QDir(runtimeDirectory()).filePath(key + QStringLiteral(".sock"));
    // Leave margin below Linux's 108-byte sockaddr_un::sun_path limit.
    if (path.toUtf8().size() < 100)
        return path;
#endif
    return key;
}

/// The command line the owner should interpret: this executable is argv[0] and
/// every later launch starts with the next argument.
QStringList clientArguments()
{
    return QCoreApplication::arguments().mid(1, kMaxForwardedArgs);
}

QString readAndClearActivationToken()
{
#if defined(Q_OS_LINUX)
    QByteArray token = qgetenv("XDG_ACTIVATION_TOKEN");
    if (!token.isEmpty()) {
        qunsetenv("XDG_ACTIVATION_TOKEN");
        return QString::fromUtf8(token);
    }
    token = qgetenv("DESKTOP_STARTUP_ID");
    if (!token.isEmpty()) {
        qunsetenv("DESKTOP_STARTUP_ID");
        return QString::fromUtf8(token);
    }
#endif
    return QString();
}

QByteArray serialize(const QStringList& args, const QString& workingDirectory,
                     const QString& messageId, const QString& activationToken)
{
    QByteArray payload;
    QDataStream stream(&payload, QIODevice::WriteOnly);
    stream.setVersion(QDataStream::Qt_6_0);
    stream << protocolMagic() << workingDirectory << args << messageId << activationToken;
    return payload;
}

bool forwardToOwner(const QString& key, const QStringList& args,
                    const QString& workingDirectory, qint64 ownerPid)
{
#ifdef Q_OS_WIN
    // The owner did not receive the user's click, so Windows would otherwise
    // only flash its taskbar button. A secondary launch usually still has the
    // foreground permission it was started with; grant it to the owner before
    // it raises its window.
    if (ownerPid > 0 && static_cast<quint64>(ownerPid) <= std::numeric_limits<DWORD>::max())
        AllowSetForegroundWindow(static_cast<DWORD>(ownerPid));
#else
    Q_UNUSED(ownerPid);
#endif

    const QString messageId = QUuid::createUuid().toString(QUuid::WithoutBraces);
    const QString activationToken = readAndClearActivationToken();
    const QByteArray payload = serialize(args, workingDirectory, messageId, activationToken);
    if (payload.size() > kMaxPayloadBytes) {
        qWarning("dae: activation command line is too large to forward");
        return false;
    }

    // The owner's server has zero pipe buffers (Qt's Windows backend), so a
    // client that writes while the owner is still building its first frame can
    // lose the payload: the connection is dropped before the server reads it.
    // Retry until the write is known to have reached the owner. `written` is
    // the positive signal; a flush that already completed the write leaves
    // `bytesToWrite()` at zero while the connection is still up, which is the
    // same delivery. A dropped connection with neither is a loss.
    bool delivered = false;
    const QString serverName = socketServerName(key);
    for (int attempt = 0; attempt < 8 && !delivered; ++attempt) {
        QLocalSocket socket;
        // The owner may still be creating its server when the second process
        // starts, so retry for roughly one second before giving up.
        for (int connectAttempt = 0; connectAttempt < 40; ++connectAttempt) {
            socket.connectToServer(serverName, QIODevice::WriteOnly);
            if (socket.waitForConnected(30))
                break;
            socket.abort();
            QThread::msleep(20);
        }
        if (socket.state() != QLocalSocket::ConnectedState) {
            QThread::msleep(50);
            continue;
        }

        if (socket.write(payload) != payload.size()) {
            socket.abort();
            QThread::msleep(50);
            continue;
        }
        socket.flush();
        const bool written = socket.waitForBytesWritten(1000);
        const bool connected = socket.state() == QLocalSocket::ConnectedState;
        delivered = written || (connected && socket.bytesToWrite() == 0);
        socket.disconnectFromServer();
        if (socket.state() != QLocalSocket::UnconnectedState)
            socket.waitForDisconnected(300);
        if (!delivered)
            QThread::msleep(50);
    }

    if (!delivered)
        qWarning("dae: could not deliver the activation payload");
    return delivered;
}

} // namespace

/// The C++ half of the Rust bridge used by the FileManager1 service.
///
/// zbus dispatches on its own executor thread. Qt objects belong to the GUI
/// thread, so the strings are copied and the actual enqueue is posted as a
/// queued call; the pending lists are then mutated only on the owning thread.
void dae_qt_activation_enqueue(
    rust::Slice<const rust::String> args,
    rust::Str workingDirectory,
    rust::Str activationToken)
{
    if (!g_activation)
        return;

    QStringList list;
    list.reserve(static_cast<qsizetype>(args.size()));
    for (const auto& arg : args) {
        list.append(QString::fromUtf8(
            arg.data(), static_cast<qsizetype>(arg.size())));
    }
    const QString directory = QString::fromUtf8(
        workingDirectory.data(), static_cast<qsizetype>(workingDirectory.size()));
    const QString token = QString::fromUtf8(
        activationToken.data(), static_cast<qsizetype>(activationToken.size()));

    QMetaObject::invokeMethod(
        g_activation,
        [list, directory, token]() {
            if (!g_activation)
                return;
            if (!token.isEmpty())
                set_pending_activation_token(token);
            g_activation->enqueueExternal(list, directory);
        },
        Qt::QueuedConnection);
}

class ActivationServer final : public QObject
{
public:
    ActivationServer(Activation* sink, QObject* parent)
        : QObject(parent)
        , m_sink(sink)
        , m_server(new QLocalServer(this))
    {
        m_server->setSocketOptions(QLocalServer::UserAccessOption);
        QObject::connect(m_server, &QLocalServer::newConnection, this, [this]() {
            while (QLocalSocket* socket = m_server->nextPendingConnection())
                read(socket);
        });
    }

    bool listen(const QString& key)
    {
        // The lock says the previous owner is gone, so any socket still on disk
        // is stale and must not keep this process from listening.
        QLocalServer::removeServer(key);
        return m_server->listen(key);
    }

    void close() { m_server->close(); }

    /// A retried forward repeats the payload with the same id. The owner sees
    /// the first copy and drops the rest, so a retry cannot open a second
    /// window. An empty id is an older client, which is always accepted.
    bool acceptMessage(const QString& messageId)
    {
        if (messageId.isEmpty())
            return true;
        if (m_recentIds.contains(messageId))
            return false;
        if (m_recentIds.size() >= 64)
            m_recentIds.clear();
        m_recentIds.insert(messageId);
        return true;
    }

private:
    void read(QLocalSocket* socket)
    {
        socket->setProperty(kBufferProperty, QByteArray());
        socket->setProperty(kFinishedProperty, false);

        QObject::connect(socket, &QLocalSocket::readyRead, socket, [socket]() {
            QByteArray buffer = socket->property(kBufferProperty).toByteArray();
            buffer.append(socket->readAll());
            if (buffer.size() > kMaxPayloadBytes) {
                socket->setProperty(kBufferProperty, QByteArray());
                qWarning("dae: dropped an oversized activation payload");
                socket->abort();
                return;
            }
            socket->setProperty(kBufferProperty, buffer);
        });

        const auto finish = [this, socket]() {
            if (socket->property(kFinishedProperty).toBool())
                return;
            socket->setProperty(kFinishedProperty, true);

            QByteArray buffer = socket->property(kBufferProperty).toByteArray();
            buffer.append(socket->readAll());
            socket->deleteLater();

            if (buffer.isEmpty())
                return;

            QDataStream stream(buffer);
            stream.setVersion(QDataStream::Qt_6_0);
            QString magic;
            QString workingDirectory;
            QStringList args;
            stream >> magic >> workingDirectory >> args;
            if (stream.status() != QDataStream::Ok || magic != protocolMagic())
                return;
            // The id and activation token are appended after the fields an older
            // build reads, so an older client's payload simply ends here.
            QString messageId;
            stream >> messageId;
            if (stream.status() != QDataStream::Ok)
                messageId.clear();
            QString activationToken;
            if (stream.status() == QDataStream::Ok) {
                stream >> activationToken;
                if (stream.status() != QDataStream::Ok)
                    activationToken.clear();
            }
            if (!acceptMessage(messageId))
                return;
            if (!activationToken.isEmpty())
                set_pending_activation_token(activationToken);

            m_sink->enqueue(args.mid(0, kMaxForwardedArgs), workingDirectory);
        };

        QObject::connect(socket, &QLocalSocket::disconnected, this, finish);
        QObject::connect(
            socket, &QLocalSocket::errorOccurred, this,
            [socket, finish](QLocalSocket::LocalSocketError error) {
                if (error == QLocalSocket::PeerClosedError) {
                    finish();
                } else {
                    socket->deleteLater();
                }
            });
    }

    Activation* m_sink;
    QLocalServer* m_server;
    QSet<QString> m_recentIds;
};

Activation::Activation(QObject* parent)
    : QObject(parent)
{
}

QStringList Activation::takePending()
{
    QStringList pending;
    pending.swap(m_pending);
    return pending;
}

QString Activation::takePendingReveals()
{
    if (m_pendingReveals.isEmpty())
        return QStringLiteral("[]");
    const QString joined = m_pendingReveals.join(QLatin1Char(','));
    m_pendingReveals.clear();
    return QLatin1Char('[') + joined + QLatin1Char(']');
}

QStringList Activation::takePendingNewWindows()
{
    QStringList pending;
    pending.swap(m_pendingNewWindows);
    return pending;
}

void Activation::enqueue(const QStringList& args, const QString& workingDirectory)
{
    // The verb is part of the command line rather than the wire format, so a
    // launch from an older build — which forwards its argv unchanged — still
    // reaches the right pipeline.
    QStringList rest = args;
    bool newWindow = false;
    bool openHome = false;
    QStringList filtered;
    filtered.reserve(rest.size());
    for (const QString& arg : rest) {
        if (arg == QLatin1String("--new-window")) {
            newWindow = true;
            continue;
        }
        if (arg == QLatin1String("--home")) {
            openHome = true;
            continue;
        }
        // The D-Bus activation file starts dae with this marker. It has no
        // path meaning; the queued FileManager1 method call carries the target.
        if (arg == QLatin1String("--file-manager1")) {
            continue;
        }
        // The portal FileChooser activation file starts dae with this marker.
        // The queued D-Bus method call carries the picker request.
        if (arg == QLatin1String("--portal-chooser")) {
            continue;
        }
        filtered.append(arg);
    }
    rest = filtered;
    if (openHome && rest.isEmpty())
        rest.append(QDir::homePath());

    QString command = QStringLiteral("open");
    if (!rest.isEmpty()
        && (rest.first() == QLatin1String("open")
            || rest.first() == QLatin1String("reveal")
            || rest.first() == QLatin1String("select")
            || rest.first() == QLatin1String("properties"))) {
        command = rest.takeFirst();
    }

    rust::Vec<rust::String> rustArgs;
    rustArgs.reserve(static_cast<std::size_t>(rest.size()));
    for (const QString& arg : rest) {
        const QByteArray utf8 = arg.toUtf8();
        rustArgs.push_back(rust::String(utf8.constData(), static_cast<std::size_t>(utf8.size())));
    }
    const QByteArray wdUtf8 = workingDirectory.toUtf8();
    const rust::Str wdStr(wdUtf8.constData(), static_cast<std::size_t>(wdUtf8.size()));
    const rust::Slice<const rust::String> argSlice(rustArgs.data(), rustArgs.size());

    auto toQStringList = [](const rust::Vec<rust::String>& items) {
        QStringList list;
        list.reserve(static_cast<qsizetype>(items.size()));
        for (const auto& item : items) {
            list.append(QString::fromUtf8(item.data(), static_cast<qsizetype>(item.size())));
        }
        return list;
    };

    if (command == QLatin1String("reveal")) {
        addPendingReveals(toQStringList(dae_qt_activation_resolve_reveals(argSlice, wdStr)));
        emit activated();
        return;
    }

    if (command == QLatin1String("select") || command == QLatin1String("properties")) {
        const auto resolved = command == QLatin1String("select")
            ? dae_qt_activation_resolve_selects(argSlice, wdStr)
            : dae_qt_activation_resolve_properties(argSlice, wdStr);
        addPendingReveals(toQStringList(resolved));
        emit activated();
        return;
    }

    const QStringList paths = toQStringList(dae_qt_activation_resolve(argSlice, wdStr));
    if (newWindow) {
        if (paths.isEmpty())
            addPendingNewWindows(QStringList{ QString() });
        else
            addPendingNewWindows(paths);
        emit activated();
        return;
    }

    addPending(paths);
    emit activated();
}

void Activation::addPending(const QStringList& paths)
{
    for (const QString& path : paths) {
        if (m_pending.size() >= kMaxPendingPaths)
            break;
        if (!m_pending.contains(path))
            m_pending.append(path);
    }
}

void Activation::addPendingReveals(const QStringList& entries)
{
    for (const QString& entry : entries) {
        if (m_pendingReveals.size() >= kMaxPendingPaths)
            break;
        if (!m_pendingReveals.contains(entry))
            m_pendingReveals.append(entry);
    }
}

void Activation::addPendingNewWindows(const QStringList& paths)
{
    for (const QString& path : paths) {
        if (m_pendingNewWindows.size() >= kMaxPendingPaths)
            break;
        m_pendingNewWindows.append(path);
    }
}

void Activation::forwardExternal(const QString& target)
{
    if (target.isEmpty())
        return;
    // The same pipeline as a forwarded argv entry: relative targets resolve
    // against the launching process, files become their parent directory, and
    // anything that is not a local directory is dropped by the resolver.
    enqueue(QStringList{ target }, QDir::currentPath());
}

#ifdef Q_OS_MACOS

/// macOS sends Finder opens, document opens and `dae://` URLs as
/// `QFileOpenEvent` on the application object. They are not argv, so the
/// single-instance server never sees them; this filter turns the event's URL
/// into the same activation the socket path uses.
class FileOpenFilter final : public QObject
{
public:
    explicit FileOpenFilter(Activation* sink)
        : QObject(sink)
        , m_sink(sink)
    {
    }

protected:
    bool eventFilter(QObject*, QEvent* event) override
    {
        if (event->type() != QEvent::FileOpen)
            return false;

        const auto* open = static_cast<QFileOpenEvent*>(event);
        // A local file or folder becomes a plain path; a `dae://` URL keeps its
        // scheme so the resolver can parse `?path=` and the path forms.
        QString target = open->url().toLocalFile();
        if (target.isEmpty())
            target = open->file();
        if (target.isEmpty())
            target = open->url().toString();
        if (!target.isEmpty())
            m_sink->forwardExternal(target);
        return true;
    }

private:
    Activation* m_sink;
};

#endif // Q_OS_MACOS

bool dae_qt_activation_claim()
{
    if (g_claimed)
        return true;
    g_claimed = true;

    const QString key = instanceKey();
    auto* lock = new QLockFile(lockPath(key));
    if (!lock->tryLock(0)) {
        qint64 ownerPid = 0;
        QString ownerHost;
        QString ownerApp;
        const bool ownerKnown = lock->getLockInfo(&ownerPid, &ownerHost, &ownerApp);
        forwardToOwner(key, clientArguments(), QDir::currentPath(),
                       ownerKnown ? ownerPid : 0);
        delete lock;
        return false;
    }

    g_lock = lock;
    g_activation = new Activation;

#ifdef Q_OS_MACOS
    // Install before the event loop runs: a launch caused by `open -a dae …`
    // or a Finder "Open With" posts the file-open event during startup, and an
    // event with no filter is silently dropped.
    qApp->installEventFilter(new FileOpenFilter(g_activation));
#endif

    // Register before the engine exists so QML's `import dae.activation 1.0`
    // resolves the instance. The object outlives the engine.
    qmlRegisterSingletonInstance("dae.activation", 1, 0, "Activation", g_activation);

    auto* server = new ActivationServer(g_activation, g_activation);
    g_server = server;
    const QString serverName = socketServerName(key);
    if (!server->listen(serverName)) {
        qWarning("dae: single-instance socket is unavailable; "
                 "a second launch cannot reach this window");
    }

    // The first launch's arguments go through the same pipeline as forwarded
    // ones. Config has already chosen the startup tab; QML reuses that tab and
    // adds one for every further target. On cold start the first window already
    // opens, so strip `--new-window` rather than spawning a duplicate window.
    QStringList initial = clientArguments();
    initial.removeAll(QStringLiteral("--new-window"));
    if (!initial.isEmpty())
        g_activation->enqueue(initial, QDir::currentPath());

    QObject::connect(qApp, &QCoreApplication::aboutToQuit, []() {
        if (g_server)
            g_server->close();
        if (g_lock)
            g_lock->unlock();
    });
    return true;
}

} // namespace dae_qt
