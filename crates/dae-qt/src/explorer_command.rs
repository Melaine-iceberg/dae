//! The packaged Explorer "Open with dae" command.
//!
//! MSIX virtualises `HKCU\Software\Classes`, so the context-menu entries the
//! portable build writes are invisible to Explorer. A packaged app declares
//! them in the manifest instead: `desktop4:FileExplorerContextMenus` names a
//! CLSID and `com:ExeServer` says how to activate it. This module is the
//! server behind that CLSID — a small `IExplorerCommand` that forwards the
//! selected paths to a normal dae launch, where the single-instance claim
//! hands them to the running window.
//!
//! `main` checks for `-ExplorerCommand` before Qt exists: COM activation must
//! not create a second shell, take the instance lock or load QML.
//!
//! The CLSID is duplicated in `Package.appxmanifest`; both spellings must
//! change together or Explorer shows a verb that cannot start its server.

use std::time::Duration;

use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOTIMPL, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoRegisterClassObject,
    CoRevokeClassObject, CoTaskMemFree, IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray,
    SHStrDupW, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_QUIT,
};
use windows::core::{Error, GUID, Interface, Ref, Result, implement};

/// The class id `Package.appxmanifest` registers.
pub const CLSID: GUID = GUID::from_u128(0xB6B3F5F3_7C3B_4A1E_9A3E_2F0C7D1B8E42);

/// The argument the manifest's `com:ExeServer` passes.
pub const ARG: &str = "-ExplorerCommand";

/// Runs the COM server until Explorer releases it (or the idle timeout).
/// Returns the process exit code.
pub fn run() -> i32 {
    unsafe {
        // An ExeServer must have COM up before the class object; an already
        // initialised apartment (`S_FALSE` or `RPC_E_CHANGED_MODE`) is fine.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let factory: IClassFactory = Factory.into();
        let cookie = match CoRegisterClassObject(
            &CLSID,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        ) {
            Ok(cookie) => cookie,
            Err(_) => return 1,
        };

        // Explorer keeps the server alive after the menu closes, and a
        // windowless dae.exe is not something to leave behind. Forty-five
        // seconds covers the menu being open that long without an invocation.
        let thread = GetCurrentThreadId();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(45));
            let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
        });

        let mut message = MSG::default();
        // SAFETY: the loop pumps this thread's activation messages; a zero or
        // negative `GetMessageW` is `WM_QUIT`.
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = CoRevokeClassObject(cookie);
    }
    0
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<windows::core::IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if !punkouter.is_null() {
            return Err(Error::from_hresult(CLASS_E_NOAGGREGATION));
        }
        let command: IExplorerCommand = Command.into();
        // SAFETY: `riid`/`ppvobject` are the arguments COM passed in, and the
        // object implements both `IUnknown` and `IExplorerCommand`.
        let result = unsafe { command.query(riid, ppvobject) };
        result.ok()
    }

    fn LockServer(&self, _flock: windows::core::BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(IExplorerCommand)]
struct Command;

impl IExplorerCommand_Impl for Command_Impl {
    fn GetTitle(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
        // SAFETY: the literal is static and `SHStrDupW` allocates with
        // CoTaskMemAlloc, which is the ownership the interface documents.
        unsafe { SHStrDupW(windows::core::w!("用 dae 打开")) }
    }

    fn GetIcon(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(CLSID)
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _slow_ok: windows::core::BOOL) -> Result<u32> {
        // A verb with no items has nothing to open; Explorer greys it out.
        let count = unsafe { items.ok()?.GetCount() }?;
        Ok(if count == 0 {
            ECS_HIDDEN.0 as u32
        } else {
            ECS_ENABLED.0 as u32
        })
    }

    fn Invoke(
        &self,
        items: Ref<IShellItemArray>,
        _bind: Ref<windows::Win32::System::Com::IBindCtx>,
    ) -> Result<()> {
        let items = items.ok()?;
        let count = unsafe { items.GetCount() }?;
        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            // SAFETY: `index` is in range; the returned strings are released
            // with CoTaskMemFree immediately after conversion.
            let item = unsafe { items.GetItemAt(index) }?;
            let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }?;
            let text = unsafe { name.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
            if !text.is_empty() {
                paths.push(text);
            }
        }
        if paths.is_empty() {
            return Ok(());
        }

        // The normal launch path: the single-instance claim forwards these to
        // the window that is already open.
        let executable = std::env::current_exe()
            .map_err(|_| Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        let mut child = std::process::Command::new(executable);
        child.args(&paths);
        if child.spawn().is_err() {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<windows::Win32::UI::Shell::IEnumExplorerCommand> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vtable is wired: the same calls Explorer makes reach this object
    /// with the flags the manifest advertises.
    #[test]
    fn the_command_object_answers_its_flags_and_name() {
        let command: IExplorerCommand = Command.into();
        // SAFETY: the object is valid for the calls and neither takes an item
        // array it would dereference.
        unsafe {
            assert_eq!(command.GetFlags().expect("flags"), ECF_DEFAULT.0 as u32);
            assert_eq!(command.GetCanonicalName().expect("canonical name"), CLSID);
        }
    }
}
