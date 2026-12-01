//! Native OS watchers for the things Qt Quick does not report on its own.
//!
//! Three questions move while the shell is on screen:
//!
//! * **The accent colour.** Read once at startup by [`crate::platform`], it
//!   changes when the user picks another colour in Settings. Windows blocks on
//!   the DWM key, Linux subscribes to the freedesktop portal's
//!   `SettingChanged` signal, and macOS polls `NSColor`.
//! * **The light/dark preference.** The native backdrop and every QML colour
//!   derive from it; a registry notification on the Personalize key is the
//!   same source Qt's platform style hints poll.
//! * **The mounted volumes.** A USB stick plugged in, a phone connected or a
//!   share unmounted does not change anything the listing watcher sees. The
//!   `WM_DEVICECHANGE` broadcast is what Explorer's drive bar answers, Linux
//!   blocks in `poll()` on `/proc/self/mountinfo`, and macOS compares the
//!   volume signature on a timer. Either way the sidebar answers by calling
//!   `SidebarModel.refresh()`.
//!
//! Every watcher blocks a dedicated thread for the life of the process, the
//! same shape as `dae-core`'s event seams: one thread per OS channel, no poll,
//! no shutdown to get wrong because process exit reaps them. Readings are
//! queued onto the Qt thread before touching `Workspace`, so the watcher
//! threads never see a QObject directly.
//!
//! The Windows watchers use Win32 + the registry. The light/dark preference is
//! cross-platform: Qt's style hints forward the platform's own change
//! notification, so the C++ half (`cpp/platform_watch.cpp`) reports through
//! [`theme_changed`] and the reading lands on `Workspace` the same way the
//! registry watcher's does. The accent and volume channels are per-platform;
//! only macOS still polls, because neither AppKit nor the volume APIs publish
//! a change notification this shell can block on without a main loop.
//!
//! A watcher that has to be polled, joined or woken is a watcher nobody shuts
//! down cleanly; process exit reaps the threads.

use std::sync::{Arc, OnceLock};

use qtbridge::QThreadHandle;

use crate::workspace::Workspace;

/// The Qt thread captured when the first window starts the watchers. The C++
/// style-hint signal and the non-Windows accent poll both need a way back to
/// the singleton, and neither owns a `Workspace` reference.
static WORKSPACE_THREAD: OnceLock<Arc<QThreadHandle<Workspace>>> = OnceLock::new();

/// Starts the platform watchers once for the process. Calling it again from a
/// later window is a no-op.
pub(crate) fn start(thread: QThreadHandle<Workspace>) {
    let thread = Arc::new(thread);
    let _ = WORKSPACE_THREAD.set(Arc::clone(&thread));

    #[cfg(windows)]
    windows_backend::start(thread);

    #[cfg(not(windows))]
    {
        let _ = thread;
        // A QGuiApplication has no light/dark watcher of its own; the style
        // hints do, and this connects `colorSchemeChanged` to `theme_changed`.
        crate::workspace::ffi::install_theme_watcher();

        #[cfg(target_os = "linux")]
        {
            start_accent_signal();
            start_mount_watch();
            start_device_watch();
        }
        #[cfg(not(target_os = "linux"))]
        {
            start_accent_poll();
            start_volume_poll();
        }
    }
}

/// Applies a dark/light reading delivered by Qt's `colorSchemeChanged`.
///
/// This is called from C++ on the GUI thread, so the value is queued rather
/// than applied inline: a watcher path never touches the QObject directly.
pub(crate) fn theme_changed(dark: bool) {
    let Some(thread) = WORKSPACE_THREAD.get() else {
        return;
    };
    thread.invoke_mut(move |workspace| {
        workspace.apply_system_theme(Some(dark));
    });
}

/// Polls the platform accent where it has no change notification.
///
/// macOS posts nothing public when the accent moves; it is the only platform
/// left that polls. Two seconds costs one cheap lookup and lands the retint
/// while the settings window is still visible.
#[cfg(all(not(windows), not(target_os = "linux")))]
fn start_accent_poll() {
    let Some(thread) = WORKSPACE_THREAD.get().cloned() else {
        return;
    };
    if let Err(error) = std::thread::Builder::new()
        .name("dae-accent-watch".to_owned())
        .spawn(move || {
            let mut last = crate::platform::accent();
            if let Some(accent) = last.clone() {
                thread.invoke_mut(move |workspace| {
                    workspace.apply_system_accent(Some(accent));
                });
            }
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let now = crate::platform::accent();
                if now == last {
                    continue;
                }
                last = now.clone();
                if let Some(accent) = now {
                    thread.invoke_mut(move |workspace| {
                        workspace.apply_system_accent(Some(accent));
                    });
                }
            }
        })
    {
        log::warn!(target: "dae::watch", "failed to start accent watcher: {error}");
    }
}

/// Follows the freedesktop portal's `SettingChanged` signal.
///
/// The portal is the only accent source correct on every Linux desktop, and
/// unlike macOS it does publish changes: one match rule on
/// `org.freedesktop.appearance` / `accent-color` replaces the two-second
/// reconnect-and-read loop. The connection is kept for the process lifetime
/// and the initial read goes through it, so startup and change detection share
/// one bus handshake.
///
/// A missing session bus or a portal that is not running must not kill the
/// watcher: both are normal in a bare environment, and the portal may appear
/// later. The loop reconnects with a two-second backoff, but only logs the
/// first failure of a streak.
#[cfg(target_os = "linux")]
fn start_accent_signal() {
    let Some(thread) = WORKSPACE_THREAD.get().cloned() else {
        return;
    };
    if let Err(error) = std::thread::Builder::new()
        .name("dae-accent-watch".to_owned())
        .spawn(move || accent_signal_loop(thread))
    {
        log::warn!(target: "dae::watch", "failed to start accent watcher: {error}");
    }
}

#[cfg(target_os = "linux")]
fn accent_signal_loop(thread: Arc<QThreadHandle<Workspace>>) {
    listen_for_accent_changes(|accent| {
        thread.invoke_mut(move |workspace| {
            workspace.apply_system_accent(accent);
        });
    });
}

/// Blocks on the portal's signal stream and reports every accent change.
///
/// Split from [`accent_signal_loop`] so the transport — match rule, reconnect
/// and decoding — can be exercised without a `Workspace`. `on_accent` receives
/// `None` when the portal stops publishing a colour; the Qt side keeps its
/// current reading in that case.
#[cfg(target_os = "linux")]
fn listen_for_accent_changes(mut on_accent: impl FnMut(Option<String>)) {
    use zbus::MatchRule;
    use zbus::blocking::MessageIterator;
    use zbus::message::Type;

    use crate::platform::portal;

    let mut current: Option<String> = None;
    let mut warned = false;

    loop {
        // The startup accent read and this subscription share one connection:
        // the process pays for a single session-bus handshake, and the rule
        // is installed on a connection whose match table already exists.
        let subscribed = (|| {
            let connection = portal::session()
                .ok_or_else(|| zbus::Error::Failure("no session bus".to_owned()))?;
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(portal::DESTINATION)?
                .path(portal::OBJECT_PATH)?
                .interface(portal::INTERFACE)?
                .member("SettingChanged")?
                .build();
            let signals = MessageIterator::for_match_rule(rule, &connection, Some(16))?;
            Ok::<_, zbus::Error>((connection, signals))
        })();

        let (connection, mut signals) = match subscribed {
            Ok(subscribed) => {
                warned = false;
                subscribed
            }
            Err(error) => {
                if !warned {
                    log::warn!(
                        target: "dae::watch",
                        "freedesktop accent signal unavailable, retrying: {error}"
                    );
                    warned = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }
        };

        // Read on the subscribed connection: a change between startup and the
        // rule taking effect would otherwise be lost until the next one.
        if let Some(accent) = portal::read(&connection).and_then(portal::decode)
            && current.as_deref() != Some(accent.as_str())
        {
            current = Some(accent.clone());
            on_accent(Some(accent));
        }

        for message in &mut signals {
            let Ok(message) = message else {
                break;
            };
            let Ok((namespace, key, value)) =
                message
                    .body()
                    .deserialize::<(String, String, zbus::zvariant::OwnedValue)>()
            else {
                continue;
            };
            if namespace != portal::NAMESPACE || key != portal::KEY {
                continue;
            }
            let accent = portal::decode(value);
            if accent == current {
                continue;
            }
            current = accent.clone();
            on_accent(accent);
        }

        // The bus or the portal went away; redial rather than go silent.
        portal::forget();
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

/// Watches the mounted-volume set where the OS channel is not ported.
///
/// The Windows backend answers `WM_DEVICECHANGE`; Linux blocks in `poll()` on
/// `/proc/self/mountinfo`. macOS' `NSWorkspace` monitor needs an AppKit run
/// loop this shell does not otherwise run, so it keeps the portable
/// two-second signature comparison: `sysinfo` already enumerates the same
/// volumes the sidebar lists, and the signature ignores free space so a normal
/// write does not trigger a refresh.
#[cfg(all(not(windows), not(target_os = "linux")))]
fn start_volume_poll() {
    let Some(thread) = WORKSPACE_THREAD.get().cloned() else {
        return;
    };
    if let Err(error) = std::thread::Builder::new()
        .name("dae-volume-watch".to_owned())
        .spawn(move || {
            let mut last = dae_core::fs::sidebar::disk_signature();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let now = dae_core::fs::sidebar::disk_signature();
                if now == last {
                    continue;
                }
                last = now;
                thread.invoke_mut(move |workspace| {
                    workspace.notify_volumes_changed();
                });
            }
        })
    {
        log::warn!(target: "dae::watch", "failed to start volume watcher: {error}");
    }
}

/// Blocks on the mount table instead of asking it every two seconds.
///
/// Since Linux 2.6.30 `/proc/self/mountinfo` reports `POLLPRI | POLLERR` when
/// the mount namespace changes, and the event stays pending on that open file
/// until it is reopened. Each wakeup therefore closes and reopens the file,
/// then compares [`dae_core::fs::sidebar::mount_signature`] — device, mount
/// point and filesystem type from `/proc/self/mounts` — before queuing a
/// refresh. The probe inside the kernel is a wait queue, so an idle desktop
/// costs one blocked thread and no syscalls; the full sidebar walk (`sysinfo`,
/// UDisks2 and the udev label directory) runs once, in the refresh itself,
/// and not a second time to decide whether anything changed.
///
/// The signature is taken *after* the open: a mount that lands between the two
/// makes the first `poll()` return immediately, which is exactly the change
/// the comparison then observes.
#[cfg(target_os = "linux")]
fn start_mount_watch() {
    let Some(thread) = WORKSPACE_THREAD.get().cloned() else {
        return;
    };
    if let Err(error) = std::thread::Builder::new()
        .name("dae-volume-watch".to_owned())
        .spawn(move || {
            use std::os::fd::AsRawFd;

            let mut last: Option<Vec<(String, String, String)>> = None;
            loop {
                let file = match std::fs::File::open("/proc/self/mountinfo") {
                    Ok(file) => file,
                    Err(error) => {
                        log::warn!(
                            target: "dae::watch",
                            "mountinfo unavailable, retrying: {error}"
                        );
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        continue;
                    }
                };

                let now = dae_core::fs::sidebar::mount_signature();
                let changed = last.as_ref().is_some_and(|last| *last != now);
                last = Some(now);
                if changed {
                    thread.invoke_mut(|workspace| workspace.notify_volumes_changed());
                }

                let mut event = libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLPRI | libc::POLLERR,
                    revents: 0,
                };
                // SAFETY: `event` is one initialized `pollfd` and the kernel
                // only writes `revents`; blocking indefinitely is the point.
                let ready = unsafe { libc::poll(&mut event, 1, -1) };
                if ready < 0 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        log::warn!(target: "dae::watch", "mountinfo poll failed: {error}");
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                }
                // Reopen on every wakeup: the event is not cleared by reading
                // the file, so polling this handle again would spin.
                drop(file);
            }
        })
    {
        log::warn!(target: "dae::watch", "failed to start volume watcher: {error}");
    }
}

/// Reports devices appearing and disappearing, mounted or not.
///
/// The mount table only moves when a device is mounted, so an unmounted USB
/// stick or a Windows partition on a dual-boot disk never wakes the mount
/// watcher above. UDisks2 announces every object it creates and destroys on
/// the system bus, so subscribing to its `ObjectManager` replaces the
/// recursive inotify watch on `/dev/disk`: no watch per udev symlink
/// directory, no access-event loop from our own label reads, and an insertion
/// is reported even when nothing mounts.
///
/// One insertion produces `InterfacesAdded` for the drive, the block device,
/// the partition and the filesystem within a few milliseconds; the queued
/// events are coalesced before the sidebar is asked to re-list once.
#[cfg(target_os = "linux")]
fn start_device_watch() {
    use std::sync::mpsc;
    use std::time::Duration;

    let Some(thread) = WORKSPACE_THREAD.get().cloned() else {
        return;
    };
    if let Err(error) = std::thread::Builder::new()
        .name("dae-device-watch".to_owned())
        .spawn(move || {
            let (sender, receiver) = mpsc::channel();
            // The signal block lives on its own thread so this one can wait
            // with a timeout; `MessageIterator` has no timed receive.
            if let Err(error) = std::thread::Builder::new()
                .name("dae-device-signals".to_owned())
                .spawn(move || listen_for_device_changes(sender))
            {
                log::warn!(target: "dae::watch", "failed to start device signal watcher: {error}");
                return;
            }
            loop {
                if receiver.recv().is_err() {
                    return;
                }
                while receiver.recv_timeout(Duration::from_millis(250)).is_ok() {}
                thread.invoke_mut(|workspace| workspace.notify_volumes_changed());
            }
        })
    {
        log::warn!(target: "dae::watch", "failed to start device watcher: {error}");
    }
}

/// Blocks on the system bus and reports every udisks object announcement.
///
/// `InterfacesAdded` and `InterfacesRemoved` are the only members of
/// `org.freedesktop.DBus.ObjectManager` on the daemon's manager path, so one
/// match rule without a member filter covers both. A missing system bus or a
/// stopped udisksd is normal on minimal systems and may come back; the loop
/// retries with a two-second backoff and logs only the first failure of a
/// streak.
#[cfg(target_os = "linux")]
fn listen_for_device_changes(sender: std::sync::mpsc::Sender<()>) {
    use zbus::MatchRule;
    use zbus::blocking::MessageIterator;
    use zbus::message::Type;

    const UDISKS: &str = "org.freedesktop.UDisks2";
    const MANAGER_PATH: &str = "/org/freedesktop/UDisks2";
    const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

    let mut warned = false;
    loop {
        let subscribed = (|| {
            // The same connection the sidebar's volume query uses: one system
            // bus handshake for the whole process.
            let connection = dae_core::fs::udisks::system_connection()
                .ok_or_else(|| zbus::Error::Failure("no system bus".to_owned()))?;
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(UDISKS)?
                .path(MANAGER_PATH)?
                .interface(OBJECT_MANAGER)?
                .build();
            let signals = MessageIterator::for_match_rule(rule, &connection, Some(64))?;
            Ok::<_, zbus::Error>((connection, signals))
        })();

        let (_connection, mut signals) = match subscribed {
            Ok(subscribed) => {
                warned = false;
                subscribed
            }
            Err(error) => {
                if !warned {
                    log::warn!(
                        target: "dae::watch",
                        "udisks2 device signals unavailable, retrying: {error}"
                    );
                    warned = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }
        };

        for message in &mut signals {
            if message.is_err() {
                break;
            }
            if sender.send(()).is_err() {
                return;
            }
        }

        // The bus or the daemon went away; reconnect rather than go silent.
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

#[cfg(windows)]
mod windows_backend {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    use qtbridge::QThreadHandle;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_DWORD, REG_NOTIFY_CHANGE_LAST_SET,
        REG_SAM_FLAGS, RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_VOLUME,
        DEV_BROADCAST_HDR, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG,
        RegisterClassW, SetTimer, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DEVICECHANGE,
        WM_TIMER, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    use crate::workspace::Workspace;

    const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";
    const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    /// `1` when apps use the light theme, `0` when they use the dark one.
    const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";

    const WINDOW_CLASS: &str = "DaeQtVolumeMonitor";
    const VOLUME_REFRESH_TIMER: usize = 1;
    /// One plug produces a burst of drive, volume and mount events; collapse
    /// them into one re-list so the sidebar does not run several overlapping
    /// disk probes whose results can land out of order.
    const VOLUME_DEBOUNCE_MS: u32 = 350;

    /// The window procedure has no user data, so the process-wide sink is the
    /// hand-off. The monitor is started once.
    static SINK: OnceLock<Sink> = OnceLock::new();
    static VOLUME_REFRESH_PENDING: AtomicBool = AtomicBool::new(false);

    #[derive(Clone)]
    struct Sink {
        thread: Arc<QThreadHandle<Workspace>>,
    }

    impl Sink {
        fn accent(&self, accent: Option<String>) {
            self.thread.invoke_mut(move |workspace| {
                workspace.apply_system_accent(accent);
            });
        }

        fn theme(&self, dark: Option<bool>) {
            self.thread.invoke_mut(move |workspace| {
                workspace.apply_system_theme(dark);
            });
        }

        fn volumes(&self) {
            self.thread.invoke_mut(move |workspace| {
                workspace.notify_volumes_changed();
            });
        }
    }

    pub(crate) fn start(thread: Arc<QThreadHandle<Workspace>>) {
        static STARTED: OnceLock<()> = OnceLock::new();

        let sink = Sink { thread };
        STARTED.get_or_init(move || {
            let accent = sink.clone();
            spawn_thread("dae-accent-watch", move || watch_accent(accent));

            let theme = sink.clone();
            spawn_thread("dae-theme-watch", move || watch_theme(theme));

            spawn_thread("dae-volume-watch", move || watch_volumes(sink));
        });
    }

    fn spawn_thread(name: &str, body: impl FnOnce() + Send + 'static) {
        if let Err(error) = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(body)
        {
            log::warn!(target: "dae::watch", "failed to start {name}: {error}");
        }
    }

    /// Encodes a Rust string as a null-terminated UTF-16 vector for `PCWSTR`.
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_key(path: &str, access: REG_SAM_FLAGS) -> Option<HKEY> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `path` is null-terminated and outlives the call; `key` is a
        // valid out-pointer.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                Some(0),
                access,
                &mut key,
            )
        };
        opened.is_ok().then_some(key)
    }

    fn read_dword(path: &str, name: &str) -> Option<u32> {
        let key = open_key(path, KEY_READ)?;
        let name = wide(name);
        let mut kind = REG_DWORD;
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: `name` outlives the call; the out-pointers are valid and the
        // buffer is exactly one DWORD, which `size` announces.
        let read = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(&mut value as *mut u32 as *mut u8),
                Some(&mut size),
            )
        };
        // SAFETY: `key` came from `open_key` and is closed exactly once.
        let _ = unsafe { RegCloseKey(key) };
        (read.is_ok() && kind == REG_DWORD && size >= 4).then_some(value)
    }

    fn read_dark() -> Option<bool> {
        read_dword(PERSONALIZE_KEY, APPS_USE_LIGHT_THEME).map(|light| light == 0)
    }

    /// Reports the current accent, then waits for the DWM key to move.
    ///
    /// `RegNotifyChangeKeyValue` in its synchronous form blocks until a value
    /// under the key is written and needs no event handle. Watching the key
    /// rather than the `WM_DWMCOLORIZATIONCOLORCHANGED` broadcast avoids a
    /// second hidden window and reports the *accent* rather than the title-bar
    /// colorization colour.
    fn watch_accent(sink: Sink) {
        sink.accent(crate::platform::accent());

        let Some(key) = open_key(DWM_KEY, KEY_NOTIFY) else {
            // Nothing to watch; the reading above is still correct.
            return;
        };

        loop {
            // SAFETY: `key` is an open key. With `fasynchronous` false and no
            // event this call blocks the thread until the key is written,
            // which is the wait wanted; `None` is a valid absent `HANDLE`.
            let changed = unsafe {
                RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, None, false)
            };
            if changed.is_err() {
                break;
            }
            sink.accent(crate::platform::accent());
        }

        // SAFETY: `key` is closed exactly once, on the way out of the loop.
        let _ = unsafe { RegCloseKey(key) };
    }

    /// Reports the current light/dark preference, then follows the same
    /// Personalize key Qt's style hints read.
    fn watch_theme(sink: Sink) {
        sink.theme(read_dark());

        let Some(key) = open_key(PERSONALIZE_KEY, KEY_NOTIFY) else {
            return;
        };

        loop {
            // SAFETY: identical to `watch_accent`'s blocking registry wait.
            let changed = unsafe {
                RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, None, false)
            };
            if changed.is_err() {
                break;
            }
            sink.theme(read_dark());
        }

        // SAFETY: `key` is closed exactly once.
        let _ = unsafe { RegCloseKey(key) };
    }

    /// Owns the hidden top-level window that receives `WM_DEVICECHANGE`.
    ///
    /// Volume arrivals and removals are broadcast to every top-level window;
    /// a message-only window (`HWND_MESSAGE`) is defined by not receiving
    /// broadcasts, so the window is ordinary, never shown and never destroyed
    /// until the process ends.
    fn watch_volumes(sink: Sink) {
        if SINK.set(sink).is_err() {
            return;
        }

        let class_name = wide(WINDOW_CLASS);

        // SAFETY: `GetModuleHandleW(None)` asks for this process's module; the
        // handle only associates the window class with it.
        let instance = match unsafe { GetModuleHandleW(None) } {
            Ok(module) => HINSTANCE(module.0),
            Err(error) => {
                log::warn!(target: "dae::watch", "volume watch has no module handle: {error}");
                return;
            }
        };

        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };

        // SAFETY: `class` is fully initialised, `lpszClassName` points into
        // `class_name` which outlives the call, and the procedure is a plain
        // `extern "system"` fn. Zero means the class is already taken.
        if unsafe { RegisterClassW(&class) } == 0 {
            log::warn!(target: "dae::watch", "volume watch window class is already registered");
            return;
        }

        // SAFETY: the class name is the one just registered, the absent parent
        // makes this a top-level window — the kind device changes are
        // broadcast to — and style 0 means it is never shown or focused.
        let _window = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        } {
            Ok(window) => window,
            Err(error) => {
                log::warn!(
                    target: "dae::watch",
                    "could not create the volume watch window: {error}"
                );
                return;
            }
        };

        let mut message = MSG::default();
        // SAFETY: this thread owns the window above, and `message` is a valid
        // out-parameter. Zero (`WM_QUIT`) or a negative return ends the pump.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            // SAFETY: `GetMessageW` filled `message` completely.
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// Hears the broadcasts, debounces the burst and re-lists the volumes.
    ///
    /// # Safety
    ///
    /// Called by the system with a window handle belonging to this thread and
    /// the message parameters that go with `message`; the only pointer read is
    /// the `DEV_BROADCAST_HDR` a device message carries in `lparam`.
    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_DEVICECHANGE && is_volume_change(wparam, lparam) {
            if !VOLUME_REFRESH_PENDING.swap(true, Ordering::SeqCst) {
                // SAFETY: `window` is this thread's window and the timer
                // procedure is the absent one, so the tick arrives as
                // `WM_TIMER` to the same procedure.
                let armed = unsafe {
                    SetTimer(Some(window), VOLUME_REFRESH_TIMER, VOLUME_DEBOUNCE_MS, None)
                };
                if armed == 0 {
                    // Without a timer the debounce would swallow every later
                    // event, so answer this one immediately.
                    VOLUME_REFRESH_PENDING.store(false, Ordering::SeqCst);
                    report_volumes();
                }
            }
            return LRESULT(0);
        }

        if message == WM_TIMER && wparam.0 == VOLUME_REFRESH_TIMER {
            // SAFETY: the timer belongs to this window and is killed once.
            let _ = unsafe { KillTimer(Some(window), VOLUME_REFRESH_TIMER) };
            if VOLUME_REFRESH_PENDING.swap(false, Ordering::SeqCst) {
                report_volumes();
            }
            return LRESULT(0);
        }

        // SAFETY: `window` is the handle this message arrived for, so the
        // default procedure is the right home for anything unhandled.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    fn report_volumes() {
        if let Some(sink) = SINK.get() {
            sink.volumes();
        }
    }

    /// Whether a `WM_DEVICECHANGE` is a volume arriving or leaving.
    ///
    /// `DBT_DEVNODES_CHANGED` fires for every device-tree change — a mouse, a
    /// webcam, a Bluetooth pair — and other device types (interfaces, ports)
    /// are not mounted volumes, so only an arrival/removal with a
    /// `DBT_DEVTYP_VOLUME` header moves the sidebar's disk list.
    fn is_volume_change(wparam: WPARAM, lparam: LPARAM) -> bool {
        let arrival = wparam.0 == DBT_DEVICEARRIVAL as usize;
        let removal = wparam.0 == DBT_DEVICEREMOVECOMPLETE as usize;
        if (!arrival && !removal) || lparam.0 == 0 {
            return false;
        }

        // SAFETY: for the two events admitted above, `lparam` points to a
        // `DEV_BROADCAST_*` structure whose first field is the shared header,
        // as documented for `WM_DEVICECHANGE`. It is borrowed for this read.
        let header = unsafe { &*(lparam.0 as *const DEV_BROADCAST_HDR) };
        header.dbch_devicetype == DBT_DEVTYP_VOLUME
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::WindowsAndMessaging::{
            DBT_DEVNODES_CHANGED, DBT_DEVTYP_DEVICEINTERFACE, DEV_BROADCAST_HDR_DEVICE_TYPE,
        };

        /// Only the shared header is ever read, so the tests build that part.
        fn broadcast(device_type: DEV_BROADCAST_HDR_DEVICE_TYPE) -> DEV_BROADCAST_HDR {
            DEV_BROADCAST_HDR {
                dbch_size: std::mem::size_of::<DEV_BROADCAST_HDR>() as u32,
                dbch_devicetype: device_type,
                dbch_reserved: 0,
            }
        }

        fn as_lparam(header: &DEV_BROADCAST_HDR) -> LPARAM {
            LPARAM(header as *const DEV_BROADCAST_HDR as isize)
        }

        #[test]
        fn forwards_volume_arrivals_and_removals() {
            let volume = broadcast(DBT_DEVTYP_VOLUME);

            assert!(is_volume_change(
                WPARAM(DBT_DEVICEARRIVAL as usize),
                as_lparam(&volume)
            ));
            assert!(is_volume_change(
                WPARAM(DBT_DEVICEREMOVECOMPLETE as usize),
                as_lparam(&volume)
            ));
        }

        #[test]
        fn ignores_every_other_device_event() {
            let volume = broadcast(DBT_DEVTYP_VOLUME);
            assert!(!is_volume_change(
                WPARAM(DBT_DEVNODES_CHANGED as usize),
                as_lparam(&volume)
            ));

            let interface = broadcast(DBT_DEVTYP_DEVICEINTERFACE);
            assert!(!is_volume_change(
                WPARAM(DBT_DEVICEARRIVAL as usize),
                as_lparam(&interface)
            ));

            assert!(!is_volume_change(
                WPARAM(DBT_DEVICEARRIVAL as usize),
                LPARAM(0)
            ));
        }
    }
}

#[cfg(all(target_os = "linux", test))]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    /// A private session bus, so the test never reads or writes the user's
    /// desktop accent. The minimal configuration carries no `<servicedir>`,
    /// so the bus cannot activate the real portal behind the mock's back.
    struct PrivateBus {
        child: Child,
        config: std::path::PathBuf,
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(&self.config);
            // SAFETY: the test is `#[ignore]`d and runs with one test thread;
            // restoring the variable keeps a later filtered test on the real
            // bus.
            unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") };
        }
    }

    fn start_private_bus() -> Option<PrivateBus> {
        let config =
            std::env::temp_dir().join(format!("dae-accent-test-{}.conf", std::process::id()));
        std::fs::write(
            &config,
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow user="*"/>
    <allow own="*"/>
    <allow send_type="method_call"/>
    <allow send_type="signal"/>
    <allow send_type="method_return"/>
    <allow send_type="error"/>
    <allow receive_type="method_call"/>
    <allow receive_type="signal"/>
    <allow receive_type="method_return"/>
    <allow receive_type="error"/>
  </policy>
</busconfig>
"#,
        )
        .ok()?;

        let mut child = match Command::new("dbus-daemon")
            .args(["--config-file"])
            .arg(&config)
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => {
                let _ = std::fs::remove_file(&config);
                return None;
            }
        };
        let address = child.stdout.take().and_then(|stdout| {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).ok()?;
            Some(line.trim().to_owned())
        });
        let Some(address) = address.filter(|address| !address.is_empty()) else {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&config);
            return None;
        };
        // SAFETY: the test is `#[ignore]`d and runs with one test thread, so
        // no other test reads or writes the environment concurrently.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
        Some(PrivateBus { child, config })
    }

    /// The portal's signal body is `(s namespace, s key, v value)`. A wrong
    /// signature, a sender that does not match the rule, or the variant
    /// wrapper around `(ddd)` all silently produce no retint.
    #[test]
    #[ignore = "starts a private dbus-daemon and waits for a portal signal"]
    fn portal_setting_changed_reaches_the_accent_watcher() {
        let Some(bus) = start_private_bus() else {
            eprintln!("dbus-daemon unavailable; skipping");
            return;
        };
        // The watcher now shares the process-wide session connection, which an
        // earlier test may have dialed to the real bus before the environment
        // pointed at this one.
        crate::platform::portal::forget();

        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            super::listen_for_accent_changes(move |accent| {
                let _ = sender.send(accent);
            });
        });

        // The listener connects and registers its match rule asynchronously;
        // the retry below tolerates a signal emitted before that lands.
        std::thread::sleep(Duration::from_millis(300));

        let portal = Connection::session().expect("private session bus");
        portal
            .request_name("org.freedesktop.portal.Desktop")
            .expect("portal name on the private bus");

        let emit = |key: &str, value: Value<'static>| {
            portal
                .emit_signal(
                    None::<&str>,
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.portal.Settings",
                    "SettingChanged",
                    &("org.freedesktop.appearance", key, value),
                )
                .expect("emit SettingChanged");
        };

        // Establish the subscription: the listener registers its match rule
        // asynchronously, so repeat until one emission lands.
        let mut received = None;
        for _ in 0..50 {
            emit("accent-color", Value::from((0.2f64, 0.4f64, 0.6f64)));
            if let Ok(accent) = receiver.recv_timeout(Duration::from_millis(100)) {
                received = accent;
                break;
            }
        }
        assert_eq!(received.as_deref(), Some("#336699"));

        emit("color-scheme", Value::from(1u32));
        assert!(
            receiver.recv_timeout(Duration::from_millis(300)).is_err(),
            "an unrelated appearance key must not be reported"
        );

        // The palette-index branch, timed now that the rule is known live.
        let started = std::time::Instant::now();
        emit("accent-color", Value::from(3u32));
        let accent = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("accent change");
        println!("portal signal latency: {:?}", started.elapsed());
        assert_eq!(accent.as_deref(), Some("#3a944a"));

        drop(bus);
    }

    /// What one turn of the retired two-second loops cost on this machine:
    /// the mount walk plus the D-Bus handshake and `Read`. Both now run only
    /// when an event says something changed.
    #[test]
    #[ignore = "prints the per-poll cost the two-second watchers used to pay"]
    fn reports_the_cost_of_one_poll() {
        let _ = dae_core::fs::sidebar::disk_signature();
        let _ = crate::platform::accent();

        let mut volumes = Vec::with_capacity(20);
        let mut accents = Vec::with_capacity(20);
        for _ in 0..20 {
            let started = std::time::Instant::now();
            let _ = dae_core::fs::sidebar::disk_signature();
            volumes.push(started.elapsed());

            let started = std::time::Instant::now();
            let _ = crate::platform::accent();
            accents.push(started.elapsed());
        }
        volumes.sort();
        accents.sort();
        println!(
            "disk_signature median {:?} (min {:?}, max {:?})",
            volumes[volumes.len() / 2],
            volumes[0],
            volumes[volumes.len() - 1]
        );
        println!(
            "accent read median {:?} (min {:?}, max {:?})",
            accents[accents.len() / 2],
            accents[0],
            accents[accents.len() - 1]
        );
    }
}
