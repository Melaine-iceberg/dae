//! The Qt Quick shell binary.
//!
//! `main` only creates the application and the QML engine; views live in
//! `qml/`, the bridge in `crates/dae-qt`, and the domain in `dae-core`.

// A GUI binary must not allocate a console window in release. Debug keeps it,
// because that is where the startup profile lines are printed.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// Ported from the Tauri shell's `main.rs`, and it belongs here for the same
// reason it lived in that bin target: `#[global_allocator]` is installed by the
// crate that links the final executable. `dae-qt` and `dae-core` arrive as
// rlibs, so declaring it there would make the shim a link-order dependency.
//
// Scope: this is the Rust half. On Unix, `mimalloc`'s `override` feature also
// exports `malloc`/`free` from the same static archive, so Qt/QML and the C++
// bridge allocate through the same mimalloc heap (see `apps/dae/Cargo.toml`).
// On Windows the QML engine, `QString`, `QQuickItem` and the scene graph
// allocate inside prebuilt Qt DLLs whose import tables point straight at
// `ucrtbase.dll` — a `malloc` symbol in this binary cannot intercept them.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use qtbridge::QApp;
use qtbridge::qtbridge_type_lib::QQmlEngine;

// Defined in `cpp/qml_cache_init.cpp`. The call does nothing on its own: it is
// the reference the linker needs to keep the generated QML units (and the loader
// that registers them) from being dropped out of the C++ static archive. Without
// it the engine silently compiles the `.qml` sources at run time — see
// `docs/qml-aot.md`.
unsafe extern "C" {
    fn dae_qml_cache_init();
}

#[cfg(unix)]
mod mimalloc_tuning {
    use core::ffi::{c_int, c_long};

    // Exact enum indices from `libmimalloc-sys 0.1.49` `v3/include/mimalloc.h`.
    const MI_OPTION_PURGE_DELAY: c_int = 15;
    const MI_OPTION_ARENA_PURGE_MULT: c_int = 24;
    const MI_OPTION_MINIMAL_PURGE_SIZE: c_int = 44;

    unsafe extern "C" {
        fn mi_option_set_default(option: c_int, value: c_long);
        fn mi_collect(force: bool);
    }

    pub fn apply_defaults() {
        if std::env::var_os("DAE_MIMALLOC_TUNING")
            .is_some_and(|value| value == std::ffi::OsStr::new("0"))
        {
            return;
        }
        // Keep THP and arena eager commit enabled (disabling them regressed
        // 120k listing by +6.9% to +15.0% in A/B), and shorten purge delay /
        // granularity so idle trim returns pages promptly within <3% cost.
        // `mi_option_set_default` respects any explicit `MIMALLOC_*` env vars.
        // SAFETY: called at process entry before any worker thread starts.
        unsafe {
            mi_option_set_default(MI_OPTION_PURGE_DELAY, 2);
            mi_option_set_default(MI_OPTION_ARENA_PURGE_MULT, 2);
            mi_option_set_default(MI_OPTION_MINIMAL_PURGE_SIZE, 64);
        }
    }

    pub fn trim() {
        // SAFETY: `mi_collect(true)` is safe to call on the GUI thread to
        // return unused mimalloc segments/pages to the OS.
        unsafe {
            mi_collect(true);
        }
    }
}

fn main() {
    #[cfg(unix)]
    {
        mimalloc_tuning::apply_defaults();
        dae_qt::allocator::register_trim_hook(mimalloc_tuning::trim);
    }

    // An elevated child is *this* binary started with `--elevated-job`: it
    // performs one file operation and exits. The branch is first so that no
    // window, no QML engine and no single-instance claim exists on that path —
    // an elevated copy of the shell would be a second shell, and the instance
    // lock would hand the job back to the unprivileged window that asked for
    // it. See `dae_core::fs::elevated`.
    if let Some(code) = dae_qt::elevated::run_from_args() {
        std::process::exit(code);
    }

    // Out-of-process VFS worker (`--vfs-worker`): serves NDJSON VFS RPC over
    // stdin/stdout before any Qt state or single-instance lock is created.
    if let Some(code) = dae_qt::vfs_worker::run_from_args() {
        std::process::exit(code);
    }

    // Packaged Explorer context-menu server: this launch is COM activation,
    // not the shell. It is checked before any Qt state exists for the same
    // reason as the elevated child.
    #[cfg(windows)]
    if std::env::args()
        .skip(1)
        .any(|argument| argument == "-ExplorerCommand")
    {
        std::process::exit(dae_qt::explorer_command::run());
    }

    // Armed before any Qt object exists: a crash during startup is exactly the
    // one a bug report cannot reproduce. The panic hook adds its own dump.
    dae_qt::crash::install();

    // `DAE_STARTUP_PERF=1` prints process-relative marks on stderr. Started
    // before anything else so the first mark lines up with the spawn a harness
    // measures.
    dae_qt::window::startup_begin();
    dae_qt::window::startup_mark("main");

    // Armed before QGuiApplication and before `logging::init`: the harness
    // starts its grace window at process spawn, so the timer has to count from
    // the same instant. No-op unless `perf-train` is compiled in.
    perf_train::arm();

    // Windows pins D3D11, which is the backend gates 1–4 were measured on.
    // macOS and Linux keep Qt's own choice (Metal and OpenGL respectively);
    // the gated native paths there are Qt's platform integration, not a
    // renderer this shell chose.
    #[cfg(windows)]
    if std::env::var_os("QSG_RHI_BACKEND").is_none() {
        // No other thread exists yet; this is the same single-threaded setup
        // the spike did before creating QGuiApplication.
        unsafe {
            std::env::set_var("QSG_RHI_BACKEND", "d3d11");
        }
    }

    // Linux opt-in (settings, off by default): the Vulkan RHI backend.
    // An explicit `QSG_RHI_BACKEND` already in the environment wins, same
    // as the Windows pin above; the preference is read from disk here
    // because no QObject exists yet and Qt reads the variable when its
    // RHI is first created.
    #[cfg(target_os = "linux")]
    if std::env::var_os("QSG_RHI_BACKEND").is_none()
        && dae_qt::preferences::vulkan_rhi_enabled()
    {
        // SAFETY: no other thread exists yet (same setup as the Windows pin).
        unsafe {
            std::env::set_var("QSG_RHI_BACKEND", "vulkan");
        }
    }

    // Registers the precompiled QML units before the engine is created so any
    // component load can resolve cached units immediately. This is also the only
    // reference to `cpp/qml_cache_init.cpp`, keeping the static units linked.
    unsafe { dae_qml_cache_init() };

    let mut app = QApp::new();
    dae_qt::window::startup_mark("qgui-application");

    // Before `claim`: a failed scheme registration or a refused instance lock
    // is exactly the kind of failure nobody can reproduce later, and starting
    // here means it lands in the file rather than in a stderr a release build
    // does not have.
    dae_qt::logging::init();
    dae_qt::window::startup_mark("logging");

    // Default canary: run `archive:` browsing/ops in an isolated `--vfs-worker`
    // subprocess unless `DAE_VFS_WORKER_SCHEMES` is explicitly set (e.g. `none`).
    dae_qt::vfs_worker::enable_default_archive_canary();

    // A later launch must not create a second shell. The owner receives the
    // command line over a local socket; this process exits before any window
    // exists. `dae://` registration runs after the first frame.
    if !dae_qt::activation::claim() {
        return;
    }
    dae_qt::window::startup_mark("claim");

    dae_qt::init_settings();
    let shell_first = dae_qt::appearance::stored_shell_first();
    #[cfg(windows)]
    let win32_placeholder_enabled = std::env::var_os("DAE_WIN32_PLACEHOLDER")
        .map_or(true, |value| value != std::ffi::OsStr::new("0"));

    // Put a solid, text-free window on screen before QML registration, font
    // work, or engine loading. On Windows this is a pure Win32 window that
    // paints synchronously (~30–50 ms) and lets D3D11 pre-warm in parallel while
    // `dae_qt::init` and `engine.load` run.
    //
    // `settings.toml`'s `shellFirst` decides (default on); `DAE_SHELL_FIRST`
    // overrides it for measurement.
    #[cfg(windows)]
    {
        if shell_first && win32_placeholder_enabled {
            dae_qt::window::show_placeholder(
                false,
                dae_qt::appearance::stored_placeholder_dark(),
            );
            dae_qt::window::startup_mark("shell");
        }
        dae_qt::window::spawn_d3d11_prewarm();
    }

    // The alpha buffer is chosen before the engine creates the first window;
    // DwmEnableBlurBehindWindow then composites the backdrop behind it. On
    // Windows, `dae_qt::init` also spawns the font-database warm worker right
    // after `apply_fonts` so it overlaps with type registration and engine setup.
    dae_qt::init();
    dae_qt::window::startup_mark("qt-init");

    #[cfg(windows)]
    if shell_first && !win32_placeholder_enabled {
        dae_qt::window::show_placeholder(
            dae_qt::appearance::stored_system_titlebar(),
            dae_qt::appearance::stored_placeholder_dark(),
        );
        dae_qt::window::startup_mark("shell");
    }

    #[cfg(not(windows))]
    if shell_first {
        dae_qt::window::show_placeholder(
            dae_qt::appearance::stored_system_titlebar(),
            dae_qt::appearance::stored_placeholder_dark(),
        );
        dae_qt::window::startup_mark("shell");
    }

    let engine_ptr = unsafe {
        app.qml_engine().get_unchecked_mut() as *mut QQmlEngine as usize
    };
    dae_qt::window::startup_mark("qml-engine");
    // The persisted language has to be installed before `Main.qml` is loaded,
    // otherwise the first window paints its source strings once and only
    // retranslates on the next switch. The engine is attached so a change from
    // the settings panel can retranslate live.
    dae_qt::i18n::attach_engine(engine_ptr);
    dae_qt::i18n::apply_stored();
    dae_qt::preview::register_image_providers(engine_ptr);
    // Hooked before the root exists: the hook listens to `objectCreated` as
    // well as the roots already there, which is what the deferred load needs.
    dae_qt::window::watch_first_frame(engine_ptr);
    if shell_first {
        // The load runs from the event loop: immediately on the first tick when
        // the Win32 placeholder is already painted, or after `frameSwapped` on
        // the QQuickWindow stand-in path. C++ marks `qml-loaded` then.
        dae_qt::window::load_after_shell(engine_ptr, "qrc:/qt/qml/dae/qml/Main.qml");
    } else {
        app.load_qml_from_file("qrc:/qt/qml/dae/qml/Main.qml");
        dae_qt::window::startup_mark("qml-loaded");
    }

    app.run();
    dae_qt::window::hide_placeholder();
    dae_qt::window::release_d3d11_prewarm();
    dae_qt::window::flush_app_icon();
}

/// Quits on a timer, for the profiled builds only.
///
/// Ported from the retired Tauri shell's `spawn_training_quit`
/// because the reason is the same: LLVM's PGO counters are written from
/// `atexit` / `.fini_array` hooks, so the process has to leave through the C
/// runtime's exit path for a profile to exist, and an unattended training run
/// (`scripts/opt/pgo.mjs train`) has nobody to close it. `DAE_PERF_TRAIN_QUIT_MS`
/// is unset in every normal launch.
///
/// `std::process::exit` reaches `ExitProcess` on Windows and skips those hooks,
/// and killing the process from outside skips them by definition. The Qt shell
/// goes one step further than the Tauri one: it writes the counters with
/// `__llvm_profile_write_file` and then leaves through `_exit` (Unix) or
/// `TerminateProcess` (Windows), because Qt's teardown measured 20s on Windows
/// and can hang under `xvfb` — long enough to fall outside the harness's grace
/// window.
#[cfg(feature = "perf-train")]
mod perf_train {
    pub fn arm() {
        let Some(milliseconds) = std::env::var("DAE_PERF_TRAIN_QUIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
        else {
            return;
        };

        // stderr is captured into `.perf/training.log`; the two lines are how a
        // failed run tells "the hook never fired" from "it fired and the exit
        // hung". The absolute timestamp correlates the log with the CI job.
        eprintln!(
            "[perf] training quit armed at {} (+{milliseconds}ms)",
            epoch_ms()
        );

        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(milliseconds));
            flush();
            finish();
        });
    }

    fn epoch_ms() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0)
    }

    /// compiler-rt's own "save now" entry point, the function its exit handler
    /// calls. It covers counters from the Rust crates and, when the bridge was
    /// compiled by clang, the cxx-qt C++ units too: both register with the one
    /// profiling runtime `-Cprofile-generate` links.
    fn flush() {
        // SAFETY: the symbol is part of that runtime, and `perf-train` is only
        // ever set for the instrumented build; any other build fails to link.
        unsafe extern "C" {
            fn __llvm_profile_write_file() -> i32;
        }
        // SAFETY: compiler-rt documents this as callable from any thread.
        let status = unsafe { __llvm_profile_write_file() };
        eprintln!(
            "[perf] profile counters flushed at {} (status {status})",
            epoch_ms()
        );
    }

    #[cfg(not(windows))]
    fn finish() -> ! {
        // SAFETY: `_exit` skips every exit handler. The counters were already
        // written by `flush`, and the handlers Qt and the platform plugins
        // register can take seconds or hang under xvfb.
        unsafe extern "C" {
            fn _exit(status: i32) -> !;
        }
        unsafe { _exit(0) }
    }

    #[cfg(windows)]
    fn finish() -> ! {
        // `_exit` is not enough here: it reaches `ExitProcess`, which still
        // runs every loaded DLL's detach routine, and Qt's D3D11 backend spends
        // ~20s there (`QDxgiVSyncService not destroyed in time`) — longer than
        // the harness's grace window at 45s. `TerminateProcess` skips detach
        // entirely, which is safe because the counters are already on disk.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn TerminateProcess(process: *mut core::ffi::c_void, exit_code: u32) -> i32;
        }
        unsafe {
            TerminateProcess(GetCurrentProcess(), 0);
        }
        // `TerminateProcess` only returns on failure; failing to end the
        // process is still better reported by the harness's kill than by
        // falling through into Qt's teardown.
        std::process::abort()
    }
}

/// An ordinary build has no profiling runtime, so there is nothing to arm.
#[cfg(not(feature = "perf-train"))]
mod perf_train {
    pub fn arm() {}
}
