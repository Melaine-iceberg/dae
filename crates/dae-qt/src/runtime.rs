//! One Tokio runtime for the shell.
//!
//! `dae_core` hands its long operations to `tokio::task::spawn_blocking`, so a
//! caller has to be inside a reactor. The Tauri shell inherits Tauri's; the Qt
//! shell starts its own once and shares it between the commands and the
//! sidebar, which keeps the thread pool bounded by one configuration rather
//! than one per QObject.

use std::future::Future;
use std::sync::OnceLock;

use dae_core::scheduler::{self, CancellationToken, Priority, TaskLane};
use tokio::runtime::{Builder, Runtime};

pub(crate) fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .enable_all()
            .thread_name("dae-io")
            .build()
            .expect("failed to create the dae I/O runtime")
    })
}

fn preload_runtime() -> &'static Runtime {
    static PRELOAD: OnceLock<Runtime> = OnceLock::new();
    PRELOAD.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(2)
            .enable_all()
            .thread_name("dae-preload")
            .build()
            .expect("failed to create the dae preload runtime")
    })
}

/// Runs `future` on the shared runtime. Errors are the future's business; this
/// helper exists so no caller has to unwrap the runtime handle.
pub(crate) fn spawn<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    runtime().spawn(future);
}

/// Runs `future` inside the unified [`scheduler::TaskScheduler`] under `lane`,
/// `priority`, and `cancel`. Speculative preview preloads stay isolated on
/// the dedicated `dae-preload` runtime.
pub(crate) fn spawn_in_lane<F>(
    lane: TaskLane,
    priority: Priority,
    cancel: CancellationToken,
    future: F,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let target = match lane {
        TaskLane::PreviewPreload => preload_runtime(),
        _ => runtime(),
    };
    target.spawn(async move {
        let Some(_permit) = scheduler::global().acquire(lane, priority, &cancel).await else {
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        future.await;
    });
}

/// The lane speculative work runs on: preview preloads today. Its own worker
/// and blocking pool, because `spawn_blocking` inside a future lands on the
/// *current* runtime's pool — sharing the interactive one would let a
/// speculative read take a thread a selection or a listing is waiting on.
/// One worker serializes the speculation; two blocking threads let a slow
/// read overlap with the next file's stat without ever scaling up.
#[allow(dead_code)]
pub(crate) fn spawn_preload<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    preload_runtime().spawn(future);
}
