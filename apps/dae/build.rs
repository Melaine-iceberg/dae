use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the QML tree lives inside the binary. Every file below is mounted
/// under this prefix, and the ahead-of-time compiler has to be told exactly the
/// path the engine will ask for (`qrc:/qt/qml/dae/qml/Main.qml`) or it registers
/// units nobody looks up.
const QML_PREFIX: &str = "/qt/qml/dae";

/// Win32 application manifest for `dae.exe`. The segment heap replaces the NT
/// heap behind the process heap, which is what the prebuilt Qt DLLs and our
/// C++ bridge allocate through (`api-ms-win-crt-heap` -> `ucrtbase`); the Rust
/// mimalloc override cannot reach those DLLs on Windows. MSIX-packaged apps get
/// the segment heap from the package policy, while the portable zip has no
/// manifest otherwise. Measured in `docs/decisions/windows-performance-opportunities-round2.md`
/// §5.1: UCRT small allocations ~18–28% faster; the app startup A/B is small
/// (first-frame 661 -> 655 ms) but costs no extra DLL or hook.
const WINDOWS_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="com.melaine.dae" version="{version}" processorArchitecture="*"/>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2,PerMonitor</dpiAwareness>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;

/// The view layer lives at the repository root (`qml/`) so it stays readable
/// next to the decision docs. The resource aliases keep the import paths
/// relative to `qml/` even though the files come from `../../qml/`.
const QML_FILES: &[(&str, &str)] = &[
    // The colour singleton is declared in `qmldir`; without the declaration
    // the engine reads `pragma Singleton` and then refuses to expose the type.
    ("../../qml/Theme.qml", "qml/Theme.qml"),
    ("../../qml/qmldir", "qml/qmldir"),
    ("../../qml/Main.qml", "qml/Main.qml"),
    ("../../qml/ShellWindow.qml", "qml/ShellWindow.qml"),
    ("../../qml/ShellContextMenus.qml", "qml/ShellContextMenus.qml"),
    ("../../qml/ShellTabController.qml", "qml/ShellTabController.qml"),
    ("../../qml/ShellSearchController.qml", "qml/ShellSearchController.qml"),
    ("../../qml/ShellCommandManager.qml", "qml/ShellCommandManager.qml"),
    ("../../qml/ShellActionRouter.qml", "qml/ShellActionRouter.qml"),
    ("../../qml/ShellDialogs.qml", "qml/ShellDialogs.qml"),
    ("../../qml/ShellShortcuts.qml", "qml/ShellShortcuts.qml"),
    ("../../qml/ShellCompareBanner.qml", "qml/ShellCompareBanner.qml"),
    ("../../qml/ShellInspector.qml", "qml/ShellInspector.qml"),
    ("../../qml/ShellStatusBar.qml", "qml/ShellStatusBar.qml"),
    ("../../qml/ShellToolbar.qml", "qml/ShellToolbar.qml"),
    ("../../qml/ShellSplitPane.qml", "qml/ShellSplitPane.qml"),
    ("../../qml/ShellSplitQuickBar.qml", "qml/ShellSplitQuickBar.qml"),
    // Built by `ShellWindow.qml` for its on-demand dialogs and views.
    ("../../qml/LazySurface.qml", "qml/LazySurface.qml"),
    ("../../qml/Locator.qml", "qml/Locator.qml"),
    (
        "../../qml/TransferConflictDialog.qml",
        "qml/TransferConflictDialog.qml",
    ),
    ("../../qml/ConflictSide.qml", "qml/ConflictSide.qml"),
    ("../../qml/TransferQueue.qml", "qml/TransferQueue.qml"),
    ("../../qml/TaskProgressCard.qml", "qml/TaskProgressCard.qml"),
    ("../../qml/StatusCenter.qml", "qml/StatusCenter.qml"),
    ("../../qml/QuickPreview.qml", "qml/QuickPreview.qml"),
    ("../../qml/GitPanel.qml", "qml/GitPanel.qml"),
    ("../../qml/Tab.qml", "qml/Tab.qml"),
    ("../../qml/TopBar.qml", "qml/TopBar.qml"),
    ("../../qml/TransferChip.qml", "qml/TransferChip.qml"),
    ("../../qml/TerminalPanel.qml", "qml/TerminalPanel.qml"),
    ("../../qml/ResizeHandles.qml", "qml/ResizeHandles.qml"),
    ("../../qml/FileList.qml", "qml/FileList.qml"),
    ("../../qml/FileListHeader.qml", "qml/FileListHeader.qml"),
    ("../../qml/FileListInlineRename.qml", "qml/FileListInlineRename.qml"),
    ("../../qml/FileListRowDelegate.qml", "qml/FileListRowDelegate.qml"),
    ("../../qml/FileListDragController.qml", "qml/FileListDragController.qml"),
    ("../../qml/FileListMarquee.qml", "qml/FileListMarquee.qml"),
    ("../../qml/FileListInstantFilter.qml", "qml/FileListInstantFilter.qml"),
    ("../../qml/ListRow.qml", "qml/ListRow.qml"),
    ("../../qml/ScrollBar.qml", "qml/ScrollBar.qml"),
    ("../../qml/FileIcon.qml", "qml/FileIcon.qml"),
    ("../../qml/FileGrid.qml", "qml/FileGrid.qml"),
    ("../../qml/ColumnView.qml", "qml/ColumnView.qml"),
    ("../../qml/EmptyState.qml", "qml/EmptyState.qml"),
    ("../../qml/Shadow.qml", "qml/Shadow.qml"),
    ("../../qml/Shimmer.qml", "qml/Shimmer.qml"),
    ("../../qml/M3Progress.qml", "qml/M3Progress.qml"),
    ("../../qml/M3Loader.qml", "qml/M3Loader.qml"),
    ("../../qml/InkRipple.qml", "qml/InkRipple.qml"),
    ("../../qml/ButtonGroup.qml", "qml/ButtonGroup.qml"),
    ("../../qml/M3Switch.qml", "qml/M3Switch.qml"),
    ("../../qml/M3CheckBox.qml", "qml/M3CheckBox.qml"),
    // The shared chip and text field (docs/ui-redesign/m3-2026.md §A1, §A2)
    // and the connected-fields group that hosts the field.
    ("../../qml/M3Chip.qml", "qml/M3Chip.qml"),
    ("../../qml/M3TextField.qml", "qml/M3TextField.qml"),
    ("../../qml/M3FieldGroup.qml", "qml/M3FieldGroup.qml"),
    // Material 2026 / M3 Expressive desktop primitives: unified button,
    // split creation button, and floating contextual selection toolbar.
    ("../../qml/M3Button.qml", "qml/M3Button.qml"),
    ("../../qml/M3SplitButton.qml", "qml/M3SplitButton.qml"),
    ("../../qml/FloatingActionBar.qml", "qml/FloatingActionBar.qml"),
    // The nine-patch shadow, one texture per theme (proposal §6.5).
    ("../../Assets/shadow-light.png", "qml/assets/shadow-light.png"),
    ("../../Assets/shadow-dark.png", "qml/assets/shadow-dark.png"),
    // The open-with list and Linux window/shell identity need the app icon
    // embedded in QRC: development builds have no hicolor `dae` icon, and
    // Linux/Wayland/X11 windows draw from `QGuiApplication::windowIcon()`.
    // Both light and dark variants ship so the window icon follows the OS
    // colour scheme at runtime.
    ("../../Assets/AppList.targetsize-16.png", "qml/assets/dae-icon-16.png"),
    ("../../Assets/AppList.targetsize-24.png", "qml/assets/dae-icon-24.png"),
    ("../../Assets/AppList.targetsize-32.png", "qml/assets/dae-icon-32.png"),
    ("../../Assets/AppList.targetsize-48.png", "qml/assets/dae-icon-48.png"),
    ("../../Assets/AppList.targetsize-64.png", "qml/assets/dae-icon-64.png"),
    ("../../packaging/icons/128x128.png", "qml/assets/dae-icon.png"),
    ("../../packaging/icons/128x128@2x.png", "qml/assets/dae-icon@2x.png"),
    ("../../packaging/icons/dark/16.png", "qml/assets/dae-icon-dark-16.png"),
    ("../../packaging/icons/dark/24.png", "qml/assets/dae-icon-dark-24.png"),
    ("../../packaging/icons/dark/32.png", "qml/assets/dae-icon-dark-32.png"),
    ("../../packaging/icons/dark/48.png", "qml/assets/dae-icon-dark-48.png"),
    ("../../packaging/icons/dark/64.png", "qml/assets/dae-icon-dark-64.png"),
    ("../../packaging/icons/dark/128.png", "qml/assets/dae-icon-dark.png"),
    ("../../packaging/icons/dark/256.png", "qml/assets/dae-icon-dark@2x.png"),
    ("../../qml/DisplayMenu.qml", "qml/DisplayMenu.qml"),
    ("../../qml/FilterMenu.qml", "qml/FilterMenu.qml"),
    ("../../qml/ContentResults.qml", "qml/ContentResults.qml"),
    ("../../qml/SearchFilterBar.qml", "qml/SearchFilterBar.qml"),
    ("../../qml/Inspector.qml", "qml/Inspector.qml"),
    ("../../qml/InspectorMetaRow.qml", "qml/InspectorMetaRow.qml"),
    ("../../qml/InspectorTagFlow.qml", "qml/InspectorTagFlow.qml"),
    ("../../qml/InspectorImageWell.qml", "qml/InspectorImageWell.qml"),
    ("../../qml/InspectorOfficeWell.qml", "qml/InspectorOfficeWell.qml"),
    ("../../qml/InspectorStructuredWell.qml", "qml/InspectorStructuredWell.qml"),
    ("../../qml/InspectorTextWell.qml", "qml/InspectorTextWell.qml"),
    ("../../qml/InspectorContainerWell.qml", "qml/InspectorContainerWell.qml"),
    ("../../qml/InspectorDetailsSection.qml", "qml/InspectorDetailsSection.qml"),
    ("../../qml/InspectorNativeStage.qml", "qml/InspectorNativeStage.qml"),
    ("../../qml/DocumentPreview.qml", "qml/DocumentPreview.qml"),
    ("../../qml/MediaPreview.qml", "qml/MediaPreview.qml"),
    ("../../qml/Sidebar.qml", "qml/Sidebar.qml"),
    ("../../qml/Glyph.qml", "qml/Glyph.qml"),
    ("../../qml/Glass.qml", "qml/Glass.qml"),
    ("../../qml/ScrollField.qml", "qml/ScrollField.qml"),
    // The dashed frame a row wears while a drag cannot land on it (§6.2).
    ("../../qml/DashedFrame.qml", "qml/DashedFrame.qml"),
    ("../../qml/material-marks.json", "qml/material-marks.json"),
    ("../../qml/SidebarTree.qml", "qml/SidebarTree.qml"),
    ("../../qml/OverviewView.qml", "qml/OverviewView.qml"),
    ("../../qml/CommandPalette.qml", "qml/CommandPalette.qml"),
    ("../../qml/Menu.qml", "qml/Menu.qml"),
    ("../../qml/MenuList.qml", "qml/MenuList.qml"),
    ("../../qml/BackdropWindow.qml", "qml/BackdropWindow.qml"),
    ("../../qml/ModalOverlay.qml", "qml/ModalOverlay.qml"),
    ("../../qml/ToolTip.qml", "qml/ToolTip.qml"),
    ("../../qml/NamePrompt.qml", "qml/NamePrompt.qml"),
    ("../../qml/Dialog.qml", "qml/Dialog.qml"),
    ("../../qml/DialogButton.qml", "qml/DialogButton.qml"),
    ("../../qml/DialogHeader.qml", "qml/DialogHeader.qml"),
    ("../../qml/PropertiesDialog.qml", "qml/PropertiesDialog.qml"),
    ("../../qml/BulkRenameDialog.qml", "qml/BulkRenameDialog.qml"),
    ("../../qml/ChecksumDialog.qml", "qml/ChecksumDialog.qml"),
    (
        "../../qml/DuplicateFinderDialog.qml",
        "qml/DuplicateFinderDialog.qml",
    ),
    ("../../qml/ShelfPanel.qml", "qml/ShelfPanel.qml"),
    // `Shimmer.qml` loads this baked shader by relative URL.
    ("../../qml/shaders/shimmer.frag.qsb", "qml/shaders/shimmer.frag.qsb"),
    ("../../qml/MoveToDialog.qml", "qml/MoveToDialog.qml"),
    ("../../qml/FilePicker.qml", "qml/FilePicker.qml"),
    ("../../qml/LocksmithDialog.qml", "qml/LocksmithDialog.qml"),
    ("../../qml/OpenWithDialog.qml", "qml/OpenWithDialog.qml"),
    ("../../qml/SettingsPanel.qml", "qml/SettingsPanel.qml"),
    ("../../qml/SettingsCard.qml", "qml/SettingsCard.qml"),
    ("../../qml/SettingsBlock.qml", "qml/SettingsBlock.qml"),
    ("../../qml/SettingsPageHeader.qml", "qml/SettingsPageHeader.qml"),
    ("../../qml/SettingsSectionHeader.qml", "qml/SettingsSectionHeader.qml"),
    ("../../qml/SettingsRow.qml", "qml/SettingsRow.qml"),
    ("../../qml/SettingsLogsPage.qml", "qml/SettingsLogsPage.qml"),
    ("../../qml/SettingsShortcutsPage.qml", "qml/SettingsShortcutsPage.qml"),
    ("../../qml/SettingsChoiceChip.qml", "qml/SettingsChoiceChip.qml"),
    ("../../qml/SettingsTagSwatch.qml", "qml/SettingsTagSwatch.qml"),
    ("../../qml/SettingsGeneralPage.qml", "qml/SettingsGeneralPage.qml"),
    ("../../qml/SettingsAppearancePage.qml", "qml/SettingsAppearancePage.qml"),
    ("../../qml/SettingsActionsPage.qml", "qml/SettingsActionsPage.qml"),
    ("../../qml/SettingsTerminalPage.qml", "qml/SettingsTerminalPage.qml"),
    ("../../qml/SettingsTagsPage.qml", "qml/SettingsTagsPage.qml"),
    ("../../qml/ConnectDialog.qml", "qml/ConnectDialog.qml"),
    (
        "../../qml/CloudAccountDialog.qml",
        "qml/CloudAccountDialog.qml",
    ),
    ("../../qml/Toast.qml", "qml/Toast.qml"),
    ("../../qml/UpdateDialog.qml", "qml/UpdateDialog.qml"),
    ("../../qml/TrashView.qml", "qml/TrashView.qml"),
    ("../../qml/ConfirmDialog.qml", "qml/ConfirmDialog.qml"),
    (
        "../../qml/ArchivePasswordDialog.qml",
        "qml/ArchivePasswordDialog.qml",
    ),
    ("../../qml/TearOffWindow.qml", "qml/TearOffWindow.qml"),
    ("../../qml/SpaceAnalyzerDialog.qml", "qml/SpaceAnalyzerDialog.qml"),
    ("../../qml/WorkspaceManagerDialog.qml", "qml/WorkspaceManagerDialog.qml"),
    ("../../qml/DiffViewerDialog.qml", "qml/DiffViewerDialog.qml"),
    ("../../qml/TouchDialog.qml", "qml/TouchDialog.qml"),
    ("../../qml/CreateLinkDialog.qml", "qml/CreateLinkDialog.qml"),
    ("../../qml/ImageToolsDialog.qml", "qml/ImageToolsDialog.qml"),
    ("../../qml/SplitCombineDialog.qml", "qml/SplitCombineDialog.qml"),
    ("../../qml/CompressDialog.qml", "qml/CompressDialog.qml"),
    ("../../qml/DialogFocus.js", "qml/DialogFocus.js"),
    ("../../qml/Localize.js", "qml/Localize.js"),
    ("../../qml/Shell.js", "qml/Shell.js"),
    ("../../qml/Shortcut.js", "qml/Shortcut.js"),
];

/// Adds the LLVM IR PGO flags `scripts/opt/pgo.mjs` asks for to every C++
/// translation unit this package compiles (the QML cache anchor and the AOT
/// units). The cxx-qt generated C++ and vendored tree-sitter grammars live in
/// `crates/dae-qt` and receive the same treatment there.
///
/// `rustc`'s `-Cprofile-generate` / `-Cprofile-use` emit and consume LLVM IR
/// profiles (`Instrumentation level: IR`), so clang must use IR-level
/// `-fprofile-generate` / `-fprofile-use` rather than frontend AST
/// `-fprofile-instr-generate` / `-fprofile-instr-use` (which trigger hash
/// mismatch warnings and discard C++ counts against a merged IR `.profdata`).
///
/// Only clang can contribute to the `.profdata` rustc consumes: MSVC and GCC
/// have their own profilers whose output `llvm-profdata` cannot merge. The
/// compiler's LLVM major also has to match rustc's, because the profraw format
/// is versioned. Anything else is warned about and skipped — the Rust half
/// still gets its profile.
fn apply_cxx_profile(cc: &mut cc::Build) {
    for name in ["DAE_PERF_CXX_PROFILE_GENERATE", "DAE_PERF_CXX_PROFILE_USE"] {
        println!("cargo:rerun-if-env-changed={name}");
    }

    let generate =
        std::env::var_os("DAE_PERF_CXX_PROFILE_GENERATE").filter(|value| !value.is_empty());
    let use_profile =
        std::env::var_os("DAE_PERF_CXX_PROFILE_USE").filter(|value| !value.is_empty());
    if generate.is_none() && use_profile.is_none() {
        return;
    }

    let compiler = cc.get_compiler();
    if !(compiler.is_like_clang() || compiler.is_like_clang_cl()) {
        println!(
            "cargo:warning=C++ bridge is not profiled: {:?} is not clang or clang-cl, and MSVC/GCC profiles cannot be merged with rustc's",
            compiler.path()
        );
        return;
    }

    let rustc_major = rustc_llvm_major();
    let compiler_major = compiler_llvm_major(&compiler);
    if let (Some(rustc), Some(clang)) = (rustc_major, compiler_major) {
        if rustc != clang {
            println!(
                "cargo:warning=C++ bridge is not profiled: clang is LLVM {clang}, rustc is LLVM {rustc}; profraw formats are versioned"
            );
            return;
        }
    }

    if let Some(directory) = generate {
        // `-fprofile-generate=<directory>` enables LLVM IR PGO matching rustc's
        // `-Cprofile-generate=<directory>`; clang writes `default_%m_%p.profraw`
        // into the same directory as rustc's profraw files.
        cc.flag(format!(
            "-fprofile-generate={}",
            std::path::PathBuf::from(directory)
                .to_string_lossy()
                .replace('\\', "/")
        ));
    }
    if let Some(profile) = use_profile {
        cc.flag(format!(
            "-fprofile-use={}",
            std::path::PathBuf::from(profile)
                .to_string_lossy()
                .replace('\\', "/")
        ));
        // The profile is shared with the Rust half; functions this build never
        // trained (or trained on another platform) are expected, not a defect.
        cc.flag_if_supported("-Wno-profile-instr-unprofiled");
        cc.flag_if_supported("-Wno-profile-instr-out-of-date");
    }
}

/// Opt-in target CPU for the C++ QML resources and AOT units, matching
/// `RUSTFLAGS="-C target-cpu=<cpu>"` for Rust. See `crates/dae-qt/build.rs`.
fn apply_cxx_target_cpu(cc: &mut cc::Build) {
    println!("cargo:rerun-if-env-changed=DAE_TARGET_CPU");
    let Some(cpu) = std::env::var_os("DAE_TARGET_CPU").filter(|value| !value.is_empty()) else {
        return;
    };
    let cpu = cpu.to_string_lossy();
    let compiler = cc.get_compiler();
    if compiler.is_like_msvc() && !compiler.is_like_clang_cl() {
        println!(
            "cargo:warning=DAE_TARGET_CPU={cpu} is ignored: MSVC has no -march flag"
        );
        return;
    }
    let march = format!("-march={cpu}");
    if !cc.is_flag_supported(&march).unwrap_or(false) {
        println!("cargo:warning=C++ compiler does not accept {march}; DAE_TARGET_CPU ignored");
        return;
    }
    cc.flag(&march);
    let mtune = format!("-mtune={cpu}");
    if cc.is_flag_supported(&mtune).unwrap_or(false) {
        cc.flag(&mtune);
    }
}

fn compiler_llvm_major(compiler: &cc::Tool) -> Option<u32> {
    let output = std::process::Command::new(compiler.path())
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let rest = text.split("clang version ").nth(1)?;
    rest.split('.').next()?.parse().ok()
}

fn rustc_llvm_major() -> Option<u32> {
    let rustc = std::env::var_os("RUSTC")?;
    let output = std::process::Command::new(rustc).arg("-vV").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .find(|line| line.starts_with("LLVM version:"))?;
    line.split_whitespace()
        .nth(2)?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Resolves a Qt host tool the same way for both QML compile steps: an
/// explicit override first, then the directories `qmake` reports (`QMAKE`,
/// the same override `crates/dae-qt/build.rs` honours), then `PATH`. Resolving
/// through the same Qt matters: generated C++ is compiled against the headers
/// cxx-qt links, and a tool/headers version mismatch fails with errors that
/// name neither.
///
/// `QT_INSTALL_BINS` alone is not enough. Qt 6 keeps the code generators in
/// `libexec` on Unix — `qmlcachegen`, `qmltyperegistrar`, `qmllint` — and only
/// the Windows packages put them next to `qmake`. A lookup that asked `bin`
/// and then `PATH` therefore found nothing on Linux (`libexec` is never on
/// `PATH`), which surfaced as `DAE_QML_AOT=1` failing the release build with
/// "qmlcachegen was not found" on a machine where qmake had just been used to
/// compile the C++ bridge.
fn find_qmake() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("QMAKE") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    if let Some(found) = which(&exe_name("qmake6")).or_else(|| which(&exe_name("qmake"))) {
        return Some(found);
    }
    for key in ["QT_ROOT_DIR", "QTDIR"] {
        let Some(root) = std::env::var_os(key) else {
            continue;
        };
        for sub in ["bin", "libexec"] {
            for name in ["qmake6", "qmake"] {
                let candidate = Path::new(&root).join(sub).join(exe_name(name));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_qt_tool(override_var: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(override_var) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }

    if let Some(qmake) = find_qmake() {
        // `QT_INSTALL_*` is the Qt being built against, `QT_HOST_*` the one
        // providing the tools; for a native build they are the same prefix,
        // and asking both costs one `qmake -query` each.
        for key in [
            "QT_INSTALL_BINS",
            "QT_HOST_BINS",
            "QT_INSTALL_LIBEXECS",
            "QT_HOST_LIBEXECS",
        ] {
            let output = match Command::new(&qmake).args(["-query", key]).output() {
                Ok(output) if output.status.success() => output,
                _ => continue,
            };
            let dir = String::from_utf8_lossy(&output.stdout);
            let dir = dir.trim();
            if dir.is_empty() {
                continue;
            }
            let candidate = Path::new(dir).join(exe_name(name));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // Last structured chance before `PATH`: the Qt root the CI action and the
    // packaging steps export, probed with both layouts. This is what covers a
    // build script that runs with `QMAKE` unset and `qmake6` off `PATH`.
    for key in ["QT_ROOT_DIR", "QTDIR"] {
        let Some(root) = std::env::var_os(key) else {
            continue;
        };
        for sub in ["bin", "libexec"] {
            let candidate = Path::new(&root).join(sub).join(exe_name(name));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    which(&exe_name(name))
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn query_qmake(key: &str) -> Option<PathBuf> {
    let qmake = find_qmake()?;
    let output = Command::new(qmake).args(["-query", key]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// Synthesizes `<out_dir>/modules/dae/{qmldir,plugin.qmltypes}` from the
/// `#[qobject]` Rust declarations so `qmlcachegen`, `qmltc`, and `qmllint`
/// resolve `import dae` cleanly.
fn prepare_dae_module(out_dir: &Path) -> Result<PathBuf, String> {
    let dir = out_dir.join("modules").join("dae");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;

    const BASE_QMLTYPES: &str = "import QtQuick.tooling 1.2\n\nModule {\n}\n";
    let prepared = with_port_placeholders(BASE_QMLTYPES, &ported_qml_elements());
    std::fs::write(dir.join("plugin.qmltypes"), prepared)
        .map_err(|error| format!("could not write synthesized plugin.qmltypes: {error}"))?;

    let qmldir = "module dae\ntypeinfo plugin.qmltypes\ndepends QtQuick auto\n";
    std::fs::write(dir.join("qmldir"), qmldir)
        .map_err(|error| format!("could not write synthesized qmldir: {error}"))?;
    Ok(out_dir.join("modules"))
}

/// A `#[qslot]` or `#[qsignal]` exposed by a Qt Bridge type.
struct BridgedMethod {
    name: String,
    return_type: Option<String>,
    params: Vec<(String, String)>,
}

/// One type that Qt Bridge registers at runtime, as its `QmlElement` impl and
/// its `#[qobject]` impl declare it.
struct PortedElement {
    uri: String,
    name: String,
    meta_name: String,
    major: u8,
    minor: u8,
    singleton: bool,
    prototype: String,
    /// Properties, as (QML name, QML type, optional NOTIFY signal name).
    properties: Vec<(String, String, Option<String>)>,
    /// Slots and signals, with parameter types and optional non-void return type.
    slots: Vec<BridgedMethod>,
    signals: Vec<BridgedMethod>,
}

/// The ported types that are missing from cxx-qt's `plugin.qmltypes`.
///
/// Qt Bridge registers at runtime and emits no type information, so every
/// module that moves off CXX-Qt disappears from the metadata that
/// `qmlcachegen`, `qmltc` and `qmllint` resolve `import dae` through — while the
/// QML surface stays identical. The declarations are read back from the Rust
/// sources: the URI, name, version and singleton flag from the `impl
/// QmlElement` block, the invokables from the `#[qslot]`/`#[qsignal]` markers.
/// Porting a module therefore needs no second list here, and a placeholder
/// cannot disagree with what the type actually registers.
fn ported_qml_elements() -> Vec<PortedElement> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let sources = manifest.join("../../crates/dae-qt/src");
    let Ok(entries) = std::fs::read_dir(&sources) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .collect();
    files.sort();

    let mut elements = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        const HEADER: &str = "impl QmlElement for ";
        if !text.contains(HEADER) {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let qobject_blocks = split_qobject_blocks(&text);

        let mut rest = text.as_str();
        while let Some(index) = rest.find(HEADER) {
            rest = &rest[index + HEADER.len()..];
            let Some(open) = rest.find('{') else { break };
            let name = rest[..open].trim().to_owned();
            let body = &rest[open + 1..];
            // The impl's own closing brace is the first `}` in column 0.
            let Some(close) = body.find("\n}") else { break };
            let body = &body[..close];
            rest = &rest[open + 1 + close..];

            let (Some(uri), Some(major), Some(minor), Some(singleton)) = (
                rust_string_const(body, "URI"),
                rust_number_const(body, "MAJOR_VERSION"),
                rust_number_const(body, "MINOR_VERSION"),
                rust_bool_const(body, "IS_SINGLETON"),
            ) else {
                continue;
            };

            let scope = qobject_blocks
                .iter()
                .find(|block| {
                    block.contains(&format!("impl {name} "))
                        || block.contains(&format!("impl {name}\n"))
                        || block.contains(&format!("impl {name}\r"))
                        || block.contains(&format!("struct {name} "))
                        || block.contains(&format!("struct {name}\n"))
                        || block.contains(&format!("struct {name}\r"))
                })
                .map(String::as_str)
                .unwrap_or(text.as_str());
            let qobject_attr = scope
                .lines()
                .find(|line| line.trim_start().starts_with("#[qobject"))
                .unwrap_or("");
            // `ConvertToCamelCase` renames the members, not the properties.
            let camel_case = qobject_attr.contains("ConvertToCamelCase");
            let prototype = if qobject_attr.contains("Base = QAbstractItemModel") {
                "QAbstractItemModel".to_owned()
            } else {
                "QObject".to_owned()
            };
            let meta_name = qobject_meta_name(&path, scope, &name);

            elements.push(PortedElement {
                uri,
                name: name.clone(),
                meta_name,
                major,
                minor,
                singleton,
                prototype,
                properties: bridged_properties(scope, &text, &name, camel_case),
                slots: bridged_members(scope, "#[qslot]", camel_case),
                signals: bridged_members(scope, "#[qsignal]", camel_case),
            });
        }
    }
    elements
}

fn qobject_meta_name(path: &Path, scope: &str, name: &str) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let submod = scope
        .trim_start()
        .starts_with("#[qobject")
        .then(|| scope.find('{').map(|open| &scope[..open]))
        .flatten()
        .and_then(|header| {
            header.lines().find_map(|line| {
                let trimmed = line.trim_start();
                let rest = trimmed
                    .strip_prefix("mod ")
                    .or_else(|| trimmed.strip_prefix("pub mod "))?;
                let ident = rest.split_whitespace().next()?;
                (!ident.is_empty()
                    && ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                    .then_some(ident)
            })
        });
    match submod {
        Some(submod) => format!("dae_qt::{stem}::{submod}::{name}"),
        None => format!("dae_qt::{stem}::{name}"),
    }
}

fn split_qobject_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find("#[qobject") {
        rest = &rest[index..];
        let Some(open) = rest.find('{') else { break };
        let mut depth = 0usize;
        let mut end = None;
        for (offset, byte) in rest[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(open + offset + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        blocks.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    blocks
}

/// The `#[qslot]`/`#[qsignal]` functions of a file, with parameter and return
/// types mapped to QML metadata names.
///
/// One file carries one ported type, so the markers do not need to be tied back
/// to an impl block. The QML name follows the same rule the macro applies: with
/// `ConvertToCamelCase` the identifier is camelCased, otherwise it is exported
/// verbatim.
fn bridged_members(text: &str, marker: &str, camel_case: bool) -> Vec<BridgedMethod> {
    let mut members = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(marker) {
        rest = &rest[index + marker.len()..];
        let Some(fn_index) = rest.find("fn ") else { break };
        rest = &rest[fn_index + 3..];
        let Some(open) = rest.find('(') else { break };
        let name = rest[..open].trim();
        let name = if camel_case {
            snake_to_camel(name)
        } else {
            name.to_owned()
        };
        let params_src = &rest[open + 1..];
        // Match the closing parenthesis: a parameter type can nest parentheses
        // (`Option<...>` no, but a closure or tuple in a default could).
        let mut depth = 1usize;
        let mut end = None;
        for (offset, byte) in params_src.bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        let mut params = Vec::new();
        for raw_param in split_top_level_commas(&params_src[..end]) {
            let trimmed = raw_param.trim();
            if matches!(trimmed, "" | "&self" | "&mut self" | "self" | "mut self") {
                continue;
            }
            let arg_index = params.len();
            if let Some((raw_name, raw_ty)) = trimmed.split_once(':') {
                let cleaned = raw_name.trim().strip_prefix("mut ").unwrap_or(raw_name.trim()).trim();
                let param_name = if cleaned.is_empty() || cleaned == "_" {
                    format!("arg{arg_index}")
                } else {
                    cleaned.to_owned()
                };
                params.push((param_name, qml_type(raw_ty)));
            } else {
                params.push((format!("arg{arg_index}"), "var".to_owned()));
            }
        }

        let after_params = params_src[end + 1..].trim_start();
        let return_type = after_params.strip_prefix("->").and_then(|tail| {
            let body_end = tail.find(['{', ';']).unwrap_or(tail.len());
            let rust_ret = tail[..body_end].trim();
            if rust_ret.is_empty() || rust_ret == "()" {
                None
            } else {
                Some(qml_type(rust_ret))
            }
        });

        rest = &params_src[end..];
        members.push(BridgedMethod {
            name,
            return_type,
            params,
        });
    }
    members
}

fn split_top_level_commas(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle_depth = 0usize;
    let mut paren_depth = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b',' if angle_depth == 0 && paren_depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The macro's own rule (`qtbridge-gen`'s `case_conv`): the first token keeps a
/// lowercase head, every later token capitalises its head.
fn snake_to_camel(name: &str) -> String {
    let mut camel = String::with_capacity(name.len());
    for token in name.split('_') {
        let mut chars = token.chars();
        let Some(first) = chars.next() else { continue };
        let first = if camel.is_empty() {
            first.to_ascii_lowercase()
        } else {
            first.to_ascii_uppercase()
        };
        camel.push(first);
        camel.push_str(chars.as_str());
    }
    camel
}

/// The `qproperty!` declarations of a file, as (QML name, QML type).
///
/// The QML name is the string literal; the type comes from the struct field the
/// declaration names with `Member = …`, because the macro does not repeat it.
/// A field whose Rust type has no QML spelling yet is declared `var`: the value
/// still resolves at run time, only static type checks are skipped.
fn bridged_properties(
    scope: &str,
    full_text: &str,
    struct_name: &str,
    camel_case: bool,
) -> Vec<(String, String, Option<String>)> {
    let field_types = struct_field_types(full_text, struct_name);
    let mut properties = Vec::new();
    let mut rest = scope;
    while let Some(index) = rest.find("qproperty!(") {
        rest = &rest[index + "qproperty!(".len()..];
        let Some(opening_quote) = rest.find('"') else {
            break;
        };
        let after = &rest[opening_quote + 1..];
        let Some(closing_quote) = after.find('"') else {
            break;
        };
        let name = after[..closing_quote].to_owned();
        let arguments = &after[closing_quote + 1..];
        let arguments = &arguments[..arguments.find(')').unwrap_or(arguments.len())];
        let field = arguments.find("Member = ").and_then(|at| {
            let field = &arguments[at + "Member = ".len()..];
            field
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .next()
        });
        let read_fn = arguments.find("Read = ").and_then(|at| {
            let func = &arguments[at + "Read = ".len()..];
            func.split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .next()
        });
        let notify = arguments.find("Notify = ").and_then(|at| {
            let sig = &arguments[at + "Notify = ".len()..];
            let sig = sig
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .next()?;
            Some(if camel_case {
                snake_to_camel(sig)
            } else {
                sig.to_owned()
            })
        });
        let qml_type = field
            .and_then(|field| field_types.get(field))
            .map(|ty| qml_type(ty))
            .or_else(|| read_fn.and_then(|func| getter_return_type(scope, func)).map(|ty| qml_type(&ty)))
            .unwrap_or_else(|| "var".to_owned());
        properties.push((name, qml_type, notify));
        rest = &after[closing_quote..];
    }
    properties
}

fn getter_return_type(scope: &str, func: &str) -> Option<String> {
    let needle = format!("fn {func}(");
    let at = scope.find(&needle)?;
    let sig = &scope[at + needle.len()..];
    let arrow = sig.find("->")?;
    let brace = sig[arrow..].find('{')?;
    Some(sig[arrow + 2..arrow + brace].trim().to_owned())
}

/// The fields of `struct <name> { … }`, as Rust type text.
fn struct_field_types(text: &str, struct_name: &str) -> HashMap<String, String> {
    let header = format!("struct {struct_name} {{");
    let mut types = HashMap::new();
    let Some(start) = text.find(&header) else {
        return types;
    };
    let body = &text[start + header.len()..];
    let mut depth = 1usize;
    let mut end = None;
    for (offset, byte) in body.bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return types;
    };
    for line in body[..end].lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") || line.starts_with("#[") {
            continue;
        }
        let Some((name, ty)) = line.split_once(':') else {
            continue;
        };
        let name = name.split_whitespace().last().unwrap_or("");
        let ty = ty.trim().trim_end_matches(',').trim();
        if !name.is_empty() && !ty.is_empty() {
            types.insert(name.to_owned(), ty.to_owned());
        }
    }
    types
}

/// The QML spelling of a Rust type the bridge can carry. Anything else stays
/// `var`.
fn qml_type(rust: &str) -> String {
    let normalized: String = rust.chars().filter(|ch| !ch.is_whitespace()).collect();
    match normalized.as_str() {
        "String" => "QString",
        "bool" => "bool",
        "i32" => "int",
        "i64" => "qlonglong",
        "u32" => "uint",
        "u64" => "qulonglong",
        "f32" => "float",
        "f64" => "double",
        "Vec<String>" => "QStringList",
        _ => "var",
    }
    .to_owned()
}

fn rust_const_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("const {key}:");
    let line = body.lines().find(|line| line.trim_start().starts_with(&prefix))?;
    Some(line.split_once('=')?.1.trim().trim_end_matches(';').trim())
}

fn rust_string_const(body: &str, key: &str) -> Option<String> {
    let value = rust_const_value(body, key)?;
    let quoted = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(quoted.to_owned())
}

fn rust_number_const(body: &str, key: &str) -> Option<u8> {
    rust_const_value(body, key)?.parse().ok()
}

fn rust_bool_const(body: &str, key: &str) -> Option<bool> {
    match rust_const_value(body, key)? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Appends the metadata entries for `elements` to a `plugin.qmltypes` document.
///
/// Qt Bridge builds the metaobject at run time and writes no `.qmltypes` of its
/// own, so `qmlcachegen`, `qmltc` and `qmllint` see every `#[qproperty]`,
/// `#[qslot]` and `#[qsignal]` through these synthesized descriptors. Parameter
/// and return types are mapped from the Rust signatures via [`qml_type`], while
/// unmapped Rust types stay `var` and `void` slots omit `type`.
///
/// A singleton is not instantiable, so it mirrors what cxx-qt wrote for the ones
/// it still owns.
fn with_port_placeholders(text: &str, elements: &[PortedElement]) -> String {
    if elements.is_empty() {
        return text.to_owned();
    }
    let mut blocks = String::new();
    for element in elements {
        let PortedElement {
            uri,
            name,
            meta_name,
            major,
            minor,
            singleton,
            prototype,
            properties,
            slots,
            signals,
        } = element;
        let creatable = !singleton;
        blocks.push_str(&format!(
            "    Component {{\n\
             \x20       name: \"{meta_name}\"\n\
             \x20       accessSemantics: \"reference\"\n\
             \x20       prototype: \"{prototype}\"\n\
             \x20       exports: [\"{uri}/{name} {major}.{minor}\"]\n\
             \x20       isCreatable: {creatable}\n\
             \x20       isSingleton: {singleton}\n"
        ));
        for (index, (name, qml_type, notify)) in properties.iter().enumerate() {
            let mut chars = name.chars();
            let setter = match chars.next() {
                Some(first) => format!("set{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "set".to_owned(),
            };
            if let Some(notify) = notify {
                blocks.push_str(&format!(
                    "        Property {{ name: \"{name}\"; type: \"{qml_type}\"; read: \"{name}\"; write: \"{setter}\"; notify: \"{notify}\"; index: {index} }}\n"
                ));
            } else {
                blocks.push_str(&format!(
                    "        Property {{ name: \"{name}\"; type: \"{qml_type}\"; read: \"{name}\"; index: {index}; isReadonly: true }}\n"
                ));
            }
        }
        for BridgedMethod {
            name,
            return_type,
            params,
        } in slots
        {
            blocks.push_str("        Method {\n");
            blocks.push_str(&format!("            name: \"{name}\"\n"));
            if let Some(ret) = return_type {
                blocks.push_str(&format!("            type: \"{ret}\"\n"));
            }
            push_parameters(&mut blocks, params);
            blocks.push_str("        }\n");
        }
        for BridgedMethod { name, params, .. } in signals {
            if params.is_empty() {
                blocks.push_str(&format!("        Signal {{ name: \"{name}\" }}\n"));
            } else {
                blocks.push_str("        Signal {\n");
                blocks.push_str(&format!("            name: \"{name}\"\n"));
                push_parameters(&mut blocks, params);
                blocks.push_str("        }\n");
            }
        }
        blocks.push_str("    }\n");
    }
    // The document is one `Module { … }`; the placeholders belong inside it.
    match text.rfind('}') {
        Some(index) => format!("{}{}{}", &text[..index], blocks, &text[index..]),
        None => text.to_owned(),
    }
}

// qtbridge's `DynamicMetaObjectBuilder` registers signals and slots without
// `setParameterNames`, so `QMetaMethod::parameterNames()` are empty at runtime.
// Omitting `name` (just like Qt's `builtins.qmltypes`) keeps `qmlcachegen`
// AOT lookup signatures aligned with runtime `validateLookupSignatures`.
fn push_parameters(block: &mut String, params: &[(String, String)]) {
    for (_, param_type) in params {
        block.push_str(&format!(
            "            Parameter {{ type: \"{param_type}\" }}\n"
        ));
    }
}

fn run_tool(command: &mut Command) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|error| format!("could not run {:?}: {error}", command.get_program()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    Err(if stderr.is_empty() {
        format!("exit status {}", output.status)
    } else {
        stderr.to_owned()
    })
}

/// The GLSL sources under `qml/shaders/`, baked to `.qsb` for `ShaderEffect`.
///
/// Qt 6 refuses inline GLSL, so every shader in the tree needs a `.qsb` from Qt
/// Shader Tools' `qsb`. When the addon is installed the source is baked here,
/// which is what keeps the shader and its `.qsb` from drifting apart. A machine
/// without the addon falls back to the `.qsb` committed next to the source, so
/// a build never needs the addon — only the fallback copy can go stale, and
/// only for the machines that cannot rebake it.
const SHADERS: &[&str] = &[
    "../../qml/shaders/shimmer.frag",
    "../../qml/shaders/glass.frag",
    "../../qml/shaders/scrollfield.frag",
    "../../qml/shaders/video_sharp.frag",
];

fn bake_shaders(out_dir: &Path, manifest: &Path) -> Vec<(String, String)> {
    println!("cargo:rerun-if-env-changed=DAE_QSB");
    let qsb = find_qt_tool("DAE_QSB", "qsb");
    let dir = out_dir.join("shaders");
    std::fs::create_dir_all(&dir).expect("create the shader output directory");

    let mut entries = Vec::with_capacity(SHADERS.len());
    for source in SHADERS {
        println!("cargo:rerun-if-changed={source}");
        let input = manifest.join(source);
        let name = input
            .file_name()
            .expect("shader file name")
            .to_string_lossy()
            .into_owned();
        let output = dir.join(format!("{name}.qsb"));
        let alias = format!("qml/shaders/{name}.qsb");

        match &qsb {
            Some(tool) => {
                let mut command = Command::new(tool);
                command.arg("--qt6").arg(&input).arg("-o").arg(&output);
                if let Err(error) = run_tool(&mut command) {
                    panic!("qsb failed on {source}: {error}");
                }
            }
            None => {
                let committed = input.with_extension("frag.qsb");
                assert!(
                    committed.is_file(),
                    "qsb was not found (install Qt Shader Tools or set DAE_QSB) and {} is not committed",
                    committed.display()
                );
                std::fs::copy(&committed, &output).expect("copy the committed shader");
                println!(
                    "cargo:warning=qsb was not found; using the committed {}",
                    committed.display()
                );
            }
        }

        entries.push((output.to_string_lossy().replace('\\', "/"), alias));
    }
    entries
}

fn normalize_qrc_path(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    // Strip Windows UNC prefix `//?/` if canonicalize produced one.
    normalized
        .strip_prefix("//?/")
        .unwrap_or(&normalized)
        .to_owned()
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    std::fs::write(path, bytes)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// Generates a `module dae.qml` `qmldir` listing every `.qml` component in
/// `QML_FILES`. The checked-in `qml/qmldir` stays minimal (`singleton Theme
/// 1.0 Theme.qml`) so `qmllint -i qml/qmldir` and `windeployqt --qmldir qml`
/// keep working unchanged; the generated file is mounted at
/// `qrc:/qt/qml/dae/qml/qmldir` and staged for `qmlcachegen` so sibling types
/// and `Theme` compile into C++ AOT units with zero `.qml` import changes.
fn qml_module_qmldir_contents() -> String {
    let mut lines = String::from("module dae.qml\nsingleton Theme 1.0 Theme.qml\n");
    for (_source, alias) in QML_FILES {
        if !alias.ends_with(".qml") {
            continue;
        }
        let filename = alias.strip_prefix("qml/").unwrap_or(alias);
        if filename == "Theme.qml" {
            continue;
        }
        if let Some(type_name) = filename.strip_suffix(".qml") {
            lines.push_str(&format!("{type_name} 1.0 {filename}\n"));
        }
    }
    lines
}

fn compile_resources(out_dir: &Path, manifest: &Path) -> PathBuf {
    let rcc = find_qt_tool("DAE_RCC", "rcc")
        .expect("rcc was not found (set QMAKE or DAE_RCC)");

    let generated_qmldir_dir = out_dir.join("dae_qml_qmldir");
    std::fs::create_dir_all(&generated_qmldir_dir)
        .expect("create dae_qml_qmldir output directory");
    let generated_qmldir = generated_qmldir_dir.join("qmldir");
    write_if_changed(&generated_qmldir, qml_module_qmldir_contents().as_bytes())
        .expect("write generated module dae.qml qmldir");
    let generated_qmldir_qrc = std::fs::canonicalize(&generated_qmldir)
        .map(|path| normalize_qrc_path(&path))
        .unwrap_or_else(|_| normalize_qrc_path(&generated_qmldir));

    const TRANSLATIONS: &[(&str, &str)] = &[
        ("../../qml/i18n/dae_en.ts", "dae_en.ts"),
        ("../../qml/i18n/dae_zh_CN.ts", "dae_zh_CN.ts"),
        ("../../qml/i18n/dae_zh_TW.ts", "dae_zh_TW.ts"),
        ("../../qml/i18n/dae_ja.ts", "dae_ja.ts"),
        ("../../qml/i18n/dae_ko.ts", "dae_ko.ts"),
        ("../../qml/i18n/dae_fr.ts", "dae_fr.ts"),
        ("../../qml/i18n/dae_de.ts", "dae_de.ts"),
        ("../../qml/i18n/dae_es.ts", "dae_es.ts"),
        ("../../qml/i18n/dae_ru.ts", "dae_ru.ts"),
    ];
    const FONTS: &[(&str, &str)] = &[
        ("../../Assets/fonts/GoogleSansFlex.ttf", "GoogleSansFlex.ttf"),
        ("../../Assets/fonts/GoogleSansCodeVF.ttf", "GoogleSansCodeVF.ttf"),
        (
            "../../Assets/fonts/SymbolsNerdFontMono-Regular.ttf",
            "SymbolsNerdFontMono-Regular.ttf",
        ),
        (
            "../../Assets/fonts/LICENSE-GoogleSansFlex.txt",
            "LICENSE-GoogleSansFlex.txt",
        ),
        (
            "../../Assets/fonts/LICENSE-GoogleSansCode.txt",
            "LICENSE-GoogleSansCode.txt",
        ),
        (
            "../../Assets/fonts/LICENSE-NerdFontsSymbols.txt",
            "LICENSE-NerdFontsSymbols.txt",
        ),
    ];

    let mut qrc = String::from("<RCC>\n");

    fn push_group(
        qrc: &mut String,
        manifest: &Path,
        prefix: &str,
        entries: &[(&str, &str)],
        qmldir_override: Option<&str>,
    ) {
        qrc.push_str(&format!("  <qresource prefix=\"{prefix}\">\n"));
        for (source, alias) in entries {
            println!("cargo:rerun-if-changed={source}");
            if *alias == "qml/qmldir"
                && let Some(override_path) = qmldir_override
            {
                qrc.push_str(&format!(
                    "    <file alias=\"{alias}\">{override_path}</file>\n"
                ));
                continue;
            }
            let full = std::fs::canonicalize(manifest.join(source))
                .unwrap_or_else(|error| panic!("missing resource {source}: {error}"));
            let clean = normalize_qrc_path(&full);
            qrc.push_str(&format!("    <file alias=\"{alias}\">{clean}</file>\n"));
        }
        qrc.push_str("  </qresource>\n");
    }

    // Keep all `.qml`/`.js` entries pointing at the workspace files so
    // `scripts/qml-preview.py` (`qmlpreview --resource dae_resources.qrc`)
    // preserves live in-place hot reloading; only `qml/qmldir` swaps in the
    // generated `module dae.qml` manifest.
    push_group(
        &mut qrc,
        manifest,
        QML_PREFIX,
        QML_FILES,
        Some(&generated_qmldir_qrc),
    );
    // The baked shaders are mounted beside the QML that resolves them, so
    // `Qt.resolvedUrl("shaders/shimmer.frag.qsb")` inside `qml/` finds them.
    let shaders = bake_shaders(out_dir, manifest);
    if !shaders.is_empty() {
        qrc.push_str(&format!("  <qresource prefix=\"{QML_PREFIX}\">\n"));
        for (path, alias) in &shaders {
            qrc.push_str(&format!("    <file alias=\"{alias}\">{path}</file>\n"));
        }
        qrc.push_str("  </qresource>\n");
    }
    push_group(&mut qrc, manifest, "/i18n", TRANSLATIONS, None);
    push_group(&mut qrc, manifest, "/fonts", FONTS, None);
    qrc.push_str("</RCC>\n");

    let qrc_path = out_dir.join("dae_resources.qrc");
    std::fs::write(&qrc_path, qrc).expect("write dae_resources.qrc");

    let cpp_out = out_dir.join("qrc_dae_resources.cpp");
    let mut command = Command::new(&rcc);
    command
        .arg("--name")
        .arg("dae_resources")
        .arg("-o")
        .arg(&cpp_out)
        .arg(&qrc_path);
    run_tool(&mut command).expect("rcc failed on dae_resources.qrc");
    cpp_out
}

fn main() {
    for var in ["QMAKE", "DAE_RCC", "QT_ROOT_DIR", "QTDIR"] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    // The shell draws its own chrome and never sets a QWindow icon, so the
    // taskbar button and Alt+Tab fell back to the generic application icon.
    // Embed the light icon as resource 1 and the dark variant as resource 2;
    // `set_window_icon` in `crates/dae-qt/cpp/window.h` swaps between them
    // with the OS colour scheme, and Explorer uses resource 1 for the exe.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../packaging/icons/icon.ico");
        println!("cargo:rerun-if-changed=../../packaging/icons/icon-dark.ico");
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("../../packaging/icons/icon.ico");
        let dark_ico = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/icons/icon-dark.ico")
            .canonicalize()
            .expect("locate packaging/icons/icon-dark.ico");
        let dark_ico_owned = dark_ico.to_string_lossy().into_owned();
        let dark_ico_rc = dark_ico_owned
            .strip_prefix(r"\\?\")
            .unwrap_or(&dark_ico_owned)
            .replace('\\', "/");
        resource.append_rc_content(&format!("2 ICON \"{dark_ico_rc}\"\n"));
        let manifest = WINDOWS_MANIFEST.replace(
            "{version}",
            &format!("{}.0", env!("CARGO_PKG_VERSION")),
        );
        resource.set_manifest(&manifest);
        resource
            .compile()
            .expect("compile packaging/icons/icon{,-dark}.ico and the SegmentHeap manifest into dae.exe");

        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-lib=delayimp");
            for dll in [
                "ghostty-vt.dll",
                "mfreadwrite.dll",
                "mfplat.dll",
                "virtdisk.dll",
                "rstrtmgr.dll",
                "wintrust.dll",
            ] {
                println!("cargo:rustc-link-arg-bin=dae=/DELAYLOAD:{dll}");
            }
        }
    }

    // The C++ type descriptions for the two modules registered by hand at run
    // time (`dae.terminal`, `dae.activation`). They are not documents, so they
    // are not in `QML_FILES`, but both QML compilers read them through `-I qml`;
    // without this a change would not rerun the build script.
    for path in [
        "../../qml/dae/terminal/qmldir",
        "../../qml/dae/terminal/terminal.qmltypes",
        "../../qml/dae/activation/qmldir",
        "../../qml/dae/activation/activation.qmltypes",
        "../../qml/dae/m3/qmldir",
        "../../qml/dae/m3/m3.qmltypes",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-changed=cpp/qml_cache_init.cpp");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let modules = prepare_dae_module(&out_dir).expect("prepare synthesized dae QML module");

    // Runs first because it is the cheapest guard: a Qt upgrade that breaks
    // type compilation fails here instead of after the AOT and C++ build.
    typec::compile(&modules);
    lint::check(&modules);

    let rcc_cpp = compile_resources(&out_dir, &manifest);
    let units = aot::compile(&modules);

    let headers = query_qmake("QT_INSTALL_HEADERS")
        .expect("qmake -query QT_INSTALL_HEADERS failed (set QMAKE or add Qt to PATH)");
    let libs = query_qmake("QT_INSTALL_LIBS")
        .expect("qmake -query QT_INSTALL_LIBS failed");

    let mut cc = cc::Build::new();
    cc.cpp(true);
    if cfg!(target_env = "msvc") {
        // MSVC `cl.exe` and `clang-cl` do not accept `-std:c++23` (warning and
        // falling back to C++14, which breaks Qt 6 headers). Prefer `c++23preview`
        // (MSVC 17.13+ and LLVM 20+ clang-cl) and fall back to `c++latest`.
        if cc.is_flag_supported("/std:c++23preview").unwrap_or(false) {
            cc.std("c++23preview");
        } else {
            cc.std("c++latest");
        }
    } else {
        cc.std("c++23");
    }
    cc.flag_if_supported("/Zc:__cplusplus")
        .flag_if_supported("/permissive-");
    if cfg!(target_env = "msvc") {
        cc.flag("-utf-8");
    }
    for module in ["", "QtCore", "QtGui", "QtQml", "QtQuick"] {
        let dir = if module.is_empty() {
            headers.clone()
        } else {
            headers.join(module)
        };
        if dir.exists() {
            cc.include(dir);
        }
    }
    #[cfg(target_os = "macos")]
    cc.flag("-F").flag(libs.to_string_lossy().as_ref());

    cc.file("cpp/qml_cache_init.cpp").file(&rcc_cpp);
    if !units.is_empty() {
        cc.define("DAE_QML_AOT", None);
        for unit in &units {
            cc.file(unit);
        }
    }
    apply_cxx_profile(&mut cc);
    apply_cxx_target_cpu(&mut cc);
    cc.compile("dae_app_qml");

    println!("cargo:rustc-link-search=native={}", libs.display());
    // Qt ships frameworks, not .dylibs, on macOS (see crates/dae-qt/build.rs).
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-link-search=framework={}", libs.display());
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", libs.display());
    for lib in ["Qt6Core", "Qt6Qml"] {
        #[cfg(target_os = "macos")]
        println!(
            "cargo:rustc-link-lib=framework={}",
            lib.replacen("Qt6", "Qt", 1)
        );
        #[cfg(not(target_os = "macos"))]
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}

/// QML ahead-of-time compilation.
///
/// `rcc` only ships the sources, so `QQmlApplicationEngine` parses and compiles
/// the whole tree on the first launch of a build, and again whenever the
/// per-user `qmlcache` directory is cold — 53 files, 2.0 MB of bytecode,
/// measured at 1115–1137 ms to the first window against 849–874 ms with that
/// cache warm. `qmlcachegen` turns every file into a C++ translation unit;
/// the loader registers those units with
/// `QQmlPrivate::QmlUnitCacheHookRegistration`, keyed by resource path, so the
/// engine finds a native unit instead of compiling the source.
///
/// This is the half `qt_add_qml_module` runs inside CMake, reproduced by hand
/// because cxx-qt-build has no equivalent: one invocation per file with
/// `--resource-path`, then one more whose *output file name* ends in
/// `qmlcache_loader.cpp` (that name is what selects loader mode in
/// `qmlcachegen`) and whose positional arguments are the resource paths it
/// should register.
///
/// Release builds only: the generated C++ is ~18 MB, and recompiling it after
/// every QML edit costs far more than the debug launch it would speed up.
/// `DAE_QML_AOT=1` forces it on (and makes a failure fatal), `=0` turns it off.
mod aot {
    use std::collections::HashSet;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{
        QML_FILES, QML_PREFIX, normalize_qrc_path, qml_module_qmldir_contents, run_tool,
        write_if_changed,
    };

    /// Name the loader registers under. Only has to be unique; it ends up in
    /// the generated `qInitResources_<name>` symbols.
    const RESOURCE_NAME: &str = "dae_qmlcache";

    /// The generated units, plus the loader that points at them. Empty when the
    /// step is skipped or degraded, which just means the engine compiles the
    /// sources at run time as before.
    pub(super) fn compile(modules: &Path) -> Vec<PathBuf> {
        // Before the gate below, not after: a skipped build still has to react
        // to `DAE_QML_AOT=1` on the next invocation, and cargo only watches what
        // the script prints this time.
        for name in ["DAE_QML_AOT", "DAE_QMLCACHEGEN", "QMAKE"] {
            println!("cargo:rerun-if-env-changed={name}");
        }

        match env::var("DAE_QML_AOT").ok().as_deref() {
            // Explicitly off; also keeps a debug loop from warning every build.
            Some("0") => Vec::new(),
            // Explicitly on, in any profile, and a failure is fatal so CI can
            // tell "shipped with units" from "shipped without".
            Some("1") => compile_units(true, modules),
            // An unrecognised value behaves like unset rather than silently
            // disabling the step for a release.
            _ if env::var("PROFILE").as_deref() == Ok("release") => compile_units(false, modules),
            // Debug builds skip it: the generated C++ is ~18 MB, and
            // recompiling it after every QML edit costs more than the launch it
            // would speed up.
            _ => Vec::new(),
        }
    }

    fn compile_units(strict: bool, modules: &Path) -> Vec<PathBuf> {
        let Some(qmlcachegen) = find_qmlcachegen() else {
            return degraded(
                strict,
                "qmlcachegen was not found (set QMAKE or DAE_QMLCACHEGEN)",
            );
        };

        let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        // Every source is addressed relative to this crate's manifest, and they
        // all live in one directory; `-I` there is what lets a component resolve
        // its siblings without a full qrc mapping (`qt_add_qml_module` passes
        // its binary directory for the same reason).
        let qml_dir = manifest.join("../../qml");

        // The synthesized `dae` `qmldir`/`plugin.qmltypes` let the compiler see
        // the Rust types so bindings on `dae.*` compile directly.
        let qmldir = modules.join("dae").join("qmldir");

        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("qmlcache");
        if let Err(error) = fs::create_dir_all(&out_dir) {
            return degraded(
                strict,
                &format!("could not create {}: {error}", out_dir.display()),
            );
        }

        // Stage `module dae.qml` under `<OUT_DIR>/qmlcache/module/dae/qml/` with
        // real file copies (no symlinks, which fail on Windows without Developer
        // Mode) and a generated `aot_resources.qrc`. Because `qrc:/qt/qml/dae/qml/`
        // matches the runtime resource prefix, `Validator::getTypeFromModule`
        // finds both `qmldir` and each `.qml` directly with no `prefer` entry
        // and no edits to the `.qml` imports.
        let stage_root = out_dir.join("module");
        let stage_mod_dir = stage_root.join("dae").join("qml");
        if let Err(error) = fs::create_dir_all(&stage_mod_dir) {
            return degraded(
                strict,
                &format!("could not create {}: {error}", stage_mod_dir.display()),
            );
        }
        let staged_qmldir = stage_mod_dir.join("qmldir");
        if let Err(error) =
            write_if_changed(&staged_qmldir, qml_module_qmldir_contents().as_bytes())
        {
            return degraded(strict, &error);
        }

        let mut expected_files = HashSet::with_capacity(QML_FILES.len());
        let mut staged_docs = Vec::with_capacity(QML_FILES.len());
        let mut aot_qrc_body = String::from("<RCC>\n");
        aot_qrc_body.push_str(&format!("  <qresource prefix=\"{QML_PREFIX}\">\n"));
        aot_qrc_body.push_str(&format!(
            "    <file alias=\"qml/qmldir\">{}</file>\n",
            normalize_qrc_path(&staged_qmldir)
        ));
        for (source, alias) in QML_FILES {
            // `qml/qmldir` is a module manifest, not a document: it has no
            // compilation unit.
            if !(alias.ends_with(".qml") || alias.ends_with(".js")) {
                continue;
            }
            let filename = alias.strip_prefix("qml/").unwrap_or(alias);
            let staged_file = stage_mod_dir.join(filename);
            let src_path = manifest.join(source);
            let bytes = match fs::read(&src_path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return degraded(
                        strict,
                        &format!("could not read {}: {error}", src_path.display()),
                    );
                }
            };
            if let Err(error) = write_if_changed(&staged_file, &bytes) {
                return degraded(strict, &error);
            }
            expected_files.insert(filename.to_owned());
            aot_qrc_body.push_str(&format!(
                "    <file alias=\"{alias}\">{}</file>\n",
                normalize_qrc_path(&staged_file)
            ));
            staged_docs.push((*source, *alias, staged_file));
        }
        aot_qrc_body.push_str("  </qresource>\n</RCC>\n");

        // Drop stale staged `.qml`/`.js` files left behind after removals or renames.
        if let Ok(entries) = fs::read_dir(&stage_mod_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if (name.ends_with(".qml") || name.ends_with(".js"))
                    && !expected_files.contains(name.as_ref())
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }

        let aot_qrc = out_dir.join("aot_resources.qrc");
        if let Err(error) = write_if_changed(&aot_qrc, aot_qrc_body.as_bytes()) {
            return degraded(strict, &error);
        }

        let mut units = Vec::with_capacity(staged_docs.len() + 1);
        let mut resource_paths = Vec::with_capacity(staged_docs.len());
        for (source, alias, staged_source) in staged_docs {
            let resource_path = format!("{QML_PREFIX}/{alias}");
            // `qrc:/` URLs have slashes in them and the alias is unique, so the
            // flattened alias is already a unique file name.
            let unit = out_dir.join(format!("{}.cpp", alias.replace('/', "_")));

            let mut command = Command::new(&qmlcachegen);
            command
                .arg("--resource-path")
                .arg(&resource_path)
                .arg("--resource")
                .arg(&aot_qrc)
                .arg("-I")
                .arg(modules)
                .arg("-I")
                .arg(&stage_root)
                .arg("-I")
                .arg(&qml_dir)
                .arg("-i")
                .arg(&qmldir)
                .arg("-i")
                .arg(&staged_qmldir)
                .arg("-o")
                .arg(&unit)
                .arg(&staged_source);

            if let Err(error) = run_tool(&mut command) {
                return degraded(strict, &format!("qmlcachegen failed on {source}: {error}"));
            }
            // A zero exit that wrote nothing would reach the C++ compiler as a
            // missing file, so treat the missing output as the failure it is.
            if !unit.is_file() {
                return degraded(strict, &format!("qmlcachegen wrote no unit for {source}"));
            }
            println!("cargo:rerun-if-changed={source}");

            units.push(unit);
            resource_paths.push(resource_path);
        }

        // The loader is what the engine sees: it maps each `qrc:` path to the
        // `qmlData` and `aotBuiltFunctions` the per-file units above define.
        // The output name has to end in `qmlcache_loader.cpp`: that suffix is
        // what selects loader mode in `qmlcachegen`.
        let loader = out_dir.join("dae_qmlcache_loader.cpp");
        let mut command = Command::new(&qmlcachegen);
        command
            .arg("--resource-name")
            .arg(RESOURCE_NAME)
            .arg("-o")
            .arg(&loader)
            .args(&resource_paths);
        if let Err(error) = run_tool(&mut command) {
            return degraded(
                strict,
                &format!("qmlcachegen failed to build the loader: {error}"),
            );
        }
        units.push(loader);

        units
    }

    /// A step that did not run. Never fatal unless it was explicitly requested:
    /// the shell still works without it, it just compiles the QML at run time,
    /// and a build must not be blocked by an optimizer (same rule as
    /// `docs/pgo-bolt.md`).
    fn degraded(strict: bool, reason: &str) -> Vec<PathBuf> {
        assert!(
            !strict,
            "DAE_QML_AOT=1 was requested but QML ahead-of-time compilation failed: {reason}"
        );
        println!("cargo:warning=QML ahead-of-time compilation skipped: {reason}");
        Vec::new()
    }

    /// `qmlcachegen` from the Qt the rest of the build uses; see
    /// [`super::find_qt_tool`] for why it is resolved that way.
    fn find_qmlcachegen() -> Option<PathBuf> {
        super::find_qt_tool("DAE_QMLCACHEGEN", "qmlcachegen")
    }
}

/// QML type compilation, wired as a build-time check only.
///
/// `qmltc` is Qt's QML type compiler: it turns a document into a C++ class and
/// resolves every property, method and signal statically. Unlike the
/// `qmlcachegen` units in `mod aot`, that output is not part of the binary:
/// linking it needs one translation unit for the whole tree plus private Qt
/// APIs, and the runtime experiment that did so was rejected
/// (`docs/qml-aot.md` §10). What remains is the guard — a Qt upgrade that
/// breaks type compilation fails before the change is merged.
///
/// `DAE_QML_TYPEC=1` runs it and makes a failure fatal. Unset or `0` skips it;
/// unlike `DAE_QML_AOT`, there is no default-on for release because nothing
/// ships the generated code and an unused check should not add time or a new
/// failure mode to a release build. The CI Qt job sets the variable.
mod typec {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{QML_FILES, QML_PREFIX, find_qt_tool, run_tool};

    /// Documents `qmltc` cannot compile today. `MediaPreview.qml` binds a
    /// `MediaPlayer`; Qt 6.12's own QtMultimedia qmltypes marks
    /// `QAudioBufferOutput` (the type behind `audioBufferOutput`)
    /// `isTypeOpaque: true`, and qmltc refuses to generate a setter for an
    /// opaque property type. The defect is in Qt's metadata, not this tree.
    /// Drop the entry once the type is exported.
    const SKIPPED: &[&str] = &["qml/MediaPreview.qml"];

    pub(super) fn compile(modules: &Path) {
        // Printed even when the step is skipped: a build that did not parse
        // this environment this time must still react when it is set.
        for name in ["DAE_QML_TYPEC", "DAE_QMLTC", "QMAKE"] {
            println!("cargo:rerun-if-env-changed={name}");
        }

        if env::var("DAE_QML_TYPEC").ok().as_deref() != Some("1") {
            return;
        }
        if let Err(reason) = check(modules) {
            panic!("DAE_QML_TYPEC=1 was requested but QML type compilation failed: {reason}");
        }
    }

    /// Runs `qmltc` over every document and reports the first failure.
    fn check(modules: &Path) -> Result<(), String> {
        let qmltc = find_qt_tool("DAE_QMLTC", "qmltc")
            .ok_or_else(|| "qmltc was not found (set QMAKE or DAE_QMLTC)".to_owned())?;

        let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let qml_dir = manifest.join("../../qml");
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("qmltc");
        fs::create_dir_all(out_dir.join("units"))
            .map_err(|error| format!("could not create {}: {error}", out_dir.display()))?;

        let qrc = write_qrc(&out_dir, &manifest)?;

        let mut compiled = 0usize;
        for (source, alias) in QML_FILES {
            // `qmldir` is a module declaration and the `.js` files are not
            // documents: qmltc rejects a non-QML input, and neither has a
            // generated type to check.
            if !alias.ends_with(".qml") || SKIPPED.contains(alias) {
                continue;
            }

            // Flattened alias, exactly as in `aot`: unique because the qrc
            // path is unique. The generated *class* name comes from the QML
            // file, not from this path.
            let unit = out_dir.join("units").join(alias.replace('/', "_"));
            let impl_file = unit.with_extension("cpp");
            let header = unit.with_extension("h");

            let mut command = Command::new(&qmltc);
            command
                .arg("-I")
                .arg(modules)
                // The module declarations for the two hand-registered
                // C++ modules (`dae.terminal`, `dae.activation`).
                .arg("-I")
                .arg(&qml_dir)
                .arg("--resource")
                .arg(&qrc)
                .arg("--impl")
                .arg(&impl_file)
                .arg("--header")
                .arg(&header)
                .arg(source);

            run_tool(&mut command).map_err(|error| format!("qmltc failed on {source}: {error}"))?;
            // A zero exit that wrote nothing is still a broken step, not a
            // pass: the check exists to prove the document generated code.
            if !impl_file.is_file() || !header.is_file() {
                return Err(format!("qmltc wrote no unit for {source}"));
            }
            println!("cargo:rerun-if-changed={source}");
            compiled += 1;
        }

        if compiled == 0 {
            return Err("no QML document was type-compiled".to_owned());
        }
        Ok(())
    }

    /// `qmltc` registers each generated class under the `qrc:` URL the mapper
    /// hands it. `qt_add_qml_module` passes its generated `.qrc`; this writes
    /// the same mapping from `QML_FILES`, the list the resource build uses, so
    /// a file cannot be compiled under one path and mounted under another.
    fn write_qrc(out_dir: &Path, manifest: &Path) -> Result<PathBuf, String> {
        let mut qrc = String::from("<RCC>\n");
        qrc.push_str(&format!("<qresource prefix=\"{QML_PREFIX}/\">\n"));
        for (source, alias) in QML_FILES {
            if !alias.ends_with(".qml") {
                continue;
            }
            let path = manifest.join(source);
            qrc.push_str(&format!(
                "<file alias=\"{alias}\">{}</file>\n",
                path.to_string_lossy().replace('\\', "/")
            ));
        }
        qrc.push_str("</qresource>\n</RCC>\n");

        let path = out_dir.join("files.qrc");
        fs::write(&path, qrc)
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
        Ok(path)
    }
}

/// QML lint, wired as a build-time check.
///
/// `qmllint` resolves every id, binding, property and signal against the type
/// metadata, which is exactly the layer qmlcachegen does *not* report: a
/// binding that no longer resolves compiles to a fallback lookup and stays
/// silent. The tree is at zero warnings, so the check is a hard one: any new
/// unqualified access, missing property or unresolved import fails the build.
///
/// `DAE_QML_LINT=1` runs it. Unset or `0` skips it: it is not part of a normal
/// build, and CI (the Qt job) sets the variable. It is separate from `mod typec`
/// because qmllint also covers `MediaPreview.qml`, which qmltc cannot compile
/// yet, and because the two tools catch different regressions.
mod lint {
    use std::env;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{QML_FILES, find_qt_tool};

    pub(super) fn check(modules: &Path) {
        for name in ["DAE_QML_LINT", "DAE_QMLLINT", "QMAKE"] {
            println!("cargo:rerun-if-env-changed={name}");
        }

        if env::var("DAE_QML_LINT").ok().as_deref() != Some("1") {
            return;
        }
        if let Err(reason) = run(modules) {
            panic!("DAE_QML_LINT=1 was requested but QML linting failed: {reason}");
        }
    }

    fn run(modules: &Path) -> Result<(), String> {
        let qmllint = find_qt_tool("DAE_QMLLINT", "qmllint")
            .ok_or_else(|| "qmllint was not found (set QMAKE or DAE_QMLLINT)".to_owned())?;
        let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let qml_dir = manifest.join("../../qml");

        for (source, alias) in QML_FILES {
            // The `.js` files are imported by name, not linted as documents,
            // and `qmldir` is not a document at all.
            if !alias.ends_with(".qml") {
                continue;
            }

            let mut command = Command::new(&qmllint);
            command
                // The synthesized Rust QML types (`plugin.qmltypes`).
                .arg("-I")
                .arg(modules)
                // The declarations for the two hand-registered modules
                // (`dae.terminal`, `dae.activation`).
                .arg("-I")
                .arg(&qml_dir)
                // `Theme` is declared as a singleton in `qml/qmldir`; without
                // this qmllint reports the pragma as undeclared.
                .arg("-i")
                .arg(qml_dir.join("qmldir"))
                // Absolute, so the file's own directory matches the `-i`
                // above: qmllint compares the singleton declaration against
                // the qmldir of the directory it sees the file in.
                .arg(manifest.join(source));

            // `--max-warnings 0` makes qmllint exit 127 on `ShellWindow.qml`
            // (Qt 6.12) instead of reporting a count, so the warnings are
            // read from the report instead. It exits 0 even when it warned.
            let output = command
                .output()
                .map_err(|error| format!("could not run qmllint on {source}: {error}"))?;
            let report = String::from_utf8_lossy(&output.stderr).into_owned();
            if !output.status.success() {
                return Err(format!("qmllint failed on {source}: {}", report.trim()));
            }
            if report
                .lines()
                .any(|line| line.starts_with("Warning:") || line.starts_with("Error:"))
            {
                return Err(format!(
                    "qmllint reported warnings for {source}:\n{}",
                    report.trim()
                ));
            }
            println!("cargo:rerun-if-changed={source}");
        }
        Ok(())
    }
}
