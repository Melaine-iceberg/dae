use super::*;
use crate::fs::error::FileSystemError;
use crate::fs::local::LocalBackend;
use crate::fs::transfer_control::TransferControl;
use crate::fs::types::{Breadcrumb, DirectoryEntry, EntryKind};
use crate::fs::vfs::worker::{self, WorkerBackend, WorkerConfig, WorkerRequest, WorkerResponse};
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sample_entry(name: &str, path: &str) -> DirectoryEntry {
    DirectoryEntry {
        name: name.to_owned(),
        path: path.to_owned(),
        kind: EntryKind::File,
        modified_at: Some(1_700_000_000_000),
        created_at: None,
        created_fallback: false,
        size: Some(4),
        hidden: false,
        read_only: false,
        broken_link: None,
        attributes: 0,
    }
}

struct MockBackend {
    caps: Capabilities,
    stat_calls: AtomicUsize,
    list_calls: AtomicUsize,
    copy_calls: AtomicUsize,
    entry_name_calls: AtomicUsize,
    write_at_calls: AtomicUsize,
    fail_io_count: AtomicUsize,
    fail_with: Mutex<Option<FileSystemError>>,
    emit_batch_before_error: bool,
    stall: Duration,
    batches: Vec<Vec<DirectoryEntry>>,
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl MockBackend {
    fn new(caps: Capabilities) -> Self {
        Self {
            caps,
            stat_calls: AtomicUsize::new(0),
            list_calls: AtomicUsize::new(0),
            copy_calls: AtomicUsize::new(0),
            entry_name_calls: AtomicUsize::new(0),
            write_at_calls: AtomicUsize::new(0),
            fail_io_count: AtomicUsize::new(0),
            fail_with: Mutex::new(None),
            emit_batch_before_error: false,
            stall: Duration::ZERO,
            batches: Vec::new(),
            files: Mutex::new(HashMap::new()),
        }
    }

    fn maybe_fail(&self) -> Result<(), FileSystemError> {
        if !self.stall.is_zero() {
            thread::sleep(self.stall);
        }
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        loop {
            let current = self.fail_io_count.load(Ordering::SeqCst);
            if current == 0 {
                return Ok(());
            }
            if self
                .fail_io_count
                .compare_exchange(current, current - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Err(FileSystemError::Io("transient network reset".into()));
            }
        }
    }
}

impl FileSystemBackend for MockBackend {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        self.maybe_fail()?;
        Ok(DirectoryView {
            path: path.to_owned(),
            breadcrumbs: vec![Breadcrumb {
                name: "root".into(),
                path: path.to_owned(),
            }],
            entries: self.batches.iter().flatten().cloned().collect(),
            stream_id: None,
        })
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        cancel.check()?;
        if !sink.on_header(ListStreamHeader {
            path: path.to_owned(),
            breadcrumbs: vec![Breadcrumb {
                name: "root".into(),
                path: path.to_owned(),
            }],
        }) {
            return Ok(());
        }
        if self.emit_batch_before_error {
            let _ = sink.on_batch(vec![sample_entry("a.txt", "mock://host/a.txt")]);
            return self.maybe_fail();
        }
        self.maybe_fail()?;
        for batch in &self.batches {
            cancel.check()?;
            if !sink.on_batch(batch.clone()) {
                return Ok(());
            }
        }
        Ok(())
    }

    fn entry_name(&self, path: &str) -> Result<String, FileSystemError> {
        self.entry_name_calls.fetch_add(1, Ordering::SeqCst);
        self.maybe_fail()?;
        Ok(path.rsplit('/').next().unwrap_or(path).to_owned())
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        _kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        self.maybe_fail()?;
        Ok(format!("{}/{}", directory.trim_end_matches('/'), name))
    }

    fn rename_entry(&self, _path: &str, _new_name: &str) -> Result<(), FileSystemError> {
        self.maybe_fail()
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        self.stat_calls.fetch_add(1, Ordering::SeqCst);
        self.maybe_fail()?;
        let len = self
            .files
            .lock()
            .unwrap()
            .get(path)
            .map(|b| b.len() as u64)
            .unwrap_or(0);
        Ok(EntryStat {
            kind: EntryKind::File,
            size: len,
            modified_at: Some(1_700_000_000_000),
        })
    }

    fn mkdir(&self, _path: &str) -> Result<(), FileSystemError> {
        self.maybe_fail()
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        self.maybe_fail()?;
        let data = self
            .files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .unwrap_or_default();
        Ok(Box::new(Cursor::new(data)))
    }

    fn open_write(&self, _path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.maybe_fail()?;
        Ok(Box::new(Vec::<u8>::new()))
    }

    fn open_write_at(
        &self,
        _path: &str,
        _offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        self.write_at_calls.fetch_add(1, Ordering::SeqCst);
        self.maybe_fail()?;
        Ok(Box::new(Vec::<u8>::new()))
    }

    fn remove(&self, _path: &str) -> Result<(), FileSystemError> {
        self.maybe_fail()
    }

    fn rename_to(&self, _source: &str, _destination: &str) -> Result<(), FileSystemError> {
        self.maybe_fail()
    }

    fn server_side_copy(
        &self,
        _source: &str,
        _destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        self.copy_calls.fetch_add(1, Ordering::SeqCst);
        self.maybe_fail()
    }
}

// ---------------------------------------------------------------------------
// Existing path/scheme/resolve tests
// ---------------------------------------------------------------------------

#[test]
fn reports_the_scheme_of_a_path() {
    assert_eq!(scheme_of("smb://nas/media").expect("smb"), Scheme::Smb);
    assert_eq!(
        scheme_of("sftp://user@nas:22/home").expect("sftp"),
        Scheme::Sftp
    );
    assert_eq!(scheme_of("ftps://nas/pub").expect("ftps"), Scheme::Ftps);
    assert_eq!(
        scheme_of("webdavs://cloud.example/dav").expect("webdavs"),
        Scheme::WebDavS
    );
    assert_eq!(
        scheme_of("cloud://google_drive:user@example.com/folder-id").expect("cloud"),
        Scheme::Cloud
    );
    assert_eq!(scheme_of("file:///home").expect("local"), Scheme::Local);
}

#[test]
fn treats_scheme_less_paths_as_local() {
    for path in [
        r"C:\Users\test",
        "/home/user",
        r"\\nas\share\folder",
        r"relative\nested://segment",
    ] {
        assert!(is_local_path(path), "path should stay local: {path}");
    }
    assert!(
        !is_local_path("smb://nas/share"),
        "a remote scheme is not local"
    );
}

#[test]
fn rejects_unknown_and_unregistered_schemes() {
    let unknown = resolve("gopher://host/data").err().expect("unknown scheme");
    assert!(matches!(unknown, FileSystemError::InvalidInput(_)));
}

#[test]
fn serves_local_paths_through_the_backend_trait() {
    let directory = temp_dir("dae-vfs-trait-test");
    let path = directory.to_string_lossy().into_owned();
    let backend = resolve(&path).expect("local path resolves");

    let created = backend
        .create_entry(&path, "through-trait.txt", NewEntryKind::File)
        .expect("create through trait object");
    assert!(directory.join("through-trait.txt").is_file());

    let view = backend.read_dir(&path).expect("read through trait object");
    assert!(
        view.entries
            .iter()
            .any(|entry| entry.name == "through-trait.txt")
    );

    backend
        .remove(&created)
        .expect("delete through trait object");
    let _ = fs::remove_dir_all(directory);
}

// ---------------------------------------------------------------------------
// Capabilities tests
// ---------------------------------------------------------------------------

#[test]
fn capabilities_match_scheme_and_archive_format() {
    assert_eq!(LocalBackend.capabilities(), Capabilities::local());
    assert!(Capabilities::for_scheme(Scheme::Local).is_local);
    assert!(Capabilities::for_scheme(Scheme::S3).server_side_copy);
    assert!(Capabilities::for_scheme(Scheme::S3).stream_list);
    assert!(Capabilities::for_scheme(Scheme::WebDav).server_side_copy);
    assert!(Capabilities::for_scheme(Scheme::WebDavS).server_side_copy);
    assert!(Capabilities::for_scheme(Scheme::Smb).resumable_write);
    assert!(Capabilities::for_scheme(Scheme::Ftp).resumable_write);
    assert!(Capabilities::for_scheme(Scheme::Ftps).resumable_write);
    assert!(Capabilities::for_scheme(Scheme::Sftp).resumable_write);
    assert!(Capabilities::for_scheme(Scheme::Sftp).edit_properties);
    assert!(!Capabilities::for_scheme(Scheme::Cloud).is_local);
    assert!(!Capabilities::for_scheme(Scheme::Cloud).trash);

    let dir = temp_dir("dae-vfs-caps");
    let zip_path = dir.join("sample.zip");
    {
        let file = fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("hello.txt", zip::write::SimpleFileOptions::default())
            .expect("start entry");
        writer.write_all(b"hello").expect("write entry");
        writer.finish().expect("finish zip");
    }
    let tar_path = dir.join("sample.tar");
    fs::write(&tar_path, b"").expect("create tar stub");

    let zip_url = format!("archive:{}!", zip_path.to_string_lossy());
    let tar_url = format!("archive:{}!", tar_path.to_string_lossy());

    let zip_caps = capabilities_for_path(&zip_url).expect("zip caps");
    assert!(zip_caps.read && zip_caps.write && zip_caps.delete && zip_caps.stream_list);

    let tar_caps = capabilities_for_path(&tar_url).expect("tar caps");
    assert!(tar_caps.read && !tar_caps.write && !tar_caps.delete && tar_caps.stream_list);

    let s3_caps = capabilities_for_path("s3://minio.local/bucket").expect("s3 caps");
    assert!(s3_caps.server_side_copy && s3_caps.stream_list && !s3_caps.is_local);

    let _ = fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// CancellationToken tests
// ---------------------------------------------------------------------------

#[test]
fn cancellation_token_propagates_parent_to_child_and_external_flag() {
    let flag = Arc::new(AtomicBool::new(false));
    let root = CancellationToken::from_flag(Arc::clone(&flag));
    let child_a = root.child();
    let child_b = root.child();

    assert!(!root.is_cancelled());
    assert!(child_a.check().is_ok());

    child_a.cancel();
    assert!(child_a.is_cancelled());
    assert!(matches!(child_a.check(), Err(FileSystemError::Cancelled(_))));
    assert!(!root.is_cancelled(), "child cancel must not affect parent");
    assert!(
        !child_b.is_cancelled(),
        "child cancel must not affect sibling"
    );

    let is_current = child_b.as_is_current();
    assert!(is_current());
    flag.store(true, Ordering::Release);
    assert!(root.is_cancelled());
    assert!(child_b.is_cancelled());
    assert!(!is_current());

    let control = TransferControl::new(None);
    let ctrl_token = control.cancellation_token();
    assert!(!ctrl_token.is_cancelled());
    control.cancel();
    assert!(ctrl_token.is_cancelled());
}

// ---------------------------------------------------------------------------
// list_stream, stat_batch, server_side_copy tests
// ---------------------------------------------------------------------------

struct CountingSink {
    stop_after_batches: Option<usize>,
    headers: usize,
    batches: usize,
    entries: usize,
}

impl ListStreamSink for CountingSink {
    fn on_header(&mut self, _header: ListStreamHeader) -> bool {
        self.headers += 1;
        true
    }

    fn on_batch(&mut self, entries: Vec<DirectoryEntry>) -> bool {
        self.batches += 1;
        self.entries += entries.len();
        self.stop_after_batches
            .is_none_or(|limit| self.batches < limit)
    }
}

#[test]
fn local_list_stream_batches_stops_early_and_honors_cancel() {
    let dir = temp_dir("dae-vfs-list-stream");
    for i in 0..600 {
        fs::write(dir.join(format!("f-{i:04}.txt")), "x").expect("write fixture");
    }
    let path = dir.to_string_lossy().into_owned();
    let backend = LocalBackend;

    let mut full = VecListSink::default();
    backend
        .list_stream(&path, &CancellationToken::new(), &mut full)
        .expect("full list_stream");
    let view = full.into_view().expect("header received");
    assert_eq!(view.entries.len(), 600);

    let mut early = CountingSink {
        stop_after_batches: Some(1),
        headers: 0,
        batches: 0,
        entries: 0,
    };
    backend
        .list_stream(&path, &CancellationToken::new(), &mut early)
        .expect("early stop list_stream");
    assert_eq!(early.headers, 1);
    assert_eq!(early.batches, 1);
    assert!(early.entries < 600);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut skipped = CountingSink {
        stop_after_batches: None,
        headers: 0,
        batches: 0,
        entries: 0,
    };
    let err = backend
        .list_stream(&path, &cancelled, &mut skipped)
        .expect_err("cancelled list_stream");
    assert!(matches!(err, FileSystemError::Cancelled(_)));
    assert_eq!(skipped.headers, 0);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn archive_list_stream_emits_entries_and_honors_cancel() {
    let dir = temp_dir("dae-vfs-archive-stream");
    let zip_path = dir.join("stream.zip");
    {
        let file = fs::File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        for i in 0..600 {
            writer
                .start_file(
                    format!("item-{i:04}.txt"),
                    zip::write::SimpleFileOptions::default(),
                )
                .expect("start entry");
            writer.write_all(b"a").expect("write entry");
        }
        writer.finish().expect("finish zip");
    }
    let root_url = format!("archive:{}!", zip_path.to_string_lossy());
    let backend = resolve_raw(&root_url).expect("open archive backend");
    assert!(backend.capabilities().stream_list);

    let mut sink = CountingSink {
        stop_after_batches: None,
        headers: 0,
        batches: 0,
        entries: 0,
    };
    backend
        .list_stream(&root_url, &CancellationToken::new(), &mut sink)
        .expect("archive list_stream");
    assert_eq!(sink.headers, 1);
    assert!(sink.batches >= 2);
    assert_eq!(sink.entries, 600);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = backend
        .list_stream(&root_url, &cancelled, &mut VecListSink::default())
        .expect_err("cancelled archive list_stream");
    assert!(matches!(err, FileSystemError::Cancelled(_)));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn local_stat_batch_and_server_side_copy_work_and_respect_cancel() {
    let dir = temp_dir("dae-vfs-stat-copy");
    let src = dir.join("src.txt");
    let dst = dir.join("dst.txt");
    let sub = dir.join("subdir");
    fs::write(&src, b"hello world").expect("write src");
    fs::create_dir(&sub).expect("create subdir");

    let backend = LocalBackend;
    let src_s = src.to_string_lossy().into_owned();
    let missing_s = dir.join("missing.txt").to_string_lossy().into_owned();
    let results = backend.stat_batch(&[&src_s, &missing_s], &CancellationToken::new());
    assert_eq!(results[0].as_ref().expect("src stat").size, 11);
    assert!(matches!(results[1], Err(FileSystemError::NotFound(_))));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancelled_results = backend.stat_batch(&[&src_s], &cancelled);
    assert!(matches!(
        cancelled_results[0],
        Err(FileSystemError::Cancelled(_))
    ));

    let dst_s = dst.to_string_lossy().into_owned();
    backend
        .server_side_copy(&src_s, &dst_s, &CancellationToken::new())
        .expect("copy file");
    assert_eq!(fs::read(&dst).expect("read dst"), b"hello world");

    let sub_s = sub.to_string_lossy().into_owned();
    let err = backend
        .server_side_copy(&sub_s, &dst_s, &CancellationToken::new())
        .expect_err("directory rejected");
    assert!(matches!(err, FileSystemError::Unsupported(_)));

    let _ = fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// Middleware Layer tests
// ---------------------------------------------------------------------------

#[test]
fn error_context_layer_tags_errors_preserves_i18n_and_delegates_all_methods() {
    let inner = Arc::new(MockBackend::new(Capabilities {
        resumable_write: true,
        server_side_copy: true,
        ..Capabilities::remote_default()
    }));
    let wrapped = ErrorContextLayer::for_scheme(Scheme::Smb).layer(inner.clone());

    assert_eq!(wrapped.capabilities(), inner.capabilities());
    assert_eq!(wrapped.entry_name("smb://nas/share/doc.pdf").unwrap(), "doc.pdf");
    assert_eq!(inner.entry_name_calls.load(Ordering::SeqCst), 1);

    let _ = wrapped.open_write_at("smb://nas/share/doc.pdf", 16).unwrap();
    assert_eq!(inner.write_at_calls.load(Ordering::SeqCst), 1);

    wrapped
        .server_side_copy("smb://nas/a", "smb://nas/b", &CancellationToken::new())
        .unwrap();
    assert_eq!(inner.copy_calls.load(Ordering::SeqCst), 1);

    *inner.fail_with.lock().unwrap() = Some(FileSystemError::NotFound("missing file".into()));
    let err = wrapped.stat("smb://nas/share/x").unwrap_err();
    match err {
        FileSystemError::NotFound(msg) => assert_eq!(msg, "[smb stat] missing file"),
        other => panic!("unexpected variant: {other:?}"),
    }

    // Tagging twice is idempotent.
    let double = ErrorContextLayer::for_scheme(Scheme::Smb).layer(wrapped.clone());
    let err2 = double.stat("smb://nas/share/x").unwrap_err();
    match err2 {
        FileSystemError::NotFound(msg) => assert_eq!(msg, "[smb stat] missing file"),
        other => panic!("unexpected variant: {other:?}"),
    }

    // `fs.*` i18n keys must stay untouched.
    *inner.fail_with.lock().unwrap() =
        Some(FileSystemError::WrongPassword("fs.archive_wrong_password".into()));
    let err3 = wrapped.read_dir("archive:/a.zip!").unwrap_err();
    match err3 {
        FileSystemError::WrongPassword(msg) => assert_eq!(msg, "fs.archive_wrong_password"),
        other => panic!("unexpected variant: {other:?}"),
    }
}

#[test]
fn retry_layer_retries_transient_io_only_and_guards_list_stream() {
    let inner = Arc::new(MockBackend::new(Capabilities::remote_default()));
    inner.fail_io_count.store(2, Ordering::SeqCst);
    let wrapped = RetryLayer::new(RetryPolicy {
        max_retries: 3,
        initial_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
        backoff_factor: 2.0,
        retry_writes: false,
    })
    .layer(inner.clone());

    let stat = wrapped.stat("mock://host/file").expect("succeeds on 3rd try");
    assert_eq!(stat.kind, EntryKind::File);
    assert_eq!(inner.stat_calls.load(Ordering::SeqCst), 3);

    // Non-Io errors are never retried.
    inner.stat_calls.store(0, Ordering::SeqCst);
    *inner.fail_with.lock().unwrap() = Some(FileSystemError::PermissionDenied("denied".into()));
    assert!(matches!(
        wrapped.stat("mock://host/file"),
        Err(FileSystemError::PermissionDenied(_))
    ));
    assert_eq!(inner.stat_calls.load(Ordering::SeqCst), 1);

    // list_stream must NOT retry after a batch was already emitted.
    let mut partial = MockBackend::new(Capabilities {
        stream_list: true,
        ..Capabilities::remote_default()
    });
    partial.emit_batch_before_error = true;
    partial.fail_io_count.store(2, Ordering::SeqCst);
    let partial = Arc::new(partial);
    let wrapped_stream = RetryLayer::new(RetryPolicy {
        max_retries: 3,
        initial_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
        backoff_factor: 2.0,
        retry_writes: false,
    })
    .layer(partial.clone());
    let mut sink = VecListSink::default();
    let err = wrapped_stream
        .list_stream("mock://host/dir", &CancellationToken::new(), &mut sink)
        .expect_err("error after batch must surface");
    assert!(matches!(err, FileSystemError::Io(_)));
    assert_eq!(partial.list_calls.load(Ordering::SeqCst), 1);
    assert_eq!(sink.len(), 1);
}

#[test]
fn retry_layer_backoff_exits_on_cancellation() {
    let inner = Arc::new(MockBackend::new(Capabilities::remote_default()));
    inner.fail_io_count.store(5, Ordering::SeqCst);
    let wrapped = RetryLayer::new(RetryPolicy {
        max_retries: 5,
        initial_backoff: Duration::from_secs(5),
        max_backoff: Duration::from_secs(5),
        backoff_factor: 1.0,
        retry_writes: false,
    })
    .layer(inner);

    let cancel = CancellationToken::new();
    let cancel_thread = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        cancel_thread.cancel();
    });

    let start = Instant::now();
    let err = wrapped
        .server_side_copy("mock://a", "mock://b", &cancel)
        .expect_err("cancelled retry");
    assert!(matches!(err, FileSystemError::Cancelled(_)));
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn timeout_layer_bounds_stalled_calls_and_passes_fast_calls() {
    let fast = Arc::new(MockBackend::new(Capabilities::remote_default()));
    let fast_wrapped = TimeoutLayer::new(TimeoutPolicy {
        metadata_timeout: Duration::from_millis(200),
        list_timeout: Duration::from_millis(200),
        io_open_timeout: Duration::from_millis(200),
    })
    .layer(fast);
    assert!(fast_wrapped.stat("mock://fast").is_ok());

    let mut slow = MockBackend::new(Capabilities::remote_default());
    slow.stall = Duration::from_millis(500);
    let slow_wrapped = TimeoutLayer::new(TimeoutPolicy {
        metadata_timeout: Duration::from_millis(60),
        list_timeout: Duration::from_millis(60),
        io_open_timeout: Duration::from_millis(60),
    })
    .layer(Arc::new(slow));
    let start = Instant::now();
    let err = slow_wrapped
        .stat("mock://slow")
        .expect_err("stalled stat must time out");
    assert!(matches!(err, FileSystemError::Io(ref msg) if msg.contains("timed out")));
    assert!(start.elapsed() < Duration::from_millis(400));
}

#[test]
fn rate_limit_layer_and_backend_stack_compose_cleanly() {
    let inner = Arc::new(MockBackend::new(Capabilities {
        server_side_copy: true,
        ..Capabilities::remote_default()
    }));
    let payload = vec![7u8; 256 * 1024];
    inner
        .files
        .lock()
        .unwrap()
        .insert("mock://host/blob".into(), payload.clone());

    let wrapped = BackendStack::new(inner)
        .layer(RetryLayer::new(RetryPolicy {
            max_retries: 1,
            initial_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(10),
            backoff_factor: 1.0,
            retry_writes: false,
        }))
        .layer(TimeoutLayer::new(TimeoutPolicy::remote_default()))
        .layer(RateLimitLayer::bytes_per_second(512 * 1024))
        .layer(ErrorContextLayer::for_scheme(Scheme::S3))
        .finish();

    assert!(wrapped.capabilities().server_side_copy);
    let start = Instant::now();
    let mut reader = wrapped.open_read("mock://host/blob").expect("open_read");
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 128 * 1024];
    loop {
        let n = reader.read(&mut chunk).expect("read");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(out, payload);
    assert!(start.elapsed() >= Duration::from_millis(250));
}

// ---------------------------------------------------------------------------
// Out-of-process worker tests
// ---------------------------------------------------------------------------

#[test]
fn parse_isolated_schemes_handles_tokens_and_wildcards() {
    assert!(worker::parse_isolated_schemes("").is_empty());
    assert!(worker::parse_isolated_schemes("none").is_empty());
    assert!(worker::parse_isolated_schemes("off").is_empty());
    assert!(worker::parse_isolated_schemes("0").is_empty());
    assert_eq!(
        worker::parse_isolated_schemes("archive, WebDAV, unknown"),
        vec![Scheme::Archive, Scheme::WebDav, Scheme::WebDavS]
    );
    let all = worker::parse_isolated_schemes("all");
    assert!(all.contains(&Scheme::Archive));
    assert!(all.contains(&Scheme::Smb));
    assert!(all.contains(&Scheme::S3));
    assert!(!all.contains(&Scheme::Local));
}

#[test]
fn worker_serve_stdio_round_trips_all_core_ops() {
    let dir = temp_dir("dae-vfs-worker-rpc");
    let dir_s = dir.to_string_lossy().into_owned();
    let file_a = dir.join("a.txt").to_string_lossy().into_owned();
    let file_b = dir.join("b.txt").to_string_lossy().into_owned();
    let file_c = dir.join("c.txt").to_string_lossy().into_owned();
    let sub_dir = dir.join("sub").to_string_lossy().into_owned();
    let missing = dir.join("nope.txt").to_string_lossy().into_owned();

    let requests = vec![
        WorkerRequest::Ping,
        WorkerRequest::Capabilities {
            path: dir_s.clone(),
        },
        WorkerRequest::CreateEntry {
            directory: dir_s.clone(),
            name: "a.txt".into(),
            kind: NewEntryKind::File,
        },
        WorkerRequest::WriteFileStart {
            path: file_a.clone(),
            offset: None,
        },
        WorkerRequest::WriteFileChunk {
            data_b64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                b"worker-payload",
            ),
        },
        WorkerRequest::WriteFileFinish,
        WorkerRequest::ReadFile {
            path: file_a.clone(),
            chunk_size: 4096,
        },
        WorkerRequest::Stat {
            path: file_a.clone(),
        },
        WorkerRequest::StatBatch {
            paths: vec![file_a.clone(), missing.clone()],
        },
        WorkerRequest::EntryName {
            path: file_a.clone(),
        },
        WorkerRequest::ServerSideCopy {
            source: file_a.clone(),
            destination: file_b.clone(),
        },
        WorkerRequest::RenameEntry {
            path: file_b.clone(),
            new_name: "c.txt".into(),
        },
        WorkerRequest::Mkdir {
            path: sub_dir.clone(),
        },
        WorkerRequest::ReadDir {
            path: dir_s.clone(),
        },
        WorkerRequest::ListStream {
            path: dir_s.clone(),
        },
        WorkerRequest::Properties {
            path: file_a.clone(),
        },
        WorkerRequest::RenameTo {
            source: file_c.clone(),
            destination: dir.join("d.txt").to_string_lossy().into_owned(),
        },
        WorkerRequest::Remove {
            path: dir.join("d.txt").to_string_lossy().into_owned(),
        },
        WorkerRequest::Stat { path: missing },
        WorkerRequest::Shutdown,
    ];

    let mut input = String::new();
    for req in &requests {
        input.push_str(&serde_json::to_string(req).expect("serialize request"));
        input.push('\n');
    }

    let mut output = Vec::new();
    worker::serve_stdio(Cursor::new(input.as_bytes()), &mut output, resolve_raw)
        .expect("serve_stdio");

    let responses: Vec<WorkerResponse> = String::from_utf8(output)
        .expect("utf8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse response"))
        .collect();

    assert!(matches!(responses[0], WorkerResponse::Pong));
    assert!(matches!(
        &responses[1],
        WorkerResponse::Capabilities { capabilities } if capabilities.is_local
    ));
    assert!(matches!(responses[2], WorkerResponse::String { .. }));
    assert!(matches!(responses[3], WorkerResponse::Ok));
    assert!(matches!(responses[4], WorkerResponse::Ok));
    assert!(matches!(
        &responses[5],
        WorkerResponse::DataChunk { data_b64 }
            if base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data_b64).unwrap() == b"worker-payload"
    ));
    assert!(matches!(responses[6], WorkerResponse::Eof));
    assert!(matches!(
        &responses[7],
        WorkerResponse::Stat { stat } if stat.size == 14
    ));
    assert!(matches!(
        &responses[8],
        WorkerResponse::StatBatch { results } if results.len() == 2
    ));
    assert!(matches!(
        &responses[9],
        WorkerResponse::String { value } if value == "a.txt"
    ));
    assert!(matches!(responses[10], WorkerResponse::Ok));
    assert!(matches!(responses[11], WorkerResponse::Ok));
    assert!(matches!(responses[12], WorkerResponse::Ok));
    assert!(matches!(responses[13], WorkerResponse::DirectoryView { .. }));
    assert!(matches!(responses[14], WorkerResponse::ListHeader { .. }));
    assert!(matches!(responses[15], WorkerResponse::ListBatch { .. }));
    assert!(matches!(responses[16], WorkerResponse::ListDone));
    assert!(matches!(responses[17], WorkerResponse::Properties { .. }));
    assert!(matches!(responses[18], WorkerResponse::Ok));
    assert!(matches!(responses[19], WorkerResponse::Ok));
    assert!(matches!(
        &responses[20],
        WorkerResponse::Error {
            error: FileSystemError::NotFound(_)
        }
    ));
    assert!(matches!(responses[21], WorkerResponse::Ok));

    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn worker_backend_kills_hung_cancelled_and_recovering_subprocesses() {
    let hung = WorkerBackend::new(WorkerConfig {
        program: PathBuf::from("/bin/sh"),
        extra_args: vec!["-c".into(), "sleep 30".into()],
        request_timeout: Duration::from_millis(120),
        list_timeout: Duration::from_millis(120),
        base_capabilities: Capabilities::remote_default(),
    });
    assert!(hung.capabilities().isolated_worker);

    let start = Instant::now();
    let err = hung.stat("mock://hung").expect_err("hung worker times out");
    assert!(matches!(err, FileSystemError::Io(ref msg) if msg.contains("timed out")));
    assert!(start.elapsed() < Duration::from_secs(2));

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        cancel_trigger.cancel();
    });
    let start_cancel = Instant::now();
    let err = hung
        .server_side_copy("mock://a", "mock://b", &cancel)
        .expect_err("cancelled worker call");
    assert!(matches!(err, FileSystemError::Cancelled(_)));
    assert!(start_cancel.elapsed() < Duration::from_secs(2));

    let crashing = WorkerBackend::new(WorkerConfig {
        program: PathBuf::from("/bin/sh"),
        extra_args: vec!["-c".into(), "exit 1".into()],
        request_timeout: Duration::from_millis(500),
        list_timeout: Duration::from_millis(500),
        base_capabilities: Capabilities::remote_default(),
    });
    let err1 = crashing.stat("mock://crash").expect_err("first crash");
    let err2 = crashing.stat("mock://crash").expect_err("respawn crash");
    assert!(matches!(err1, FileSystemError::Io(_)));
    assert!(matches!(err2, FileSystemError::Io(_)));
}

#[test]
fn worker_serve_stdio_handles_archive_search_password_sync_and_cache_invalidation() {
    let dir = temp_dir("dae-vfs-worker-archive-canary");
    let plain_zip = dir.join("plain.zip");
    {
        let file = fs::File::create(&plain_zip).expect("create plain zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("docs/report-2026.txt", zip::write::SimpleFileOptions::default())
            .expect("start entry");
        writer.write_all(b"annual report").expect("write entry");
        writer
            .start_file("docs/notes.md", zip::write::SimpleFileOptions::default())
            .expect("start entry");
        writer.write_all(b"misc").expect("write entry");
        writer.finish().expect("finish plain zip");
    }

    let enc_zip = dir.join("secret.zip");
    {
        let file = fs::File::create(&enc_zip).expect("create encrypted zip");
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .with_aes_encryption(zip::AesMode::Aes256, "secret");
        writer.start_file("vault.txt", opts).expect("start encrypted entry");
        writer.write_all(b"top-secret-bytes").expect("write encrypted entry");
        writer.finish().expect("finish encrypted zip");
    }

    let plain_url = format!("archive:{}!", plain_zip.to_string_lossy());
    let enc_target = enc_zip.to_string_lossy().into_owned();
    let enc_url = format!("archive:{enc_target}!");
    let enc_file_url = format!("archive:{enc_target}!/vault.txt");

    let requests = vec![
        WorkerRequest::Search {
            root: plain_url,
            query: "report".into(),
            filters: crate::fs::search::SearchFilters::default(),
        },
        WorkerRequest::InvalidateArchiveCache {
            target: plain_zip.to_string_lossy().into_owned(),
        },
        WorkerRequest::ReadDir {
            path: enc_url.clone(),
        },
        WorkerRequest::SetArchivePassword {
            target: enc_target.clone(),
            password: Some("wrong".into()),
        },
        WorkerRequest::ReadDir {
            path: enc_url.clone(),
        },
        WorkerRequest::SetArchivePassword {
            target: enc_target.clone(),
            password: Some("secret".into()),
        },
        WorkerRequest::ReadDir {
            path: enc_url.clone(),
        },
        WorkerRequest::ReadFile {
            path: enc_file_url,
            chunk_size: 4096,
        },
        WorkerRequest::SetArchivePassword {
            target: enc_target,
            password: None,
        },
        WorkerRequest::ReadDir { path: enc_url },
        WorkerRequest::Shutdown,
    ];

    let mut input = String::new();
    for req in &requests {
        input.push_str(&serde_json::to_string(req).expect("serialize request"));
        input.push('\n');
    }

    let mut output = Vec::new();
    worker::serve_stdio(Cursor::new(input.as_bytes()), &mut output, resolve_raw)
        .expect("serve_stdio");

    let responses: Vec<WorkerResponse> = String::from_utf8(output)
        .expect("utf8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse response"))
        .collect();

    assert!(matches!(
        &responses[0],
        WorkerResponse::SearchResponse { response }
            if response.entries.len() == 1 && response.entries[0].name == "report-2026.txt"
    ));
    assert!(matches!(responses[1], WorkerResponse::Ok));
    assert!(matches!(
        &responses[2],
        WorkerResponse::Error { error } if error.to_string().contains("fs.archive_encrypted")
    ));
    assert!(matches!(responses[3], WorkerResponse::Ok));
    assert!(matches!(
        &responses[4],
        WorkerResponse::Error { error } if error.to_string().contains("fs.archive_wrong_password")
    ));
    assert!(matches!(responses[5], WorkerResponse::Ok));
    assert!(matches!(
        &responses[6],
        WorkerResponse::DirectoryView { view }
            if view.entries.len() == 1 && view.entries[0].name == "vault.txt"
    ));
    assert!(matches!(
        &responses[7],
        WorkerResponse::DataChunk { data_b64 }
            if base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data_b64).unwrap() == b"top-secret-bytes"
    ));
    assert!(matches!(responses[8], WorkerResponse::Eof));
    assert!(matches!(responses[9], WorkerResponse::Ok));
    assert!(matches!(
        &responses[10],
        WorkerResponse::Error { error } if error.to_string().contains("fs.archive_encrypted")
    ));
    assert!(matches!(responses[11], WorkerResponse::Ok));

    let _ = fs::remove_dir_all(dir);
}
