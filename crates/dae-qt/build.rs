use std::path::{Path, PathBuf};
use std::process::Command;

fn qmake() -> PathBuf {
    if let Some(path) = std::env::var_os("QMAKE") {
        return PathBuf::from(path);
    }
    which("qmake6")
        .or_else(|| which("qmake"))
        .unwrap_or_else(|| PathBuf::from("qmake"))
}

fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&exe))
        .find(|candidate| candidate.is_file())
}

fn query(qmake_bin: &Path, key: &str) -> Option<PathBuf> {
    let output = Command::new(qmake_bin).args(["-query", key]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn find_tool(qmake_bin: &Path, override_var: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(override_var) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    for key in [
        "QT_INSTALL_BINS",
        "QT_HOST_BINS",
        "QT_INSTALL_LIBEXECS",
        "QT_HOST_LIBEXECS",
    ] {
        if let Some(dir) = query(qmake_bin, key) {
            for candidate in [dir.join(name), dir.join(format!("{name}.exe"))] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    which(name).or_else(|| which(&format!("{name}.exe")))
}

/// Checks `<dir>/rhi/qrhi.h` and `<dir>/<ver>/QtGui/rhi/qrhi.h`.
fn rhi_include_under(dir: &Path) -> Option<PathBuf> {
    if dir.join("rhi").join("qrhi.h").is_file() {
        return Some(dir.to_path_buf());
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("QtGui");
            if candidate.join("rhi").join("qrhi.h").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Qt 6 keeps the RHI headers under a versioned include root (`QtGui/<ver>/QtGui/rhi`,
/// or `QtGui.framework/Versions/A/Headers/<ver>/QtGui/rhi` on macOS).
/// The private QPA lookup on Linux already adds it; add it explicitly for every
/// platform because the terminal glyph texture uses `QRhiTexture`.
fn find_rhi_include(headers: &Path, libs: &Path) -> Option<PathBuf> {
    if let Some(found) = rhi_include_under(&headers.join("QtGui")) {
        return Some(found);
    }
    for root in [headers, libs] {
        for candidate in [
            root.join("QtGui.framework").join("Headers"),
            root.join("QtGui.framework")
                .join("Versions")
                .join("A")
                .join("Headers"),
        ] {
            if let Some(found) = rhi_include_under(&candidate) {
                return Some(found);
            }
        }
    }
    None
}

/// Bakes shader pairs with `qsb` (falling back to committed `.qsb` files) and
/// compiles them into a Qt resource with `rcc`, so C++ bridges can load them
/// through `QSGMaterialShader::setShaderFileName`.
fn bake_shader_resource(
    out_dir: &Path,
    qmake_bin: &Path,
    sub_dir: &str,
    prefix: &str,
    rcc_name: &str,
    files: &[&str],
) -> PathBuf {
    println!("cargo:rerun-if-env-changed=DAE_QSB");
    println!("cargo:rerun-if-env-changed=DAE_RCC");
    let qsb = find_tool(qmake_bin, "DAE_QSB", "qsb");
    let shader_dir = out_dir.join(sub_dir);
    std::fs::create_dir_all(&shader_dir).expect("create shader output dir");

    let mut qrc = format!("<RCC>\n  <qresource prefix=\"{prefix}\">\n");
    for name in files {
        let source = format!("cpp/shaders/{name}");
        println!("cargo:rerun-if-changed={source}");
        let input = PathBuf::from(&source);
        let output = shader_dir.join(format!("{name}.qsb"));
        match &qsb {
            Some(tool) => {
                let mut command = Command::new(tool);
                command.arg("--qt6");
                // The scene graph batches custom-material geometry and expects
                // the vertex shader to carry its rewriter-inserted `_qt_order`
                // attribute. Without this variant every pipeline build fails
                // with "No rewriter-inserted attribute found".
                if name.ends_with(".vert") {
                    command.arg("--batchable");
                }
                let status = command
                    .arg(&input)
                    .arg("-o")
                    .arg(&output)
                    .status()
                    .unwrap_or_else(|error| panic!("failed to run qsb on {source}: {error}"));
                assert!(status.success(), "qsb failed on {source}");
            }
            None => {
                let committed = PathBuf::from(format!("cpp/shaders/{name}.qsb"));
                println!("cargo:rerun-if-changed={}", committed.display());
                assert!(
                    committed.is_file(),
                    "qsb was not found (install Qt Shader Tools or set DAE_QSB) and {} is not committed",
                    committed.display()
                );
                std::fs::copy(&committed, &output).expect("copy committed shader");
            }
        }
        let path = output.to_string_lossy().replace('\\', "/");
        let escaped = path
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        qrc.push_str(&format!("    <file alias=\"{name}.qsb\">{escaped}</file>\n"));
    }
    qrc.push_str("  </qresource>\n</RCC>\n");
    let qrc_path = shader_dir.join(format!("{rcc_name}.qrc"));
    std::fs::write(&qrc_path, qrc).expect("write shaders qrc");

    let rcc = find_tool(qmake_bin, "DAE_RCC", "rcc")
        .expect("Qt rcc was not found (set QMAKE or DAE_RCC)");
    let output = out_dir.join(format!("qrc_{rcc_name}.cpp"));
    let status = Command::new(&rcc)
        .arg("--name")
        .arg(rcc_name)
        .arg("-o")
        .arg(&output)
        .arg(&qrc_path)
        .status()
        .unwrap_or_else(|error| panic!("failed to run rcc on {rcc_name}: {error}"));
    assert!(status.success(), "rcc failed on {rcc_name}");
    output
}

fn bake_terminal_shaders(out_dir: &Path, qmake_bin: &Path) -> PathBuf {
    bake_shader_resource(
        out_dir,
        qmake_bin,
        "terminal_shaders",
        "/dae-terminal",
        "dae_terminal_shaders",
        &["terminal.vert", "terminal.frag"],
    )
}

fn bake_m3_shaders(out_dir: &Path, qmake_bin: &Path) -> PathBuf {
    bake_shader_resource(
        out_dir,
        qmake_bin,
        "m3_shaders",
        "/dae-m3",
        "dae_m3_shaders",
        &["rounded_image.vert", "rounded_image.frag"],
    )
}

fn find_moc(qmake_bin: &Path) -> PathBuf {
    let exe = if cfg!(windows) { "moc.exe" } else { "moc" };
    for key in [
        "QT_HOST_LIBEXECS",
        "QT_INSTALL_LIBEXECS",
        "QT_HOST_BINS",
        "QT_INSTALL_BINS",
    ] {
        if let Some(dir) = query(qmake_bin, key) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    for key in ["QT_ROOT_DIR", "QTDIR"] {
        if let Some(root) = std::env::var_os(key) {
            for sub in ["libexec", "bin"] {
                let candidate = Path::new(&root).join(sub).join(exe);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    which("moc").expect("Qt moc was not found (set QMAKE or add Qt bin/libexec to PATH)")
}

/// The QPA header under `include/QtGui/<version>/QtGui`. Qt ships it in every
/// install but does not have a `Qt6GuiPrivate` link target in aqt builds, so
/// the path is resolved rather than requested as a Qt module.
#[cfg(target_os = "linux")]
fn qt_private_gui_include(headers: &Path) -> Option<PathBuf> {
    let gui = headers.join("QtGui");
    if gui.join("qpa/qplatformnativeinterface.h").exists() {
        return Some(gui);
    }
    for entry in std::fs::read_dir(&gui).ok()? {
        let candidate = entry.ok()?.path().join("QtGui");
        if candidate.join("qpa/qplatformnativeinterface.h").exists() {
            return Some(candidate);
        }
    }
    None
}

/// Adds the LLVM IR PGO flags `scripts/opt/pgo.mjs` asks for to the C++ bridge,
/// moc products, and vendored tree-sitter grammars. This is the only part of
/// the Qt shell that is ours to optimise besides Rust: Qt itself arrives
/// prebuilt.
///
/// Uses IR-level `-fprofile-generate` / `-fprofile-use` to match `rustc`'s
/// `-Cprofile-generate` / `-Cprofile-use` (`Instrumentation level: IR`);
/// frontend `-fprofile-instr-*` flags cause hash mismatches and discarded
/// counts against the merged IR `.profdata`.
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
        cc.flag(format!(
            "-fprofile-generate={}",
            PathBuf::from(directory)
                .to_string_lossy()
                .replace('\\', "/")
        ));
    }
    if let Some(profile) = use_profile {
        cc.flag(format!(
            "-fprofile-use={}",
            PathBuf::from(profile)
                .to_string_lossy()
                .replace('\\', "/")
        ));
        cc.flag_if_supported("-Wno-profile-instr-unprofiled");
        cc.flag_if_supported("-Wno-profile-instr-out-of-date");
    }
}

/// Opt-in target CPU for the C++ half of the bridge, matching what
/// `RUSTFLAGS="-C target-cpu=<cpu>"` does for Rust. The shipped build stays on
/// the baseline ABI unless a packaging job or local benchmark asks for more
/// (e.g. `native` or `x86-64-v3`); MSVC has no `-march` equivalent, so it is
/// ignored with a warning rather than passed through.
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
    let output = Command::new(compiler.path()).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let rest = text.split("clang version ").nth(1)?;
    rest.split('.').next()?.parse().ok()
}

fn rustc_llvm_major() -> Option<u32> {
    let rustc = std::env::var_os("RUSTC")?;
    let output = Command::new(rustc).arg("-vV").output().ok()?;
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

fn main() {
    for var in ["QMAKE", "QT_ROOT_DIR", "QTDIR", "DAE_QML_PROFILE"] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    #[cfg(windows)]
    {
        println!("cargo:rustc-link-lib=user32");
        println!("cargo:rustc-link-lib=gdi32");
        println!("cargo:rustc-link-lib=dwmapi");
        println!("cargo:rustc-link-lib=imm32");
        // The thumbnail provider decodes PNGs through WIC; its COM calls need
        // ole32 and the codec CLSIDs live in windowscodecs.
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=shell32");
        println!("cargo:rustc-link-lib=shlwapi");
        println!("cargo:rustc-link-lib=windowscodecs");
    }

    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-lib=wayland-client");

    let qmake_bin = qmake();
    let headers = query(&qmake_bin, "QT_INSTALL_HEADERS")
        .expect("qmake -query QT_INSTALL_HEADERS failed (set QMAKE or add Qt to PATH)");
    let libs = query(&qmake_bin, "QT_INSTALL_LIBS")
        .expect("qmake -query QT_INSTALL_LIBS failed");
    let moc = find_moc(&qmake_bin);
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let terminal_shaders = bake_terminal_shaders(&out_dir, &qmake_bin);
    let m3_shaders = bake_m3_shaders(&out_dir, &qmake_bin);

    let moc_headers = [
        "cpp/activation.h",
        "cpp/m3_items.h",
        "cpp/preview_host.h",
        "cpp/terminal_item.h",
    ];
    let mut moc_outputs = Vec::with_capacity(moc_headers.len());
    for header in moc_headers {
        let stem = Path::new(header)
            .file_stem()
            .expect("header stem")
            .to_string_lossy();
        let moc_out = out_dir.join(format!("moc_{stem}.cpp"));
        let status = Command::new(&moc)
            .arg("-I")
            .arg("cpp")
            .arg(header)
            .arg("-o")
            .arg(&moc_out)
            .status()
            .unwrap_or_else(|error| panic!("failed to run moc on {header}: {error}"));
        assert!(status.success(), "moc failed on {header}");
        moc_outputs.push(moc_out);
    }

    let bridges = [
        "src/activation.rs",
        "src/appearance.rs",
        "src/config.rs",
        "src/file_clipboard.rs",
        "src/icons.rs",
        "src/ime.rs",
        "src/model_layout.rs",
        "src/preview.rs",
        "src/shell.rs",
        "src/terminal.rs",
        "src/window.rs",
        "src/workspace.rs",
    ];
    let cpp_files = [
        "cpp/activation.cpp",
        "cpp/clipboard.cpp",
        "cpp/drag.cpp",
        "cpp/file_clipboard.cpp",
        "cpp/image_provider.cpp",
        "cpp/jpeg_thumbnail.cpp",
        "cpp/m3_items.cpp",
        "cpp/material_marks.cpp",
        "cpp/platform_watch.cpp",
        "cpp/preview_host.cpp",
        "cpp/qml_debug.cpp",
        "cpp/terminal_item.cpp",
        "cpp/translator.cpp",
    ];
    let header_files = [
        "cpp/activation.h",
        "cpp/clipboard.h",
        "cpp/drag.h",
        "cpp/file_clipboard.h",
        "cpp/icon_image.h",
        "cpp/image_provider.h",
        "cpp/jpeg_thumbnail.h",
        "cpp/ime.h",
        "cpp/lookup.h",
        "cpp/m3_items.h",
        "cpp/macos_backdrop.h",
        "cpp/macos_menu.h",
        "cpp/macos_platform.h",
        "cpp/material_marks.h",
        "cpp/model_layout.h",
        "cpp/platform_watch.h",
        "cpp/preview_host.h",
        "cpp/terminal_item.h",
        "cpp/translator.h",
        "cpp/window.h",
    ];

    for path in bridges.iter().chain(cpp_files.iter()).chain(header_files.iter()) {
        println!("cargo:rerun-if-changed={path}");
    }

    let mut build = cxx_build::bridges(bridges);
    if cfg!(target_env = "msvc") {
        // MSVC `cl.exe` and `clang-cl` do not accept `-std:c++23` (warning and
        // falling back to C++14, which breaks Qt 6 headers). Prefer `c++23preview`
        // (MSVC 17.13+ and LLVM 20+ clang-cl) and fall back to `c++latest`.
        if build.is_flag_supported("/std:c++23preview").unwrap_or(false) {
            build.std("c++23preview");
        } else {
            build.std("c++latest");
        }
    } else {
        build.std("c++23");
    }
    build
        .flag_if_supported("/Zc:__cplusplus")
        .flag_if_supported("/permissive-")
        .include("cpp");
    if cfg!(target_env = "msvc") {
        build.flag("-utf-8");
    }

    for module in [
        "",
        "QtCore",
        "QtGui",
        "QtQml",
        "QtQuick",
        "QtQuickControls2",
        "QtNetwork",
    ] {
        let dir = if module.is_empty() {
            headers.clone()
        } else {
            headers.join(module)
        };
        if dir.exists() {
            build.include(dir);
        }
    }

    #[cfg(target_os = "macos")]
    build.flag("-F").flag(libs.to_string_lossy().as_ref());

    if let Some(rhi_include) = find_rhi_include(&headers, &libs) {
        build.include(rhi_include);
    } else {
        panic!("Qt RHI headers (rhi/qrhi.h) were not found under {}", headers.display());
    }

    #[cfg(target_os = "linux")]
    if let Some(private_include) = qt_private_gui_include(&headers) {
        if let Some(version_dir) = private_include.parent() {
            // `qplatformwindow_p.h` pulls `<QtGui/private/...>` and
            // `<QtCore/private/...>`, so those versioned roots must be on the
            // include path alongside the QPA directory itself.
            build.include(version_dir);
            if let Some(version) = version_dir.file_name() {
                let core_version = headers.join("QtCore").join(version);
                if core_version.join("QtCore/private/qglobal_p.h").exists() {
                    build.include(core_version);
                }
            }
        }
        build.include(private_include);
    } else {
        panic!("Qt private QPA headers are required for Wayland background blur");
    }

    for file in cpp_files {
        build.file(file);
    }
    for moc_out in &moc_outputs {
        build.file(moc_out);
    }
    build.file(&terminal_shaders);
    build.file(&m3_shaders);

    apply_cxx_profile(&mut build);
    apply_cxx_target_cpu(&mut build);

    let qml_profile = std::env::var_os("DAE_QML_PROFILE").is_some_and(|value| !value.is_empty());
    if std::env::var("PROFILE").as_deref() == Ok("debug") || qml_profile {
        build.define("QT_QML_DEBUG", None);
    }

    build.compile("dae_qt_cpp");

    println!("cargo:rustc-link-search=native={}", libs.display());
    // Qt ships frameworks, not .dylibs, on macOS: `-lQt6Core` finds nothing
    // there. Link the frameworks by their unversioned names instead.
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-link-search=framework={}", libs.display());
    #[cfg(target_os = "macos")]
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", libs.display());
    for lib in [
        "Qt6Core",
        "Qt6Gui",
        "Qt6Qml",
        "Qt6Quick",
        "Qt6QuickControls2",
        "Qt6Network",
    ] {
        #[cfg(target_os = "macos")]
        println!(
            "cargo:rustc-link-lib=framework={}",
            lib.replacen("Qt6", "Qt", 1)
        );
        #[cfg(not(target_os = "macos"))]
        println!("cargo:rustc-link-lib=dylib={lib}");
    }

    // Vendored tree-sitter grammars (assets/grammars). Their published Rust
    // bindings either link an older tree-sitter runtime or (LaTeX) omit the
    // external scanner the parser references, so the generated C is compiled
    // here against the single runtime the `tree-sitter` crate provides.
    for grammar in ["dockerfile", "gitignore", "groovy", "json5", "kotlin", "latex", "less", "scss"] {
        let dir = Path::new("assets/grammars").join(grammar);
        let mut ts_build = cc::Build::new();
        ts_build
            .std("c11")
            .include(&dir)
            .file(dir.join("parser.c"))
            .flag_if_supported("-Wno-unused-parameter")
            .flag_if_supported("-Wno-unused-but-set-variable");
        // The generated LaTeX lexer declares `next_state` in START_LEXER but
        // one rule never branches to it; the label is macro-generated, not
        // something to fix in the vendored parser.
        if grammar == "latex" {
            ts_build.flag_if_supported("-Wno-unused-label");
        }
        if cfg!(target_env = "msvc") {
            ts_build.flag("-utf-8");
            // MSVC has no `-Wno-*` switches, so the flags above do not quiet
            // the generated scanners' C4244/C4267 conversions and C4100/C4102
            // unused parameters/labels. These are vendored generated C files;
            // turn warnings off for those translation units only.
            if !ts_build.get_compiler().is_like_clang_cl() {
                ts_build.warnings(false);
            }
        }
        let scanner = dir.join("scanner.c");
        if scanner.exists() {
            ts_build.file(&scanner);
            println!("cargo:rerun-if-changed={}", scanner.display());
        }
        println!("cargo:rerun-if-changed={}", dir.join("parser.c").display());
        apply_cxx_profile(&mut ts_build);
        ts_build.compile(&format!("dae_ts_{grammar}"));
    }

    #[cfg(target_os = "linux")]
    {
        for path in [
            "cpp/wayland/ext-background-effect-v1-protocol.c",
            "cpp/wayland/xdg-activation-v1-protocol.c",
            "cpp/wayland/xdg-foreign-unstable-v2-protocol.c",
        ] {
            println!("cargo:rerun-if-changed={path}");
        }
        cc::Build::new()
            .file("cpp/wayland/ext-background-effect-v1-protocol.c")
            .file("cpp/wayland/xdg-activation-v1-protocol.c")
            .file("cpp/wayland/xdg-foreign-unstable-v2-protocol.c")
            .compile("dae_wayland_protocol");
    }

    #[cfg(target_os = "macos")]
    {
        println!("cargo:rustc-link-lib=framework=AppKit");
        cc::Build::new()
            .file("cpp/macos_backdrop.mm")
            .flag("-fobjc-arc")
            .compile("dae_macos_backdrop");
        cc::Build::new()
            .file("cpp/macos_menu.mm")
            .flag("-fobjc-arc")
            .compile("dae_macos_menu");
        cc::Build::new()
            .file("cpp/macos_platform.mm")
            .flag("-fobjc-arc")
            .compile("dae_macos_platform");
    }
}
