//! Qt Quick shell bridge.
//!
//! This crate is the Qt half of the engine seam described in
//! `docs/decisions/engine-qt-quick.md` §4. It carries only the code that was
//! proven by gates 1–4 and is now product infrastructure:
//!
//! * [`model::DirectoryListModel`] — a `QAbstractListModel` fed by the real
//!   `dae_core::fs::listing` stream (gate 1).
//! * [`window`] — frameless chrome, Mica/Acrylic and native hit testing, with
//!   one state record per HWND so a second window is not a special case
//!   (gates 3 and 4).
//! * [`ime`] — the `CPS_CANCEL` guard that runs before Qt moves focus, so a
//!   composition is cancelled instead of being committed as raw pinyin
//!   (gate 2).
//!
//! Nothing here is a benchmark harness: the spike clocks, JSON result writers,
//! synthetic scroll workload and scripted input live in `bench/qt-*` only.
//!
//! # Platforms
//!
//! The crate compiles on Windows, Linux and macOS. The *implementation* of the
//! native chrome is still Windows-only, because all four gates were measured
//! there, but the C++ seam no longer is: `cpp/window.h` and `cpp/ime.h` keep
//! the same entry points on every platform and do only the portable part
//! elsewhere.
//!
//! | | Windows | Linux / macOS |
//! |---|---|---|
//! | frame, move, resize | Win32 hit test (`WM_NCHITTEST`) | frameless Qt window; QML `startSystemMove`, and `startSystemResize` with a manual geometry fallback because Cocoa does not implement it |
//! | backdrop | DWM Mica/Acrylic | Wayland `ext-background-effect-v1`; macOS `NSVisualEffectView`; solid chrome when the compositor offers neither |
//! | IME focus cancel | `CPS_CANCEL` guard (gate 2) | `QInputMethod::reset()`, whose Cocoa and ibus implementations both cancel; the guard installs on all three, see `cpp/ime.h` |
//! | `dae://` registration | `HKCU` write on claim (`activation.rs`) | desktop entry + `xdg-mime` on Linux; `CFBundleURLTypes` + `QFileOpenEvent` on macOS |
//!
//! Logging and the panic hook are installed by [`logging::init`] — the file the
//! settings panel opens is written by this process.
//!
//! A Linux/macOS release artifact is therefore a working shell with the
//! platform's own chrome, not a pixel-for-pixel copy of the Windows one. Each
//! native behaviour above lands on those platforms with its own measured gate
//! rather than as an untested guess.

pub mod activation;
pub mod allocator;
pub mod appearance;
pub mod bulk_rename_bridge;
pub mod checksum_bridge;
pub mod command_registry;
pub mod compare_bridge;
pub mod config;
mod default_manager;
pub mod diff_bridge;
pub mod duplicate_bridge;
pub mod extensions;
pub mod file_tools_bridge;
/// The `org.freedesktop.FileManager1` service that makes "show in file
/// manager" callers (Zed, Chrome, the portal) land in dae on Linux.
#[cfg(target_os = "linux")]
mod file_manager1;
/// The XDG desktop portal `FileChooser` backend that makes every Linux
/// application's file picker the in-shell dialog.
pub mod file_chooser;
/// The elevated child's entry point, re-exported for `apps/dae`'s `main`:
/// `dae-app` links this crate rather than the core, and the branch that runs an
/// elevated job has to answer before Qt exists, so it cannot live in a QObject.
pub mod elevated {
    pub use dae_core::fs::elevated::{JOB_FLAG, ElevatedJob, run_from_args};
}
/// Out-of-process VFS worker entry point (`--vfs-worker`), checked before Qt
/// or single-instance locks initialize.
pub mod vfs_worker {
    pub use dae_core::fs::vfs::worker::{WORKER_FLAG, enable_default_archive_canary, run_from_args};
}
mod errors;
pub mod file_clipboard;
pub mod format;
pub mod git_branch_model;
pub mod i18n;
pub mod icons;
pub mod ime;
pub mod jump_list;
mod linux_desktop;
mod windows_desktop;
pub mod logging;
pub mod crash;
#[cfg(windows)]
pub mod explorer_command;
pub mod markdown_model;
pub mod material;
pub mod model;
mod model_layout;
pub mod network_discovery;
mod office_markup;
pub mod open_with_model;
pub mod operation_model;
pub mod overview_model;
pub mod platform;
pub mod preferences;
pub mod preview;
mod preview_highlight;
mod preview_markup;
pub mod properties;
mod runtime;
pub mod search_model;
mod selection;
pub mod session;
pub mod share;
pub mod shelf_model;
pub mod shell;
pub mod shell_command_model;
pub mod sidebar_model;
pub mod sidebar_tree_model;
pub mod space_analyzer_bridge;
pub mod startup;
mod system_watch;
pub mod tags;
#[cfg(any(windows, target_os = "linux"))]
mod virtual_file;
pub mod terminal;
pub mod trash_model;
pub mod updater;
pub mod window;
pub mod workspace;
pub mod workspace_store;

/// Initializes the settings registry and runs legacy migrations once.
///
/// Called early from `main` so startup choices (`shell_first`, theme, custom UI
/// font) can be read before `dae_qt::init` registers QML types.
pub fn init_settings() {
    use std::sync::Once;

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Err(error) = dae_core::settings::init() {
            log::error!(target: "dae", "settings initialization failed: {error}");
        } else {
            appearance::migrate_legacy();
            preferences::migrate_legacy();
        }
    });
}

/// Process-wide setup that must run before the QML engine creates a window.
pub fn init() {
    // First, so the settings/profile lines below and every `dae-core` warning
    // reach the file. Idempotent: the binary calls it before claiming the
    // instance lock, and this call is then a no-op.
    logging::init();
    init_settings();
    window::enable_diagnostics();
    window::enable_alpha();
    window::startup_mark("alpha");
    // The application font is the fallback for every Text item that does not
    // name a family; it has to be chosen before the first QML component is
    // created so nothing paints in the old face and then reflows. This is also
    // where the bundled Google Sans Flex / Google Sans Code resources enter the
    // font database (proposal §6.2.1, §9.2); a custom UI family from settings
    // is applied in the same call.
    let ui_font = dae_core::settings::load_settings()
        .ok()
        .and_then(|settings| settings.fonts.ui_family)
        .unwrap_or_default();
    window::apply_fonts(&ui_font);

    // The first font-database query builds the whole Windows database and CJK
    // fallback face (~400–500 ms). Start it immediately after `apply_fonts`
    // (which takes the same lock for `addApplicationFont`) so it overlaps with
    // QML type registration, icon setup, engine creation, and tree build.
    //
    // Linux is excluded on purpose: Fontconfig's scan is ~5 ms there and Qt's
    // face cache is per thread (`docs/decisions/linux-qt-startup.md`).
    // `DAE_FONT_WARM=0` skips the worker on Windows for A/B measurement.
    #[cfg(windows)]
    if std::env::var_os("DAE_FONT_WARM")
        .is_none_or(|value| value != std::ffi::OsStr::new("0"))
    {
        if let Err(error) = std::thread::Builder::new()
            .name("dae-font-warm".to_owned())
            .spawn(window::warm_font_database)
        {
            log::warn!(target: "dae", "could not start font warm thread: {error}");
        }
    }

    // Qt Bridge types are registered by hand instead of through a generated
    // plugin, so this has to happen before `Main.qml` is parsed.
    use qtbridge::QmlElement as _;
    startup::Startup::register();
    session::Session::register();
    tags::TagStore::register();
    config::AppConfig::register();
    appearance::Appearance::register();
    command_registry::CommandRegistry::register();
    extensions::Extensions::register();
    network_discovery::NetworkDiscovery::register();
    preferences::ExplorerPrefs::register();
    bulk_rename_bridge::BulkRenameBridge::register();
    checksum_bridge::ChecksumBridge::register();
    duplicate_bridge::DuplicateBridge::register();
    space_analyzer_bridge::SpaceAnalyzerBridge::register();
    compare_bridge::CompareBridge::register();
    diff_bridge::DiffBridge::register();
    file_tools_bridge::FileToolsBridge::register();
    workspace_store::WorkspaceStore::register();
    shelf_model::ShelfStore::register();
    sidebar_model::SidebarModel::register();
    markdown_model::MarkdownModel::register();
    trash_model::TrashModel::register();
    shell_command_model::ShellCommandModel::register();
    open_with_model::OpenWithModel::register();
    overview_model::OverviewModel::register();
    git_branch_model::GitBranchModel::register();
    git_branch_model::GitPanelController::register();
    operation_model::OperationModel::register();
    sidebar_tree_model::SidebarTreeModel::register();
    search_model::SearchModel::register();
    search_model::ContentSearchModel::register();
    model::DirectoryListModel::register();
    updater::Updater::register();
    shell::Shell::register();
    window::WindowController::register();
    terminal::TerminalSession::register();
    preview::PreviewController::register();
    properties::PropertiesController::register();
    workspace::Workspace::register();
    file_chooser::FileChooser::register();
    window::apply_app_identity();
    // `format::size` is called from `data()`; it has to know the unit before
    // the first listing, not when the preferences singleton is first touched.
    preferences::apply_process_wide_preferences();
    window::startup_mark("settings");
    // The taskbar's right-click menu (Windows) and the desktop entry's quick
    // actions (Linux) are rebuilt from the pinned favorites and recent folders
    // by `activation::after_first_frame`: the worker writes after a quiet
    // window anyway, and on Linux the write can spawn `update-desktop-database`.
    terminal::register_item();
    window::startup_mark("terminal");
    // Must precede the first QML portal call; see `acquire_if_configured`.
    #[cfg(target_os = "linux")]
    file_chooser::acquire_if_configured();
}

/// Loads the file-backed connection and cloud-account registries once. They
/// live in `dae-core` and read the same `%APPDATA%` documents the WebView shell
/// wrote, so an existing install keeps its connections instead of starting
/// with an empty list.
pub(crate) fn init_stores() {
    use std::sync::Once;

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Err(error) = dae_core::fs::connections::init() {
            log::error!(target: "dae", "connection store initialization failed: {error}");
        }
        if let Err(error) = dae_core::fs::cloud::accounts::init() {
            log::error!(target: "dae", "cloud account store initialization failed: {error}");
        }
    });
}
