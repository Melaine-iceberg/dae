//! Unified async & blocking task scheduler for `dae`.
//!
//! Inspired by Yazi's `yazi-scheduler`: every background subsystem — thumbnails,
//! document rendering, preview reads, speculative preloads, Git status scans,
//! tag enrichment, folder size walks, file index crawls, and symlink checks —
//! shares one central registry of concurrency quotas, priority lanes, and
//! hierarchical cancellation scopes (`TaskScope`).

mod limiter;
mod scope;
#[cfg(test)]
mod tests;
mod thumbnails;

use std::sync::{Arc, OnceLock};

pub use limiter::{LaneMetrics, LanePermit, Priority, SchedulerConfig, SchedulerSnapshot, TaskLane};
pub use scope::{CancellationToken, TaskScope};
pub use thumbnails::ThumbnailCancelRegistry;

use limiter::PriorityLimiter;

/// Returns the process-wide scheduler singleton.
pub fn global() -> &'static Arc<TaskScheduler> {
    TaskScheduler::global()
}

/// Process-wide (and test-constructible) task scheduler coordinating lane
/// concurrency quotas, priority queueing, cancellation wakeups, and directory
/// thumbnail cancellation epochs.
pub struct TaskScheduler {
    config: SchedulerConfig,
    lanes: [PriorityLimiter; TaskLane::COUNT],
    thumbnails: ThumbnailCancelRegistry,
}

impl TaskScheduler {
    /// Returns the process-wide scheduler singleton.
    pub fn global() -> &'static Arc<TaskScheduler> {
        static GLOBAL: OnceLock<Arc<TaskScheduler>> = OnceLock::new();
        GLOBAL.get_or_init(|| Self::new(SchedulerConfig::default()))
    }

    /// Constructs an isolated scheduler with the given lane limits.
    pub fn new(config: SchedulerConfig) -> Arc<Self> {
        let lanes = TaskLane::ALL.map(|lane| PriorityLimiter::new(config.limit(lane)));
        Arc::new(Self {
            config,
            lanes,
            thumbnails: ThumbnailCancelRegistry::new(),
        })
    }

    /// Returns the configured concurrency limit for `lane`.
    pub fn lane_limit(&self, lane: TaskLane) -> usize {
        self.config.limit(lane)
    }

    /// Acquires a permit on `lane` asynchronously, honoring `priority` and
    /// `cancel`. Returns `None` if `cancel` triggers before a permit is used.
    pub async fn acquire(
        &self,
        lane: TaskLane,
        priority: Priority,
        cancel: &CancellationToken,
    ) -> Option<LanePermit> {
        self.lanes[lane as usize].acquire(priority, cancel).await
    }

    /// Acquires a permit on `lane` by blocking the current thread, honoring
    /// `priority` and `cancel`. Returns `None` if cancelled.
    pub fn acquire_blocking(
        &self,
        lane: TaskLane,
        priority: Priority,
        cancel: &CancellationToken,
    ) -> Option<LanePermit> {
        self.lanes[lane as usize].acquire_blocking(priority, cancel)
    }

    /// Wakes all blocking waiters across every lane so newly cancelled tokens
    /// exit immediately instead of waiting out the poll slice.
    pub fn notify_cancellation(&self) {
        for lane in &self.lanes {
            lane.notify_all();
        }
    }

    /// Creates a new `TaskScope` bound to this scheduler.
    pub fn scope(self: &Arc<Self>) -> TaskScope {
        TaskScope::new(Arc::clone(self))
    }

    /// Current monotonic epoch for directory thumbnail cancellation checks.
    pub fn thumbnail_epoch(&self) -> u64 {
        self.thumbnails.current_epoch()
    }

    /// Cancels queued thumbnails belonging to `dir` (and descendants when
    /// `recursive` is true) submitted before this call.
    pub fn cancel_directory_thumbnails(&self, dir: &str, recursive: bool) {
        self.thumbnails.cancel_directory(dir, recursive);
    }

    /// Returns `true` if a thumbnail for `file_path` submitted at
    /// `submit_epoch` has been superseded by a directory cancellation.
    pub fn is_thumbnail_cancelled(&self, file_path: &str, submit_epoch: u64) -> bool {
        self.thumbnails.is_cancelled(file_path, submit_epoch)
    }

    /// Records start of a task managed by an external pool (e.g., C++
    /// `QThreadPool` thumbnail or document providers).
    pub fn record_external_start(&self, lane: TaskLane) {
        self.lanes[lane as usize].record_external_start();
    }

    /// Records cancellation of an external-pool task skipped before starting.
    pub fn record_external_cancelled(&self, lane: TaskLane) {
        self.lanes[lane as usize].record_external_cancelled();
    }

    /// Records completion (or mid-flight cancellation) of a task managed by an
    /// external pool, always pairing with [`Self::record_external_start`].
    pub fn record_external_finish(&self, lane: TaskLane, cancelled: bool) {
        self.lanes[lane as usize].record_external_finish(cancelled);
    }

    /// Captures a point-in-time metrics snapshot across all lanes.
    pub fn snapshot(&self) -> SchedulerSnapshot {
        let lanes = TaskLane::ALL.map(|lane| self.lanes[lane as usize].metrics(lane));
        SchedulerSnapshot { lanes }
    }
}
