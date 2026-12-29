//! Native S3 / Cloudflare R2 / MinIO object-storage backend (`s3://endpoint[:port]/bucket/key`).
//!
//! Uses pure-Rust AWS Signature Version 4 (`AWS4-HMAC-SHA256`) over `sha2` +
//! `reqwest` and parses `ListAllMyBucketsResult` / `ListBucketResult` XML via
//! `quick-xml` (no external AWS SDK download required).

use super::connections::{self, Protocol};
use super::error::FileSystemError;
use super::search::SearchFilters;
use super::types::{
    Breadcrumb, DirectoryEntry, DirectoryView, EntryKind, EntryStat, NewEntryKind, SearchEntry,
    SearchResponse, entry_sort_key,
};
use super::url::{EntryUrl, Scheme};
use super::vfs::{self, CancellationToken, Capabilities, FileSystemBackend, ListStreamHeader, ListStreamSink, SharedBackend};
use quick_xml::Reader;
use quick_xml::events::Event;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const METADATA_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_UPLOAD_BYTES: usize = 256 * 1024 * 1024;
const MAX_SEARCH_OBJECTS: usize = 2_000;
const MAX_SEARCH_RESULTS: usize = 200;

pub struct S3Backend {
    runtime: Arc<tokio::runtime::Runtime>,
    host: String,
    port: Option<u16>,
    access_key: String,
    secret_key: String,
    region: String,
    default_bucket: Option<String>,
    use_tls: bool,
    path_style: bool,
}

fn http_client() -> Result<reqwest::Client, FileSystemError> {
    use std::sync::LazyLock;
    static CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
        crate::tls::install_provider();
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|e| format!("Failed to initialize S3 HTTP client: {e}"))
    });
    match CLIENT.as_ref() {
        Ok(c) => Ok(c.clone()),
        Err(msg) => Err(FileSystemError::Io(msg.clone())),
    }
}

pub fn open_backend(url: &EntryUrl) -> Result<SharedBackend, FileSystemError> {
    let server = url.server().expect("an S3 path names a server");
    if let Some(existing) = connections::session_for(Protocol::S3, &server.host, server.port) {
        return Ok(existing);
    }
    let backend: SharedBackend = vfs::decorate_remote(
        url.scheme(),
        Arc::new(S3Backend::connect(&server.host, server.port)?),
    );
    connections::store_session(Protocol::S3, &server.host, server.port, Arc::clone(&backend));
    Ok(backend)
}

#[allow(clippy::too_many_arguments)]
pub fn test_backend(
    host: &str,
    port: Option<u16>,
    access_key: Option<&str>,
    secret_key: Option<&str>,
    region: Option<&str>,
    bucket: Option<&str>,
    use_tls: bool,
    path_style: bool,
) -> Result<(), FileSystemError> {
    let host = host.trim();
    if host.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "An S3 endpoint host is required".into(),
        ));
    }
    let backend = S3Backend::new(
        host,
        port,
        access_key.unwrap_or(""),
        secret_key.unwrap_or(""),
        region.filter(|r| !r.trim().is_empty()).unwrap_or("auto"),
        bucket
            .map(|b| b.trim().trim_matches('/').to_owned())
            .filter(|b| !b.is_empty()),
        use_tls,
        path_style,
    )?;
    if let Some(b) = backend.default_bucket.clone() {
        let authority = match port {
            Some(p) => format!("{host}:{p}"),
            None => host.to_owned(),
        };
        backend.read_dir(&format!("s3://{authority}/{b}")).map(|_| ())
    } else {
        backend.list_buckets().map(|_| ())
    }
}

impl S3Backend {
    pub fn connect(host: &str, port: Option<u16>) -> Result<Self, FileSystemError> {
        let (access_key, secret_key) = connections::resolve_credentials(Protocol::S3, host, port);
        let cfg = connections::resolve_s3_config(host, port);
        Self::new(
            host,
            port,
            access_key.as_deref().unwrap_or(""),
            secret_key.as_deref().unwrap_or(""),
            &cfg.region,
            cfg.bucket,
            cfg.use_tls,
            cfg.path_style,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        host: &str,
        port: Option<u16>,
        access_key: &str,
        secret_key: &str,
        region: &str,
        default_bucket: Option<String>,
        use_tls: bool,
        path_style: bool,
    ) -> Result<Self, FileSystemError> {
        let runtime = Arc::new(
            tokio::runtime::Runtime::new().map_err(|e| FileSystemError::Io(e.to_string()))?,
        );
        http_client()?;
        Ok(Self {
            runtime,
            host: host.trim().to_owned(),
            port,
            access_key: access_key.trim().to_owned(),
            secret_key: secret_key.trim().to_owned(),
            region: if region.trim().is_empty() {
                "auto".to_owned()
            } else {
                region.trim().to_owned()
            },
            default_bucket,
            use_tls,
            path_style,
        })
    }

    fn parse_url(path: &str) -> Result<EntryUrl, FileSystemError> {
        let url = EntryUrl::parse(path)?;
        if url.scheme() != Scheme::S3 {
            return Err(FileSystemError::InvalidInput(format!(
                "Not an S3 path: {path}"
            )));
        }
        Ok(url)
    }

    fn endpoint_url_and_host(
        &self,
        bucket: Option<&str>,
        key: &str,
        query: &[(&str, &str)],
    ) -> (String, String, String) {
        build_s3_url(
            self.use_tls,
            &self.host,
            self.port,
            self.path_style,
            bucket,
            key,
            query,
        )
    }

    fn send_signed(
        &self,
        method: reqwest::Method,
        bucket: Option<&str>,
        key: &str,
        query: &[(&str, &str)],
        payload: &[u8],
        extra_headers: &[(&str, &str)],
        timeout: Option<Duration>,
    ) -> Result<reqwest::Response, FileSystemError> {
        let (full_url, host_header, canonical_uri) =
            self.endpoint_url_and_host(bucket, key, query);
        let payload_hash = if self.use_tls && payload.is_empty() {
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned()
        } else if self.use_tls && method == reqwest::Method::PUT {
            "UNSIGNED-PAYLOAD".to_owned()
        } else {
            sha256_hex(payload)
        };
        let (amz_date, date_stamp) = current_amz_timestamps();
        let mut req = http_client()?.request(method.clone(), &full_url);
        if let Some(t) = timeout {
            req = req.timeout(t);
        }

        let mut headers_to_sign = vec![
            ("host".to_owned(), host_header.clone()),
            ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
            ("x-amz-date".to_owned(), amz_date.clone()),
        ];
        for (k, v) in extra_headers {
            headers_to_sign.push((k.to_ascii_lowercase(), (*v).to_owned()));
            req = req.header(*k, *v);
        }
        req = req
            .header("x-amz-content-sha256", &payload_hash)
            .header("x-amz-date", &amz_date);

        if !self.access_key.is_empty() && !self.secret_key.is_empty() {
            let auth = sign_sigv4(
                method.as_str(),
                &canonical_uri,
                query,
                &headers_to_sign,
                &payload_hash,
                &self.access_key,
                &self.secret_key,
                &self.region,
                "s3",
                &amz_date,
                &date_stamp,
            );
            req = req.header("Authorization", auth);
        }
        if !payload.is_empty() {
            req = req.body(payload.to_vec());
        }

        let resp = self
            .runtime
            .block_on(async { req.send().await })
            .map_err(|e| FileSystemError::Io(format!("S3 request failed: {e}")))?;
        Ok(resp)
    }

    fn expect_ok(
        &self,
        resp: reqwest::Response,
        context: &str,
    ) -> Result<reqwest::Response, FileSystemError> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = self
            .runtime
            .block_on(async { resp.text().await.unwrap_or_default() });
        Err(map_s3_status(status, context, &body))
    }

    fn list_buckets(&self) -> Result<Vec<(String, Option<u64>)>, FileSystemError> {
        let resp = self.send_signed(
            reqwest::Method::GET,
            None,
            "",
            &[],
            &[],
            &[],
            Some(METADATA_TIMEOUT),
        )?;
        if resp.status() == reqwest::StatusCode::FORBIDDEN
            && let Some(bucket) = &self.default_bucket
        {
            return Ok(vec![(bucket.clone(), None)]);
        }
        let resp = self.expect_ok(resp, &format!("s3://{}", self.host))?;
        let body = self
            .runtime
            .block_on(async { resp.text().await })
            .map_err(|e| FileSystemError::Io(e.to_string()))?;
        Ok(parse_list_buckets_xml(&body))
    }

    fn list_objects_v2(
        &self,
        bucket: &str,
        prefix: &str,
        delimiter: Option<&str>,
        max_keys: usize,
        continuation: Option<&str>,
    ) -> Result<ListObjectsPage, FileSystemError> {
        let max_keys_str = max_keys.to_string();
        let mut query = vec![("list-type", "2"), ("max-keys", max_keys_str.as_str())];
        if !prefix.is_empty() {
            query.push(("prefix", prefix));
        }
        if let Some(d) = delimiter {
            query.push(("delimiter", d));
        }
        if let Some(tok) = continuation {
            query.push(("continuation-token", tok));
        }
        let resp = self.send_signed(
            reqwest::Method::GET,
            Some(bucket),
            "",
            &query,
            &[],
            &[],
            Some(METADATA_TIMEOUT),
        )?;
        let resp = self.expect_ok(resp, &format!("s3://{}/{bucket}/{prefix}", self.host))?;
        let body = self
            .runtime
            .block_on(async { resp.text().await })
            .map_err(|e| FileSystemError::Io(e.to_string()))?;
        Ok(parse_list_objects_xml(&body))
    }

    fn head_object(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<Option<EntryStat>, FileSystemError> {
        let resp = self.send_signed(
            reqwest::Method::HEAD,
            Some(bucket),
            key,
            &[],
            &[],
            &[],
            Some(METADATA_TIMEOUT),
        )?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = self.expect_ok(resp, &format!("s3://{}/{bucket}/{key}", self.host))?;
        let size = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let modified_at = resp
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_http_date_ms);
        Ok(Some(EntryStat {
            kind: EntryKind::File,
            size,
            modified_at,
        }))
    }

    fn prefix_exists(&self, bucket: &str, prefix: &str) -> Result<bool, FileSystemError> {
        let page = self.list_objects_v2(bucket, prefix, Some("/"), 1, None)?;
        Ok(!page.objects.is_empty() || !page.prefixes.is_empty())
    }

    fn put_object(&self, bucket: &str, key: &str, data: &[u8]) -> Result<(), FileSystemError> {
        let resp = self.send_signed(
            reqwest::Method::PUT,
            Some(bucket),
            key,
            &[],
            data,
            &[],
            None,
        )?;
        self.expect_ok(resp, &format!("s3://{}/{bucket}/{key}", self.host))?;
        Ok(())
    }

    fn delete_object(&self, bucket: &str, key: &str) -> Result<(), FileSystemError> {
        let resp = self.send_signed(
            reqwest::Method::DELETE,
            Some(bucket),
            key,
            &[],
            &[],
            &[],
            Some(METADATA_TIMEOUT),
        )?;
        self.expect_ok(resp, &format!("s3://{}/{bucket}/{key}", self.host))?;
        Ok(())
    }

    fn copy_object(
        &self,
        src_bucket: &str,
        src_key: &str,
        dst_bucket: &str,
        dst_key: &str,
    ) -> Result<(), FileSystemError> {
        let copy_source = format!("/{src_bucket}/{}", encode_s3_key(src_key));
        let resp = self.send_signed(
            reqwest::Method::PUT,
            Some(dst_bucket),
            dst_key,
            &[],
            &[],
            &[("x-amz-copy-source", copy_source.as_str())],
            Some(METADATA_TIMEOUT),
        )?;
        self.expect_ok(resp, &format!("s3://{}/{dst_bucket}/{dst_key}", self.host))?;
        Ok(())
    }

    fn breadcrumbs(&self, url: &EntryUrl) -> Vec<Breadcrumb> {
        let server = url.server().expect("S3 URL has server");
        let root_path = format!("s3://{}", server.authority_text());
        let mut crumbs = vec![Breadcrumb {
            name: server.authority_text(),
            path: root_path.clone(),
        }];
        let mut current = root_path;
        for seg in url.segments() {
            current.push('/');
            current.push_str(seg);
            crumbs.push(Breadcrumb {
                name: seg.clone(),
                path: current.clone(),
            });
        }
        crumbs
    }
}

struct S3BufferedWriter {
    backend: S3BackendRef,
    bucket: String,
    key: String,
    buffer: Vec<u8>,
    flushed: bool,
}

#[derive(Clone)]
struct S3BackendRef {
    runtime: Arc<tokio::runtime::Runtime>,
    host: String,
    port: Option<u16>,
    access_key: String,
    secret_key: String,
    region: String,
    use_tls: bool,
    path_style: bool,
}

impl S3BackendRef {
    fn from_backend(b: &S3Backend) -> Self {
        Self {
            runtime: Arc::clone(&b.runtime),
            host: b.host.clone(),
            port: b.port,
            access_key: b.access_key.clone(),
            secret_key: b.secret_key.clone(),
            region: b.region.clone(),
            use_tls: b.use_tls,
            path_style: b.path_style,
        }
    }

    fn put(&self, bucket: &str, key: &str, data: &[u8]) -> io::Result<()> {
        let temp = S3Backend {
            runtime: Arc::clone(&self.runtime),
            host: self.host.clone(),
            port: self.port,
            access_key: self.access_key.clone(),
            secret_key: self.secret_key.clone(),
            region: self.region.clone(),
            default_bucket: None,
            use_tls: self.use_tls,
            path_style: self.path_style,
        };
        temp.put_object(bucket, key, data)
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

impl Write for S3BufferedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.buffer.len().saturating_add(buf.len()) > MAX_UPLOAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "S3 upload exceeds 256 MiB in-memory limit",
            ));
        }
        self.buffer.extend_from_slice(buf);
        self.flushed = false;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.flushed {
            self.backend.put(&self.bucket, &self.key, &self.buffer)?;
            self.flushed = true;
        }
        Ok(())
    }
}

impl Drop for S3BufferedWriter {
    fn drop(&mut self) {
        if !self.flushed {
            let _ = self.backend.put(&self.bucket, &self.key, &self.buffer);
        }
    }
}

struct S3BodyReader {
    runtime: Arc<tokio::runtime::Runtime>,
    response: Option<reqwest::Response>,
}

impl Read for S3BodyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(resp) = self.response.as_mut() else {
            return Ok(0);
        };
        let chunk = self
            .runtime
            .block_on(async { resp.chunk().await })
            .map_err(|e| io::Error::other(e.to_string()))?;
        let Some(bytes) = chunk else {
            self.response = None;
            return Ok(0);
        };
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        // Any bytes beyond `buf.len()` shouldn't be silently dropped; wrap
        // via cursor if ever needed in practice (reqwest yields chunks).
        Ok(n)
    }
}

struct S3CursorReader {
    runtime: Arc<tokio::runtime::Runtime>,
    response: Option<reqwest::Response>,
    pending: Vec<u8>,
    offset: usize,
}

impl Read for S3CursorReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.offset < self.pending.len() {
            let n = (self.pending.len() - self.offset).min(buf.len());
            buf[..n].copy_from_slice(&self.pending[self.offset..self.offset + n]);
            self.offset += n;
            return Ok(n);
        }
        self.pending.clear();
        self.offset = 0;
        let Some(resp) = self.response.as_mut() else {
            return Ok(0);
        };
        let chunk = self
            .runtime
            .block_on(async { resp.chunk().await })
            .map_err(|e| io::Error::other(e.to_string()))?;
        let Some(bytes) = chunk else {
            self.response = None;
            return Ok(0);
        };
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        if n < bytes.len() {
            self.pending.extend_from_slice(&bytes[n..]);
        }
        Ok(n)
    }
}

#[allow(dead_code)]
fn _keep_body_reader_unused(_: S3BodyReader) {}

impl FileSystemBackend for S3Backend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            server_side_copy: true,
            stream_list: true,
            ..Capabilities::remote_default()
        }
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let url = Self::parse_url(path)?;
        if !sink.on_header(ListStreamHeader {
            path: url.to_string(),
            breadcrumbs: self.breadcrumbs(&url),
        }) {
            return Ok(());
        }
        let segs = url.segments();
        if segs.is_empty() {
            cancel.check()?;
            let mut entries = Vec::new();
            for (name, created_ms) in self.list_buckets()? {
                entries.push(DirectoryEntry {
                    path: url.join(&name).to_string(),
                    name,
                    kind: EntryKind::Directory,
                    modified_at: created_ms,
                    created_at: created_ms,
                    created_fallback: false,
                    size: None,
                    hidden: false,
                    read_only: false,
                    broken_link: None,
                    attributes: 0,
                });
            }
            if !entries.is_empty() {
                let _ = sink.on_batch(entries);
            }
            return Ok(());
        }

        let bucket = &segs[0];
        let prefix = if segs.len() > 1 {
            format!("{}/", segs[1..].join("/"))
        } else {
            String::new()
        };
        let mut token: Option<String> = None;
        let mut seen_dirs = HashSet::new();
        loop {
            cancel.check()?;
            let page =
                self.list_objects_v2(bucket, &prefix, Some("/"), 1000, token.as_deref())?;
            let mut batch = Vec::with_capacity(page.prefixes.len() + page.objects.len());
            for cp in page.prefixes {
                let trimmed = cp.trim_end_matches('/');
                let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
                if name.is_empty() || !seen_dirs.insert(name.to_owned()) {
                    continue;
                }
                batch.push(DirectoryEntry {
                    path: url.join(name).to_string(),
                    name: name.to_owned(),
                    kind: EntryKind::Directory,
                    modified_at: None,
                    created_at: None,
                    created_fallback: false,
                    size: None,
                    hidden: name.starts_with('.'),
                    read_only: false,
                    broken_link: None,
                    attributes: 0,
                });
            }
            for obj in page.objects {
                if obj.key == prefix || obj.key.ends_with('/') {
                    continue;
                }
                let name = obj
                    .key
                    .strip_prefix(&prefix)
                    .unwrap_or(&obj.key)
                    .trim_end_matches('/');
                if name.is_empty() || name.contains('/') {
                    continue;
                }
                batch.push(DirectoryEntry {
                    path: url.join(name).to_string(),
                    name: name.to_owned(),
                    kind: EntryKind::File,
                    modified_at: obj.last_modified_ms,
                    created_at: None,
                    created_fallback: false,
                    size: Some(obj.size),
                    hidden: name.starts_with('.'),
                    read_only: false,
                    broken_link: None,
                    attributes: 0,
                });
            }
            if !batch.is_empty() && !sink.on_batch(batch) {
                return Ok(());
            }
            if page.is_truncated && page.next_token.is_some() {
                token = page.next_token;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        let mut entries = Vec::new();

        if segs.is_empty() {
            for (name, created_ms) in self.list_buckets()? {
                entries.push(DirectoryEntry {
                    path: url.join(&name).to_string(),
                    name,
                    kind: EntryKind::Directory,
                    modified_at: created_ms,
                    created_at: created_ms,
                    created_fallback: false,
                    size: None,
                    hidden: false,
                    read_only: false,
                    broken_link: None,
                    attributes: 0,
                });
            }
        } else {
            let bucket = &segs[0];
            let prefix = if segs.len() > 1 {
                format!("{}/", segs[1..].join("/"))
            } else {
                String::new()
            };
            let mut token: Option<String> = None;
            let mut seen_dirs = HashSet::new();
            loop {
                let page =
                    self.list_objects_v2(bucket, &prefix, Some("/"), 1000, token.as_deref())?;
                for cp in page.prefixes {
                    let trimmed = cp.trim_end_matches('/');
                    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
                    if name.is_empty() || !seen_dirs.insert(name.to_owned()) {
                        continue;
                    }
                    entries.push(DirectoryEntry {
                        path: url.join(name).to_string(),
                        name: name.to_owned(),
                        kind: EntryKind::Directory,
                        modified_at: None,
                        created_at: None,
                        created_fallback: false,
                        size: None,
                        hidden: name.starts_with('.'),
                        read_only: false,
                        broken_link: None,
                        attributes: 0,
                    });
                }
                for obj in page.objects {
                    if obj.key == prefix || obj.key.ends_with('/') {
                        continue;
                    }
                    let name = obj
                        .key
                        .strip_prefix(&prefix)
                        .unwrap_or(&obj.key)
                        .trim_end_matches('/');
                    if name.is_empty() || name.contains('/') {
                        continue;
                    }
                    entries.push(DirectoryEntry {
                        path: url.join(name).to_string(),
                        name: name.to_owned(),
                        kind: EntryKind::File,
                        modified_at: obj.last_modified_ms,
                        created_at: None,
                        created_fallback: false,
                        size: Some(obj.size),
                        hidden: name.starts_with('.'),
                        read_only: false,
                        broken_link: None,
                        attributes: 0,
                    });
                }
                if page.is_truncated && page.next_token.is_some() {
                    token = page.next_token;
                } else {
                    break;
                }
            }
        }

        entries.sort_by_cached_key(entry_sort_key);
        Ok(DirectoryView {
            path: url.to_string(),
            breadcrumbs: self.breadcrumbs(&url),
            entries,
            stream_id: None,
        })
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let url = Self::parse_url(root)?;
        let segs = url.segments();
        if segs.is_empty() {
            return super::search::search_vfs_tree(self, root, query, filters, is_current);
        }
        let bucket = &segs[0];
        let base_prefix = if segs.len() > 1 {
            format!("{}/", segs[1..].join("/"))
        } else {
            String::new()
        };
        let parsed = super::search_query::SearchQuery::parse(query);
        if parsed.has_syntax && parsed.is_empty() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let folded = query.to_lowercase();
        let delimiter = if filters.max_depth == Some(1) {
            Some("/")
        } else {
            None
        };
        let mut token: Option<String> = None;
        let mut scanned = 0usize;
        let mut candidates = Vec::new();
        let mut truncated = false;

        loop {
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            let page =
                self.list_objects_v2(bucket, &base_prefix, delimiter, 1000, token.as_deref())?;
            for cp in page.prefixes {
                let rel = cp
                    .strip_prefix(&base_prefix)
                    .unwrap_or(&cp)
                    .trim_end_matches('/');
                let name = rel.rsplit('/').next().unwrap_or(rel);
                if name.is_empty() {
                    continue;
                }
                let mut full_segs = vec![bucket.clone()];
                full_segs.extend(cp.trim_end_matches('/').split('/').map(str::to_owned));
                let full_path = url.with_segments(full_segs).to_string();
                let matched = if parsed.has_syntax {
                    parsed.matches(
                        &super::search_query::SearchCandidate {
                            name,
                            path: &full_path,
                            relative_path: rel,
                            is_dir: true,
                            size: None,
                            modified_at: None,
                        },
                        None,
                    )
                } else {
                    name.to_lowercase().contains(&folded)
                };
                if matched {
                    let hit = SearchEntry {
                        name: name.to_owned(),
                        path: full_path,
                        relative_path: rel.to_owned(),
                        kind: EntryKind::Directory,
                        modified_at: None,
                        size: None,
                        hidden: name.starts_with('.'),
                        read_only: false,
                    };
                    if filters.keeps(&hit) {
                        candidates.push(hit);
                    }
                }
            }
            for obj in page.objects {
                scanned += 1;
                if scanned > MAX_SEARCH_OBJECTS {
                    truncated = true;
                    break;
                }
                if obj.key == base_prefix || obj.key.ends_with('/') {
                    continue;
                }
                let rel = obj.key.strip_prefix(&base_prefix).unwrap_or(&obj.key);
                if let Some(max_depth) = filters.max_depth {
                    let depth = rel.split('/').count();
                    if depth > max_depth {
                        continue;
                    }
                }
                let name = rel.rsplit('/').next().unwrap_or(rel);
                let mut full_segs = vec![bucket.clone()];
                full_segs.extend(obj.key.split('/').map(str::to_owned));
                let full_path = url.with_segments(full_segs).to_string();
                let matched = if parsed.has_syntax {
                    parsed.matches(
                        &super::search_query::SearchCandidate {
                            name,
                            path: &full_path,
                            relative_path: rel,
                            is_dir: false,
                            size: Some(obj.size),
                            modified_at: obj.last_modified_ms,
                        },
                        None,
                    )
                } else {
                    name.to_lowercase().contains(&folded)
                };
                if matched {
                    let hit = SearchEntry {
                        name: name.to_owned(),
                        path: full_path,
                        relative_path: rel.to_owned(),
                        kind: EntryKind::File,
                        modified_at: obj.last_modified_ms,
                        size: Some(obj.size),
                        hidden: name.starts_with('.'),
                        read_only: false,
                    };
                    if filters.keeps(&hit) {
                        candidates.push(hit);
                    }
                }
            }
            if truncated || !page.is_truncated || page.next_token.is_none() {
                break;
            }
            token = page.next_token;
        }

        truncated |= candidates.len() > MAX_SEARCH_RESULTS;
        let entries = if parsed.has_syntax {
            super::local::search::rank_and_truncate_needles(candidates, &parsed.ranking_needles())
        } else {
            super::local::search::rank_and_truncate(candidates, &folded)
        };
        Ok(SearchResponse { entries, truncated })
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        super::local::validate_entry_name(name)?;
        let url = Self::parse_url(directory)?;
        let target = url.join(name);
        let segs = target.segments();
        if segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(
                "Select a bucket before creating files or folders".into(),
            ));
        }
        let bucket = &segs[0];
        let key = segs[1..].join("/");
        match kind {
            NewEntryKind::File => {
                self.put_object(bucket, &key, &[])?;
            }
            NewEntryKind::Directory => {
                self.put_object(bucket, &format!("{key}/"), &[])?;
            }
        }
        Ok(target.to_string())
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        super::local::validate_entry_name(new_name)?;
        let url = Self::parse_url(path)?;
        let (parent, _) = url.pop().ok_or_else(|| {
            FileSystemError::InvalidInput("The S3 root cannot be renamed".into())
        })?;
        let dst = parent.join(new_name);
        self.rename_to(&url.to_string(), &dst.to_string())
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        if segs.is_empty() {
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        let bucket = &segs[0];
        if segs.len() == 1 {
            let resp = self.send_signed(
                reqwest::Method::HEAD,
                Some(bucket),
                "",
                &[],
                &[],
                &[],
                Some(METADATA_TIMEOUT),
            )?;
            self.expect_ok(resp, path)?;
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        let key = segs[1..].join("/");
        if let Some(stat) = self.head_object(bucket, &key)? {
            return Ok(stat);
        }
        if self.prefix_exists(bucket, &format!("{key}/"))? {
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        Err(FileSystemError::NotFound(path.to_owned()))
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        if segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(
                "Creating buckets is not supported here".into(),
            ));
        }
        let bucket = &segs[0];
        let key = format!("{}/", segs[1..].join("/"));
        self.put_object(bucket, &key, &[])
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        if segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(format!(
                "Cannot read S3 directory: {path}"
            )));
        }
        let bucket = &segs[0];
        let key = segs[1..].join("/");
        let resp = self.send_signed(reqwest::Method::GET, Some(bucket), &key, &[], &[], &[], None)?;
        let resp = self.expect_ok(resp, path)?;
        Ok(Box::new(S3CursorReader {
            runtime: Arc::clone(&self.runtime),
            response: Some(resp),
            pending: Vec::new(),
            offset: 0,
        }))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        if segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(format!(
                "Cannot write to S3 root or bucket: {path}"
            )));
        }
        Ok(Box::new(S3BufferedWriter {
            backend: S3BackendRef::from_backend(self),
            bucket: segs[0].clone(),
            key: segs[1..].join("/"),
            buffer: Vec::new(),
            flushed: false,
        }))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        let url = Self::parse_url(path)?;
        let segs = url.segments();
        if segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(
                "Deleting buckets is not supported here".into(),
            ));
        }
        let bucket = &segs[0];
        let key = segs[1..].join("/");
        if self.head_object(bucket, &key)?.is_some() {
            return self.delete_object(bucket, &key);
        }
        // Best-effort folder marker deletion.
        self.delete_object(bucket, &format!("{key}/"))
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        let src = Self::parse_url(source)?;
        let dst = Self::parse_url(destination)?;
        let s_segs = src.segments();
        let d_segs = dst.segments();
        if s_segs.len() < 2 || d_segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(
                "Cannot move S3 buckets".into(),
            ));
        }
        let src_key = s_segs[1..].join("/");
        let dst_key = d_segs[1..].join("/");
        self.copy_object(&s_segs[0], &src_key, &d_segs[0], &dst_key)?;
        self.delete_object(&s_segs[0], &src_key)
    }
    fn server_side_copy(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancellationToken,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let src = Self::parse_url(source)?;
        let dst = Self::parse_url(destination)?;
        let s_segs = src.segments();
        let d_segs = dst.segments();
        if s_segs.len() < 2 || d_segs.len() < 2 {
            return Err(FileSystemError::InvalidInput(
                "Cannot copy S3 buckets".into(),
            ));
        }
        let src_key = s_segs[1..].join("/");
        let dst_key = d_segs[1..].join("/");
        self.copy_object(&s_segs[0], &src_key, &d_segs[0], &dst_key)
    }
}

// ---------------------------------------------------------------------------
// URL building, AWS SigV4 signing, XML parsing & timestamps
// ---------------------------------------------------------------------------

fn map_s3_status(status: reqwest::StatusCode, context: &str, body: &str) -> FileSystemError {
    let hint = extract_xml_tag(body, "Message")
        .or_else(|| extract_xml_tag(body, "Code"))
        .unwrap_or_default();
    let msg = if hint.is_empty() {
        format!("S3 {status} for {context}")
    } else {
        format!("S3 {status} for {context}: {hint}")
    };
    match status {
        reqwest::StatusCode::NOT_FOUND => FileSystemError::NotFound(msg),
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            FileSystemError::PermissionDenied(msg)
        }
        _ => FileSystemError::Io(msg),
    }
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut inside = false;
    let mut buf = Vec::new();
    let mut out = String::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.local_name().as_ref() == tag => {
                inside = true;
                out.clear();
            }
            Ok(Event::Text(t)) if inside => out.push_str(&t),
            Ok(Event::End(e)) if e.local_name().as_ref() == tag => {
                return (!out.trim().is_empty()).then(|| out.trim().to_owned());
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

fn encode_uri_component(s: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && b == b'/');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_s3_key(key: &str) -> String {
    encode_uri_component(key, false)
}

fn build_s3_url(
    use_tls: bool,
    host: &str,
    port: Option<u16>,
    path_style: bool,
    bucket: Option<&str>,
    key: &str,
    query: &[(&str, &str)],
) -> (String, String, String) {
    let scheme = if use_tls { "https" } else { "http" };
    let default_port = if use_tls { 443 } else { 80 };
    let port_suffix = match port {
        Some(p) if p != default_port => format!(":{p}"),
        _ => String::new(),
    };
    let (host_header, canonical_uri) = match bucket {
        Some(b) if !path_style && !host.starts_with('[') => {
            let h = format!("{b}.{host}{port_suffix}");
            let uri = if key.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}", encode_s3_key(key))
            };
            (h, uri)
        }
        Some(b) => {
            let h = format!("{host}{port_suffix}");
            let uri = if key.is_empty() {
                format!("/{}/", encode_uri_component(b, true))
            } else {
                format!("/{}/{}", encode_uri_component(b, true), encode_s3_key(key))
            };
            (h, uri)
        }
        None => (format!("{host}{port_suffix}"), "/".to_owned()),
    };

    let qs = canonical_query_string(query);
    let url = if qs.is_empty() {
        format!("{scheme}://{host_header}{canonical_uri}")
    } else {
        format!("{scheme}://{host_header}{canonical_uri}?{qs}")
    };
    (url, host_header, canonical_uri)
}

fn canonical_query_string(query: &[(&str, &str)]) -> String {
    if query.is_empty() {
        return String::new();
    }
    let mut encoded: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (encode_uri_component(k, true), encode_uri_component(v, true)))
        .collect();
    encoded.sort();
    encoded
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex_lower(&digest)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Pure-Rust RFC 2104 HMAC-SHA256 (zero additional crate dependencies).
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

#[allow(clippy::too_many_arguments)]
fn sign_sigv4(
    method: &str,
    canonical_uri: &str,
    query: &[(&str, &str)],
    headers: &[(String, String)],
    payload_hash: &str,
    access_key: &str,
    secret_key: &str,
    region: &str,
    service: &str,
    amz_date: &str,
    date_stamp: &str,
) -> String {
    let mut sorted = headers.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers = sorted
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect::<String>();
    let signed_headers = sorted
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical_qs = canonical_query_string(query);
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_qs}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let k_secret = format!("AWS4{secret_key}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    )
}

fn current_amz_timestamps() -> (String, String) {
    let dt = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .datetime();
    let date = format!("{:04}{:02}{:02}", dt.year(), dt.month(), dt.day());
    let amz = format!(
        "{date}T{:02}{:02}{:02}Z",
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    (amz, date)
}

fn parse_iso8601_ms(text: &str) -> Option<u64> {
    let ts: jiff::Timestamp = text.trim().parse().ok()?;
    let ms = ts.as_millisecond();
    (ms >= 0).then_some(ms as u64)
}

fn parse_http_date_ms(text: &str) -> Option<u64> {
    jiff::fmt::rfc2822::parse(text.trim())
        .ok()
        .and_then(|zdt| {
            let ms = zdt.timestamp().as_millisecond();
            (ms >= 0).then_some(ms as u64)
        })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct S3ObjectItem {
    key: String,
    size: u64,
    last_modified_ms: Option<u64>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ListObjectsPage {
    prefixes: Vec<String>,
    objects: Vec<S3ObjectItem>,
    is_truncated: bool,
    next_token: Option<String>,
}

fn parse_list_buckets_xml(xml: &str) -> Vec<(String, Option<u64>)> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut in_bucket = false;
    let mut tag = String::new();
    let mut name = String::new();
    let mut created = String::new();
    let mut out = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let l = e.local_name();
                if l.as_ref() == "Bucket" {
                    in_bucket = true;
                    name.clear();
                    created.clear();
                } else if in_bucket {
                    tag = l.as_ref().to_owned();
                }
            }
            Ok(Event::Text(t)) if in_bucket => match tag.as_str() {
                "Name" => name.push_str(&t),
                "CreationDate" => created.push_str(&t),
                _ => {}
            },
            Ok(Event::End(e)) => {
                let l = e.local_name();
                if l.as_ref() == "Bucket" && in_bucket {
                    if !name.trim().is_empty() {
                        out.push((name.trim().to_owned(), parse_iso8601_ms(&created)));
                    }
                    in_bucket = false;
                } else {
                    tag.clear();
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn parse_list_objects_xml(xml: &str) -> ListObjectsPage {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut page = ListObjectsPage::default();
    let mut in_contents = false;
    let mut in_cp = false;
    let mut tag = String::new();
    let mut cur = S3ObjectItem::default();
    let mut text_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let l = e.local_name();
                match l.as_ref() {
                    "Contents" => {
                        in_contents = true;
                        cur = S3ObjectItem::default();
                    }
                    "CommonPrefixes" => in_cp = true,
                    other => {
                        tag = other.to_owned();
                        text_buf.clear();
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if !tag.is_empty() {
                    text_buf.push_str(&t);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if !tag.is_empty() {
                    match r.xml10_content().as_ref() {
                        "amp" => text_buf.push('&'),
                        "lt" => text_buf.push('<'),
                        "gt" => text_buf.push('>'),
                        "quot" => text_buf.push('"'),
                        "apos" => text_buf.push('\''),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let l = e.local_name();
                match l.as_ref() {
                    "Contents" => {
                        if !cur.key.is_empty() {
                            page.objects.push(std::mem::take(&mut cur));
                        }
                        in_contents = false;
                    }
                    "CommonPrefixes" => in_cp = false,
                    "Key" if in_contents => cur.key = text_buf.trim().to_owned(),
                    "Size" if in_contents => cur.size = text_buf.trim().parse().unwrap_or(0),
                    "LastModified" if in_contents => {
                        cur.last_modified_ms = parse_iso8601_ms(&text_buf)
                    }
                    "Prefix" if in_cp => {
                        let p = text_buf.trim();
                        if !p.is_empty() {
                            page.prefixes.push(p.to_owned());
                        }
                    }
                    "IsTruncated" => page.is_truncated = text_buf.trim() == "true",
                    "NextContinuationToken" => {
                        let t = text_buf.trim();
                        if !t.is_empty() {
                            page.next_token = Some(t.to_owned());
                        }
                    }
                    _ => {}
                }
                tag.clear();
                text_buf.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigv4_matches_aws_official_get_example() {
        let auth = sign_sigv4(
            "GET",
            "/test.txt",
            &[],
            &[
                ("host".to_owned(), "examplebucket.s3.amazonaws.com".to_owned()),
                ("range".to_owned(), "bytes=0-9".to_owned()),
                (
                    "x-amz-content-sha256".to_owned(),
                    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
                ),
                ("x-amz-date".to_owned(), "20130524T000000Z".to_owned()),
            ],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "us-east-1",
            "s3",
            "20130524T000000Z",
            "20130524",
        );
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn builds_path_style_and_virtual_hosted_urls() {
        let (u1, h1, uri1) = build_s3_url(
            true,
            "minio.local",
            Some(9000),
            true,
            Some("photos"),
            "2026/cat pic.png",
            &[("list-type", "2")],
        );
        assert_eq!(h1, "minio.local:9000");
        assert_eq!(uri1, "/photos/2026/cat%20pic.png");
        assert_eq!(u1, "https://minio.local:9000/photos/2026/cat%20pic.png?list-type=2");

        let (u2, h2, uri2) = build_s3_url(
            true,
            "s3.amazonaws.com",
            None,
            false,
            Some("my-bucket"),
            "a.txt",
            &[],
        );
        assert_eq!(h2, "my-bucket.s3.amazonaws.com");
        assert_eq!(uri2, "/a.txt");
        assert_eq!(u2, "https://my-bucket.s3.amazonaws.com/a.txt");
    }

    #[test]
    fn parses_list_buckets_and_list_objects_xml() {
        let buckets_xml = r#"<ListAllMyBucketsResult>
            <Buckets>
              <Bucket><Name>media</Name><CreationDate>2026-01-02T03:04:05.000Z</CreationDate></Bucket>
            </Buckets>
        </ListAllMyBucketsResult>"#;
        let buckets = parse_list_buckets_xml(buckets_xml);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].0, "media");
        assert!(buckets[0].1.is_some());

        let objs_xml = r#"<ListBucketResult>
            <CommonPrefixes><Prefix>docs/</Prefix></CommonPrefixes>
            <Contents>
              <Key>docs/a&amp;b.txt</Key>
              <LastModified>2026-06-01T12:00:00.000Z</LastModified>
              <Size>512</Size>
            </Contents>
            <IsTruncated>true</IsTruncated>
            <NextContinuationToken>tok123</NextContinuationToken>
        </ListBucketResult>"#;
        let page = parse_list_objects_xml(objs_xml);
        assert_eq!(page.prefixes, vec!["docs/"]);
        assert_eq!(page.objects.len(), 1);
        assert_eq!(page.objects[0].key, "docs/a&b.txt");
        assert_eq!(page.objects[0].size, 512);
        assert!(page.is_truncated);
        assert_eq!(page.next_token.as_deref(), Some("tok123"));
    }
}
