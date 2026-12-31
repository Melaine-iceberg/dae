//! Process-wide, non-recursive Linux directory subscriptions.
//!
//! `notify` exposes `INotifyWatcher`, so one instance can own many watches. The
//! broker keeps that instance alive for the process, shares each directory among
//! views, and coalesces raw events before handing them to the shell.

use crate::fs::error::FileSystemError;
use crate::fs::types::path_to_string;
use crate::host::{Event as UiEvent, Host};
use notify::inotify::INotifyWatcher;
use notify::{Config, EventKind, EventKindMask, RecursiveMode, Watcher};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// A lone event flushes after this short settle delay. While a burst keeps
/// arriving, later events extend the deadline up to [`MAX_COALESCE_WINDOW`], so
/// continuous writes still get batched without hiding changes for long.
const FIRST_EVENT_DELAY: Duration = Duration::from_millis(16);
const MAX_COALESCE_WINDOW: Duration = Duration::from_millis(75);

static BROKER: Mutex<Option<Arc<Mutex<DirectoryBroker>>>> = Mutex::new(None);

/// A view's subscription. Dropping the last subscription removes the OS watch.
pub struct LocalWatchSubscription {
    broker: Arc<Mutex<DirectoryBroker>>,
    state: Arc<Mutex<BrokerState>>,
    id: u64,
    path: PathBuf,
}

impl Drop for LocalWatchSubscription {
    fn drop(&mut self) {
        let mut broker = self.broker.lock().expect("directory broker lock poisoned");
        let remove_directory = {
            let mut state = self.state.lock().expect("directory broker state poisoned");
            let empty = match state.directories.get_mut(&self.path) {
                Some(directory) => {
                    directory.subscribers.remove(&self.id);
                    directory.subscribers.is_empty()
                }
                None => false,
            };
            if empty {
                state.directories.remove(&self.path);
            }
            empty
        };
        // Release `self.state` before calling into `notify`, whose worker thread
        // acquires `self.state` inside its event callback.
        if remove_directory
            && let Err(error) = broker.watcher.unwatch(&self.path)
        {
            log::debug!(
                "Unable to release directory watch {}: {error}",
                path_to_string(&self.path)
            );
        }
    }
}

/// Subscribe `path` through the process broker. The caller must pass the
/// canonical spelling used by its listing.
pub fn subscribe_directory(
    path: PathBuf,
    host: Arc<dyn Host>,
) -> Result<LocalWatchSubscription, FileSystemError> {
    let mut slot = BROKER.lock().expect("directory broker lock poisoned");
    if slot.is_none() {
        match DirectoryBroker::new() {
            Ok(broker) => *slot = Some(Arc::new(Mutex::new(broker))),
            Err(error) => return Err(FileSystemError::Io(error.to_string())),
        }
    }
    let broker = Arc::clone(slot.as_ref().expect("broker initialized"));
    drop(slot);
    let mut guard = broker.lock().expect("directory broker lock poisoned");
    guard.subscribe(broker.clone(), path, host)
}

pub(crate) struct DirectoryBroker {
    watcher: INotifyWatcher,
    state: Arc<Mutex<BrokerState>>,
    wake: Arc<Condvar>,
    flusher: Option<JoinHandle<()>>,
}

impl DirectoryBroker {
    fn new() -> Result<Self, notify::Error> {
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let callback_state = Arc::clone(&state);
        let wake = Arc::new(Condvar::new());
        let callback_wake = Arc::clone(&wake);
        let watcher = INotifyWatcher::new(
            move |result| {
                let wake_coalescer = callback_state
                    .lock()
                    .expect("directory broker state poisoned")
                    .handle_event(result);
                if wake_coalescer {
                    callback_wake.notify_one();
                }
            },
            Config::default().with_event_kinds(EventKindMask::CORE),
        )?;
        let flusher_state = Arc::clone(&state);
        let flusher_wake = Arc::clone(&wake);
        let flusher = thread::Builder::new()
            .name("directory-watch-coalescer".to_owned())
            .spawn(move || flush_events(flusher_state, flusher_wake))?;
        Ok(Self {
            watcher,
            state,
            wake,
            flusher: Some(flusher),
        })
    }

    fn subscribe(
        &mut self,
        broker: Arc<Mutex<Self>>,
        path: PathBuf,
        host: Arc<dyn Host>,
    ) -> Result<LocalWatchSubscription, FileSystemError> {
        let (id, is_new_directory) = {
            let mut state = self.state.lock().expect("directory broker state poisoned");
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1);
            let is_new_directory = !state.directories.contains_key(&path);
            state
                .directories
                .entry(path.clone())
                .or_default()
                .subscribers
                .insert(id, host);
            (id, is_new_directory)
        };

        // Release `self.state` before calling into `notify`, keeping `broker`
        // locked so concurrent `subscribe`/`drop` remain serialized.
        if is_new_directory
            && let Err(error) = self.watcher.watch(&path, RecursiveMode::NonRecursive)
        {
            let mut state = self.state.lock().expect("directory broker state poisoned");
            if let Some(directory) = state.directories.get_mut(&path) {
                directory.subscribers.remove(&id);
                if directory.subscribers.is_empty() {
                    state.directories.remove(&path);
                }
            }
            return Err(FileSystemError::Io(error.to_string()));
        }
        Ok(LocalWatchSubscription {
            broker,
            state: Arc::clone(&self.state),
            id,
            path,
        })
    }
}

impl Drop for DirectoryBroker {
    fn drop(&mut self) {
        self.state
            .lock()
            .expect("directory broker state poisoned")
            .stopped = true;
        self.wake.notify_all();
        if let Some(flusher) = self.flusher.take() {
            let _ = flusher.join();
        }
    }
}

#[derive(Default)]
struct BrokerState {
    next_id: u64,
    directories: HashMap<PathBuf, DirectoryState>,
    stopped: bool,
}

#[derive(Default)]
struct DirectoryState {
    subscribers: HashMap<u64, Arc<dyn Host>>,
    pending: PendingChange,
}

#[derive(Default)]
struct PendingChange {
    names: BTreeSet<String>,
    rescan: bool,
    deadline: Option<Instant>,
    opened_at: Option<Instant>,
}

impl PendingChange {
    /// Records a change and reports whether the coalescer's deadline moved, so
    /// the callback only wakes it for actual pending work or an extension.
    fn record(&mut self, name: Option<String>, now: Instant) -> bool {
        if let Some(name) = name {
            self.names.insert(name);
        } else {
            self.rescan = true;
        }
        let Some(opened_at) = self.opened_at else {
            self.opened_at = Some(now);
            self.deadline = Some(now + FIRST_EVENT_DELAY);
            return true;
        };
        let latest = (now + FIRST_EVENT_DELAY).min(opened_at + MAX_COALESCE_WINDOW);
        if self.deadline.is_none_or(|deadline| latest > deadline) {
            self.deadline = Some(latest);
            true
        } else {
            false
        }
    }

    fn take(&mut self) -> (Vec<String>, bool) {
        let names = std::mem::take(&mut self.names).into_iter().collect();
        let rescan = std::mem::replace(&mut self.rescan, false);
        self.deadline = None;
        self.opened_at = None;
        (names, rescan)
    }
}

impl BrokerState {
    /// Returns true when this event armed a new deadline, so the callback only
    /// wakes the coalescer for actual pending work.
    fn handle_event(&mut self, result: Result<notify::Event, notify::Error>) -> bool {
        if self.stopped {
            return false;
        }
        match result {
            Err(_) => self.record(None),
            Ok(event) if event.need_rescan() => self.record(None),
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
            Ok(event) => {
                let now = Instant::now();
                let mut woke = false;
                for path in event.paths {
                    if let Some(directory) = self.directories.get_mut(&path) {
                        woke |= directory.pending.record(None, now);
                        continue;
                    }
                    let Some(parent) = path.parent() else {
                        continue;
                    };
                    let Some(directory) = self.directories.get_mut(parent) else {
                        continue;
                    };
                    if matches!(event.kind, EventKind::Any | EventKind::Other) {
                        woke |= directory.pending.record(None, now);
                    } else if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        // Ignore our own xattr-support probe file so opening a
                        // directory never triggers a spurious self-reload.
                        if name == format!(".dae-tag-probe-{}", std::process::id()) {
                            continue;
                        }
                        woke |= directory.pending.record(Some(name.to_owned()), now);
                    } else {
                        woke |= directory.pending.record(None, now);
                    }
                }
                woke
            }
        }
    }

    fn record(&mut self, name: Option<String>) -> bool {
        let now = Instant::now();
        let mut woke = false;
        for directory in self.directories.values_mut() {
            woke |= directory.pending.record(name.clone(), now);
        }
        woke
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.directories
            .values()
            .filter_map(|directory| directory.pending.deadline)
            .min()
    }
}

fn flush_events(state: Arc<Mutex<BrokerState>>, wake: Arc<Condvar>) {
    let mut guard = state.lock().expect("directory broker state poisoned");
    while !guard.stopped {
        let Some(deadline) = guard.next_deadline() else {
            guard = wake.wait(guard).expect("directory broker state poisoned");
            continue;
        };
        let now = Instant::now();
        if deadline > now {
            guard = wake
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .expect("directory broker state poisoned")
                .0;
            continue;
        }

        let mut deliveries = Vec::new();
        for (path, directory) in &mut guard.directories {
            if directory
                .pending
                .deadline
                .is_some_and(|deadline| deadline <= now)
            {
                let (names, rescan) = directory.pending.take();
                deliveries.push((
                    path_to_string(path),
                    if rescan { Vec::new() } else { names },
                    directory.subscribers.values().cloned().collect::<Vec<_>>(),
                ));
            }
        }
        drop(guard);
        for (path, names, subscribers) in deliveries {
            crate::fs::git::status_cache().note_change();
            crate::fs::directory_cache::global().note_change(&path);
            for subscriber in subscribers {
                subscriber.emit(UiEvent::DirectoryChanged {
                    path: path.clone(),
                    names: names.clone(),
                });
            }
        }
        guard = state.lock().expect("directory broker state poisoned");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    struct TestHost(mpsc::Sender<(String, Vec<String>)>);

    impl Host for TestHost {
        fn emit(&self, event: UiEvent) {
            let UiEvent::DirectoryChanged { path, names } = event else {
                return;
            };
            let _ = self.0.send((path, names));
        }
    }

    fn fixture() -> (Arc<Mutex<DirectoryBroker>>, tempfile::TempDir, PathBuf) {
        let broker = Arc::new(Mutex::new(DirectoryBroker::new().expect("broker")));
        let temp = tempfile::tempdir().expect("fixture");
        let path = temp.path().canonicalize().expect("canonical fixture");
        (broker, temp, path)
    }

    fn subscribe(
        broker: &Arc<Mutex<DirectoryBroker>>,
        path: &PathBuf,
    ) -> (
        LocalWatchSubscription,
        mpsc::Receiver<(String, Vec<String>)>,
    ) {
        let (sender, receiver) = mpsc::channel();
        let subscription = broker
            .lock()
            .expect("broker")
            .subscribe(Arc::clone(broker), path.clone(), Arc::new(TestHost(sender)))
            .expect("subscribe");
        (subscription, receiver)
    }

    fn receive(receiver: &mpsc::Receiver<(String, Vec<String>)>) -> (String, Vec<String>) {
        receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("directory event")
    }

    #[test]
    fn adaptive_window_flushes_lone_events_early_and_caps_bursts() {
        let start = Instant::now();
        let mut pending = PendingChange::default();
        assert!(pending.record(Some("a".into()), start));
        assert_eq!(pending.deadline, Some(start + FIRST_EVENT_DELAY));

        // A follow-up event inside the settle delay pushes the deadline out,
        // but the whole burst is capped from the first event.
        assert!(pending.record(Some("b".into()), start + Duration::from_millis(5)));
        assert_eq!(
            pending.deadline,
            Some(start + Duration::from_millis(5) + FIRST_EVENT_DELAY)
        );
        assert!(pending.record(Some("c".into()), start + Duration::from_millis(10)));
        assert_eq!(
            pending.deadline,
            Some(start + Duration::from_millis(10) + FIRST_EVENT_DELAY)
        );
        assert!(pending.record(Some("d".into()), start + Duration::from_millis(60)));
        assert_eq!(pending.deadline, Some(start + MAX_COALESCE_WINDOW));

        // Once the cap is reached, a late arrival joins the pending flush
        // instead of moving the deadline past it.
        assert!(!pending.record(Some("e".into()), start + Duration::from_millis(70)));
        assert_eq!(pending.deadline, Some(start + MAX_COALESCE_WINDOW));
        let (mut names, rescan) = pending.take();
        names.sort();
        assert_eq!(names, ["a", "b", "c", "d", "e"]);
        assert!(!rescan);
        assert_eq!(pending.deadline, None);
        assert_eq!(pending.opened_at, None);

        // The next isolated event starts a fresh short window.
        let later = start + Duration::from_secs(1);
        assert!(pending.record(Some("f".into()), later));
        assert_eq!(pending.deadline, Some(later + FIRST_EVENT_DELAY));
    }

    #[test]
    #[ignore = "release latency benchmark; writes 100 files"]
    fn a_step1_event_latency_benchmark() {
        let (broker, _temp, path) = fixture();
        let mut handles = Vec::new();
        let mut receivers = Vec::new();
        for _ in 0..16 {
            let (subscription, receiver) = subscribe(&broker, &path);
            handles.push(subscription);
            receivers.push(receiver);
        }

        let mut samples = Vec::new();
        for index in 0..100 {
            let started = Instant::now();
            fs::write(path.join(format!("latency-{index}")), b"data").expect("write");
            receive(&receivers[0]);
            samples.push(started.elapsed().as_micros());
            for receiver in &receivers[1..] {
                receive(receiver);
            }
        }
        samples.sort_unstable();
        println!(
            "STEP1_LATENCY views=16 samples=100 median_us={} p95_us={} max_us={}",
            samples[samples.len() / 2],
            samples[(samples.len() * 95 / 100) - 1],
            samples[samples.len() - 1]
        );
    }

    #[test]
    fn a_shared_directory_notifies_every_view_and_survives_one_leaving() {
        let (broker, _temp, path) = fixture();
        let (first, first_events) = subscribe(&broker, &path);
        let (second, second_events) = subscribe(&broker, &path);
        assert_eq!(
            broker
                .lock()
                .expect("broker")
                .state
                .lock()
                .expect("state")
                .directories
                .len(),
            1
        );

        fs::write(path.join("shared"), b"data").expect("write");
        assert_eq!(receive(&first_events).1, ["shared"]);
        assert_eq!(receive(&second_events).1, ["shared"]);

        drop(first);
        fs::write(path.join("remaining"), b"data").expect("write");
        assert_eq!(receive(&second_events).1, ["remaining"]);
        assert!(
            first_events
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );

        drop(second);
        assert!(
            broker
                .lock()
                .expect("broker")
                .state
                .lock()
                .expect("state")
                .directories
                .is_empty()
        );
    }

    #[test]
    fn b_a_burst_keeps_every_name_in_one_patch() {
        let (broker, _temp, path) = fixture();
        let (_subscription, events) = subscribe(&broker, &path);
        for index in 0..100 {
            fs::write(path.join(format!("file-{index}")), b"data").expect("write");
        }
        let (_, names) = receive(&events);
        assert_eq!(names.len(), 100);
        for index in 0..100 {
            assert!(names.contains(&format!("file-{index}")));
        }
        assert!(
            events.recv_timeout(Duration::from_millis(150)).is_err(),
            "one burst is one event"
        );
    }

    #[test]
    fn c_different_directories_do_not_cross_events() {
        let (broker, temp, first_path) = fixture();
        let second_path = temp.path().join("second");
        fs::create_dir(&second_path).expect("second directory");
        let second_path = second_path.canonicalize().expect("canonical second");
        let (_first, first_events) = subscribe(&broker, &first_path);
        let (_second, second_events) = subscribe(&broker, &second_path);

        fs::write(first_path.join("first-only"), b"data").expect("write");
        assert_eq!(receive(&first_events).1, ["first-only"]);
        assert!(
            second_events
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );

        fs::write(second_path.join("second-only"), b"data").expect("write");
        assert_eq!(receive(&second_events).1, ["second-only"]);
    }

    #[test]
    fn d_rename_pairs_and_symlink_replacement_keep_both_names() {
        let (broker, _temp, path) = fixture();
        let (_subscription, events) = subscribe(&broker, &path);
        fs::write(path.join("old"), b"data").expect("write");
        fs::rename(path.join("old"), path.join("new")).expect("rename");
        let (_, mut names) = receive(&events);
        names.sort();
        assert_eq!(names, ["new", "old"]);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing", path.join("link")).expect("symlink");
            fs::remove_file(path.join("link")).expect("remove symlink");
            std::os::unix::fs::symlink("other", path.join("link")).expect("replace symlink");
            assert_eq!(receive(&events).1, ["link"]);
        }
    }

    #[test]
    fn e_deleting_the_watched_directory_requests_a_full_read() {
        let (broker, temp, path) = fixture();
        let (_subscription, events) = subscribe(&broker, &path);
        fs::remove_dir(&path).expect("remove watched directory");
        assert!(receive(&events).1.is_empty());
        assert!(!temp.path().exists());
    }

    #[test]
    fn f_rescan_and_backend_errors_request_full_reads() {
        let (broker, _temp, path) = fixture();
        let (_subscription, events) = subscribe(&broker, &path);
        let overflow = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        {
            let broker = broker.lock().expect("broker");
            let mut state = broker.state.lock().expect("state");
            state.handle_event(Ok(overflow));
        }
        broker.lock().expect("broker").wake.notify_one();
        assert!(receive(&events).1.is_empty());

        broker
            .lock()
            .expect("broker")
            .state
            .lock()
            .expect("state")
            .handle_event(Err(notify::Error::io(std::io::Error::other(
                "dropped events",
            ))));
        broker.lock().expect("broker").wake.notify_one();
        assert!(receive(&events).1.is_empty());

        let vague = notify::Event::new(EventKind::Other).add_path(path.join("child"));
        {
            let broker = broker.lock().expect("broker");
            let mut state = broker.state.lock().expect("state");
            state.handle_event(Ok(vague));
        }
        broker.lock().expect("broker").wake.notify_one();
        assert!(receive(&events).1.is_empty());
    }

    #[test]
    fn g_a_new_child_directory_can_be_subscribed_and_watched() {
        let (broker, _temp, path) = fixture();
        let (_parent, parent_events) = subscribe(&broker, &path);
        fs::create_dir(path.join("child")).expect("create child");
        assert_eq!(receive(&parent_events).1, ["child"]);

        let child = path.join("child").canonicalize().expect("canonical child");
        let (_child, child_events) = subscribe(&broker, &child);
        fs::write(child.join("inside"), b"data").expect("write inside child");
        assert_eq!(receive(&child_events).1, ["inside"]);
    }

    #[test]
    fn h_releasing_the_last_view_allows_a_fresh_watch() {
        let (broker, _temp, path) = fixture();
        let (first, first_events) = subscribe(&broker, &path);
        drop(first);
        assert!(
            broker
                .lock()
                .expect("broker")
                .state
                .lock()
                .expect("state")
                .directories
                .is_empty()
        );

        let (_second, second_events) = subscribe(&broker, &path);
        fs::write(path.join("fresh"), b"data").expect("write");
        assert_eq!(receive(&second_events).1, ["fresh"]);
        assert!(
            first_events
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );
    }

    #[test]
    fn i_ignores_own_tag_probe_events() {
        let mut state = BrokerState::default();
        let dir = PathBuf::from("/tmp/dae-watch-probe-test");
        let (tx, _rx) = mpsc::channel();
        state
            .directories
            .insert(dir.clone(), DirectoryState {
                subscribers: HashMap::from([(1, Arc::new(TestHost(tx)) as Arc<dyn Host>)]),
                pending: PendingChange::default(),
            });

        let own_probe = notify::Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(dir.join(format!(".dae-tag-probe-{}", std::process::id())));
        assert!(!state.handle_event(Ok(own_probe)));
        assert!(state.directories[&dir].pending.names.is_empty());

        let other_probe = notify::Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(dir.join(format!(".dae-tag-probe-{}", std::process::id().wrapping_add(1))));
        assert!(state.handle_event(Ok(other_probe)));
        assert_eq!(state.directories[&dir].pending.names.len(), 1);

        let normal = notify::Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(dir.join("note.txt"));
        assert!(state.handle_event(Ok(normal)));
        assert!(state.directories[&dir].pending.names.contains("note.txt"));
    }
}
