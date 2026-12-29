//! The seam between the code that *knows* things and the code that *draws* them.
//!
//! A module that has to tell the UI something takes `&dyn Host`. It never takes
//! a `tauri::AppHandle`, a webview, a window or a QML object. That is the whole
//! contract — one trait, one event enum — and it is the only thing in this
//! crate that is allowed to be shaped by the fact that a UI exists at all.
//!
//! # Why the event carries no `Serialize`
//!
//! The wire format belongs to the shell. The retired Tauri shell derived
//! `tauri_specta::Event` on its own struct and generated `src/bindings.ts` from
//! it; the Qt shell turns the same variant into a queued signal. Deriving
//! serialization here would let one shell's transport leak back into the
//! domain — which is how the retired Tauri shell ended up with a columnar
//! IPC codec sitting inside the directory-listing pipeline before it was
//! trimmed down to the shared row model in `fs::entry_codec`.
//!
//! # Why [`Host::emit`] is synchronous and returns nothing
//!
//! Its callers are OS watcher threads: `system_accent` and `system_theme` block
//! on a registry notification or a portal read for the life of the process. An
//! `async fn` would force those threads to become an executor, and a
//! `Result` would make every watcher invent a policy for "the window is gone".
//! The shell is expected to post and return — Tauri's `Emitter` already does,
//! and Qt's `qt_thread().queue(...)` will.
//!
//! # Why the enum is exhaustive
//!
//! Adding a variant must break every shell adapter at compile time. Marking
//! this `#[non_exhaustive]` would let a shell keep compiling while silently
//! dropping the new event — the failure mode this migration exists to leave
//! behind.

/// One thing the UI has to be told.
///
/// Deliberately flat and payload-only: an event says what moved, never how it
/// should look. Everything derived from a value (ink, hover, selection) is the
/// shell's business, as `src/lib/system-accent.ts` already assumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The OS light/dark preference moved. `Some(true)` dark, `Some(false)`
    /// light, `None` where the platform publishes no preference.
    SystemThemeChanged(Option<bool>),
    /// The OS accent colour moved, as the `#rrggbb` the CSS seam takes. `None`
    /// where the platform has no accent setting.
    SystemAccentChanged(Option<String>),
    /// One tick of a long file operation.
    ///
    /// Deliberately flat rather than a payload struct: the shell's wire type
    /// already exists (`file_system::progress::FileOperationProgress`, which
    /// owns the `explorer-file-operation-progress` name), and a second struct
    /// here would be a third definition of the same five fields. The mapping in
    /// `TauriHost` is field-by-field, so a field added on the wire side stops
    /// compiling rather than silently staying zero.
    FileOperationProgress {
        operation_id: String,
        operation: crate::progress::FileOperationKind,
        phase: crate::progress::FileOperationPhase,
        completed: u64,
        total: Option<u64>,
        current_path: Option<String>,
    },
    /// A directory changed. `names` empty means the change is *not attributable
    /// to a row* — the watcher errored or a backend only knows "something
    /// differs" — and the only honest answer is to re-read the directory.
    DirectoryChanged { path: String, names: Vec<String> },
    /// One batch of a streamed listing. The head (`read_directory`'s response)
    /// and these batches together form the complete directory.
    DirectoryEntries {
        stream_id: String,
        path: String,
        entries: Vec<crate::types::DirectoryEntry>,
        /// True on the final batch: the listing is complete.
        done: bool,
    },
    /// A transfer job moved through its lifecycle: slot taken, conflicts to
    /// answer, batch started, batch reported back. The state machine lives in
    /// `fs::jobs`; the shell only renders what these events say.
    TransferJob(crate::fs::jobs::JobEvent),
    /// The undo/redo stacks moved, so shortcut availability did too.
    UndoRedoChanged { can_undo: bool, can_redo: bool },
    /// A running total for one directory of a size scan.
    DirectorySizeProgress {
        operation_id: String,
        path: String,
        size: u64,
        /// Allocated-block total (`stx_blocks * 512` sum) on the final
        /// reading where the platform reports it; `None` while streaming
        /// and on platforms without block counts. `size` above stays the
        /// logical total on every platform.
        allocated_size: Option<u64>,
        /// True on the final reading for that directory.
        completed: bool,
    },
    /// Byte progress for one file of a checksum run, and the report that ends it.
    FileHashProgress {
        operation_id: String,
        path: String,
        bytes_read: u64,
        total_bytes: u64,
        /// False while the read runs; true on the final report.
        completed: bool,
        /// Present only in the successful final report.
        digests: Option<crate::hashing::FileHashDigests>,
        /// Present only when the final report carries a failure.
        error: Option<String>,
    },
}

/// What a module needs in order to report. Implemented once per shell.
pub trait Host: Send + Sync + 'static {
    /// Deliver `event` to the UI. Must not block: called from OS watcher
    /// threads and, later, from file-system worker threads.
    fn emit(&self, event: Event);

    /// Runs `job` on the shell's UI thread.
    ///
    /// Only the platform integrations that talk to a UI-owned framework need
    /// this — macOS reaches its services machinery through the application
    /// object, which exists on the main thread alone. The default runs the job
    /// inline, which is right for the test doubles and for any caller that is
    /// already on that thread; a shell with a real event loop overrides it.
    /// Must not block either: the job is queued, not awaited.
    fn run_on_ui_thread(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        job();
    }
}

/// Test doubles for modules that report through the seam.
///
/// Public rather than `#[cfg(test)]` because tests in other crates drive it
/// (`system_theme`, `system_accent`), and a `cfg(test)` item is invisible to a
/// dependent crate. It records instead of delivering, so a test can assert that
/// a module goes through the seam and hands its reading over unchanged.
pub mod testing {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct RecordingHost {
        events: Mutex<Vec<Event>>,
    }

    impl RecordingHost {
        pub fn take(&self) -> Vec<Event> {
            std::mem::take(&mut *self.events.lock().expect("poisoned"))
        }
    }

    impl Host for RecordingHost {
        fn emit(&self, event: Event) {
            self.events.lock().expect("poisoned").push(event);
        }
    }
}
