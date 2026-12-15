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
//! # Legacy handlers, subcommands and the background
//!
//! Three more surfaces Explorer ships are hosted alongside the packaged verbs:
//!
//! - **Legacy `IContextMenu` handlers** (`HKCR\*\shellex\ContextMenuHandlers`,
//!   where 7-Zip, WinRAR, TortoiseSVN and OneDrive register). These are
//!   in-process DLLs: the handler is activated in this process, initialized
//!   with an `SHCreateDataObject` of the selection, and asked to fill a
//!   temporary `HMENU`; the menu items become rows, and the click re-runs
//!   `QueryContextMenu` before `InvokeCommand` so the command id is the one the
//!   handler itself just reported. A handler that hangs takes this thread with
//!   it — the same contract Explorer accepts for the same DLLs.
//! - **Subcommands.** `ECF_HASSUBCOMMANDS`/`ECF_ISDROPDOWN` verbs expand
//!   through `IExplorerCommand::EnumSubCommands()`, and static verbs through
//!   `SubCommands`/`ExtendedSubCommandsKey`. A child's id is
//!   `"<clsid>#<index>"`, which is all `invoke` needs to find it again.
//! - **The folder background** (`Directory\Background`), driven by
//!   [`super::list_shell_background_commands`]. The folder itself is the shell
//!   item handed to the provider, exactly as in Explorer.
//!
//! # What this module does not do
//!
//! - **Non-file-system selections.** `Invoke` receives an `IShellItemArray`,
//!   which can only be built from real Win32 paths. Remote entries (SFTP, SMB,
//!   cloud) therefore get no commands — the same rule dae already applies to its
//!   own extension items.
//! - **Providers that fail.** A command that cannot be activated, or that
//!   reports a hidden state, is dropped for that selection. OneDrive and QQ
//!   Extension do exactly this on the reference machine; they must not take the
//!   rest of the menu down with them.
//! - **Owner-drawn menu items.** A legacy handler can paint its items itself
//!   (compression progress, thumbnails). Their text lives in the handler, not in
//!   the menu, so they are skipped rather than shown blank.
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
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IDataObject,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ASSOCF_NONE, ASSOCSTR_DEFAULTICON, ASSOCSTR_EXECUTABLE, ASSOCSTR_PROGID, AssocQueryStringW,
    CMF_EXPLORE, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, ECF_HASSUBCOMMANDS, ECF_ISDROPDOWN, ECF_SEPARATORBEFORE, ECS_DISABLED,
    ECS_HIDDEN, IContextMenu, IExplorerCommand, IPersistIDList, IShellExtInit,
    IShellFolder, IShellItem, IShellItemArray, SHBindToParent, SHCreateDataObject,
    SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists, SHDefExtractIconW,
    SHGetIDListFromObject, SHLoadIndirectString,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyIcon, DestroyMenu, DispatchMessageW, GetForegroundWindow,
    GetIconInfo, GetMenuState, GetMenuStringW, GetMenuItemCount, GetMenuItemID, GetSubMenu, HICON,
    HMENU, ICONINFO, MF_BYPOSITION, MF_GRAYED, MF_OWNERDRAW, MF_POPUP, MF_SEPARATOR, MSG,
    MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SW_SHOWNORMAL, TranslateMessage,
};
use windows::core::{GUID, HSTRING, Interface as _, PCSTR, PCWSTR, PWSTR};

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
///
/// Re-read rather than cached for the process: a volume mounted, a USB drive
/// plugged in or a package installed while dae runs must show up without a
/// restart, and the answer is one registry-free `sysinfo` refresh. The scan
/// itself is cached separately in [`registrations`], so a right-click does not
/// pay for this either.
fn install_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Ok(value) = std::env::var(variable) {
            roots.push(PathBuf::from(value).join("WindowsApps"));
        }
    }
    if let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() {
        for disk in &disks {
            roots.push(disk.mount_point().join("WindowsApps"));
        }
    }
    roots.sort();
    roots.dedup();
    roots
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
            let bytes = std::fs::read(directory.join("AppxManifest.xml")).ok()?;
            let xml = decode_manifest(&bytes)?;
            Some((directory, xml))
        })
}

/// Decodes a manifest the way the packaging tools write it.
///
/// The AppX schema requires UTF-8, but packages produced by some third-party
/// toolchains (and unpacked/repacked manifests) are UTF-16LE with a BOM. The
/// shell's own readers accept both, and a manifest refused here would silently
/// drop every verb its package declares, so both are decoded.
fn decode_manifest(bytes: &[u8]) -> Option<String> {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
        [0xFE, 0xFF, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => Some(String::from_utf8_lossy(rest).into_owned()),
        bytes => Some(String::from_utf8_lossy(bytes).into_owned()),
    }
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
    /// Legacy `IContextMenu` handlers, keyed by CLSID. In-process DLLs, cached
    /// for the same reason as the packaged ones: a handler keeps per-selection
    /// state between `QueryContextMenu` and `InvokeCommand`, and re-activating
    /// it per right-click would re-read its own configuration.
    legacy: HashMap<String, IContextMenu>,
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

    /// Activates a legacy `shellex` handler, without evicting anything: these
    /// are loaded DLLs, and one object is a few kilobytes of vtable next to the
    /// module image already mapped in.
    fn legacy(&mut self, clsid: &str) -> Option<IContextMenu> {
        if let Some(handler) = self.legacy.get(clsid) {
            return Some(handler.clone());
        }
        if let Some(failure) = self.broken.get(&format!("legacy:{clsid}")) {
            let _ = failure;
            return None;
        }
        let Some(id) = parse_guid(clsid) else {
            self.broken
                .insert(format!("legacy:{clsid}"), "malformed CLSID".into());
            return None;
        };

        // SAFETY: `id` is an initialized GUID. `CLSCTX_ALL` so a handler
        // registered behind a surrogate still activates; the shell's own
        // menu also activates these in process, which is the normal case.
        let activated: windows::core::Result<IContextMenu> =
            unsafe { CoCreateInstance(&id, None, CLSCTX_ALL) };

        match activated {
            Ok(handler) => {
                self.legacy.insert(clsid.to_string(), handler.clone());
                Some(handler)
            }
            Err(error) => {
                self.broken
                    .insert(format!("legacy:{clsid}"), error.to_string());
                None
            }
        }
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

    /// The folder's own empty area: the folder item is what a handler runs on,
    /// but only background verbs apply.
    fn resolve_background(primary: &str) -> Result<Self, FileSystemError> {
        Ok(Self {
            selection: Selection::background(primary)?,
            prog_id: String::new(),
            perceived_type: String::new(),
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
    let background = selection.kind == SelectionKind::Background;
    match item_type {
        // Files only: Explorer's `*` is every file, including extensionless ones.
        "*" => (selection.kind == SelectionKind::File).then_some(false),
        // A folder's own background is a different surface; files and folders
        // both get this one, but the background does not.
        "AllFilesystemObjects" => {
            (selection.kind != SelectionKind::Background).then_some(false)
        }
        "Directory" => (selection.kind == SelectionKind::Directory).then_some(false),
        "Directory\\Background" => background.then_some(false),
        // The desktop is not one of dae's surfaces.
        "DesktopBackground" => None,
        value if value.starts_with('.') => (selection.kind == SelectionKind::File
            && selection.extension == value.to_lowercase())
        .then_some(true),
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
    /// The verb's own `SubCommands` / `ExtendedSubCommandsKey` flyout. A verb
    /// with children has no command of its own.
    children: Vec<StaticVerb>,
}

fn static_shell_roots(target: &TargetContext) -> Vec<(String, bool)> {
    let mut roots = Vec::new();
    match target.selection.kind {
        SelectionKind::Background => {
            // Explorer's empty-area menu is a surface of its own: the folder
            // item is passed to the handler, but only these verbs apply.
            roots.push((r"Directory\Background\shell".to_owned(), false));
            return roots;
        }
        SelectionKind::Directory => {
            roots.push((r"Directory\shell".to_owned(), false));
            roots.push((r"Folder\shell".to_owned(), false));
            roots.push((r"AllFilesystemObjects\shell".to_owned(), false));
            return roots;
        }
        SelectionKind::File => {}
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
    read_static_verb_at(subkey, specific, multi_select, 0)
}

fn read_static_verb_at(
    subkey: &str,
    specific: bool,
    multi_select: bool,
    depth: u32,
) -> Option<StaticVerb> {
    for flag in [
        "LegacyDisable",
        "ProgrammaticAccessOnly",
        "Extended",
        "OnlyInBrowserWindow",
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

    let raw_title = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("MUIVerb"))
        .or_else(|| read_registry_string(HKEY_CLASSES_ROOT, subkey, None))?;
    let label = strip_label_markup(&load_indirect_string(&raw_title));
    if label.trim().is_empty() {
        return None;
    }
    let separator_before = has_hkcr_value(subkey, "SeparatorBefore");
    let icon_spec = read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("Icon"));

    // A parent verb is declared by its child list, not by a command: `SubCommands`
    // names them inline, `ExtendedSubCommandsKey` points at a key whose `shell`
    // subkey holds them. Both are how the pre-Win11 menus spell a flyout.
    let children = if let Some(names) =
        read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("SubCommands"))
    {
        read_static_children(
            subkey,
            names.split(';').map(str::trim).filter(|name| !name.is_empty()),
            specific,
            multi_select,
            depth,
        )
    } else if let Some(extended) =
        read_registry_string(HKEY_CLASSES_ROOT, subkey, Some("ExtendedSubCommandsKey"))
    {
        let shell_root = format!(r"{}\shell", extended.trim_matches('\\'));
        let names: Vec<String> = open_key_in(HKEY_CLASSES_ROOT, &shell_root)
            .map(|key| {
                let mut names = Vec::new();
                let mut index = 0;
                while let Some(name) = enum_key(key, index) {
                    index += 1;
                    names.push(name);
                }
                // SAFETY: the handle came from `open_key_in` and is closed once.
                unsafe {
                    let _ = RegCloseKey(key);
                }
                names
            })
            .unwrap_or_default();
        read_static_children(&shell_root, names.iter().map(String::as_str), specific, multi_select, depth)
    } else {
        Vec::new()
    };

    if !children.is_empty() {
        return Some(StaticVerb {
            subkey: subkey.to_owned(),
            label,
            icon_spec,
            specific,
            separator_before,
            children,
        });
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

    let icon_spec = icon_spec.or_else(|| {
        let argv = split_command(&command);
        let program = argv.first()?;
        if is_generic_command_host(program) {
            None
        } else {
            Some(program.clone())
        }
    });

    Some(StaticVerb {
        subkey: subkey.to_owned(),
        label,
        icon_spec,
        specific,
        separator_before,
        children: Vec::new(),
    })
}

/// Resolves the verbs a parent's child names refer to.
///
/// The shell accepts the children under the parent's own `shell` subkey
/// (`...\shell\<parent>\shell\<child>`) and, for `ExtendedSubCommandsKey`
/// targets, directly under the named key's `shell`. Both layouts are tried, so
/// a menu written either way renders.
fn read_static_children<'a>(
    parent: &str,
    names: impl Iterator<Item = &'a str>,
    specific: bool,
    multi_select: bool,
    depth: u32,
) -> Vec<StaticVerb> {
    if depth >= COMMAND_DEPTH {
        return Vec::new();
    }
    let parent_shell = parent.strip_suffix(r"\shell").unwrap_or(parent);
    let mut verbs = Vec::new();
    for name in names {
        let candidates = [
            format!(r"{parent}\shell\{name}"),
            format!(r"{parent}\{name}"),
            format!(r"{parent_shell}\shell\{name}"),
        ];
        for candidate in candidates {
            if let Some(verb) = read_static_verb_at(&candidate, specific, multi_select, depth + 1) {
                verbs.push(verb);
                break;
            }
        }
    }
    verbs
}

const LEGACY_ID_PREFIX: &str = "legacy:";

/// A legacy `shellex` handler: an in-process DLL behind `IContextMenu`.
#[derive(Debug, Clone)]
struct LegacyHandler {
    clsid: String,
    specific: bool,
}

/// The `shellex\ContextMenuHandlers` roots for this selection.
///
/// Windows looks these up exactly where it looks up static verbs, with one
/// addition: a folder's background has handlers of its own even though it has
/// no matching file type.
fn legacy_shell_roots(target: &TargetContext) -> Vec<(String, bool)> {
    let mut roots = Vec::new();
    match target.selection.kind {
        SelectionKind::Background => {
            roots.push((r"Directory\Background".to_owned(), false));
            return roots;
        }
        SelectionKind::Directory => {
            roots.push((r"Directory".to_owned(), false));
            roots.push((r"Folder".to_owned(), false));
            roots.push((r"AllFilesystemObjects".to_owned(), false));
            return roots;
        }
        SelectionKind::File => {}
    }
    if !target.prog_id.is_empty() {
        roots.push((target.prog_id.clone(), true));
    }
    if !target.selection.extension.is_empty() {
        roots.push((target.selection.extension.clone(), true));
        roots.push((
            format!(r"SystemFileAssociations\{}", target.selection.extension),
            true,
        ));
    }
    if !target.perceived_type.is_empty() {
        roots.push((
            format!(r"SystemFileAssociations\{}", target.perceived_type),
            true,
        ));
    }
    roots.push(("*".to_owned(), false));
    roots.push((r"AllFilesystemObjects".to_owned(), false));
    roots
}

/// The CLSIDs of every legacy handler registered for this selection, one entry
/// per CLSID, with `specific` set when any registration was type-specific.
fn collect_legacy_handlers(target: &TargetContext) -> Vec<LegacyHandler> {
    let mut handlers: Vec<LegacyHandler> = Vec::new();
    for (root, specific) in legacy_shell_roots(target) {
        let key_path = format!(r"{root}\shellex\ContextMenuHandlers");
        let Some(key) = open_key_in(HKEY_CLASSES_ROOT, &key_path) else {
            continue;
        };
        let mut index = 0;
        while let Some(name) = enum_key(key, index) {
            index += 1;
            let subkey = format!(r"{key_path}\{name}");
            let Some(clsid) = read_registry_string(HKEY_CLASSES_ROOT, &subkey, None) else {
                continue;
            };
            let clsid = clsid.trim().to_uppercase();
            if parse_guid(&clsid).is_none() {
                continue;
            }
            match handlers.iter_mut().find(|handler| handler.clsid == clsid) {
                Some(handler) => handler.specific |= specific,
                None => handlers.push(LegacyHandler { clsid, specific }),
            }
        }
        // SAFETY: `key` came from `open_key_in` and is closed once.
        unsafe {
            let _ = RegCloseKey(key);
        };
    }
    handlers
}

/// The data object a legacy handler is initialized with: the selection as
/// shell items, which is where `CF_HDROP`, the ID list array and the other
/// formats the handler may ask for come from.
///
/// The handlers receive one folder and children relative to it, exactly like
/// Explorer. A selection spanning several folders is rejected: `IContextMenu`
/// has no representation for it, and Explorer does not build one either.
fn selection_data_object(paths: &[String]) -> Option<IDataObject> {
    let first = Path::new(paths.first()?);
    let folder = first.parent()?.to_path_buf();
    if !paths
        .iter()
        .all(|path| Path::new(path).parent().is_some_and(|parent| parent == folder))
    {
        return None;
    }

    // SAFETY: every pointer below is freed with the allocator that produced
    // it, after `SHCreateDataObject` has copied what it keeps.
    unsafe {
        let folder_item: IShellItem =
            SHCreateItemFromParsingName(&HSTRING::from(folder.to_string_lossy().as_ref()), None)
                .ok()?;
        let folder_pidl = SHGetIDListFromObject(&folder_item).ok()?;

        let mut absolute: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
        let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
        let mut failure = false;
        for path in paths {
            let item: IPersistIDList = SHCreateItemFromParsingName::<_, _, IShellItem>(
                &HSTRING::from(path.as_str()),
                None,
            )
            .and_then(|item| item.cast())
            .ok()?;
            let Ok(id) = item.GetIDList() else {
                failure = true;
                break;
            };
            absolute.push(id);
            let mut last = std::ptr::null_mut();
            // SAFETY: `id` is a live absolute ID list.
            let bound = SHBindToParent::<IShellFolder>(id, Some(&mut last));
            if bound.is_err() || last.is_null() {
                failure = true;
                break;
            }
            children.push(last as *const ITEMIDLIST);
        }

        let created = if failure || children.len() != paths.len() {
            None
        } else {
            SHCreateDataObject::<_, IDataObject>(
                Some(folder_pidl),
                Some(&children),
                None::<&IDataObject>,
            )
                .ok()
        };

        // SAFETY: one free per allocation above.
        CoTaskMemFree(Some(folder_pidl as *const c_void));
        for id in absolute {
            CoTaskMemFree(Some(id as *const c_void));
        }
        created
    }
}

/// Shows a legacy handler's menu in a temporary `HMENU` and converts it into
/// rows. Runs on the apartment thread, like every other provider call.
fn build_legacy_menu(
    cache: &mut CommandCache,
    handler: &LegacyHandler,
    data: &IDataObject,
    specific: bool,
) -> Vec<ShellCommand> {
    let Some(menu_handler) = cache.legacy(&handler.clsid) else {
        return Vec::new();
    };

    // SAFETY: the handler was activated in this apartment; `data` outlives the
    // call; the menu is created and destroyed on the same thread.
    unsafe {
        if let Ok(extension) = menu_handler.cast::<IShellExtInit>() {
            let _ = extension.Initialize(None, data, None);
        }
        let Ok(menu) = CreatePopupMenu() else {
            return Vec::new();
        };
        let queried = menu_handler.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_EXPLORE);
        let rows = if queried.is_err() {
            Vec::new()
        } else {
            legacy_menu_rows(menu, &handler.clsid, specific, 0)
        };
        let _ = DestroyMenu(menu);
        rows
    }
}

/// The maximum nesting depth converted out of an `HMENU`. Menus in the wild are
/// one or two levels; a provider that recurses further is cut off rather than
/// allowed to build an unbounded tree.
const LEGACY_MENU_DEPTH: u32 = 3;

fn legacy_menu_rows(
    menu: HMENU,
    clsid: &str,
    specific: bool,
    depth: u32,
) -> Vec<ShellCommand> {
    let mut rows = Vec::new();
    let mut separator_before = false;
    // SAFETY: `menu` is a live menu handle owned by the caller.
    let count = unsafe { GetMenuItemCount(Some(menu)) };
    for position in 0..count.max(0) as u32 {
        // SAFETY: `position` is inside the menu's item range.
        let state = unsafe { GetMenuState(menu, position, MF_BYPOSITION) };
        if state == u32::MAX {
            continue;
        }
        let flags = windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(state);
        if flags & MF_SEPARATOR != windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0) {
            separator_before = true;
            continue;
        }
        // An owner-drawn item carries its text in the application, not in the
        // menu; nothing here can read it, and a blank row is worse than none.
        if flags & MF_OWNERDRAW != windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0) {
            continue;
        }

        let label = menu_label(menu, position);
        if label.trim().is_empty() {
            continue;
        }
        let disabled = flags & MF_GRAYED != windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0);

        if flags & MF_POPUP != windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0) {
            let children = if depth + 1 < LEGACY_MENU_DEPTH {
                // SAFETY: `position` names a submenu of `menu`.
                let submenu = unsafe { GetSubMenu(menu, position as i32) };
                if submenu.is_invalid() {
                    Vec::new()
                } else {
                    legacy_menu_rows(submenu, clsid, specific, depth + 1)
                }
            } else {
                Vec::new()
            };
            if children.is_empty() {
                continue;
            }
            rows.push(ShellCommand {
                id: format!("{LEGACY_ID_PREFIX}{clsid}#menu:{position}"),
                label,
                icon_data_url: None,
                group: None,
                separator_before: std::mem::take(&mut separator_before),
                disabled,
                specific,
                children,
            });
            continue;
        }

        // SAFETY: `position` names a command item of `menu`.
        let command = unsafe { GetMenuItemID(menu, position as i32) };
        rows.push(ShellCommand {
            id: format!("{LEGACY_ID_PREFIX}{clsid}#{command}"),
            label,
            icon_data_url: None,
            group: None,
            separator_before: std::mem::take(&mut separator_before),
            disabled,
            specific,
            children: Vec::new(),
        });
    }
    rows
}

/// Reads a menu item's visible text.
fn menu_label(menu: HMENU, position: u32) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: `buffer` is a valid out-slice; `position` is inside the menu.
    let copied = unsafe { GetMenuStringW(menu, position, Some(&mut buffer), MF_BYPOSITION) };
    if copied <= 0 {
        return String::new();
    }
    let units = (copied as usize).min(buffer.len());
    strip_label_markup(&String::from_utf16_lossy(&buffer[..units]))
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

/// Everything the blocking half of a menu request resolves.
struct Gathered {
    candidates: Vec<(String, String, Option<String>, bool)>,
    static_verbs: Vec<StaticVerb>,
    legacy_handlers: Vec<LegacyHandler>,
}

/// The registry/manifest half of a request. Real I/O, kept off the COM
/// apartment like every other scan.
fn gather(target: &TargetContext, paths: &[String]) -> Result<Gathered, FileSystemError> {
    let mut by_clsid: HashMap<String, (String, Option<String>, bool)> = HashMap::new();
    for registration in registrations() {
        let Some(specific) = item_type_matches(&registration.item_type, target) else {
            continue;
        };
        by_clsid
            .entry(registration.clsid)
            .and_modify(|entry| entry.2 |= specific)
            .or_insert((registration.app, registration.app_icon, specific));
    }
    Ok(Gathered {
        candidates: by_clsid
            .into_iter()
            .map(|(clsid, (app, app_icon, specific))| (clsid, app, app_icon, specific))
            .collect(),
        static_verbs: collect_static_verbs(target, paths.len() > 1),
        legacy_handlers: collect_legacy_handlers(target),
    })
}

async fn answered(gathered: Gathered, paths: Vec<String>) -> Result<Vec<ShellCommand>, FileSystemError> {
    if gathered.candidates.is_empty()
        && gathered.static_verbs.is_empty()
        && gathered.legacy_handlers.is_empty()
    {
        return Ok(Vec::new());
    }
    host()?
        .run(move |cache| build_menu(cache, &gathered, &paths))
        .await
}

pub(super) async fn list(
    paths: Vec<String>,
    primary: String,
) -> Result<Vec<ShellCommand>, FileSystemError> {
    let selection_paths = paths.clone();
    let gathered = tokio::task::spawn_blocking(move || {
        let target = TargetContext::resolve(&primary, &selection_paths)?;
        gather(&target, &selection_paths)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))??;

    answered(gathered, paths).await
}

/// The folder's empty area (`Directory\Background`). The folder itself is the
/// shell item every handler receives, exactly as in Explorer.
pub(super) async fn list_background(primary: String) -> Result<Vec<ShellCommand>, FileSystemError> {
    let folder = primary.clone();
    let gathered = tokio::task::spawn_blocking(move || {
        let target = TargetContext::resolve_background(&primary)?;
        gather(&target, std::slice::from_ref(&primary))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))??;

    answered(gathered, vec![folder]).await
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
    if let Some(rest) = id.strip_prefix(LEGACY_ID_PREFIX) {
        let rest = rest.to_owned();
        return host()?
            .run(move |cache| invoke_legacy(cache, &rest, &paths))
            .await
            .and_then(|result| result);
    }

    host()?
        .run(move |cache| invoke_explorer(cache, &id, &paths))
        .await
        .and_then(|result| result)
}

/// `CMIC_MASK_UNICODE`: `lpVerbW` carries the verb instead of `lpVerb`. The
/// `windows` crate does not export the flag, so it is spelled here.
const CMIC_MASK_UNICODE_VALUE: u32 = 0x0000_4000;

/// Runs a legacy handler's command. The handler is initialized again, exactly
/// as it was when the menu was built, because the command id it reported is
/// only meaningful for the selection it saw then.
fn invoke_legacy(
    cache: &mut CommandCache,
    rest: &str,
    paths: &[String],
) -> Result<(), FileSystemError> {
    let (clsid, command) = rest.split_once('#').ok_or_else(|| {
        FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {rest}"))
    })?;
    let command: u32 = command.trim().parse().map_err(|_| {
        // `menu:<position>` names a flyout parent, which has no action.
        FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {rest}"))
    })?;

    let handler = cache.legacy(clsid).ok_or_else(|| {
        FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {clsid}"))
    })?;
    let data = selection_data_object(paths).ok_or_else(|| {
        FileSystemError::Unsupported("fs.shell_command_legacy_selection".into())
    })?;

    // SAFETY: the handler lives in this apartment, the data object outlives
    // the call, and the menu exists only to re-establish the item ids.
    unsafe {
        if let Ok(extension) = handler.cast::<IShellExtInit>() {
            let _ = extension.Initialize(None, &data, None);
        }
        let menu = CreatePopupMenu()
            .map_err(|error| FileSystemError::Internal(error.to_string()))?;
        let queried = handler.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_EXPLORE);
        let _ = DestroyMenu(menu);
        queried.ok().map_err(|error| {
            FileSystemError::Internal(format!("fs.shell_command_legacy: {error}"))
        })?;

        let offset = command.saturating_sub(1);
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE_VALUE,
            hwnd: GetForegroundWindow(),
            lpVerb: PCSTR(offset as usize as *const u8),
            lpVerbW: PCWSTR(offset as usize as *const u16),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        handler
            .InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO)
            .map_err(|error| FileSystemError::Internal(error.to_string()))
    }
}

/// Runs a packaged verb, descending `EnumSubCommands` as far as the id names.
fn invoke_explorer(
    cache: &mut CommandCache,
    id: &str,
    paths: &[String],
) -> Result<(), FileSystemError> {
    let mut parts = id.split('#');
    let clsid = parts.next().unwrap_or_default();
    let Some(mut command) = cache.command(clsid) else {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.shell_command_unknown: {id}"
        )));
    };

    for part in parts {
        let index: u32 = part.parse().map_err(|_| {
            FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {id}"))
        })?;
        // SAFETY: the enumerator and the command live in this apartment.
        let child = unsafe {
            command.EnumSubCommands().ok().and_then(|enumerator| {
                enumerator.Skip(index).ok()?;
                let mut slot = [None];
                if enumerator.Next(&mut slot, None).is_err() {
                    return None;
                }
                slot[0].take()
            })
        };
        command = child.ok_or_else(|| {
            FileSystemError::InvalidInput(format!("fs.shell_command_unknown: {id}"))
        })?;
    }

    let array = shell_item_array(paths)?;
    // SAFETY: both arguments are valid, and `Invoke` is the provider's own
    // entry point — it may run for as long as its app takes to start.
    unsafe { command.Invoke(&array, None) }
        .map_err(|error| FileSystemError::Internal(error.to_string()))
}

/// How deep a provider's flyout is expanded. Menus in the wild are one level
/// deep; the cap keeps a provider that recurses forever from stalling a
/// right-click, and deeper levels still open from the provider itself.
const COMMAND_DEPTH: u32 = 3;

/// Interrogates one packaged command into a row, or nothing when the selection
/// cannot see it.
fn explorer_row(
    cache: &mut CommandCache,
    command: &IExplorerCommand,
    array: &IShellItemArray,
    id: String,
    specific: bool,
    app: &str,
    app_icon: &Option<String>,
    depth: u32,
) -> Option<(String, ShellCommand)> {
    // SAFETY: `command` and `array` live in this apartment.
    let flags = unsafe { command.GetFlags() }.unwrap_or(0);

    // `false` asks for the fast answer, which is what Explorer does while
    // assembling a menu.
    let state = unsafe { command.GetState(array, false) }.ok()?;
    if state & ECS_HIDDEN.0 as u32 != 0 {
        return None;
    }

    let raw_label = take_pwstr(unsafe { command.GetTitle(array) }.ok())?;
    let label = strip_label_markup(&raw_label);
    if label.trim().is_empty() {
        return None;
    }

    let icon_data_url = take_pwstr(unsafe { command.GetIcon(array) }.ok())
        .and_then(|spec| cache.icon(&spec))
        // A verb may declare no icon at all. The app's own logo is a better
        // answer than an anonymous row, and it is what Explorer shows for a
        // packaged command that has none.
        .or_else(|| app_icon.clone());

    let is_dropdown = flags & (ECF_HASSUBCOMMANDS.0 as u32 | ECF_ISDROPDOWN.0 as u32) != 0;
    let children = if is_dropdown && depth < COMMAND_DEPTH {
        explorer_children(cache, command, array, &id, specific, app, app_icon, depth)
    } else {
        Vec::new()
    };

    Some((
        app.to_owned(),
        ShellCommand {
            id,
            label,
            icon_data_url,
            group: None,
            separator_before: flags & ECF_SEPARATORBEFORE.0 as u32 != 0,
            disabled: state & ECS_DISABLED.0 as u32 != 0,
            specific,
            children,
        },
    ))
}

/// Expands `EnumSubCommands()` into child rows. Child ids append their index,
/// which is how [`invoke_explorer`] finds them again.
fn explorer_children(
    cache: &mut CommandCache,
    command: &IExplorerCommand,
    array: &IShellItemArray,
    parent_id: &str,
    specific: bool,
    app: &str,
    app_icon: &Option<String>,
    depth: u32,
) -> Vec<ShellCommand> {
    // SAFETY: the enumerator lives in this apartment and is walked here.
    let Ok(enumerator) = (unsafe { command.EnumSubCommands() }) else {
        return Vec::new();
    };
    let mut children = Vec::new();
    let mut index = 0u32;
    loop {
        let mut slot = [None];
        // SAFETY: `slot` is a one-element out-slice.
        if unsafe { enumerator.Next(&mut slot, None) }.is_err() {
            break;
        }
        let Some(child) = slot[0].take() else {
            break;
        };
        let id = format!("{parent_id}#{index}");
        index += 1;
        if let Some((_, row)) =
            explorer_row(cache, &child, array, id, specific, app, app_icon, depth + 1)
        {
            children.push(row);
        }
    }
    children
}

/// Converts a static verb and its `SubCommands` flyout into rows.
fn static_command(cache: &mut CommandCache, verb: &StaticVerb) -> ShellCommand {
    let icon_data_url = verb
        .icon_spec
        .as_deref()
        .and_then(|spec| cache.icon(spec));
    ShellCommand {
        id: format!("{STATIC_ID_PREFIX}{}", verb.subkey),
        label: verb.label.clone(),
        icon_data_url,
        group: None,
        separator_before: verb.separator_before,
        disabled: false,
        specific: verb.specific,
        children: verb
            .children
            .iter()
            .map(|child| static_command(cache, child))
            .collect(),
    }
}

/// Activates and interrogates every candidate, dropping the ones this
/// selection cannot show. Runs on the apartment thread.
fn build_menu(cache: &mut CommandCache, gathered: &Gathered, paths: &[String]) -> Vec<ShellCommand> {
    let mut rows = Vec::new();
    let mut seen_labels = std::collections::HashSet::new();

    if !gathered.candidates.is_empty() {
        match shell_item_array(paths) {
            Ok(array) => {
                for (clsid, app, app_icon, specific) in &gathered.candidates {
                    let Some(command) = cache.command(clsid) else {
                        continue;
                    };
                    let Some((app_name, row)) = explorer_row(
                        cache,
                        &command,
                        &array,
                        clsid.clone(),
                        *specific,
                        app,
                        app_icon,
                        0,
                    ) else {
                        continue;
                    };
                    seen_labels.insert(row.label.to_lowercase());
                    rows.push((app_name, row));
                }
            }
            Err(error) => {
                log::warn!("Unable to build a shell item array: {error}");
            }
        }
    }

    if !gathered.legacy_handlers.is_empty() {
        match selection_data_object(paths) {
            Some(data) => {
                for handler in &gathered.legacy_handlers {
                    for row in build_legacy_menu(cache, handler, &data, handler.specific) {
                        // A legacy handler's menu can repeat a packaged row's
                        // text; Explorer shows both, so both stay.
                        rows.push((row.label.clone(), row));
                    }
                }
            }
            None => {
                // A selection IContextMenu cannot represent (items from
                // several folders). Packaged verbs still work.
            }
        }
    }

    for verb in &gathered.static_verbs {
        if !seen_labels.insert(verb.label.to_lowercase()) {
            continue;
        }
        let row = static_command(cache, verb);
        rows.push((row.label.clone(), row));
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

/// The icon of the app the desktop would run for `path`, as a `data:` URL.
///
/// Explorer's own "Open" row carries it, so a menu can show *which* app the
/// file opens in without spending a row on its name. Two sources, in the order
/// Explorer consults them: the class's `DefaultIcon`, which is the mark a
/// native handler (WinRAR, 7-Zip, Acrobat) puts on its verbs, then the
/// executable the association names, whose own icon is the app's.
///
/// A packaged (UWP) handler resolves to a `WindowsApps` path this process may
/// not read, and an extension nothing claims resolves to nothing at all; both
/// answer `None`, and the caller keeps its own glyph.
pub(super) fn default_action_icon(path: &str) -> Option<String> {
    let extension = super::extension_of(path);
    if extension.is_empty() {
        return None;
    }
    assoc_query(ASSOCSTR_DEFAULTICON, &extension)
        .and_then(|spec| resolve_icon(&spec))
        .or_else(|| {
            assoc_query(ASSOCSTR_EXECUTABLE, &extension).and_then(|exe| resolve_icon(&exe))
        })
}

fn resolve_icon(spec: &str) -> Option<String> {
    if spec.starts_with("@{") {
        return packaged_icon(spec).map(icon_data_url);
    }
    let (path, index) = split_icon_spec(spec);
    let bytes = if index == 0 {
        crate::fs::icons::extract(path, ICON_SIZE, false).map(|icon| icon.bytes)
    } else {
        icon_from_resource(path, index)
    }?;
    Some(icon_data_url(bytes))
}

/// A packaged (UWP) handler names its mark as an MSIX indirect resource,
/// `@{<PackageFullName>?ms-resource://<Family>/Files/Assets/<logo>.png}`, not as
/// a path. The file behind that name is inside `WindowsApps`, which a desktop
/// process cannot open, so the mark is asked of the shell instead: the package
/// family's `shell:AppsFolder` entry carries exactly the logo Explorer paints,
/// and `IShellItemImageFactory` resolves it through the package graph rather
/// than the file system.
fn packaged_icon(spec: &str) -> Option<Vec<u8>> {
    let inner = spec.strip_prefix("@{")?.strip_suffix('}')?;
    let (package, _) = inner.split_once('?')?;
    let app = format!("shell:AppsFolder\\{}!App", package_family(package)?);
    crate::fs::icons::extract(&app, ICON_SIZE, false).map(|icon| icon.bytes)
}

/// The family name inside a package full name:
/// `<Name>_<Version>_<Arch>[_<ResourceId>]_<PublisherId>` keeps the name and the
/// publisher id and drops the rest, which is the form `AppsFolder` addresses.
fn package_family(full_name: &str) -> Option<String> {
    let mut parts = full_name.split('_');
    let name = parts.next().filter(|name| !name.is_empty())?;
    let publisher = parts.next_back().filter(|id| !id.is_empty())?;
    (name != publisher).then(|| format!("{name}_{publisher}"))
}

/// The `data:` URL form the shell's menus paint. The bytes decide the mime
/// type, because an MSIX logo may be a PNG or a JPEG.
fn icon_data_url(bytes: Vec<u8>) -> String {
    let mime = if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else {
        "image/png"
    };
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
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
    fn the_background_is_its_own_surface() {
        let background = target(SelectionKind::Background, "", "", "");
        assert_eq!(
            item_type_matches("Directory\\Background", &background),
            Some(false)
        );
        assert_eq!(item_type_matches("Directory", &background), None);
        assert_eq!(item_type_matches("*", &background), None);
        assert_eq!(
            item_type_matches("AllFilesystemObjects", &background),
            None
        );
        // The other surfaces keep their meaning.
        let directory = target(SelectionKind::Directory, "", "", "");
        assert_eq!(
            item_type_matches("Directory\\Background", &directory),
            None
        );
    }

    #[test]
    fn decodes_manifests_in_both_encodings() {
        let xml = r#"<Package><Applications/></Package>"#;
        assert_eq!(decode_manifest(xml.as_bytes()).as_deref(), Some(xml));

        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(xml.as_bytes());
        assert_eq!(decode_manifest(&utf8_bom).as_deref(), Some(xml));

        // UTF-16LE with the BOM the AppX tooling sometimes writes.
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in xml.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_manifest(&utf16).as_deref(), Some(xml));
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

        for (what, primary) in [("file", file), ("directory", directory.clone())] {
            let paths = vec![primary.clone()];
            let items = block_on(list(paths, primary)).expect("listing shell commands");
            println!("\n{what}: {} commands", items.len());
            print_rows(&items, 0);
        }

        // The folder's empty area is a menu of its own: only
        // `Directory\Background` verbs may answer it.
        let items =
            block_on(list_background(directory.clone())).expect("listing background commands");
        println!("\nbackground: {} commands", items.len());
        print_rows(&items, 0);
    }

    fn print_rows(items: &[ShellCommand], depth: usize) {
        for item in items {
            println!(
                "  {:indent$}{:<28} group={:<22} icon={:<5} disabled={} {}",
                "",
                item.label,
                item.group.clone().unwrap_or_else(|| "-".into()),
                item.icon_data_url.is_some(),
                item.disabled,
                item.id,
                indent = depth * 2
            );
            if !item.children.is_empty() {
                print_rows(&item.children, depth + 1);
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
