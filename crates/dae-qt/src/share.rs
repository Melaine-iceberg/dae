//! The Windows share sheet, reached from the file manager's context menu.
//!
//! Sharing is a Windows-only capability here. The entry point is the
//! `IDataTransferManagerInterop` that Raymond Chen's two-part post describes:
//! a desktop process has no `CoreWindow`, so the `ForWindow` variants are the
//! only way to show the sheet and to hand it data. The sheet's data request is
//! answered by a `TypedEventHandler` registered on the window's
//! `DataTransferManager`; the handler installs the selected items as storage
//! items.
//!
//! The whole sequence runs on a worker thread, never on the caller's: every
//! step is either a blocking `IAsyncOperation::get()` or a shell dialog call,
//! and the caller is the Qt GUI thread whose test is whether the click returns.
//! `share_paths` therefore only validates and spawns; failures from the worker
//! go to the log, and the sheet reports its own errors to the user.
//!
//! A selection may mix files and folders. WinRT has two concrete storage types
//! (`StorageFile`, `StorageFolder`) and one interface they share, so each path
//! is resolved through the type it actually is and crosses back as an
//! `AgileReference<IStorageItem>`, which is what WinRT defines for handing an
//! apartment-bound object to another apartment.
//!
//! The last registration is kept alive for the window: the sheet may fire the
//! handler after `ShowShareUIForWindow` returns, and the handler object must
//! outlive that call. A new share replaces the previous registration.

/// Whether this build has a system share sheet.
pub fn supported() -> bool {
    cfg!(windows)
}

/// Opens the share sheet for `paths` on the window `handle`.
///
/// Returns false only when the call cannot be started at all: the platform has
/// no share sheet, the window handle is unknown, or the selection is empty. The
/// sheet itself opens asynchronously, so a failure from it is logged rather
/// than reported here.
pub fn share_paths(paths: &[String], handle: f64) -> bool {
    #[cfg(windows)]
    {
        if !supported() || handle <= 0.0 || paths.is_empty() {
            return false;
        }
        let paths = paths.to_vec();
        return std::thread::Builder::new()
            .name("dae-share".into())
            .spawn(move || {
                if let Err(error) = windows_share::share(&paths, handle) {
                    log::warn!("dae-share: {error}");
                }
            })
            .is_ok();
    }
    #[cfg(not(windows))]
    {
        let _ = (paths, handle);
        false
    }
}

#[cfg(windows)]
mod windows_share {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use windows::ApplicationModel::DataTransfer::{
        DataPackage, DataRequest, DataRequestedEventArgs, DataTransferManager,
    };
    use windows::core::{AgileReference, Error, HSTRING, Interface, Ref, Result};
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::{IStorageItem, StorageFile, StorageFolder};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::{
        RO_INIT_MULTITHREADED, RoInitialize,
    };
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;
    use windows_collections::{IIterable, IIterable_Impl, IIterator, IIterator_Impl};

    /// A resolved set of storage items, kept alive between the share request
    /// and the sheet's callback. The sheet calls into the handler from its own
    /// thread, so this object is stored globally rather than per-thread.
    struct Registration {
        manager: DataTransferManager,
        /// Dropping the handler would invalidate the token; it is never read
        /// again, only kept alive until the next share replaces it.
        #[allow(dead_code)]
        handler: TypedEventHandler<DataTransferManager, DataRequestedEventArgs>,
        token: i64,
    }

    // The WinRT objects are agile (or, for the manager, only ever touched by
    // the thread that registered the handler); the mutex serializes the swap.
    unsafe impl Send for Registration {}

    static ACTIVE: Mutex<Option<Registration>> = Mutex::new(None);

    /// Resolves the selection, shows the sheet, and returns once it is up.
    pub(super) fn share(paths: &[String], handle: f64) -> Result<()> {
        let hwnd = HWND(handle as usize as *mut core::ffi::c_void);

        // The sheet and every blocking resolution below are apartment-bound.
        // An MTA has no message pump to starve, so `join()` cannot deadlock.
        // SAFETY: the worker thread initializes its own apartment and exits
        // after the sheet is up.
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }

        let items = resolve_items(paths)?;
        let resolved: Vec<IStorageItem> = items
            .iter()
            .filter_map(|item| item.resolve().ok())
            .collect();
        if resolved.is_empty() {
            return Err(Error::from(windows::Win32::Foundation::E_FAIL));
        }

        let interop: IDataTransferManagerInterop =
            windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
        // SAFETY: `hwnd` is the caller's live window handle.
        let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd) }?;

        let iterable: IIterable<IStorageItem> = StorageItems {
            items: resolved,
            index: AtomicUsize::new(0),
        }
        .into();

        // `TypedEventHandler::new` requires a `Send` closure, but the iterable
        // is a WinRT object, not a Rust value that crosses threads. The wrapper
        // is the narrowest way to say that.
        struct SendIterable(IIterable<IStorageItem>);
        // SAFETY: WinRT objects are referenced through an atomic refcount and
        // the only state behind this one is an `AtomicUsize` and immutable
        // storage items.
        unsafe impl Send for SendIterable {}
        // SAFETY: the inline handler is only ever shared by reference and
        // `SetStorageItems` does not mutate the iterable.
        unsafe impl Sync for SendIterable {}
        impl SendIterable {
            fn iterable(&self) -> &IIterable<IStorageItem> {
                &self.0
            }
        }

        let iterable = SendIterable(iterable);
        let handler = TypedEventHandler::new(
            move |_sender: Ref<DataTransferManager>,
                  args: Ref<DataRequestedEventArgs>| -> Result<()> {
                let args = args.ok()?;
                let request: DataRequest = args.Request()?;
                let data: DataPackage = request.Data()?;
                data.Properties()?.SetTitle(&HSTRING::from("dae"))?;
                data.SetStorageItems(iterable.iterable(), true)?;
                Ok(())
            },
        );

        let token = manager.DataRequested(&handler)?;

        {
            let mut active = ACTIVE.lock().expect("share registration poisoned");
            if let Some(previous) = active.take() {
                let _ = previous.manager.RemoveDataRequested(previous.token);
            }
            *active = Some(Registration {
                manager,
                handler,
                token,
            });
        }

        // SAFETY: `hwnd` is the caller's window; the call is what opens the
        // sheet and returns as soon as it is up.
        unsafe { interop.ShowShareUIForWindow(hwnd) }
    }

    /// Resolves each path to the WinRT type it actually is.
    ///
    /// Folders go through `GetFolderFromPathAsync`: passing one to
    /// `GetFileFromPathAsync` fails the whole share, which is why a mixed
    /// selection used to produce nothing.
    fn resolve_items(paths: &[String]) -> Result<Vec<AgileReference<IStorageItem>>> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            // The listing holds forward-slash paths; WinRT takes a Win32 path
            // and rejects the mixed form with ERROR_BAD_PATHNAME.
            let native = path.replace('/', "\\");
            let wide = HSTRING::from(native.as_str());
            let directory = std::fs::metadata(path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            let item: IStorageItem = if directory {
                StorageFolder::GetFolderFromPathAsync(&wide)?
                    .join()?
                    .cast()?
            } else {
                StorageFile::GetFileFromPathAsync(&wide)?.join()?.cast()?
            };
            items.push(AgileReference::new(&item)?);
        }
        Ok(items)
    }

    /// The iterable the share sheet walks. `First` returns a fresh cursor over
    /// the same items; `Current`/`MoveNext`/`GetMany` are the four methods
    /// `IIterator` defines.
    #[windows::core::implement(IIterable<IStorageItem>, IIterator<IStorageItem>)]
    struct StorageItems {
        items: Vec<IStorageItem>,
        /// Atomic because the sheet may read cursors from more than one
        /// thread; a cursor is only advanced by whoever owns it.
        index: AtomicUsize,
    }

    // SAFETY: `items` is immutable after construction and WinRT interface
    // pointers are reference-counted atomically; every method reads the slice
    // and only the cursor's `AtomicUsize` mutates. This is the same contract
    // `SendIterable` above relies on for the sheet's callback thread.
    unsafe impl Send for StorageItems {}
    // SAFETY: see `Send`.
    unsafe impl Sync for StorageItems {}

    impl IIterable_Impl<IStorageItem> for StorageItems_Impl {
        fn First(&self) -> Result<IIterator<IStorageItem>> {
            Ok(StorageItems {
                items: self.items.clone(),
                index: AtomicUsize::new(0),
            }
            .into())
        }
    }

    impl IIterator_Impl<IStorageItem> for StorageItems_Impl {
        fn Current(&self) -> Result<IStorageItem> {
            self.items
                .get(self.index.load(Ordering::Relaxed))
                .cloned()
                .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_BOUNDS))
        }

        fn HasCurrent(&self) -> Result<bool> {
            Ok(self.index.load(Ordering::Relaxed) < self.items.len())
        }

        fn MoveNext(&self) -> Result<bool> {
            let next = self.index.fetch_add(1, Ordering::Relaxed).saturating_add(1);
            Ok(next < self.items.len())
        }

        fn GetMany(&self, items: &mut [Option<IStorageItem>]) -> Result<u32> {
            let mut written = 0;
            let mut index = self.index.load(Ordering::Relaxed);
            while written < items.len() && index < self.items.len() {
                items[written] = self.items.get(index).cloned();
                index += 1;
                written += 1;
            }
            self.index.store(index, Ordering::Relaxed);
            Ok(written as u32)
        }
    }
}
