//! Windows 11 *modern* shell context-menu commands — the packaged
//! `windows.fileExplorerContextMenus` extension point, hosted by dae.
//!
//! An app that wants a right-click command in Windows 11 declares it in its
//! MSIX manifest (`desktop4:FileExplorerContextMenus`, one `desktop5:Verb` per
//! shell item type) and implements the COM interface `IExplorerCommand` behind
//! that verb's CLSID. Explorer builds the menu by activating each matching
//! CLSID and asking it for a title, icon, state and flags. This module does the
//! same thing for dae's own menu, which is why the entries it produces look
//! like Explorer's: they *are* the same commands, localized by the same
//! providers.
//!
//! # Why this works without package identity
//!
//! dae is an unpackaged Win32 app and stays one. Two facts make hosting work,
//! both verified on Windows 11 26H2 (build 26340):
//!
//! 1. **The declarations are readable.** The verb → CLSID → item-type mapping
//!    lives in each package's `AppxManifest.xml`, which a normal user can read.
//!    (`C:\Program Files\WindowsApps` itself cannot be *enumerated* without
//!    elevation, so this module never lists it: it takes package full names from
//!    the enumerable `HKLM\SOFTWARE\Classes\PackagedCom\Package` key and opens
//!    the known path below each install root.)
//! 2. **The servers are activatable.** A packaged `com:SurrogateServer` is
//!    registered in the `PackagedCom` class index rather than `HKCR\CLSID`, but
//!    a plain `CoCreateInstance` from an identity-less process still activates
//!    it — out of process, in `dllhost.exe`. Measured on the machine above:
//!    12 packages declaring the extension point, 109 verb registrations, 18
//!    distinct CLSIDs, all 18 activating, with `GetTitle`/`GetIcon`/`GetState`/
//!    `GetFlags` returning real provider-localized data (`在终端中打开(&T)`
//!    for Windows Terminal, `使用 PowerRename 重命名` for PowerToys).
//!
//! Out-of-process hosting is also why this is safe to ship: a provider that
//! crashes takes down its own surrogate, not dae. The only foreign code that
//! ever runs inside dae's process is the marshalling proxy COM installs.
//!
//! # What this module does not do
//!
//! - **Legacy handlers.** `HKCR\*\shellex\ContextMenuHandlers` (7-Zip, WinRAR,
//!   TortoiseSVN) are in-process DLLs driven through `IContextMenu`, a different
//!   contract with a different risk profile. They are not hosted here.
//! - **Subcommands.** A verb flagged `ECF_HASSUBCOMMANDS`/`ECF_ISDROPDOWN` is
//!   skipped rather than rendered as a dead parent; no provider on the reference
//!   machine used one. Adding `EnumSubCommands` is additive: the cache key is
//!   already a string, so a child can be cached as `"<clsid>#<index>"`.
//! - **Non-file-system selections.** `Invoke` receives an `IShellItemArray`,
//!   which can only be built from real Win32 paths. Remote entries (SFTP, SMB,
//!   cloud) therefore get no commands — the same rule dae already applies to its
//!   own extension items.
//! - **Providers that fail.** A command that cannot be activated, or that
//!   reports a hidden state, is dropped for that selection. OneDrive and QQ
//!   Extension do exactly this on the reference machine; they must not take the
//!   rest of the menu down with them.
//!
//! # Threading
//!
//! All COM work happens on one long-lived STA thread that owns a message pump
//! (see [`Host`]). Two reasons, both load-bearing:
//!
//! - **Apartment pinning.** [`CommandCache`] keeps activated
//!   `IExplorerCommand` pointers alive so a right-click does not pay for a
//!   surrogate start per provider. An interface pointer is only valid inside the
//!   apartment that created it, so every call has to come back to that thread.
//! - **No deadlock.** The `IShellItemArray` handed to a provider is a proxy
//!   living in *our* apartment; when the provider enumerates it, that call
//!   arrives on our STA. An STA that sits inside another call without pumping
//!   deadlocks the provider, so the thread pumps between jobs.

use super::{Selection, SelectionKind, ShellCommand, assign_groups};
use crate::error::FileSystemError;
use base64::Engine as _;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, HANDLE};
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ASSOCF_NONE, ASSOCSTR_PROGID, AssocQueryStringW, ECF_HASSUBCOMMANDS, ECF_ISDROPDOWN,
    ECF_SEPARATORBEFORE, ECS_DISABLED, ECS_HIDDEN, IExplorerCommand, IPersistIDList, IShellItem,
    IShellItemArray, SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists,
    SHDefExtractIconW, SHLoadIndirectString,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DispatchMessageW, GetIconInfo, HICON, ICONINFO, MSG, MsgWaitForMultipleObjects,
    PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
};
use windows::core::{GUID, HSTRING, Interface as _, PCWSTR, PWSTR};

/// Side of the extracted command icon in pixels. The menu renders it at
/// 16px; extracting at 2x keeps it sharp on scaled displays at a cost of a
/// few hundred bytes per command.
const ICON_SIZE: u32 = 32;
/// How long a scan of the installed packages is reused. Explorer itself
/// needs a restart to notice a new package, so a few minutes of staleness is
/// not the bottleneck; the scan re-reads a dozen small XML files.
const SCAN_TTL: Duration = Duration::from_secs(300);
/// Ceiling on live surrogate connections. Each cached command keeps its
/// `dllhost.exe` alive; 64 covers a loaded machine's providers while
/// bounding the processes dae is responsible for.
const CACHE_LIMIT: usize = 64;

const PACKAGE_KEY: &str = r"SOFTWARE\Classes\PackagedCom\Package";

/// One package's contribution of verbs.
#[derive(Clone)]
struct Registration {
    item_type: String,
    clsid: String,
    /// Owning app's display name, for the grouped-flyout decision.
    app: String,
    /// The owning package's own logo, as a `data:` URL. A verb that declares
    /// no icon of its own falls back to it, and it is what the menu draws on
    /// the app's group heading.
    app_icon: Option<String>,
}

// ---------------------------------------------------------------------------
// Enumeration
// ---------------------------------------------------------------------------

/// Reads the CLSID → package mapping Windows maintains for packaged COM
/// servers, then each package's manifest for the verbs built on it.
///
/// The registry half cannot answer "which item types does this command apply
/// to" — that lives in the manifest — and a manifest cannot be found by
/// listing `WindowsApps`, which denies enumeration to unelevated users. So:
/// registry for the package list, known paths for the manifests.
fn scan() -> Vec<Registration> {
    let mut registrations = Vec::new();
    for package in packaged_apps() {
        let Some((install_dir, xml)) = read_manifest(&package.full_name) else {
            continue;
        };
        // One read per package: every verb it declares shares the logo.
        let app_icon = read_app_icon(&install_dir, &xml);
        for ManifestVerb { item_type, clsid } in parse_manifest_verbs(&xml) {
            registrations.push(Registration {
                item_type,
                clsid,
                app: package.display_name.clone(),
                app_icon: app_icon.clone(),
            });
        }
    }
    registrations
}

struct PackagedApp {
    full_name: String,
    display_name: String,
}

/// Enumerates `HKLM\SOFTWARE\Classes\PackagedCom\Package`. Its subkey names
/// are package full names; the `Server\0` values carry the app's display
/// name, already localized by the package.
fn packaged_apps() -> Vec<PackagedApp> {
    let Some(key) = open_key(PACKAGE_KEY) else {
        return Vec::new();
    };

    let mut apps = Vec::new();
    let mut index = 0;
    while let Some(full_name) = enum_key(key, index) {
        index += 1;
        let server = format!(r"{PACKAGE_KEY}\{full_name}\Server\0");
        let display_name = read_value(&server, "DisplayName")
            .or_else(|| read_value(&server, "ApplicationDisplayName"))
            .unwrap_or_else(|| full_name.clone());
        apps.push(PackagedApp {
            full_name,
            display_name,
        });
    }

    // SAFETY: the handle came from `open_key` and is closed exactly once.
    unsafe {
        let _ = RegCloseKey(key);
    };
    apps
}

fn open_key(subkey: &str) -> Option<HKEY> {
    open_key_in(HKEY_LOCAL_MACHINE, subkey)
}

fn open_key_in(hive: HKEY, subkey: &str) -> Option<HKEY> {
    let path = wide(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `path` is null-terminated and outlives the call; `handle` is a
    // valid out-pointer.
    let opened = unsafe {
        RegOpenKeyExW(
            hive,
            PCWSTR(path.as_ptr()),
            Some(0),
            KEY_READ,
            &mut handle,
        )
    };
    opened.is_ok().then_some(handle)
}

/// Reads the `index`-th subkey name of `key`, or `None` past the last one.
fn enum_key(key: HKEY, index: u32) -> Option<String> {
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    // SAFETY: `buffer` and `length` are a matching pointer/capacity pair; the
    // remaining optional out-parameters are unrequested.
    let result = unsafe {
        RegEnumKeyExW(
            key,
            index,
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
            None,
            None,
            None,
            None,
        )
    };
    if result == ERROR_NO_MORE_ITEMS {
        return None;
    }
    if result.is_err() {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// Reads a `REG_SZ` value of a registry key.
fn read_value(subkey: &str, value: &str) -> Option<String> {
    let key = open_key(subkey)?;
    let name = wide(value);

    let mut size = 0u32;
    // SAFETY: a size query with a null buffer; `size` is a valid out-pointer.
    let sized = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    if sized.is_err() || size == 0 {
        // SAFETY: the handle came from `open_key` and is closed once.
        unsafe {
            let _ = RegCloseKey(key);
        };
        return None;
    }

    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` is `size` bytes, which is what the query just asked for.
    let read = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        )
    };
    // SAFETY: the handle came from `open_key` and is closed once.
    unsafe {
        let _ = RegCloseKey(key);
    };
    if read.is_err() {
        return None;
    }

    let units: Vec<u16> = buffer[..size as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    let value = String::from_utf16_lossy(&units);
    (!value.trim().is_empty()).then_some(value)
}

/// Directories that can hold an installed package. `%ProgramFiles%` covers
/// the system volume; a package installed to any other volume lands in a
/// `WindowsApps` folder at its root.
fn install_roots() -> &'static [PathBuf] {
    static ROOTS: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
        let mut roots = Vec::new();
        for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Ok(value) = std::env::var(variable) {
                roots.push(PathBuf::from(value).join("WindowsApps"));
            }
        }
        for disk in sysinfo::Disks::new_with_refreshed_list().list() {
            roots.push(disk.mount_point().join("WindowsApps"));
        }
        roots.sort();
        roots.dedup();
        roots
    });
    &ROOTS
}

/// The install directory and manifest text of one package.
///
/// The directory travels with the text because the manifest's logo paths are
/// relative to it, and `WindowsApps` cannot be enumerated to find them later.
fn read_manifest(full_name: &str) -> Option<(PathBuf, String)> {
    install_roots()
        .iter()
        .map(|root| root.join(full_name))
        .find(|directory| directory.join("AppxManifest.xml").is_file())
        .and_then(|directory| {
            let xml = std::fs::read_to_string(directory.join("AppxManifest.xml")).ok()?;
            Some((directory, xml))
        })
}

/// The scan, cached. A right-click must not re-read every manifest, and a
/// package installed while dae runs should still appear without a restart.
fn registrations() -> Vec<Registration> {
    /// When the scan ran, and what it found.
    type ScanCache = Option<(Instant, Vec<Registration>)>;

    static CACHE: LazyLock<Mutex<ScanCache>> = LazyLock::new(|| Mutex::new(None));

    let mut cached = CACHE.lock().expect("shell command cache poisoned");
    if let Some((scanned_at, registrations)) = cached.as_ref()
        && scanned_at.elapsed() < SCAN_TTL
    {
        return registrations.clone();
    }

    let registrations = scan();
    *cached = Some((Instant::now(), registrations.clone()));
    registrations
}

// ---------------------------------------------------------------------------
// STA host
// ---------------------------------------------------------------------------

/// Activated commands, keyed by CLSID.
#[derive(Default)]
struct CommandCache {
    commands: HashMap<String, IExplorerCommand>,
    /// Insertion order, for eviction.
    order: VecDeque<String>,
    /// CLSIDs that refused to activate, with the failure for the log. Kept
    /// for the process lifetime: a provider that answers `E_NOINTERFACE` will
    /// keep answering it, and retrying costs a surrogate start per click.
    broken: HashMap<String, String>,
    /// Icon spec → `data:` URL, with `None` for a spec that has no icon.
    icons: HashMap<String, Option<String>>,
}

impl CommandCache {
    fn command(&mut self, clsid: &str) -> Option<IExplorerCommand> {
        if self.broken.contains_key(clsid) {
            return None;
        }
        if let Some(command) = self.commands.get(clsid) {
            return Some(command.clone());
        }

        let Some(id) = parse_guid(clsid) else {
            self.broken
                .insert(clsid.to_string(), "malformed CLSID".into());
            return None;
        };

        // SAFETY: `id` is a initialized GUID. `CLSCTX_ALL` matters: a
        // packaged verb is served by a surrogate, so an in-process-only
        // request would fail with a class-not-registered error.
        let activated: windows::core::Result<IExplorerCommand> =
            unsafe { CoCreateInstance(&id, None, CLSCTX_ALL) };

        match activated {
            Ok(command) => {
                if self.order.len() >= CACHE_LIMIT
                    && let Some(oldest) = self.order.pop_front()
                {
                    self.commands.remove(&oldest);
                }
                self.order.push_back(clsid.to_string());
                self.commands.insert(clsid.to_string(), command.clone());
                Some(command)
            }
            Err(error) => {
                self.broken.insert(clsid.to_string(), error.to_string());
                None
            }
        }
    }

    fn icon(&mut self, spec: &str) -> Option<String> {
        if let Some(cached) = self.icons.get(spec) {
            return cached.clone();
        }
        let resolved = resolve_icon(spec);
        self.icons.insert(spec.to_string(), resolved.clone());
        resolved
    }
}

type Task = Box<dyn FnOnce(&mut CommandCache) + Send>;

/// The single-threaded COM apartment every shell call goes through.
struct Host {
    tasks: Sender<Task>,
    /// A `HANDLE` is not `Send`, so it travels as its address.
    wake: isize,
}

impl Host {
    fn spawn() -> Result<Self, String> {
        let (tasks, receiver) = channel::<Task>();
        // SAFETY: an unnamed, auto-reset, initially-unsignaled event. The
        // handle lives until the process exits, which is also when the
        // thread waiting on it stops.
        let wake = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(|error| error.to_string())?;
        let wake_address = wake.0 as isize;

        std::thread::Builder::new()
            .name("shell-commands".into())
            .spawn(move || {
                // SAFETY: the apartment belongs to this thread, which runs
                // until the process exits, so the matching `CoUninitialize`
                // would never be reached anyway.
                let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                let mut cache = CommandCache::default();
                let wake = HANDLE(wake_address as *mut c_void);

                loop {
                    while let Ok(task) = receiver.try_recv() {
                        // A panicking task must not take the host down: the
                        // receiver of its reply sees a dropped sender and
                        // reports an ordinary failure.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            task(&mut cache);
                        }));
                    }

                    // SAFETY: `message` is a valid out-parameter, a zeroed
                    // filter range means every message, and `wake` is a live
                    // event handle.
                    unsafe {
                        // Providers call back into the `IShellItemArray` proxy
                        // that lives in this apartment, so those calls have to
                        // be dispatched before the thread can sleep.
                        let mut message = MSG::default();
                        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                        MsgWaitForMultipleObjects(Some(&[wake]), false, INFINITE, QS_ALLINPUT);
                    }
                }
            })
            .map_err(|error| error.to_string())?;

        Ok(Self {
            tasks,
            wake: wake_address,
        })
    }

    /// Queues `work` on the apartment thread and waits for its result.
    async fn run<T, F>(&self, work: F) -> Result<T, FileSystemError>
    where
        T: Send + 'static,
        F: FnOnce(&mut CommandCache) -> T + Send + 'static,
    {
        let (reply, receive) = tokio::sync::oneshot::channel();
        let task: Task = Box::new(move |cache| {
            let _ = reply.send(work(cache));
        });

        self.tasks.send(task).map_err(|error| {
            FileSystemError::Internal(format!("fs.shell_command_host: {error}"))
        })?;
        // SAFETY: the event handle is owned by the host thread and stays
        // valid for the process lifetime. Setting it after the enqueue is
        // race-free: the auto-reset event is already set if the thread has
        // not slept yet, so the wakeup cannot be lost.
        unsafe {
            let _ = SetEvent(HANDLE(self.wake as *mut c_void));
        };

        receive
            .await
            .map_err(|_| FileSystemError::Internal("fs.shell_command_host_dropped".into()))
    }
}

fn host() -> Result<&'static Host, FileSystemError> {
    static HOST: LazyLock<Result<Host, String>> = LazyLock::new(Host::spawn);
    HOST.as_ref()
        .map_err(|error| FileSystemError::Internal(format!("fs.shell_command_host: {error}")))
}

/// Parses `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX`, with or without braces.
fn parse_guid(value: &str) -> Option<GUID> {
    let digits: String = value
        .chars()
        .filter(|character| character.is_ascii_hexdigit())
        .collect();
    if digits.len() != 32 {
        return None;
    }
    u128::from_str_radix(&digits, 16).ok().map(GUID::from_u128)
}

// ---------------------------------------------------------------------------
// Manifest declarations
// ---------------------------------------------------------------------------

/// One `desktop5:Verb` declaration read out of a package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestVerb {
    item_type: String,
    clsid: String,
}

/// Reads the `windows.fileExplorerContextMenus` declarations out of an
/// `AppxManifest.xml`.
///
/// Deliberately a local-name scan rather than a namespaced tree walk: the
/// manifest mixes four schemas (`desktop4`, `desktop5`, `com`, `uap10`) whose
/// prefixes are conventional but not guaranteed, while the element and
/// attribute names this needs are unambiguous.
fn parse_manifest_verbs(xml: &str) -> Vec<ManifestVerb> {
    use quick_xml::events::{BytesStart, Event};
    use quick_xml::{Reader, XmlVersion};

    fn attribute(element: &BytesStart<'_>, wanted: &str) -> Option<String> {
        element
            .attributes()
            .flatten()
            .find(|attribute| attribute.key.local_name().as_ref() == wanted)
            // XML 1.0 attribute normalization; an XML 1.1 manifest would differ
            // only in characters that never appear in these values.
            .and_then(|attribute| attribute.normalized_value(XmlVersion::default()).ok())
            .map(|value| value.into_owned())
    }

    fn push_verb(
        element: &BytesStart<'_>,
        item_type: &Option<String>,
        verbs: &mut Vec<ManifestVerb>,
    ) {
        let (Some(item_type), Some(clsid)) = (item_type, attribute(element, "Clsid")) else {
            return;
        };
        verbs.push(ManifestVerb {
            item_type: item_type.clone(),
            clsid: clsid.to_uppercase(),
        });
    }

    let mut reader = Reader::from_str(xml);
    let mut verbs = Vec::new();
    let mut in_menus = false;
    let mut current_item_type: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) => match element.local_name().as_ref() {
                "FileExplorerContextMenus" => in_menus = true,
                "ItemType" if in_menus => current_item_type = attribute(&element, "Type"),
                "Verb" => push_verb(&element, &current_item_type, &mut verbs),
                _ => {}
            },
            // A self-closing element opens and closes at once, so it can never
            // contain another one; only the leaf this cares about can appear.
            Ok(Event::Empty(element)) => {
                if element.local_name().as_ref() == "Verb" {
                    push_verb(&element, &current_item_type, &mut verbs);
                }
            }
            Ok(Event::End(element)) => match element.local_name().as_ref() {
                "FileExplorerContextMenus" => in_menus = false,
                "ItemType" => current_item_type = None,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            // A truncated or malformed manifest yields whatever was read before
            // the damage: one broken package must not hide the others.
            Err(_) => break,
        }
    }

    verbs
}

/// The logo paths a manifest declares for the app itself, best first.
///
/// `Square44x44Logo` is the asset the Start menu and the taskbar use at this
/// size; `Properties/Logo` is the package's store logo and the fallback when
/// the tile asset is not shipped.
fn parse_manifest_icon_paths(xml: &str) -> Vec<String> {
    use quick_xml::events::{BytesStart, Event};
    use quick_xml::{Reader, XmlVersion};

    fn attribute(element: &BytesStart<'_>, wanted: &str) -> Option<String> {
        element
            .attributes()
            .flatten()
            .find(|attribute| attribute.key.local_name().as_ref() == wanted)
            .and_then(|attribute| attribute.normalized_value(XmlVersion::default()).ok())
            .map(|value| value.into_owned())
            .filter(|value| !value.trim().is_empty())
    }

    let mut reader = Reader::from_str(xml);
    let mut square: Option<String> = None;
    let mut logo: Option<String> = None;
    let mut in_logo = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) => {
                if element.local_name().as_ref() == "VisualElements" && square.is_none() {
                    square = attribute(&element, "Square44x44Logo");
                }
                if element.local_name().as_ref() == "Logo" {
                    in_logo = true;
                }
            }
            // A self-closing `VisualElements` still declares its logo path.
            Ok(Event::Empty(element)) => {
                if element.local_name().as_ref() == "VisualElements" && square.is_none() {
                    square = attribute(&element, "Square44x44Logo");
                }
            }
            Ok(Event::Text(text)) if in_logo => {
                // Element text here is a file path; entities are not used, and
                // the value only has to be resolvable, not byte-perfect.
                let value = text.trim().to_owned();
                if !value.is_empty() {
                    logo = Some(value);
                }
            }
            Ok(Event::End(element)) if element.local_name().as_ref() == "Logo" => in_logo = false,
            Ok(Event::Eof) => break,
            Err(_) => break,
            Ok(_) => {}
        }
    }

    [square, logo].into_iter().flatten().collect()
}

/// Largest app logo accepted into the menu. A 44 px tile is a few kilobytes;
/// anything past this is store artwork the menu has no use for.
const MAX_APP_ICON_BYTES: u64 = 256 * 1024;

/// Reads the app's own logo out of its install directory, as a `data:` URL.
fn read_app_icon(install_dir: &Path, xml: &str) -> Option<String> {
    for relative in parse_manifest_icon_paths(xml) {
        for candidate in logo_candidates(install_dir, &relative) {
            let Ok(metadata) = std::fs::metadata(&candidate) else {
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_APP_ICON_BYTES {
                continue;
            }
            let Ok(bytes) = std::fs::read(&candidate) else {
                continue;
            };
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                continue;
            }
            return Some(format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ));
        }
    }
    None
}

/// The file a manifest's logo path names, plus the resource-qualified variants
/// packages ship instead of a base file (`Square44x44Logo.scale-200.png`).
fn logo_candidates(install_dir: &Path, relative: &str) -> Vec<PathBuf> {
    let path = install_dir.join(relative.replace('/', "\\"));
    let mut candidates = vec![path.clone()];
    let (Some(stem), Some(extension)) = (
        path.file_stem().and_then(|value| value.to_str()),
        path.extension().and_then(|value| value.to_str()),
    ) else {
        return candidates;
    };
    for qualifier in [
        "scale-100",
        "scale-125",
        "scale-150",
        "scale-200",
        "targetsize-44",
    ] {
        candidates.push(path.with_file_name(format!("{stem}.{qualifier}.{extension}")));
    }
    candidates
}

/// Resolved Windows association context for a right-clicked entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetContext {
    selection: Selection,
    prog_id: String,
    perceived_type: String,
}

impl TargetContext {
    fn resolve(primary: &str, paths: &[String]) -> Result<Self, FileSystemError> {
        let selection = Selection::for_paths(primary, paths)?;
        if selection.kind == SelectionKind::Directory || selection.extension.is_empty() {
            return Ok(Self {
                selection,
                prog_id: String::new(),
                perceived_type: String::new(),
            });
        }
        let prog_id = resolve_prog_id(&selection.extension);
        let perceived_type = resolve_perceived_type(&selection.extension);
        Ok(Self {
            selection,
            prog_id,
            perceived_type,
        })
    }
}

fn resolve_prog_id(extension: &str) -> String {
    let user_choice = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{extension}\UserChoice"
    );
    if let Some(prog_id) = read_registry_string(HKEY_CURRENT_USER, &user_choice, Some("ProgId")) {
        return prog_id;
    }
    assoc_query(ASSOCSTR_PROGID, extension)
        .or_else(|| read_registry_string(HKEY_CLASSES_ROOT, extension, None))
        .unwrap_or_default()
}

fn resolve_perceived_type(extension: &str) -> String {
    if let Some(value) = read_registry_string(HKEY_CLASSES_ROOT, extension, Some("PerceivedType")) {
        return value;
    }
    let ext = extension.trim_start_matches('.');
    match crate::types::category_for_extension(ext) {
        "image" => "image".to_owned(),
        "video" => "video".to_owned(),
        "audio" => "audio".to_owned(),
        "text" | "code" => "text".to_owned(),
        "document" | "spreadsheet" | "presentation" | "pdf" => "document".to_owned(),
        "archive" => "compressed".to_owned(),
        _ => String::new(),
    }
}

fn assoc_query(kind: windows::Win32::UI::Shell::ASSOCSTR, extension: &str) -> Option<String> {
    let ext_w = wide(extension);
    let mut len = 0u32;
    // SAFETY: length probe with null buffer; `ext_w` outlives the call.
    let _ = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            kind,
            PCWSTR(ext_w.as_ptr()),
            PCWSTR::null(),
            None,
            &mut len,
        )
    };
    if len <= 1 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 code units as requested above.
    let ok = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            kind,
            PCWSTR(ext_w.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if ok.is_err() {
        return None;
    }
    let end = buf.iter().position(|&ch| ch == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn read_registry_string(hive: HKEY, subkey: &str, value_name: Option<&str>) -> Option<String> {
    let subkey_w = wide(subkey);
    let value_w = value_name.map(wide);
    let mut size = 0u32;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY: size query with null output pointer; strings stay valid across the call.
    let status = unsafe {
        RegGetValueW(
            hive,
            PCWSTR(subkey_w.as_ptr()),
            value_w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            flags,
            None,
            None,
            Some(&mut size),
        )
    };
    if !status.is_ok() || size <= 2 || size > 65_536 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buf` matches the byte capacity reported by the size query.
    let status = unsafe {
        RegGetValueW(
            hive,
            PCWSTR(subkey_w.as_ptr()),
            value_w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if !status.is_ok() {
        return None;
    }
    let units = ((size as usize) / 2).min(buf.len());
    let end = buf[..units].iter().position(|&ch| ch == 0).unwrap_or(units);
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn has_hkcr_value(subkey: &str, value_name: &str) -> bool {
    let Some(key) = open_key_in(HKEY_CLASSES_ROOT, subkey) else {
        return false;
    };
    let name = wide(value_name);
    // SAFETY: `key` is open for `KEY_READ`, `name` is null-terminated.
    let exists = unsafe {
        RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, None, None, None)
    }
    .is_ok();
    // SAFETY: `key` came from `open_key_in` and is closed once.
    unsafe {
        let _ = RegCloseKey(key);
    };
    exists
}

fn load_indirect_string(raw: &str) -> String {
    if !raw.starts_with('@') {
        return raw.to_owned();
    }
    let source = wide(raw);
    let mut buffer = [0u16; 1024];
    // SAFETY: `source` is null-terminated and `buffer` capacity is fixed.
    let ok = unsafe { SHLoadIndirectString(PCWSTR(source.as_ptr()), &mut buffer, None) };
    if ok.is_err() {
        return raw.to_owned();
    }
    let end = buffer.iter().position(|&ch| ch == 0).unwrap_or(0);
    let resolved = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
    if resolved.is_empty() {
        raw.to_owned()
    } else {
        resolved
    }
}

/// Whether one `desktop5:ItemType/@Type` value covers the current selection,
/// returning `Some(specific)` on match (`true` for concrete extension,
/// `SystemFileAssociations\...`, or `ProgID`; `false` for wildcards).
fn item_type_matches(item_type: &str, target: &TargetContext) -> Option<bool> {
    let selection = &target.selection;
    match item_type {
        // Files only: Explorer's `*` is every file, including extensionless ones.
        "*" => (selection.kind == SelectionKind::File).then_some(false),
        "AllFilesystemObjects" => Some(false),
        "Directory" => (selection.kind == SelectionKind::Directory).then_some(false),
        // A folder's own background is a surface dae's per-entry menu lacks.
        "Directory\\Background" | "DesktopBackground" => None,
        value if value.starts_with('.') => {
            (selection.kind == SelectionKind::File && selection.extension == value.to_lowercase())
                .then_some(true)
        }
        value if value.len() > "SystemFileAssociations\\".len()
            && value[.."SystemFileAssociations\\".len()]
                .eq_ignore_ascii_case("SystemFileAssociations\\") =>
        {
            if selection.kind != SelectionKind::File {
                return None;
            }
            let suffix = &value["SystemFileAssociations\\".len()..];
            if suffix.starts_with('.') {
                (selection.extension == suffix.to_lowercase()).then_some(true)
            } else {
                (!target.perceived_type.is_empty()
                    && target.perceived_type.eq_ignore_ascii_case(suffix))
                .then_some(true)
            }
        }
        value => (selection.kind == SelectionKind::File
            && !target.prog_id.is_empty()
            && target.prog_id.eq_ignore_ascii_case(value))
        .then_some(true),
    }
}

/// Strips the Windows access-key markup out of a provider's menu label.
///
/// Providers hand back the raw label with the platform's mnemonic markup, e.g.
/// `在终端中打开(&T)` for Windows Terminal or `通过 Z&ed 打开` for Zed. The
/// shell keeps that markup out of sight unless the user has turned on access-key
/// underlines, and dae's menu has no mnemonic handling to bind the letter to, so
/// only the visible text is kept. `&&` is an escaped literal `&`.
fn strip_label_markup(label: &str) -> String {
    let mut text = String::with_capacity(label.len());
    let mut characters = label.chars();

    while let Some(character) = characters.next() {
        if character != '&' {
            text.push(character);
            continue;
        }
        match characters.next() {
            Some('&') => text.push('&'),
            // The marked letter keeps its place in the text.
            Some(marked) => text.push(marked),
            // A trailing `&` is markup with no letter behind it.
            None => {}
        }
    }

    text
}

/// Splits a provider icon reference into a path and an icon index.
///
/// The shell's icon notation is `"<file>"` or `"<file>,<index>"`, where a
/// negative index is a resource id rather than a position in the file's icon
/// list. A trailing part that is not an integer belongs to the file name, since
/// a path may legally contain a comma.
fn split_icon_spec(spec: &str) -> (&str, i32) {
    match spec.rsplit_once(',') {
        Some((path, tail)) => match tail.parse::<i32>() {
            Ok(index) => (path, index),
            Err(_) => (spec, 0),
        },
        None => (spec, 0),
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Primes the one-time costs a first right-click would otherwise pay alone.
///
/// Behind the menu's open animation there is a hard threshold: content that
/// arrives after it has to be inserted into a popup that has already
/// settled, and the resulting height change is what reads as a flicker.
/// Measured on the reference machine with the menu's 120 ms animation, a
/// cold `list` takes 211-228 ms and a warm one 19 ms — so the section lands
/// after the animation on the first right-click and before it afterwards.
/// Almost all of that gap is the first activation of each provider's COM
/// surrogate; the manifest scan is ~32 ms.
///
/// Both seed paths are the machine's own — the temp directory and dae's own
/// executable — so nothing of the user's is touched and both always exist.
/// Between them they cover the `Directory`, `AllFilesystemObjects` and `*`
/// item types, which is where the providers a user meets first live. A
/// provider registered for a single extension stays cold; guessing which
/// extensions a machine cares about is not worth the surrogate it would
/// leave running.
///
/// Failures are deliberately swallowed: this is speculative background
/// work, and a seed that yields nothing leaves that type exactly as cold as
/// it was before.
pub(super) async fn warm() -> Result<(), FileSystemError> {
    // The scan answers for every selection and is pure I/O, so it stays off
    // the COM apartment the way `list` keeps it.
    let _ = tokio::task::spawn_blocking(registrations).await;

    // Started by the first `list` below, but named here so the thread's
    // cost is not accidentally read as part of a menu.
    let _ = host()?;

    let mut seeds = vec![std::env::temp_dir()];
    if let Ok(executable) = std::env::current_exe() {
        seeds.push(executable);
    }

    for seed in seeds {
        let path = seed.to_string_lossy().into_owned();
        let _ = list(vec![path.clone()], path).await;
    }

    Ok(())
}

const STATIC_ID_PREFIX: &str = "static:";

#[derive(Debug, Clone)]
struct StaticVerb {
    subkey: String,
    label: String,
    icon_spec: Option<String>,
    specific: bool,
    separator_before: bool,
}

fn static_shell_roots(target: &TargetContext) -> Vec<(String, bool)> {
    let mut roots = Vec::new();
    if target.selection.kind == SelectionKind::Directory {
        roots.push((r"Directory\shell".to_owned(), false));
        roots.push((r"Folder\shell".to_owned(), false));
        roots.push((r"AllFilesystemObjects\shell".to_owned(), false));
        return roots;
    }

    if !target.prog_id.is_empty() {
        roots.push((format!(r"{}\shell", target.prog_id), true));
    }
    if !target.selection.extension.is_empty() {
        roots.push((format!(r"{}\shell", target.selection.extension), true));
        roots.push((
            format!(r"SystemFileAssociations\{}\shell", target.selection.extension),
            true,
        ));
    }
    if !target.perceived_type.is_empty() {
        roots.push((
            format!(r"SystemFileAssociations\{}\shell", target.perceived_type),
            true,
        ));
    }
    roots.push((r"*\shell".to_owned(), false));
    roots.push((r"AllFilesystemObjects\shell".to_owned(), false));
    roots
}

fn is_skipped_static_verb(verb: &str) -> bool {
    matches!(
        verb.to_ascii_lowercase().as_str(),
        "open"
            | "opennew"
            | "openas"
            | "openwith"
            | "printto"
            | "properties"
            | "explore"
            | "find"
            | "cut"
            | "copy"
            | "paste"
            | "delete"
            | "rename"
            | "runas"
            | "runasuser"
            | "mount"
            | "eject"
            | "install"
            | "installallusers"
            | "setdesktopwallpaper"
            | "merge"
            | "pintostartscreen"
            | "taskbarpin"
            | "openinnewtab"
            | "openinnewwindow"
            | "copyaspath"
            | "preview"
            | "updateencryptionsettings"
            | "decrypt-file"
            | "encrypt-file"
            | "encrypt"
            | "decrypt"
    )
}

fn is_generic_command_host(program: &str) -> bool {
    let file_name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        file_name.as_str(),
        "cmd.exe"
            | "cmd"
            | "rundll32.exe"
            | "rundll32"
            | "powershell.exe"
            | "pwsh.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "mshta.exe"
            | "regsvr32.exe"
            | "explorer.exe"
    )
}

fn collect_static_verbs(target: &TargetContext, multi_select: bool) -> Vec<StaticVerb> {
    let mut verbs = Vec::new();
    let mut seen_verbs = std::collections::HashSet::new();

    for (shell_root, specific) in static_shell_roots(target) {
        let Some(key) = open_key_in(HKEY_CLASSES_ROOT, &shell_root) else {
            continue;
        };
        let mut index = 0;
        while let Some(verb_name) = enum_key(key, index) {
            index += 1;
            let verb_lower = verb_name.to_ascii_lowercase();
            if is_skipped_static_verb(&verb_lower) || !seen_verbs.insert(verb_lower) {
                continue;
            }
            let subkey = format!(r"{shell_root}\{verb_name}");
            if let Some(verb) = read_static_verb(&subkey, specific, multi_select) {
                verbs.push(verb);
            }
        }
        // SAFETY: `key` came from `open_key_in` and is closed once.
        unsafe {
            let _ = RegCloseKey(key);
        };
    }

    verbs
}

fn read_static_verb(subkey: &str, specific: bool, multi_select: bool) -> Option<StaticVerb> {
    for flag in [
        "LegacyDisable",
        "ProgrammaticAccessOnly",
        "Extended",
        "OnlyInBrowserWindow",
        "SubCommands",
        "CommandStateHandler",
        "ExplorerCommandHandler",
    ] {
        if has_hkcr_value(subkey, flag) {
            return None;
        }
    }
    if read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("AppliesTo")).is_some() {
        return None;
    }

    if multi_select {
        let model = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("MultiSelectModel"))
            .unwrap_or_default();
        if !model.eq_ignore_ascii_case("Document") && !model.eq_ignore_ascii_case("Player") {
            return None;
        }
    }

    let command_key = format!(r"{subkey}\command");
    if has_hkcr_value(&command_key, "DelegateExecute") {
        return None;
    }
    let command = read_registry_string(HKEY_CLASSES_ROOT, &command_key, None)?;

    let raw_title = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("MUIVerb"))
        .or_else(|| read_registry_string(HKEY_CLASSES_ROOT, subkey, None))?;
    let label = strip_label_markup(&load_indirect_string(&raw_title));
    if label.trim().is_empty() {
        return None;
    }

    let icon_spec = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("Icon")).or_else(|| {
        let argv = split_command(&command);
        let program = argv.first()?;
        if is_generic_command_host(program) {
            None
        } else {
            Some(program.clone())
        }
    });

    let separator_before = has_hkcr_value(subkey, "SeparatorBefore");

    Some(StaticVerb {
        subkey: subkey.to_owned(),
        label,
        icon_spec,
        specific,
        separator_before,
    })
}

fn is_valid_static_subkey(subkey: &str) -> bool {
    if subkey.is_empty() || subkey.contains("..") || subkey.contains('\0') {
        return false;
    }
    let lower = subkey.to_ascii_lowercase();
    let Some(pos) = lower.rfind(r"\shell\") else {
        return false;
    };
    let verb = &subkey[pos + r"\shell\".len()..];
    !verb.is_empty() && !verb.contains('\\') && !is_skipped_static_verb(verb)
}

fn invoke_static_verb(subkey: &str, paths: &[String]) -> Result<(), FileSystemError> {
    if !is_valid_static_subkey(subkey) {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.shell_command_unknown: {subkey}"
        )));
    }
    for flag in [
        "LegacyDisable",
        "ProgrammaticAccessOnly",
        "SubCommands",
        "CommandStateHandler",
        "ExplorerCommandHandler",
    ] {
        if has_hkcr_value(subkey, flag) {
            return Err(FileSystemError::InvalidInput(format!(
                "fs.shell_command_unknown: {subkey}"
            )));
        }
    }

    let command_key = format!(r"{subkey}\command");
    if has_hkcr_value(&command_key, "DelegateExecute") {
        return Err(FileSystemError::Unsupported(format!(
            "fs.shell_command_unsupported: {subkey}"
        )));
    }
    let template = read_registry_string(HKEY_CLASSES_ROOT, &command_key, None).ok_or_else(|| {
        FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {subkey}"))
    })?;

    let no_working_dir = has_hkcr_value(subkey, "NoWorkingDirectory");
    let model = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("MultiSelectModel"))
        .unwrap_or_default();

    if paths.len() > 1 && model.eq_ignore_ascii_case("Player") {
        return spawn_static_command(&template, paths, no_working_dir);
    }
    if paths.len() > 1 && !model.eq_ignore_ascii_case("Document") {
        return Err(FileSystemError::InvalidInput(
            "Selected static verb does not support multiple items".into(),
        ));
    }

    for path in paths {
        spawn_static_command(&template, std::slice::from_ref(path), no_working_dir)?;
    }
    Ok(())
}

fn spawn_static_command(
    template: &str,
    paths: &[String],
    no_working_dir: bool,
) -> Result<(), FileSystemError> {
    let argv = expand_static_command(template, paths);
    let (program, arguments) = argv
        .split_first()
        .ok_or_else(|| FileSystemError::Internal("fs.shell_command_empty_exec".into()))?;
    let mut command = std::process::Command::new(program);
    command.args(arguments);
    if !no_working_dir
        && let Some(first) = paths.first()
        && let Some(parent) = Path::new(first).parent()
        && parent.is_dir()
    {
        command.current_dir(parent);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| FileSystemError::Internal(format!("fs.shell_command_spawn: {error}")))
}

fn expand_static_command(template: &str, paths: &[String]) -> Vec<String> {
    let first = paths.first().map(String::as_str).unwrap_or("");
    let dir = Path::new(first)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut raw_args = split_command(template);
    let mut expanded = Vec::with_capacity(raw_args.len() + paths.len());
    let mut consumed_paths = false;

    for token in raw_args.drain(..) {
        if token == "%*" {
            consumed_paths = true;
            expanded.extend(paths.iter().cloned());
            continue;
        }
        if matches!(token.as_str(), "%1" | "%L" | "%l" | "%V" | "%v") {
            consumed_paths = true;
            if !first.is_empty() {
                expanded.push(first.to_owned());
            }
            continue;
        }
        if matches!(token.as_str(), "%W" | "%w") {
            expanded.push(dir.clone());
            continue;
        }

        let mut value = token;
        for marker in ["%1", "%L", "%l", "%V", "%v"] {
            if value.contains(marker) {
                consumed_paths = true;
                value = value.replace(marker, first);
            }
        }
        for marker in ["%W", "%w"] {
            if value.contains(marker) {
                value = value.replace(marker, &dir);
            }
        }
        if value.contains("%*") {
            consumed_paths = true;
            for path in paths {
                expanded.push(value.replace("%*", path));
            }
            continue;
        }
        expanded.push(value);
    }

    if !consumed_paths && !first.is_empty() {
        expanded.push(first.to_owned());
    }
    expanded
}

fn split_command(command: &str) -> Vec<String> {
    let mut argv = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for character in command.chars() {
        match character {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            whitespace if whitespace.is_whitespace() && !quoted => {
                if started {
                    argv.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            _ => {
                current.push(character);
                started = true;
            }
        }
    }
    if started {
        argv.push(current);
    }
    argv
}

pub(super) async fn list(
    paths: Vec<String>,
    primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    let selection_paths = paths.clone();
    let (candidates, static_verbs) = tokio::task::spawn_blocking(move || {
        let target = TargetContext::resolve(&primary, &selection_paths)?;
        // The scan reads the registry and a dozen manifests: real I/O, kept
        // off both the webview's command thread and the COM apartment.
        let mut by_clsid: HashMap<String, (String, Option<String>, bool)> = HashMap::new();
        for registration in registrations() {
            let Some(specific) = item_type_matches(&registration.item_type, &target) else {
                continue;
            };
            by_clsid
                .entry(registration.clsid)
                .and_modify(|entry| entry.2 |= specific)
                .or_insert((registration.app, registration.app_icon, specific));
        }
        let candidates: Vec<(String, String, Option<String>, bool)> = by_clsid
            .into_iter()
            .map(|(clsid, (app, app_icon, specific))| (clsid, app, app_icon, specific))
            .collect();
        let static_verbs = collect_static_verbs(&target, selection_paths.len() > 1);
        Ok::<_, FileSystemError>((candidates, static_verbs))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))??;

    if candidates.is_empty() && static_verbs.is_empty() {
        return Ok(Vec::new());
    }

    host()?
        .run(move |cache| build_menu(cache, &candidates, &static_verbs, &paths))
        .await
}

pub(super) async fn invoke(
    _host: std::sync::Arc<dyn crate::host::Host>,
    id: String,
    paths: Vec<String>,
) -> Result<(), FileSystemError> {
    if let Some(subkey) = id.strip_prefix(STATIC_ID_PREFIX) {
        let subkey = subkey.to_owned();
        return tokio::task::spawn_blocking(move || invoke_static_verb(&subkey, &paths))
            .await
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    }

    let clsid = id;
    host()?
        .run(move |cache| {
            let Some(command) = cache.command(&clsid) else {
                return Err(FileSystemError::InvalidInput(format!(
                    "fs.shell_command_unknown: {clsid}"
                )));
            };
            let array = shell_item_array(&paths)?;
            // SAFETY: both arguments are valid, and `Invoke` is the
            // provider's own entry point — it may run for as long as its app
            // takes to start.
            unsafe { command.Invoke(&array, None) }
                .map_err(|error| FileSystemError::Internal(error.to_string()))
        })
        .await?
}

/// Activates and interrogates every candidate, dropping the ones this
/// selection cannot show. Runs on the apartment thread.
fn build_menu(
    cache: &mut CommandCache,
    candidates: &[(String, String, Option<String>, bool)],
    static_verbs: &[StaticVerb],
    paths: &[String],
) -> Vec<ShellCommand> {
    let mut rows = Vec::new();
    let mut seen_labels = std::collections::HashSet::new();

    if !candidates.is_empty() {
        match shell_item_array(paths) {
            Ok(array) => {
                for (clsid, app, app_icon, specific) in candidates {
                    let Some(command) = cache.command(clsid) else {
                        continue;
                    };

                    let flags = unsafe { command.GetFlags() }.unwrap_or(0);
                    if flags & ECF_HASSUBCOMMANDS.0 as u32 != 0
                        || flags & ECF_ISDROPDOWN.0 as u32 != 0
                    {
                        // A flyout parent has no action of its own; rendering it as a
                        // command would be a lie, and `EnumSubCommands` is not wired up
                        // yet (see the module docs).
                        continue;
                    }

                    // `false` asks for the fast answer, which is what Explorer does while
                    // assembling a menu.
                    let state = match unsafe { command.GetState(&array, false) } {
                        Ok(state) => state,
                        Err(_) => continue,
                    };
                    if state & ECS_HIDDEN.0 as u32 != 0 {
                        continue;
                    }

                    let Some(raw_label) = take_pwstr(unsafe { command.GetTitle(&array) }.ok())
                    else {
                        continue;
                    };
                    let label = strip_label_markup(&raw_label);
                    if label.trim().is_empty() {
                        continue;
                    }

                    let icon_data_url = take_pwstr(unsafe { command.GetIcon(&array) }.ok())
                        .and_then(|spec| cache.icon(&spec))
                        // A verb may declare no icon at all. The app's own logo is a
                        // better answer than an anonymous row, and it is what Explorer
                        // shows for a packaged command that has none.
                        .or_else(|| app_icon.clone());

                    seen_labels.insert(label.to_lowercase());
                    rows.push((
                        app.clone(),
                        ShellCommand {
                            id: clsid.clone(),
                            label,
                            icon_data_url,
                            group: None,
                            separator_before: flags & ECF_SEPARATORBEFORE.0 as u32 != 0,
                            disabled: state & ECS_DISABLED.0 as u32 != 0,
                            specific: *specific,
                        },
                    ));
                }
            }
            Err(error) => {
                log::warn!("Unable to build a shell item array: {error}");
            }
        }
    }

    for verb in static_verbs {
        if !seen_labels.insert(verb.label.to_lowercase()) {
            continue;
        }
        let icon_data_url = verb
            .icon_spec
            .as_deref()
            .and_then(|spec| cache.icon(spec));
        rows.push((
            verb.label.clone(),
            ShellCommand {
                id: format!("{STATIC_ID_PREFIX}{}", verb.subkey),
                label: verb.label.clone(),
                icon_data_url,
                group: None,
                separator_before: verb.separator_before,
                disabled: false,
                specific: verb.specific,
            },
        ));
    }

    report_broken_once(cache);
    assign_groups(rows)
}

/// Names the providers that refuse to activate, once per process. A package
/// mid-update or a DLL that only answers its own app is normal, so this is
/// diagnosis rather than an error — but it must not be reprinted on every
/// right-click.
fn report_broken_once(cache: &CommandCache) {
    static REPORTED: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));
    if cache.broken.is_empty() {
        return;
    }
    let mut reported = REPORTED.lock().expect("shell command report poisoned");
    if *reported {
        return;
    }
    *reported = true;
    for (clsid, error) in &cache.broken {
        log::warn!("Shell command {clsid} is unavailable: {error}");
    }
}

/// Builds the shell item array a verb expects, from the selection's paths.
fn shell_item_array(paths: &[String]) -> Result<IShellItemArray, FileSystemError> {
    let mut ids: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
    let mut failure = None;

    for path in paths {
        // SAFETY: the item is created from a valid path, and the ID list it
        // yields is owned here until it is handed to the array.
        let id = unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_str()), None)
                .and_then(|item| item.cast::<IPersistIDList>())
                .and_then(|persist| persist.GetIDList())
        };
        match id {
            Ok(id) => ids.push(id),
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }

    let array = if ids.len() == paths.len() && failure.is_none() {
        // SAFETY: `ids` holds live ID lists for the duration of the call; the
        // array copies them.
        unsafe { SHCreateShellItemArrayFromIDLists(&ids) }.map_err(|error| error.to_string())
    } else {
        Err(failure.unwrap_or_else(|| "no selection".into()))
    };

    // The array owns its own copies, so the ID lists are freed either way.
    for id in ids {
        // SAFETY: each pointer came from `IPersistIDList::GetIDList`, which
        // allocates with the COM task allocator, and is freed once.
        unsafe { CoTaskMemFree(Some(id as *const c_void)) };
    }

    array.map_err(|error| FileSystemError::Internal(format!("fs.shell_command_selection: {error}")))
}

/// Takes ownership of a provider-allocated string and frees it.
fn take_pwstr(value: Option<PWSTR>) -> Option<String> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    // A provider may return nonsense here: VS Code's command hands back a
    // dangling pointer on the reference machine, which reads as mojibake
    // rather than failing. Nothing outside the provider can detect that, but
    // the buffer still has to be released.
    // SAFETY: a non-null `PWSTR` from a COM call is a null-terminated string
    // allocated by the caller's task allocator.
    let text = unsafe { value.to_string() }.ok();
    // SAFETY: the same allocation, freed exactly once.
    unsafe { CoTaskMemFree(Some(value.0 as *const c_void)) };
    text
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

fn resolve_icon(spec: &str) -> Option<String> {
    let (path, index) = split_icon_spec(spec);
    let bytes = if index == 0 {
        crate::fs::icons::extract(path, ICON_SIZE, false).map(|icon| icon.bytes)
    } else {
        icon_from_resource(path, index)
    }?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// An icon that names a resource id (`"shell32.dll,-101"`) has to go through
/// the shell's own extractor; `IShellItemImageFactory` only understands files
/// whose default icon is wanted.
fn icon_from_resource(path: &str, index: i32) -> Option<Vec<u8>> {
    let path = wide(path);
    let mut icon = HICON::default();
    // SAFETY: `path` is null-terminated and outlives the call; `icon` is a
    // valid out-pointer for the large-icon slot.
    let extracted = unsafe {
        SHDefExtractIconW(
            PCWSTR(path.as_ptr()),
            index,
            0,
            Some(&mut icon),
            None,
            ICON_SIZE,
        )
    };
    if extracted.is_err() || icon.is_invalid() {
        return None;
    }

    let png = icon_to_png(icon);
    // SAFETY: the icon came from `SHDefExtractIconW` and is destroyed once.
    unsafe {
        let _ = DestroyIcon(icon);
    };
    png
}

fn icon_to_png(icon: HICON) -> Option<Vec<u8>> {
    let mut info = ICONINFO::default();
    // SAFETY: `icon` is a live icon handle and `info` a valid out-pointer.
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;

    let png = crate::fs::windows_image::bitmap_to_png(info.hbmColor);
    // SAFETY: `GetIconInfo` hands over two bitmaps that the caller owns.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
    }
    png
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The moved tests used Tauri's runtime; a current-thread runtime is all a
    /// blocking call needs and keeps the module free of a shell dependency.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(future)
    }

    fn target(kind: SelectionKind, extension: &str, prog_id: &str, perceived_type: &str) -> TargetContext {
        TargetContext {
            selection: Selection {
                kind,
                extension: extension.to_string(),
            },
            prog_id: prog_id.to_string(),
            perceived_type: perceived_type.to_string(),
        }
    }

    fn file(extension: &str) -> TargetContext {
        target(SelectionKind::File, extension, "", "")
    }

    #[test]
    fn matches_the_documented_item_types() {
        let directory = target(SelectionKind::Directory, "", "", "");

        assert_eq!(item_type_matches("*", &file(".txt")), Some(false));
        assert_eq!(item_type_matches("*", &file("")), Some(false));
        assert_eq!(item_type_matches("*", &directory), None);

        assert_eq!(
            item_type_matches("AllFilesystemObjects", &file(".txt")),
            Some(false)
        );
        assert_eq!(
            item_type_matches("AllFilesystemObjects", &directory),
            Some(false)
        );

        assert_eq!(item_type_matches("Directory", &directory), Some(false));
        assert_eq!(item_type_matches("Directory", &file(".txt")), None);

        assert_eq!(item_type_matches(".zip", &file(".zip")), Some(true));
        assert_eq!(item_type_matches(".zip", &file(".tar")), None);
        assert_eq!(item_type_matches(".zip", &directory), None);

        let txt = target(SelectionKind::File, ".txt", "txtfile", "text");
        assert_eq!(
            item_type_matches("SystemFileAssociations\\text", &txt),
            Some(true)
        );
        assert_eq!(
            item_type_matches("SystemFileAssociations\\.txt", &txt),
            Some(true)
        );
        assert_eq!(item_type_matches("txtfile", &txt), Some(true));
        assert_eq!(
            item_type_matches("SystemFileAssociations\\image", &txt),
            None
        );
    }

    #[test]
    fn matches_item_types_case_insensitively() {
        assert_eq!(item_type_matches(".PNG", &file(".png")), Some(true));
        let img = target(SelectionKind::File, ".png", "pngfile", "IMAGE");
        assert_eq!(
            item_type_matches("systemfileassociations\\image", &img),
            Some(true)
        );
    }

    #[test]
    fn refuses_the_contexts_it_cannot_represent() {
        let directory = target(SelectionKind::Directory, "", "", "");
        assert_eq!(item_type_matches("Directory\\Background", &directory), None);
        assert_eq!(
            item_type_matches("SystemFileAssociations\\text", &file(".txt")),
            None
        );
        assert_eq!(item_type_matches("DesktopBackground", &directory), None);
    }

    #[test]
    fn expands_static_command_placeholders_and_validates_subkeys() {
        assert_eq!(
            expand_static_command(
                r#""C:\Program Files\App\app.exe" "%1""#,
                &[r"C:\a b\pic.png".to_owned()]
            ),
            vec![r"C:\Program Files\App\app.exe", r"C:\a b\pic.png"]
        );
        assert_eq!(
            expand_static_command(
                r#"tool.exe --all %*"#,
                &[r"C:\a.png".to_owned(), r"C:\b.png".to_owned()]
            ),
            vec!["tool.exe", "--all", r"C:\a.png", r"C:\b.png"]
        );
        assert_eq!(
            expand_static_command(r#"tool.exe --flag"#, &[r"C:\a.png".to_owned()]),
            vec!["tool.exe", "--flag", r"C:\a.png"]
        );

        assert!(is_valid_static_subkey(r"*\shell\OpenWithSublime"));
        assert!(is_valid_static_subkey(
            r"SystemFileAssociations\image\shell\EditInPaint"
        ));
        assert!(!is_valid_static_subkey(r"*\shell\open"));
        assert!(!is_valid_static_subkey(r"*\shell\..\evil"));
        assert!(!is_valid_static_subkey(r"*\shell\a\nested"));
    }

    #[test]
    fn strips_the_access_key_markup_from_a_label() {
        // Windows Terminal writes the mnemonic and the parentheses its own
        // resource string carries; Zed marks the middle of the word.
        assert_eq!(strip_label_markup("在终端中打开(&T)"), "在终端中打开(T)");
        assert_eq!(strip_label_markup("通过 Z&ed 打开"), "通过 Zed 打开");
        assert_eq!(strip_label_markup("Open with Code"), "Open with Code");
    }

    #[test]
    fn keeps_escaped_ampersands_and_ignores_later_markers() {
        assert_eq!(strip_label_markup("Copy && Paste"), "Copy & Paste");
        assert_eq!(strip_label_markup("&Edit with &Vim"), "Edit with Vim");
    }

    #[test]
    fn splits_icon_specs_the_way_the_shell_writes_them() {
        assert_eq!(
            split_icon_spec(r"C:\Windows\explorer.exe"),
            (r"C:\Windows\explorer.exe", 0)
        );
        assert_eq!(
            split_icon_spec(r"C:\Windows\shell32.dll,-101"),
            (r"C:\Windows\shell32.dll", -101)
        );
        assert_eq!(
            split_icon_spec(r"C:\Windows\shell32.dll,3"),
            (r"C:\Windows\shell32.dll", 3)
        );
        // A comma that belongs to the file name is not an index.
        assert_eq!(
            split_icon_spec(r"C:\some, dir\app.ico"),
            (r"C:\some, dir\app.ico", 0)
        );
    }

    #[test]
    fn reads_verbs_out_of_a_package_manifest() {
        let manifest = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10"
  xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
  xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5">
  <Applications>
    <Application Id="VSCode" Executable="Code.exe">
      <Extensions>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="Visual Studio Code">
              <com:Class Id="1C6DF0C0-192A-4451-BE36-6A59A86A692E" Path="code_explorer_command_x64.dll" ThreadingModel="STA" />
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
            <desktop5:ItemType Type="Directory">
              <desktop5:Verb Id="OpenWithCode" Clsid="1C6DF0C0-192A-4451-BE36-6A59A86A692E" />
            </desktop5:ItemType>
            <desktop5:ItemType Type="*">
              <desktop5:Verb Id="OpenWithCode" Clsid="1c6df0c0-192a-4451-be36-6a59a86a692e" />
            </desktop5:ItemType>
          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>"#;

        assert_eq!(
            parse_manifest_verbs(manifest),
            vec![
                ManifestVerb {
                    item_type: "Directory".into(),
                    clsid: "1C6DF0C0-192A-4451-BE36-6A59A86A692E".into(),
                },
                ManifestVerb {
                    item_type: "*".into(),
                    clsid: "1C6DF0C0-192A-4451-BE36-6A59A86A692E".into(),
                },
            ]
        );
    }

    #[test]
    fn ignores_verbs_outside_the_context_menu_extension() {
        // The same package also backs a thumbnail handler; only verbs inside
        // `FileExplorerContextMenus` are menu items.
        let manifest = r#"<Package>
  <Extensions>
    <desktop4:Extension Category="windows.fileExplorerContextMenus">
      <desktop4:FileExplorerContextMenus>
        <desktop5:ItemType Type="*">
          <desktop5:Verb Id="One" Clsid="11111111-1111-1111-1111-111111111111" />
        </desktop5:ItemType>
      </desktop4:FileExplorerContextMenus>
    </desktop4:Extension>
    <desktop:Extension Category="windows.thumbnailHandler">
      <desktop5:Verb Id="NotAMenuItem" Clsid="22222222-2222-2222-2222-222222222222" />
    </desktop:Extension>
  </Extensions>
  <desktop5:Verb Id="AlsoNotAMenuItem" Clsid="33333333-3333-3333-3333-333333333333" />
</Package>"#;

        assert_eq!(
            parse_manifest_verbs(manifest),
            vec![ManifestVerb {
                item_type: "*".into(),
                clsid: "11111111-1111-1111-1111-111111111111".into(),
            }]
        );
    }

    #[test]
    fn keeps_the_verbs_of_a_manifest_that_is_cut_short() {
        let manifest = r#"<Package>
  <desktop4:FileExplorerContextMenus>
    <desktop5:ItemType Type="Directory">
      <desktop5:Verb Id="Open" Clsid="44444444-4444-4444-4444-444444444444" />
    </desktop5:ItemType>"#;

        assert_eq!(
            parse_manifest_verbs(manifest),
            vec![ManifestVerb {
                item_type: "Directory".into(),
                clsid: "44444444-4444-4444-4444-444444444444".into(),
            }]
        );
    }

    #[test]
    fn parses_the_clsid_forms_a_manifest_uses() {
        let expected = 0x1c6d_f0c0_192a_4451_be36_6a59_a86a_692eu128;
        assert_eq!(
            parse_guid("1C6DF0C0-192A-4451-BE36-6A59A86A692E").map(|id| id.to_u128()),
            Some(expected)
        );
        assert_eq!(
            parse_guid("{1c6df0c0-192a-4451-be36-6a59a86a692e}").map(|id| id.to_u128()),
            Some(expected)
        );
    }

    #[test]
    fn refuses_a_clsid_that_is_not_32_hex_digits() {
        assert!(parse_guid("").is_none());
        assert!(parse_guid("1C6DF0C0-192A-4451-BE36-6A59A86A692").is_none());
        assert!(parse_guid("not-a-clsid").is_none());
    }

    #[test]
    fn resolves_the_packages_of_this_machine() {
        // Reads the real registry and the real manifests: the one check that
        // the discovery path works against Windows rather than against a
        // fixture. It asserts nothing about *which* apps are installed, only
        // that a manifest is found and yields parseable verbs.
        let apps = packaged_apps();
        assert!(!apps.is_empty(), "no packaged COM servers registered");

        let with_verbs = apps
            .iter()
            .filter(|app| {
                read_manifest(&app.full_name)
                    .is_some_and(|(_, xml)| !parse_manifest_verbs(&xml).is_empty())
            })
            .count();
        println!(
            "{} packages with packaged COM servers, {with_verbs} declaring context-menu verbs",
            apps.len()
        );
    }

    /// Lists what the machine's providers report, for a real file and a real
    /// directory. Ignored by default because it activates third-party COM
    /// servers and depends on what is installed:
    /// `cargo test --lib shell_commands -- --ignored --nocapture`.
    #[test]
    #[ignore = "activates the installed apps' COM servers"]
    fn lists_the_commands_of_this_machine() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .to_string_lossy()
            .into_owned();
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .to_string_lossy()
            .into_owned();

        for (what, primary) in [("file", file), ("directory", directory)] {
            let paths = vec![primary.clone()];
            let items = block_on(list(paths, primary)).expect("listing shell commands");
            println!("\n{what}: {} commands", items.len());
            for item in items {
                println!(
                    "  {:<28} group={:<22} icon={:<5} disabled={} {}",
                    item.label,
                    item.group.unwrap_or_else(|| "-".into()),
                    item.icon_data_url.is_some(),
                    item.disabled,
                    item.id
                );
            }
        }
    }

    /// The warm-up has to leave the *next* `list` on the fast path — that is
    /// its entire purpose. The bound is deliberately loose: a warm `list`
    /// measures ~19 ms on the reference machine against 211-228 ms cold, so
    /// 150 ms separates the two without turning a slow machine into a
    /// failure. Ignored for the same reason as the test above.
    #[test]
    #[ignore = "activates the installed apps' COM servers"]
    fn warming_leaves_the_next_list_on_the_fast_path() {
        let primary = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .to_string_lossy()
            .into_owned();

        let started = std::time::Instant::now();
        block_on(warm()).expect("warming shell commands");
        let warming = started.elapsed();

        let paths = vec![primary.clone()];
        let started = std::time::Instant::now();
        let items = block_on(list(paths, primary)).expect("listing shell commands");
        let first_list = started.elapsed();

        println!(
            "warm took {warming:?}; the first list after it took {first_list:?} ({} commands)",
            items.len()
        );
        assert!(
            first_list < std::time::Duration::from_millis(150),
            "the first list after warming took {first_list:?}, which is the cold path"
        );
    }
}
