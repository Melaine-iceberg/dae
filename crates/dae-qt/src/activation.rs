//! `dae://` deep links and the single-instance boundary.
//!
//! The native half (`cpp/activation.cpp`) owns a per-user lock file and local
//! socket. The first process keeps its windows and tabs; a later launch sends
//! its command line, plus the directory it was started in, and exits. This
//! module parses those arguments before QML sees them, so the shell is handed
//! only directories that exist. It also registers the `dae` URL scheme in the
//! current user's registry after winning the slot — unless the shell runs from
//! an installed package, whose manifest already declares the scheme.
//!
//! Supported spellings, matching the Tauri shell:
//!
//! * `dae://open?path=<percent-encoded path>`
//! * `dae://open/<percent-encoded path>`
//! * `dae:///<percent-encoded path>`
//!
//! A file target resolves to its directory; a target that no longer exists is
//! dropped. A second launch with no valid target still brings the running
//! window forward, because the native side reports every activation.
//!
//! The first argument may name a verb instead of a path: `dae reveal <path>`
//! opens the parent directory with the named entry selected, the way a shell
//! "show in folder" does. `select` is the same idea but selects a directory in
//! its parent instead of entering it, which is what `org.freedesktop.FileManager1`
//! `ShowItems` specifies; `properties` selects the entry and opens the
//! inspector. `dae open …` and a bare path list keep the plain behaviour. A
//! folder literally called `open`, `reveal`, `select` or `properties` must be
//! spelled `./open` or as an absolute path, like any subcommand-style command
//! line.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The most targets one activation may open. The native side applies the same
/// limit to forwarded arguments.
const MAX_TARGETS: usize = 32;

#[cxx::bridge]
pub mod ffi {
    unsafe extern "C++" {
        include!("activation.h");
        #[namespace = "dae_qt"]
        #[rust_name = "activation_claim"]
        fn dae_qt_activation_claim() -> bool;

        include!("macos_menu.h");
        #[namespace = "dae_qt"]
        fn dae_qt_install_macos_menu();

        /// Queues a command line from a thread other than Qt's. The native
        /// side posts it to the `Activation` singleton and returns without
        /// touching the pending lists, so the FileManager1 service can call
        /// this from the D-Bus executor thread.
        #[namespace = "dae_qt"]
        fn dae_qt_activation_enqueue(
            args: &[String],
            working_directory: &str,
            activation_token: &str,
        );
    }

    #[namespace = "dae_qt"]
    extern "Rust" {
        /// Turns a forwarded command line into openable directories. Called by
        /// the native server in `cpp/activation.cpp` before it wakes QML.
        fn dae_qt_activation_resolve(
            args: &[String],
            working_directory: &str,
        ) -> Vec<String>;

        /// The `reveal` verb's half of the same pipeline: one JSON object per
        /// target, `{"directory":…,"select":…}`, as a list of strings so the
        /// native side can buffer and dedupe them without parsing JSON.
        fn dae_qt_activation_resolve_reveals(
            args: &[String],
            working_directory: &str,
        ) -> Vec<String>;

        /// `select`: the target is selected in its parent, even when it is a
        /// directory. This is the shape `FileManager1.ShowItems` needs.
        fn dae_qt_activation_resolve_selects(
            args: &[String],
            working_directory: &str,
        ) -> Vec<String>;

        /// `properties`: a `select` that also asks the shell to open the
        /// inspector for the selected entry.
        fn dae_qt_activation_resolve_properties(
            args: &[String],
            working_directory: &str,
        ) -> Vec<String>;
    }
}

/// Queues a command line without going through the single-instance socket.
///
/// The FileManager1 service runs in the shell process, so its D-Bus methods
/// hand the same `open`/`select`/`properties` spells to the native activation
/// pipeline directly. The native side posts the call to the Qt thread; this
/// function is safe from the D-Bus executor thread and must not be called with
/// the Qt event loop stopped.
#[allow(dead_code)]
pub(crate) fn enqueue_external(command: &str, paths: &[String], activation_token: &str) {
    let mut args = Vec::with_capacity(paths.len() + 1);
    args.push(command.to_owned());
    args.extend(paths.iter().cloned());
    let working_directory = std::env::current_dir()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    ffi::dae_qt_activation_enqueue(&args, &working_directory, activation_token);
}

/// Claims the process-wide single-instance slot.
///
/// Returns `true` for the first process, which should create the shell. A
/// later launch forwards its arguments to the owner and returns `false`, so
/// `main` can exit without creating an engine or a window. Only the owner
/// registers the URL scheme; registering from a forwarded launch would rewrite
/// the registry on every open.
pub fn claim() -> bool {
    if !ffi::activation_claim() {
        return false;
    }

    // URL scheme registration and desktop-registration repairs run from
    // [`after_first_frame`]: writing four HKCU keys synchronously (or spawning
    // `xdg-mime`/`update-desktop-database` on Linux) must not sit in front of
    // the first frame. Nothing here needs the answer before the shell paints.

    // QGuiApplication has no menu bar; macOS needs one for Cmd+Q, About,
    // Services and the Window menu. Qt's own NSView answers the edit
    // selectors through the responder chain, so this is the whole menu.
    #[cfg(target_os = "macos")]
    ffi::dae_qt_install_macos_menu();

    true
}

/// Repairs the desktop integration once the shell is on screen.
///
/// Called from the C++ first-frame hook (`dae_qt_after_first_frame`, defined in
/// `window.rs`), never from the window-creation path. Everything below can
/// spawn a process — `xdg-mime`, `update-desktop-database`,
/// `gtk-update-icon-cache` — or rewrite a file the desktop indexes, and none of
/// that may compete with the first frame.
///
/// Windows repairs the absolute command an earlier version wrote into the
/// registry: after an MSIX upgrade the old directory is gone, and an Explorer
/// "open with" that fails is indistinguishable from a broken install. A
/// portable Linux build has no installer to put `dae.desktop` in place, so it
/// is written and registered from the running executable instead.
pub fn after_first_frame() {
    if let Err(error) = std::thread::Builder::new()
        .name("dae-desktop".to_owned())
        .spawn(|| {
            // Drop the D3D11 pre-warm device off the GUI thread now that the
            // shell's own RHI device owns the GPU session.
            crate::window::release_d3d11_prewarm();

            // Warm shell-command COM metadata after the first frame so it does
            // not compete with startup rendering.
            crate::runtime::spawn(async {
                if let Err(error) = dae_core::fs::shell_commands::warm_shell_commands().await {
                    log::warn!(target: "dae::workspace", "shell-command warm-up failed: {error}");
                }
            });

            #[cfg(windows)]
            if dae_core::package::is_packaged() {
                // The package manifest declares `windows.protocol`, so Windows
                // already routes `dae://` here and does it per application
                // rather than per executable path. Writing the per-user command
                // on top of that would pin the scheme to the versioned
                // directory the package happens to be installed in, which the
                // next update renames.
                log::info!(
                    target: "dae::activation",
                    "dae:// is provided by the package manifest"
                );
            } else if let Err(error) = register_url_scheme() {
                log::warn!(
                    target: "dae::activation",
                    "could not register dae:// URL scheme: {error}"
                );
            }

            // The taskbar jump list (Windows) and the desktop entry's quick
            // actions (Linux) come from the same two documents; both are
            // rebuilt on navigation, so the first build can happen here.
            crate::jump_list::refresh();
            crate::default_manager::refresh();

            #[cfg(target_os = "linux")]
            crate::linux_desktop::ensure_registered();

            #[cfg(windows)]
            crate::windows_desktop::ensure_synced();
        })
    {
        log::warn!(
            target: "dae::activation",
            "could not start the desktop registration worker: {error}"
        );
    }
}

/// Where a launch target came from. The status line names the source so a
/// deep link is distinguishable from a plain command-line directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSource {
    DeepLink,
    CommandLine,
}

/// One resolved thing to open: a directory, plus the form that named it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTarget {
    pub path: PathBuf,
    pub source: TargetSource,
}

/// Resolves one command-line argument.
///
/// `working_directory` is the directory the launching process started in; it
/// is needed because the owner may be running somewhere else when a second
/// launch forwards a relative path. Absolute arguments ignore it.
pub fn target_for_arg(arg: &OsStr, working_directory: &Path) -> Option<LaunchTarget> {
    if let Some(text) = arg.to_str() {
        if looks_like_deep_link(text) {
            return parse_open_directory(text, working_directory).map(|path| LaunchTarget {
                path,
                source: TargetSource::DeepLink,
            });
        }
    }

    resolve_directory(&PathBuf::from(arg), working_directory).map(|path| LaunchTarget {
        path,
        source: TargetSource::CommandLine,
    })
}

/// The Rust side of the native server: resolve every forwarded argument, drop
/// duplicates, and return the paths QML should open.
fn dae_qt_activation_resolve(args: &[String], working_directory: &str) -> Vec<String> {
    let base = base_directory(working_directory);

    let mut seen = Vec::new();
    let mut resolved = Vec::new();
    for text in args {
        let Some(target) = target_for_arg(OsStr::new(text), &base) else {
            continue;
        };
        if seen.contains(&target.path) {
            continue;
        }
        seen.push(target.path.clone());
        resolved.push(target.path.to_string_lossy().into_owned());
        if resolved.len() >= MAX_TARGETS {
            break;
        }
    }
    resolved
}

/// One `reveal` target: the directory to show and the row to select in it, as
/// the entry's full path — the listing matches rows by path, not by name. An
/// empty `select` means the directory itself was named, so nothing is selected.
/// `properties` is only serialized when true, so the two-field JSON the other
/// callers already parse keeps its shape.
#[derive(serde::Serialize)]
struct RevealTarget {
    directory: String,
    select: String,
    #[serde(skip_serializing_if = "is_false")]
    properties: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn dae_qt_activation_resolve_reveals(args: &[String], working_directory: &str) -> Vec<String> {
    serialize_targets(reveal_target_for_arg, args, working_directory)
}

fn dae_qt_activation_resolve_selects(args: &[String], working_directory: &str) -> Vec<String> {
    serialize_targets(
        |arg, base| select_target_for_arg(arg, base, false),
        args,
        working_directory,
    )
}

fn dae_qt_activation_resolve_properties(args: &[String], working_directory: &str) -> Vec<String> {
    serialize_targets(
        |arg, base| select_target_for_arg(arg, base, true),
        args,
        working_directory,
    )
}

fn serialize_targets(
    mut resolve: impl FnMut(&OsStr, &Path) -> Option<RevealTarget>,
    args: &[String],
    working_directory: &str,
) -> Vec<String> {
    let base = base_directory(working_directory);

    let mut seen = Vec::new();
    let mut resolved = Vec::new();
    for text in args {
        let Some(target) = resolve(OsStr::new(text), &base) else {
            continue;
        };
        let key = (target.directory.clone(), target.select.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let json = serde_json::to_string(&target).unwrap_or_default();
        if json.is_empty() {
            continue;
        }
        resolved.push(json);
        if resolved.len() >= MAX_TARGETS {
            break;
        }
    }
    resolved
}

fn base_directory(working_directory: &str) -> PathBuf {
    if working_directory.is_empty() {
        std::env::current_dir().unwrap_or_default()
    } else {
        PathBuf::from(working_directory)
    }
}

/// A reveal names the entry itself, not just its directory: a file keeps its
/// full path as the selection, a directory is shown without one. Deep links
/// carry no entry name, so they reveal the directory they resolve to.
fn reveal_target_for_arg(arg: &OsStr, base: &Path) -> Option<RevealTarget> {
    if let Some(text) = arg.to_str() {
        if looks_like_deep_link(text) {
            return parse_open_directory(text, base).map(|path| RevealTarget {
                directory: native_spelling(path).to_string_lossy().into_owned(),
                select: String::new(),
                properties: false,
            });
        }
    }

    let candidate = native_spelling(candidate_path(&PathBuf::from(arg), base));
    if candidate.is_dir() {
        return Some(RevealTarget {
            directory: candidate.to_string_lossy().into_owned(),
            select: String::new(),
            properties: false,
        });
    }
    if candidate.is_file() {
        let parent = candidate
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())?;
        return Some(RevealTarget {
            directory: parent.to_string_lossy().into_owned(),
            select: candidate.to_string_lossy().into_owned(),
            properties: false,
        });
    }
    None
}

/// Selects the target in its parent, whatever its kind. `FileManager1.ShowItems`
/// is specified this way: `file:///etc` shows `/` with `etc` highlighted, not
/// the contents of `/etc`; `ShowFolders` is the verb that enters a folder.
fn select_target_for_arg(arg: &OsStr, base: &Path, properties: bool) -> Option<RevealTarget> {
    let candidate = native_spelling(candidate_path(&PathBuf::from(arg), base));
    if !candidate.exists() {
        return None;
    }
    let parent = candidate
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())?;
    Some(RevealTarget {
        directory: parent.to_string_lossy().into_owned(),
        select: candidate.to_string_lossy().into_owned(),
        properties,
    })
}

fn looks_like_deep_link(text: &str) -> bool {
    text.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("dae:"))
}

fn parse_open_directory(raw: &str, base: &Path) -> Option<PathBuf> {
    let url = url::Url::parse(raw).ok()?;
    if !url.scheme().eq_ignore_ascii_case("dae") {
        return None;
    }

    // `?path=` is the documented form. The query is parsed by hand rather than
    // with `form_urlencoded` so a literal `+` in a folder name is not turned
    // into a space; only `%XX` sequences are decoded.
    let encoded = url
        .query()
        .and_then(|query| query_path_value(query))
        .or_else(|| {
            let path = url.path().trim_start_matches('/');
            (!path.is_empty()).then(|| path.to_owned())
        })?;
    if encoded.is_empty() {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(&encoded)
        .decode_utf8()
        .ok()?;
    resolve_directory(Path::new(decoded.as_ref()), base)
}

/// The raw `path` value from a query string, still percent-encoded.
fn query_path_value(query: &str) -> Option<String> {
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let Ok(decoded_key) = percent_encoding::percent_decode_str(key).decode_utf8() else {
            continue;
        };
        if decoded_key == "path" {
            return Some(value.to_owned());
        }
    }
    None
}

/// A target becomes its own directory when it is one, or its parent when it is
/// a file. Relative targets are resolved against the launching directory.
fn resolve_directory(path: &Path, base: &Path) -> Option<PathBuf> {
    let candidate = strip_trailing_dot_segment(candidate_path(path, base));

    if candidate.is_dir() {
        return Some(candidate);
    }
    if candidate.is_file() {
        return candidate
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
    }
    None
}

/// Normalizes Windows `"%1\."` shell-verb arguments back to the clean path
/// (e.g. `C:\.` / `C:\\.` -> `C:\`, `C:\dir\.` -> `C:\dir`).
#[cfg(windows)]
fn strip_trailing_dot_segment(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    let Some(prefix) = raw.strip_suffix(r"\.").or_else(|| raw.strip_suffix("/.")) else {
        return path;
    };
    let trimmed = prefix.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return PathBuf::from(format!(r"{trimmed}\"));
    }
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    path
}

#[cfg(not(windows))]
fn strip_trailing_dot_segment(path: PathBuf) -> PathBuf {
    path
}

fn candidate_path(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// The listing spells its rows with the platform separator, and a reveal
/// selects a row by exact path, so a command line written with `/` on Windows
/// has to be folded to `\` before it can match one.
fn native_spelling(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        path
    }
}

/// The command Windows stores under `shell\open\command`. `%1` is replaced by
/// the launching shell with the `dae://` URL.
#[cfg_attr(not(windows), allow(dead_code))]
fn url_open_command(executable: &Path) -> String {
    format!("\"{}\" \"%1\"", executable.display())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn default_icon_value(executable: &Path) -> String {
    format!("\"{}\",0", executable.display())
}

/// Registers `dae://` for the current user. Writing `HKCU\Software\Classes`
/// needs no elevation and works for a portable copy without an installer. A
/// later launch rewrites the command if the executable moved.
#[cfg(windows)]
fn register_url_scheme() -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    const PROTOCOL_KEY: &str = r"Software\Classes\dae";
    const COMMAND_KEY: &str = r"Software\Classes\dae\shell\open\command";

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_key(path: &str) -> Result<HKEY, String> {
        let wide_path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: `wide_path` is null-terminated and outlives the call; `key` is
        // a valid out-pointer and no security attributes or class are requested.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wide_path.as_ptr()),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };
        if status.is_err() {
            return Err(format!("{path} (Windows error {})", status.0));
        }
        Ok(key)
    }

    fn set_string(key: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
        let name = name.map(wide);
        // REG_SZ bytes include the trailing NUL.
        let value = wide(value);
        // SAFETY: the value buffer is a live UTF-16 vector; announcing exactly
        // its byte length lets Windows copy it, and `name` lives until return.
        let bytes =
            unsafe { std::slice::from_raw_parts(value.as_ptr().cast::<u8>(), value.len() * 2) };
        let status = unsafe {
            RegSetValueExW(
                key,
                name.as_ref()
                    .map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr())),
                None,
                REG_SZ,
                Some(bytes),
            )
        };
        if status.is_err() {
            return Err(format!("Windows error {}", status.0));
        }
        Ok(())
    }

    let executable = std::env::current_exe()
        .map_err(|error| format!("current executable is unknown: {error}"))?;

    let protocol = create_key(PROTOCOL_KEY)?;
    let command = create_key(COMMAND_KEY)?;

    let result = (|| {
        set_string(protocol, None, "URL:dae")?;
        set_string(protocol, Some("URL Protocol"), "")?;
        set_string(
            protocol,
            Some("DefaultIcon"),
            &default_icon_value(&executable),
        )?;
        set_string(command, None, &url_open_command(&executable))
    })();

    let _ = unsafe { RegCloseKey(command) };
    let _ = unsafe { RegCloseKey(protocol) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "dae-qt-activation-{}-{}-{label}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn encoded(path: &Path) -> String {
        url::form_urlencoded::byte_serialize(path.to_string_lossy().as_bytes()).collect()
    }

    fn resolve(raw: &str, base: &Path) -> Option<PathBuf> {
        target_for_arg(OsStr::new(raw), base).map(|target| target.path)
    }

    #[test]
    fn query_and_path_forms_resolve_to_the_same_directory() {
        let temp = TempDir::new("forms");
        let directory = temp.path();

        assert_eq!(
            resolve(
                &format!("dae://open?path={}", encoded(directory)),
                directory
            )
            .as_deref(),
            Some(directory)
        );
        assert_eq!(
            resolve(&format!("dae://open/{}", encoded(directory)), directory).as_deref(),
            Some(directory)
        );
        assert_eq!(
            resolve(&format!("dae:///{}", encoded(directory)), directory).as_deref(),
            Some(directory)
        );
    }

    #[test]
    fn a_file_target_opens_its_directory() {
        let temp = TempDir::new("file");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").expect("write temp file");

        assert_eq!(
            resolve(file.to_string_lossy().as_ref(), temp.path()).as_deref(),
            Some(temp.path())
        );
        assert_eq!(
            resolve(&format!("dae://open?path={}", encoded(&file)), temp.path()).as_deref(),
            Some(temp.path())
        );
    }

    #[test]
    fn a_relative_target_uses_the_launching_directory() {
        let temp = TempDir::new("relative");
        let child = temp.path().join("child");
        std::fs::create_dir_all(&child).expect("create child directory");

        assert_eq!(
            resolve("child", temp.path()).as_deref(),
            Some(child.as_path())
        );
        assert_eq!(
            resolve("dae://open?path=child", temp.path()).as_deref(),
            Some(child.as_path())
        );
    }

    #[test]
    fn foreign_schemes_flags_and_missing_paths_are_not_targets() {
        let temp = TempDir::new("reject");
        let missing = temp.path().join("missing");

        assert_eq!(resolve("https://example.com", temp.path()), None);
        assert_eq!(resolve("dae://open?path=not-there", temp.path()), None);
        assert_eq!(resolve("--some-flag", temp.path()), None);
        assert_eq!(
            resolve(missing.to_string_lossy().as_ref(), temp.path()),
            None
        );
        assert_eq!(target_for_arg(OsStr::new("dae://open"), temp.path()), None);
    }

    #[test]
    fn the_target_source_names_a_deep_link() {
        let temp = TempDir::new("source");
        let target = target_for_arg(
            OsStr::new(&format!("dae://open?path={}", encoded(temp.path()))),
            temp.path(),
        )
        .expect("deep link target");

        assert_eq!(target.source, TargetSource::DeepLink);
        assert_eq!(target.path, temp.path());
    }

    #[test]
    fn a_literal_plus_in_a_query_path_is_not_a_space() {
        let temp = TempDir::new("plus");
        let directory = temp.path().join("a+b");
        std::fs::create_dir_all(&directory).expect("create plus directory");

        assert_eq!(
            resolve(
                &format!("dae://open?path={}", encoded(&directory)),
                temp.path()
            )
            .as_deref(),
            Some(directory.as_path())
        );
        assert_eq!(
            resolve(
                &format!(
                    "dae://open?path={}",
                    directory.to_string_lossy().replace('+', "%2B")
                ),
                temp.path()
            )
            .as_deref(),
            Some(directory.as_path())
        );
        // An unencoded plus must stay a plus; only percent escapes decode.
        assert_eq!(
            resolve(
                &format!("dae://open?path={}", directory.to_string_lossy()),
                temp.path()
            )
            .as_deref(),
            Some(directory.as_path())
        );
    }

    #[test]
    fn forwarded_arguments_are_resolved_once() {
        let temp = TempDir::new("forwarded");
        let child = temp.path().join("child");
        std::fs::create_dir_all(&child).expect("create child directory");

        let args = vec![
            "--flag".to_owned(),
            "child".to_owned(),
            child.to_string_lossy().into_owned(),
        ];

        let resolved = dae_qt_activation_resolve(
            &args,
            temp.path().to_string_lossy().as_ref(),
        );
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0],
            child.to_string_lossy()
        );
    }

    fn reveals(args: &[&str], base: &Path) -> Vec<serde_json::Value> {
        let list: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        parse_targets(
            dae_qt_activation_resolve_reveals(&list, base.to_string_lossy().as_ref()),
        )
    }

    fn selects(args: &[&str], base: &Path, properties: bool) -> Vec<serde_json::Value> {
        let list: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let resolved = if properties {
            dae_qt_activation_resolve_properties(&list, base.to_string_lossy().as_ref())
        } else {
            dae_qt_activation_resolve_selects(&list, base.to_string_lossy().as_ref())
        };
        parse_targets(resolved)
    }

    fn parse_targets(resolved: Vec<String>) -> Vec<serde_json::Value> {
        let mut joined = String::from("[");
        for (index, entry) in resolved.iter().enumerate() {
            if index > 0 {
                joined.push(',');
            }
            joined.push_str(entry);
        }
        joined.push(']');
        serde_json::from_str(&joined).expect("activation resolver emits a JSON array")
    }

    #[test]
    fn a_selection_targets_the_parent_even_for_a_directory() {
        let temp = TempDir::new("select-dir");
        let child = temp.path().join("child");
        std::fs::create_dir_all(&child).expect("create child directory");

        let entries = selects(&[child.to_string_lossy().as_ref()], temp.path(), false);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]["directory"],
            temp.path().to_string_lossy().as_ref()
        );
        assert_eq!(entries[0]["select"], child.to_string_lossy().as_ref());
        assert!(entries[0].get("properties").is_none());
    }

    #[test]
    fn a_properties_selection_asks_for_the_inspector() {
        let temp = TempDir::new("select-properties");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").expect("write temp file");

        let entries = selects(
            &[file.to_string_lossy().as_ref(), "missing.txt"],
            temp.path(),
            true,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["select"], file.to_string_lossy().as_ref());
        assert_eq!(entries[0]["properties"], true);
    }

    #[test]
    fn a_revealed_file_selects_its_name_in_its_parent() {
        let temp = TempDir::new("reveal-file");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").expect("write temp file");

        let entries = reveals(&[file.to_string_lossy().as_ref()], temp.path());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["directory"], temp.path().to_string_lossy().as_ref());
        assert_eq!(entries[0]["select"], file.to_string_lossy().as_ref());
    }

    #[cfg(windows)]
    #[test]
    fn a_forward_slash_reveal_matches_the_native_row_spelling() {
        let temp = TempDir::new("reveal-slashes");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").expect("write temp file");
        let slashed = file.to_string_lossy().replace('\\', "/");

        let entries = reveals(&[&slashed], temp.path());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["select"], file.to_string_lossy().as_ref());
        assert_eq!(
            entries[0]["directory"],
            temp.path().to_string_lossy().as_ref()
        );
    }

    #[test]
    fn a_revealed_directory_and_a_deep_link_select_nothing() {
        let temp = TempDir::new("reveal-dir");
        let child = temp.path().join("child");
        std::fs::create_dir_all(&child).expect("create child directory");

        let entries = reveals(
            &[
                child.to_string_lossy().as_ref(),
                &format!("dae://open?path={}", encoded(temp.path())),
                &format!("dae://open?path={}", encoded(&child)),
            ],
            temp.path(),
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["directory"], child.to_string_lossy().as_ref());
        assert_eq!(entries[1]["directory"], temp.path().to_string_lossy().as_ref());
        for entry in &entries {
            assert_eq!(entry["select"], "");
        }
    }

    #[test]
    fn reveal_resolves_relative_paths_and_drops_missing_and_duplicates() {
        let temp = TempDir::new("reveal-mixed");
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").expect("write temp file");

        let entries = reveals(
            &[
                "notes.txt",
                file.to_string_lossy().as_ref(),
                "missing.txt",
                "--flag",
            ],
            temp.path(),
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["select"], file.to_string_lossy().as_ref());
    }

    #[cfg(windows)]
    #[test]
    fn windows_trailing_dot_segment_normalizes_drives_and_folders() {
        assert_eq!(
            strip_trailing_dot_segment(PathBuf::from(r"C:\.")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            strip_trailing_dot_segment(PathBuf::from(r"C:\\.")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            strip_trailing_dot_segment(PathBuf::from(r"C:\Users\Demo\.")),
            PathBuf::from(r"C:\Users\Demo")
        );
        assert_eq!(
            strip_trailing_dot_segment(PathBuf::from(r"\\server\share\.")),
            PathBuf::from(r"\\server\share")
        );
        assert_eq!(
            strip_trailing_dot_segment(PathBuf::from(r"C:\Users\Demo\..")),
            PathBuf::from(r"C:\Users\Demo\..")
        );
    }

    #[test]
    fn the_registry_command_quotes_the_executable() {
        assert_eq!(
            url_open_command(Path::new(r"C:\Program Files\Dae\dae.exe")),
            r#""C:\Program Files\Dae\dae.exe" "%1""#
        );
        assert_eq!(
            default_icon_value(Path::new(r"C:\Dae\dae.exe")),
            r#""C:\Dae\dae.exe",0"#
        );
    }
}
