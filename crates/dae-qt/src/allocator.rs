//! Optional allocator trim hook registered by the binary crate.
//!
//! `dae-qt` unit tests run without `mimalloc` linked, so the library cannot
//! call `mi_collect` directly. Instead `apps/dae/src/main.rs` registers its
//! `mi_collect(true)` callback at startup, and low-frequency natural
//! boundaries (leaving a large directory, finishing a large listing, hiding or
//! minimizing all windows) schedule a debounced trim on the Qt GUI thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::time::Instant;

const MIN_TRIM_INTERVAL_MS: u64 = 2_000;

static TRIM_HOOK: OnceLock<fn()> = OnceLock::new();
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
/// `0` means no trim has run yet; otherwise monotonic ms + 1 since `EPOCH`.
static LAST_TRIM_MS: AtomicU64 = AtomicU64::new(0);

/// Installs the binary's memory-collection callback. Only the first call wins.
pub fn register_trim_hook(hook: fn()) {
    let _ = TRIM_HOOK.set(hook);
}

/// Runs the registered trim hook immediately unless it ran within the last
/// [`MIN_TRIM_INTERVAL_MS`] milliseconds. Returns `true` when the hook ran.
pub fn trim_now() -> bool {
    let Some(hook) = TRIM_HOOK.get().copied() else {
        return false;
    };
    let now_token = EPOCH.elapsed().as_millis() as u64 + 1;
    let last = LAST_TRIM_MS.load(Ordering::Relaxed);
    if last != 0 && now_token.saturating_sub(last) < MIN_TRIM_INTERVAL_MS {
        return false;
    }
    if LAST_TRIM_MS
        .compare_exchange(last, now_token, Ordering::SeqCst, Ordering::Relaxed)
        .is_err()
    {
        return false;
    }
    hook();
    true
}

/// Schedules a single-shot idle trim on the Qt GUI thread after `delay_ms`.
/// No-op when no trim hook has been registered.
pub fn schedule_idle_trim(delay_ms: i32) {
    if TRIM_HOOK.get().is_none() {
        return;
    }
    crate::workspace::ffi::schedule_memory_trim(delay_ms.max(0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    fn count_call() {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn trim_now_invokes_hook_and_rate_limits_repeat_calls() {
        register_trim_hook(count_call);
        LAST_TRIM_MS.store(0, Ordering::SeqCst);
        let before = CALLS.load(Ordering::SeqCst);

        assert!(trim_now());
        assert_eq!(CALLS.load(Ordering::SeqCst), before + 1);
        assert!(!trim_now());
        assert_eq!(CALLS.load(Ordering::SeqCst), before + 1);
    }
}
