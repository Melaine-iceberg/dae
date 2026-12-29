use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Barrier, Notify};

use super::*;

#[tokio::test]
async fn limiter_enforces_lane_concurrency_cap() {
    let config = SchedulerConfig::default().with_limit(TaskLane::Git, 2);
    let scheduler = TaskScheduler::new(config);
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();

    let mut handles = Vec::new();
    for _ in 0..8 {
        let scheduler = Arc::clone(&scheduler);
        let active = Arc::clone(&active);
        let max_active = Arc::clone(&max_active);
        let cancel = cancel.clone();
        handles.push(tokio::spawn(async move {
            let _permit = scheduler
                .acquire(TaskLane::Git, Priority::Normal, &cancel)
                .await
                .expect("permit acquired");
            let current = active.fetch_add(1, Ordering::AcqRel) + 1;
            max_active.fetch_max(current, Ordering::AcqRel);
            tokio::time::sleep(Duration::from_millis(20)).await;
            active.fetch_sub(1, Ordering::AcqRel);
        }));
    }

    for handle in handles {
        handle.await.expect("task completed");
    }

    assert_eq!(max_active.load(Ordering::Acquire), 2);
    let metrics = scheduler.snapshot().lane(TaskLane::Git);
    assert_eq!(metrics.active, 0);
    assert_eq!(metrics.queued, 0);
    assert_eq!(metrics.completed, 8);
    assert_eq!(metrics.cancelled, 0);
}

#[tokio::test]
async fn limiter_dispatches_higher_priority_first() {
    let config = SchedulerConfig::default().with_limit(TaskLane::Tags, 1);
    let scheduler = TaskScheduler::new(config);
    let cancel = CancellationToken::new();

    let holder = scheduler
        .acquire(TaskLane::Tags, Priority::Normal, &cancel)
        .await
        .expect("holder permit");

    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut handles = Vec::new();

    for (label, priority) in [
        ("bg-1", Priority::Background),
        ("low-1", Priority::Low),
        ("high-1", Priority::High),
        ("normal-1", Priority::Normal),
        ("high-2", Priority::High),
    ] {
        let scheduler = Arc::clone(&scheduler);
        let order = Arc::clone(&order);
        let cancel = cancel.clone();
        handles.push(tokio::spawn(async move {
            let _permit = scheduler
                .acquire(TaskLane::Tags, priority, &cancel)
                .await
                .expect("permit acquired");
            order.lock().unwrap().push(label);
        }));
    }

    // Wait until all 5 waiters are enqueued.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while scheduler.snapshot().lane(TaskLane::Tags).queued < 5 {
        assert!(tokio::time::Instant::now() < deadline, "waiters did not enqueue");
        tokio::task::yield_now().await;
    }

    drop(holder);

    for handle in handles {
        handle.await.expect("task completed");
    }

    assert_eq!(
        *order.lock().unwrap(),
        vec!["high-1", "high-2", "normal-1", "low-1", "bg-1"]
    );
}

#[tokio::test]
async fn cancelled_queued_async_waiter_is_skipped_without_wasting_permit() {
    let config = SchedulerConfig::default().with_limit(TaskLane::Preview, 1);
    let scheduler = TaskScheduler::new(config);
    let root = CancellationToken::new();
    let victim_cancel = root.child();
    let survivor_cancel = root.child();

    let holder = scheduler
        .acquire(TaskLane::Preview, Priority::Normal, &root)
        .await
        .expect("holder");

    let scheduler_victim = Arc::clone(&scheduler);
    let victim_token = victim_cancel.clone();
    let victim = tokio::spawn(async move {
        scheduler_victim
            .acquire(TaskLane::Preview, Priority::High, &victim_token)
            .await
            .is_some()
    });

    let scheduler_survivor = Arc::clone(&scheduler);
    let survivor_token = survivor_cancel.clone();
    let survivor = tokio::spawn(async move {
        let permit = scheduler_survivor
            .acquire(TaskLane::Preview, Priority::Low, &survivor_token)
            .await;
        permit.is_some()
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while scheduler.snapshot().lane(TaskLane::Preview).queued < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }

    victim_cancel.cancel();
    drop(holder);

    assert!(!victim.await.unwrap(), "cancelled waiter must not receive permit");
    assert!(survivor.await.unwrap(), "live waiter must receive permit");
    let metrics = scheduler.snapshot().lane(TaskLane::Preview);
    assert_eq!(metrics.active, 0);
    assert_eq!(metrics.queued, 0);
    assert_eq!(metrics.cancelled, 1);
}

#[test]
fn cancelled_queued_blocking_waiter_wakes_immediately() {
    let config = SchedulerConfig::default().with_limit(TaskLane::DirectorySize, 1);
    let scheduler = TaskScheduler::new(config);
    let root = CancellationToken::new();
    let victim_cancel = root.child();

    let holder = scheduler
        .acquire_blocking(TaskLane::DirectorySize, Priority::Normal, &root)
        .expect("holder");

    let scheduler_bg = Arc::clone(&scheduler);
    let victim_bg = victim_cancel.clone();
    let entered = Arc::new(AtomicBool::new(false));
    let entered_bg = Arc::clone(&entered);
    let handle = std::thread::spawn(move || {
        entered_bg.store(true, Ordering::Release);
        scheduler_bg
            .acquire_blocking(TaskLane::DirectorySize, Priority::Low, &victim_bg)
            .is_some()
    });

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !entered.load(Ordering::Acquire) || scheduler.snapshot().lane(TaskLane::DirectorySize).queued < 1 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }

    victim_cancel.cancel();
    scheduler.notify_cancellation();
    assert!(!handle.join().unwrap(), "cancelled blocking waiter must return None");
    drop(holder);
    let metrics = scheduler.snapshot().lane(TaskLane::DirectorySize);
    assert_eq!(metrics.active, 0);
    assert_eq!(metrics.cancelled, 1);
}

#[tokio::test]
async fn scope_reset_parent_propagation_and_drop_cancel_children() {
    let scheduler = TaskScheduler::new(SchedulerConfig::default());
    let nav_scope = scheduler.scope();
    let tag_scope = scheduler.scope();

    let nav_tok = nav_scope.reset();
    let tag_tok = tag_scope.reset_under(&nav_tok);
    let git_child = nav_tok.child();
    let tag_child = tag_tok.child();

    assert!(!git_child.is_cancelled());
    assert!(!tag_child.is_cancelled());

    let next_nav = nav_scope.reset();
    assert!(git_child.is_cancelled());
    assert!(tag_child.is_cancelled());
    assert!(!next_nav.is_cancelled());

    let dropped_child;
    {
        let temp_scope = scheduler.scope();
        dropped_child = temp_scope.child_token();
        assert!(!dropped_child.is_cancelled());
    }
    assert!(dropped_child.is_cancelled());
}

#[tokio::test]
async fn dropped_async_waiter_preserves_permit_conservation() {
    let config = SchedulerConfig::default().with_limit(TaskLane::LinkCheck, 1);
    let scheduler = TaskScheduler::new(config);
    let cancel = CancellationToken::new();

    let holder = scheduler
        .acquire(TaskLane::LinkCheck, Priority::Normal, &cancel)
        .await
        .expect("holder");

    let started = Arc::new(Barrier::new(2));
    let notify = Arc::new(Notify::new());
    let s1 = Arc::clone(&scheduler);
    let c1 = cancel.clone();
    let b1 = Arc::clone(&started);
    let dropped_task = tokio::spawn(async move {
        b1.wait().await;
        let _ = s1.acquire(TaskLane::LinkCheck, Priority::High, &c1).await;
    });

    started.wait().await;
    while scheduler.snapshot().lane(TaskLane::LinkCheck).queued < 1 {
        tokio::task::yield_now().await;
    }

    dropped_task.abort();
    let _ = dropped_task.await;

    let s2 = Arc::clone(&scheduler);
    let c2 = cancel.clone();
    let n2 = Arc::clone(&notify);
    let survivor = tokio::spawn(async move {
        let _permit = s2
            .acquire(TaskLane::LinkCheck, Priority::Low, &c2)
            .await
            .expect("survivor must acquire permit");
        n2.notify_one();
    });

    while scheduler.snapshot().lane(TaskLane::LinkCheck).queued < 2 {
        tokio::task::yield_now().await;
    }
    drop(holder);

    tokio::time::timeout(Duration::from_secs(2), notify.notified())
        .await
        .expect("survivor should not starve after aborted waiter");
    survivor.await.expect("survivor finished");

    let metrics = scheduler.snapshot().lane(TaskLane::LinkCheck);
    assert_eq!(metrics.active, 0);
    assert_eq!(metrics.queued, 0);
}

#[test]
fn thumbnail_cancel_registry_handles_local_recursive_remote_and_eviction() {
    let registry = ThumbnailCancelRegistry::new();

    let e0 = registry.current_epoch();
    assert!(!registry.is_cancelled("/a/b/img.png", e0));

    // Cancel non-recursively.
    registry.cancel_directory("/a/b", false);
    assert!(registry.is_cancelled("/a/b/img.png", e0));
    assert!(registry.is_cancelled("/a/b/other.jpg", e0));
    assert!(!registry.is_cancelled("/a/b/sub/nested.png", e0));
    assert!(!registry.is_cancelled("/a/c/img.png", e0));

    // Navigating back produces a fresh epoch >= cancellation epoch.
    let e1 = registry.current_epoch();
    assert!(!registry.is_cancelled("/a/b/img.png", e1));

    // Recursive cancellation covers descendants (flattened view).
    registry.cancel_directory("/work/flat/", true);
    assert!(registry.is_cancelled("/work/flat/top.png", e1));
    assert!(registry.is_cancelled("/work/flat/sub/deep.png", e1));
    assert!(!registry.is_cancelled("/work/flat2/top.png", e1));

    // Remote and archive URLs.
    registry.cancel_directory("smb://nas/share/photos", false);
    assert!(registry.is_cancelled("smb://nas/share/photos/cat.png", e1));
    assert!(!registry.is_cancelled("smb://nas/share/docs/a.png", e1));

    registry.cancel_directory("archive:/tmp/pack.zip!/imgs", false);
    assert!(registry.is_cancelled("archive:/tmp/pack.zip!/imgs/one.png", e1));
    assert!(!registry.is_cancelled("archive:/tmp/pack.zip!/other/two.png", e1));

    registry.cancel_directory("archive:/tmp/pack.zip!", false);
    assert!(registry.is_cancelled("archive:/tmp/pack.zip!/root.png", e1));

    // Ring buffer eviction at 64 entries.
    let before_evict = registry.current_epoch();
    registry.cancel_directory("/evict/first", false);
    for idx in 0..64 {
        registry.cancel_directory(&format!("/evict/dir-{idx}"), false);
    }
    assert!(!registry.is_cancelled("/evict/first/img.png", before_evict));
    assert!(registry.is_cancelled("/evict/dir-63/img.png", before_evict));
}

#[test]
fn external_pool_metrics_track_prestart_and_midflight_cancellations() {
    let scheduler = TaskScheduler::new(SchedulerConfig::default());

    scheduler.record_external_cancelled(TaskLane::ThumbnailImage);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).active, 0);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).cancelled, 1);

    scheduler.record_external_start(TaskLane::ThumbnailImage);
    scheduler.record_external_start(TaskLane::ThumbnailImage);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).active, 2);

    scheduler.record_external_finish(TaskLane::ThumbnailImage, true);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).active, 1);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).cancelled, 2);
    assert_eq!(scheduler.snapshot().lane(TaskLane::ThumbnailImage).completed, 0);

    scheduler.record_external_finish(TaskLane::ThumbnailImage, false);
    let metrics = scheduler.snapshot().lane(TaskLane::ThumbnailImage);
    assert_eq!(metrics.active, 0);
    assert_eq!(metrics.cancelled, 2);
    assert_eq!(metrics.completed, 1);
}
