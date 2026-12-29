//! Priority-ordered concurrency limiter supporting both async and blocking waiters.

use std::cmp::Ordering as CmpOrdering;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::fs::vfs::CancellationToken;

/// Scheduling priority within a [`TaskLane`]. Lower numeric values execute first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Priority {
    High = 0,
    Normal = 1,
    Low = 2,
    Background = 3,
}

/// Distinct resource lanes managed by [`crate::scheduler::TaskScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TaskLane {
    ThumbnailImage = 0,
    ThumbnailSystem = 1,
    Document = 2,
    Preview = 3,
    PreviewPreload = 4,
    Git = 5,
    Tags = 6,
    DirectorySize = 7,
    FileIndex = 8,
    LinkCheck = 9,
    Extension = 10,
}

impl TaskLane {
    pub const COUNT: usize = 11;

    pub const ALL: [Self; Self::COUNT] = [
        Self::ThumbnailImage,
        Self::ThumbnailSystem,
        Self::Document,
        Self::Preview,
        Self::PreviewPreload,
        Self::Git,
        Self::Tags,
        Self::DirectorySize,
        Self::FileIndex,
        Self::LinkCheck,
        Self::Extension,
    ];

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::ThumbnailImage),
            1 => Some(Self::ThumbnailSystem),
            2 => Some(Self::Document),
            3 => Some(Self::Preview),
            4 => Some(Self::PreviewPreload),
            5 => Some(Self::Git),
            6 => Some(Self::Tags),
            7 => Some(Self::DirectorySize),
            8 => Some(Self::FileIndex),
            9 => Some(Self::LinkCheck),
            10 => Some(Self::Extension),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ThumbnailImage => "thumbnail_image",
            Self::ThumbnailSystem => "thumbnail_system",
            Self::Document => "document",
            Self::Preview => "preview",
            Self::PreviewPreload => "preview_preload",
            Self::Git => "git",
            Self::Tags => "tags",
            Self::DirectorySize => "directory_size",
            Self::FileIndex => "file_index",
            Self::LinkCheck => "link_check",
            Self::Extension => "extension",
        }
    }
}

/// Per-lane concurrency quotas calibrated to platform benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    limits: [usize; TaskLane::COUNT],
}

impl SchedulerConfig {
    /// Creates a config with the provided limits array (clamping every lane to at least 1).
    pub fn from_limits(mut limits: [usize; TaskLane::COUNT]) -> Self {
        for limit in &mut limits {
            *limit = (*limit).max(1);
        }
        Self { limits }
    }

    /// Returns the concurrency quota for `lane`.
    pub fn limit(&self, lane: TaskLane) -> usize {
        self.limits[lane as usize]
    }

    /// Returns a new config with `lane`'s limit updated (clamped to at least 1).
    pub fn with_limit(mut self, lane: TaskLane, limit: usize) -> Self {
        self.limits[lane as usize] = limit.max(1);
        self
    }
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map_or(4, |count| count.get());
        let thumbnail_system = if cfg!(windows) {
            2
        } else if cfg!(any(target_os = "linux", target_os = "macos")) {
            8
        } else {
            2
        };

        let mut limits = [1; TaskLane::COUNT];
        limits[TaskLane::ThumbnailImage as usize] = 6;
        limits[TaskLane::ThumbnailSystem as usize] = thumbnail_system;
        limits[TaskLane::Document as usize] = 4;
        limits[TaskLane::Preview as usize] = 2;
        limits[TaskLane::PreviewPreload as usize] = 1;
        limits[TaskLane::Git as usize] = cpus.clamp(2, 4);
        limits[TaskLane::Tags as usize] = 2;
        limits[TaskLane::DirectorySize as usize] = 2;
        limits[TaskLane::FileIndex as usize] = 1;
        limits[TaskLane::LinkCheck as usize] = 2;
        limits[TaskLane::Extension as usize] = 2;
        Self { limits }
    }
}

/// Metrics snapshot for a single [`TaskLane`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneMetrics {
    pub lane: TaskLane,
    pub limit: usize,
    pub active: usize,
    pub queued: usize,
    pub completed: u64,
    pub cancelled: u64,
}

/// Metrics snapshot across all [`TaskLane`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerSnapshot {
    pub lanes: [LaneMetrics; TaskLane::COUNT],
}

impl SchedulerSnapshot {
    pub fn lane(&self, lane: TaskLane) -> LaneMetrics {
        self.lanes[lane as usize]
    }
}

enum WaiterKind {
    Async(oneshot::Sender<()>),
    Blocking(Arc<AtomicBool>),
}

struct PendingWaiter {
    priority: Priority,
    seq: u64,
    cancel: CancellationToken,
    kind: WaiterKind,
}

impl PartialEq for PendingWaiter {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}

impl Eq for PendingWaiter {}

impl PartialOrd for PendingWaiter {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for PendingWaiter {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // BinaryHeap is a max-heap: reverse priority (so High wins) and reverse seq (so FIFO).
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct LimiterState {
    active: usize,
    queued: usize,
    next_seq: u64,
    waiters: BinaryHeap<PendingWaiter>,
}

struct LimiterInner {
    limit: usize,
    state: Mutex<LimiterState>,
    wake: Condvar,
    active_metric: AtomicUsize,
    queued_metric: AtomicUsize,
    completed_metric: AtomicU64,
    cancelled_metric: AtomicU64,
}

impl LimiterInner {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            state: Mutex::new(LimiterState {
                active: 0,
                queued: 0,
                next_seq: 0,
                waiters: BinaryHeap::new(),
            }),
            wake: Condvar::new(),
            active_metric: AtomicUsize::new(0),
            queued_metric: AtomicUsize::new(0),
            completed_metric: AtomicU64::new(0),
            cancelled_metric: AtomicU64::new(0),
        })
    }

    fn release_one(&self, record_completed: bool) {
        if record_completed {
            self.completed_metric.fetch_add(1, Ordering::Relaxed);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.release_locked(&mut state);
    }

    fn release_locked(&self, state: &mut LimiterState) {
        let mut handed_off = false;
        while let Some(waiter) = state.waiters.pop() {
            state.queued = state.queued.saturating_sub(1);
            self.queued_metric.store(state.queued, Ordering::Relaxed);
            match waiter.kind {
                WaiterKind::Async(tx) => {
                    if waiter.cancel.is_cancelled() {
                        self.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    if tx.send(()).is_ok() {
                        // Permit transfers directly; `active` stays unchanged.
                        handed_off = true;
                        break;
                    }
                    // Future was dropped before wakeup; keep looking.
                    self.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                }
                WaiterKind::Blocking(granted) => {
                    // Claim the waiter slot first so a self-cancelled blocking
                    // waiter is not counted a second time here.
                    if granted
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        continue;
                    }
                    if waiter.cancel.is_cancelled() {
                        self.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    handed_off = true;
                    self.wake.notify_all();
                    break;
                }
            }
        }
        if !handed_off {
            state.active = state.active.saturating_sub(1);
            self.active_metric.store(state.active, Ordering::Relaxed);
        }
    }
}

/// RAII concurrency permit for a [`TaskLane`]. Dropping it releases the slot
/// (or hands it directly to the highest-priority live waiter).
pub struct LanePermit {
    inner: Arc<LimiterInner>,
    count_as_completed: bool,
}

impl Drop for LanePermit {
    fn drop(&mut self) {
        self.inner.release_one(self.count_as_completed);
    }
}

pub(crate) struct PriorityLimiter {
    inner: Arc<LimiterInner>,
}

const BLOCKING_POLL_INTERVAL: Duration = Duration::from_millis(25);

impl PriorityLimiter {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            inner: LimiterInner::new(limit),
        }
    }

    pub(crate) fn notify_all(&self) {
        self.inner.wake.notify_all();
    }

    pub(crate) async fn acquire(
        &self,
        priority: Priority,
        cancel: &CancellationToken,
    ) -> Option<LanePermit> {
        if cancel.is_cancelled() {
            self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
            return None;
        }

        let rx = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.is_cancelled() {
                self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            if state.active < self.inner.limit {
                state.active += 1;
                self.inner
                    .active_metric
                    .store(state.active, Ordering::Relaxed);
                return Some(LanePermit {
                    inner: Arc::clone(&self.inner),
                    count_as_completed: true,
                });
            }
            let (tx, rx) = oneshot::channel();
            let seq = state.next_seq;
            state.next_seq = state.next_seq.wrapping_add(1);
            state.queued += 1;
            self.inner
                .queued_metric
                .store(state.queued, Ordering::Relaxed);
            state.waiters.push(PendingWaiter {
                priority,
                seq,
                cancel: cancel.clone(),
                kind: WaiterKind::Async(tx),
            });
            rx
        };

        // Guard ensures we don't leak a permit if this future is polled again
        // after cancellation or dropped after sender granted the slot.
        // An `Err(_)` means `release_locked` dropped `tx` and already counted
        // the cancellation.
        if rx.await.is_ok() {
            if cancel.is_cancelled() {
                self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                self.inner.release_one(false);
                return None;
            }
            Some(LanePermit {
                inner: Arc::clone(&self.inner),
                count_as_completed: true,
            })
        } else {
            None
        }
    }

    pub(crate) fn acquire_blocking(
        &self,
        priority: Priority,
        cancel: &CancellationToken,
    ) -> Option<LanePermit> {
        if cancel.is_cancelled() {
            self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
            return None;
        }

        let granted = Arc::new(AtomicBool::new(false));
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if cancel.is_cancelled() {
            self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        if state.active < self.inner.limit {
            state.active += 1;
            self.inner
                .active_metric
                .store(state.active, Ordering::Relaxed);
            return Some(LanePermit {
                inner: Arc::clone(&self.inner),
                count_as_completed: true,
            });
        }

        let seq = state.next_seq;
        state.next_seq = state.next_seq.wrapping_add(1);
        state.queued += 1;
        self.inner
            .queued_metric
            .store(state.queued, Ordering::Relaxed);
        state.waiters.push(PendingWaiter {
            priority,
            seq,
            cancel: cancel.clone(),
            kind: WaiterKind::Blocking(Arc::clone(&granted)),
        });

        loop {
            if granted.load(Ordering::Acquire) {
                if cancel.is_cancelled() {
                    self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                    self.inner.release_locked(&mut state);
                    return None;
                }
                return Some(LanePermit {
                    inner: Arc::clone(&self.inner),
                    count_as_completed: true,
                });
            }
            if cancel.is_cancelled() {
                // Prevent a later `release_locked` from granting this waiter.
                let was_granted = granted.swap(true, Ordering::AcqRel);
                if was_granted {
                    self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                    self.inner.release_locked(&mut state);
                } else {
                    self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
                }
                return None;
            }
            let (next_state, _) = self
                .inner
                .wake
                .wait_timeout(state, BLOCKING_POLL_INTERVAL)
                .unwrap_or_else(|e| e.into_inner());
            state = next_state;
        }
    }

    pub(crate) fn record_external_start(&self) {
        self.inner.active_metric.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_external_cancelled(&self) {
        self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_external_finish(&self, cancelled: bool) {
        self.inner
            .active_metric
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            })
            .ok();
        if cancelled {
            self.inner.cancelled_metric.fetch_add(1, Ordering::Relaxed);
        } else {
            self.inner.completed_metric.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn metrics(&self, lane: TaskLane) -> LaneMetrics {
        LaneMetrics {
            lane,
            limit: self.inner.limit,
            active: self.inner.active_metric.load(Ordering::Relaxed),
            queued: self.inner.queued_metric.load(Ordering::Relaxed),
            completed: self.inner.completed_metric.load(Ordering::Relaxed),
            cancelled: self.inner.cancelled_metric.load(Ordering::Relaxed),
        }
    }
}
