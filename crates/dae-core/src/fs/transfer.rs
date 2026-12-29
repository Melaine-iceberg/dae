//! Generic transfer engine that moves entries between any two backends
//! through the trait's primitive operations (stat, mkdir, streams, remove).
//! Local-to-local transfers keep the backend-native rayon path in
//! `local/operations.rs`; every other combination lands here.

use super::error::FileSystemError;
use super::progress::FileOperationProgressReporterTrait;
use super::types::{
    ConflictAction, DirectoryEntry, EntryKind, EntryStat, TransferConflict, TransferPair,
};
use super::vfs::{FileSystemBackend, SharedBackend};
use rayon::prelude::*;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, RwLock};
use std::thread;

const STREAM_CHUNK_BYTES: usize = 256 * 1024;

/// Requests the engine keeps in flight against a remote backend.
///
/// Every backend reached through this module is network-bound, so the number
/// that decides throughput is how many requests are outstanding, not how many
/// cores the machine has. Single digits is deliberate: the per-request win is
/// mostly spent by four, while SMB servers, SFTP sessions, and cloud APIs all
/// start throttling — or failing requests outright — when a client opens a
/// core-count-sized burst.
const CROSS_BACKEND_CONCURRENCY: usize = 4;

/// Pool the cross-backend engine runs on.
///
/// The local bulk path has its own core-sized pool in `local::operations`;
/// this one is small and fixed because it caps *outstanding requests*, not CPU
/// work. Keeping it separate also means a large remote transfer cannot starve
/// the directory listings that paint the explorer.
fn cross_backend_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();

    POOL.get_or_init(|| {
        ThreadPoolBuilder::new()
            .num_threads(CROSS_BACKEND_CONCURRENCY)
            .thread_name(|index| format!("dae-remote-{index}"))
            .build()
            .expect("build the cross-backend transfer pool")
    })
}

/// Collects results from concurrent tasks back into submission order.
///
/// The journal handed to the undo layer reads far better — and tests stay
/// deterministic — when entries appear in the order the caller asked for,
/// even though the work finishes in whatever order the network allows.
struct OrderedSink<T> {
    slots: Mutex<Vec<(usize, T)>>,
}

impl<T> OrderedSink<T> {
    fn new() -> Self {
        Self {
            slots: Mutex::new(Vec::new()),
        }
    }

    fn push(&self, index: usize, value: T) {
        self.lock().push((index, value));
    }

    /// Appends everything collected so far to `out`, in the order the values
    /// were indexed. Call it even when the work failed: entries that did land
    /// still belong in the journal so the caller can undo a partial transfer.
    fn drain_into(self, out: &mut Vec<T>) {
        let mut slots = self
            .slots
            .into_inner()
            .unwrap_or_else(|error| error.into_inner());
        slots.sort_by_key(|(index, _)| *index);
        out.extend(slots.into_iter().map(|(_, value)| value));
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(usize, T)>> {
        self.slots.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// Chunks that may queue between the reading and the writing side. Two is the
/// minimum that keeps a read outstanding while a write is in flight; a deeper
/// queue would only hold more of the file in memory.
const STREAM_PIPELINE_DEPTH: usize = 2;

/// Locale-dependent token appended to duplicate names ("副本" / "copy" / …).
/// The frontend pushes the localized token at startup and on language
/// changes; the Chinese default keeps unit tests independent of UI state.
static DUPLICATE_SUFFIX: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new("副本".to_owned()));

/// Sets the suffix used for duplicate naming (Keep-Both conflicts and the
/// duplicate action). Empty input is ignored to avoid corrupting names.
pub fn set_duplicate_suffix(suffix: &str) {
    if suffix.is_empty() {
        return;
    }
    if let Ok(mut lock) = DUPLICATE_SUFFIX.write() {
        *lock = suffix.to_owned();
    }
}

/// One source entry paired with the backend that serves it.
pub struct TransferSource {
    pub path: String,
    pub backend: SharedBackend,
    /// How the destination is resolved when the target name already exists.
    pub on_conflict: ConflictAction,
}

struct PlanEntry {
    source: TransferSource,
    stat: EntryStat,
    destination: String,
    /// The existing destination entry a `Replace` entry deletes first.
    replacement: Option<EntryStat>,
}

/// Copies sources into `destination` (a directory on `destination_backend`).
/// Each source's [`ConflictAction`] decides what happens when the target
/// name already exists; `Fail` keeps the legacy "never overwrite" behavior.
/// Every completed entry is appended to `journal` so callers can build an
/// undo record even when a later entry fails.
pub fn copy_entries(
    sources: Vec<TransferSource>,
    destination: &str,
    destination_backend: &SharedBackend,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
) -> Result<(), FileSystemError> {
    cross_backend_pool().install(|| {
        let plan = build_plan(sources, destination, destination_backend)?;
        progress.start(
            plan.par_iter()
                .map(|entry| {
                    count_copy_units(
                        entry.source.backend.as_ref(),
                        &entry.source.path,
                        &entry.stat,
                    )
                    .and_then(|units| add_replacement_units(destination_backend, entry, units))
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .sum(),
        );

        let completed = OrderedSink::new();
        let outcome = plan.par_iter().enumerate().try_for_each(
            |(index, entry)| -> Result<(), FileSystemError> {
                progress.begin_entry(Path::new(&entry.source.path));
                remove_replacement(destination_backend, entry, progress)?;
                let same_backend = Arc::ptr_eq(&entry.source.backend, destination_backend);
                copy_node(
                    entry.source.backend.as_ref(),
                    &entry.source.path,
                    &entry.stat,
                    destination_backend.as_ref(),
                    &entry.destination,
                    progress,
                    entry.source.on_conflict == ConflictAction::Merge,
                    same_backend,
                )?;
                completed.push(
                    index,
                    TransferPair {
                        source: entry.source.path.clone(),
                        destination: entry.destination.clone(),
                    },
                );
                Ok(())
            },
        );

        // Journalled whether or not the batch finished: a copy that failed
        // halfway still needs an undo record for what it did land.
        completed.drain_into(journal);
        outcome?;

        progress.finish();
        Ok(())
    })
}

/// Moves sources into `destination`, preferring a protocol-native rename when
/// source and destination share one backend, falling back to copy + delete.
/// Each source's [`ConflictAction`] decides what happens when the target name
/// already exists. Every completed entry is appended to `journal` so callers
/// can build an undo record even when a later entry fails.
pub fn move_entries(
    sources: Vec<TransferSource>,
    destination: &str,
    destination_backend: &SharedBackend,
    progress: &dyn FileOperationProgressReporterTrait,
    journal: &mut Vec<TransferPair>,
) -> Result<(), FileSystemError> {
    cross_backend_pool().install(|| {
        let plan = build_plan(sources, destination, destination_backend)?;
        progress.start(
            plan.par_iter()
                .map(|entry| {
                    count_copy_units(
                        entry.source.backend.as_ref(),
                        &entry.source.path,
                        &entry.stat,
                    )
                    .and_then(|copy| {
                        count_delete_units(
                            entry.source.backend.as_ref(),
                            &entry.source.path,
                            &entry.stat,
                        )
                        .map(|delete| copy + delete)
                    })
                    .and_then(|units| add_replacement_units(destination_backend, entry, units))
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .sum(),
        );

        let completed = OrderedSink::new();
        let move_one = |index: usize, entry: &PlanEntry| -> Result<(), FileSystemError> {
            progress.begin_entry(Path::new(&entry.source.path));
            remove_replacement(destination_backend, entry, progress)?;

            let same_backend = Arc::ptr_eq(&entry.source.backend, destination_backend);
            let native_rename = if same_backend && entry.source.backend.capabilities().rename {
                entry
                    .source
                    .backend
                    .rename_to(&entry.source.path, &entry.destination)
                    .is_ok()
            } else {
                false
            };

            if native_rename {
                let units = count_copy_units(
                    entry.source.backend.as_ref(),
                    &entry.source.path,
                    &entry.stat,
                )? + count_delete_units(
                    entry.source.backend.as_ref(),
                    &entry.source.path,
                    &entry.stat,
                )?;
                progress.advance_by(units, Path::new(&entry.source.path));
            } else {
                copy_node(
                    entry.source.backend.as_ref(),
                    &entry.source.path,
                    &entry.stat,
                    destination_backend.as_ref(),
                    &entry.destination,
                    progress,
                    entry.source.on_conflict == ConflictAction::Merge,
                    same_backend,
                )?;
                delete_node(
                    entry.source.backend.as_ref(),
                    &entry.source.path,
                    &entry.stat,
                    progress,
                )?;
            }

            completed.push(
                index,
                TransferPair {
                    source: entry.source.path.clone(),
                    destination: entry.destination.clone(),
                },
            );
            Ok(())
        };

        let outcome = plan
            .par_iter()
            .enumerate()
            .try_for_each(|(index, entry)| move_one(index, entry));

        completed.drain_into(journal);
        outcome?;

        progress.finish();
        Ok(())
    })
}

/// Work units contributed by a `Replace` entry's existing destination tree.
fn add_replacement_units(
    destination_backend: &SharedBackend,
    entry: &PlanEntry,
    units: u64,
) -> Result<u64, FileSystemError> {
    match &entry.replacement {
        Some(stat) => {
            Ok(units + count_delete_units(destination_backend.as_ref(), &entry.destination, stat)?)
        }
        None => Ok(units),
    }
}

/// Deletes the existing destination tree of a `Replace` entry before the
/// source is transferred onto its path.
fn remove_replacement(
    destination_backend: &SharedBackend,
    entry: &PlanEntry,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    match &entry.replacement {
        Some(stat) => delete_node(
            destination_backend.as_ref(),
            &entry.destination,
            stat,
            progress,
        ),
        None => Ok(()),
    }
}

/// Reports every source whose target name already exists in `destination`,
/// with both sides' metadata for the conflict dialog. Sources that would land
/// on themselves (a no-op the engine skips) are not conflicts.
pub fn find_conflicts(
    sources: Vec<TransferSource>,
    destination: &str,
    destination_backend: &SharedBackend,
) -> Result<Vec<TransferConflict>, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before pasting".into(),
        ));
    }

    ensure_unique_paths(&sources)?;

    if destination_backend.stat(destination)?.kind != EntryKind::Directory {
        return Err(FileSystemError::NotDirectory(destination.to_owned()));
    }

    // Each source costs up to two round trips (the target's stat and its own),
    // so the whole batch is resolved concurrently and reported in the order
    // the caller listed it.
    let reported: Result<Vec<Option<TransferConflict>>, FileSystemError> = cross_backend_pool()
        .install(|| {
            sources
                .par_iter()
                .map(|source| {
                    let name = source.backend.entry_name(&source.path).map_err(|_| {
                        FileSystemError::InvalidInput(format!(
                            "The root of a volume cannot be copied or moved: {}",
                            source.path
                        ))
                    })?;
                    let target = join_path(destination, &name);

                    if Arc::ptr_eq(&source.backend, destination_backend)
                        && same_backend_path(&source.path, &target)
                    {
                        return Ok(None);
                    }

                    let target_stat = match destination_backend.stat(&target) {
                        Err(FileSystemError::NotFound(_)) => return Ok(None),
                        Err(error) => return Err(error),
                        Ok(stat) => stat,
                    };
                    let source_stat = source.backend.stat(&source.path)?;

                    Ok(Some(TransferConflict {
                        source_path: source.path.clone(),
                        target_path: target,
                        name,
                        source_kind: source_stat.kind,
                        source_size: stat_size(&source_stat),
                        source_modified_at: source_stat.modified_at,
                        target_kind: target_stat.kind,
                        target_size: stat_size(&target_stat),
                        target_modified_at: target_stat.modified_at,
                    }))
                })
                .collect()
        });

    Ok(reported?.into_iter().flatten().collect())
}

fn stat_size(stat: &EntryStat) -> Option<u64> {
    (stat.kind != EntryKind::Directory).then_some(stat.size)
}

/// Deletes entries anywhere in the VFS, depth-first.
pub fn delete_entries(
    targets: Vec<TransferSource>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    if targets.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before deleting".into(),
        ));
    }

    ensure_unique_paths(&targets)?;

    cross_backend_pool().install(|| {
        let stats = targets
            .par_iter()
            .map(|target| target.backend.stat(&target.path))
            .collect::<Result<Vec<_>, FileSystemError>>()?;

        progress.start(
            targets
                .par_iter()
                .zip(stats.par_iter())
                .map(|(target, stat)| {
                    count_delete_units(target.backend.as_ref(), &target.path, stat)
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .sum(),
        );

        targets
            .par_iter()
            .zip(stats.par_iter())
            .try_for_each(|(target, stat)| {
                progress.begin_entry(Path::new(&target.path));
                delete_node(target.backend.as_ref(), &target.path, stat, progress)
            })?;

        progress.finish();
        Ok(())
    })
}

/// Duplicates entries next to their originals with "副本" suffixes
/// ("报告.txt" → "报告 副本.txt", then "报告 副本 2.txt", …). Works on any
/// backend because each copy runs through the same engine as copy/paste.
pub fn duplicate_sources(
    sources: Vec<TransferSource>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<Vec<String>, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before duplicating".into(),
        ));
    }

    ensure_unique_paths(&sources)?;

    cross_backend_pool().install(|| {
        let stats = sources
            .par_iter()
            .map(|source| source.backend.stat(&source.path))
            .collect::<Result<Vec<_>, FileSystemError>>()?;

        progress.start(
            sources
                .par_iter()
                .zip(stats.par_iter())
                .map(|(source, stat)| count_copy_units(source.backend.as_ref(), &source.path, stat))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .sum(),
        );

        // Two sources can only collide on a duplicate name when they sit in the
        // same directory with the same name, which `ensure_unique_paths` above
        // already rejected — so concurrent naming stays collision-free.
        let created = OrderedSink::new();
        let outcome = sources
            .par_iter()
            .zip(stats.par_iter())
            .enumerate()
            .try_for_each(|(index, (source, stat))| -> Result<(), FileSystemError> {
                progress.begin_entry(Path::new(&source.path));
                let destination = unique_duplicate_path(source)?;

                copy_node(
                    source.backend.as_ref(),
                    &source.path,
                    stat,
                    source.backend.as_ref(),
                    &destination,
                    progress,
                    false,
                    true,
                )?;

                created.push(index, destination);
                Ok(())
            });

        let mut created_paths = Vec::with_capacity(sources.len());
        created.drain_into(&mut created_paths);
        outcome?;

        progress.finish();
        Ok(created_paths)
    })
}

/// Computes the first free sibling path for a duplicate of `source`.
fn unique_duplicate_path(source: &TransferSource) -> Result<String, FileSystemError> {
    let name = source.backend.entry_name(&source.path).map_err(|_| {
        FileSystemError::InvalidInput(format!(
            "The root of a volume cannot be duplicated: {}",
            source.path
        ))
    })?;

    let parent = parent_path_of(&source.path).ok_or_else(|| {
        FileSystemError::InvalidInput(format!(
            "The root of a volume cannot be duplicated: {}",
            source.path
        ))
    })?;

    unique_sibling_path(source.backend.as_ref(), &parent, &name, &HashSet::new())
}

/// The first sibling of `name` in `parent` that neither exists on `backend`
/// nor appears in `reserved` (names other planned entries will claim).
fn unique_sibling_path(
    backend: &dyn FileSystemBackend,
    parent: &str,
    name: &str,
    reserved: &HashSet<String>,
) -> Result<String, FileSystemError> {
    let mut attempt = 0_u32;
    loop {
        let candidate_name = duplicate_name(name, attempt);
        let candidate = join_path(parent, &candidate_name);

        if reserved.contains(&candidate_name) {
            attempt += 1;
            continue;
        }

        match backend.stat(&candidate) {
            Err(FileSystemError::NotFound(_)) => return Ok(candidate),
            Err(error) => return Err(error),
            Ok(_) => attempt += 1,
        }
    }
}

/// The directory containing `path`, keeping the trailing separator style.
pub fn parent_path_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let separator_index = trimmed.rfind(['/', '\\'])?;
    Some(trimmed[..=separator_index].to_owned())
}

/// "report.txt" → "report 副本.txt" → "report 副本 2.txt"; directories keep
/// their full name because they have no extension to preserve. The suffix
/// token follows the UI locale (see [`set_duplicate_suffix`]).
pub fn duplicate_name(name: &str, attempt: u32) -> String {
    let token = match DUPLICATE_SUFFIX.read() {
        Ok(lock) => lock.clone(),
        Err(poisoned) => poisoned.into_inner().to_owned(),
    };
    let suffix = if attempt == 0 {
        token
    } else {
        format!("{token} {}", attempt + 1)
    };

    let Some((stem, extension)) = name.rsplit_once('.') else {
        return format!("{name} {suffix}");
    };

    if stem.is_empty() {
        return format!("{name} {suffix}");
    }

    format!("{stem} {suffix}.{extension}")
}

fn build_plan(
    sources: Vec<TransferSource>,
    destination: &str,
    destination_backend: &SharedBackend,
) -> Result<Vec<PlanEntry>, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before pasting".into(),
        ));
    }

    ensure_unique_paths(&sources)?;

    if destination_backend.stat(destination)?.kind != EntryKind::Directory {
        return Err(FileSystemError::NotDirectory(destination.to_owned()));
    }

    // One `stat` (and, on cloud storage, one name lookup) per source is a
    // round trip each, so they go out together before the sequential part of
    // planning — which is what depends on the order they arrive in — runs.
    let resolved: Vec<Result<(EntryStat, String), FileSystemError>> = sources
        .par_iter()
        .map(|source| {
            let stat = source.backend.stat(&source.path)?;
            let name = source.backend.entry_name(&source.path).map_err(|_| {
                FileSystemError::InvalidInput(format!(
                    "The root of a volume cannot be copied or moved: {}",
                    source.path
                ))
            })?;
            Ok((stat, name))
        })
        .collect();

    let mut planned_names = HashSet::new();
    let mut plan = Vec::with_capacity(sources.len());

    for (source, resolved) in sources.into_iter().zip(resolved) {
        let (stat, name) = resolved?;

        if !planned_names.insert(name.clone()) {
            return Err(FileSystemError::AlreadyExists(format!(
                "Multiple selected entries have the same name: {name}"
            )));
        }

        let target = join_path(destination, &name);

        // A source that would land on itself is a no-op, not a conflict.
        if Arc::ptr_eq(&source.backend, destination_backend)
            && same_backend_path(&source.path, &target)
        {
            continue;
        }

        let (destination_path, replacement) = match destination_backend.stat(&target) {
            Err(FileSystemError::NotFound(_)) => (target, None),
            Err(error) => return Err(error),
            Ok(target_stat) => match source.on_conflict {
                ConflictAction::Fail => {
                    return Err(FileSystemError::AlreadyExists(target));
                }
                ConflictAction::Skip => continue,
                ConflictAction::Replace => (target, Some(target_stat)),
                ConflictAction::ReplaceIfNewer => {
                    let replace = match (stat.modified_at, target_stat.modified_at) {
                        (Some(s), Some(d)) => s > d.saturating_add(2_000),
                        _ => true,
                    };
                    if replace {
                        (target, Some(target_stat))
                    } else {
                        continue;
                    }
                }
                ConflictAction::ReplaceIfDifferentSize => {
                    let different = stat.kind != target_stat.kind
                        || (stat.kind == EntryKind::File && stat.size != target_stat.size);
                    if different {
                        (target, Some(target_stat))
                    } else {
                        continue;
                    }
                }
                // Merging keeps the existing entry: `copy_node` decides per
                // file whether it still has to be written.
                ConflictAction::Merge => (target, None),
                ConflictAction::KeepBoth => {
                    let kept = unique_sibling_path(
                        destination_backend.as_ref(),
                        destination,
                        &name,
                        &planned_names,
                    )?;
                    let kept_name = destination_backend
                        .entry_name(&kept)
                        .unwrap_or_else(|_| last_segment(&kept).unwrap_or_default().to_owned());
                    planned_names.insert(kept_name);
                    (kept, None)
                }
            },
        };

        if stat.kind == EntryKind::Directory
            && Arc::ptr_eq(&source.backend, destination_backend)
            && path_contains(&source.path, &destination_path)
        {
            return Err(FileSystemError::InvalidInput(format!(
                "Cannot paste a folder into itself: {}",
                source.path
            )));
        }

        plan.push(PlanEntry {
            source,
            stat,
            destination: destination_path,
            replacement,
        });
    }

    Ok(plan)
}

/// Path equality on one backend: exact on POSIX, case-insensitive with
/// unified separators on Windows (sources arrive with `\` while joined
/// targets use `/`).
fn same_backend_path(left: &str, right: &str) -> bool {
    fn normalize(path: &str) -> String {
        let trimmed = path.trim_end_matches(['/', '\\']);

        #[cfg(windows)]
        {
            trimmed.replace('\\', "/").to_lowercase()
        }

        #[cfg(not(windows))]
        {
            trimmed.to_owned()
        }
    }

    normalize(left) == normalize(right)
}

/// Builds the `EntryStat` for a child entry from what its listing already
/// reported, so walking a tree does not spend a round trip per entry on
/// metadata that has already been handed over.
///
/// Every backend's `read_dir` reports the same `kind` its `stat` would, and
/// the same size for regular files, which is what makes the sized case usable
/// as-is. Everything else — symlinks, and whatever else a backend cannot size
/// — still goes through `stat`, so those keep the type that backend reports
/// for them instead of being second-guessed here.
///
/// Directories report a size of zero: nothing downstream reads it, because
/// copy units come from the children and delete units count the node itself.
/// Skipping the lookup therefore cannot change what is copied or counted.
fn child_stat(
    backend: &dyn FileSystemBackend,
    entry: &DirectoryEntry,
) -> Result<EntryStat, FileSystemError> {
    match entry.size {
        Some(size) => Ok(EntryStat {
            kind: entry.kind,
            size,
            modified_at: entry.modified_at,
        }),
        None if entry.kind == EntryKind::Directory => Ok(EntryStat {
            kind: EntryKind::Directory,
            size: 0,
            modified_at: entry.modified_at,
        }),
        None => backend.stat(&entry.path),
    }
}

/// Copies one node. A directory is created, then its children are copied
/// concurrently — siblings are independent, and both the pool the engine runs
/// on and `try_for_each` bound how many of them reach the backend at once and
/// stop handing out new ones as soon as a child fails.
///
/// A file or symlink streams as content; a symlink materializes as a regular
/// file on the destination, which is the only portable mapping.
///
/// `merge` is the "continue a cancelled copy" mode: an existing directory is
/// kept and entered instead of being replaced, a file whose destination
/// already matches the source byte count and modification time is counted
/// as done without being read, and a *smaller* destination that is at least
/// as new as the source continues from where its own bytes ended — the
/// byte-level resume. Everything else still goes through the normal write
/// path, so a file that changed since the interrupted run is re-copied.
fn copy_node(
    source: &dyn FileSystemBackend,
    source_path: &str,
    stat: &EntryStat,
    destination_backend: &dyn FileSystemBackend,
    destination_path: &str,
    progress: &dyn FileOperationProgressReporterTrait,
    merge: bool,
    same_backend: bool,
) -> Result<(), FileSystemError> {
    // One checkpoint per entry: a paused tree stops before the next file
    // instead of after it, and a cancelled one stops before it starts.
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    let cancel = progress
        .control()
        .map(|control| control.cancellation_token())
        .unwrap_or_default();

    if stat.kind != EntryKind::Directory {
        if merge && destination_matches(destination_backend, destination_path, stat) {
            progress.advance_by(stat.size.max(1), Path::new(source_path));
            return Ok(());
        }

        // Where a partial from the interrupted run ends, or zero when there
        // is nothing worth continuing.
        let resumed_at = if merge {
            resume_offset(destination_backend, destination_path, stat).unwrap_or(0)
        } else {
            0
        };

        if same_backend && resumed_at == 0 && source.capabilities().server_side_copy {
            match source.server_side_copy(source_path, destination_path, &cancel) {
                Ok(()) => {
                    progress.advance_by(stat.size.max(1), Path::new(source_path));
                    return Ok(());
                }
                Err(FileSystemError::Unsupported(_)) => {}
                Err(error) => return Err(error),
            }
        }

        let mut reader = source.open_read(source_path)?;
        let writer = if resumed_at > 0 && destination_backend.capabilities().resumable_write {
            match destination_backend.open_write_at(destination_path, resumed_at) {
                Ok(writer) => {
                    // The skipped prefix is already on disk; count it so the
                    // bar describes the file, not the remainder.
                    progress.advance_by(resumed_at, Path::new(source_path));
                    skip_bytes(reader.as_mut(), resumed_at)?;
                    writer
                }
                // The backend cannot position a writer: start over, the way
                // the first run did.
                Err(_) => destination_backend.open_write(destination_path)?,
            }
        } else {
            destination_backend.open_write(destination_path)?
        };
        return match copy_stream(reader.as_mut(), writer, source_path, progress) {
            Ok(()) => Ok(()),
            Err(error) => {
                // A cancelled file is a truncated file, and it stays: the
                // status center's continue answers through Merge, which
                // picks the partial up at its own end. An ordinary copy
                // onto the same name meets the conflict dialog, and
                // Replace removes the partial before writing — both are
                // deliberate answers about a file the user can see.
                Err(error)
            }
        };
    }

    match destination_backend.mkdir(destination_path) {
        Ok(()) => {}
        // A merge walks into a directory the interrupted run already created.
        Err(FileSystemError::AlreadyExists(_)) if merge => {}
        Err(error) => return Err(error),
    }
    progress.advance(Path::new(destination_path));

    let view = source.read_dir(source_path)?;
    view.entries.par_iter().try_for_each(|entry| {
        let entry_stat = child_stat(source, entry)?;
        copy_node(
            source,
            &entry.path,
            &entry_stat,
            destination_backend,
            &join_path(destination_path, &entry.name),
            progress,
            merge,
            same_backend,
        )
    })
}

/// Filesystems that only store whole seconds (FAT, most SMB servers) report a
/// time the source may state with more precision; anything inside two seconds
/// is the same write.
pub(crate) const MERGE_TIME_TOLERANCE_MS: u64 = 2_000;

/// True when `destination_path` already holds the file `stat` describes.
///
/// The rule is "same length, and no older than the source", not "same
/// modification time". A copy stamps the destination with the moment it was
/// written — `fs::copy` preserves the source time on Windows and does not on
/// Linux, and a streamed upload never does — so requiring equal times would
/// re-copy everything on some platforms and nothing on others. A destination at
/// least as new as the source cannot be stale, while a source edited after the
/// interrupted run is newer and still gets copied; so does every truncated
/// partial, because its length differs.
///
/// The residual risk — a *different* file of exactly the same length, written
/// later — is why this only ever runs under [`ConflictAction::Merge`], which the
/// UI produces for "continue this cancelled copy" and nothing else.
fn destination_matches(
    destination_backend: &dyn FileSystemBackend,
    destination_path: &str,
    stat: &EntryStat,
) -> bool {
    let Ok(existing) = destination_backend.stat(destination_path) else {
        return false;
    };

    if existing.kind == EntryKind::Directory || existing.size != stat.size {
        return false;
    }

    match (existing.modified_at, stat.modified_at) {
        // A backend that cannot report a time leaves the caller no way to tell
        // a stale copy from a fresh one, so the file is written again.
        (Some(existing), Some(source)) => {
            existing.saturating_add(MERGE_TIME_TOLERANCE_MS) >= source
        }
        _ => false,
    }
}

/// Where a merge should continue writing `stat`'s file, or `None` when the
/// destination is not the interrupted run's own partial.
///
/// A partial is: a file, non-empty, smaller than the source (its equal
/// twin is [`destination_matches`]), never larger — a larger file is
/// something else and gets overwritten — and at least as new as the
/// source, so a source edited after the interrupted run is re-copied from
/// zero rather than grafted onto stale bytes.
fn resume_offset(
    destination_backend: &dyn FileSystemBackend,
    destination_path: &str,
    stat: &EntryStat,
) -> Option<u64> {
    let existing = destination_backend.stat(destination_path).ok()?;
    if existing.kind != EntryKind::File || existing.size == 0 || existing.size >= stat.size {
        return None;
    }
    let partial_size = existing.size;
    match (existing.modified_at, stat.modified_at) {
        (Some(modified), Some(source))
            if modified.saturating_add(MERGE_TIME_TOLERANCE_MS) >= source =>
        {
            Some(partial_size)
        }
        _ => None,
    }
}

/// Reads and discards `bytes` from `reader`: the read primitive has no
/// seek, so the resume's prefix is streamed past. A local source pays
/// nothing the next read would not; a network source pays it once per
/// resume, which is still cheaper than re-transferring what already landed.
fn skip_bytes(reader: &mut dyn Read, bytes: u64) -> Result<(), FileSystemError> {
    let mut remaining = bytes;
    let mut buffer = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let read = reader.read(&mut buffer[..want])?;
        if read == 0 {
            return Err(FileSystemError::Io(format!(
                "the source ended {bytes} bytes in: shorter than the partial"
            )));
        }
        remaining -= read as u64;
    }
    Ok(())
}

/// One chunk handed from the reading side to the writing side, carrying its
/// buffer back for reuse once it has been written.
struct StreamChunk {
    bytes: Vec<u8>,
    len: usize,
}

/// Streams `reader` into `writer` with the reads and the writes running
/// concurrently, so a destination whose writes are slow to acknowledge (SMB,
/// SFTP, cloud) no longer makes every read wait behind one.
///
/// The caller keeps reading on its own thread while a writer thread drains
/// chunks over a bounded queue sized [`STREAM_PIPELINE_DEPTH`]; buffers are
/// recycled along the way rather than reallocated per chunk. `progress` is
/// advanced on the reading side, which keeps the reporter single-threaded and
/// means the reported count can lead the bytes that have actually landed by at
/// most the queue depth.
fn copy_stream(
    reader: &mut dyn Read,
    mut writer: Box<dyn Write + Send>,
    source_path: &str,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let (chunk_tx, chunk_rx) = sync_channel::<StreamChunk>(STREAM_PIPELINE_DEPTH);
    let (free_tx, free_rx) = channel::<Vec<u8>>();
    let write_error = Arc::new(Mutex::new(None));

    let writer_error = Arc::clone(&write_error);
    let writer_thread = thread::spawn(move || {
        while let Ok(chunk) = chunk_rx.recv() {
            if let Err(error) = writer.write_all(&chunk.bytes[..chunk.len]) {
                *writer_error.lock().expect("stream write error lock") =
                    Some(FileSystemError::from(error));
                return;
            }

            // A failed send means the reading side is gone; the buffer is
            // dropped with it.
            let _ = free_tx.send(chunk.bytes);
        }

        if let Err(error) = writer.flush() {
            *writer_error.lock().expect("stream write error lock") =
                Some(FileSystemError::from(error));
        }
    });

    // The first `STREAM_PIPELINE_DEPTH` chunks are read into fresh buffers,
    // after which every chunk reuses one the writer handed back.
    let mut allocate_buffers = STREAM_PIPELINE_DEPTH;
    let mut read_error = None;

    loop {
        // Checked before the read rather than after the write: a paused
        // transfer should stop asking the network for bytes, which is the
        // difference between idle and "still downloading into a queue".
        if let Some(control) = progress.control() {
            if let Err(error) = control.gate() {
                read_error = Some(error);
                break;
            }
        }

        let mut bytes = if allocate_buffers > 0 {
            allocate_buffers -= 1;
            vec![0_u8; STREAM_CHUNK_BYTES]
        } else {
            // Only ever blocks while the writer is alive and writing: it
            // returns a buffer per chunk, and drops its sender on failure,
            // which is what unblocks this.
            match free_rx.recv() {
                Ok(bytes) => bytes,
                Err(_) => break,
            }
        };

        match reader.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => {
                // Dropping `chunk_tx` below is what ends the writer; a failure
                // here means the writer already stopped, so there is nothing
                // left to drain.
                if chunk_tx.send(StreamChunk { bytes, len: read }).is_err() {
                    break;
                }
                progress.advance_by(read as u64, Path::new(source_path));

                // The rate limit is paid on the reading side, against the
                // bytes that just entered the pipeline.
                if let Some(control) = progress.control() {
                    if let Err(error) = control.advance(read as u64) {
                        read_error = Some(error);
                        break;
                    }
                }
            }
            Err(error) => {
                read_error = Some(FileSystemError::from(error));
                break;
            }
        }
    }

    // Dropping the sender ends the writer's receive loop. Joining it both
    // keeps a failed transfer from finishing in the background after it was
    // reported, and turns a panicking writer into a failure instead of a
    // truncated file that looks like a success.
    drop(chunk_tx);
    let writer_panicked = writer_thread.join().is_err();

    if let Some(error) = read_error {
        return Err(error);
    }

    if let Some(error) = write_error.lock().expect("stream write error lock").take() {
        return Err(error);
    }

    if writer_panicked {
        return Err(FileSystemError::Internal(format!(
            "Writing {source_path} stopped unexpectedly"
        )));
    }

    Ok(())
}

/// Deletes `path`, depth-first: every child goes before the directory that
/// holds it. Siblings are removed concurrently, which is what lets a tree on a
/// remote backend clear at request concurrency instead of one round trip at a
/// time.
fn delete_node(
    backend: &dyn FileSystemBackend,
    path: &str,
    stat: &EntryStat,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    if let Some(control) = progress.control() {
        control.gate()?;
    }

    if stat.kind == EntryKind::Directory {
        let view = backend.read_dir(path)?;
        view.entries.par_iter().try_for_each(|entry| {
            let entry_stat = child_stat(backend, entry)?;
            delete_node(backend, &entry.path, &entry_stat, progress)
        })?;
    }

    backend.remove(path)?;
    progress.advance(Path::new(path));
    Ok(())
}

/// Work units for copying: file bytes plus one per directory created, summed
/// over the whole tree so progress totals match what execution advances.
///
/// The walk is itself concurrent, and it runs before the first byte moves, so
/// its latency is the delay before the progress bar has a total. On a remote
/// backend that is now one listing per directory rather than a listing plus a
/// `stat` per entry, because the entries come back already sized — see
/// [`child_stat`].
fn count_copy_units(
    backend: &dyn FileSystemBackend,
    path: &str,
    stat: &EntryStat,
) -> Result<u64, FileSystemError> {
    if stat.kind != EntryKind::Directory {
        return Ok(stat.size.max(1));
    }

    let children: Result<Vec<u64>, FileSystemError> = backend
        .read_dir(path)?
        .entries
        .par_iter()
        .map(|entry| {
            let entry_stat = child_stat(backend, entry)?;
            count_copy_units(backend, &entry.path, &entry_stat)
        })
        .collect();

    Ok(1 + children?.into_iter().sum::<u64>())
}

/// Work units for deleting: one per removed node, summed over the whole tree.
fn count_delete_units(
    backend: &dyn FileSystemBackend,
    path: &str,
    stat: &EntryStat,
) -> Result<u64, FileSystemError> {
    if stat.kind != EntryKind::Directory {
        return Ok(1);
    }

    let children: Result<Vec<u64>, FileSystemError> = backend
        .read_dir(path)?
        .entries
        .par_iter()
        .map(|entry| {
            let entry_stat = child_stat(backend, entry)?;
            count_delete_units(backend, &entry.path, &entry_stat)
        })
        .collect();

    Ok(1 + children?.into_iter().sum::<u64>())
}

fn ensure_unique_paths(sources: &[TransferSource]) -> Result<(), FileSystemError> {
    let mut unique_paths = HashSet::new();
    for source in sources {
        if !unique_paths.insert(source.path.clone()) {
            return Err(FileSystemError::InvalidInput(format!(
                "The same entry was selected more than once: {}",
                source.path
            )));
        }
    }

    Ok(())
}

pub fn last_segment(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|segment| !segment.is_empty())
}

fn join_path(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches(['/', '\\']), name)
}

/// True when `descendant` lies inside `ancestor`, on the same backend.
///
/// Both arguments are path *strings* in one spelling — callers pass display
/// paths (`path_to_string`), which is what makes it immune to the verbatim
/// prefix `canonicalize` adds on Windows.
pub(super) fn path_contains(ancestor: &str, descendant: &str) -> bool {
    let ancestor = ancestor.trim_end_matches(['/', '\\']);
    let descendant = descendant.trim_end_matches(['/', '\\']);
    descendant.len() > ancestor.len()
        && descendant.starts_with(ancestor)
        && descendant[ancestor.len()..]
            .chars()
            .next()
            .is_some_and(|next| next == '/' || next == '\\')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::local::LocalBackend;
    use crate::fs::test_support::TestProgress;
    use crate::fs::types::{DirectoryView, NewEntryKind, SearchResponse};
    use crate::fs::vfs;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    /// Passes every call through to the local backend while recording how many
    /// of them were in flight at the same time, which is what tells real
    /// concurrency apart from a loop that merely looks parallel.
    ///
    /// Each call parks briefly so the window is wide enough to overlap: the
    /// local disk answers faster than the threads can be scheduled, and on a
    /// remote backend the round trip itself is the delay being modelled.
    struct ProbeBackend {
        inner: LocalBackend,
        in_flight: AtomicUsize,
        peak: AtomicUsize,
        /// Calls to `stat`. A walk that reuses what its listing reported must
        /// not move this number, which is what makes the saving observable
        /// rather than merely asserted in a comment.
        stats: AtomicUsize,
        /// Paths whose `open_write` always fails, so a batch can be made to
        /// fail partway through while the rest of it still lands.
        poison: Option<String>,
        /// Whether `open_write_at` answers Unsupported, the way a backend
        /// without an offset write does.
        deny_write_at: bool,
    }

    const PROBE_DELAY: std::time::Duration = std::time::Duration::from_millis(10);

    impl ProbeBackend {
        fn new(poison: Option<&str>) -> Self {
            Self::with_flags(poison, false)
        }

        /// The same probe, but one whose destination cannot position a
        /// writer — most network backends until they grow an offset write.
        fn no_offset_writes() -> Self {
            Self::with_flags(None, true)
        }

        fn with_flags(poison: Option<&str>, deny_write_at: bool) -> Self {
            Self {
                inner: LocalBackend,
                in_flight: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                stats: AtomicUsize::new(0),
                poison: poison.map(str::to_owned),
                deny_write_at,
            }
        }

        fn enter(&self) {
            let now = self.in_flight.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            self.peak.fetch_max(now, AtomicOrdering::SeqCst);
            std::thread::sleep(PROBE_DELAY);
        }

        fn leave(&self) {
            self.in_flight.fetch_sub(1, AtomicOrdering::SeqCst);
        }

        fn peak(&self) -> usize {
            self.peak.load(AtomicOrdering::SeqCst)
        }

        fn stat_calls(&self) -> usize {
            self.stats.load(AtomicOrdering::SeqCst)
        }
    }

    impl FileSystemBackend for ProbeBackend {
        fn capabilities(&self) -> vfs::Capabilities {
            vfs::Capabilities {
                is_local: false,
                read: true,
                write: true,
                rename: true,
                delete: true,
                resumable_write: !self.deny_write_at,
                server_side_copy: false,
                stream_list: false,
                search: true,
                native_watch: false,
                edit_properties: false,
                edit_properties_recursive: false,
                trash: false,
                batch_stat: false,
                isolated_worker: false,
            }
        }

        fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
            self.inner.read_dir(path)
        }

        fn create_entry(
            &self,
            directory: &str,
            name: &str,
            kind: NewEntryKind,
        ) -> Result<String, FileSystemError> {
            self.inner.create_entry(directory, name, kind)
        }

        fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
            self.inner.rename_entry(path, new_name)
        }

        fn search(
            &self,
            root: &str,
            query: &str,
            filters: &crate::fs::search::SearchFilters,
            is_current: &(dyn Fn() -> bool + Send + Sync),
        ) -> Result<SearchResponse, FileSystemError> {
            self.inner.search(root, query, filters, is_current)
        }

        fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
            self.stats.fetch_add(1, AtomicOrdering::SeqCst);
            self.enter();
            let stat = self.inner.stat(path);
            self.leave();
            stat
        }

        fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
            self.inner.mkdir(path)
        }

        fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
            self.enter();
            let reader = self.inner.open_read(path);
            self.leave();
            reader
        }

        fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
            if self
                .poison
                .as_deref()
                .is_some_and(|poison| path.ends_with(poison))
            {
                return Err(FileSystemError::Io(format!("refusing to write {path}")));
            }

            self.enter();
            let writer = self.inner.open_write(path);
            self.leave();
            writer
        }

        fn open_write_at(
            &self,
            path: &str,
            offset: u64,
        ) -> Result<Box<dyn Write + Send>, FileSystemError> {
            if self.deny_write_at {
                return Err(FileSystemError::Unsupported(format!(
                    "no offset writes: {path}"
                )));
            }
            self.enter();
            let writer = self.inner.open_write_at(path, offset);
            self.leave();
            writer
        }

        fn remove(&self, path: &str) -> Result<(), FileSystemError> {
            self.inner.remove(path)
        }

        fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
            self.inner.rename_to(source, destination)
        }
    }

    /// Walking a tree must not spend a round trip per entry on metadata the
    /// listing already handed over. On a remote backend that lookup was a
    /// second request for something the previous one had answered, which made
    /// a deep tree cost roughly twice what it had to.
    #[test]
    fn walks_a_tree_without_a_round_trip_per_entry() {
        use std::sync::Arc;

        let root =
            std::env::temp_dir().join(format!("dae-no-per-entry-stat-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(source_dir.join("nested/deeper")).expect("create nested source");
        for index in 0..4 {
            fs::write(source_dir.join(format!("file-{index}.txt")), "payload")
                .expect("write source file");
            fs::write(
                source_dir.join(format!("nested/leaf-{index}.txt")),
                "payload",
            )
            .expect("write nested file");
        }
        fs::write(source_dir.join("nested/deeper/deep.txt"), "payload").expect("write deep file");
        fs::create_dir_all(&destination_dir).expect("create destination");

        // Distinct `Arc`s force the streaming engine instead of a fast path.
        let source_probe = Arc::new(ProbeBackend::new(None));
        let source: Arc<dyn FileSystemBackend> = source_probe.clone();
        let destination: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));

        let progress = TestProgress::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.to_string_lossy().into_owned(),
                backend: source,
                on_conflict: ConflictAction::Fail,
            }],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut Vec::new(),
        )
        .expect("copy the tree");

        // Planning stats the selected root once. The three directories and
        // nine files under it all come back sized from the listings that
        // found them, so none of them may cost a lookup.
        assert_eq!(
            source_probe.stat_calls(),
            1,
            "a tree walk should stat only the root it was handed"
        );
        // The source lands inside the destination directory under its own name.
        assert!(
            destination_dir
                .join("source/nested/deeper/deep.txt")
                .is_file()
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    /// Reusing what a listing reported is only sound while that listing
    /// reports what `stat` would. Pin the two sides together against the real
    /// backend, so neither can drift without a test noticing.
    #[test]
    fn listings_report_what_stat_would() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-listing-parity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("folder")).expect("create folder");
        fs::write(root.join("file.txt"), b"payload").expect("write file");
        fs::write(root.join("folder/nested.txt"), b"nested").expect("write nested file");

        // A link is the one kind a listing deliberately leaves unsized, so it
        // is also the one that must still be looked up.
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("file.txt"), root.join("link.txt"))
            .expect("create symlink");
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(root.join("file.txt"), root.join("link.txt"));

        let backend = Arc::new(ProbeBackend::new(None));
        let view = backend
            .read_dir(&root.to_string_lossy())
            .expect("list directory");
        assert!(!view.entries.is_empty(), "the fixture should list entries");
        #[cfg(unix)]
        assert!(
            view.entries
                .iter()
                .any(|entry| entry.kind == EntryKind::Symlink),
            "the fixture should include a link to exercise the unsized branch"
        );

        for entry in &view.entries {
            let before = backend.stat_calls();
            let from_listing = child_stat(backend.as_ref(), entry).expect("child stat");
            let looked_up = backend.stat_calls() > before;
            let from_stat = backend.stat(&entry.path).expect("stat");

            assert_eq!(
                from_listing.kind, from_stat.kind,
                "kind disagrees for {}",
                entry.name
            );

            match entry.kind {
                // The kinds a listing can size must be taken from it, and
                // must agree with the lookup they replace.
                EntryKind::File => {
                    assert!(!looked_up, "{} should not need a lookup", entry.name);
                    assert_eq!(
                        from_listing.size, from_stat.size,
                        "size disagrees for {}",
                        entry.name
                    );
                }
                EntryKind::Directory => {
                    assert!(!looked_up, "{} should not need a lookup", entry.name);
                }
                // Everything else keeps whatever the backend says about it.
                _ => assert!(looked_up, "{} should still be looked up", entry.name),
            }
        }

        // Creating a real link needs a privilege Windows may not grant, so
        // drive the unsized branch from a hand-built entry as well: it must
        // be looked up, and the backend's answer must be the one that wins.
        let unsized_entry = DirectoryEntry {
            name: "link.txt".into(),
            path: root.join("file.txt").to_string_lossy().into_owned(),
            kind: EntryKind::Symlink,
            modified_at: None,
            created_at: None,
            created_fallback: false,
            size: None,
            hidden: false,
            read_only: false,
            broken_link: None,
            attributes: 0,
        };

        let before = backend.stat_calls();
        let resolved = child_stat(backend.as_ref(), &unsized_entry).expect("resolve the entry");
        assert_eq!(
            backend.stat_calls(),
            before + 1,
            "an unsized entry must still be looked up"
        );
        assert_eq!(
            resolved.kind,
            EntryKind::File,
            "the backend decides what an unsized entry is"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn copies_a_directory_tree_with_several_requests_in_flight() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-parallel-tree-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(source_dir.join("nested/deeper")).expect("create nested source");
        for index in 0..8 {
            fs::write(source_dir.join(format!("file-{index}.txt")), "payload")
                .expect("write source file");
            fs::write(
                source_dir.join(format!("nested/deeper/leaf-{index}.txt")),
                "payload",
            )
            .expect("write nested source file");
        }
        fs::create_dir_all(&destination_dir).expect("create destination");

        // Distinct `Arc`s force the streaming engine instead of a fast path.
        let source: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));
        let probe = Arc::new(ProbeBackend::new(None));
        let destination: Arc<dyn FileSystemBackend> = probe.clone();

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.to_string_lossy().into_owned(),
                backend: source,
                on_conflict: ConflictAction::Fail,
            }],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut journal,
        )
        .expect("copy the tree");

        let copied = destination_dir.join("source");
        assert_eq!(
            fs::read_to_string(copied.join("file-7.txt")).expect("read copied file"),
            "payload"
        );
        assert_eq!(
            fs::read_to_string(copied.join("nested/deeper/leaf-3.txt")).expect("read nested copy"),
            "payload"
        );
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed)
        );
        assert_eq!(journal.len(), 1);

        // The pool runs four requests wide; three is enough to prove the engine
        // is not walking siblings one at a time.
        assert!(
            probe.peak() >= 3,
            "expected concurrent requests, saw a peak of {}",
            probe.peak()
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn journals_what_landed_when_a_batch_fails_partway() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-partial-journal-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source directory");
        fs::create_dir_all(&destination_dir).expect("create destination directory");
        for name in ["first.txt", "poison.bin", "last.txt"] {
            fs::write(source_dir.join(name), "payload").expect("write source file");
        }

        let source: Arc<dyn FileSystemBackend> = Arc::new(LocalBackend);
        let destination: Arc<dyn FileSystemBackend> =
            Arc::new(ProbeBackend::new(Some("poison.bin")));

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        let error = copy_entries(
            vec![
                TransferSource {
                    path: source_dir.join("first.txt").to_string_lossy().into_owned(),
                    backend: source.clone(),
                    on_conflict: ConflictAction::Fail,
                },
                TransferSource {
                    path: source_dir.join("poison.bin").to_string_lossy().into_owned(),
                    backend: source.clone(),
                    on_conflict: ConflictAction::Fail,
                },
                TransferSource {
                    path: source_dir.join("last.txt").to_string_lossy().into_owned(),
                    backend: source,
                    on_conflict: ConflictAction::Fail,
                },
            ],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut journal,
        )
        .expect_err("the poisoned destination must fail the batch");
        assert!(matches!(error, FileSystemError::Io(_)), "got {error:?}");

        // The batch stops as soon as one entry fails, so which of the other two
        // made it is up to the scheduler — but whatever is journalled must have
        // actually landed, must not name the failed entry, and must stay in
        // plan order so the partial copy can be undone.
        let landed: Vec<&str> = journal
            .iter()
            .map(|pair| last_segment(&pair.source).unwrap_or_default())
            .collect();
        assert!(
            !landed.is_empty(),
            "entries that landed before the failure must still be journalled"
        );
        for name in &landed {
            assert_ne!(
                *name, "poison.bin",
                "the failed entry must not be journalled"
            );
            assert!(
                destination_dir.join(name).is_file(),
                "{name} was journalled but never landed"
            );
        }

        let mut plan_order = landed.clone();
        plan_order.sort_by_key(|name| usize::from(*name == "last.txt"));
        assert_eq!(landed, plan_order, "the journal must stay in plan order");
        assert!(!destination_dir.join("poison.bin").exists());

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn transfers_trees_between_distinct_backend_instances() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-transfer-test-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(source_dir.join("nested")).expect("create source tree");
        fs::write(source_dir.join("root.txt"), "root content").expect("write root file");
        fs::write(source_dir.join("nested/leaf.bin"), vec![7_u8; 600 * 1024])
            .expect("write multi-chunk file");
        fs::create_dir_all(&destination_dir).expect("create destination");

        // Two distinct Arcs force the streaming path instead of any fast path.
        let source_backend: Arc<dyn FileSystemBackend> = Arc::new(LocalBackend);
        let destination_backend: Arc<dyn FileSystemBackend> = Arc::new(LocalBackend);
        let source_path = source_dir.to_string_lossy().into_owned();
        let destination_path = destination_dir.to_string_lossy().into_owned();

        let copy_progress = TestProgress::new();
        copy_entries(
            vec![TransferSource {
                path: source_path.clone(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::Fail,
            }],
            &destination_path,
            &destination_backend,
            &copy_progress,
            &mut Vec::new(),
        )
        .expect("copy tree across backends");

        let copied_root = destination_dir.join("source");
        assert_eq!(
            fs::read_to_string(copied_root.join("root.txt")).expect("read copied root file"),
            "root content"
        );
        let leaf = fs::read(copied_root.join("nested/leaf.bin")).expect("read copied leaf");
        assert_eq!(leaf.len(), 600 * 1024);
        assert!(leaf.iter().all(|byte| *byte == 7));
        assert_eq!(
            copy_progress.completed.load(AtomicOrdering::Relaxed),
            copy_progress.total.load(AtomicOrdering::Relaxed)
        );

        let duplicate_progress = TestProgress::new();
        let duplicate_error = copy_entries(
            vec![TransferSource {
                path: source_path.clone(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::Fail,
            }],
            &destination_path,
            &destination_backend,
            &duplicate_progress,
            &mut Vec::new(),
        )
        .expect_err("overwriting must be blocked");
        assert!(matches!(duplicate_error, FileSystemError::AlreadyExists(_)));

        let move_destination_dir = root.join("destination-moved");
        fs::create_dir_all(&move_destination_dir).expect("create move destination");
        let move_progress = TestProgress::new();
        move_entries(
            vec![TransferSource {
                path: source_path.clone(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::Fail,
            }],
            &move_destination_dir.to_string_lossy(),
            &destination_backend,
            &move_progress,
            &mut Vec::new(),
        )
        .expect("move tree across backends");
        assert!(!source_dir.exists());
        assert!(
            move_destination_dir
                .join("source/nested/leaf.bin")
                .is_file()
        );
        assert_eq!(
            move_progress.completed.load(AtomicOrdering::Relaxed),
            move_progress.total.load(AtomicOrdering::Relaxed)
        );

        let delete_progress = TestProgress::new();
        delete_entries(
            vec![TransferSource {
                path: move_destination_dir
                    .join("source")
                    .to_string_lossy()
                    .into_owned(),
                backend: destination_backend.clone(),
                on_conflict: ConflictAction::Fail,
            }],
            &delete_progress,
        )
        .expect("delete tree through engine");
        assert!(!move_destination_dir.join("source").exists());

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn reports_conflicts_for_the_dialog_and_skips_self_transfers() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-conflict-report-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source directory");
        fs::create_dir_all(&destination_dir).expect("create destination directory");
        fs::write(source_dir.join("clashing.txt"), "source bytes").expect("write clashing source");
        fs::write(source_dir.join("fresh.txt"), "fresh bytes").expect("write fresh source");
        // A file already sitting in the destination directory: moving the whole
        // batch into its own parent must not report it as a conflict.
        fs::write(destination_dir.join("clashing.txt"), "target bytes")
            .expect("write clashing target");

        let backend: Arc<dyn FileSystemBackend> =
            vfs::resolve(&source_dir.to_string_lossy()).expect("resolve local backend");

        let source = |name: &str| TransferSource {
            path: source_dir.join(name).to_string_lossy().into_owned(),
            backend: backend.clone(),
            on_conflict: ConflictAction::Fail,
        };

        let conflicts = find_conflicts(
            vec![source("clashing.txt"), source("fresh.txt")],
            &destination_dir.to_string_lossy(),
            &backend,
        )
        .expect("find conflicts");

        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].name, "clashing.txt");
        assert_eq!(conflicts[0].source_size, Some("source bytes".len() as u64));
        assert_eq!(conflicts[0].target_size, Some("target bytes".len() as u64));
        assert!(conflicts[0].source_modified_at.is_some());
        assert!(conflicts[0].target_modified_at.is_some());

        // A file moved into its own directory lands on itself: no conflict.
        let self_conflicts = find_conflicts(
            vec![TransferSource {
                path: destination_dir
                    .join("clashing.txt")
                    .to_string_lossy()
                    .into_owned(),
                backend: backend.clone(),
                on_conflict: ConflictAction::Fail,
            }],
            &destination_dir.to_string_lossy(),
            &backend,
        )
        .expect("find self conflicts");
        assert!(self_conflicts.is_empty());

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn resolves_streaming_transfer_conflicts_across_backends() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-conflict-stream-{}", std::process::id()));
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source directory");
        fs::create_dir_all(&destination_dir).expect("create destination directory");
        fs::write(source_dir.join("data.bin"), "streamed").expect("write source file");
        fs::write(destination_dir.join("data.bin"), "existing").expect("write target file");

        // Two distinct Arcs force the streaming engine.
        let source_backend: Arc<dyn FileSystemBackend> = Arc::new(LocalBackend);
        let destination_backend: Arc<dyn FileSystemBackend> = Arc::new(LocalBackend);

        let keep_progress = TestProgress::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("data.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::KeepBoth,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &keep_progress,
            &mut Vec::new(),
        )
        .expect("stream copy keeping both");
        assert_eq!(
            fs::read_to_string(destination_dir.join("data 副本.bin")).expect("kept streamed copy"),
            "streamed"
        );

        let replace_progress = TestProgress::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("data.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::Replace,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &replace_progress,
            &mut Vec::new(),
        )
        .expect("stream copy with replace");
        assert_eq!(
            fs::read_to_string(destination_dir.join("data.bin")).expect("replaced streamed copy"),
            "streamed"
        );
        assert_eq!(
            replace_progress.completed.load(AtomicOrdering::Relaxed),
            replace_progress.total.load(AtomicOrdering::Relaxed)
        );

        // ReplaceIfDifferentSize on the streaming engine.
        fs::write(source_dir.join("s.bin"), "1234").unwrap();
        fs::write(destination_dir.join("s.bin"), "5678").unwrap();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("s.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::ReplaceIfDifferentSize,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("s.bin")).unwrap(), "5678");
        fs::write(source_dir.join("s.bin"), "123456").unwrap();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("s.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::ReplaceIfDifferentSize,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("s.bin")).unwrap(), "123456");

        // ReplaceIfNewer on the streaming engine.
        let set_times = |path: &Path, secs: u64| {
            let ts = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            let times = fs::FileTimes::new().set_accessed(ts).set_modified(ts);
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(times)
                .unwrap();
        };
        fs::write(source_dir.join("t.bin"), "src").unwrap();
        fs::write(destination_dir.join("t.bin"), "dst").unwrap();
        set_times(&source_dir.join("t.bin"), 1_700_000_000);
        set_times(&destination_dir.join("t.bin"), 1_700_000_060);
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("t.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::ReplaceIfNewer,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("t.bin")).unwrap(), "dst");
        set_times(&source_dir.join("t.bin"), 1_700_000_060);
        set_times(&destination_dir.join("t.bin"), 1_700_000_000);
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("t.bin").to_string_lossy().into_owned(),
                backend: source_backend.clone(),
                on_conflict: ConflictAction::ReplaceIfNewer,
            }],
            &destination_dir.to_string_lossy(),
            &destination_backend,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(destination_dir.join("t.bin")).unwrap(), "src");

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn pipelines_a_stream_many_chunks_long() {
        let root =
            std::env::temp_dir().join(format!("dae-stream-pipeline-test-{}", std::process::id()));
        fs::create_dir_all(&root).expect("create test directory");
        let destination = root.join("pipelined.bin");

        // Comfortably more chunks than the pipeline is deep, so buffers are
        // being recycled while the reading side is still reading.
        let payload = (0..STREAM_CHUNK_BYTES * 3 + 4097)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<u8>>();
        let progress = TestProgress::new();
        progress.start(payload.len() as u64);

        let mut reader = std::io::Cursor::new(payload.clone());
        copy_stream(
            &mut reader,
            Box::new(fs::File::create(&destination).expect("create destination file")),
            &destination.to_string_lossy(),
            &progress,
        )
        .expect("stream the payload");

        assert_eq!(fs::read(&destination).expect("read destination"), payload);
        progress.finish();

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn reports_a_destination_failure_instead_of_giving_up_the_thread() {
        /// Accepts nothing, the way a full or read-only destination behaves.
        struct FailingDestination;

        impl Write for FailingDestination {
            fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("destination is full"))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let progress = TestProgress::new();
        let mut reader = std::io::Cursor::new(vec![0_u8; STREAM_CHUNK_BYTES * 4]);
        let error = copy_stream(
            &mut reader,
            Box::new(FailingDestination),
            "src/failing.bin",
            &progress,
        )
        .expect_err("a failing destination must fail the transfer");

        assert!(matches!(error, FileSystemError::Io(_)), "got {error:?}");
    }

    /// Counts what actually reaches the destination, so a pause is observable
    /// as "zero bytes written" rather than inferred from a file's existence.
    struct CountingWriter {
        written: std::sync::Arc<AtomicUsize>,
    }

    impl Write for CountingWriter {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.written.fetch_add(buffer.len(), AtomicOrdering::SeqCst);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A reporter that carries a pause / limit gate, which is the only thing
    /// the engine consults.
    fn gated_progress(
        operation: &str,
        control: &std::sync::Arc<crate::fs::transfer_control::TransferControl>,
        kind: crate::progress::FileOperationKind,
    ) -> crate::fs::progress::FileOperationProgressReporter {
        use crate::host::Host;

        let host: std::sync::Arc<dyn Host> =
            std::sync::Arc::new(crate::host::testing::RecordingHost::default());
        crate::fs::progress::FileOperationProgressReporter::with_control(
            host,
            operation.to_owned(),
            kind,
            std::sync::Arc::clone(control),
        )
    }

    /// The pause has to be visible from *outside* the engine: nothing may reach
    /// the destination while it is held, and the same call must finish once it
    /// is released. Checking the control object alone would prove nothing about
    /// whether the stream loop ever consults it.
    #[test]
    fn a_paused_stream_writes_nothing_until_it_is_resumed() {
        use crate::fs::transfer_control::TransferControl;
        use crate::progress::FileOperationKind;

        let total = STREAM_CHUNK_BYTES * 4;
        let control = std::sync::Arc::new(TransferControl::new(None));
        control.pause();

        let written = std::sync::Arc::new(AtomicUsize::new(0));
        let destination = CountingWriter {
            written: std::sync::Arc::clone(&written),
        };
        let progress = gated_progress("op-pause", &control, FileOperationKind::Copy);

        let mut reader = std::io::Cursor::new(vec![7_u8; total]);
        let handle = std::thread::spawn(move || {
            copy_stream(
                &mut reader,
                Box::new(destination),
                "src/payload.bin",
                &progress,
            )
        });

        // Long enough that an unpaused copy of 1 MiB would be finished.
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!(
            written.load(AtomicOrdering::SeqCst),
            0,
            "a paused stream wrote through the gate"
        );

        control.resume();
        handle.join().expect("stream thread").expect("resumed copy");

        assert_eq!(written.load(AtomicOrdering::SeqCst), total);
    }

    /// The limit has to reach the streaming path — the local bulk path is
    /// covered by `local::operations`, this one is what every network, archive
    /// and cloud copy runs through.
    ///
    /// Runs on the calling thread on purpose: the engine's pool is shared with
    /// the concurrency tests, and a sleeping transfer sitting on it would make
    /// them measure this test instead of themselves.
    #[test]
    fn the_rate_limit_holds_the_streaming_path_to_its_budget() {
        use crate::fs::transfer_control::TransferControl;
        use crate::progress::FileOperationKind;

        // One chunk at 512 KiB/s owes half a second; the bucket starts empty
        // and may hold at most 0.1 s of budget.
        let control = std::sync::Arc::new(TransferControl::new(Some(512 * 1024)));
        let written = std::sync::Arc::new(AtomicUsize::new(0));
        let destination = CountingWriter {
            written: std::sync::Arc::clone(&written),
        };
        let progress = gated_progress("op-rate", &control, FileOperationKind::Copy);

        let mut reader = std::io::Cursor::new(vec![3_u8; STREAM_CHUNK_BYTES]);
        let started = std::time::Instant::now();
        copy_stream(
            &mut reader,
            Box::new(destination),
            "src/limited.bin",
            &progress,
        )
        .expect("limited copy");
        let elapsed = started.elapsed();

        assert!(
            elapsed >= std::time::Duration::from_millis(300),
            "a 256 KiB chunk at 512 KiB/s finished in {elapsed:?}"
        );
        assert_eq!(written.load(AtomicOrdering::SeqCst), STREAM_CHUNK_BYTES);
    }

    /// The byte-level resume through the whole engine: a destination holding
    /// the interrupted run's prefix continues at its own end. The poison on
    /// `open_write` is the proof of which path ran — a full re-copy would
    /// have tripped it.
    #[test]
    fn a_merge_continues_a_partial_file_from_its_own_end() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-resume-partial-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source");
        fs::create_dir_all(&destination_dir).expect("create destination");

        let payload: Vec<u8> = (0..(STREAM_CHUNK_BYTES as u32 * 3))
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(source_dir.join("big.bin"), &payload).expect("write source");

        // The interrupted run's own partial: the first chunk, written after
        // the source so it is also the newer file.
        fs::write(
            destination_dir.join("big.bin"),
            &payload[..STREAM_CHUNK_BYTES],
        )
        .expect("write the partial");

        let source: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));
        // The truncate path refuses this destination; only the offset write
        // can land the file.
        let destination: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(Some("big.bin")));

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("big.bin").to_string_lossy().into_owned(),
                backend: source,
                on_conflict: ConflictAction::Merge,
            }],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut journal,
        )
        .expect("the merge continues the partial");

        assert_eq!(
            fs::read(destination_dir.join("big.bin")).expect("read resumed file"),
            payload,
            "the resumed file is byte for byte the source"
        );
        assert_eq!(
            progress.completed.load(AtomicOrdering::Relaxed),
            progress.total.load(AtomicOrdering::Relaxed),
            "the skipped prefix counts: the bar describes the whole file"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    /// A partial that is larger than the source, or older than it, is not
    /// this run's leftover: both fall back to the ordinary overwrite.
    #[test]
    fn a_merge_rewrites_a_larger_or_stale_partial() {
        use std::sync::Arc;
        use std::time::{Duration, SystemTime};

        let root = std::env::temp_dir().join(format!("dae-resume-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source");
        fs::create_dir_all(&destination_dir).expect("create destination");

        let payload: Vec<u8> = (0..4096u32).map(|index| index as u8).collect();
        fs::write(source_dir.join("big.bin"), &payload).expect("write source");

        // Larger than the source: something else entirely.
        let larger = destination_dir.join("big.bin");
        fs::write(&larger, [&payload[..], &[9u8; 32]].concat()).expect("write the larger partial");

        // Older than the source: the source changed after the interruption.
        let stale = destination_dir.join("stale.bin");
        fs::write(&stale, &payload[..2048]).expect("write the stale partial");
        let hour_ago = SystemTime::now()
            .checked_sub(Duration::from_secs(3600))
            .expect("an hour ago is representable");
        fs::File::options()
            .write(true)
            .open(&stale)
            .and_then(|file| file.set_modified(hour_ago))
            .expect("age the partial");
        fs::write(source_dir.join("stale.bin"), &payload).expect("write the newer source");

        let source: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));
        let destination: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        copy_entries(
            vec![
                TransferSource {
                    path: source_dir.join("big.bin").to_string_lossy().into_owned(),
                    backend: std::sync::Arc::clone(&source),
                    on_conflict: ConflictAction::Merge,
                },
                TransferSource {
                    path: source_dir.join("stale.bin").to_string_lossy().into_owned(),
                    backend: source,
                    on_conflict: ConflictAction::Merge,
                },
            ],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut journal,
        )
        .expect("both files land");

        assert_eq!(
            fs::read(&larger).expect("read the rewritten file"),
            payload,
            "a larger destination is overwritten, not appended"
        );
        assert_eq!(
            fs::read(&stale).expect("read the refreshed file"),
            payload,
            "a source newer than the partial is re-copied from zero"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    /// A destination that cannot position a writer keeps working: the merge
    /// re-copies the whole file through the ordinary truncate path.
    #[test]
    fn a_merge_without_offset_writes_recopies_the_whole_file() {
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!("dae-resume-nooffset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source_dir = root.join("source");
        let destination_dir = root.join("destination");
        fs::create_dir_all(&source_dir).expect("create source");
        fs::create_dir_all(&destination_dir).expect("create destination");

        let payload: Vec<u8> = (0..4096u32).map(|index| (index % 251) as u8).collect();
        fs::write(source_dir.join("big.bin"), &payload).expect("write source");
        fs::write(destination_dir.join("big.bin"), &payload[..1024]).expect("write the partial");

        let source: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::new(None));
        let destination: Arc<dyn FileSystemBackend> = Arc::new(ProbeBackend::no_offset_writes());

        let progress = TestProgress::new();
        let mut journal = Vec::new();
        copy_entries(
            vec![TransferSource {
                path: source_dir.join("big.bin").to_string_lossy().into_owned(),
                backend: source,
                on_conflict: ConflictAction::Merge,
            }],
            &destination_dir.to_string_lossy(),
            &destination,
            &progress,
            &mut journal,
        )
        .expect("the fallback lands the file");

        assert_eq!(
            fs::read(destination_dir.join("big.bin")).expect("read the fallback copy"),
            payload,
            "without offset writes the whole file is re-copied"
        );

        fs::remove_dir_all(root).expect("remove test directory");
    }

    struct CapabilityTestBackend {
        inner: LocalBackend,
        caps: vfs::Capabilities,
        ssc_unsupported: bool,
        ssc_calls: AtomicUsize,
        read_calls: AtomicUsize,
        write_calls: AtomicUsize,
        write_at_calls: AtomicUsize,
    }

    impl CapabilityTestBackend {
        fn new(caps: vfs::Capabilities, ssc_unsupported: bool) -> Self {
            Self {
                inner: LocalBackend,
                caps,
                ssc_unsupported,
                ssc_calls: AtomicUsize::new(0),
                read_calls: AtomicUsize::new(0),
                write_calls: AtomicUsize::new(0),
                write_at_calls: AtomicUsize::new(0),
            }
        }
    }

    impl FileSystemBackend for CapabilityTestBackend {
        fn capabilities(&self) -> vfs::Capabilities {
            self.caps
        }
        fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
            self.inner.read_dir(path)
        }
        fn create_entry(
            &self,
            directory: &str,
            name: &str,
            kind: NewEntryKind,
        ) -> Result<String, FileSystemError> {
            self.inner.create_entry(directory, name, kind)
        }
        fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
            self.inner.rename_entry(path, new_name)
        }
        fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
            self.inner.stat(path)
        }
        fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
            self.inner.mkdir(path)
        }
        fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
            self.read_calls.fetch_add(1, AtomicOrdering::SeqCst);
            self.inner.open_read(path)
        }
        fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
            self.write_calls.fetch_add(1, AtomicOrdering::SeqCst);
            self.inner.open_write(path)
        }
        fn open_write_at(
            &self,
            path: &str,
            offset: u64,
        ) -> Result<Box<dyn Write + Send>, FileSystemError> {
            self.write_at_calls.fetch_add(1, AtomicOrdering::SeqCst);
            self.inner.open_write_at(path, offset)
        }
        fn remove(&self, path: &str) -> Result<(), FileSystemError> {
            self.inner.remove(path)
        }
        fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
            self.inner.rename_to(source, destination)
        }
        fn server_side_copy(
            &self,
            source: &str,
            destination: &str,
            cancel: &vfs::CancellationToken,
        ) -> Result<(), FileSystemError> {
            self.ssc_calls.fetch_add(1, AtomicOrdering::SeqCst);
            cancel.check()?;
            if self.ssc_unsupported {
                return Err(FileSystemError::Unsupported("not implemented".into()));
            }
            fs::copy(source, destination)?;
            Ok(())
        }
    }

    #[test]
    fn same_backend_server_side_copy_bypasses_streams_and_falls_back_on_unsupported() {
        let root = std::env::temp_dir().join(format!("dae-ssc-transfer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src_file = src_dir.join("data.bin");
        fs::write(&src_file, b"server-side-bytes").unwrap();

        let fast = Arc::new(CapabilityTestBackend::new(
            vfs::Capabilities {
                server_side_copy: true,
                ..vfs::Capabilities::remote_default()
            },
            false,
        ));
        let fast_shared: SharedBackend = fast.clone();
        let progress = TestProgress::new();
        copy_entries(
            vec![TransferSource {
                path: src_file.to_string_lossy().into_owned(),
                backend: Arc::clone(&fast_shared),
                on_conflict: ConflictAction::Fail,
            }],
            &dst_dir.to_string_lossy(),
            &fast_shared,
            &progress,
            &mut Vec::new(),
        )
        .expect("server-side copy");
        assert_eq!(fast.ssc_calls.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fast.read_calls.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(fast.write_calls.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(fs::read(dst_dir.join("data.bin")).unwrap(), b"server-side-bytes");

        // Unsupported server_side_copy falls back cleanly to streaming.
        let dst_dir2 = root.join("dst2");
        fs::create_dir_all(&dst_dir2).unwrap();
        let fallback = Arc::new(CapabilityTestBackend::new(
            vfs::Capabilities {
                server_side_copy: true,
                ..vfs::Capabilities::remote_default()
            },
            true,
        ));
        let fallback_shared: SharedBackend = fallback.clone();
        copy_entries(
            vec![TransferSource {
                path: src_file.to_string_lossy().into_owned(),
                backend: Arc::clone(&fallback_shared),
                on_conflict: ConflictAction::Fail,
            }],
            &dst_dir2.to_string_lossy(),
            &fallback_shared,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("fallback streaming copy");
        assert_eq!(fallback.ssc_calls.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fallback.read_calls.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fallback.write_calls.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(
            fs::read(dst_dir2.join("data.bin")).unwrap(),
            b"server-side-bytes"
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn non_resumable_capability_skips_open_write_at() {
        let root = std::env::temp_dir().join(format!("dae-skip-write-at-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let payload = vec![9u8; 2048];
        fs::write(src_dir.join("file.bin"), &payload).unwrap();
        fs::write(dst_dir.join("file.bin"), &payload[..512]).unwrap();

        let src_backend: SharedBackend = Arc::new(ProbeBackend::new(None));
        let dst_mock = Arc::new(CapabilityTestBackend::new(
            vfs::Capabilities {
                resumable_write: false,
                ..vfs::Capabilities::remote_default()
            },
            false,
        ));
        let dst_backend: SharedBackend = dst_mock.clone();

        copy_entries(
            vec![TransferSource {
                path: src_dir.join("file.bin").to_string_lossy().into_owned(),
                backend: src_backend,
                on_conflict: ConflictAction::Merge,
            }],
            &dst_dir.to_string_lossy(),
            &dst_backend,
            &TestProgress::new(),
            &mut Vec::new(),
        )
        .expect("copy without resumable_write");

        assert_eq!(dst_mock.write_at_calls.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(dst_mock.write_calls.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fs::read(dst_dir.join("file.bin")).unwrap(), payload);

        let _ = fs::remove_dir_all(root);
    }
}
