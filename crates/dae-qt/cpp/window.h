// Native window state for the Qt Quick shell (gates 3 and 4).
//
// The spike kept one `State` for "the" window and a second map bolted on for
// gate 4's torn-off window. That split is gone: on Windows every window is an
// entry in one HWND-keyed map, and the same code paths (style, backdrop, hit
// test, WM_NCCALCSIZE) run for the first window and the nth.
//
// What stays native on Windows, and why:
//
//   * **The frame.** A frameless QQuickWindow has no native frame. The window
//     gets WS_THICKFRAME / WS_MAXIMIZEBOX back after creation, and
//     WM_NCHITTEST maps the QML title bar to the native hit codes. Returning
//     HTCAPTION and letting DefWindowProc run the move loop is what makes drag,
//     double-click maximize and Aero Snap native instead of reimplemented.
//     The three button columns answer HTMINBUTTON / HTMAXBUTTON / HTCLOSE, so
//     DefWindowProc owns their clicks and HTMAXBUTTON opens Snap Layouts; the
//     filter forwards the NC hover/press state to QML, which paints the system
//     glyphs and wash (DWM draws no buttons over a fully-client window).
//   * **The backdrop.** Tauri reaches Mica/Acrylic through window-vibrancy; Qt
//     has no equivalent, so the DWM attributes are written directly. The
//     *decision* (which build, whether transparency is allowed) stays in Rust
//     (`src/material.rs`), which is also the Tauri module's rule.
//   * **The cancel guard.** See cpp/ime.h.
//
// Linux and macOS have neither a DWM nor a WM_NCHITTEST hook. The entry points
// below keep the same signatures there and do only the portable part (confirm
// the token names a window, force the platform window to exist); QML drives
// `startSystemMove` / `startSystemResize` instead of a caption hit test.
//
// Linux additionally implements Wayland's `ext-background-effect-v1`: the
// generated protocol code extends Qt's own `wl_surface`, and a compositor that
// does not advertise the global simply answers "no blur". macOS puts an
// `NSVisualEffectView` behind the Qt view instead (cpp/macos_backdrop.mm).

#pragma once

#include <QtGlobal>

#include "rust/cxx.h"

#include "platform_watch.h"

#if defined(Q_OS_WIN)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <windowsx.h>
#include <d3d11.h>
#include <dbt.h>
#include <dwmapi.h>

#include <cwchar>

#include <QAbstractNativeEventFilter>
#include <QCoreApplication>
#include <QHash>
#include <QPointer>
#include <QTimer>
#endif

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <memory>
#include <mutex>
#include <thread>
#include <vector>

#include <QCoreApplication>
#include <QElapsedTimer>
#include <QEvent>
#include <QFile>
#include <QFont>
#include <QFontDatabase>
#include <QFontMetricsF>
#include <QGuiApplication>
#include <QHash>
#include <QIcon>
#include <QLocale>
#include <QMouseEvent>
#include <QMutex>
#include <QMutexLocker>
#include <QPalette>
#include <QPointer>
#include <QQmlApplicationEngine>
#include <QQuickWindow>
#include <QRegion>
#include <QScreen>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QStyleHints>
#include <QThread>
#include <QTimer>
#include <QVariant>
#include <QWindow>

#include <cstdio>

#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
#include <wayland-client.h>

#include <cstring>

#include <QHash>
#include <qguiapplication_platform.h>
#include <qpa/qplatformnativeinterface.h>
#if QT_VERSION >= QT_VERSION_CHECK(6, 12, 0)
#include <qpa/qplatformwindow_p.h>
#endif

#include "wayland/ext-background-effect-v1-client-protocol.h"
#include "wayland/xdg-activation-v1-client-protocol.h"
#include "wayland/xdg-foreign-unstable-v2-client-protocol.h"
#endif

#include "lookup.h"

#if defined(Q_OS_MACOS)
#include "macos_backdrop.h"
#endif

namespace dae_qt {

void dae_qt_notify_app_font_changed();

inline bool app_icon_dark_state()
{
    return app_icon_dark_flag().load(std::memory_order_relaxed);
}

// ---------------------------------------------------------------------------
// Startup timeline.
//
// `DAE_STARTUP_PERF=1` prints process-relative marks on stderr. The clock is
// started by `main` before `QGuiApplication` exists, so the marks line up with
// the spawn a harness measures. Everything here is inline: the header is
// included from several translation units and the clock must be one object.
// ---------------------------------------------------------------------------

inline QElapsedTimer dae_qt_startup_clock;
inline const bool dae_qt_startup_timing = qEnvironmentVariableIsSet("DAE_STARTUP_PERF");

inline void dae_qt_startup_begin()
{
    dae_qt_startup_clock.start();
}

inline void dae_qt_startup_mark(const QString& stage)
{
    if (!dae_qt_startup_timing)
        return;
    const QByteArray name = stage.toUtf8();
    fprintf(stderr, "  %-26s %8.2f ms\n", name.constData(),
            dae_qt_startup_clock.nsecsElapsed() / 1e6);
    fflush(stderr);
}

/// The stand-in window shown while the real one is being built.
///
/// `DAE_SHELL_FIRST=1` asks for it: a solid, text-free window put on screen
/// before the QML tree is loaded, so the first pixels do not sit behind the
/// one-time font cost (`docs/qml-aot.md` §14/§16). It carries no content item,
/// so it never asks the font database for anything. Creating a `QQuickWindow`
/// is enough — its render thread owns the D3D11 device from that moment on,
/// which is the second half of what it is measuring.
inline QPointer<QQuickWindow>& dae_qt_placeholder()
{
    static QPointer<QQuickWindow> window;
    return window;
}

/// Gives the stand-in the frame the real window gets: the rounded corners DWM
/// would apply to it, plus the dark-mode hint the taskbar and the corner mask
/// read. Platform-specific; the other platforms do nothing.
inline void dae_qt_dress_placeholder(QWindow* window);

#if defined(Q_OS_WIN)
struct D3d11PrewarmState
{
    std::mutex mu;
    ID3D11Device* device = nullptr;
    ID3D11DeviceContext* context = nullptr;
    bool released = false;
};

inline D3d11PrewarmState& dae_qt_d3d11_prewarm_state()
{
    static D3d11PrewarmState state;
    return state;
}

inline bool dae_qt_should_prewarm_d3d11()
{
    if (qEnvironmentVariable("DAE_D3D11_PREWARM").trimmed() == QLatin1String("0"))
        return false;
    if (!QGuiApplication::instance()
        || QGuiApplication::platformName() != QLatin1String("windows"))
        return false;
    if (qEnvironmentVariable("QT_QUICK_BACKEND").trimmed().toLower()
        == QLatin1String("software"))
        return false;
    const QByteArray rhi = qgetenv("QSG_RHI_BACKEND").trimmed().toLower();
    if (!rhi.isEmpty() && rhi != "d3d11")
        return false;
    return true;
}

inline void dae_qt_prewarm_d3d11_sync()
{
    dae_qt_startup_mark(QStringLiteral("d3d11-prewarm begin"));
    HMODULE mod = LoadLibraryW(L"d3d11.dll");
    if (!mod) {
        dae_qt_startup_mark(QStringLiteral("d3d11-prewarm end"));
        return;
    }
    auto create_device = reinterpret_cast<PFN_D3D11_CREATE_DEVICE>(
        GetProcAddress(mod, "D3D11CreateDevice"));
    if (!create_device) {
        FreeLibrary(mod);
        dae_qt_startup_mark(QStringLiteral("d3d11-prewarm end"));
        return;
    }

    ID3D11Device* dev = nullptr;
    ID3D11DeviceContext* ctx = nullptr;
    D3D_FEATURE_LEVEL feature_level = D3D_FEATURE_LEVEL_11_0;
    const HRESULT hr = create_device(
        nullptr,
        D3D_DRIVER_TYPE_HARDWARE,
        nullptr,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        nullptr,
        0,
        D3D11_SDK_VERSION,
        &dev,
        &feature_level,
        &ctx);
    if (FAILED(hr) || !dev) {
        if (ctx)
            ctx->Release();
        if (dev)
            dev->Release();
        FreeLibrary(mod);
        dae_qt_startup_mark(QStringLiteral("d3d11-prewarm end"));
        return;
    }

    bool release_immediately = false;
    {
        auto& state = dae_qt_d3d11_prewarm_state();
        std::lock_guard<std::mutex> lock(state.mu);
        if (state.released) {
            release_immediately = true;
        } else {
            state.device = dev;
            state.context = ctx;
        }
    }
    if (release_immediately) {
        if (ctx)
            ctx->Release();
        dev->Release();
    }
    dae_qt_startup_mark(QStringLiteral("d3d11-prewarm end"));
}

inline void dae_qt_release_d3d11_prewarm()
{
    ID3D11Device* dev = nullptr;
    ID3D11DeviceContext* ctx = nullptr;
    {
        auto& state = dae_qt_d3d11_prewarm_state();
        std::lock_guard<std::mutex> lock(state.mu);
        state.released = true;
        dev = state.device;
        ctx = state.context;
        state.device = nullptr;
        state.context = nullptr;
    }
    if (ctx)
        ctx->Release();
    if (dev)
        dev->Release();
}

constexpr UINT kDaePlaceholderCloseMsg = WM_APP + 1;

inline std::atomic<bool>& dae_qt_win32_placeholder_active()
{
    static std::atomic<bool> active{ false };
    return active;
}

inline std::atomic<HWND>& dae_qt_win32_placeholder_hwnd()
{
    static std::atomic<HWND> hwnd{ nullptr };
    return hwnd;
}

inline void set_window_icon(HWND hwnd, bool dark);
inline void set_transitions(HWND hwnd, BOOL disabled);

inline LRESULT CALLBACK dae_qt_placeholder_wndproc(
    HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
    switch (msg) {
    case WM_ERASEBKGND:
        if (HBRUSH brush = reinterpret_cast<HBRUSH>(GetWindowLongPtrW(hwnd, GWLP_USERDATA))) {
            RECT rect{};
            GetClientRect(hwnd, &rect);
            FillRect(reinterpret_cast<HDC>(wParam), &rect, brush);
            return 1;
        }
        break;
    case WM_PAINT: {
        PAINTSTRUCT ps{};
        HDC hdc = BeginPaint(hwnd, &ps);
        if (HBRUSH brush = reinterpret_cast<HBRUSH>(GetWindowLongPtrW(hwnd, GWLP_USERDATA)))
            FillRect(hdc, &ps.rcPaint, brush);
        EndPaint(hwnd, &ps);
        return 0;
    }
    case kDaePlaceholderCloseMsg:
        DestroyWindow(hwnd);
        return 0;
    case WM_CLOSE:
        dae_qt_win32_placeholder_active().store(false, std::memory_order_release);
        dae_qt_win32_placeholder_hwnd().store(nullptr, std::memory_order_release);
        DestroyWindow(hwnd);
        if (QCoreApplication* app = QCoreApplication::instance())
            QMetaObject::invokeMethod(app, &QCoreApplication::quit, Qt::QueuedConnection);
        return 0;
    case WM_NCDESTROY:
        if (HBRUSH brush = reinterpret_cast<HBRUSH>(GetWindowLongPtrW(hwnd, GWLP_USERDATA))) {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DeleteObject(brush);
        }
        PostQuitMessage(0);
        return 0;
    default:
        break;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

inline bool dae_qt_show_win32_placeholder(bool dark)
{
    bool expected = false;
    if (!dae_qt_win32_placeholder_active().compare_exchange_strong(
            expected, true, std::memory_order_acq_rel)) {
        return true;
    }

    qreal dpr = 1.0;
    if (QScreen* screen = QGuiApplication::primaryScreen())
        dpr = qMax<qreal>(1.0, screen->devicePixelRatio());

    // Run the Win32 placeholder on a dedicated lightweight thread so
    // `CreateWindowExW` / DWM / `UpdateWindow` do not delay `dae_qt::init()`,
    // `apply_fonts()`, or `font-warm` on the GUI thread.
    std::thread([dark, dpr] {
        HINSTANCE hInst = GetModuleHandleW(nullptr);
        static const wchar_t* const kClassName = L"DaeStartupPlaceholder";
        static std::once_flag class_once;
        static bool class_ok = false;
        std::call_once(class_once, [hInst] {
            WNDCLASSW wc{};
            wc.lpfnWndProc = dae_qt_placeholder_wndproc;
            wc.hInstance = hInst;
            wc.lpszClassName = kClassName;
            wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
            class_ok = (RegisterClassW(&wc) != 0)
                || (GetLastError() == ERROR_CLASS_ALREADY_EXISTS);
        });
        if (!class_ok || !dae_qt_win32_placeholder_active().load(std::memory_order_acquire))
            return;

        MONITORINFO mi{};
        mi.cbSize = sizeof(mi);
        HMONITOR monitor = MonitorFromPoint(POINT{ 0, 0 }, MONITOR_DEFAULTTOPRIMARY);
        int work_left = 0;
        int work_top = 0;
        int work_w = qRound(1180.0 * dpr);
        int work_h = qRound(780.0 * dpr);
        if (monitor && GetMonitorInfoW(monitor, &mi)) {
            work_left = mi.rcWork.left;
            work_top = mi.rcWork.top;
            work_w = mi.rcWork.right - mi.rcWork.left;
            work_h = mi.rcWork.bottom - mi.rcWork.top;
        }

        const int w = qMin(qRound(1180.0 * dpr), work_w);
        const int h = qMin(qRound(780.0 * dpr), work_h);
        const int x = work_left + (work_w - w) / 2;
        const int y = work_top + (work_h - h) / 2;

        HWND hwnd = CreateWindowExW(
            0,
            kClassName,
            L"dae",
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            nullptr,
            nullptr,
            hInst,
            nullptr);
        if (!hwnd)
            return;

        const COLORREF bg = dark ? RGB(0x1f, 0x20, 0x20) : RGB(0xff, 0xff, 0xff);
        if (HBRUSH brush = CreateSolidBrush(bg))
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(brush));

        const BOOL dwm_dark = dark ? TRUE : FALSE;
        constexpr DWORD kDarkAttr = 20;
        constexpr DWORD kCornerAttr = 33;
        constexpr int kRoundCorner = 2;
        DwmSetWindowAttribute(hwnd, kDarkAttr, &dwm_dark, sizeof(dwm_dark));
        DwmSetWindowAttribute(hwnd, kCornerAttr, &kRoundCorner, sizeof(kRoundCorner));
        set_transitions(hwnd, TRUE);
        set_window_icon(hwnd, dark);

        dae_qt_win32_placeholder_hwnd().store(hwnd, std::memory_order_release);
        if (!dae_qt_win32_placeholder_active().load(std::memory_order_acquire)) {
            if (HWND current = dae_qt_win32_placeholder_hwnd().exchange(
                    nullptr, std::memory_order_acq_rel)) {
                DestroyWindow(current);
            }
            return;
        }

        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);
        dae_qt_startup_mark(QStringLiteral("shell-frame"));

        MSG msg{};
        while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }).detach();
    return true;
}
#else
inline bool dae_qt_should_prewarm_d3d11() { return false; }
inline void dae_qt_prewarm_d3d11_sync() {}
inline void dae_qt_release_d3d11_prewarm() {}
#endif

inline void dae_qt_show_placeholder(bool system_titlebar, bool dark)
{
    if (dae_qt_placeholder())
        return;

#if defined(Q_OS_WIN)
    if (qEnvironmentVariable("DAE_WIN32_PLACEHOLDER").trimmed() != QLatin1String("0")
        && QGuiApplication::instance()
        && QGuiApplication::platformName() == QLatin1String("windows")) {
        if (dae_qt_show_win32_placeholder(dark))
            return;
    }
#endif

    auto* window = new QQuickWindow();
    // Same geometry the QML window starts with, so the real window replaces it
    // without a jump. Frameless unless Linux asks for the system title bar, and
    // it takes the foreground like any launched app: a stand-in that stays
    // behind whatever was in front has brought the first pixels forward on
    // paper only.
#if defined(Q_OS_LINUX)
    window->setFlags(system_titlebar ? Qt::Window : (Qt::Window | Qt::FramelessWindowHint));
#else
    Q_UNUSED(system_titlebar);
    window->setFlags(Qt::Window | Qt::FramelessWindowHint);
#endif
    window->setTitle(QStringLiteral("dae"));
    // Matches `Theme.surface` using the persisted theme preference so a fixed
    // light/dark launch never flashes the opposite colour.
    window->setColor(dark ? QColor(0x1f, 0x20, 0x20) : QColor(0xff, 0xff, 0xff));
    const QRect area = QGuiApplication::primaryScreen()->availableGeometry();
    const QSize size(qMin(1180, area.width()), qMin(780, area.height()));
    window->resize(size);
    window->setPosition(area.center() - QPoint(size.width() / 2, size.height() / 2));

    if (dae_qt_startup_timing) {
        QObject::connect(
            window, &QQuickWindow::frameSwapped, window, [] {
                static bool seen = false;
                if (seen)
                    return;
                seen = true;
                dae_qt_startup_mark("shell-frame");
            },
            Qt::QueuedConnection);
    }

    dae_qt_dress_placeholder(window);
    if (!QGuiApplication::windowIcon().isNull())
        window->setIcon(QGuiApplication::windowIcon());
    dae_qt_placeholder() = window;
    window->show();
}

/// Drops the stand-in. Safe to call when `DAE_SHELL_FIRST` never ran.
inline void dae_qt_hide_placeholder()
{
#if defined(Q_OS_WIN)
    dae_qt_win32_placeholder_active().store(false, std::memory_order_release);
    if (HWND hwnd = dae_qt_win32_placeholder_hwnd().exchange(
            nullptr, std::memory_order_acq_rel)) {
        PostMessageW(hwnd, kDaePlaceholderCloseMsg, 0, 0);
    }
#endif
    QQuickWindow* window = dae_qt_placeholder();
    if (!window)
        return;
    dae_qt_placeholder() = nullptr;
    window->hide();
    window->deleteLater();
}


/// Runs the desktop-registration repairs (`.desktop` entry, `mimeapps.list`,
/// serialized icons) that must not compete with the first frame. Defined in
/// Rust (`crates/dae-qt/src/window.rs`) as a plain `extern "C"` symbol: a cxx
/// bridge item would need this header to include its own generated wrapper.
extern "C" void dae_qt_after_first_frame();

/// Hooks the first `frameSwapped` of the main window. `frameSwapped` can be
/// emitted from the render thread, so the lambda is queued back to the window's
/// (GUI) thread; the few hundred microseconds that adds are noise next to the
/// startup numbers.
/// `std::size_t`, not `quintptr`: cxx maps Rust's `usize` to `::std::size_t`,
/// and on 64-bit Linux those are distinct types (`unsigned long` against
/// `unsigned long long`), so a `quintptr` signature fails the generated glue's
/// function-pointer check. Windows compiles either spelling, which is why only
/// the Linux CI leg caught it.
inline void dae_qt_watch_first_frame(std::size_t enginePtr)
{
    if (enginePtr == 0)
        return;
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    if (!engine)
        return;

    const auto attach = [](QObject* root) {
        auto* window = qobject_cast<QQuickWindow*>(root);
        if (!window)
            return;
        QObject::connect(
            window, &QQuickWindow::frameSwapped, window, [] {
                dae_qt_hide_placeholder();
                // Once per process, and independent of `DAE_STARTUP_PERF`:
                // the desktop repairs are deferred for every launch, not only
                // the profiled one.
                static bool desktop_work_started = false;
                if (!desktop_work_started) {
                    desktop_work_started = true;
                    dae_qt_after_first_frame();
                }
                if (!dae_qt_startup_timing)
                    return;
                static bool seen = false;
                if (seen)
                    return;
                seen = true;
                dae_qt_startup_mark("first-frame");
            },
            Qt::QueuedConnection);
    };

    // `objectCreated` covers the deferred load (`DAE_SHELL_FIRST=1`), where the
    // root does not exist yet when this is called; the loop covers the
    // synchronous one. Direct: the connection has to be in place before the
    // event loop runs, or the first `frameSwapped` can beat it by one frame and
    // `first-frame` would quietly mean "second frame".
    QObject::connect(
        engine, &QQmlApplicationEngine::objectCreated, engine,
        [attach](QObject* object, const QUrl&) { attach(object); }, Qt::DirectConnection);
    for (QObject* root : engine->rootObjects())
        attach(root);
}

/// Loads `url` only after the stand-in window has presented its first frame.
///
/// This is the whole of `DAE_SHELL_FIRST=1`: the QML tree is built from inside
/// the event loop, after the shell frame is on screen, instead of before the
/// event loop starts. `qml-loaded` is marked here because the load no longer
/// happens on the Rust side of the call.
inline void dae_qt_load_after_shell(std::size_t enginePtr, const QString& url)
{
    auto* engine = qobject_cast<QQmlApplicationEngine*>(
        reinterpret_cast<QQmlEngine*>(enginePtr));
    if (!engine)
        return;
    const QUrl source(url);
    // `frameSwapped` fires every frame, and `QQmlApplicationEngine::load` adds a
    // root object each time it is called — without this flag the shell would
    // spawn one window per frame.
    auto fired = std::make_shared<bool>(false);
    const auto load = [engine, source, fired] {
        if (*fired)
            return;
        *fired = true;
        engine->load(source);
        dae_qt_startup_mark("qml-loaded");
    };
#if defined(Q_OS_WIN)
    if (dae_qt_win32_placeholder_active().load(std::memory_order_acquire)) {
        // The pure Win32 placeholder runs on its own thread, so start loading
        // on the first tick of the event loop without waiting for it or for a
        // QQuickWindow::frameSwapped.
        QMetaObject::invokeMethod(engine, [load] { load(); }, Qt::QueuedConnection);
        return;
    }
#endif
    QQuickWindow* shell = dae_qt_placeholder();
    if (!shell) {
        load();
        return;
    }
    QObject::connect(
        shell, &QQuickWindow::frameSwapped, engine, [load] { load(); }, Qt::QueuedConnection);
}

#if defined(Q_OS_WIN)

// Raw DWM attribute numbers. The SDK spells some of them under
// DWMWINDOWATTRIBUTE, but naming the values here keeps them next to the code
// that uses them and matches the Tauri module's `windows` crate.
constexpr DWORD kDwmwaUseImmersiveDarkMode = 20;
constexpr DWORD kDwmwaWindowCornerPreference = 33;
constexpr DWORD kDwmwaBorderColor = 34;
constexpr DWORD kDwmwaSystemBackdropType = 38;
constexpr DWORD kDwmwaMicaEffect = 1029; // undocumented, builds 22000-22522
constexpr int kDwmsbtNone = 1;
constexpr int kDwmsbtMainWindow = 2; // Mica
constexpr int kDwmsbtTransientWindow = 3; // Acrylic
constexpr int kDwmsbtTabbedWindow = 4; // Mica Alt, builds 22621+
constexpr int kDwmcprRound = 2;

struct AccentPolicy
{
    int accent_state;
    int accent_flags;
    DWORD gradient_color;
    int animation_id;
};

struct WindowCompositionAttrData
{
    int attrib;
    void* pv_data;
    ULONG cb_data;
};

constexpr int kWcaAccentPolicy = 19;
constexpr int kAccentDisabled = 0;
constexpr int kAccentEnableAcrylicBlurBehind = 4;
/// `DWMWA_TRANSITIONS_FORCEDISABLED`: TRUE stops DWM from fading this window in
/// and out. The shell paints its own chrome, so a reveal fade has no opaque
/// frame to land on — the QML content arrives washed out over whatever was
/// behind the window (docs/qml-aot.md §17).
constexpr DWORD kDwmwaTransitionsForcedisabled = 3;

inline void set_transitions(HWND hwnd, BOOL disabled)
{
    DwmSetWindowAttribute(hwnd, kDwmwaTransitionsForcedisabled, &disabled, sizeof(disabled));
}

inline void dae_qt_dress_placeholder(QWindow* window)
{
    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd)
        return;
    const BOOL dark = QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark;
    DwmSetWindowAttribute(hwnd, kDwmwaUseImmersiveDarkMode, &dark, sizeof(dark));
    const int round = kDwmcprRound;
    DwmSetWindowAttribute(hwnd, kDwmwaWindowCornerPreference, &round, sizeof(round));
    set_transitions(hwnd, TRUE);
}

// The QML chrome bar is 40 dp tall and each window button 46 dp wide. These are
// physical pixels on this side because WM_NCHITTEST speaks client pixels,
// which Qt does not scale for us in a native filter.
//
// 40 holds Chrome Desktop's 6 dp top frame air above a 34 dp active tab whose
// bottom sits flush against the toolbar. `kTitleBarDp` and `TopBar.implicitHeight`
// are the same number and both are load-bearing.
constexpr double kTitleBarDp = 40.0;
constexpr double kButtonDp = 46.0;

/// Everything the native half needs to know about one window.
///
/// `QPointer` is what makes a closed window safe: QML may destroy a torn-off
/// window at any time, and a queued maximize callback or a late hit test must
/// see a null window instead of a dangling pointer.
struct WindowState
{
    QPointer<QQuickWindow> window;
    /// The QML `objectName`; what a tab drag names when it lands here.
    QString token;
    HWND hwnd = nullptr;
    qreal dpr = 1.0;
    int material = 2; // 0 mica, 1 acrylic, 2 none
    bool dark = false;
    /// The parts of the bar that must stay client areas, in dp from the
    /// client's left edge: where the tab chips are, and where the pinned `+`
    /// is. Everything else in the bar is caption, so the mark at the left and
    /// the empty strip between the chips and `+` drag the window natively and
    /// keep Aero Snap and double-click maximise.
    ///
    /// QML owns these numbers because only QML knows how wide the chips are;
    /// the chip band's right edge moves as tabs are opened and closed.
    /// `left == right` means "no client band", which is what a window with no
    /// chips gets.
    double client_left_dp = 0.0;
    double client_right_dp = 0.0;
    double plus_left_dp = 0.0;
    double plus_right_dp = 0.0;
    /// The caption button the pointer is over / holding, as a column index
    /// (0 minimise, 1 maximise, 2 close), or -1 for none. All three columns are
    /// native non-client zones now, so QML gets no mouse events for them; the
    /// filter mirrors the NC mouse state here and pushes it to the controller
    /// so the bar can paint the system hover/press wash.
    int nc_hover = -1;
    int nc_pressed = -1;
    bool nc_tracking = false;
    /// The window's `WindowController`, found once at attach. The filter sets
    /// its `ncButtonHover` / `ncButtonPressed` properties from the GUI thread.
    QPointer<QObject> controller;
};

/// The column index of a non-client caption-button hit code, or -1.
inline int nc_button_index(WPARAM hit)
{
    switch (hit) {
    case HTMINBUTTON:
        return 0;
    case HTMAXBUTTON:
        return 1;
    case HTCLOSE:
        return 2;
    default:
        return -1;
    }
}

/// Mirrors the NC button state onto the QML controller. Runs on the GUI thread
/// (native events are dispatched there), so a direct property write is safe and
/// the generated setters emit the notify signals QML binds to.
inline void notify_nc_state(WindowState& state)
{
    if (!state.controller)
        return;
    state.controller->setProperty("ncButtonHover", state.nc_hover);
    state.controller->setProperty("ncButtonPressed", state.nc_pressed);
}

inline QHash<quintptr, WindowState>& window_states()
{
    static QHash<quintptr, WindowState> value;
    return value;
}

inline quintptr window_key(HWND hwnd)
{
    return reinterpret_cast<quintptr>(hwnd);
}

inline WindowState* state_for(HWND hwnd)
{
    if (!hwnd)
        return nullptr;
    auto it = window_states().find(window_key(hwnd));
    return it == window_states().end() ? nullptr : &it.value();
}

/// Drops a stale press highlight once the physical button is up. DefWindowProc
/// owns the matching WM_NCLBUTTONUP inside its non-client tracking loop, so the
/// filter does not always see it; the maximize release poll calls this too.
inline void clear_nc_pressed(HWND hwnd)
{
    if (WindowState* state = state_for(hwnd)) {
        if (state->nc_pressed != -1) {
            state->nc_pressed = -1;
            notify_nc_state(*state);
        }
    }
}

/// The window's QML `WindowController`. There is exactly one per window; the
/// generated QObject class name carries `WindowController`, so a substring match
/// finds it without depending on the CXX-Qt namespace prefix.
inline QObject* find_controller(QQuickWindow* window)
{
    const auto children = window->findChildren<QObject*>();
    for (QObject* child : children) {
        if (QByteArray(child->metaObject()->className()).contains("WindowController"))
            return child;
    }
    return nullptr;
}

/// The system caption-icon face. Windows 11 ships Segoe Fluent Icons; Windows 10
/// ships Segoe MDL2 Assets. Both carry the exact chrome glyphs DWM draws
/// (E921/E922/E923/E8BB), so the bar's buttons read as the system's own. Empty
/// off Windows, where the bar keeps its drawn glyphs.
inline QString dae_qt_caption_icon_family()
{
    static const QString family = [] {
        if (QFontDatabase::hasFamily(QStringLiteral("Segoe Fluent Icons")))
            return QStringLiteral("Segoe Fluent Icons");
        if (QFontDatabase::hasFamily(QStringLiteral("Segoe MDL2 Assets")))
            return QStringLiteral("Segoe MDL2 Assets");
        return QString();
    }();
    return family;
}

inline int titlebar_px_for(qreal dpr)
{
    return qRound(kTitleBarDp * dpr);
}

inline int button_px_for(qreal dpr)
{
    return qRound(kButtonDp * dpr);
}

/// The thickness Windows itself uses for a resize border at this DPI. This is
/// one visible pixel wider than the QML frame line.
inline int resize_border_px_for(HWND hwnd)
{
    const UINT dpi = hwnd ? GetDpiForWindow(hwnd) : 96;
    return GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
}

/// The native hit test for the QML chrome. Screen coordinates in, one of the
/// HT* constants out.
///
/// Resize edges win over the caption because the QML frame is drawn inside
/// them; while maximized there is no resize edge, exactly as on a native
/// window. The button strip is the three rightmost `kButtonDp` columns of the
/// bar, so the layout is defined once (here) and QML draws to it. Between them
/// sits the tab band, which is the one region of the bar that has to reach
/// QML: a tab that hit-tested as caption could not be clicked, only dragged.
inline LRESULT hit_test_for(const WindowState& state, POINT screen)
{
    HWND hwnd = state.hwnd;
    const qreal dpr = state.dpr;
    RECT window_rect;
    GetWindowRect(hwnd, &window_rect);
    const bool zoomed = IsZoomed(hwnd) != FALSE;
    const int border = resize_border_px_for(hwnd);

    if (!zoomed) {
        const bool left = screen.x >= window_rect.left && screen.x < window_rect.left + border;
        const bool right = screen.x < window_rect.right && screen.x >= window_rect.right - border;
        const bool top = screen.y >= window_rect.top && screen.y < window_rect.top + border;
        const bool bottom = screen.y < window_rect.bottom && screen.y >= window_rect.bottom - border;
        if (top && left)
            return HTTOPLEFT;
        if (top && right)
            return HTTOPRIGHT;
        if (bottom && left)
            return HTBOTTOMLEFT;
        if (bottom && right)
            return HTBOTTOMRIGHT;
        if (left)
            return HTLEFT;
        if (right)
            return HTRIGHT;
        if (top)
            return HTTOP;
        if (bottom)
            return HTBOTTOM;
    }

    POINT client = screen;
    ScreenToClient(hwnd, &client);
    RECT client_rect;
    GetClientRect(hwnd, &client_rect);
    const int titlebar = titlebar_px_for(dpr);
    const int button = button_px_for(dpr);

    if (client.y >= 0 && client.y < titlebar) {
        const int right = client_rect.right;
        // All three columns are native non-client buttons. DefWindowProc owns
        // their press tracking and fires the matching system command on release
        // (SC_MINIMIZE, the maximize toggle, SC_CLOSE), and HTMAXBUTTON is what
        // opens Snap Layouts on hover. QML paints the glyphs and the hover/press
        // wash from the NC state the filter forwards; it never sees a click here.
        if (client.x >= right - 3 * button && client.x < right - 2 * button)
            return HTMINBUTTON;
        if (client.x >= right - 2 * button && client.x < right - button)
            return HTMAXBUTTON;
        if (client.x >= right - button && client.x < right)
            return HTCLOSE;
        const auto in_client_band = [&](double left, double right) {
            const int band_left = qRound(left * dpr);
            const int band_right = qRound(right * dpr);
            return band_right > band_left
                && client.x >= band_left && client.x < band_right;
        };
        if (in_client_band(state.client_left_dp, state.client_right_dp)
            || in_client_band(state.plus_left_dp, state.plus_right_dp))
            return HTCLIENT;
        return HTCAPTION;
    }

    return HTCLIENT;
}

inline void disable_blur_behind(HWND hwnd)
{
    DWM_BLURBEHIND blur{};
    blur.dwFlags = DWM_BB_ENABLE;
    blur.fEnable = FALSE;
    DwmEnableBlurBehindWindow(hwnd, &blur);
}

/// Extends (or resets) the DWM frame into the client area. Windows 11's
/// `DWMWA_SYSTEMBACKDROP_TYPE` requires an extended frame on frameless windows
/// whose `WM_NCCALCSIZE` returns 0 so DWM composites Mica/Acrylic behind the
/// transparent client pixels instead of leaving the area opaque.
inline void extend_frame_into_client(HWND hwnd, bool enabled)
{
    const MARGINS margins = enabled ? MARGINS{ -1, -1, -1, -1 } : MARGINS{ 0, 0, 0, 0 };
    DwmExtendFrameIntoClientArea(hwnd, &margins);
}

inline void style_window(HWND hwnd)
{
    LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    // Qt created the window as WS_POPUP because of FramelessWindowHint. Put
    // back the pieces of a native overlapped window that give it shadow,
    // rounded corners, the Snap contracts and a size box, while the client
    // area still covers the whole window (Qt returns 0 from WM_NCCALCSIZE for
    // a frameless window).
    style &= ~LONG_PTR(WS_POPUP | WS_CHILD);
    style |= WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
        | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
    SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                 SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);

    // Windows 11 only rounds windows it recognises as standard frames. This
    // one answers WM_NCCALCSIZE with 0 (the QML client covers the whole
    // window), and it is translucent, so DWM leaves it square unless asked.
    // Unknown on Windows 10, where the call simply fails.
    int corner = kDwmcprRound;
    DwmSetWindowAttribute(hwnd, kDwmwaWindowCornerPreference, &corner, sizeof(corner));
}

/// Gives the window the light (resource 1) or dark (resource 2) icon
/// compiled into the executable.
///
/// Windows draws the taskbar button and Alt+Tab from the window's icon; when
/// the window has none it falls back to the generic application icon, not to
/// the executable's icon. `build.rs` embeds `packaging/icons/icon.ico` as
/// resource 1 and `packaging/icons/icon-dark.ico` as resource 2.
inline void set_window_icon(HWND hwnd, bool dark)
{
    HINSTANCE instance = GetModuleHandleW(nullptr);
    const UINT dpi = GetDpiForWindow(hwnd);
    const int big_px = GetSystemMetricsForDpi(SM_CXICON, dpi);
    const int small_px = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
    const WORD res_id = dark ? 2 : 1;
    auto load = [instance](WORD id, int px) {
        HICON h = static_cast<HICON>(
            LoadImageW(instance, MAKEINTRESOURCEW(id), IMAGE_ICON, px, px, LR_SHARED));
        if (!h && id != 1) {
            h = static_cast<HICON>(
                LoadImageW(instance, MAKEINTRESOURCEW(1), IMAGE_ICON, px, px, LR_SHARED));
        }
        return h;
    };
    auto big_icon = load(res_id, big_px);
    auto small_icon = load(res_id, small_px);
    if (big_icon)
        SendMessageW(hwnd, WM_SETICON, ICON_BIG, reinterpret_cast<LPARAM>(big_icon));
    if (small_icon)
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL, reinterpret_cast<LPARAM>(small_icon));
}

inline bool set_window_acrylic_composition(
    HWND hwnd, bool enabled, DWORD gradient_color, int accent_flags = 2)
{
    using SetWindowCompositionAttributeFn = BOOL(WINAPI*)(HWND, WindowCompositionAttrData*);
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    if (!user32)
        return false;
    auto set_wca = reinterpret_cast<SetWindowCompositionAttributeFn>(
        GetProcAddress(user32, "SetWindowCompositionAttribute"));
    if (!set_wca)
        return false;

    AccentPolicy accent{};
    accent.accent_state = enabled ? kAccentEnableAcrylicBlurBehind : kAccentDisabled;
    accent.accent_flags = enabled ? accent_flags : 0;
    accent.gradient_color = enabled ? gradient_color : 0;
    accent.animation_id = 0;

    WindowCompositionAttrData data{};
    data.attrib = kWcaAccentPolicy;
    data.pv_data = &accent;
    data.cb_data = sizeof(accent);
    return set_wca(hwnd, &data) != FALSE;
}

inline bool apply_backdrop_to(HWND hwnd, int material, bool dark)
{
    if (!hwnd)
        return false;

    const BOOL dark_flag = dark ? TRUE : FALSE;
    DwmSetWindowAttribute(hwnd, kDwmwaUseImmersiveDarkMode, &dark_flag, sizeof(dark_flag));

    // Never leave an extended DWM frame behind a WS_CAPTION | WS_SYSMENU
    // window whose WM_NCCALCSIZE returns 0: DWM draws native ghost caption
    // buttons beneath QML's painted buttons inside DWMWA_CAPTION_BUTTON_BOUNDS.
    extend_frame_into_client(hwnd, false);
    disable_blur_behind(hwnd);

    if (material == 2) { // none
        set_window_acrylic_composition(hwnd, false, 0);
        int none = kDwmsbtNone;
        DwmSetWindowAttribute(hwnd, kDwmwaSystemBackdropType, &none, sizeof(none));
        BOOL off = FALSE;
        DwmSetWindowAttribute(hwnd, kDwmwaMicaEffect, &off, sizeof(off));
        return true;
    }

    if (material == 3) // Wayland-only effect
        return false;

    if (material == 1) { // acrylic
        // Qt's alpha-buffered QQuickWindow carries WS_EX_LAYERED, under which
        // Windows 11's DWMWA_SYSTEMBACKDROP_TYPE collapses to a flat grey
        // fallback (#545454). WCA_ACCENT_POLICY (ACCENT_ENABLE_ACRYLICBLURBEHIND
        // with accent_flags = 0 and a minimal non-zero alpha tint) composites
        // real live Gaussian blur while keeping WS_EX_LAYERED and avoiding
        // DWM's ghost caption buttons; TopBar paints its own Theme veil.
        int none = kDwmsbtNone;
        DwmSetWindowAttribute(hwnd, kDwmwaSystemBackdropType, &none, sizeof(none));
        BOOL off = FALSE;
        DwmSetWindowAttribute(hwnd, kDwmwaMicaEffect, &off, sizeof(off));
        const DWORD tint = dark ? 0x01202020u : 0x01F5F7F8u;
        return set_window_acrylic_composition(hwnd, true, tint, 0);
    }

    set_window_acrylic_composition(hwnd, false, 0);

    const int type = material == 0 ? kDwmsbtMainWindow
        : material == 4 ? kDwmsbtTabbedWindow
                        : kDwmsbtTransientWindow;
    const HRESULT backdrop =
        DwmSetWindowAttribute(hwnd, kDwmwaSystemBackdropType, &type, sizeof(type));

    if (FAILED(backdrop) && (material == 0 || material == 4)) {
        // The 22000-22522 band knows Mica only through the undocumented flag
        // the Tauri module's window-vibrancy version also falls back to; a
        // Mica Alt request on a build without the tabbed variant lands here too.
        BOOL on = TRUE;
        return SUCCEEDED(DwmSetWindowAttribute(hwnd, kDwmwaMicaEffect, &on, sizeof(on)));
    }
    return SUCCEEDED(backdrop);
}

/// Qt's frameless path returns 0 for every size, which makes the client the
/// whole window rect. When maximized, Windows sizes a WS_THICKFRAME window to
/// the work area *plus* the invisible resize border (11 px at 150%), so that
/// client would be 22 px larger than the work area and run under the taskbar.
/// Handing DWM the work area as the client keeps the QML content aligned while
/// the extra window area stays off-screen.
inline bool fix_zoomed_client(HWND hwnd, WPARAM wParam, LPARAM lParam, LRESULT* result)
{
    if (!wParam || !IsZoomed(hwnd))
        return false;
    auto* params = reinterpret_cast<NCCALCSIZE_PARAMS*>(lParam);
    MONITORINFO monitor{};
    monitor.cbSize = sizeof(monitor);
    if (params
        && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &monitor)) {
        params->rgrc[0] = monitor.rcWork;
        *result = 0;
        return true;
    }
    return false;
}

/// Applies the maximize toggle once the native click has unwound.
///
/// `was_zoomed` is the state *before* the press. DefWindowProc tracks the
/// non-client button itself and toggles the window on button-up, so by the
/// time the queued callback runs the state may already be the one the user
/// asked for. Comparing against the pre-click state is what keeps this from
/// undoing that toggle — reading `IsZoomed` here instead flips every click:
/// native maximize, then an immediate restore.
inline void perform_maximize_toggle(QPointer<QQuickWindow> window, bool was_zoomed)
{
    if (!window)
        return;
    auto* hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd)
        return;
    if ((IsZoomed(hwnd) != FALSE) != was_zoomed) {
        // DefWindowProc performed the same toggle; do not undo it.
        return;
    }
    if (was_zoomed)
        window->showNormal();
    else
        window->showMaximized();
}

/// Acts on the maximize button once the physical button is up.
///
/// DefWindowProc's non-client button tracking owns the matching
/// WM_NCLBUTTONUP — the filter never sees it — and maximizing from inside that
/// tracking loop re-entered Qt and crashed. A poll waits for the release, then
/// lets the loop unwind before calling Qt's window-state API.
inline void maximize_after_release(QPointer<QQuickWindow> window, bool was_zoomed)
{
    const HWND hwnd = window ? reinterpret_cast<HWND>(window->winId()) : nullptr;
    auto* timer = new QTimer(qApp);
    timer->setInterval(20);
    QObject::connect(timer, &QTimer::timeout, qApp, [timer, window, was_zoomed, hwnd]() {
        if ((GetAsyncKeyState(VK_LBUTTON) & 0x8000) != 0)
            return;
        timer->stop();
        timer->deleteLater();
        clear_nc_pressed(hwnd);
        QTimer::singleShot(80, qApp, [window, was_zoomed]() {
            perform_maximize_toggle(window, was_zoomed);
        });
    });
    timer->start();
}

/// Whether a `WM_SETTINGCHANGE` carries the personalization change.
///
/// Windows sends the same message for fonts, input languages and policies;
/// only `"ImmersiveColorSet"` moves the accent and the light/dark preference.
/// The string is the pointer Windows passes in `lParam`, valid for the call.
inline bool is_immersive_color_set(LPARAM lParam)
{
    return lParam != 0
        && std::wcscmp(reinterpret_cast<LPCWSTR>(lParam), L"ImmersiveColorSet") == 0;
}

/// Whether a `WM_DEVICECHANGE` is a volume arriving or leaving.
///
/// `DBT_DEVNODES_CHANGED` fires for every device-tree change — a mouse, a
/// webcam, a Bluetooth pair — and other device types (interfaces, ports) are
/// not mounted volumes, so only an arrival/removal with a `DBT_DEVTYP_VOLUME`
/// header moves the sidebar's disk list.
inline bool is_volume_change(WPARAM wParam, LPARAM lParam)
{
    const bool arrival = wParam == DBT_DEVICEARRIVAL;
    const bool removal = wParam == DBT_DEVICEREMOVECOMPLETE;
    if ((!arrival && !removal) || lParam == 0)
        return false;
    const auto* header = reinterpret_cast<const DEV_BROADCAST_HDR*>(lParam);
    return header->dbch_devicetype == DBT_DEVTYP_VOLUME;
}

class NativeFilter final : public QAbstractNativeEventFilter
{
public:
    bool nativeEventFilter(const QByteArray& type, void* message, qintptr* result) override
    {
        if (type != "windows_generic_MSG" && type != "windows_dispatcher_MSG")
            return false;
        auto* msg = static_cast<MSG*>(message);
        if (!msg)
            return false;

        WindowState* state = state_for(msg->hwnd);
        if (!state)
            return false;

        switch (msg->message) {
        case WM_NCHITTEST: {
            const POINT screen{ GET_X_LPARAM(msg->lParam), GET_Y_LPARAM(msg->lParam) };
            *result = hit_test_for(*state, screen);
            return true;
        }
        case WM_NCMOUSEMOVE: {
            const int idx = nc_button_index(msg->wParam);
            if (idx != state->nc_hover) {
                state->nc_hover = idx;
                notify_nc_state(*state);
            }
            // Arm the non-client leave tracker once per entry so a pointer that
            // leaves the bar straight into the client area still clears hover.
            if (idx >= 0 && !state->nc_tracking) {
                TRACKMOUSEEVENT tme{};
                tme.cbSize = sizeof(tme);
                tme.dwFlags = TME_LEAVE | TME_NONCLIENT;
                tme.hwndTrack = msg->hwnd;
                TrackMouseEvent(&tme);
                state->nc_tracking = true;
            }
            return false;
        }
        case WM_NCMOUSELEAVE:
            state->nc_tracking = false;
            if (state->nc_hover != -1 || state->nc_pressed != -1) {
                state->nc_hover = -1;
                state->nc_pressed = -1;
                notify_nc_state(*state);
            }
            return false;
        case WM_NCLBUTTONDOWN: {
            const int idx = nc_button_index(msg->wParam);
            if (idx >= 0) {
                state->nc_pressed = idx;
                state->nc_hover = idx;
                notify_nc_state(*state);
            }
            if (msg->wParam == HTMAXBUTTON)
                maximize_after_release(state->window, IsZoomed(msg->hwnd) != FALSE);
            return false;
        }
        case WM_NCLBUTTONUP: {
            const int idx = nc_button_index(msg->wParam);
            if (idx >= 0 && state->nc_pressed == idx) {
                state->nc_pressed = -1;
                notify_nc_state(*state);
            }
            return false;
        }
        case WM_NCACTIVATE:
            if (msg->wParam == FALSE
                && (state->nc_hover != -1 || state->nc_pressed != -1)) {
                state->nc_hover = -1;
                state->nc_pressed = -1;
                state->nc_tracking = false;
                notify_nc_state(*state);
            }
            return false;
        case WM_SIZE:
            if (msg->wParam == SIZE_MINIMIZED
                && (state->nc_hover != -1 || state->nc_pressed != -1)) {
                state->nc_hover = -1;
                state->nc_pressed = -1;
                state->nc_tracking = false;
                notify_nc_state(*state);
            }
            return false;
        case WM_NCCALCSIZE:
            return fix_zoomed_client(msg->hwnd, msg->wParam, msg->lParam, result);
        case WM_DPICHANGED:
            if (state->window)
                state->dpr = state->window->devicePixelRatio();
            set_window_icon(msg->hwnd, app_icon_dark_state());
            return false;
        // Windows broadcasts the three OS changes the shell follows to every
        // top-level window, so the main window is already the delivery
        // channel: no watcher thread, no hidden window. Each stays unhandled
        // for the default procedure and Qt's own translation.
        case WM_SETTINGCHANGE:
            if (is_immersive_color_set(msg->lParam))
                dae_qt::notify_system_settings_changed();
            return false;
        case WM_DWMCOLORIZATIONCOLORCHANGED:
            dae_qt::notify_system_settings_changed();
            return false;
        case WM_DEVICECHANGE:
            if (is_volume_change(msg->wParam, msg->lParam))
                dae_qt::notify_volumes_changed();
            return false;
        default:
            return false;
        }
    }
};

inline void install_filter_once()
{
    static bool installed = false;
    if (installed)
        return;
    QGuiApplication::instance()->installNativeEventFilter(new NativeFilter());
    installed = true;
}


/// Registers the window named `token` and applies the native frame.
///
/// The QML side creates the window hidden, calls this, and only then shows it.
/// `winId()` forces the platform window to exist, so the style and the
/// backdrop are in place before the first frame. Attaching twice is a no-op
/// apart from refreshing the DPR.
inline bool dae_qt_attach(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;

    install_filter_once();

    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd)
        return false;

    const quintptr key = window_key(hwnd);
    auto existing = window_states().find(key);
    if (existing != window_states().end()) {
        existing->window = window;
        existing->dpr = window->devicePixelRatio();
        if (!existing->controller)
            existing->controller = find_controller(window);
        return true;
    }

    WindowState state;
    state.window = window;
    state.token = token;
    state.hwnd = hwnd;
    state.dpr = window->devicePixelRatio();
    state.controller = find_controller(window);
    window_states().insert(key, state);

    if (!QQuickWindow::hasDefaultAlphaBuffer()) {
        // Qt's Windows QPA adds WS_EX_LAYERED whenever a frameless window has
        // a transparent `color`, even with setDefaultAlphaBuffer(false).
        // When the user opts into an opaque surface (`DAE_ALPHA_BUFFER=0`),
        // force an opaque clear color and strip WS_EX_LAYERED so DWM treats
        // the window as genuinely opaque.
        if (window->color().alpha() < 255) {
            const bool dark = QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark;
            window->setColor(dark ? QColor(0x1d, 0x1d, 0x1d) : QColor(0xf7, 0xf7, 0xf7));
        }
        LONG_PTR exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (exstyle & WS_EX_LAYERED)
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, exstyle & ~LONG_PTR(WS_EX_LAYERED));
    }

    style_window(hwnd);
    set_window_icon(hwnd, app_icon_dark_state());
    // No cloak: the window shows immediately and the QML tree paints into it
    // as it loads (the user prefers a visible-but-empty first moment over a
    // delayed appearance; see docs/qml-aot.md §17 for the tradeoff).

    // The HWND key must go away with the window: Windows recycles handles, and
    // a stale entry would hit-test a new window with the old DPR and material.
    QObject::connect(window, &QObject::destroyed, qApp, [key](QObject*) {
        window_states().remove(key);
    });
    return true;
}

inline bool dae_qt_apply_backdrop(const QString& token, int material, bool dark)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    HWND hwnd = reinterpret_cast<HWND>(window->winId());
    WindowState* state = state_for(hwnd);
    if (!state)
        return false;

    state->material = material;
    state->dark = dark;
    if (!QQuickWindow::hasDefaultAlphaBuffer()) {
        if (window->color().alpha() < 255)
            window->setColor(dark ? QColor(0x1d, 0x1d, 0x1d) : QColor(0xf7, 0xf7, 0xf7));
        LONG_PTR exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (exstyle & WS_EX_LAYERED) {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, exstyle & ~LONG_PTR(WS_EX_LAYERED));
            SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
    }
    return apply_backdrop_to(hwnd, material, dark);
}

inline QHash<quintptr, bool>& popup_native_chrome()
{
    static QHash<quintptr, bool> map;
    return map;
}

inline bool windows_transparency_enabled()
{
    DWORD value = 1;
    DWORD size = sizeof(value);
    const LSTATUS status = RegGetValueW(
        HKEY_CURRENT_USER,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        L"EnableTransparency",
        RRF_RT_REG_DWORD,
        nullptr,
        &value,
        &size);
    if (status == ERROR_SUCCESS)
        return value != 0;
    return true;
}

/// Registers an independent popup `Window` (`Qt.Tool` on Windows), binds it
/// to its owner HWND so it floats above `owner` without appearing in Alt+Tab,
/// disables conflicting DWM reveal transitions, and enables Windows 11 rounded
/// corners and native drop shadow.
inline bool dae_qt_attach_popup(const QString& token, const QString& owner_token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;

    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd)
        return false;

    if (!owner_token.isEmpty()) {
        if (QQuickWindow* owner = find_window_by_token(owner_token)) {
            if (const HWND owner_hwnd = reinterpret_cast<HWND>(owner->winId())) {
                SetWindowLongPtrW(
                    hwnd, GWLP_HWNDPARENT, reinterpret_cast<LONG_PTR>(owner_hwnd));
            }
        }
    }

    int corner = kDwmcprRound;
    const HRESULT corner_hr = DwmSetWindowAttribute(
        hwnd, kDwmwaWindowCornerPreference, &corner, sizeof(corner));
    const bool native_chrome = SUCCEEDED(corner_hr) != FALSE;

    const quintptr key = window_key(hwnd);
    if (!popup_native_chrome().contains(key)) {
        QObject::connect(window, &QObject::destroyed, qApp, [key](QObject*) {
            popup_native_chrome().remove(key);
        });
    }
    popup_native_chrome().insert(key, native_chrome);

    set_transitions(hwnd, TRUE);
    disable_blur_behind(hwnd);
    return true;
}

/// Applies native Acrylic behind-window blur to a popup `HWND` via
/// `WCA_ACCENT_POLICY`, keeping DWM rounded corners, shadow, and 1px border
/// aligned with the active light/dark theme even when focus moves between parent
/// and submenu windows. Returns `true` only when native behind-window blur is
/// actively composited; `false` directs QML to paint a solid `Theme.raised` surface.
inline bool dae_qt_apply_popup_backdrop_tone(
    const QString& token, bool blur_requested, bool dark, int tone)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd)
        return false;

    const bool effective_dark = (tone == 1) ? !dark : dark;
    const BOOL immersive_dark = effective_dark ? TRUE : FALSE;
    DwmSetWindowAttribute(
        hwnd, kDwmwaUseImmersiveDarkMode, &immersive_dark, sizeof(immersive_dark));

    int corner = kDwmcprRound;
    DwmSetWindowAttribute(hwnd, kDwmwaWindowCornerPreference, &corner, sizeof(corner));

    // COLORREF is 0x00BBGGRR. Match subtle 1px Windows 11 flyout border.
    const DWORD border = effective_dark ? 0x00454545u : 0x00D8D8D8u;
    DwmSetWindowAttribute(hwnd, kDwmwaBorderColor, &border, sizeof(border));

    const bool want_blur = blur_requested && windows_transparency_enabled();
    // Accent gradient is 0xAABBGGRR. Tone 1 matches Theme.inverseSurface
    // (#E3E3E3 on dark themes, #303134 on light themes).
    const DWORD tint = tone == 1
        ? (dark ? 0xD9E3E3E3u : 0xD9343130u)
        : (dark ? 0xC42B2B2Bu : 0xD6F6F6F6u);
    const bool active_blur = want_blur && set_window_acrylic_composition(hwnd, true, tint);
    if (!active_blur)
        set_window_acrylic_composition(hwnd, false, 0);

    window->update();
    return active_blur;
}

inline bool dae_qt_apply_popup_backdrop(
    const QString& token, bool blur_requested, bool dark)
{
    return dae_qt_apply_popup_backdrop_tone(token, blur_requested, dark, 0);
}

/// Returns how popup window corners/chrome are composited:
/// `0` = opaque fallback surface, `1` = QML rounded transparent plate,
/// `2` = native Windows 11 DWM rounded corners + 1px border + drop shadow.
inline int dae_qt_popup_chrome_mode(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return 0;
    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd && popup_native_chrome().value(window_key(hwnd), false))
        return 2;
    return window->format().alphaBufferSize() > 0 ? 1 : 0;
}

/// Records which horizontal slices of the 38 dp bar must hit-test as client,
/// in dp from the client's left edge: first the tab chips, then the pinned `+`.
/// Called by the top bar whenever the number or the width of the tabs changes.
///
/// QML owns the numbers, but they are geometry and can be stale for a frame
/// while tabs are rebuilt or the window is resized. Clamping here keeps a stale
/// band from swallowing the drag strip or the window buttons: the band may not
/// start before the client edge or reach into the three button columns.
inline bool dae_qt_set_caption_client(
    const QString& token,
    double left,
    double right,
    double plus_left,
    double plus_right)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    WindowState* state = state_for(reinterpret_cast<HWND>(window->winId()));
    if (!state)
        return false;
    const double max_right = window->width() > 0.0
        ? window->width() - 3.0 * kButtonDp : right;
    const auto store_band = [&](double band_left, double band_right,
                                double& out_left, double& out_right) {
        band_left = qMax(0.0, band_left);
        band_right = qMin(band_right, max_right);
        if (band_right > band_left) {
            out_left = band_left;
            out_right = band_right;
        } else {
            out_left = 0.0;
            out_right = 0.0;
        }
    };
    store_band(left, right, state->client_left_dp, state->client_right_dp);
    store_band(plus_left, plus_right,
               state->plus_left_dp, state->plus_right_dp);
    return true;
}

/// Windows composites Mica/Acrylic itself; the generic blur capability is the
/// Wayland/macOS path and has nothing to advertise here.
inline bool dae_qt_blur_supported()
{
    return false;
}

/// The HWND the Windows Share interop needs. QML's `Window` exposes no
/// `winId`, so this is the one place the native handle crosses into Rust.
inline double dae_qt_native_handle(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    return window ? static_cast<double>(window->winId()) : 0.0;
}

#else // !Q_OS_WIN

inline void dae_qt_dress_placeholder(QWindow*) {}

/// No system caption-icon face off Windows; the bar keeps its drawn glyphs.
inline QString dae_qt_caption_icon_family()
{
    return QString();
}

#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)

// Wayland background blur through `ext-background-effect-v1`. Qt does not
// expose the effect, but it owns the `wl_display` and the `wl_surface` this
// code has to extend: the public native interface hands over both, and the
// generated protocol bindings (wayland-scanner 1.26) are compiled into this
// file. On X11 there is no such surface and the effect is unavailable.

/// The extension is bound once per process: the registry and the manager do
/// not belong to a window, and binding a second manager for every window would
/// just add roundtrips.
struct WaylandBackgroundEffect
{
    wl_display* display = nullptr;
    wl_compositor* compositor = nullptr;
    ext_background_effect_manager_v1* manager = nullptr;
    xdg_activation_v1* activation = nullptr;
    zxdg_importer_v2* foreign_importer = nullptr;
    bool blur = false;
    bool toplevel_drag = false;
    bool initialized = false;

    bool supported() const { return manager && blur; }
};

struct WaylandRegistryState
{
    WaylandBackgroundEffect* effect;
};

inline void wayland_global(void* data, wl_registry* registry, uint32_t name,
                           const char* interface, uint32_t version)
{
    auto* state = static_cast<WaylandRegistryState*>(data);
    if (std::strcmp(interface, "xdg_toplevel_drag_manager_v1") == 0) {
        state->effect->toplevel_drag = true;
        return;
    }
    if (std::strcmp(interface, xdg_activation_v1_interface.name) == 0) {
        if (!state->effect->activation) {
            state->effect->activation = static_cast<xdg_activation_v1*>(
                wl_registry_bind(registry, name, &xdg_activation_v1_interface,
                                 qMin(version, 1u)));
        }
        return;
    }
    if (std::strcmp(interface, zxdg_importer_v2_interface.name) == 0) {
        if (!state->effect->foreign_importer) {
            state->effect->foreign_importer = static_cast<zxdg_importer_v2*>(
                wl_registry_bind(registry, name, &zxdg_importer_v2_interface,
                                 qMin(version, 1u)));
        }
        return;
    }
    if (std::strcmp(interface, ext_background_effect_manager_v1_interface.name) != 0)
        return;
    if (state->effect->manager)
        return;
    state->effect->manager = static_cast<ext_background_effect_manager_v1*>(
        wl_registry_bind(registry, name, &ext_background_effect_manager_v1_interface,
                         qMin(version, 1u)));
}

inline void wayland_global_remove(void*, wl_registry*, uint32_t) {}

/// The capability is the compositor's answer to "can you blur". It is sent
/// when the global is bound and again whenever it changes, so the listener
/// has to stay alive for the lifetime of the manager.
inline void wayland_capabilities(void* data, ext_background_effect_manager_v1*, uint32_t flags)
{
    static_cast<WaylandBackgroundEffect*>(data)->blur =
        (flags & EXT_BACKGROUND_EFFECT_MANAGER_V1_CAPABILITY_BLUR) != 0;
}

inline WaylandBackgroundEffect& wayland_background_effect()
{
    static WaylandBackgroundEffect effect;
    if (effect.initialized)
        return effect;
    effect.initialized = true;

    // `wayland-egl` was the Qt 5 name; Qt 6 reports plain "wayland" for every
    // Wayland integration, but the prefix keeps this from missing a variant.
    if (!QGuiApplication::platformName().startsWith(QStringLiteral("wayland")))
        return effect;

    // `nativeInterface()` is a member, so it needs an instance; the macro is
    // the QGuiApplication cast of the one `QCoreApplication::instance()`.
    auto* app = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    if (!app)
        return effect;
    effect.display = app->display();
    effect.compositor = app->compositor();
    if (!effect.display || !effect.compositor)
        return effect;

    WaylandRegistryState state{ &effect };
    static const wl_registry_listener registry_listener{ wayland_global,
                                                         wayland_global_remove };
    static const ext_background_effect_manager_v1_listener manager_listener{
        wayland_capabilities
    };

    // A private queue means the blocking roundtrips below dispatch only these
    // bindings. Qt's own queue keeps whatever it already had pending, which is
    // the same split `linux_graphics.rs` used for its startup probe.
    wl_event_queue* queue = wl_display_create_queue(effect.display);
    wl_registry* registry = wl_display_get_registry(effect.display);
    if (queue && registry) {
        wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(registry), queue);
        wl_registry_add_listener(registry, &registry_listener, &state);
        wl_display_roundtrip_queue(effect.display, queue);

        if (effect.manager) {
            // The manager advertises one capability, blur, and a compositor
            // that binds it without that capability is not a real
            // configuration. Taking it optimistically is what keeps the
            // alpha-buffer decision (`alpha_buffer_needed`, made before the
            // first window) to a single blocking roundtrip: the bind request
            // is flushed only after this roundtrip returns, so a second one
            // would exist solely to read back what was just assumed. The
            // capability event is still delivered to the listener below on
            // Qt's own dispatch, and corrects the flag if some compositor
            // disagrees.
            effect.blur = true;
            wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(effect.manager), queue);
            ext_background_effect_manager_v1_add_listener(effect.manager, &manager_listener,
                                                          &effect);
            // Capability changes are rare but not one-shot; they have to reach
            // the listener through Qt's own dispatch once this queue is gone.
            wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(effect.manager), nullptr);
        }
    }
    if (registry)
        wl_registry_destroy(registry);
    if (queue)
        wl_event_queue_destroy(queue);
    return effect;
}

struct WaylandBlurSurface
{
    ext_background_effect_surface_v1* effect = nullptr;
    // The wl_surface `effect` was created for. Qt may destroy and recreate
    // the platform surface across hide/show cycles (pooled menu windows);
    // the old effect is then inert server-side, and set_blur_region on it
    // is a surface_destroyed protocol error (fatal with niri).
    wl_surface* surface = nullptr;
    // Set when the window hides: the surface may be gone, or may have been
    // recreated (possibly reusing the same client pointer). The effect
    // must be destroyed and rebound before any further region update —
    // and rebound only after that destroy, because creating a second
    // effect on a still-attached surface is background_effect_exists.
    bool stale = false;
    // Cached geometry of the last committed blur region so duplicate resize /
    // margin adjustment signals do not spam `set_blur_region` before map.
    int last_width = -1;
    int last_height = -1;
    int last_margin = -1;
    int last_radius = -1;
};

inline QHash<quintptr, WaylandBlurSurface>& wayland_blur_surfaces()
{
    static QHash<quintptr, WaylandBlurSurface> surfaces;
    return surfaces;
}

inline wl_surface* wayland_surface_for(QQuickWindow* window)
{
    auto* native = QGuiApplication::platformNativeInterface();
    if (!native)
        return nullptr;
    return static_cast<wl_surface*>(native->nativeResourceForWindow("surface", window));
}

inline bool wayland_activate_window(QQuickWindow* window, const QString& token)
{
    if (!window || token.isEmpty())
        return false;
    auto& effect = wayland_background_effect();
    if (!effect.activation || !effect.display)
        return false;
    wl_surface* surface = wayland_surface_for(window);
    if (!surface)
        return false;
    const QByteArray utf8 = token.toUtf8();
    xdg_activation_v1_activate(effect.activation, utf8.constData(), surface);
    wl_display_flush(effect.display);
    return true;
}

/// The visible plate inside a popup window: a rounded rectangle in
/// surface-local coordinates. Matches the QML plate radius row by row.
inline QRegion rounded_plate_region(const QRect& rect, int radius)
{
    if (rect.isEmpty())
        return QRegion();
    const int r = qBound(0, radius, qMin(rect.width(), rect.height()) / 2);
    if (r <= 0)
        return QRegion(rect);
    QRegion region;
    for (int row = 0; row < r; ++row) {
        const double dy = r - (row + 0.5);
        const double chord = std::sqrt(qMax(0.0, double(r) * r - dy * dy));
        const int inset = int(std::ceil(r - chord));
        const int span = rect.width() - inset * 2;
        if (span > 0) {
            region += QRect(rect.x() + inset, rect.y() + row, span, 1);
            region += QRect(rect.x() + inset,
                            rect.y() + rect.height() - 1 - row, span, 1);
        }
    }
    if (rect.height() > r * 2)
        region += QRect(rect.x(), rect.y() + r, rect.width(), rect.height() - r * 2);
    return region;
}

/// Keeps popup input on the visible plate so clicks in the transparent shadow
/// margin reach the host window (where the dismiss filter closes the popup).
inline void update_popup_input_region(QQuickWindow* window, int margin,
                                      double full_width, double full_height)
{
    const int width = qRound(full_width);
    const int height = qRound(full_height);
    const int plate_width = width - margin * 2;
    const int plate_height = height - margin * 2;
    if (margin <= 0 || plate_width <= 0 || plate_height <= 0) {
        if (window->property("_daeInputMaskKey").isValid()) {
            window->setProperty("_daeInputMaskKey", QVariant());
            window->setMask(QRegion());
        }
        return;
    }
    const int radius = qBound(0, window->property("popupBlurRadius").toInt(),
                              qMin(plate_width, plate_height) / 2);
    const quint64 mask_key = (quint64(width & 0xffff) << 32)
        | (quint64(height & 0xffff) << 16)
        | (quint64(margin & 0xff) << 8)
        | quint64(radius & 0xff);
    const QVariant stored_key = window->property("_daeInputMaskKey");
    if (stored_key.isValid() && stored_key.toULongLong() == mask_key)
        return;
    window->setProperty("_daeInputMaskKey", mask_key);
    window->setMask(rounded_plate_region(
        QRect(margin, margin, plate_width, plate_height), radius));
}

inline void update_blur_region(QQuickWindow* window)
{
    if (window->property("_daeApplyingPopupMargins").toBool())
        return;
    auto& surfaces = wayland_blur_surfaces();
    auto it = surfaces.find(reinterpret_cast<quintptr>(window));
    if (it == surfaces.end() || !it->effect)
        return;
    auto& effect = wayland_background_effect();
    if (!effect.compositor || !effect.manager)
        return;

    // A hide/show cycle may have destroyed and recreated the wl_surface
    // under a still-living QWindow (see `stale`). Destroying an inert
    // effect object is the one safe request on it; set_blur_region is
    // not. Destroy first, then bind fresh to the current surface.
    wl_surface* surface = wayland_surface_for(window);
    if (!surface)
        return;
    if (it->stale || surface != it->surface) {
        ext_background_effect_surface_v1_destroy(it->effect);
        it->effect = ext_background_effect_manager_v1_get_background_effect(effect.manager,
                                                                             surface);
        it->surface = surface;
        it->stale = false;
        it->last_width = -1;
        it->last_height = -1;
        it->last_margin = -1;
        it->last_radius = -1;
        if (!it->effect)
            return;
    }

    const int w = window->width();
    const int h = window->height();
    const int margin = qMax(0, window->property("popupShadowMargin").toInt());
    const int radius = window->property("popupBlurRadius").toInt();
    if (it->last_width == w && it->last_height == h
        && it->last_margin == margin && it->last_radius == radius) {
        return;
    }

    wl_region* region = wl_compositor_create_region(effect.compositor);
    if (!region)
        return;
    // Surface-local coordinates are logical pixels, which is what QWindow
    // reports. The compositor clips the region to the surface, so a resize
    // only needs a fresh region at the new size. Popup windows that paint a
    // shadow inset the visible glass plate by `popupShadowMargin`, so blur
    // must stay inside the plate instead of blurring the transparent margin.
    const int blur_width = w - margin * 2;
    const int blur_height = h - margin * 2;
    if (blur_width <= 0 || blur_height <= 0) {
        wl_region_add(region, 0, 0, qMax(1, w), qMax(1, h));
    } else {
        // The plate is a rounded rectangle, so a rectangular blur region lets
        // the blur show through the corner cut-outs outside the plate. Build
        // the region as the plate's rounded shape: one horizontal span per
        // row through each corner arc, matching the QML plate radius.
        const QRegion plate = rounded_plate_region(
            QRect(margin, margin, blur_width, blur_height), radius);
        for (const QRect& rect : plate)
            wl_region_add(region, rect.x(), rect.y(), rect.width(), rect.height());
    }
    ext_background_effect_surface_v1_set_blur_region(it->effect, region);
    wl_region_destroy(region);
    it->last_width = w;
    it->last_height = h;
    it->last_margin = margin;
    it->last_radius = radius;
}

inline bool set_wayland_blur(QQuickWindow* window, bool enabled);

class WaylandBlurResizeFilter final : public QObject
{
public:
    explicit WaylandBlurResizeFilter(QQuickWindow* window)
        : QObject(window), m_window(window) {}

    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (watched == m_window && event->type() == QEvent::Resize) {
            if (!m_window->property("_daeApplyingPopupMargins").toBool())
                update_blur_region(m_window);
        }
        return false;
    }

private:
    QQuickWindow* m_window;
};

inline bool set_wayland_blur(QQuickWindow* window, bool enabled)
{
    auto& effect = wayland_background_effect();

    const quintptr key = reinterpret_cast<quintptr>(window);
    auto& surfaces = wayland_blur_surfaces();
    auto it = surfaces.find(key);

    if (!enabled) {
        if (it != surfaces.end() && it->effect) {
            // Destroying the object removes the effect on the next commit;
            // there is no need to send a null region first. Skip the
            // request when the platform surface is already gone (object
            // inert server-side; a request may be a protocol error).
            if (window->handle()) {
                ext_background_effect_surface_v1_destroy(it->effect);
                window->update();
            }
            it->effect = nullptr;
            it->surface = nullptr;
            it->stale = false;
            it->last_width = -1;
            it->last_height = -1;
            it->last_margin = -1;
            it->last_radius = -1;
        }
        return true;
    }

    if (!effect.supported())
        return false;

    if (it == surfaces.end() || !it->effect) {
        wl_surface* surface = wayland_surface_for(window);
        if (!surface)
            return false;
        auto* proxy =
            ext_background_effect_manager_v1_get_background_effect(effect.manager, surface);
        if (!proxy)
            return false;

        if (it == surfaces.end()) {
            surfaces.insert(key, WaylandBlurSurface{ proxy, surface });
            // The key is the window address, which the allocator may reuse. It
            // has to go away with the window so a torn-off one never inherits
            // the previous effect.
            QObject::connect(window, &QObject::destroyed, qApp, [key](QObject*) {
                auto& surfaces = wayland_blur_surfaces();
                auto it = surfaces.find(key);
                if (it == surfaces.end())
                    return;
                // ~QWindow has already destroyed the platform wl_surface
                // by the time QObject::destroyed fires, so no request may
                // be sent on the (inert) effect object here. The
                // compositor drops it with the surface; only the local
                // proxy leaks, once per destroyed window.
                surfaces.erase(it);
            });
            // Hiding may destroy the platform surface under a pooled
            // window (menus, toasts). Mark the entry stale (keeping the
            // pointers) so the next update destroys the possibly-inert
            // object before rebinding — never create a second effect
            // while the first may still be attached.
            QObject::connect(window, &QWindow::visibleChanged, window,
                             [key](bool visible) {
                                 if (visible)
                                     return;
                                 auto& surfaces = wayland_blur_surfaces();
                                 auto it = surfaces.find(key);
                                 if (it != surfaces.end()) {
                                     it->stale = true;
                                     it->last_width = -1;
                                     it->last_height = -1;
                                     it->last_margin = -1;
                                     it->last_radius = -1;
                                 }
                             });
            if (!window->property("_daeBlurResizeFilter").toBool()) {
                window->setProperty("_daeBlurResizeFilter", true);
                window->installEventFilter(new WaylandBlurResizeFilter(window));
            }
        } else {
            it->effect = proxy;
            it->surface = surface;
            it->stale = false;
            it->last_width = -1;
            it->last_height = -1;
            it->last_margin = -1;
            it->last_radius = -1;
        }
    }

    update_blur_region(window);
    // The region is double-buffered state. Without a commit the compositor
    // would not see it until the window happens to redraw, which a settings
    // change with no animation might never trigger.
    window->update();
    return true;
}

inline bool dae_qt_blur_supported()
{
    return wayland_background_effect().supported();
}

inline bool dae_qt_apply_blur(const QString& token, bool enabled, bool)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    return set_wayland_blur(window, enabled);
}

#elif defined(Q_OS_MACOS)

/// `NSVisualEffectView` exists on every macOS release Qt 6 supports, so the
/// only question is whether the user wants it.
inline bool dae_qt_blur_supported()
{
    return true;
}

inline bool dae_qt_apply_blur(const QString& token, bool enabled, bool dark)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    // On macOS Qt's WId is the window's NSView.
    return ::dae_qt_macos_apply_blur(reinterpret_cast<void*>(window->winId()), enabled, dark);
}

#else // neither Wayland nor macOS

inline bool dae_qt_blur_supported()
{
    return false;
}

inline bool dae_qt_apply_blur(const QString&, bool, bool)
{
    return false;
}

#endif // platform blur support

// There is no native frame to style and no hit test to feed. Keep the contract
// the Rust bridge and QML rely on: false means "no such window", true means the
// request was accepted. Attach still forces the platform window to exist so the
// hidden-window ordering in QML (`attach`, then show) is the same everywhere.
inline bool dae_qt_attach(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    window->winId();
    if (window->icon().isNull() && !QGuiApplication::windowIcon().isNull())
        window->setIcon(QGuiApplication::windowIcon());
    return true;
}

/// Windows draws Mica/Acrylic; Wayland and macOS may draw a background blur.
/// Everything else keeps the solid chrome.
inline bool dae_qt_apply_backdrop(const QString& token, int material, bool dark)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    if (material == 3) // blur
        return dae_qt_apply_blur(token, true, dark);
    if (material == 2) { // none
        dae_qt_apply_blur(token, false, dark);
        return true;
    }
    return false;
}

inline bool dae_qt_attach_popup(const QString& token, const QString& owner_token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    if (!owner_token.isEmpty()) {
        if (QQuickWindow* owner = find_window_by_token(owner_token)) {
            if (window->transientParent() != owner)
                window->setTransientParent(owner);
        }
    }
    window->winId();
    if (window->icon().isNull() && !QGuiApplication::windowIcon().isNull())
        window->setIcon(QGuiApplication::windowIcon());
    return true;
}

inline bool dae_qt_apply_popup_backdrop_tone(
    const QString& token, bool blur_requested, bool dark, int tone)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
    Q_UNUSED(dark)
    Q_UNUSED(tone)
    if (!blur_requested) {
        set_wayland_blur(window, false);
        return false;
    }
    return set_wayland_blur(window, true);
#elif defined(Q_OS_MACOS)
    const bool effective_dark = (tone == 1) ? !dark : dark;
    const bool applied = ::dae_qt_macos_apply_popup_blur(
        reinterpret_cast<void*>(window->winId()), blur_requested, effective_dark, 12.0);
    return blur_requested && applied;
#else
    Q_UNUSED(blur_requested)
    Q_UNUSED(dark)
    Q_UNUSED(tone)
    return false;
#endif
}

inline bool dae_qt_apply_popup_backdrop(
    const QString& token, bool blur_requested, bool dark)
{
    return dae_qt_apply_popup_backdrop_tone(token, blur_requested, dark, 0);
}

inline int dae_qt_popup_chrome_mode(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return 0;
    return window->format().alphaBufferSize() > 0 ? 1 : 0;
}

/// The caption band is a Windows hit-test input. QML's drag and resize
/// handlers are the portable equivalent, so this is accepted and ignored.
inline bool dae_qt_set_caption_client(
    const QString& token, double, double, double, double)
{
    return find_window_by_token(token) != nullptr;
}

/// Sharing is a Windows feature; no caller on this platform asks for a
/// native handle, and there is no share sheet to hand it to.
inline double dae_qt_native_handle(const QString&)
{
    return 0.0;
}

#endif // Q_OS_WIN

inline bool dae_qt_is_wayland()
{
#if defined(Q_OS_LINUX)
    return QGuiApplication::instance()
        && QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
#else
    return false;
#endif
}

inline bool dae_qt_supports_toplevel_drag()
{
#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
    return wayland_background_effect().toplevel_drag;
#else
    return false;
#endif
}

/// Builds the light or dark multi-size QIcon from embedded QRC assets.
inline QIcon build_app_icon(bool dark)
{
    struct IconAsset {
        const char* path;
        int size;
    };
    static const IconAsset kLightAssets[] = {
        { ":/qt/qml/dae/qml/assets/dae-icon-16.png", 16 },
        { ":/qt/qml/dae/qml/assets/dae-icon-24.png", 24 },
        { ":/qt/qml/dae/qml/assets/dae-icon-32.png", 32 },
        { ":/qt/qml/dae/qml/assets/dae-icon-48.png", 48 },
        { ":/qt/qml/dae/qml/assets/dae-icon-64.png", 64 },
        { ":/qt/qml/dae/qml/assets/dae-icon.png", 128 },
        { ":/qt/qml/dae/qml/assets/dae-icon@2x.png", 256 },
    };
    static const IconAsset kDarkAssets[] = {
        { ":/qt/qml/dae/qml/assets/dae-icon-dark-16.png", 16 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark-24.png", 24 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark-32.png", 32 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark-48.png", 48 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark-64.png", 64 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark.png", 128 },
        { ":/qt/qml/dae/qml/assets/dae-icon-dark@2x.png", 256 },
    };

    const auto load_set = [](const IconAsset* assets, size_t count) {
        QIcon icon;
        for (size_t i = 0; i < count; ++i) {
            const QString path = QString::fromLatin1(assets[i].path);
            if (QFile::exists(path))
                icon.addFile(path, QSize(assets[i].size, assets[i].size));
        }
        return icon;
    };

    if (dark) {
        QIcon icon = load_set(kDarkAssets, sizeof(kDarkAssets) / sizeof(kDarkAssets[0]));
        if (!icon.isNull())
            return icon;
    }
    return load_set(kLightAssets, sizeof(kLightAssets) / sizeof(kLightAssets[0]));
}

/// Switches the process-wide and open-window app icons to match the OS theme.
inline void dae_qt_apply_app_icon(bool dark)
{
    if (!QGuiApplication::instance())
        return;

    app_icon_dark_flag().store(dark, std::memory_order_relaxed);
    const QIcon icon = build_app_icon(dark);
    if (!icon.isNull())
        QGuiApplication::setWindowIcon(icon);

    for (QWindow* window : QGuiApplication::topLevelWindows()) {
        if (!window)
            continue;
        if (!icon.isNull())
            window->setIcon(icon);
#ifdef Q_OS_WIN
        if (window->handle())
            set_window_icon(reinterpret_cast<HWND>(window->winId()), dark);
#elif defined(Q_OS_LINUX)
        // Wayland xdg_toplevel_icon_manager_v1.set_icon is double-buffered
        // state, so commit even when QML itself does not repaint.
        if (auto* quick = qobject_cast<QQuickWindow*>(window); quick && quick->isVisible())
            quick->update();
#endif
    }
}

/// Sets the process-wide application identity before any window is created.
///
/// The Rust caller (`window::apply_app_identity`) invokes `apply_app_icon`
/// immediately afterwards so the embedded icon set is built once rather than
/// twice.
///
/// Linux relies on this in two places: X11 reads `_NET_WM_ICON` from the
/// window icon (`QGuiApplication::windowIcon()`), and Wayland matches the
/// running window to `dae.desktop` via `xdg_toplevel::set_app_id`
/// (`QGuiApplication::desktopFileName()`). Without it, Linux panels, docks,
/// Alt+Tab and Wayland overview switchers show a blank or generic icon.
inline void dae_qt_apply_app_identity()
{
    if (!QGuiApplication::instance())
        return;

    QCoreApplication::setApplicationName(QStringLiteral("dae"));
    QGuiApplication::setApplicationDisplayName(QStringLiteral("dae"));
    QGuiApplication::setDesktopFileName(QStringLiteral("dae"));
}

enum class TextRenderMode {
    Qt,
    Native,
    Curve,
};

/// Which QML text render path the shell uses.
/// Defaults to `QtTextRendering` on all platforms: on Windows,
/// `NativeTextRendering` + `PreferVerticalHinting` over an alpha-buffered
/// frameless window loses smooth ClearType blending and makes small UI glyphs
/// look jagged/blurry. `DAE_TEXT_RENDER` accepts `qt`, `native`, or `curve`
/// (`QQuickWindow::CurveTextRendering`, Qt 6.7+) for startup A/B comparison.
inline TextRenderMode dae_text_render_mode()
{
    const QByteArray value = qgetenv("DAE_TEXT_RENDER").trimmed().toLower();
    if (value == "curve" || value == "curvetextrendering" || value == "curverendering")
        return TextRenderMode::Curve;
    if (value == "native" || value == "nativetextrendering")
        return TextRenderMode::Native;
    if (value == "qt" || value == "qtrendering" || value == "default")
        return TextRenderMode::Qt;
    return TextRenderMode::Qt;
}

inline bool dae_text_render_native()
{
    return dae_text_render_mode() == TextRenderMode::Native;
}

/// A translucent QQuickWindow needs its default alpha buffer switched on
/// before the first window is created. Called from `main` before the engine
/// loads QML.
///
/// `translucent` is the Rust side's decision (`window::alpha_buffer_needed`):
/// an ARGB surface is only worth its compositing and blending cost where a
/// backdrop can actually show through it. On Linux that means Wayland with
/// `ext-background-effect-v1`; X11 and blurless compositors stay opaque.
/// Windows and macOS keep it, because DWM and `NSVisualEffectView` can always
/// composite (and a live settings toggle must not find an opaque surface).
inline void dae_qt_enable_alpha(bool translucent)
{
    QQuickWindow::setDefaultAlphaBuffer(translucent);
    // Process-wide and read by every QML Text when it is created, so this has
    // to run before the first window exists. Keep Qt's antialiased
    // distance-field glyphs by default across transparent alpha-buffered
    // windows and fractional DPRs; `DAE_TEXT_RENDER=native` or `curve` opts
    // into `NativeTextRendering` (+ `PreferVerticalHinting`) or
    // `CurveTextRendering` for startup A/B.
    const TextRenderMode mode = dae_text_render_mode();
    QQuickWindow::TextRenderType render_type = QQuickWindow::QtTextRendering;
    QString label = QStringLiteral("qt");
    switch (mode) {
    case TextRenderMode::Native:
        render_type = QQuickWindow::NativeTextRendering;
        label = QStringLiteral("native+vertical");
        break;
    case TextRenderMode::Curve:
#if QT_VERSION >= QT_VERSION_CHECK(6, 7, 0)
        render_type = QQuickWindow::CurveTextRendering;
        label = QStringLiteral("curve");
#else
        render_type = QQuickWindow::QtTextRendering;
        label = QStringLiteral("qt (curve unavailable)");
#endif
        break;
    case TextRenderMode::Qt:
        break;
    }
    QQuickWindow::setTextRenderType(render_type);
    dae_qt_startup_mark(QStringLiteral("text-render [%1]").arg(label));
}

/// The platform faces behind the bundled UI family. Google Sans Flex is
/// Latin, Greek and Cyrillic only — no CJK, no icon block — so every Chinese
/// glyph, and anything else the bundled face lacks, resolves here: the system
/// face, per glyph. macOS
/// and Linux name their CJK families directly; Windows resolves through the
/// UI language id, which is more authoritative than the locale because
/// Windows 11 reports plain "Segoe UI" as its non-client font even on a
/// Chinese system.
inline QStringList dae_qt_ui_fallback_families()
{
    QStringList preferred;
#if defined(Q_OS_WIN)
    const LANGID language = GetUserDefaultUILanguage();
    switch (PRIMARYLANGID(language)) {
    case LANG_CHINESE:
        switch (SUBLANGID(language)) {
        case SUBLANG_CHINESE_SIMPLIFIED:
        case SUBLANG_CHINESE_SINGAPORE:
            preferred << QStringLiteral("Microsoft YaHei UI")
                      << QStringLiteral("Microsoft YaHei");
            break;
        default:
            preferred << QStringLiteral("Microsoft JhengHei UI")
                      << QStringLiteral("Microsoft JhengHei");
            break;
        }
        break;
    case LANG_JAPANESE:
        preferred << QStringLiteral("Yu Gothic UI")
                  << QStringLiteral("Yu Gothic");
        break;
    case LANG_KOREAN:
        preferred << QStringLiteral("Malgun Gothic");
        break;
    default:
        break;
    }
    preferred << QStringLiteral("Segoe UI Variable Text")
              << QStringLiteral("Segoe UI");
#elif defined(Q_OS_MACOS)
    if (QLocale::system().script() == QLocale::TraditionalHanScript) {
        preferred << QStringLiteral("PingFang TC")
                  << QStringLiteral("Heiti TC");
    } else {
        preferred << QStringLiteral("PingFang SC")
                  << QStringLiteral("Hiragino Sans GB");
    }
    preferred << QStringLiteral("Helvetica Neue");
#else
    if (QLocale::system().script() == QLocale::TraditionalHanScript) {
        preferred << QStringLiteral("Noto Sans CJK TC")
                  << QStringLiteral("Noto Sans TC");
    } else {
        preferred << QStringLiteral("Noto Sans CJK SC")
                  << QStringLiteral("Noto Sans SC");
    }
    preferred << QStringLiteral("Noto Sans")
              << QStringLiteral("DejaVu Sans");
#endif
    return preferred;
}

/// The families registered from the bundled Google Sans Flex file. Filled once
/// by `dae_qt_apply_fonts`; a missing resource leaves it empty and the platform
/// list takes over.
inline QStringList& dae_qt_bundled_ui_families()
{
    static QStringList families;
    return families;
}

/// Registers sans-serif CJK fallback families globally per Unicode script
/// (Qt 6.8+). Individual QML `Text` items that bind `font.family: Theme.uiFamily`
/// or `Theme.monoFamily` call `QFont::setFamily()`, which replaces the inherited
/// `QGuiApplication::font().families()` list; without script-level fallbacks,
/// Han glyphs missing from Google Sans Flex / Google Sans Code fall back to the
/// OS default Han font (SimSun / serif on Windows) while Latin UI stays crisp.
inline void dae_qt_register_cjk_fallbacks()
{
#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
    QStringList han;
    QStringList kana;
    QStringList hangul;
#if defined(Q_OS_WIN)
    const LANGID language = GetUserDefaultUILanguage();
    const bool traditional = PRIMARYLANGID(language) == LANG_CHINESE
        && SUBLANGID(language) != SUBLANG_CHINESE_SIMPLIFIED
        && SUBLANGID(language) != SUBLANG_CHINESE_SINGAPORE;
    if (PRIMARYLANGID(language) == LANG_JAPANESE) {
        han << QStringLiteral("Yu Gothic UI")
            << QStringLiteral("Yu Gothic")
            << QStringLiteral("Microsoft YaHei UI");
    } else if (PRIMARYLANGID(language) == LANG_KOREAN) {
        han << QStringLiteral("Malgun Gothic")
            << QStringLiteral("Microsoft YaHei UI");
    } else if (traditional) {
        han << QStringLiteral("Microsoft JhengHei UI")
            << QStringLiteral("Microsoft JhengHei")
            << QStringLiteral("Microsoft YaHei UI");
    } else {
        han << QStringLiteral("Microsoft YaHei UI")
            << QStringLiteral("Microsoft YaHei")
            << QStringLiteral("Microsoft JhengHei UI");
    }
    kana << QStringLiteral("Yu Gothic UI")
         << QStringLiteral("Yu Gothic")
         << QStringLiteral("Meiryo UI");
    hangul << QStringLiteral("Malgun Gothic");
#elif defined(Q_OS_MACOS)
    if (QLocale::system().script() == QLocale::TraditionalHanScript) {
        han << QStringLiteral("PingFang TC")
            << QStringLiteral("Heiti TC")
            << QStringLiteral("PingFang SC");
    } else {
        han << QStringLiteral("PingFang SC")
            << QStringLiteral("Hiragino Sans GB")
            << QStringLiteral("PingFang TC");
    }
    kana << QStringLiteral("Hiragino Sans")
         << QStringLiteral("Hiragino Kaku Gothic ProN");
    hangul << QStringLiteral("Apple SD Gothic Neo");
#else
    if (QLocale::system().script() == QLocale::TraditionalHanScript) {
        han << QStringLiteral("Noto Sans CJK TC")
            << QStringLiteral("Noto Sans TC")
            << QStringLiteral("Noto Sans CJK SC");
    } else {
        han << QStringLiteral("Noto Sans CJK SC")
            << QStringLiteral("Noto Sans SC")
            << QStringLiteral("Noto Sans CJK TC");
    }
    kana << QStringLiteral("Noto Sans CJK JP")
         << QStringLiteral("Noto Sans JP");
    hangul << QStringLiteral("Noto Sans CJK KR")
           << QStringLiteral("Noto Sans KR");
#endif
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Han, han);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Hiragana, kana);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Katakana, kana);
    QFontDatabase::setApplicationFallbackFontFamilies(QChar::Script_Hangul, hangul);
#endif
}

/// Selects the application font. `custom` is the family from settings.toml;
/// empty keeps the bundled Google Sans Flex. The platform faces stay after it,
/// so a custom Latin-only face gets CJK glyphs per glyph instead of a row of
/// boxes.
inline void dae_qt_set_ui_font(const QString& custom)
{
    dae_qt_register_cjk_fallbacks();

    QStringList families;
    const QString trimmed = custom.trimmed();
    if (!trimmed.isEmpty())
        families << trimmed;
    for (const QString& family : dae_qt_bundled_ui_families()) {
        if (!families.contains(family))
            families << family;
    }
    for (const QString& family : dae_qt_ui_fallback_families()) {
        if (!families.contains(family))
            families << family;
    }
    if (families.isEmpty())
        families << QStringLiteral("Google Sans Flex");

    QFont font = QGuiApplication::font();
    font.setFamilies(families);
    // Only has an effect under NativeTextRendering; the distance-field path
    // ignores it. Vertical hinting snaps horizontal stems without distorting
    // advances, which is what the 11–13 px UI lines were measured with.
    if (dae_text_render_native())
        font.setHintingPreference(QFont::PreferVerticalHinting);
    else
        font.setHintingPreference(QFont::PreferDefaultHinting);
    // No variable axis is pinned here. Google Sans Flex already defaults to its
    // text Regular — wght 400, opsz 18, wdth 100, ROND 0, slnt 0 — where Mona
    // Sans VF defaulted to ExtraLight (wght 200) at the display end of `opsz`
    // and had to be pinned by hand. Leaving the axes alone also keeps Qt free
    // to map `font.weight` onto `wght`, which is what Medium and the 450 in
    // `FileList` ride on.
    QGuiApplication::setFont(font);
    dae_qt_notify_app_font_changed();
    // The family list is in the startup line on purpose: a Qt upgrade that
    // renames a bundled family would otherwise show up only as text that
    // quietly fell back to the platform face.
    dae_qt_startup_mark(QStringLiteral("fonts [%1]").arg(families.join(QLatin1Char('|'))));
}

/// Loads the bundled faces and selects the default application font.
///
/// Google Sans Flex is the UI face and Google Sans Code its fixed-pitch
/// sibling (proposal §6.2.1, §9.2); Symbols Nerd Font Mono supplies the
/// private-use icon glyphs a shell prompt draws and takes part in no other run.
/// Google Sans Flex carries no CJK, so Chinese is meant to fall through the
/// platform list below — one face per script is the shell's own decision now,
/// not the font file's. A custom UI family from settings is applied by
/// `dae_qt_set_ui_font` before the first QML document exists.
///
/// `addApplicationFont` is what makes the families visible to QML's
/// `Qt.fontFamilies()` and to `Theme.uiFamily`; the faces are mounted under
/// `:/fonts` by `apps/dae/build.rs`.
///
/// Deliberately no `QFontDatabase::families()` here: the first font-database
/// query builds the whole Windows database (200–300 ms on this machine), and
/// `dae_qt_warm_font_database` pays that on a worker while the engine loads.
/// `addApplicationFont` returns the families it registered, which is enough to
/// build the list below; a name Qt cannot resolve falls through the list.
inline void dae_qt_apply_fonts(const QString& custom)
{
    // Symbols Nerd Font Mono (2.6 MB) is only used by the lazy TerminalItem,
    // which registers it on first open instead of delaying cold startup.
    static const char* faces[] = {
        ":/fonts/GoogleSansFlex.ttf",
        ":/fonts/GoogleSansCodeVF.ttf",
    };

    QStringList uiFamilies;
    for (const char* face : faces) {
        const QString path = QString::fromLatin1(face);
        const int id = QFontDatabase::addApplicationFont(path);
        if (id < 0) {
            qWarning("dae: bundled font not loaded: %s", qUtf8Printable(path));
            continue;
        }
        // Only the UI face feeds the application font. Registering Google Sans
        // Code puts it in front of QML and the terminal's fallback scan.
        if (!path.contains(QLatin1String("GoogleSansFlex")))
            continue;
        // Qt registers this file as one family, "Google Sans Flex", with the
        // eighteen named instances (Thin … Black, upright and italic) as
        // styles inside it — measured, not assumed: `applicationFontFamilies`
        // returns exactly that one name. Naming an instance instead ("Google
        // Sans Flex Light") would pin every label created from it to that
        // weight. The shortest-name branch is the guard for a Qt that starts
        // splitting instances into families of their own again, the way it
        // did for Mona Sans VF.
        const QStringList registered = QFontDatabase::applicationFontFamilies(id);
        const QString canonical = QStringLiteral("Google Sans Flex");
        if (registered.contains(canonical)) {
            uiFamilies << canonical;
        } else {
            QString shortest;
            for (const QString& family : registered)
                if (shortest.isEmpty() || family.size() < shortest.size())
                    shortest = family;
            if (!shortest.isEmpty())
                uiFamilies << shortest;
        }
    }
    // A missing resource is a packaging defect, not a reason to paint in the
    // platform face: the canonical name falls through to the system font.
    if (uiFamilies.isEmpty())
        uiFamilies << QStringLiteral("Google Sans Flex");
    // Put the canonical name first so a Text that names `Theme.uiFamily` and
    // a Text that inherits `Qt.application.font` resolve to the same face.
    if (uiFamilies.removeAll(QStringLiteral("Google Sans Flex")) > 0)
        uiFamilies.prepend(QStringLiteral("Google Sans Flex"));
    dae_qt_bundled_ui_families() = uiFamilies;
    dae_qt_set_ui_font(custom);
}

/// Populates the font database and CJK fallback face on a worker thread.
/// Qt documents every `QFontDatabase` function as thread-safe.
///
/// Skipping `QFontDatabase::families()` and going straight to `QFontMetricsF`
/// builds the DirectWrite database and fallback face in one pass (~35 ms faster
/// in micro-probe). A single size (12 px) is enough because faces are built per
/// family, not per pixel size (`docs/qml-aot.md` §20.1).
///
/// Linux deliberately has no warm: Fontconfig's scan is ~5 ms on a real
/// machine and Qt keeps the font-engine/face cache per thread, so a worker's
/// CJK layout does not reach the GUI thread. Paired A/B (7 runs): first-frame
/// 369.9 ms warm vs 371.8 ms without; `qml-first-model` 294.2 vs 285.6. See
/// `docs/decisions/linux-qt-startup.md`.
inline void dae_qt_warm_font_database()
{
#if defined(Q_OS_WIN)
    dae_qt_startup_mark("font-warm begin");
    const QString sample = QStringLiteral("A 没有排队中的传输 查找项目 名称 大小 修改日期");
    QFont font = QGuiApplication::font();
    font.setPixelSize(12);
    QFontMetricsF metrics(font);
    (void)metrics.horizontalAdvance(sample);
    dae_qt_startup_mark("font-warm end");
#endif
}

/// The OS light/dark preference. Qt reads the platform's setting, so the
/// Mica/Acrylic tint on Windows agrees with the rest of the desktop instead of
/// being fixed at dark; the same query is what the QML theme follows
/// everywhere else.
inline bool dae_qt_system_dark()
{
    return QGuiApplication::styleHints()->colorScheme() == Qt::ColorScheme::Dark;
}

// ---------------------------------------------------------------------------
// Window focus.
//
// A native drag runs in the platform's own loop (`drag.cpp`), so the strip no
// longer polls the pointer, the window under it or the physical button.
// Everything the tab drag needs lives in drag.cpp and is cross-platform.
// ---------------------------------------------------------------------------

inline bool dae_qt_focus_window(const QString& token)
{
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;

    if (!window->isVisible())
        window->show();

#if defined(Q_OS_WIN)
    const auto hwnd = reinterpret_cast<HWND>(window->winId());
    // SW_RESTORE also brings back the placement a minimized window had before
    // (maximized often), where showNormal() would always shrink it.
    if (hwnd && IsIconic(hwnd))
        ShowWindow(hwnd, SW_RESTORE);
#else
    if ((window->windowStates() & Qt::WindowMinimized) != 0)
        window->showNormal();
#endif
    // Qt maps these to the platform's own raise/activate calls. On macOS a
    // background application still needs an explicit app activation before a
    // window can come forward; `raise()`/`requestActivate()` alone leave the
    // previous app in front.
#if defined(Q_OS_MACOS)
    ::dae_qt_macos_activate_app();
#endif
    const QString activationToken = take_pending_activation_token();
#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
    if (!activationToken.isEmpty())
        wayland_activate_window(window, activationToken);
#else
    Q_UNUSED(activationToken);
#endif
    window->raise();
    window->requestActivate();
#if defined(Q_OS_WIN)
    if (hwnd)
        SetForegroundWindow(hwnd);
#endif
    return true;
}

#if defined(Q_OS_LINUX)
struct ExternalParentEntry
{
    QPointer<QQuickWindow> window;
    QPointer<QWindow> foreign_window;
#if QT_CONFIG(wayland)
    zxdg_imported_v2* imported = nullptr;
    QString* listener_key = nullptr;
#endif
};

inline QHash<QString, ExternalParentEntry>& external_parents()
{
    static QHash<QString, ExternalParentEntry> entries;
    return entries;
}

inline void destroy_external_parent_entry(ExternalParentEntry& entry)
{
    if (entry.window && entry.foreign_window
        && entry.window->transientParent() == entry.foreign_window) {
        entry.window->setTransientParent(nullptr);
    }
    if (entry.foreign_window) {
        entry.foreign_window->deleteLater();
        entry.foreign_window = nullptr;
    }
#if QT_CONFIG(wayland)
    if (entry.imported) {
        zxdg_imported_v2_destroy(entry.imported);
        entry.imported = nullptr;
    }
    delete entry.listener_key;
    entry.listener_key = nullptr;
#endif
}

inline void clear_external_parent_for(const QString& token)
{
    auto& entries = external_parents();
    auto it = entries.find(token);
    if (it == entries.end())
        return;
    ExternalParentEntry entry = it.value();
    entries.erase(it);
    destroy_external_parent_entry(entry);
}

#if QT_CONFIG(wayland)
inline void wayland_imported_destroyed(void* data, zxdg_imported_v2* imported)
{
    auto* key = static_cast<QString*>(data);
    auto& entries = external_parents();
    auto it = entries.find(*key);
    if (it != entries.end() && it->imported == imported) {
        it->imported = nullptr;
        it->listener_key = nullptr;
        entries.erase(it);
    }
    zxdg_imported_v2_destroy(imported);
    delete key;
}
#endif
#endif

inline bool dae_qt_set_external_parent(const QString& token, const QString& parentHandle)
{
#if defined(Q_OS_LINUX)
    clear_external_parent_for(token);
    if (parentHandle.isEmpty())
        return false;
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;

    const auto hook_cleanup = [window, token]() {
        if (window->property("_daeExternalParentHooked").toBool())
            return;
        window->setProperty("_daeExternalParentHooked", true);
        QObject::connect(window, &QObject::destroyed, window, [token]() {
            clear_external_parent_for(token);
        });
    };

    if (parentHandle.startsWith(QLatin1String("wayland:"))) {
#if QT_CONFIG(wayland)
        if (!QGuiApplication::platformName().startsWith(QStringLiteral("wayland")))
            return false;
        const QString handle = parentHandle.mid(8);
        if (handle.isEmpty())
            return false;
        auto& effect = wayland_background_effect();
        if (!effect.foreign_importer || !effect.display)
            return false;
        wl_surface* surface = wayland_surface_for(window);
        if (!surface)
            return false;
        const QByteArray utf8 = handle.toUtf8();
        zxdg_imported_v2* imported = zxdg_importer_v2_import_toplevel(
            effect.foreign_importer, utf8.constData());
        if (!imported)
            return false;
        auto* key = new QString(token);
        static const zxdg_imported_v2_listener imported_listener{
            wayland_imported_destroyed
        };
        zxdg_imported_v2_add_listener(imported, &imported_listener, key);
        zxdg_imported_v2_set_parent_of(imported, surface);
        wl_display_flush(effect.display);

        ExternalParentEntry entry;
        entry.window = window;
        entry.imported = imported;
        entry.listener_key = key;
        external_parents().insert(token, entry);
        hook_cleanup();
        return true;
#else
        return false;
#endif
    }

    if (parentHandle.startsWith(QLatin1String("x11:"))) {
        if (!QGuiApplication::platformName().startsWith(QStringLiteral("xcb")))
            return false;
        QString raw = parentHandle.mid(4).trimmed();
        if (raw.startsWith(QLatin1String("0x"), Qt::CaseInsensitive))
            raw = raw.mid(2);
        bool ok = false;
        const qulonglong xid = raw.toULongLong(&ok, 16);
        if (!ok || xid == 0)
            return false;
        QWindow* foreign = QWindow::fromWinId(static_cast<WId>(xid));
        if (!foreign)
            return false;
        window->setTransientParent(foreign);
        ExternalParentEntry entry;
        entry.window = window;
        entry.foreign_window = foreign;
        external_parents().insert(token, entry);
        hook_cleanup();
        return true;
    }

    return false;
#else
    Q_UNUSED(token);
    Q_UNUSED(parentHandle);
    return false;
#endif
}

inline void dae_qt_clear_external_parent(const QString& token)
{
#if defined(Q_OS_LINUX)
    clear_external_parent_for(token);
#else
    Q_UNUSED(token);
#endif
}

/// Sends Qt's own diagnostics to stderr.
///
/// A QML component that fails to instantiate reports why only through the
/// engine's warnings, and a GUI-subsystem process has no console for the
/// default handler to find. Installing this before the engine loads turns a
/// silent blank window into the exact file, line and reason.
inline void dae_qt_install_message_handler()
{
    static bool installed = false;
    if (installed)
        return;
    installed = true;
    qInstallMessageHandler([](QtMsgType, const QMessageLogContext&, const QString& message) {
        const QByteArray utf8 = message.toUtf8();
        std::fprintf(stderr, "qt: %s\n", utf8.constData());
        std::fflush(stderr);
    });
}

inline bool dae_qt_attach_rs(rust::Str token)
{
    return dae_qt_attach(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())));
}

inline bool dae_qt_apply_backdrop_rs(rust::Str token, int material, bool dark)
{
    return dae_qt_apply_backdrop(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        material, dark);
}

inline int& system_titlebar_recreate_depth()
{
    static int depth = 0;
    return depth;
}

inline bool& system_titlebar_saved_quit_on_last()
{
    static bool saved = true;
    return saved;
}

inline bool dae_qt_set_system_titlebar(const QString& token, bool enabled)
{
#if defined(Q_OS_LINUX)
    QQuickWindow* window = find_window_by_token(token);
    if (!window)
        return false;
    const Qt::WindowFlags next = enabled
        ? (Qt::Window | Qt::WindowTitleHint | Qt::WindowSystemMenuHint
           | Qt::WindowMinimizeButtonHint | Qt::WindowMaximizeButtonHint
           | Qt::WindowCloseButtonHint)
        : (Qt::Window | Qt::FramelessWindowHint
           | Qt::WindowMinimizeButtonHint | Qt::WindowMaximizeButtonHint
           | Qt::WindowCloseButtonHint);
    if (window->flags() == next)
        return true;
    if (!window->isVisible()) {
        window->setFlags(next);
        return true;
    }
    const Qt::WindowStates state = window->windowStates();
    const QRect geom = window->geometry();
    if (system_titlebar_recreate_depth()++ == 0) {
        system_titlebar_saved_quit_on_last() = QGuiApplication::quitOnLastWindowClosed();
        QGuiApplication::setQuitOnLastWindowClosed(false);
    }
#if QT_CONFIG(wayland)
    set_wayland_blur(window, false);
#endif
    window->hide();
    window->destroy();
    window->setFlags(next);
    QTimer::singleShot(0, qApp, [guard = QPointer<QQuickWindow>(window), state, geom]() {
        if (guard) {
            if (state.testFlag(Qt::WindowFullScreen)) {
                guard->showFullScreen();
            } else if (state.testFlag(Qt::WindowMaximized)) {
                guard->showMaximized();
            } else {
                guard->setGeometry(geom);
                guard->show();
                guard->setGeometry(geom);
            }
            if (!QGuiApplication::windowIcon().isNull())
                guard->setIcon(QGuiApplication::windowIcon());
            guard->raise();
            guard->requestActivate();
        }
        if (--system_titlebar_recreate_depth() == 0)
            QGuiApplication::setQuitOnLastWindowClosed(system_titlebar_saved_quit_on_last());
    });
    return true;
#else
    Q_UNUSED(token);
    Q_UNUSED(enabled);
    return false;
#endif
}

inline bool dae_qt_set_system_titlebar_rs(rust::Str token, bool enabled)
{
    return dae_qt_set_system_titlebar(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        enabled);
}

inline bool dae_qt_set_caption_client_rs(
    rust::Str token, double left, double right, double plus_left, double plus_right)
{
    return dae_qt_set_caption_client(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        left, right, plus_left, plus_right);
}

inline rust::String dae_qt_caption_icon_family_rs()
{
    const QByteArray utf8 = dae_qt_caption_icon_family().toUtf8();
    return rust::String(utf8.constData(), static_cast<std::size_t>(utf8.size()));
}

inline void dae_qt_apply_fonts_rs(rust::Str custom)
{
    dae_qt_apply_fonts(
        QString::fromUtf8(custom.data(), static_cast<qsizetype>(custom.size())));
}

inline void dae_qt_set_ui_font_rs(rust::Str family)
{
    dae_qt_set_ui_font(
        QString::fromUtf8(family.data(), static_cast<qsizetype>(family.size())));
}

inline void dae_qt_startup_mark_rs(rust::Str stage)
{
    dae_qt_startup_mark(
        QString::fromUtf8(stage.data(), static_cast<qsizetype>(stage.size())));
}

inline double dae_qt_native_handle_rs(rust::Str token)
{
    return dae_qt_native_handle(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())));
}

inline void dae_qt_load_after_shell_rs(std::size_t engine_ptr, rust::Str url)
{
    dae_qt_load_after_shell(
        engine_ptr,
        QString::fromUtf8(url.data(), static_cast<qsizetype>(url.size())));
}

inline bool dae_qt_focus_window_rs(rust::Str token)
{
    return dae_qt_focus_window(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())));
}

inline bool dae_qt_set_external_parent_rs(rust::Str token, rust::Str parent_handle)
{
    return dae_qt_set_external_parent(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        QString::fromUtf8(parent_handle.data(), static_cast<qsizetype>(parent_handle.size())));
}

inline void dae_qt_clear_external_parent_rs(rust::Str token)
{
    dae_qt_clear_external_parent(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())));
}

/// Measures the horizontal advance of `text` using a cached `QFontMetricsF`
/// keyed by `(family, pixelSize, weight)` so hot QML list delegates do not
/// instantiate per-row `TextMetrics` (`QTextLayout`) items.
inline double dae_qt_measure_advance(
    const QString& text, int pixelSize, int weight, const QString& family)
{
    if (text.isEmpty() || pixelSize <= 0)
        return 0.0;
    QCoreApplication* app = QCoreApplication::instance();
    if (!qobject_cast<QGuiApplication*>(app))
        return 0.0;

    const int resolvedWeight = weight > 0 ? weight : static_cast<int>(QFont::Normal);
    const QString trimmedFamily = family.trimmed();

    auto buildMetrics = [&] {
        QFont font = QGuiApplication::font();
        if (!trimmedFamily.isEmpty()) {
            QStringList families = font.families();
            if (families.isEmpty() || families.first() != trimmedFamily) {
                families.removeAll(trimmedFamily);
                families.prepend(trimmedFamily);
                font.setFamilies(families);
            }
        }
        font.setPixelSize(pixelSize);
        font.setWeight(static_cast<QFont::Weight>(resolvedWeight));
        return QFontMetricsF(font);
    };

    if (QThread::currentThread() != app->thread())
        return buildMetrics().horizontalAdvance(text);

    struct MetricsEntry {
        QString family;
        int pixelSize;
        int weight;
        QString appFontFamily;
        QFontMetricsF metrics;
    };

    static QMutex cacheMutex;
    static std::vector<MetricsEntry> cache;
    static QCoreApplication* boundApp = nullptr;

    QMutexLocker locker(&cacheMutex);
    if (boundApp != app) {
        cache.clear();
        boundApp = app;
        QObject::connect(app, &QCoreApplication::aboutToQuit, app, [] {
            QMutexLocker quitLocker(&cacheMutex);
            cache.clear();
            boundApp = nullptr;
        });
    }

    const QString currentAppFamily = QGuiApplication::font().family();
    for (std::size_t i = 0; i < cache.size(); ++i) {
        const MetricsEntry& entry = cache[i];
        if (entry.pixelSize == pixelSize
            && entry.weight == resolvedWeight
            && entry.family == trimmedFamily
            && entry.appFontFamily == currentAppFamily) {
            return entry.metrics.horizontalAdvance(text);
        }
    }

    if (cache.size() >= 16)
        cache.erase(cache.begin());
    cache.push_back(MetricsEntry{
        trimmedFamily,
        pixelSize,
        resolvedWeight,
        currentAppFamily,
        buildMetrics(),
    });
    return cache.back().metrics.horizontalAdvance(text);
}

inline double dae_qt_measure_advance_rs(
    rust::Str text, int pixel_size, int weight, rust::Str family)
{
    return dae_qt_measure_advance(
        QString::fromUtf8(text.data(), static_cast<qsizetype>(text.size())),
        pixel_size,
        weight,
        QString::fromUtf8(family.data(), static_cast<qsizetype>(family.size())));
}

inline bool dae_qt_popup_uses_native_popup()
{
    return QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
}

#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
class PopupWaylandResizeFilter final : public QObject
{
public:
    explicit PopupWaylandResizeFilter(QQuickWindow* window)
        : QObject(window), m_window(window) {}

    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (watched == m_window && event->type() == QEvent::Resize) {
            if (m_window->property("_daeApplyingPopupMargins").toBool())
                return false;
            const int margin = qMax(0, m_window->property("popupShadowMargin").toInt());
            update_popup_input_region(m_window, margin, m_window->width(), m_window->height());
            update_blur_region(m_window);
        }
        return false;
    }

private:
    QQuickWindow* m_window;
};
#endif

/// Hands popup placement to Qt Wayland's `xdg_popup` positioner using an
/// explicit `OwnedWindowAnchor`-style specification instead of guessing screen
/// coordinates in QML or maintaining a magic `kind` enum.
///
/// - `window_role`: matches `QWaylandWindow::WindowType`
///   (`0 = Default, 1 = ToolTip, 2 = ComboBox, 3 = Menu, 4 = SubMenu`).
/// - `anchor_edges` / `gravity_edges`: `Qt::Edges` bitmask
///   (`0 = none/center, 1 = Top, 2 = Left, 4 = Right, 8 = Bottom`).
/// - `constraints`: `xdg_positioner::constraint_adjustment` bitmask
///   (`1 = slide_x, 2 = slide_y, 4 = flip_x, 8 = flip_y`).
/// - `anchor_*`: rectangle in the parent window's surface coordinates.
/// - `offset_x` / `offset_y`: `xdg_positioner.set_offset` offset in logical pixels
///   (inverted automatically by the compositor on flip).
/// - `shadow_margin`: transparent inset QML draws around the visible plate so
///   the positioner aligns and sizes the plate, not the shadow.
inline bool dae_qt_set_wayland_popup_anchor(
    const QString& token,
    int window_role,
    int anchor_edges,
    int gravity_edges,
    int constraints,
    double anchor_x,
    double anchor_y,
    double anchor_width,
    double anchor_height,
    double offset_x,
    double offset_y,
    double full_width,
    double full_height,
    int shadow_margin)
{
#if defined(Q_OS_LINUX) && QT_CONFIG(wayland)
    QQuickWindow* window = find_window_by_token(token);
    if (!window || !dae_qt_popup_uses_native_popup())
        return false;

    const int margin = qMax(0, shadow_margin);
    const int target_w = qRound(full_width);
    const int target_h = qRound(full_height);
    const bool sizeValid = target_w > 0 && target_h > 0;

    if (!window->property("_daePopupResizeFilter").toBool()) {
        window->setProperty("_daePopupResizeFilter", true);
        window->installEventFilter(new PopupWaylandResizeFilter(window));
    }

#if QT_VERSION >= QT_VERSION_CHECK(6, 12, 0)
    if (!window->handle())
        window->create();
    auto* wayland =
        window->nativeInterface<QNativeInterface::Private::QWaylandWindow>();
    if (!wayland)
        return false;

    const quintptr handle_ptr = reinterpret_cast<quintptr>(wayland);
    const QVariant storedHandle = window->property("_daeWaylandHandlePtr");
    const bool handleChanged = !storedHandle.isValid()
        || storedHandle.toULongLong() != handle_ptr;
    if (handleChanged) {
        window->setProperty("_daeWaylandHandlePtr", static_cast<qulonglong>(handle_ptr));
        window->setProperty("_daeInputMaskKey", QVariant());
    }

    using WaylandType = QNativeInterface::Private::QWaylandWindow::WindowType;
    WaylandType type = WaylandType::Default;
    switch (window_role) {
    case 1: type = WaylandType::ToolTip; break;
    case 2: type = WaylandType::ComboBox; break;
    case 3: type = WaylandType::Menu; break;
    case 4: type = WaylandType::SubMenu; break;
    default: type = WaylandType::Default; break;
    }

    constexpr uint kValidEdges =
        uint(Qt::TopEdge | Qt::LeftEdge | Qt::RightEdge | Qt::BottomEdge);
    constexpr uint kValidConstraints = 1u | 2u | 4u | 8u;

    const auto anchor = static_cast<Qt::Edges>(uint(anchor_edges) & kValidEdges);
    const auto gravity = static_cast<Qt::Edges>(uint(gravity_edges) & kValidEdges);
    const uint constraint_adjustment = uint(constraints) & kValidConstraints;
    const QRect target_anchor(
        qRound(anchor_x),
        qRound(anchor_y),
        qMax(1, qRound(anchor_width)),
        qMax(1, qRound(anchor_height)));
    const QPoint target_offset(qRound(offset_x), qRound(offset_y));

    const quint64 flags_key = (quint64(uint(window_role) & 0xffu) << 24)
        | (quint64(uint(anchor) & 0xffu) << 16)
        | (quint64(uint(gravity) & 0xffu) << 8)
        | quint64(constraint_adjustment & 0xffu);
    const QVariant storedFlags = window->property("_daePopupFlags");
    const QVariant storedAnchorRect = window->property("_daePopupAnchorRect");
    const QVariant storedOffset = window->property("_daePopupOffset");
    const bool anchorChanged = handleChanged
        || !storedFlags.isValid()
        || storedFlags.toULongLong() != flags_key
        || !storedAnchorRect.isValid()
        || storedAnchorRect.toRect() != target_anchor
        || !storedOffset.isValid()
        || storedOffset.toPoint() != target_offset;

    wayland->setExtendedWindowType(type);
    window->setProperty("_q_waylandPopupAnchorRect", target_anchor);
    window->setProperty("_q_waylandPopupAnchor", QVariant::fromValue(anchor));
    window->setProperty("_q_waylandPopupGravity", QVariant::fromValue(gravity));
    window->setProperty("_q_waylandPopupConstraintAdjustment", constraint_adjustment);
    window->setProperty("_q_waylandPopupOffset", target_offset);
    window->setProperty("_daePopupFlags", flags_key);
    window->setProperty("_daePopupAnchorRect", target_anchor);
    window->setProperty("_daePopupOffset", target_offset);

    const QVariant storedMargin = window->property("_daeWaylandShadowMargin");
    const bool hadMargin = storedMargin.isValid();
    const bool marginChanged = handleChanged || !hadMargin || storedMargin.toInt() != margin;
    if (marginChanged) {
        window->setProperty("_daeWaylandShadowMargin", margin);
        if (margin > 0 || hadMargin) {
            window->setProperty("_daeApplyingPopupMargins", true);
            wayland->setCustomMargins(QMargins(margin, margin, margin, margin));
            // setCustomMargins expands the geometry by the new margins; put
            // the full surface back at the size QML requested.
            if (sizeValid)
                window->resize(target_w, target_h);
            window->setProperty("_daeApplyingPopupMargins", false);
            update_blur_region(window);
        }
    }

    const bool needsResize =
        sizeValid && (window->width() != target_w || window->height() != target_h);
    if (!window->isVisible()) {
        // Ensure mParentControlGeometry is valid before map so subsequent
        // mapped resizes trigger QWaylandXdgSurface::Popup::reposition().
        wayland->setParentControlGeometry(target_anchor);
        if (needsResize)
            window->resize(target_w, target_h);
    } else if (needsResize) {
        // Qt 6.12's QWaylandWindow::setGeometry fires a single reposition
        // that reads all updated _q_waylandPopup* properties atomically.
        window->resize(target_w, target_h);
    } else if (anchorChanged || marginChanged) {
        wayland->setParentControlGeometry(target_anchor);
    }

    update_popup_input_region(window, margin, window->width(), window->height());
    update_blur_region(window);
    return true;
#else
    update_popup_input_region(window, margin, target_w, target_h);
    Q_UNUSED(window_role)
    Q_UNUSED(anchor_edges)
    Q_UNUSED(gravity_edges)
    Q_UNUSED(constraints)
    Q_UNUSED(anchor_x)
    Q_UNUSED(anchor_y)
    Q_UNUSED(anchor_width)
    Q_UNUSED(anchor_height)
    Q_UNUSED(offset_x)
    Q_UNUSED(offset_y)
    return false;
#endif
#else
    Q_UNUSED(token)
    Q_UNUSED(window_role)
    Q_UNUSED(anchor_edges)
    Q_UNUSED(gravity_edges)
    Q_UNUSED(constraints)
    Q_UNUSED(anchor_x)
    Q_UNUSED(anchor_y)
    Q_UNUSED(anchor_width)
    Q_UNUSED(anchor_height)
    Q_UNUSED(offset_x)
    Q_UNUSED(offset_y)
    Q_UNUSED(full_width)
    Q_UNUSED(full_height)
    Q_UNUSED(shadow_margin)
    return false;
#endif
}

inline QSet<const QQuickWindow*>& registered_popup_windows()
{
    static QSet<const QQuickWindow*> set;
    return set;
}

inline QHash<QQuickWindow*, std::vector<QPointer<QQuickWindow>>>& popup_host_map()
{
    static QHash<QQuickWindow*, std::vector<QPointer<QQuickWindow>>> map;
    return map;
}

class PopupHostDismissFilter final : public QObject
{
public:
    explicit PopupHostDismissFilter(QObject* parent = nullptr) : QObject(parent) {}

    bool eventFilter(QObject* watched, QEvent* event) override
    {
        switch (event->type()) {
        case QEvent::MouseButtonPress:
        case QEvent::NonClientAreaMouseButtonPress:
        case QEvent::Wheel: {
            // Wayland compositors deliver a click on the parent surface to
            // the host (same client) instead of dismissing the popup, so the
            // host filter is needed there too; the compositor still handles
            // clicks on other clients through the popup grab.
            auto* host = qobject_cast<QQuickWindow*>(watched);
            if (!host)
                break;
            int button = 0;
            if (event->type() == QEvent::MouseButtonPress
                || event->type() == QEvent::NonClientAreaMouseButtonPress) {
                auto* me = static_cast<QMouseEvent*>(event);
                button = static_cast<int>(me->button());
            }
            const auto list = popup_host_map().value(host);
            for (const QPointer<QQuickWindow>& popup : list) {
                if (popup && popup->isVisible()) {
                    popup->setProperty("outsideDismissButton", button);
                    popup->close();
                }
            }
            break;
        }
        default:
            break;
        }
        return false;
    }
};

inline void register_popup_dismiss_filter(const QString& token, const QString& owner_token)
{
    QQuickWindow* popup = find_window_by_token(token);
    if (!popup)
        return;

    auto& popups = registered_popup_windows();
    if (!popups.contains(popup)) {
        popups.insert(popup);
        const QQuickWindow* raw_popup = popup;
        QObject::connect(popup, &QObject::destroyed, qApp, [raw_popup](QObject*) {
            registered_popup_windows().remove(raw_popup);
        });
    }

    if (owner_token.isEmpty())
        return;
    QQuickWindow* owner = find_window_by_token(owner_token);
    if (!owner || popups.contains(owner))
        return;

    auto& map = popup_host_map();
    auto& entries = map[owner];
    entries.erase(
        std::remove_if(entries.begin(), entries.end(),
                       [](const QPointer<QQuickWindow>& item) { return item.isNull(); }),
        entries.end());
    bool already_listed = false;
    for (const QPointer<QQuickWindow>& item : entries) {
        if (item.data() == popup) {
            already_listed = true;
            break;
        }
    }
    if (!already_listed)
        entries.emplace_back(popup);

    if (!owner->property("_daePopupDismissFilter").toBool()) {
        owner->setProperty("_daePopupDismissFilter", true);
        owner->installEventFilter(new PopupHostDismissFilter(owner));
        QObject::connect(owner, &QObject::destroyed, qApp, [owner](QObject*) {
            popup_host_map().remove(owner);
        });
    }
}

inline bool dae_qt_supports_positioned_overlays()
{
    return !dae_qt_popup_uses_native_popup();
}

inline bool dae_qt_attach_overlay_rs(
    rust::Str token, rust::Str owner_token, bool dismiss_on_host_input)
{
    const QString popup_tok =
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size()));
    const QString owner_tok =
        QString::fromUtf8(owner_token.data(), static_cast<qsizetype>(owner_token.size()));
    if (!dae_qt_attach_popup(popup_tok, owner_tok))
        return false;
    if (dismiss_on_host_input)
        register_popup_dismiss_filter(popup_tok, owner_tok);
    return true;
}

inline bool dae_qt_attach_popup_rs(rust::Str token, rust::Str owner_token)
{
    return dae_qt_attach_overlay_rs(token, owner_token, true);
}

inline bool dae_qt_set_popup_anchor_rs(
    rust::Str token,
    int window_role,
    int anchor_edges,
    int gravity_edges,
    int constraints,
    double anchor_x,
    double anchor_y,
    double anchor_width,
    double anchor_height,
    double offset_x,
    double offset_y,
    double full_width,
    double full_height,
    int shadow_margin)
{
    return dae_qt_set_wayland_popup_anchor(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        window_role,
        anchor_edges,
        gravity_edges,
        constraints,
        anchor_x,
        anchor_y,
        anchor_width,
        anchor_height,
        offset_x,
        offset_y,
        full_width,
        full_height,
        shadow_margin);
}

inline bool dae_qt_apply_backdrop_tone_rs(
    rust::Str token, bool blur_requested, bool dark, int tone)
{
    return dae_qt_apply_popup_backdrop_tone(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        blur_requested,
        dark,
        tone);
}

inline bool dae_qt_apply_popup_backdrop_rs(
    rust::Str token, bool blur_requested, bool dark)
{
    return dae_qt_apply_popup_backdrop_tone(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())),
        blur_requested,
        dark,
        0);
}

inline int dae_qt_popup_chrome_mode_rs(rust::Str token)
{
    return dae_qt_popup_chrome_mode(
        QString::fromUtf8(token.data(), static_cast<qsizetype>(token.size())));
}

/// Maps `(local_x, local_y)` inside `owner_token` to global logical screen
/// coordinates (`gx`, `gy`) and returns the active monitor's available work area
/// (`sx`, `sy`, `sw`, `sh`) as JSON so popup menus clamp to the monitor instead
/// of the app window.
inline rust::String dae_qt_popup_anchor_bounds_rs(
    rust::Str owner_token, double local_x, double local_y)
{
    const QString token = QString::fromUtf8(
        owner_token.data(), static_cast<qsizetype>(owner_token.size()));
    QQuickWindow* owner = find_window_by_token(token);

    QPoint global_pt(qRound(local_x), qRound(local_y));
    if (owner)
        global_pt = owner->mapToGlobal(global_pt);

    // Wayland has no global toplevel coordinates: mapToGlobal returns
    // parent-local coordinates there, so screenAt() would test those against
    // the primary monitor's origin and pick the wrong screen on multi-head
    // setups. The window itself already knows which output it is on.
    QScreen* screen = dae_qt_popup_uses_native_popup() && owner
        ? owner->screen()
        : QGuiApplication::screenAt(global_pt);
    if (!screen && owner)
        screen = owner->screen();
    if (!screen)
        screen = QGuiApplication::primaryScreen();

    const QRect avail = screen ? screen->availableGeometry() : QRect(0, 0, 1920, 1080);
    const QString json = QStringLiteral(
        "{\"gx\":%1,\"gy\":%2,\"sx\":%3,\"sy\":%4,\"sw\":%5,\"sh\":%6}")
        .arg(global_pt.x())
        .arg(global_pt.y())
        .arg(avail.x())
        .arg(avail.y())
        .arg(avail.width())
        .arg(avail.height());
    const QByteArray utf8 = json.toUtf8();
    return rust::String(utf8.constData(), static_cast<std::size_t>(utf8.size()));
}

} // namespace dae_qt
