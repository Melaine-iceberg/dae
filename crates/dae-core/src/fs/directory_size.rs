//! Streaming folder-size calculation for the explorer's detail view.
//!
//! Folder sizes need a recursive scan, so they cannot ship with the
//! `read_dir` snapshot without blocking the listing. The frontend requests
//! sizes for the visible folders after paint and receives partial totals as
//! events while each scan runs — mirroring Windows Explorer's size column.

use super::error::FileSystemError;
use super::types::path_to_string;
use super::url::Scheme;
use super::vfs;
#[cfg(not(any(target_os = "linux", windows)))]
use ignore::{WalkBuilder, WalkState};
#[cfg(target_os = "linux")]
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::host::{Event as UiEvent, Host};
use std::sync::OnceLock;

/// How often partial totals are pushed to the UI while a scan runs.
const SIZE_PROGRESS_INTERVAL_MS: u64 = 250;

/// Entries a size walk visits on the calling thread before it hands the tree
/// to the parallel walker. The parallel pool costs ~4 ms to start (measured on
/// a 16-thread machine), while a serial entry costs well under a microsecond,
/// so every small folder is cheaper without it; this bound keeps the detour a
/// large tree pays below that fixed cost. On Linux the parallel arm reads one
/// `getdents64` batch per directory and stats its files relative to the open
/// descriptor, so a single wide directory is no longer a serial bottleneck.
const SERIAL_ENTRY_LIMIT: u64 = 512;

/// The two sizes a folder scan reports (round 3, step 4).
///
/// `logical_bytes` is the historical total — the sum of regular files'
/// `stx_size` — and keeps that meaning on every platform. `allocated_bytes`
/// is the sum of allocated blocks (`stx_blocks * 512` on Linux, read from
/// the same `statx` the size already came from, so it costs no extra
/// syscall); it is `None` where the platform walk does not report blocks
/// (Windows, the `ignore` fallback), which callers must show as unknown,
/// never as zero. Reflink-shared extents are counted once per file, so the
/// allocated sum is *not* unique disk usage and not freeable space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectorySize {
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

/// Live scans keyed by operation id, so navigating away can stop a scan.
#[derive(Default)]
pub struct DirectorySizeState {
    operations: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl DirectorySizeState {
    fn register(&self, operation_id: &str) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.operations
            .lock()
            .expect("directory size state lock poisoned")
            .insert(operation_id.to_owned(), Arc::clone(&cancelled));
        cancelled
    }

    fn forget(&self, operation_id: &str) {
        self.operations
            .lock()
            .expect("directory size state lock poisoned")
            .remove(operation_id);
    }

    fn cancel(&self, operation_id: &str) {
        if let Some(cancelled) = self
            .operations
            .lock()
            .expect("directory size state lock poisoned")
            .remove(operation_id)
        {
            cancelled.store(true, AtomicOrdering::Release);
        }
    }
}

/// See `commands::start_directory_size_calculation` for the contract; this half is engine-free.
pub fn start_directory_size_calculation(
    operation_id: String,
    paths: Vec<String>,
    host: std::sync::Arc<dyn crate::host::Host>,
) -> Result<(), FileSystemError> {
    let directories: Vec<PathBuf> = paths
        .iter()
        .filter(|path| vfs::scheme_of(path).is_ok_and(|scheme| scheme == Scheme::Local))
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect();

    if directories.is_empty() {
        return Ok(());
    }

    let cancelled = state().register(&operation_id);
    let done_operation_id = operation_id.clone();

    std::thread::spawn(move || {
        crate::fs::local::thread_qos::begin_background_work();
        let cancel_token = crate::fs::vfs::CancellationToken::from_flag(Arc::clone(&cancelled));
        let Some(_permit) = crate::scheduler::global().acquire_blocking(
            crate::scheduler::TaskLane::DirectorySize,
            crate::scheduler::Priority::Low,
            &cancel_token,
        ) else {
            state().forget(&done_operation_id);
            return;
        };
        for directory in directories {
            if cancelled.load(AtomicOrdering::Acquire) {
                break;
            }
            scan_directory(host.as_ref(), &operation_id, &directory, &cancelled);
        }
        state().forget(&done_operation_id);
    });

    Ok(())
}

/// See `commands::cancel_directory_size_calculation` for the contract; this half is engine-free.
pub fn cancel_directory_size_calculation(operation_id: String) {
    state().cancel(&operation_id);
    crate::scheduler::global().notify_cancellation();
}

/// The process-wide registry of size scans. One app per process, so this is the
/// lifetime the managed state had; tests keep constructing their own.
fn state() -> &'static DirectorySizeState {
    static STATE: OnceLock<DirectorySizeState> = OnceLock::new();
    STATE.get_or_init(DirectorySizeState::default)
}

/// Sums every file under `directory` with a parallel walk, streaming partial
/// totals. Symlinks are never followed, so symlink loops cannot hang a scan.
fn scan_directory(host: &dyn Host, operation_id: &str, directory: &Path, cancelled: &AtomicBool) {
    let last_emit_ms = AtomicU64::new(0);
    let total = walk_directory_size(directory, cancelled, &|current| {
        emit_size(
            host,
            operation_id,
            directory,
            current,
            None,
            &last_emit_ms,
            false,
        );
    });

    if !cancelled.load(AtomicOrdering::Relaxed) {
        emit_size(
            host,
            operation_id,
            directory,
            total.logical_bytes,
            total.allocated_bytes,
            &last_emit_ms,
            true,
        );
    }
}

/// Sums one directory without streaming progress, for callers that want the
/// number for a whole selection at once (the listing's "calculate size").
/// The cancellation flag is checked per entry, so a cancelled walk returns
/// the partial total it had reached.
pub fn measure_directory(directory: &Path, cancelled: &AtomicBool) -> DirectorySize {
    walk_directory_size(directory, cancelled, &|_| {})
}

/// Variant of [`measure_directory`] driven by a [`CancellationToken`].
pub fn measure_directory_cancellable(
    directory: &Path,
    cancel: &crate::fs::vfs::CancellationToken,
) -> DirectorySize {
    let flag = AtomicBool::new(false);
    if cancel.is_cancelled() {
        return DirectorySize::default();
    }
    walk_directory_size(directory, &flag, &|_| {
        if cancel.is_cancelled() {
            flag.store(true, AtomicOrdering::Release);
        }
    })
}

/// Walks `directory` and sums the bytes of every regular file, reporting the
/// running total to `progress` after each counted file.
///
/// Small trees are summed on the calling thread, because a pool costs ~4 ms to
/// start and a folder that fits in [`SERIAL_ENTRY_LIMIT`] entries cannot repay
/// it. A larger tree restarts under the parallel walker, so the serial attempt
/// is the only extra work it pays.
///
/// Returns the final total; a pre-set or mid-walk `cancelled` flag stops the
/// traversal early (the returned sum is then partial).
pub(super) fn walk_directory_size(
    directory: &Path,
    cancelled: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> DirectorySize {
    #[cfg(target_os = "linux")]
    {
        walk_directory_size_linux(directory, cancelled, progress)
    }

    #[cfg(windows)]
    {
        walk_directory_size_windows(directory, cancelled, progress)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        if let Some((total, reported)) = walk_small_tree(directory, cancelled) {
            // Replayed only once the serial walk owns the answer: a partial
            // total from an attempt that handed the tree to the parallel
            // walker must not reach the UI, and the progress contract is one
            // report per counted file either way.
            for current in reported {
                progress(current);
            }
            return DirectorySize {
                logical_bytes: total,
                allocated_bytes: None,
            };
        }

        let total = AtomicU64::new(0);

        size_builder(directory).build_parallel().run(|| {
            Box::new(|result| {
                if cancelled.load(AtomicOrdering::Relaxed) {
                    return WalkState::Quit;
                }

                if let Ok(entry) = result
                    && entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_file())
                    && let Ok(metadata) = entry.metadata()
                {
                    let length = metadata.len();
                    let current = total.fetch_add(length, AtomicOrdering::Relaxed) + length;
                    progress(current);
                }

                WalkState::Continue
            })
        });

        DirectorySize {
            logical_bytes: total.load(AtomicOrdering::Relaxed),
            allocated_bytes: None,
        }
    }
}

/// Linux sums a directory with one descriptor per level and `d_type` from
/// `getdents64`: a wide directory hands its batch of names to rayon, and each
/// worker asks `statx(dirfd, name)` — the descriptor is shared, so no thread
/// resolves a full path. The serial small-tree attempt stays because a pool
/// costs milliseconds a few hundred files cannot repay.
#[cfg(target_os = "linux")]
fn walk_directory_size_linux(
    directory: &Path,
    cancelled: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> DirectorySize {
    if let Some((total, allocated, reported)) = walk_small_tree_fd(directory, cancelled) {
        for current in reported {
            progress(current);
        }
        return DirectorySize {
            logical_bytes: total,
            allocated_bytes: Some(allocated),
        };
    }

    let total = AtomicU64::new(0);
    let allocated = AtomicU64::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(12);
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|index| format!("dae-dir-size-{index}"))
        .build()
    else {
        return DirectorySize::default();
    };

    pool.install(|| {
        if let Ok(directory) = crate::fs::local::linux_dir::Dir::open(directory) {
            sum_tree_at(directory.fd(), cancelled, progress, &total, &allocated);
        }
    });
    DirectorySize {
        logical_bytes: total.load(AtomicOrdering::Relaxed),
        allocated_bytes: Some(allocated.load(AtomicOrdering::Relaxed)),
    }
}

#[cfg(target_os = "linux")]
fn sum_tree_at(
    directory: std::os::fd::RawFd,
    cancelled: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
    total: &AtomicU64,
    allocated: &AtomicU64,
) {
    use crate::fs::local::linux_dir;

    if cancelled.load(AtomicOrdering::Relaxed) {
        return;
    }
    let Ok(entries) = linux_dir::entries(directory) else {
        return;
    };

    entries.par_iter().for_each(|entry| {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return;
        }
        match entry.kind(directory) {
            Ok(linux_dir::Kind::Directory) => {
                if let Ok(child) = linux_dir::open_dir_at(directory, entry.name()) {
                    sum_tree_at(child.fd(), cancelled, progress, total, allocated);
                }
            }
            Ok(linux_dir::Kind::File) => {
                if let Ok(stat) = linux_dir::statx_size_at(directory, entry.name()) {
                    let length = stat.stx_size;
                    // Same statx, no extra syscall: STATX_BASIC_STATS carries
                    // stx_blocks; sparse/compressed files report fewer blocks
                    // than their logical length.
                    let blocks = stat.stx_blocks.saturating_mul(512);
                    allocated.fetch_add(blocks, AtomicOrdering::Relaxed);
                    let current = total.fetch_add(length, AtomicOrdering::Relaxed) + length;
                    progress(current);
                }
            }
            // Symlinks are never followed; special files have no byte total.
            _ => {}
        }
    });
}

#[cfg(target_os = "linux")]
fn walk_small_tree_fd(directory: &Path, cancelled: &AtomicBool) -> Option<(u64, u64, Vec<u64>)> {
    let directory = crate::fs::local::linux_dir::Dir::open(directory).ok()?;
    let mut total = 0u64;
    let mut allocated = 0u64;
    let mut visited = 0u64;
    let mut reported = Vec::new();
    if sum_small_at(
        directory.fd(),
        cancelled,
        &mut visited,
        &mut total,
        &mut allocated,
        &mut reported,
    ) {
        Some((total, allocated, reported))
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn sum_small_at(
    directory: std::os::fd::RawFd,
    cancelled: &AtomicBool,
    visited: &mut u64,
    total: &mut u64,
    allocated: &mut u64,
    reported: &mut Vec<u64>,
) -> bool {
    use crate::fs::local::linux_dir;

    let Ok(entries) = linux_dir::entries(directory) else {
        return true;
    };
    for entry in &entries {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return true;
        }
        *visited += 1;
        if *visited > SERIAL_ENTRY_LIMIT {
            return false;
        }
        match entry.kind(directory) {
            Ok(linux_dir::Kind::Directory) => {
                if let Ok(child) = linux_dir::open_dir_at(directory, entry.name())
                    && !sum_small_at(child.fd(), cancelled, visited, total, allocated, reported)
                {
                    return false;
                }
            }
            Ok(linux_dir::Kind::File) => {
                if let Ok(stat) = linux_dir::statx_size_at(directory, entry.name()) {
                    *total += stat.stx_size;
                    *allocated += stat.stx_blocks.saturating_mul(512);
                    reported.push(*total);
                }
            }
            _ => {}
        }
    }
    true
}

/// The options every size walk uses: everything the shell would count, no
/// standard ignore filters, and symlinks never followed.
#[cfg(not(any(target_os = "linux", windows)))]
fn size_builder(directory: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(directory);
    builder
        .standard_filters(false)
        .hidden(false)
        .follow_links(false);
    builder
}

/// Sums the tree on the calling thread while it stays within
/// [`SERIAL_ENTRY_LIMIT`] entries, buffering the per-file running totals the
/// caller replays through `progress` once this arm owns the answer. `None`
/// means the tree is larger and the caller has to restart it under the
/// parallel walker, discarding the partial total reached here.
#[cfg(not(any(target_os = "linux", windows)))]
fn walk_small_tree(directory: &Path, cancelled: &AtomicBool) -> Option<(u64, Vec<u64>)> {
    let mut total = 0u64;
    let mut visited = 0u64;
    let mut reported = Vec::new();

    for result in size_builder(directory).build() {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return Some((total, reported));
        }

        visited += 1;
        if visited > SERIAL_ENTRY_LIMIT {
            return None;
        }

        if let Ok(entry) = result
            && entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
            && let Ok(metadata) = entry.metadata()
        {
            total += metadata.len();
            reported.push(total);
        }
    }

    Some((total, reported))
}

/// Windows sums a tree with the shared find walk: one `FindFirstFileExW`
/// batch per directory, and sizes and kinds straight out of the
/// `WIN32_FIND_DATAW` the OS already filled — no `stat` per file. Small trees
/// keep the serial attempt for the same reason the other platforms do; a large
/// one spreads whole directories across threads, so a single wide directory is
/// still one thread's work.
#[cfg(windows)]
fn walk_directory_size_windows(
    directory: &Path,
    cancelled: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> DirectorySize {
    use crate::fs::local::windows_find::FindEntries;

    if let Some((total, reported)) = walk_small_tree_windows(directory, cancelled) {
        for current in reported {
            progress(current);
        }
        return DirectorySize {
            logical_bytes: total,
            allocated_bytes: None,
        };
    }

    let total = AtomicU64::new(0);
    let work = SizeWork::new(directory);
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                crate::fs::local::thread_qos::begin_background_work();
                while let Some(directory) = work.next(cancelled) {
                    let mut children = Vec::new();
                    if let Ok(mut entries) = FindEntries::open(&directory) {
                        while let Some(entry) = entries.next_entry() {
                            if cancelled.load(AtomicOrdering::Relaxed) {
                                break;
                            }
                            if entry.is_symlink() {
                                continue;
                            }
                            if entry.is_directory() {
                                children.push(directory.join(entry.name()));
                            } else {
                                let length = entry.size();
                                let current =
                                    total.fetch_add(length, AtomicOrdering::Relaxed) + length;
                                progress(current);
                            }
                        }
                    }
                    work.finish(children);
                }
            });
        }
    });

    DirectorySize {
        logical_bytes: total.load(AtomicOrdering::Relaxed),
        allocated_bytes: None,
    }
}

/// Sums a Windows tree on the calling thread while it stays within
/// [`SERIAL_ENTRY_LIMIT`] entries, buffering the running totals the caller
/// replays once this arm owns the answer.
#[cfg(windows)]
fn walk_small_tree_windows(directory: &Path, cancelled: &AtomicBool) -> Option<(u64, Vec<u64>)> {
    use crate::fs::local::windows_find::FindEntries;

    let mut total = 0u64;
    let mut visited = 0u64;
    let mut reported = Vec::new();
    let mut stack = vec![directory.to_path_buf()];

    while let Some(directory) = stack.pop() {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return Some((total, reported));
        }

        let Ok(mut entries) = FindEntries::open(&directory) else {
            continue;
        };

        while let Some(entry) = entries.next_entry() {
            if cancelled.load(AtomicOrdering::Relaxed) {
                return Some((total, reported));
            }

            visited += 1;
            if visited > SERIAL_ENTRY_LIMIT {
                return None;
            }

            if entry.is_symlink() {
                continue;
            }
            if entry.is_directory() {
                stack.push(directory.join(entry.name()));
            } else {
                total += entry.size();
                reported.push(total);
            }
        }
    }

    Some((total, reported))
}

/// The directory queue the Windows size walk shares between its threads: LIFO
/// for a warm page cache, finished when nothing is queued and no thread is
/// still walking a directory it popped.
#[cfg(windows)]
struct SizeWork {
    queue: std::sync::Mutex<SizeQueue>,
    wake: std::sync::Condvar,
}

#[cfg(windows)]
struct SizeQueue {
    directories: Vec<PathBuf>,
    active: usize,
    done: bool,
}

#[cfg(windows)]
impl SizeWork {
    fn new(root: &Path) -> Self {
        Self {
            queue: std::sync::Mutex::new(SizeQueue {
                directories: vec![root.to_path_buf()],
                active: 0,
                done: false,
            }),
            wake: std::sync::Condvar::new(),
        }
    }

    fn next(&self, cancelled: &AtomicBool) -> Option<PathBuf> {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());

        loop {
            if queue.done || cancelled.load(AtomicOrdering::Relaxed) {
                queue.done = true;
                queue.directories.clear();
                self.wake.notify_all();
                return None;
            }
            if let Some(directory) = queue.directories.pop() {
                queue.active += 1;
                return Some(directory);
            }
            if queue.active == 0 {
                queue.done = true;
                self.wake.notify_all();
                return None;
            }

            queue = self
                .wake
                .wait(queue)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn finish(&self, children: Vec<PathBuf>) {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        queue.active -= 1;
        queue.directories.extend(children);

        if !queue.directories.is_empty() {
            self.wake.notify_one();
        } else if queue.active == 0 {
            queue.done = true;
            self.wake.notify_all();
        }
    }
}

/// Emits a running total at most once per throttle window. The
/// compare-exchange lets exactly one walker thread win each window without a
/// lock on the hot path.
fn emit_size(
    host: &dyn Host,
    operation_id: &str,
    path: &Path,
    size: u64,
    allocated_size: Option<u64>,
    last_emit_ms: &AtomicU64,
    force: bool,
) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let last_ms = last_emit_ms.load(AtomicOrdering::Relaxed);

    if !force {
        if now_ms < last_ms + SIZE_PROGRESS_INTERVAL_MS {
            return;
        }
        if last_emit_ms
            .compare_exchange(
                last_ms,
                now_ms,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Relaxed,
            )
            .is_err()
        {
            return;
        }
    }

    host.emit(UiEvent::DirectorySizeProgress {
        operation_id: operation_id.to_owned(),
        path: path_to_string(path),
        size,
        allocated_size,
        completed: force,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn walks_directory_sizes_including_nested_and_hidden_files() {
        let directory =
            std::env::temp_dir().join(format!("dae-folder-size-test-{}", std::process::id()));
        let nested = directory.join("nested");
        fs::create_dir_all(&nested).expect("create test directory");
        fs::write(directory.join("root.txt"), "root").expect("write root file");
        fs::write(directory.join(".hidden"), "hidden!").expect("write hidden file");
        fs::write(nested.join("leaf.bin"), "leaf-content").expect("write nested file");

        let cancelled = AtomicBool::new(false);
        let last_reported = AtomicU64::new(0);
        let report_count = AtomicU64::new(0);

        let total = walk_directory_size(&directory, &cancelled, &|current| {
            last_reported.store(current, AtomicOrdering::Relaxed);
            report_count.fetch_add(1, AtomicOrdering::Relaxed);
        });

        // Every file — including the hidden and the nested one — is counted
        // exactly once, so the last progress report carries the final total.
        assert_eq!(total.logical_bytes, 4 + 7 + 12);
        assert_eq!(
            last_reported.load(AtomicOrdering::Relaxed),
            total.logical_bytes
        );
        assert_eq!(report_count.load(AtomicOrdering::Relaxed), 3);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// Prints what one folder-size walk costs on a real tree.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_DIRECTORY_SIZE_BENCH=K:/dae-listing-bench/big \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_a_directory_size_walk
    /// ```
    ///
    /// The tree is whatever the variable names; `bench/listing-pipeline
    /// prepare` writes a 35,803-entry one from the repository root. `files` is
    /// how many regular files the walk counted, so `per file` is the fixed cost
    /// of visiting one entry and `throughput` the bytes half — a tree of empty
    /// files isolates the former. A tree within `SERIAL_ENTRY_LIMIT` entries is
    /// summed on the calling thread; past it the parallel walker takes over.
    /// That walker spreads *directories* across threads, never the files inside
    /// one directory, so a single 35,803-entry directory stays on one thread in
    /// both arms. Run a flat tree and a deep one when judging a change. Compare
    /// this test against itself, before and after a change; absolute
    /// milliseconds are per-machine.
    #[test]
    #[ignore = "prints measurements for the directory in DAE_DIRECTORY_SIZE_BENCH"]
    fn reports_the_cost_of_a_directory_size_walk() {
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_DIRECTORY_SIZE_BENCH") else {
            panic!("set DAE_DIRECTORY_SIZE_BENCH to a directory to measure");
        };
        let root = PathBuf::from(root);
        assert!(root.is_dir(), "{} is not a directory", root.display());

        // One untimed walk counts the files the timed walk will visit, so the
        // per-entry figure and the shipped answer come from the same entries.
        let cancelled = AtomicBool::new(false);
        let counted = AtomicU64::new(0);
        let expected = walk_directory_size(&root, &cancelled, &|_| {
            counted.fetch_add(1, AtomicOrdering::Relaxed);
        });
        let files = counted.load(AtomicOrdering::Relaxed);

        // Two warm passes, then seven timed ones; a walk that summed a
        // different number is a bug, not a faster run.
        for _ in 0..2 {
            assert_eq!(measure_directory(&root, &cancelled), expected);
        }
        let mut samples = Vec::with_capacity(7);
        for _ in 0..7 {
            let started = Instant::now();
            let measured = measure_directory(&root, &cancelled);
            samples.push(started.elapsed().as_nanos());
            assert_eq!(measured, expected);
        }
        samples.sort_unstable();

        let median_ms = samples[samples.len() / 2] as f64 / 1e6;
        let mebibytes = expected.logical_bytes as f64 / (1024.0 * 1024.0);

        println!("root       {}", root.display());
        println!("files      {files}");
        println!(
            "bytes      {}  ({mebibytes:.1} MiB)",
            expected.logical_bytes
        );
        println!("allocated  {:?}", expected.allocated_bytes);
        println!("median     {median_ms:.2} ms");
        println!(
            "min/max    {:.2} / {:.2} ms",
            samples[0] as f64 / 1e6,
            samples[samples.len() - 1] as f64 / 1e6
        );
        println!(
            "per file   {:.2} us/file",
            median_ms * 1000.0 / files.max(1) as f64
        );
        println!(
            "throughput {:.1} MiB/s",
            mebibytes / (median_ms / 1000.0).max(f64::MIN_POSITIVE)
        );
    }

    /// The walk the Windows arm replaced: `ignore`'s `WalkBuilder` with a
    /// `metadata` call per file. Same fixture, same answer.
    ///
    /// ```bash
    /// DAE_DIRECTORY_SIZE_BENCH=K:/dae-bench/deep \
    ///   cargo test -p dae-core --lib -- --ignored --nocapture reports_the_ignore_walk_cost
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "prints the ignore-walk vs find-walk cost for DAE_DIRECTORY_SIZE_BENCH"]
    fn reports_the_ignore_walk_cost() {
        use ignore::{WalkBuilder, WalkState};
        use std::time::Instant;

        let Some(root) = std::env::var_os("DAE_DIRECTORY_SIZE_BENCH") else {
            panic!("set DAE_DIRECTORY_SIZE_BENCH to a directory to measure");
        };
        let root = PathBuf::from(root);
        let cancelled = AtomicBool::new(false);

        let find_walk = || {
            let started = Instant::now();
            let total = measure_directory(&root, &cancelled);
            (started.elapsed(), total)
        };
        let ignore_walk = || {
            let total = AtomicU64::new(0);
            let started = Instant::now();
            let mut builder = WalkBuilder::new(&root);
            builder
                .standard_filters(false)
                .hidden(false)
                .follow_links(false);
            builder.build_parallel().run(|| {
                Box::new(|result| {
                    if let Ok(entry) = result
                        && entry.file_type().is_some_and(|kind| kind.is_file())
                        && let Ok(metadata) = entry.metadata()
                    {
                        total.fetch_add(metadata.len(), AtomicOrdering::Relaxed);
                    }
                    WalkState::Continue
                })
            });
            (started.elapsed(), total.load(AtomicOrdering::Relaxed))
        };

        let (_, expected) = find_walk();
        // Two warm passes each, then five timed samples; medians keep one
        // scheduler hiccup from deciding the answer.
        for _ in 0..2 {
            assert_eq!(find_walk().1, expected);
            assert_eq!(ignore_walk().1, expected.logical_bytes);
        }
        let mut find_samples = Vec::new();
        let mut ignore_samples = Vec::new();
        for _ in 0..5 {
            find_samples.push(find_walk().0);
            ignore_samples.push(ignore_walk().0);
        }
        find_samples.sort_unstable();
        ignore_samples.sort_unstable();
        println!(
            "{}: find {:?}, ignore {:?}",
            root.display(),
            find_samples[2],
            ignore_samples[2]
        );
    }

    /// Past `SERIAL_ENTRY_LIMIT` entries the serial arm hands the tree to the
    /// parallel walker; the restart must count every file exactly once.
    #[test]
    fn falls_back_to_the_parallel_walk_past_the_serial_limit() {
        let directory =
            std::env::temp_dir().join(format!("dae-folder-size-limit-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        let files = SERIAL_ENTRY_LIMIT as usize + 8;
        for index in 0..files {
            fs::write(directory.join(format!("file-{index:04}.txt")), "x")
                .expect("write test file");
        }

        let cancelled = AtomicBool::new(false);
        let total = measure_directory(&directory, &cancelled);

        assert_eq!(total.logical_bytes, files as u64);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn cancels_directory_size_walks_before_they_start() {
        let directory =
            std::env::temp_dir().join(format!("dae-folder-size-cancel-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create test directory");
        fs::write(directory.join("file.txt"), "content").expect("write file");

        let cancelled = AtomicBool::new(true);
        let report_count = AtomicU64::new(0);
        let total = walk_directory_size(&directory, &cancelled, &|_| {
            report_count.fetch_add(1, AtomicOrdering::Relaxed);
        });

        assert_eq!(total.logical_bytes, 0);
        assert_eq!(report_count.load(AtomicOrdering::Relaxed), 0);

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// The logical total is unchanged by holes; the allocated total follows
    /// `stx_blocks` from the same statx, cross-checked against std metadata
    /// (an independent read of the same blocks) rather than a hard-coded
    /// block count, which varies by filesystem.
    #[cfg(target_os = "linux")]
    #[test]
    fn sparse_files_count_logical_size_but_few_allocated_blocks() {
        use std::io::{Seek, SeekFrom, Write};
        use std::os::unix::fs::MetadataExt;

        let directory =
            std::env::temp_dir().join(format!("dae-folder-size-sparse-{}", std::process::id()));
        let nested = directory.join("sub");
        fs::create_dir_all(&nested).expect("create test directory");
        // Dense 4 KiB file.
        fs::write(directory.join("dense.bin"), vec![7u8; 4096]).expect("write dense");
        // 8 MiB logical, one written block at the tail (a sparse hole, not
        // zero-content guessing: the extent map is the filesystem's own).
        let mut sparse = fs::File::create(directory.join("sparse.bin")).expect("create sparse");
        sparse
            .seek(SeekFrom::Start(8 * 1024 * 1024 - 4096))
            .expect("seek");
        sparse.write_all(&vec![9u8; 4096]).expect("write tail");
        drop(sparse);
        // Nested dense file + a symlink (never followed: contributes 0).
        fs::write(nested.join("small.bin"), vec![1u8; 100]).expect("write small");
        #[cfg(unix)]
        std::os::unix::fs::symlink("dense.bin", directory.join("link.bin")).expect("symlink");

        let oracle_blocks = |path: &Path| -> u64 {
            fs::metadata(path)
                .expect("metadata")
                .blocks()
                .saturating_mul(512)
        };
        let expected_allocated = oracle_blocks(&directory.join("dense.bin"))
            + oracle_blocks(&directory.join("sparse.bin"))
            + oracle_blocks(&nested.join("small.bin"));

        let cancelled = AtomicBool::new(false);
        let total = measure_directory(&directory, &cancelled);

        assert_eq!(total.logical_bytes, 4096 + 8 * 1024 * 1024 + 100);
        assert_eq!(total.allocated_bytes, Some(expected_allocated));
        assert!(
            total.allocated_bytes.unwrap() < total.logical_bytes / 100,
            "sparse allocated {} must stay far below logical {}",
            total.allocated_bytes.unwrap(),
            total.logical_bytes
        );
        // Walking again after adding the symlink changed nothing is covered
        // by the exact logical assertion above (link target counted once).

        fs::remove_dir_all(directory).expect("remove test directory");
    }

    /// Past the serial limit the parallel Linux walker must produce the
    /// same two totals as the serial arm (restart counts every file once).
    #[cfg(target_os = "linux")]
    #[test]
    fn parallel_walk_reports_the_same_dual_sizes() {
        let directory =
            std::env::temp_dir().join(format!("dae-folder-size-parallel-{}", std::process::id()));
        let nested = directory.join("sub");
        fs::create_dir_all(&nested).expect("create test directory");
        let files = SERIAL_ENTRY_LIMIT as usize + 8;
        for index in 0..files {
            fs::write(nested.join(format!("file-{index:04}.bin")), vec![3u8; 64])
                .expect("write test file");
        }

        let cancelled = AtomicBool::new(false);
        let total = measure_directory(&directory, &cancelled);

        assert_eq!(total.logical_bytes, files as u64 * 64);
        assert!(
            total
                .allocated_bytes
                .is_some_and(|allocated| allocated >= total.logical_bytes),
            "dense files allocate at least their logical size: {total:?}"
        );

        fs::remove_dir_all(directory).expect("remove test directory");
    }
}
