use super::directory_cache;
use super::error::FileSystemError;
use super::listing;
use super::local;
use super::progress::{
    FileOperationKind, FileOperationProgressReporter, FileOperationProgressReporterTrait,
    emit_preparing,
};
use super::transfer::{self, TransferSource};
use super::transfer_control::{self, ControlRegistration};
use super::types::{
    ConflictAction, DirectoryEntry, DirectoryView, FileProperties, NewEntryKind, PropertyChanges,
    RecursivePropertyUpdateOutcome, RenameRequest, TransferConflict, TransferItem, TransferPair,
    path_to_string,
};
use super::undo::{self, Operation, TrashRecord, UndoRedoOutcome};
use super::vfs;
use crate::fs::listing::{BatchTarget, EventsTarget};
use crate::host::Host;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// See `commands::get_home_directory` for the contract; this half is engine-free.
pub fn get_home_directory() -> Result<String, FileSystemError> {
    home_dir().map(|path| path_to_string(&path)).ok_or_else(|| {
        FileSystemError::Internal("the environment carries no home directory".into())
    })
}

/// The OS home directory.
///
/// Windows answers with `USERPROFILE`, falling back to `HOMEDRIVE` + `HOMEPATH`
/// (the pair a domain login sets); everything else uses `HOME`. This is the one
/// environment read the shell used to do through `tauri::Manager::path`, and it
/// is deliberately *not* `xdg::home_dir`: that one defaults to `/` and exists to
/// answer where XDG data lives, not where the user keeps files.
fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                Some(PathBuf::from(drive).join(path))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// See `commands::read_directory` for the contract; this half is engine-free.
pub async fn read_directory(
    path: String,
    stream_id: String,
    watcher_id: Option<String>,
    host: Arc<dyn Host>,
) -> Result<DirectoryView, FileSystemError> {
    read_directory_into(
        path,
        stream_id,
        watcher_id,
        Arc::clone(&host),
        Arc::new(EventsTarget::new(host)),
    )
    .await
}

/// See `commands::read_directory_changes` for the contract; this half is engine-free.
pub async fn read_directory_changes(
    directory: String,
    names: Vec<String>,
) -> Result<Vec<Option<DirectoryEntry>>, FileSystemError> {
    // Remote backends have no cheap per-entry read and their watcher reports
    // "something differs" rather than which, so a patch request for one is a bug
    // rather than a slow path. Re-read is what the caller does with an error.
    if !vfs::is_local_path(&directory) {
        return Err(FileSystemError::Internal(format!(
            "{directory} is not a local directory"
        )));
    }

    let path = PathBuf::from(&directory);
    tokio::task::spawn_blocking(move || local::stat_named_children(&path, names))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// The read both directory commands perform; they differ only in where the
/// streamed batches are delivered.
pub async fn read_directory_into(
    path: String,
    stream_id: String,
    watcher_id: Option<String>,
    host: Arc<dyn Host>,
    target: Arc<dyn BatchTarget>,
) -> Result<DirectoryView, FileSystemError> {
    // 这里原先会消费 `prefetch::warm_startup_data` 预读的目录快照，但那条路径
    // 从来没有生效过：唯一会被预读的是 home 目录，而它只由 `initialize()` 读取，
    // 且带着 watcher（`navigation.ts`）——带 watcher 的读**故意不接受**快照
    // （快照在窗口存在之前就读好了，可能已经陈旧，中间又没有 watcher 兜底）。
    // 于是那次预读只是和真正的首读抢磁盘与分配器，现已删掉（连同这条分支）。
    // 若将来要让首屏用上预热，正确做法是让快照能被接受**并**在它之上挂 watcher。

    // Remote backends enumerate through their own protocol APIs and have no
    // iterator to hand over, so they keep answering in one piece. Their
    // watcher polls, and is armed before the read for the same reason the
    // local one is (see [`listing::open_streamed_listing`]).
    if !vfs::is_local_path(&path) {
        let watch_host = Arc::clone(&host);
        return tokio::task::spawn_blocking(move || {
            let backend = vfs::resolve(&path)?;
            listing::open_backend_streamed_listing(
                watch_host,
                backend,
                path,
                stream_id,
                watcher_id,
                target,
            )
        })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    }

    let listing_host = Arc::clone(&host);
    let listing_path = PathBuf::from(path);
    tokio::task::spawn_blocking(move || {
        listing::open_streamed_listing(listing_host, listing_path, stream_id, watcher_id, target)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::rename_entry` for the contract; this half is engine-free.
pub async fn rename_entry(
    path: String,
    new_name: String,
    host: Arc<dyn Host>,
) -> Result<(), FileSystemError> {
    tokio::task::spawn_blocking(move || {
        vfs::resolve(&path)?
            .rename_entry(&path, &new_name)
            .map_err(|error| {
                super::occupancy::annotate_lock_error(std::slice::from_ref(&path), error)
            })?;
        if !vfs::is_local_path(&path) {
            directory_cache::global().invalidate_parent(&path);
        }
        if let Some(to) = undo::renamed_path(&path, &new_name)
            && to != path
        {
            if !vfs::is_local_path(&to) {
                directory_cache::global().invalidate_parent(&to);
            }
            // Tags live in a path-keyed index; move the entry with the file
            // before recording the undo step, so an index-only tag (a network
            // or exFAT path) is not left behind under the old name.
            super::tags::note_rename(&path, &to);
            undo::state().record(host.as_ref(), Operation::Rename { from: path, to });
        }
        Ok(())
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::rename_entries_batch` for the contract; this half is engine-free.
pub async fn rename_entries_batch(
    requests: Vec<RenameRequest>,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<Vec<String>, FileSystemError> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

    tokio::task::spawn_blocking(move || {
        // Derive full destination paths and drop no-ops before touching disk.
        let mut pairs: Vec<(String, String)> = Vec::with_capacity(requests.len());
        let mut seen_sources = HashSet::new();
        let mut seen_destinations = HashSet::new();
        for request in requests {
            let destination =
                undo::renamed_path(&request.path, &request.new_name).ok_or_else(|| {
                    FileSystemError::InvalidInput("The root of a volume cannot be renamed".into())
                })?;
            if destination == request.path {
                continue;
            }
            if !seen_sources.insert(request.path.clone()) {
                return Err(FileSystemError::InvalidInput(format!(
                    "The same entry was selected more than once: {}",
                    request.path
                )));
            }
            if !seen_destinations.insert(destination.to_ascii_lowercase()) {
                return Err(FileSystemError::AlreadyExists(destination));
            }
            pairs.push((request.path, destination));
        }
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        // Reject real collisions before mutating anything: a destination
        // already claimed by an entry that is not part of the batch.
        for (_, destination) in &pairs {
            if !undo::entry_exists(destination)? {
                continue;
            }
            let claimed_externally = pairs
                .iter()
                .all(|(source, _)| !source.eq_ignore_ascii_case(destination));
            if claimed_externally {
                return Err(FileSystemError::AlreadyExists(destination.clone()));
            }
        }

        let progress = FileOperationProgressReporter::new(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Move,
        );
        let probe: Vec<String> = pairs.iter().map(|(source, _)| source.clone()).collect();
        let applied = undo::apply_rename_pairs(&pairs, &progress)
            .map_err(|error| super::occupancy::annotate_lock_error(&probe, error))?;

        // Report destinations in request order so the UI can reselect them;
        // entries that failed before applying keep their old selection.
        let applied_lookup: std::collections::HashMap<&str, &str> = applied
            .iter()
            .map(|pair| (pair.source.as_str(), pair.destination.as_str()))
            .collect();
        let results: Vec<String> = pairs
            .iter()
            .map(|(source, destination)| {
                applied_lookup
                    .get(source.as_str())
                    .map(|applied| (*applied).to_owned())
                    .unwrap_or_else(|| destination.clone())
            })
            .collect();

        if !applied.is_empty() {
            for pair in &applied {
                if !vfs::is_local_path(&pair.source) {
                    directory_cache::global().invalidate_parent(&pair.source);
                }
                if !vfs::is_local_path(&pair.destination) {
                    directory_cache::global().invalidate_parent(&pair.destination);
                }
            }
            undo::state().record(host.as_ref(), Operation::RenameBatch { pairs: applied });
        }
        progress.finish();

        Ok(results)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::create_entry` for the contract; this half is engine-free.
pub async fn create_entry(
    directory: String,
    name: String,
    kind: NewEntryKind,
    host: Arc<dyn Host>,
) -> Result<String, FileSystemError> {
    tokio::task::spawn_blocking(move || {
        let created = vfs::resolve(&directory)?.create_entry(&directory, &name, kind)?;
        if !vfs::is_local_path(&directory) {
            directory_cache::global().invalidate(&directory);
        }
        undo::state().record(
            host.as_ref(),
            Operation::Create {
                path: created.clone(),
                kind,
            },
        );
        Ok(created)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Instantiates a template into `directory` under `name`.
///
/// The template's own kind decides the undo record, and the template path is
/// kept so redo can copy the contents again rather than create an empty shell.
pub async fn create_from_template(
    directory: String,
    template: String,
    name: String,
    host: Arc<dyn Host>,
) -> Result<String, FileSystemError> {
    tokio::task::spawn_blocking(move || {
        let kind = super::templates::template_kind(&template)?;
        let created = super::templates::create_from_template(&directory, &template, &name)?;
        undo::state().record(
            host.as_ref(),
            Operation::CreateFromTemplate {
                path: created.clone(),
                template,
                kind,
            },
        );
        Ok(created)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Instantiates a built-in starter template into `directory` under `name`.
pub async fn create_from_builtin_template(
    directory: String,
    builtin_id: String,
    name: String,
    host: Arc<dyn Host>,
) -> Result<String, FileSystemError> {
    tokio::task::spawn_blocking(move || {
        let created = super::templates::create_from_builtin(&directory, &builtin_id, &name)?;
        undo::state().record(
            host.as_ref(),
            Operation::Create {
                path: created.clone(),
                kind: NewEntryKind::File,
            },
        );
        Ok(created)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::copy_entries` for the contract; this half is engine-free.
pub async fn copy_entries(
    items: Vec<TransferItem>,
    destination: String,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<(), FileSystemError> {
    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Copy);
    let (preserve_metadata, verify_after_copy) = crate::settings::load_settings()
        .map(|settings| {
            (
                settings.transfer.preserve_metadata,
                settings.transfer.verify_after_copy,
            )
        })
        .unwrap_or((true, false));

    tokio::task::spawn_blocking(move || {
        // Registered before any byte moves: the shell's pause button can only
        // find a control that already exists, and a transfer that started
        // without one would ignore the first click.
        let (_registration, control) = ControlRegistration::new(&operation_id);
        let progress = FileOperationProgressReporter::with_control(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Copy,
            control,
        );

        let probe: Vec<String> = items
            .iter()
            .map(|item| item.path.clone())
            .chain(std::iter::once(destination.clone()))
            .collect();
        let (mut result, journal) =
            execute_copy_with_metadata(items, &destination, &progress, preserve_metadata);

        if result.is_ok() && verify_after_copy && !journal.is_empty() {
            result = verify_copied_pairs(&journal, &progress);
        }

        // The journal records every entry that actually landed on disk, so a
        // partially failed copy still gets an undo record for its successes.
        let (recorded_sources, created): (Vec<String>, Vec<String>) = journal
            .into_iter()
            .map(|pair| (pair.source, pair.destination))
            .unzip();
        if !vfs::is_local_path(&destination) && !created.is_empty() {
            directory_cache::global().invalidate(&destination);
        }
        undo::state().record(
            host.as_ref(),
            Operation::Copy {
                sources: recorded_sources,
                destination,
                created,
                preserve_metadata,
            },
        );

        result.map_err(|error| super::occupancy::annotate_lock_error(&probe, error))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Verifies every copied file pair by comparing SHA-256 digests of source and
/// destination. Supports local and VFS-backed files and honors pause/cancel.
pub(crate) fn verify_copied_pairs(
    pairs: &[TransferPair],
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    fn hash_path(
        path: &str,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<String, FileSystemError> {
        if let Some(ctrl) = progress.control() {
            ctrl.gate()?;
        }
        if vfs::is_local_path(path) {
            return super::hashing::digests(Path::new(path)).map(|d| d.sha256);
        }
        let backend = vfs::resolve(path)?;
        let mut reader = backend.open_read(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if let Some(ctrl) = progress.control() {
                ctrl.gate()?;
            }
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    fn verify_pair(
        src: &str,
        dst: &str,
        progress: &dyn FileOperationProgressReporterTrait,
    ) -> Result<(), FileSystemError> {
        if let Some(ctrl) = progress.control() {
            ctrl.gate()?;
        }
        let src_backend = vfs::resolve(src)?;
        let src_stat = src_backend.stat(src)?;
        match src_stat.kind {
            super::types::EntryKind::Directory => {
                let listing = src_backend.read_dir(src)?;
                let dst_sep = if dst.contains('\\') && !dst.contains('/') {
                    '\\'
                } else {
                    '/'
                };
                let dst_base = dst.trim_end_matches(['/', '\\']);
                for entry in listing.entries {
                    let child_dst = format!("{dst_base}{dst_sep}{}", entry.name);
                    verify_pair(&entry.path, &child_dst, progress)?;
                }
                Ok(())
            }
            super::types::EntryKind::File => {
                let src_hash = hash_path(src, progress)?;
                let dst_hash = hash_path(dst, progress)?;
                if src_hash != dst_hash {
                    return Err(FileSystemError::Io(format!(
                        "fs.verify_checksum_mismatch:{}",
                        super::types::display_name_from_path(dst)
                    )));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    for pair in pairs {
        verify_pair(&pair.source, &pair.destination, progress)?;
    }
    Ok(())
}

/// The copy itself: backends resolved, local fast path or the generic engine,
/// and the journal of what landed — kept even when the batch fails partway.
///
/// No control registration and no undo record: the caller owns those. That is
/// what lets an elevated child run this exact function with a silent reporter
/// and hand its journal back to the parent, whose undo stack the child cannot
/// reach.
pub fn execute_copy(
    items: Vec<TransferItem>,
    destination: &str,
    progress: &dyn FileOperationProgressReporterTrait,
) -> (Result<(), FileSystemError>, Vec<TransferPair>) {
    let preserve_metadata = crate::settings::load_settings()
        .map(|settings| settings.transfer.preserve_metadata)
        .unwrap_or(true);
    execute_copy_with_metadata(items, destination, progress, preserve_metadata)
}

pub fn execute_copy_with_metadata(
    items: Vec<TransferItem>,
    destination: &str,
    progress: &dyn FileOperationProgressReporterTrait,
    preserve_metadata: bool,
) -> (Result<(), FileSystemError>, Vec<TransferPair>) {
    let mut journal: Vec<TransferPair> = Vec::new();
    let result = resolve_transfer_items(items).and_then(|sources| {
        let destination_backend = vfs::resolve(destination)?;
        if is_pure_local(&sources, &destination_backend) {
            let paths = sources
                .iter()
                .map(|source| (PathBuf::from(&source.path), source.on_conflict))
                .collect::<Vec<_>>();
            local::copy_entries_with_metadata(
                paths,
                PathBuf::from(destination),
                progress,
                &mut journal,
                preserve_metadata,
            )
        } else {
            transfer::copy_entries(
                sources,
                destination,
                &destination_backend,
                progress,
                &mut journal,
            )
        }
    });
    (result, journal)
}

/// See `commands::move_entries` for the contract; this half is engine-free.
pub async fn move_entries(
    items: Vec<TransferItem>,
    destination: String,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<(), FileSystemError> {
    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Move);

    tokio::task::spawn_blocking(move || {
        let (_registration, control) = ControlRegistration::new(&operation_id);
        let progress = FileOperationProgressReporter::with_control(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Move,
            control,
        );

        let probe: Vec<String> = items
            .iter()
            .map(|item| item.path.clone())
            .chain(std::iter::once(destination.clone()))
            .collect();
        let (result, journal) = execute_move(items, &destination, &progress);

        for pair in &journal {
            if !vfs::is_local_path(&pair.source) {
                directory_cache::global().invalidate_parent(&pair.source);
            }
            if !vfs::is_local_path(&pair.destination) {
                directory_cache::global().invalidate_parent(&pair.destination);
            }
        }
        if !vfs::is_local_path(&destination) && !journal.is_empty() {
            directory_cache::global().invalidate(&destination);
        }

        // The journal records every entry that actually moved, so a partially
        // failed move still gets an undo record for its successes.
        undo::state().record(host.as_ref(), Operation::Move { transfers: journal });

        result.map_err(|error| super::occupancy::annotate_lock_error(&probe, error))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// The move itself; the shared seam [`execute_copy`] documents.
pub fn execute_move(
    items: Vec<TransferItem>,
    destination: &str,
    progress: &dyn FileOperationProgressReporterTrait,
) -> (Result<(), FileSystemError>, Vec<TransferPair>) {
    let preserve_metadata = crate::settings::load_settings()
        .map(|settings| settings.transfer.preserve_metadata)
        .unwrap_or(true);
    execute_move_with_metadata(items, destination, progress, preserve_metadata)
}

pub fn execute_move_with_metadata(
    items: Vec<TransferItem>,
    destination: &str,
    progress: &dyn FileOperationProgressReporterTrait,
    preserve_metadata: bool,
) -> (Result<(), FileSystemError>, Vec<TransferPair>) {
    let mut journal: Vec<TransferPair> = Vec::new();
    let result = resolve_transfer_items(items).and_then(|sources| {
        let destination_backend = vfs::resolve(destination)?;
        if is_pure_local(&sources, &destination_backend) {
            let paths = sources
                .iter()
                .map(|source| (PathBuf::from(&source.path), source.on_conflict))
                .collect::<Vec<_>>();
            local::move_entries_with_metadata(
                paths,
                PathBuf::from(destination),
                progress,
                &mut journal,
                preserve_metadata,
            )
        } else {
            transfer::move_entries(
                sources,
                destination,
                &destination_backend,
                progress,
                &mut journal,
            )
        }
    });
    (result, journal)
}

/// See `commands::check_transfer_conflicts` for the contract; this half is engine-free.
pub async fn check_transfer_conflicts(
    sources: Vec<String>,
    destination: String,
) -> Result<Vec<TransferConflict>, FileSystemError> {
    tokio::task::spawn_blocking(move || {
        let sources = resolve_sources(sources)?;
        let destination_backend = vfs::resolve(&destination)?;
        transfer::find_conflicts(sources, &destination, &destination_backend)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::delete_entries` for the contract; this half is engine-free.
pub async fn delete_entries(
    paths: Vec<String>,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<(), FileSystemError> {
    if paths.is_empty() {
        return Ok(());
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

    tokio::task::spawn_blocking(move || {
        let (_registration, control) = ControlRegistration::new(&operation_id);

        let targets = resolve_sources(paths)?;
        let probe: Vec<String> = targets.iter().map(|target| target.path.clone()).collect();
        let progress = FileOperationProgressReporter::with_control(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Delete,
            control,
        );

        let single_writable_zip = targets.first().and_then(|first| {
            if !super::archive_view::is_writable_archive_path(&first.path) {
                return None;
            }
            let target_zip = super::archive_view::archive_target_from_url(&first.path)?;
            let all_same = targets.iter().all(|item| {
                super::archive_view::archive_target_from_url(&item.path).as_deref()
                    == Some(target_zip.as_str())
            });
            all_same.then_some(target_zip)
        });

        let result = if let Some(zip_path) = single_writable_zip {
            let res = super::archive_view::zip_remove_entries(Path::new(&zip_path), &probe);
            if res.is_ok() {
                for p in &probe {
                    progress.advance(Path::new(p));
                }
                progress.finish();
            }
            res
        } else if targets
            .iter()
            .all(|target| target.backend.capabilities().is_local)
        {
            let paths = targets
                .iter()
                .map(|target| PathBuf::from(&target.path))
                .collect::<Vec<_>>();
            local::delete_entries_with_progress(paths, &progress)
        } else {
            let outcome = transfer::delete_entries(targets, &progress);
            for path in &probe {
                if !vfs::is_local_path(path) {
                    directory_cache::global().invalidate_parent(path);
                }
            }
            outcome
        };

        // A permanent delete fails for the same reason a move to the trash
        // does — someone has the file open — so it gets the same annotation.
        result.map_err(|error| super::occupancy::annotate_lock_error(&probe, error))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Pauses the transfer registered as `operation_id`.
///
/// False means "there is nothing to pause" — the id never ran, or the transfer
/// already returned — which is the answer a button that was clicked one frame
/// too late needs, rather than a silent no-op that leaves it stuck on "Pause".
pub fn pause_transfer(operation_id: &str) -> bool {
    match transfer_control::control_for(operation_id) {
        Some(control) => {
            control.pause();
            true
        }
        None => false,
    }
}

pub fn resume_transfer(operation_id: &str) -> bool {
    match transfer_control::control_for(operation_id) {
        Some(control) => {
            control.resume();
            true
        }
        None => false,
    }
}

/// Stops the transfer at its next checkpoint. The partial file it was writing
/// is removed by the engine, and the entries that already landed are reported
/// back in the journal, which is what makes "continue" able to skip them.
pub fn cancel_transfer(operation_id: &str) -> bool {
    match transfer_control::control_for(operation_id) {
        Some(control) => {
            control.cancel();
            true
        }
        None => false,
    }
}

/// Whether the transfer is paused, `None` when it is not running.
pub fn transfer_is_paused(operation_id: &str) -> Option<bool> {
    transfer_control::control_for(operation_id).map(|control| control.is_paused())
}

/// Sets the process-wide transfer limit in bytes per second; `None` clears it.
/// Running transfers adopt it on their next chunk.
pub fn set_transfer_speed_limit(bytes_per_second: Option<u64>) {
    transfer_control::set_global_rate_limit(bytes_per_second);
}

pub fn transfer_speed_limit() -> Option<u64> {
    transfer_control::global_rate_limit()
}

/// Runs one file operation with administrator rights in a separate process.
///
/// See [`super::elevated`] for why the operation and not the app is elevated.
/// Progress and pause/cancel cross the process boundary as files, addressed
/// by the same `operation_id` the shell's transfer row already uses.
pub async fn run_elevated(
    job: super::elevated::ElevatedJob,
    host: Arc<dyn Host>,
    operation_id: String,
) -> Result<(), FileSystemError> {
    let kind = job.kind.clone();
    let destination = job.destination.clone();
    let probe: Vec<String> = job
        .sources
        .iter()
        .map(|item| item.path.clone())
        .chain(destination.clone())
        .collect();
    tokio::task::spawn_blocking(move || {
        let report = super::elevated::run(job, host.as_ref(), &operation_id)?;

        // The child ran the same engine but cannot reach this process's undo
        // stack; its journal is the record. Kept even on partial failure, so
        // the entries that did land stay undoable — exactly what an ordinary
        // transfer's journal does.
        let operation = match kind.as_str() {
            "move" => Operation::Move {
                transfers: report.journal,
            },
            "copy" => {
                let (sources, created): (Vec<String>, Vec<String>) = report
                    .journal
                    .into_iter()
                    .map(|pair| (pair.source, pair.destination))
                    .unzip();
                Operation::Copy {
                    sources,
                    destination: destination.unwrap_or_default(),
                    created,
                    preserve_metadata: report.preserve_metadata,
                }
            }
            _ => {
                return report
                    .outcome
                    .map_err(|error| super::occupancy::annotate_lock_error(&probe, error));
            }
        };
        undo::state().record(host.as_ref(), operation);

        report
            .outcome
            .map_err(|error| super::occupancy::annotate_lock_error(&probe, error))
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

fn resolve_sources(paths: Vec<String>) -> Result<Vec<TransferSource>, FileSystemError> {
    paths
        .into_iter()
        .map(|path| {
            let backend = vfs::resolve(&path)?;
            Ok(TransferSource {
                path,
                backend,
                on_conflict: ConflictAction::Fail,
            })
        })
        .collect()
}

fn resolve_transfer_items(
    items: Vec<TransferItem>,
) -> Result<Vec<TransferSource>, FileSystemError> {
    items
        .into_iter()
        .map(|item| {
            let backend = vfs::resolve(&item.path)?;
            Ok(TransferSource {
                path: item.path,
                backend,
                on_conflict: item.on_conflict,
            })
        })
        .collect()
}

/// See `commands::trash_entries` for the contract; this half is engine-free.
pub async fn trash_entries(
    paths: Vec<String>,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<(), FileSystemError> {
    if paths.is_empty() {
        return Ok(());
    }
    if paths
        .iter()
        .any(|path| !vfs::capabilities_for_path(path).is_ok_and(|c| c.trash))
    {
        return Err(FileSystemError::InvalidInput("fs.trash_local_only".into()));
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Delete);

    tokio::task::spawn_blocking(move || {
        let progress = FileOperationProgressReporter::new(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Delete,
        );

        // Windows recycles the whole batch as one silent shell transaction with
        // no per-item callback, so stay indeterminate (`total == 0`) while the
        // shell runs instead of holding a frozen `0 / N` bar. The undo record is
        // written only for a batch that reached the bin.
        #[cfg(target_os = "windows")]
        {
            let started = std::time::SystemTime::now();
            if let Err(error) = super::trash_view::recycle_bin::move_to_trash(&paths) {
                // Any path can be the one a program is holding; inspect the
                // whole batch rather than guessing which item failed.
                return Err(super::occupancy::annotate_lock_error(&paths, error));
            }
            // Naming the payloads here is what makes a Ctrl+Z later a direct
            // restore instead of a walk over every `$I` file in the bin.
            let ids = super::trash_view::recycle_bin::ids_since(started);

            progress.start(paths.len() as u64);
            let mut records = Vec::with_capacity(paths.len());
            for path in &paths {
                let entry_path = Path::new(path);
                if let (Some(parent), Some(name)) = (entry_path.parent(), entry_path.file_name()) {
                    records.push(TrashRecord {
                        trash_id: ids
                            .get(&super::trash_view::recycle_bin::normalized_location(path))
                            .cloned(),
                        parent: path_to_string(parent),
                        name: name.to_string_lossy().into_owned(),
                    });
                }
                progress.advance(entry_path);
            }
            undo::state().record(host.as_ref(), Operation::Trash { records });
            progress.finish();
            Ok(())
        }

        #[cfg(not(target_os = "windows"))]
        {
            progress.start(paths.len() as u64);
            let mut records = Vec::with_capacity(paths.len());
            let mut first_error: Option<FileSystemError> = None;
            for path in &paths {
                match trash::delete(path) {
                    Ok(()) => {
                        let entry_path = Path::new(path);
                        if let (Some(parent), Some(name)) =
                            (entry_path.parent(), entry_path.file_name())
                        {
                            records.push(TrashRecord {
                                parent: path_to_string(parent),
                                name: name.to_string_lossy().into_owned(),
                                trash_id: None,
                            });
                        }
                        progress.advance(entry_path);
                    }
                    Err(error) => {
                        // The usual reason a move to the trash fails is a program
                        // holding the file or folder; inspect only the failing entry
                        // so unrelated items in a batch aren't blamed.
                        first_error = Some(super::occupancy::annotate_lock_error(
                            std::slice::from_ref(path),
                            FileSystemError::Internal(error.to_string()),
                        ));
                        break;
                    }
                }
            }

            // Even when a later entry fails, the ones that did reach the trash
            // stay undoable.
            undo::state().record(host.as_ref(), Operation::Trash { records });
            progress.finish();

            if let Some(error) = first_error {
                return Err(error);
            }
            Ok(())
        }
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::undo_operation` for the contract; this half is engine-free.
pub async fn undo_operation(
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<UndoRedoOutcome, FileSystemError> {
    let kind = undo::state()
        .peek_undo()
        .map(|operation| operation.undo_kind())
        .unwrap_or(FileOperationKind::Move);
    emit_preparing(host.as_ref(), &operation_id, kind);

    tokio::task::spawn_blocking(move || {
        let state = undo::state();
        let Some(operation) = state.pop_undo() else {
            return Err(FileSystemError::InvalidInput("fs.undo_empty".into()));
        };

        let op = operation.op_code();
        let progress = FileOperationProgressReporter::new(Arc::clone(&host), operation_id, kind);
        let result = undo::execute_undo(operation, &progress);

        match result {
            Ok((count, redo_operation)) => {
                if let Some(redo_operation) = redo_operation {
                    state.push_redo(redo_operation);
                }
                undo::emit_changed(host.as_ref(), state);
                progress.finish();
                Ok(UndoRedoOutcome {
                    action: "undo",
                    op,
                    count,
                })
            }
            Err(error) => {
                // The entry stays consumed; report what blocked the undo.
                undo::emit_changed(host.as_ref(), state);
                Err(error)
            }
        }
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::redo_operation` for the contract; this half is engine-free.
pub async fn redo_operation(
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<UndoRedoOutcome, FileSystemError> {
    let kind = undo::state()
        .peek_redo()
        .map(|operation| operation.redo_kind())
        .unwrap_or(FileOperationKind::Move);
    emit_preparing(host.as_ref(), &operation_id, kind);

    tokio::task::spawn_blocking(move || {
        let state = undo::state();
        let Some(operation) = state.pop_redo() else {
            return Err(FileSystemError::InvalidInput("fs.redo_empty".into()));
        };

        let op = operation.op_code();
        let progress = FileOperationProgressReporter::new(Arc::clone(&host), operation_id, kind);
        let result = undo::execute_redo(operation, &progress);

        match result {
            Ok((count, undo_operation)) => {
                if let Some(undo_operation) = undo_operation {
                    state.push_undo(undo_operation);
                }
                undo::emit_changed(host.as_ref(), state);
                progress.finish();
                Ok(UndoRedoOutcome {
                    action: "redo",
                    op,
                    count,
                })
            }
            Err(error) => {
                undo::emit_changed(host.as_ref(), state);
                Err(error)
            }
        }
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::duplicate_entries` for the contract; this half is engine-free.
pub async fn duplicate_entries(
    paths: Vec<String>,
    operation_id: String,
    host: Arc<dyn Host>,
) -> Result<Vec<String>, FileSystemError> {
    if paths.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before duplicating".into(),
        ));
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Copy);

    tokio::task::spawn_blocking(move || {
        let probe = paths.clone();
        let sources = resolve_sources(paths.clone())?;
        let progress = FileOperationProgressReporter::new(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Copy,
        );
        let created = transfer::duplicate_sources(sources, &progress)
            .map_err(|error| super::occupancy::annotate_lock_error(&probe, error))?;

        for path in &created {
            if !vfs::is_local_path(path) {
                directory_cache::global().invalidate_parent(path);
            }
        }
        undo::state().record(
            host.as_ref(),
            Operation::Duplicate {
                sources: paths,
                created: created.clone(),
            },
        );
        Ok(created)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::set_duplicate_suffix` for the contract; this half is engine-free.
pub fn set_duplicate_suffix(suffix: String) {
    super::transfer::set_duplicate_suffix(&suffix);
}

/// Creates a shortcut in `destination` for every path in `sources`.
pub async fn create_shortcuts(
    sources: Vec<String>,
    destination: String,
) -> Result<Vec<String>, FileSystemError> {
    tokio::task::spawn_blocking(move || super::shortcuts::create_shortcuts(&sources, &destination))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Explicitly creates a symbolic link, hard link, or Windows directory junction.
pub async fn create_link(
    target: String,
    link_path: String,
    kind: super::shortcuts::LinkKind,
) -> Result<String, FileSystemError> {
    tokio::task::spawn_blocking(move || super::shortcuts::create_link(&target, &link_path, kind))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Retargets an existing symbolic link.
pub async fn retarget_symlink(
    link_path: String,
    new_target: String,
) -> Result<(), FileSystemError> {
    tokio::task::spawn_blocking(move || super::shortcuts::retarget_symlink(&link_path, &new_target))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Batch-updates timestamps (creation/modification/access) across one or more local paths.
pub async fn update_timestamps_batch(
    operation_id: String,
    paths: Vec<String>,
    created_at: Option<u64>,
    modified_at: Option<u64>,
    accessed_at: Option<u64>,
    recursive: bool,
    host: Arc<dyn Host>,
) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
    tokio::task::spawn_blocking(move || {
        let progress = FileOperationProgressReporter::new(
            host,
            operation_id,
            FileOperationKind::Properties,
        );
        let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        local::update_timestamps_batch(
            &path_bufs,
            created_at,
            modified_at,
            accessed_at,
            recursive,
            &progress,
        )
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Places `paths` on the system clipboard as a file list carrying `effect`.
pub async fn write_files_to_clipboard(
    paths: Vec<String>,
    effect: super::clipboard::ClipboardEffect,
) -> Result<(), FileSystemError> {
    tokio::task::spawn_blocking(move || super::clipboard::write_files_to_clipboard(&paths, effect))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Reads the file list the system clipboard holds, if it holds one.
pub async fn read_files_from_clipboard()
-> Result<Option<super::clipboard::SystemClipboardFiles>, FileSystemError> {
    tokio::task::spawn_blocking(super::clipboard::read_files_from_clipboard)
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// Drains the clipboard's virtual files (`FileGroupDescriptorW` +
/// `FileContents`) into a private temp directory and answers with those paths.
/// Only a paste calls this: materializing on focus would download attachments
/// the user never asked for.
pub async fn read_virtual_files_from_clipboard()
-> Result<Option<super::clipboard::SystemClipboardFiles>, FileSystemError> {
    tokio::task::spawn_blocking(super::clipboard::read_virtual_files_from_clipboard)
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::get_file_properties` for the contract; this half is engine-free.
pub async fn get_file_properties(path: String) -> Result<FileProperties, FileSystemError> {
    tokio::task::spawn_blocking(move || vfs::resolve(&path)?.properties(&path))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::update_file_properties` for the contract; this half is engine-free.
pub async fn update_file_properties(
    path: String,
    changes: PropertyChanges,
) -> Result<(), FileSystemError> {
    tokio::task::spawn_blocking(move || {
        vfs::resolve(&path)?.update_properties(&path, &changes)?;
        if !vfs::is_local_path(&path) {
            directory_cache::global().invalidate_parent(&path);
        }
        Ok(())
    })
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::update_file_properties_recursive` for the contract; this half is engine-free.
pub async fn update_file_properties_recursive(
    operation_id: String,
    path: String,
    changes: PropertyChanges,
    host: Arc<dyn Host>,
) -> Result<RecursivePropertyUpdateOutcome, FileSystemError> {
    if !vfs::capabilities_for_path(&path).is_ok_and(|c| c.edit_properties_recursive) {
        return Err(FileSystemError::InvalidInput(
            "fs.properties_local_only".into(),
        ));
    }

    if !Path::new(&path).is_dir() {
        return Err(FileSystemError::NotDirectory(path));
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Properties);

    tokio::task::spawn_blocking(move || {
        let progress = FileOperationProgressReporter::new(
            Arc::clone(&host),
            operation_id,
            FileOperationKind::Properties,
        );
        let outcome =
            vfs::resolve(&path)?.update_properties_recursive(&path, &changes, &progress)?;
        progress.finish();
        Ok(outcome)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::open_terminal` for the contract; this half is engine-free.
pub fn open_terminal(path: String) -> Result<(), FileSystemError> {
    if !vfs::is_local_path(&path) {
        return Err(FileSystemError::InvalidInput(
            "fs.terminal_local_dir_only".into(),
        ));
    }

    let directory = PathBuf::from(&path);
    if !directory.is_dir() {
        return Err(FileSystemError::NotDirectory(path));
    }

    open_system_terminal(&directory)
}

/// See `commands::open_with` for the contract; this half is engine-free.
pub async fn open_with(path: String) -> Result<(), FileSystemError> {
    if !vfs::is_local_path(&path) {
        return Err(FileSystemError::InvalidInput(
            "fs.open_with_local_only".into(),
        ));
    }

    let target = PathBuf::from(&path);
    if !target.is_file() && !target.is_dir() {
        return Err(FileSystemError::InvalidInput(
            "fs.open_with_not_found".into(),
        ));
    }

    // SHOpenWithDialog 以模态方式运行到用户关闭为止，放到阻塞线程池执行。
    tokio::task::spawn_blocking(move || open_system_with_dialog(&target))
        .await
        .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

#[cfg(target_os = "windows")]
fn open_system_terminal(directory: &Path) -> Result<(), FileSystemError> {
    use std::os::windows::process::CommandExt;

    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

    // Prefer Windows Terminal: `wt -d` opens the user's configured default
    // profile (their chosen shell) at the directory.
    if std::process::Command::new("wt.exe")
        .arg("-d")
        .arg(directory)
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // Fallback for systems without Windows Terminal: launch PowerShell in a
    // new console, which Windows routes to the configured default terminal
    // host (e.g. Windows Terminal or conhost).
    std::process::Command::new("powershell.exe")
        .current_dir(directory)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|error| FileSystemError::Internal(format!("fs.terminal_launch_failed: {error}")))
}

#[cfg(target_os = "macos")]
fn open_system_terminal(directory: &std::path::Path) -> Result<(), FileSystemError> {
    std::process::Command::new("open")
        .arg("-a")
        .arg("Terminal")
        .arg(directory)
        .spawn()
        .map(|_| ())
        .map_err(|error| FileSystemError::Internal(format!("fs.terminal_launch_failed: {error}")))
}

#[cfg(target_os = "linux")]
fn open_system_terminal(directory: &std::path::Path) -> Result<(), FileSystemError> {
    use std::process::{Command, Stdio};

    fn spawn(program: &str, extra_args: &[String], directory: &Path) -> Result<(), std::io::Error> {
        let mut command = Command::new(program);
        let mut child = command
            .args(extra_args)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        // Reap on a detached thread so closing the terminal does not leave a
        // zombie process behind while dae keeps running.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    /// Tries one configured terminal command.
    ///
    /// `tried` dedupes by program, so a terminal named by both `$TERMINAL` and
    /// the fixed list is spawned (and fails) once. The spawn is the probe: a
    /// command that is not installed returns `ENOENT` here, which is exactly
    /// the case the desktop settings are read for.
    fn attempt(
        entry: &str,
        directory: &Path,
        directory_text: &str,
        tried: &mut Vec<String>,
    ) -> bool {
        let Some((program, mut args)) = split_terminal_command(entry) else {
            return false;
        };
        if tried.iter().any(|known| known == &program) {
            return false;
        }
        args.extend(terminal_args(&program, directory_text));
        let spawned = spawn(&program, &args, directory).is_ok();
        tried.push(program);
        spawned
    }

    let dir = directory.to_string_lossy().into_owned();
    let mut tried: Vec<String> = Vec::new();

    // An explicit override wins over every desktop setting, and when it works
    // nothing else is probed: the GNOME setting below is read by a `gsettings`
    // process, and KDE's by a file, but neither belongs in front of a spawn
    // that already succeeded.
    if let Ok(terminal) = std::env::var("TERMINAL")
        && attempt(&terminal, directory, &dir, &mut tried)
    {
        return Ok(());
    }
    // The cross-desktop default-terminal spec; when installed it already knows
    // the user's choice and the desktop-specific storage, so it is the last
    // chance to answer without reading any desktop configuration.
    if attempt("xdg-terminal-exec", directory, &dir, &mut tried) {
        return Ok(());
    }
    // GNOME and most GTK desktops keep the terminal here. The key is old but
    // still present on current GNOME, and niri users commonly set it too.
    if let Some(terminal) = gnome_default_terminal()
        && attempt(&terminal, directory, &dir, &mut tried)
    {
        return Ok(());
    }
    // Plasma keeps its own setting in kdeglobals, read as a file rather than
    // through the kreadconfig6/kreadconfig5 tools.
    if let Some(terminal) = kde_default_terminal()
        && attempt(&terminal, directory, &dir, &mut tried)
    {
        return Ok(());
    }
    if attempt("x-terminal-emulator", directory, &dir, &mut tried) {
        return Ok(());
    }
    // Last resort: a fixed list of common emulators. Terminals without a
    // working-directory flag inherit `directory` through `current_dir`.
    for program in [
        "ghostty",
        "gnome-terminal",
        "kgx",
        "konsole",
        "xfce4-terminal",
        "mate-terminal",
        "tilix",
        "wezterm",
        "kitty",
        "alacritty",
        "foot",
        "xterm",
    ] {
        if attempt(program, directory, &dir, &mut tried) {
            return Ok(());
        }
    }

    Err(FileSystemError::Internal("fs.terminal_not_found".into()))
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn split_terminal_command(command: &str) -> Option<(String, Vec<String>)> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) if ch == '\\' && quote == Some('"') => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '\\' => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }

    if !current.is_empty() {
        parts.push(current);
    }

    let mut iter = parts.into_iter();
    let program = iter.next()?;
    Some((program, iter.collect()))
}

/// Reads GNOME's configured terminal. `gsettings` prints a quoted GVariant
/// string (`'ghostty'`); a missing schema, no session bus or a failed read all
/// mean "no answer", not an error, so the caller can try the next source.
///
/// This is the only probe here that has to fork a tool: the value lives in
/// dconf's binary database, which has no stable format to read directly. It is
/// reached only after `$TERMINAL` and `xdg-terminal-exec` both failed to start.
#[cfg(target_os = "linux")]
fn gnome_default_terminal() -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args([
            "get",
            "org.gnome.desktop.default-applications.terminal",
            "exec",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout);
    let value = value.trim().trim_matches('\'');
    (!value.is_empty()).then(|| value.to_owned())
}

/// Reads Plasma's configured terminal out of `kdeglobals`.
///
/// `kreadconfig6`/`kreadconfig5` are the documented readers, but each call is
/// a process and this one used to run four times on the way to a terminal
/// (two tools × two keys). `kdeglobals` is a plain INI document; `[General]`
/// carries `TerminalApplication` (KDE 5.3+) and the older `Terminal`.
#[cfg(target_os = "linux")]
fn kde_default_terminal() -> Option<String> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    let contents = std::fs::read_to_string(config_home.join("kdeglobals")).ok()?;

    for key in ["TerminalApplication", "Terminal"] {
        if let Some(value) = ini_value(&contents, "General", key) {
            return Some(value);
        }
    }
    None
}

/// One `key=value` from `[group]` in an INI document.
///
/// A later duplicate wins, as KDE's own parser does: KDE rewrites the value by
/// appending it to the group. Group and key names are matched
/// case-insensitively, and an empty value counts as "not configured".
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ini_value(contents: &str, group: &str, key: &str) -> Option<String> {
    let mut in_group = false;
    let mut found = None;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_group = line[1..line.len() - 1].trim().eq_ignore_ascii_case(group);
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let value = value.trim();
        found = (!value.is_empty()).then(|| value.to_owned());
    }
    found
}

/// The working-directory flag each known terminal understands. A configured
/// terminal outside this table still opens; it just starts in `current_dir`.
#[cfg(target_os = "linux")]
fn terminal_args(program: &str, directory: &str) -> Vec<String> {
    let name = std::path::Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program);
    match name {
        // Ghostty takes configuration keys as `--key=value` only.
        "ghostty" => vec![format!("--working-directory={directory}")],
        "gnome-terminal" | "kgx" | "xfce4-terminal" | "mate-terminal" | "tilix" => {
            vec!["--working-directory".into(), directory.to_owned()]
        }
        "konsole" => vec!["--workdir".into(), directory.to_owned()],
        "wezterm" => vec!["start".into(), "--cwd".into(), directory.to_owned()],
        "kitty" => vec!["--directory".into(), directory.to_owned()],
        "alacritty" => vec!["--working-directory".into(), directory.to_owned()],
        "foot" => vec![format!("--working-directory={directory}")],
        _ => Vec::new(),
    }
}

#[cfg(target_os = "windows")]
fn open_system_with_dialog(file: &Path) -> Result<(), FileSystemError> {
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{
        OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OAIF_REGISTER_EXT, OPEN_AS_INFO_FLAGS, OPENASINFO,
        SHOpenWithDialog,
    };
    use windows::core::{HRESULT, PCWSTR};

    /// RAII COM 套间；S_FALSE (0x1) 表示线程已有套间，此时不能反初始化。
    struct CoApartment {
        owned: bool,
    }

    impl CoApartment {
        fn enter() -> Result<Self, FileSystemError> {
            // windows 0.62 返回裸 HRESULT：S_OK (0) 表示新初始化了套间，
            // 需要在 drop 时反初始化；S_FALSE (0x1) 表示线程已有套间，不能反初始化。
            let result: HRESULT =
                unsafe { CoInitializeEx(Some(std::ptr::null()), COINIT_APARTMENTTHREADED) };
            match result.0 {
                0 => Ok(Self { owned: true }),
                1 => Ok(Self { owned: false }),
                _ => Err(FileSystemError::Internal(format!(
                    "CoInitializeEx failed with HRESULT {:#010x}",
                    result.0
                ))),
            }
        }
    }

    impl Drop for CoApartment {
        fn drop(&mut self) {
            if self.owned {
                unsafe { CoUninitialize() };
            }
        }
    }

    let _apartment = CoApartment::enter()?;

    // 路径以 UTF-16 直传。不走 rundll32 的 OpenAs_RunDLLW——那条路径会经过
    // ANSI 代码页转换，非 ASCII 文件名在对话框里会显示成乱码。
    let wide_path: Vec<u16> = file
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let info = OPENASINFO {
        pcszFile: PCWSTR::from_raw(wide_path.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OPEN_AS_INFO_FLAGS(
            OAIF_ALLOW_REGISTRATION.0 | OAIF_REGISTER_EXT.0 | OAIF_EXEC.0,
        ),
    };

    // 模态对话框：确认后立即用所选程序打开文件；取消返回 S_FALSE，视为成功。
    unsafe { SHOpenWithDialog(None, &info) }
        .map_err(|error| FileSystemError::Internal(error.to_string()))
}

#[cfg(not(target_os = "windows"))]
fn open_system_with_dialog(_file: &Path) -> Result<(), FileSystemError> {
    Err(FileSystemError::Internal("fs.open_with_unsupported".into()))
}

/// True when every source and the destination sit on the local backend, which
/// keeps its native rayon transfer path instead of the streaming engine.
fn is_pure_local(sources: &[TransferSource], destination_backend: &vfs::SharedBackend) -> bool {
    destination_backend.capabilities().is_local
        && sources
            .iter()
            .all(|source| source.backend.capabilities().is_local)
}

#[cfg(all(target_os = "linux", test))]
mod tests {
    use super::{ini_value, split_terminal_command, terminal_args, verify_copied_pairs};

    #[test]
    fn verify_copied_pairs_passes_on_match_and_fails_on_mismatch() {
        let dir = std::env::temp_dir().join(format!("dae-verify-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");
        std::fs::write(&src, b"exact-bytes").unwrap();
        std::fs::write(&dst, b"exact-bytes").unwrap();

        let pair = crate::types::TransferPair {
            source: src.to_string_lossy().into_owned(),
            destination: dst.to_string_lossy().into_owned(),
        };
        let progress = crate::fs::test_support::TestProgress::new();
        assert!(verify_copied_pairs(std::slice::from_ref(&pair), &progress).is_ok());

        std::fs::write(&dst, b"corrupt-byt").unwrap();
        let err = verify_copied_pairs(&[pair], &progress).unwrap_err();
        assert!(err.to_string().contains("fs.verify_checksum_mismatch"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_command_splits_program_and_extra_flags() {
        assert_eq!(
            split_terminal_command("kitty --single-instance"),
            Some(("kitty".to_owned(), vec!["--single-instance".to_owned()]))
        );
        assert_eq!(
            split_terminal_command("\"/opt/My Terminal/term\" -e"),
            Some(("/opt/My Terminal/term".to_owned(), vec!["-e".to_owned()]))
        );
        assert_eq!(split_terminal_command("   "), None);
    }

    /// `kdeglobals` is read directly now; the group must be `[General]`, the
    /// key order prefers `TerminalApplication`, and an empty value is "unset".
    #[test]
    fn reads_the_kde_terminal_from_kdeglobals() {
        let document = "\
[General]
Terminal=konsole
TerminalApplication=ghostty
[KDE]
Terminal=ignored
";
        assert_eq!(
            ini_value(document, "General", "TerminalApplication").as_deref(),
            Some("ghostty")
        );
        assert_eq!(
            ini_value(document, "General", "Terminal").as_deref(),
            Some("konsole")
        );
        // Other groups do not answer for `[General]`.
        assert_eq!(
            ini_value("[KDE]\nTerminal=xterm\n", "General", "Terminal"),
            None
        );
        // A trailing empty value means the group's last word is "unset".
        assert_eq!(
            ini_value("[General]\nTerminal=\n", "General", "Terminal"),
            None
        );
    }

    #[test]
    fn known_terminals_get_the_working_directory_with_their_own_syntax() {
        assert_eq!(
            terminal_args("ghostty", "/tmp/x"),
            vec!["--working-directory=/tmp/x".to_owned()]
        );
        assert_eq!(
            terminal_args("/usr/bin/konsole", "/tmp/x"),
            vec!["--workdir".to_owned(), "/tmp/x".to_owned()]
        );
        assert_eq!(
            terminal_args("gnome-terminal", "/tmp/x"),
            vec!["--working-directory".to_owned(), "/tmp/x".to_owned()]
        );
        assert!(terminal_args("some-terminal", "/tmp/x").is_empty());
    }
}
