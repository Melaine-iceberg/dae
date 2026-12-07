//! Streaming file checksum calculation for the properties dialog.
//!
//! Verifying a download means hashing the whole file, which can take a while
//! on large files, so the backend reads the file once in chunks, updates all
//! three digests (MD5, SHA-1, SHA-256) in a single pass, and streams progress
//! events until the final digests arrive — mirroring the folder-size scan.

use super::error::FileSystemError;
use super::types::path_to_string;
use super::vfs;
use sha2::Digest;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::host::{Event as UiEvent, Host};
use std::sync::OnceLock;

/// How often partial byte counts are pushed to the UI while the read runs.
const HASH_PROGRESS_INTERVAL_MS: u64 = 200;
/// One mebibyte per read keeps the digest loop fast without over-buffering.
const HASH_CHUNK_SIZE: usize = 1024 * 1024;

/// Files at least this large get the same sequential/dont-need advice as the
/// large-copy path: hashing a disk image must not evict the explorer's cache.
#[cfg(target_os = "linux")]
const HASH_ADVICE_MIN_BYTES: u64 = 16 * 1024 * 1024;

pub use crate::hashing::FileHashDigests;

/// Live hash runs keyed by operation id, so closing the dialog stops a run.
#[derive(Default)]
pub struct FileHashState {
    operations: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl FileHashState {
    fn register(&self, operation_id: &str) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.operations
            .lock()
            .expect("file hash state lock poisoned")
            .insert(operation_id.to_owned(), Arc::clone(&cancelled));
        cancelled
    }

    fn forget(&self, operation_id: &str) {
        self.operations
            .lock()
            .expect("file hash state lock poisoned")
            .remove(operation_id);
    }

    fn cancel(&self, operation_id: &str) {
        if let Some(cancelled) = self
            .operations
            .lock()
            .expect("file hash state lock poisoned")
            .remove(operation_id)
        {
            cancelled.store(true, AtomicOrdering::Release);
        }
    }
}

/// See `commands::start_file_hash_calculation` for the contract; this half is engine-free.
pub fn start_file_hash_calculation(
    operation_id: String,
    path: String,
    host: std::sync::Arc<dyn crate::host::Host>,
) -> Result<(), FileSystemError> {
    if !vfs::is_local_path(&path) {
        return Err(FileSystemError::Unsupported(path));
    }

    let file_path = PathBuf::from(&path);
    if !file_path.is_file() {
        return Err(FileSystemError::InvalidInput(path));
    }

    let cancelled = state().register(&operation_id);
    let done_operation_id = operation_id.clone();

    std::thread::spawn(move || {
        hash_and_report(host.as_ref(), &operation_id, &file_path, &cancelled);
        state().forget(&done_operation_id);
    });

    Ok(())
}

/// See `commands::cancel_file_hash_calculation` for the contract; this half is engine-free.
pub fn cancel_file_hash_calculation(operation_id: String) {
    state().cancel(&operation_id);
}

/// The process-wide registry of hash runs. One app per process, so this is the
/// lifetime the managed state had; tests keep constructing their own.
fn state() -> &'static FileHashState {
    static STATE: OnceLock<FileHashState> = OnceLock::new();
    STATE.get_or_init(FileHashState::default)
}

/// Runs the digest pass and emits progress plus the final report. Cancelled
/// runs end quietly — the requester is already gone.
fn hash_and_report(host: &dyn Host, operation_id: &str, path: &Path, cancelled: &AtomicBool) {
    let mut last_emit_ms = 0u64;
    let mut emit = |bytes_read: u64,
                    total_bytes: u64,
                    completed: bool,
                    digests: Option<FileHashDigests>,
                    error: Option<String>,
                    force: bool| {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);

        if !force && now_ms < last_emit_ms + HASH_PROGRESS_INTERVAL_MS {
            return;
        }
        last_emit_ms = now_ms;

        host.emit(UiEvent::FileHashProgress {
            operation_id: operation_id.to_owned(),
            path: path_to_string(path),
            bytes_read,
            total_bytes,
            completed,
            digests,
            error,
        });
    };

    match hash_file(path, cancelled, &mut |bytes_read, total_bytes| {
        emit(bytes_read, total_bytes, false, None, None, false);
    }) {
        Ok(Some(digests)) => {
            let total = digests_len_hint(path);
            emit(total, total, true, Some(digests), None, true);
        }
        Ok(None) => {} // Cancelled: no final report.
        Err(error) => {
            let total = digests_len_hint(path);
            emit(total, total, true, None, Some(error.to_string()), true);
        }
    }
}

/// Best-effort file length for the final report after a failed read.
fn digests_len_hint(path: &Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

/// All three digests of one file, with no progress reporting. This is what
/// "compare two files" needs: the answer is one boolean, and there is no
/// dialog to stream into.
pub fn digests(path: &Path) -> Result<FileHashDigests, FileSystemError> {
    if !vfs::is_local_path(&path.to_string_lossy()) {
        return Err(FileSystemError::Unsupported(
            path.to_string_lossy().into_owned(),
        ));
    }
    if !path.is_file() {
        return Err(FileSystemError::NotFound(
            path.to_string_lossy().into_owned(),
        ));
    }
    let cancelled = AtomicBool::new(false);
    hash_file(path, &cancelled, &mut |_, _| {})
        .map_err(FileSystemError::from)?
        .ok_or_else(|| FileSystemError::Internal("The hash run was cancelled".to_owned()))
}

/// Streams `path` through all three digesters in one pass, reporting the
/// running byte count to `progress` after every chunk. Returns `Ok(None)`
/// when `cancelled` trips mid-read, so callers can skip the final report.
pub(super) fn hash_file(
    path: &Path,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<Option<FileHashDigests>> {
    // Hashing is a single sequential pass by definition, so Windows takes the
    // cache hint on the open: the Cache Manager reads ahead for a forward
    // stream instead of applying random-access heuristics to a disk image. The
    // advice is advisory and the length is only known after opening, so there
    // is no size gate — a small file pays nothing for the hint.
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN;

        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = File::open(path)?;
    hash_open_file(file, cancelled, progress)
}

/// The digest pass over an already-opened file, split out so the measurement
/// test can price the same loop with and without the Windows cache hint.
fn hash_open_file(
    mut file: File,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<Option<FileHashDigests>> {
    let total_bytes = file.metadata()?.len();

    #[cfg(target_os = "linux")]
    let advised = total_bytes >= HASH_ADVICE_MIN_BYTES;
    #[cfg(target_os = "linux")]
    if advised {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor belongs to `file`; the advice is advisory.
        unsafe {
            libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL);
        }
    }

    let mut md5 = md5::Md5::new();
    let mut sha1 = sha1::Sha1::new();
    let mut sha256 = sha2::Sha256::new();
    let mut buffer = vec![0u8; HASH_CHUNK_SIZE];
    let mut bytes_read = 0u64;

    loop {
        if cancelled.load(AtomicOrdering::Relaxed) {
            #[cfg(target_os = "linux")]
            if advised {
                use std::os::fd::AsRawFd;
                // SAFETY: same descriptor, advisory advice.
                unsafe {
                    libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
                }
            }
            return Ok(None);
        }

        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }

        md5.update(&buffer[..count]);
        sha1.update(&buffer[..count]);
        sha256.update(&buffer[..count]);
        bytes_read += count as u64;
        progress(bytes_read, total_bytes);
    }

    #[cfg(target_os = "linux")]
    if advised {
        use std::os::fd::AsRawFd;
        // SAFETY: same descriptor, advisory advice.
        unsafe {
            libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
    }

    Ok(Some(FileHashDigests {
        md5: lowercase_hex(&md5.finalize()),
        sha1: lowercase_hex(&sha1.finalize()),
        sha256: lowercase_hex(&sha256.finalize()),
    }))
}

/// Lowercase hex without any crate dependency. digest 0.11 removed the
/// `LowerHex` impl that `format!("{:x}", …)` used to rely on.
pub(crate) fn lowercase_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The well-known digests of the three-byte input "abc" — a quick
    /// regression guard for the single-pass multi-digest wiring.
    #[test]
    fn hashes_file_content_with_all_three_algorithms() {
        let path = std::env::temp_dir().join(format!("dae-hash-test-{}.bin", std::process::id()));
        fs::write(&path, "abc").expect("write test file");

        let cancelled = AtomicBool::new(false);
        let mut last = (0u64, 0u64);
        let digests = hash_file(&path, &cancelled, &mut |read, total| last = (read, total))
            .expect("hash test file")
            .expect("completed run");

        assert_eq!(digests.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(digests.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            digests.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(last, (3, 3));

        fs::remove_file(path).expect("remove test file");
    }

    /// Hashing runs over multiple chunks on files larger than one chunk, so
    /// the multi-chunk path must produce the same digest as a one-shot hash.
    #[test]
    fn hashes_multi_chunk_files_like_a_single_pass() {
        let path = std::env::temp_dir().join(format!("dae-hash-chunks-{}.bin", std::process::id()));
        // Two and a half chunks of deterministic pseudo-random bytes.
        let content: Vec<u8> = (0..HASH_CHUNK_SIZE * 2 + HASH_CHUNK_SIZE / 2)
            .map(|index| (index * 31 + 7) as u8)
            .collect();
        fs::write(&path, &content).expect("write test file");

        let expected_sha256 = lowercase_hex(&sha2::Sha256::digest(&content));

        let cancelled = AtomicBool::new(false);
        let mut reports = 0u32;
        let digests = hash_file(&path, &cancelled, &mut |_, _| reports += 1)
            .expect("hash test file")
            .expect("completed run");

        assert_eq!(digests.sha256, expected_sha256);
        assert!(reports >= 3, "expected one progress report per chunk");

        fs::remove_file(path).expect("remove test file");
    }

    /// Prices one digest pass over the file in `DAE_HASH_BENCH`, with the
    /// shipped Windows sequential-scan open against a plain `File::open` of the
    /// same bytes.
    ///
    /// ```bash
    /// cd crates/dae-core
    /// DAE_HASH_BENCH=K:/dae-bench/hash-1g.bin \
    ///   cargo test --lib --release -- --ignored --nocapture reports_the_cost_of_hashing_a_large_file
    /// ```
    ///
    /// Both rows read the same file after the same warm-up, so the delta is the
    /// open flag alone; the absolute MiB/s follows the volume and how much of
    /// the file the Cache Manager still holds. The flag's cache behavior — read
    /// ahead harder, reclaim after the pass — is a Cache Manager policy the
    /// timing cannot show; this row is what a user waits for.
    #[test]
    #[ignore = "prints a hash measurement for the file in DAE_HASH_BENCH"]
    fn reports_the_cost_of_hashing_a_large_file() {
        let Some(path) = std::env::var_os("DAE_HASH_BENCH") else {
            panic!("set DAE_HASH_BENCH to a file to hash");
        };
        let path = std::path::PathBuf::from(path);
        let size = fs::metadata(&path).expect("bench file").len();
        let cancelled = AtomicBool::new(false);

        let plain = || -> u128 {
            let started = std::time::Instant::now();
            let file = File::open(&path).expect("open");
            let digests = hash_open_file(file, &cancelled, &mut |_, _| {})
                .expect("hash")
                .expect("completed");
            std::hint::black_box(digests);
            started.elapsed().as_nanos()
        };
        let advised = || -> u128 {
            let started = std::time::Instant::now();
            let digests = hash_file(&path, &cancelled, &mut |_, _| {})
                .expect("hash")
                .expect("completed");
            std::hint::black_box(digests);
            started.elapsed().as_nanos()
        };

        let warm_plain = plain();
        let warm_advised = advised();
        let mut plain_samples = vec![warm_plain];
        let mut advised_samples = vec![warm_advised];
        for round in 0..6 {
            if round % 2 == 0 {
                plain_samples.push(plain());
                advised_samples.push(advised());
            } else {
                advised_samples.push(advised());
                plain_samples.push(plain());
            }
        }
        plain_samples.sort_unstable();
        advised_samples.sort_unstable();
        let median = |samples: &[u128]| samples[samples.len() / 2];

        let mib = size as f64 / (1024.0 * 1024.0);
        let rate = |nanos: u128| mib / (nanos as f64 / 1e9);
        println!("file      {}", path.display());
        println!("size      {:.1} MiB", mib);
        println!(
            "plain     {:>8.1} ms  ({:.0} MiB/s)",
            median(&plain_samples) as f64 / 1e6,
            rate(median(&plain_samples))
        );
        println!(
            "advised   {:>8.1} ms  ({:.0} MiB/s)",
            median(&advised_samples) as f64 / 1e6,
            rate(median(&advised_samples))
        );
        println!(
            "delta     {:+.2}%  (advised vs plain, median of 7 alternating runs)",
            (median(&advised_samples) as f64 - median(&plain_samples) as f64)
                / median(&plain_samples) as f64
                * 100.0
        );
    }

    #[test]
    fn cancels_hash_runs_before_they_start() {
        let path = std::env::temp_dir().join(format!("dae-hash-cancel-{}.bin", std::process::id()));
        fs::write(&path, "content").expect("write test file");

        let cancelled = AtomicBool::new(true);
        let mut reports = 0u32;
        let result = hash_file(&path, &cancelled, &mut |_, _| reports += 1);

        assert!(matches!(result, Ok(None)));
        assert_eq!(reports, 0);

        fs::remove_file(path).expect("remove test file");
    }
}
