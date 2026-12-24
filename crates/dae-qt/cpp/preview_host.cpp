#include "preview_host.h"

#include <QDir>
#include <QFileInfo>
#include <QMetaObject>
#include <QMutex>
#include <QPointer>
#include <QRect>
#include <QSet>
#include <QWaitCondition>

#ifdef Q_OS_WIN
#ifndef UNICODE
#define UNICODE
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <objbase.h>
#include <ocidl.h>
#include <shlwapi.h>
#include <shobjidl.h>

#include <thread>
#include <vector>
#endif

namespace dae_qt {

namespace {

#ifdef Q_OS_WIN

constexpr wchar_t kPreviewHostClass[] = L"DaeNativePreviewHost";
// `{8895b1c6-b41f-4c1c-a562-0d564250836f}` — IID_IPreviewHandler
constexpr wchar_t kPreviewHandlerClsidKey[] = L"{8895b1c6-b41f-4c1c-a562-0d564250836f}";

/// Keep dae's built-in Markdown/code/text viewers and direct full-res raster /
/// SVG viewer in charge of the formats where they are faster and richer than
/// launching an external handler. PDF, Office documents, and PowerToys formats
/// such as `.qoi`, `.gcode`, `.bgcode`, `.stl` use native `IPreviewHandler`.
bool shouldUseNativeHandler(const QString& path)
{
    if (path.isEmpty() || path.contains(QStringLiteral("://")))
        return false;
    const QFileInfo info(path);
    if (!info.isFile())
        return false;
    const QString ext = info.suffix().toLower();
    if (ext.isEmpty())
        return false;

    static const QSet<QString> kBuiltIn = {
        // Raster & vector formats handled natively with zero-downsample zoom
        QStringLiteral("jpg"), QStringLiteral("jpeg"), QStringLiteral("jpe"),
        QStringLiteral("png"), QStringLiteral("gif"), QStringLiteral("webp"),
        QStringLiteral("bmp"), QStringLiteral("tif"), QStringLiteral("tiff"),
        QStringLiteral("ico"), QStringLiteral("svg"),
        // Media handled by MediaPreview
        QStringLiteral("mp3"), QStringLiteral("flac"), QStringLiteral("wav"),
        QStringLiteral("m4a"), QStringLiteral("aac"), QStringLiteral("ogg"),
        QStringLiteral("opus"), QStringLiteral("wma"), QStringLiteral("ape"),
        QStringLiteral("mp4"), QStringLiteral("m4v"), QStringLiteral("mov"),
        QStringLiteral("mkv"), QStringLiteral("webm"), QStringLiteral("avi"),
        QStringLiteral("wmv"), QStringLiteral("flv"), QStringLiteral("mpg"),
        QStringLiteral("mpeg"), QStringLiteral("m2ts"), QStringLiteral("3gp"),
        // Archives handled by dae's tree preview
        QStringLiteral("zip"), QStringLiteral("rar"), QStringLiteral("7z"),
        QStringLiteral("tar"), QStringLiteral("gz"), QStringLiteral("tgz"),
        QStringLiteral("bz2"), QStringLiteral("xz"), QStringLiteral("zst"),
        // Built-in Markdown & plain text / code (avoid spawning Monaco/WebView2)
        QStringLiteral("md"), QStringLiteral("markdown"), QStringLiteral("mdown"),
        QStringLiteral("mkdn"), QStringLiteral("mkd"), QStringLiteral("mdwn"),
        QStringLiteral("mdtxt"), QStringLiteral("mdtext"),
        QStringLiteral("txt"), QStringLiteral("log"), QStringLiteral("csv"),
        QStringLiteral("tsv"), QStringLiteral("json"), QStringLiteral("jsonc"),
        QStringLiteral("json5"), QStringLiteral("toml"), QStringLiteral("yaml"),
        QStringLiteral("yml"), QStringLiteral("ini"), QStringLiteral("cfg"),
        QStringLiteral("xml"), QStringLiteral("html"), QStringLiteral("htm"),
        QStringLiteral("css"), QStringLiteral("scss"), QStringLiteral("less"),
        QStringLiteral("js"), QStringLiteral("mjs"), QStringLiteral("cjs"),
        QStringLiteral("ts"), QStringLiteral("mts"), QStringLiteral("tsx"),
        QStringLiteral("jsx"), QStringLiteral("rs"), QStringLiteral("py"),
        QStringLiteral("go"), QStringLiteral("java"), QStringLiteral("kt"),
        QStringLiteral("c"), QStringLiteral("h"), QStringLiteral("cc"),
        QStringLiteral("cpp"), QStringLiteral("cxx"), QStringLiteral("hpp"),
        QStringLiteral("cs"), QStringLiteral("swift"), QStringLiteral("dart"),
        QStringLiteral("rb"), QStringLiteral("php"), QStringLiteral("lua"),
        QStringLiteral("sql"), QStringLiteral("sh"), QStringLiteral("bash"),
        QStringLiteral("zsh"), QStringLiteral("ps1"), QStringLiteral("bat"),
        QStringLiteral("cmd"), QStringLiteral("qml"), QStringLiteral("cmake"),
    };
    return !kBuiltIn.contains(ext);
}

bool resolvePreviewHandlerClsid(const QString& path, CLSID* outClsid)
{
    if (!shouldUseNativeHandler(path))
        return false;
    const QString suffix = QLatin1Char('.') + QFileInfo(path).suffix().toLower();
    const std::wstring extWide = suffix.toStdWString();
    wchar_t buffer[128] = {};
    DWORD len = DWORD(std::size(buffer));
    const HRESULT hr = AssocQueryStringW(
        ASSOCF_INIT_DEFAULTTOSTAR,
        ASSOCSTR_SHELLEXTENSION,
        extWide.c_str(),
        kPreviewHandlerClsidKey,
        buffer,
        &len);
    if (FAILED(hr) || buffer[0] == L'\0')
        return false;
    return SUCCEEDED(CLSIDFromString(buffer, outClsid));
}

LRESULT CALLBACK previewHostWndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_ERASEBKGND) {
        const auto colorRef = static_cast<COLORREF>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        HDC dc = reinterpret_cast<HDC>(wp);
        RECT rc{};
        GetClientRect(hwnd, &rc);
        HBRUSH brush = CreateSolidBrush(colorRef);
        FillRect(dc, &rc, brush);
        DeleteObject(brush);
        return 1;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

void ensurePreviewHostClassRegistered()
{
    static bool registered = false;
    if (registered)
        return;
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = previewHostWndProc;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.lpszClassName = kPreviewHostClass;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    RegisterClassExW(&wc);
    registered = true;
}

/// Minimal `IPreviewHandlerFrame` so handlers that forward keyboard events
/// let Escape/Space reach the host overlay instead of swallowing them.
class PreviewFrame final : public IPreviewHandlerFrame
{
public:
    explicit PreviewFrame(QPointer<NativePreviewHost> host)
        : m_host(std::move(host))
    {
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override
    {
        if (!ppv)
            return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IPreviewHandlerFrame) {
            *ppv = static_cast<IPreviewHandlerFrame*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    ULONG STDMETHODCALLTYPE AddRef() override
    {
        return ULONG(m_refs.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    ULONG STDMETHODCALLTYPE Release() override
    {
        const long next = m_refs.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (next == 0)
            delete this;
        return ULONG(next);
    }

    HRESULT STDMETHODCALLTYPE GetWindowContext(PREVIEWHANDLERFRAMEINFO* pinfo) override
    {
        if (!pinfo)
            return E_POINTER;
        pinfo->haccel = nullptr;
        pinfo->cAccelEntries = 0;
        return S_OK;
    }

    HRESULT STDMETHODCALLTYPE TranslateAcceleratorW(MSG* pmsg) override
    {
        if (!pmsg || (pmsg->message != WM_KEYDOWN && pmsg->message != WM_SYSKEYDOWN))
            return S_FALSE;
        const bool noMod = (GetKeyState(VK_CONTROL) & 0x8000) == 0
            && (GetKeyState(VK_MENU) & 0x8000) == 0
            && (GetKeyState(VK_SHIFT) & 0x8000) == 0;
        if (noMod && pmsg->wParam == VK_ESCAPE) {
            if (auto host = m_host) {
                QMetaObject::invokeMethod(host.data(), [host]() {
                    if (host)
                        emit host->escapePressed();
                }, Qt::QueuedConnection);
            }
            return S_OK;
        }
        if (noMod && pmsg->wParam == VK_SPACE) {
            if (auto host = m_host) {
                QMetaObject::invokeMethod(host.data(), [host]() {
                    if (host)
                        emit host->spacePressed();
                }, Qt::QueuedConnection);
            }
            return S_OK;
        }
        return S_FALSE;
    }

private:
    std::atomic<long> m_refs{ 1 };
    QPointer<NativePreviewHost> m_host;
};

#endif // Q_OS_WIN

} // namespace

#ifdef Q_OS_WIN

struct NativePreviewHost::PlatformState {
    HWND hostHwnd = nullptr;
    HWND parentHwnd = nullptr;
    QRect lastRect;

    // Dedicated STA worker running out-of-process COM activation (`prevhost.exe`
    // or Office LocalServer32) so slow handlers never freeze QML or the
    // Material 2026 Wrapped loading animation.
    QMutex mutex;
    QWaitCondition wake;
    bool quit = false;
    bool hasLoad = false;
    bool hasUnload = false;
    bool hasResize = false;
    quint64 pendingGen = 0;
    QString pendingPath;
    CLSID pendingClsid{};
    HWND pendingHwnd = nullptr;
    QRect pendingRect;
    std::thread worker;

    void startWorker(QPointer<NativePreviewHost> owner, std::atomic<quint64>* liveGen)
    {
        if (worker.joinable())
            return;
        worker = std::thread([this, owner, liveGen]() {
            const HRESULT comHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
            const bool needUninit = SUCCEEDED(comHr);

            IPreviewHandler* currentHandler = nullptr;
            quint64 currentGen = 0;
            PreviewFrame* frame = new PreviewFrame(owner);

            auto unloadCurrent = [&]() {
                if (!currentHandler)
                    return;
                currentHandler->Unload();
                IObjectWithSite* site = nullptr;
                if (SUCCEEDED(currentHandler->QueryInterface(IID_PPV_ARGS(&site))) && site) {
                    site->SetSite(nullptr);
                    site->Release();
                }
                currentHandler->Release();
                currentHandler = nullptr;
            };

            auto pumpMessages = []() {
                MSG msg{};
                while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            };

            for (;;) {
                bool doQuit = false;
                bool doUnload = false;
                bool doLoad = false;
                bool doResize = false;
                quint64 gen = 0;
                QString path;
                CLSID clsid{};
                HWND targetHwnd = nullptr;
                QRect rect;

                {
                    QMutexLocker lock(&mutex);
                    if (!quit && !hasLoad && !hasUnload && !hasResize) {
                        wake.wait(&mutex, 40);
                    }
                    if (quit) {
                        doQuit = true;
                    } else if (hasUnload) {
                        doUnload = true;
                        hasUnload = false;
                        hasLoad = false;
                        hasResize = false;
                    } else if (hasLoad) {
                        doLoad = true;
                        hasLoad = false;
                        hasResize = false;
                        gen = pendingGen;
                        path = pendingPath;
                        clsid = pendingClsid;
                        targetHwnd = pendingHwnd;
                        rect = pendingRect;
                    } else if (hasResize) {
                        doResize = true;
                        hasResize = false;
                        rect = pendingRect;
                        gen = pendingGen;
                    }
                }

                pumpMessages();

                if (doQuit) {
                    unloadCurrent();
                    break;
                }

                if (doUnload) {
                    unloadCurrent();
                    currentGen = 0;
                    continue;
                }

                if (doResize && currentHandler && gen == currentGen && rect.width() > 1 && rect.height() > 1) {
                    RECT rc{ 0, 0, rect.width(), rect.height() };
                    currentHandler->SetRect(&rc);
                    continue;
                }

                if (doLoad) {
                    unloadCurrent();
                    if (gen != liveGen->load(std::memory_order_acquire) || !targetHwnd || !IsWindow(targetHwnd))
                        continue;

                    IPreviewHandler* handler = nullptr;
                    HRESULT hr = CoCreateInstance(
                        clsid, nullptr, CLSCTX_LOCAL_SERVER, IID_PPV_ARGS(&handler));
                    if (FAILED(hr) || !handler) {
                        if (owner && gen == liveGen->load(std::memory_order_acquire)) {
                            QMetaObject::invokeMethod(owner.data(), [owner, gen]() {
                                if (owner && gen == owner->m_generation.load(std::memory_order_acquire)) {
                                    owner->setState(true, false, false, true);
                                    owner->syncVisibility();
                                }
                            }, Qt::QueuedConnection);
                        }
                        continue;
                    }

                    if (gen != liveGen->load(std::memory_order_acquire)) {
                        handler->Release();
                        continue;
                    }

                    const std::wstring widePath = QDir::toNativeSeparators(path).toStdWString();
                    HRESULT initHr = E_FAIL;

                    // Prefer stream initialization when supported (never locks the file).
                    IInitializeWithStream* iws = nullptr;
                    if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&iws))) && iws) {
                        IStream* stream = nullptr;
                        if (SUCCEEDED(SHCreateStreamOnFileEx(
                                widePath.c_str(),
                                STGM_READ | STGM_SHARE_DENY_NONE,
                                0,
                                FALSE,
                                nullptr,
                                &stream)) && stream) {
                            initHr = iws->Initialize(stream, STGM_READ);
                            stream->Release();
                        }
                        iws->Release();
                    }
                    if (FAILED(initHr)) {
                        IInitializeWithFile* iwf = nullptr;
                        if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&iwf))) && iwf) {
                            initHr = iwf->Initialize(widePath.c_str(), STGM_READ);
                            iwf->Release();
                        }
                    }
                    if (FAILED(initHr)) {
                        IInitializeWithItem* iwi = nullptr;
                        if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&iwi))) && iwi) {
                            IShellItem* item = nullptr;
                            if (SUCCEEDED(SHCreateItemFromParsingName(
                                    widePath.c_str(), nullptr, IID_PPV_ARGS(&item))) && item) {
                                initHr = iwi->Initialize(item, STGM_READ);
                                item->Release();
                            }
                            iwi->Release();
                        }
                    }

                    if (FAILED(initHr) || gen != liveGen->load(std::memory_order_acquire)) {
                        handler->Unload();
                        handler->Release();
                        if (owner && gen == liveGen->load(std::memory_order_acquire)) {
                            QMetaObject::invokeMethod(owner.data(), [owner, gen]() {
                                if (owner && gen == owner->m_generation.load(std::memory_order_acquire)) {
                                    owner->setState(true, false, false, true);
                                    owner->syncVisibility();
                                }
                            }, Qt::QueuedConnection);
                        }
                        continue;
                    }

                    // Provide our frame site so Escape/Space can bubble back out.
                    IObjectWithSite* site = nullptr;
                    if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&site))) && site) {
                        site->SetSite(static_cast<IPreviewHandlerFrame*>(frame));
                        site->Release();
                    }

                    const int w = qMax(16, rect.width());
                    const int h = qMax(16, rect.height());
                    RECT rc{ 0, 0, w, h };
                    HRESULT winHr = handler->SetWindow(targetHwnd, &rc);
                    HRESULT prevHr = SUCCEEDED(winHr) ? handler->DoPreview() : winHr;
                    if (SUCCEEDED(prevHr)) {
                        // Some handlers create their inner HWND inside DoPreview(),
                        // so re-apply the client rect once previewing starts.
                        handler->SetRect(&rc);
                    }

                    if (FAILED(prevHr) || gen != liveGen->load(std::memory_order_acquire)) {
                        handler->Unload();
                        IObjectWithSite* clearSite = nullptr;
                        if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&clearSite))) && clearSite) {
                            clearSite->SetSite(nullptr);
                            clearSite->Release();
                        }
                        handler->Release();
                        if (owner && gen == liveGen->load(std::memory_order_acquire)) {
                            QMetaObject::invokeMethod(owner.data(), [owner, gen]() {
                                if (owner && gen == owner->m_generation.load(std::memory_order_acquire)) {
                                    owner->setState(true, false, false, true);
                                    owner->syncVisibility();
                                }
                            }, Qt::QueuedConnection);
                        }
                        continue;
                    }

                    currentHandler = handler;
                    currentGen = gen;

                    if (owner && gen == liveGen->load(std::memory_order_acquire)) {
                        QMetaObject::invokeMethod(owner.data(), [owner, gen]() {
                            if (owner && gen == owner->m_generation.load(std::memory_order_acquire)) {
                                owner->setState(true, false, true, false);
                                owner->syncGeometry();
                                owner->syncVisibility();
                            }
                        }, Qt::QueuedConnection);
                    }
                }
            }

            frame->Release();
            if (needUninit)
                CoUninitialize();
        });
    }

    void stopWorker()
    {
        if (!worker.joinable())
            return;
        {
            QMutexLocker lock(&mutex);
            quit = true;
            wake.wakeAll();
        }
        worker.join();
    }

    void requestUnload()
    {
        QMutexLocker lock(&mutex);
        hasUnload = true;
        hasLoad = false;
        hasResize = false;
        wake.wakeAll();
    }

    void requestLoad(quint64 gen, const QString& path, const CLSID& clsid, HWND hwnd, const QRect& rect)
    {
        QMutexLocker lock(&mutex);
        pendingGen = gen;
        pendingPath = path;
        pendingClsid = clsid;
        pendingHwnd = hwnd;
        pendingRect = rect;
        hasLoad = true;
        hasUnload = false;
        hasResize = false;
        wake.wakeAll();
    }

    void requestResize(quint64 gen, const QRect& rect)
    {
        QMutexLocker lock(&mutex);
        if (hasLoad && pendingGen == gen) {
            pendingRect = rect;
            return;
        }
        pendingGen = gen;
        pendingRect = rect;
        hasResize = true;
        wake.wakeAll();
    }
};

#else

struct NativePreviewHost::PlatformState {};

#endif // Q_OS_WIN

NativePreviewHost::NativePreviewHost(QQuickItem* parent)
    : QQuickItem(parent)
    , m_platform(std::make_unique<PlatformState>())
{
    m_geoTimer.setInterval(50);
    connect(&m_geoTimer, &QTimer::timeout, this, [this]() {
        if (m_active && isVisible() && m_ready && !m_occluded)
            syncGeometry();
        syncVisibility();
    });
}

NativePreviewHost::~NativePreviewHost()
{
#ifdef Q_OS_WIN
    m_generation.fetch_add(1, std::memory_order_acq_rel);
    m_geoTimer.stop();
    if (m_platform) {
        m_platform->stopWorker();
        destroyHostWindow();
    }
#endif
}

bool NativePreviewHost::canPreview(const QString& path) const
{
#ifdef Q_OS_WIN
    CLSID clsid{};
    return resolvePreviewHandlerClsid(path, &clsid);
#else
    Q_UNUSED(path);
    return false;
#endif
}

void NativePreviewHost::setPath(const QString& path)
{
    if (m_path == path)
        return;
    m_path = path;
    emit pathChanged();
    scheduleReload();
}

void NativePreviewHost::setActive(bool active)
{
    if (m_active == active)
        return;
    m_active = active;
    emit activeChanged();
    if (m_active)
        m_geoTimer.start();
    else
        m_geoTimer.stop();
    scheduleReload();
    syncVisibility();
}

void NativePreviewHost::setOccluded(bool occluded)
{
    if (m_occluded == occluded)
        return;
    m_occluded = occluded;
    emit occludedChanged();
    syncVisibility();
}

void NativePreviewHost::setDark(bool dark)
{
    if (m_dark == dark)
        return;
    m_dark = dark;
    emit darkChanged();
}

void NativePreviewHost::setBackgroundColor(const QColor& color)
{
    if (m_backgroundColor == color)
        return;
    m_backgroundColor = color;
    emit backgroundColorChanged();
#ifdef Q_OS_WIN
    if (m_platform && m_platform->hostHwnd && IsWindow(m_platform->hostHwnd)) {
        const COLORREF cr = RGB(color.red(), color.green(), color.blue());
        SetWindowLongPtrW(m_platform->hostHwnd, GWLP_USERDATA, LONG_PTR(cr));
        InvalidateRect(m_platform->hostHwnd, nullptr, TRUE);
    }
#endif
}

void NativePreviewHost::setState(bool available, bool loading, bool ready, bool failed)
{
    if (m_available == available && m_loading == loading
        && m_ready == ready && m_failed == failed)
        return;
    m_available = available;
    m_loading = loading;
    m_ready = ready;
    m_failed = failed;
    emit stateChanged();
}

void NativePreviewHost::componentComplete()
{
    QQuickItem::componentComplete();
    connectWindow(window());
    if (m_active && !m_path.isEmpty())
        scheduleReload();
}

void NativePreviewHost::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    syncGeometry();
    syncVisibility();
}

void NativePreviewHost::itemChange(ItemChange change, const ItemChangeData& value)
{
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        connectWindow(value.window);
        if (m_active && !m_path.isEmpty())
            scheduleReload();
    } else if (change == ItemVisibleHasChanged) {
        syncGeometry();
        syncVisibility();
    }
}

void NativePreviewHost::connectWindow(QQuickWindow* win)
{
    if (m_connectedWindow == win)
        return;
    if (m_connectedWindow)
        disconnect(m_connectedWindow, nullptr, this, nullptr);
    m_connectedWindow = win;
    if (!win) {
#ifdef Q_OS_WIN
        if (m_platform)
            m_platform->requestUnload();
#endif
        destroyHostWindow();
        return;
    }
    connect(win, &QWindow::visibleChanged, this, [this]() {
        syncVisibility();
        if (m_active && !m_path.isEmpty() && !m_ready && !m_loading)
            scheduleReload();
    });
    connect(win, &QWindow::widthChanged, this, [this]() { syncGeometry(); });
    connect(win, &QWindow::heightChanged, this, [this]() { syncGeometry(); });
    connect(win, &QWindow::screenChanged, this, [this]() { syncGeometry(); });
}

void NativePreviewHost::ensureHostWindow()
{
#ifdef Q_OS_WIN
    QQuickWindow* win = window();
    if (!win || !win->isVisible())
        return;
    HWND parent = reinterpret_cast<HWND>(win->winId());
    if (!parent || !IsWindow(parent))
        return;
    if (m_platform->hostHwnd && IsWindow(m_platform->hostHwnd) && m_platform->parentHwnd == parent)
        return;
    destroyHostWindow();
    ensurePreviewHostClassRegistered();
    HWND hwnd = CreateWindowExW(
        0,
        kPreviewHostClass,
        L"",
        WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
        0, 0, 1, 1,
        parent,
        nullptr,
        GetModuleHandleW(nullptr),
        nullptr);
    if (!hwnd)
        return;
    const COLORREF cr = RGB(m_backgroundColor.red(), m_backgroundColor.green(), m_backgroundColor.blue());
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, LONG_PTR(cr));
    m_platform->hostHwnd = hwnd;
    m_platform->parentHwnd = parent;
    m_platform->lastRect = QRect();
#endif
}

void NativePreviewHost::destroyHostWindow()
{
#ifdef Q_OS_WIN
    if (m_platform && m_platform->hostHwnd) {
        if (IsWindow(m_platform->hostHwnd))
            DestroyWindow(m_platform->hostHwnd);
        m_platform->hostHwnd = nullptr;
        m_platform->parentHwnd = nullptr;
        m_platform->lastRect = QRect();
    }
#endif
}

void NativePreviewHost::scheduleReload()
{
#ifdef Q_OS_WIN
    const quint64 gen = m_generation.fetch_add(1, std::memory_order_acq_rel) + 1;
    if (!m_active || m_path.isEmpty()) {
        if (m_platform) {
            if (m_platform->hostHwnd && IsWindow(m_platform->hostHwnd))
                ShowWindow(m_platform->hostHwnd, SW_HIDE);
            m_platform->requestUnload();
        }
        setState(canPreview(m_path), false, false, false);
        return;
    }

    CLSID clsid{};
    if (!resolvePreviewHandlerClsid(m_path, &clsid)) {
        if (m_platform) {
            if (m_platform->hostHwnd && IsWindow(m_platform->hostHwnd))
                ShowWindow(m_platform->hostHwnd, SW_HIDE);
            m_platform->requestUnload();
        }
        setState(false, false, false, false);
        return;
    }

    ensureHostWindow();
    if (!m_platform->hostHwnd || !IsWindow(m_platform->hostHwnd)) {
        // Window handle is not realized yet; retry once the window becomes visible.
        setState(true, true, false, false);
        return;
    }

    ShowWindow(m_platform->hostHwnd, SW_HIDE);
    syncGeometry();
    const QRect rect = m_platform->lastRect.isValid()
        ? m_platform->lastRect
        : QRect(0, 0, qMax(16, int(width())), qMax(16, int(height())));

    setState(true, true, false, false);
    m_platform->startWorker(QPointer<NativePreviewHost>(this), &m_generation);
    m_platform->requestLoad(gen, m_path, clsid, m_platform->hostHwnd, rect);
#else
    setState(false, false, false, false);
#endif
}

void NativePreviewHost::syncGeometry()
{
#ifdef Q_OS_WIN
    if (!m_platform || !m_platform->hostHwnd || !IsWindow(m_platform->hostHwnd))
        return;
    QQuickWindow* win = window();
    if (!win)
        return;
    const qreal dpr = win->effectiveDevicePixelRatio();
    const QPointF topLeft = mapToScene(QPointF(0, 0));
    const int x = qRound(topLeft.x() * dpr);
    const int y = qRound(topLeft.y() * dpr);
    const int w = qMax(0, qRound(width() * dpr));
    const int h = qMax(0, qRound(height() * dpr));
    const QRect next(x, y, w, h);
    if (next == m_platform->lastRect)
        return;
    m_platform->lastRect = next;
    SetWindowPos(
        m_platform->hostHwnd,
        HWND_TOP,
        x, y, w, h,
        SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER);
    if (m_ready || m_loading)
        m_platform->requestResize(m_generation.load(std::memory_order_acquire), next);
#endif
}

void NativePreviewHost::syncVisibility()
{
#ifdef Q_OS_WIN
    if (!m_platform || !m_platform->hostHwnd || !IsWindow(m_platform->hostHwnd))
        return;
    QQuickWindow* win = window();
    const bool show = m_active
        && !m_occluded
        && m_ready
        && isVisible()
        && win
        && win->isVisible()
        && width() >= 2
        && height() >= 2;
    ShowWindow(m_platform->hostHwnd, show ? SW_SHOWNA : SW_HIDE);
#endif
}

} // namespace dae_qt
