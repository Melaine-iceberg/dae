//! The SFTP backend: one `SftpBackend` per server, reached through
//! `sftp://host[:port]/abs/path` URLs. Tree-shaped transfers are served by
//! the generic engine in `transfer.rs`; this module implements the
//! single-server primitives, mirroring the SMB backend.
//!
//! Auth tries SSH agent, default `~/.ssh` private keys, and password
//! (depending on whether a password was supplied); the username falls back to
//! the local account name when the connection store has none. Host keys are
//! verified against the user's OpenSSH `known_hosts` file and recorded on
//! first contact — see [`super::known_hosts`] for the policy and its limits.

use super::connections::{self, Protocol};
use super::error::FileSystemError;
use super::known_hosts::{HostKeyVerdict, verify_host_key};
use super::types::{
    Breadcrumb, DirectoryEntry, DirectoryView, EntryKind, EntryStat, FileProperties, NewEntryKind,
    PlatformProperties, PropertyChanges, UnixProperties, entry_sort_key,
};
use super::url::{EntryUrl, Scheme, Server};
use super::vfs::{self, Capabilities, FileSystemBackend, SharedBackend};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File as SftpFile;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const DEFAULT_PORT: u16 = 22;
/// Per-request response timeout; transfers of large files issue many small
/// requests, so this only bounds each one, not the whole stream.
const SESSION_TIMEOUT_SECS: u64 = 30;
const READ_CHUNK: usize = 256 * 1024;

pub struct SftpBackend {
    runtime: Arc<tokio::runtime::Runtime>,
    /// All `SftpSession` methods take `&self` (requests are multiplexed over
    /// one channel), so unlike SMB no session lock is needed.
    sftp: SftpSession,
}

/// Verifies the server's host key against the user's OpenSSH `known_hosts`
/// file, recording it on first contact (trust on first use) and refusing a key
/// that changed since. See [`super::known_hosts`] for why that file and what
/// the policy cannot protect against.
///
/// A `russh` handler can only answer the handshake with yes/no, and `Ok(false)`
/// surfaces as a generic "unknown key" abort. The refusal's real sentence —
/// which fingerprints disagreed, and how to replace the line — is therefore
/// left in `refusal` for [`connect_session`] to report.
struct KnownHostsHandler {
    host: String,
    port: u16,
    refusal: Arc<Mutex<Option<String>>>,
    /// Test seam: the file to verify against instead of the user's
    /// `~/.ssh/known_hosts`. `None` everywhere outside tests.
    #[cfg(test)]
    known_hosts_path: Option<std::path::PathBuf>,
}

impl KnownHostsHandler {
    /// Anything that is not a clean match refuses the handshake and records
    /// why, so [`connect_session`] can report the actual sentence rather than
    /// russh's generic abort.
    fn accept(&mut self, key: &russh::keys::PublicKey, certificate: bool) -> bool {
        // Synchronous I/O on a runtime worker, deliberately: this is one read
        // (and at most one append) of a file measured in kilobytes, once per
        // connection, and the handshake has nothing else to do until it
        // answers. A `spawn_blocking` hop would only add a task for it.
        #[cfg(test)]
        let verdict = match &self.known_hosts_path {
            Some(path) => super::known_hosts::verify_host_key_at(path, &self.host, self.port, key),
            None => verify_host_key(&self.host, self.port, key),
        };
        #[cfg(not(test))]
        let verdict = verify_host_key(&self.host, self.port, key);

        match verdict {
            Ok(HostKeyVerdict::Known) => {
                if certificate {
                    log::info!(
                        "{}:{} presented a host certificate; its key matches the recorded one (the signing CA was not consulted)",
                        self.host,
                        self.port
                    );
                }
                true
            }
            Ok(HostKeyVerdict::Learned) => {
                log::info!(
                    "Trusted the host key of {}:{} on first contact ({}{})",
                    self.host,
                    self.port,
                    key.fingerprint(russh::keys::HashAlg::Sha256),
                    if certificate {
                        ", presented as a certificate; the signing CA was not consulted"
                    } else {
                        ""
                    }
                );
                true
            }
            Err(reason) => {
                if let Ok(mut slot) = self.refusal.lock() {
                    *slot = Some(reason);
                }
                false
            }
        }
    }
}

impl russh::client::Handler for KnownHostsHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // A host *certificate* is pinned by its underlying key: the CA that
        // signed it is not consulted (we have no `@cert-authority` support),
        // so a renewed certificate for the same key keeps working while a
        // different key is refused like any other change.
        let certificate = server_public_key.certificate().is_some();
        Ok(self.accept(&server_public_key.public_key(), certificate))
    }
}

/// The absolute path on the remote server: `/` at the server root, `/`
/// followed by the joined segments beneath it. An empty segment list is
/// the server root, which is the user's home on chrooted servers.
fn remote(url: &EntryUrl) -> String {
    if url.segments().is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", url.segments().join("/"))
    }
}

/// Opens (or reuses) the session for a parsed `sftp://…` URL and returns it
/// as a backend. Called by `vfs::resolve`.
pub fn open_backend(url: &EntryUrl) -> Result<SharedBackend, FileSystemError> {
    if url.scheme() != Scheme::Sftp {
        return Err(FileSystemError::InvalidInput(format!(
            "Not an SFTP path: {url}"
        )));
    }
    let Some(server) = url.server() else {
        return Err(FileSystemError::InvalidInput(format!(
            "Not an SFTP path: {url}"
        )));
    };

    if let Some(existing) = connections::session_for(Protocol::Sftp, &server.host, server.port) {
        return Ok(existing);
    }

    let backend: SharedBackend =
        vfs::decorate_remote(url.scheme(), Arc::new(SftpBackend::connect(server)?));
    connections::store_session(Protocol::Sftp, &server.host, server.port, backend.clone());
    Ok(backend)
}

impl SftpBackend {
    /// Connects using the URL's username hint when it has one, then the
    /// connection store; SFTP has no anonymous mode, so the username falls
    /// back to the local account name.
    pub fn connect(server: &Server) -> Result<Self, FileSystemError> {
        let (stored_user, password, identity_file) =
            connections::resolve_sftp_credentials(&server.host, server.port);
        Self::connect_with(
            &server.host,
            server.port,
            server.username.as_deref().or(stored_user.as_deref()),
            password.as_deref(),
            identity_file.as_deref(),
        )
    }

    pub fn connect_with(
        host: &str,
        port: Option<u16>,
        username: Option<&str>,
        password: Option<&str>,
        identity_file: Option<&str>,
    ) -> Result<Self, FileSystemError> {
        let port = port.unwrap_or(DEFAULT_PORT);
        let username = username
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .or_else(local_user_name)
            .ok_or_else(|| {
                FileSystemError::InvalidInput(
                    "An SFTP account is required. Add one in the connect dialog and try again."
                        .into(),
                )
            })?;

        let runtime = Arc::new(
            tokio::runtime::Runtime::new()
                .map_err(|error| FileSystemError::Io(error.to_string()))?,
        );

        let sftp = runtime.block_on(connect_session(
            host,
            port,
            &username,
            password.filter(|value| !value.is_empty()),
            identity_file.map(str::trim).filter(|value| !value.is_empty()),
        ))?;
        sftp.set_timeout(SESSION_TIMEOUT_SECS);

        Ok(Self { runtime, sftp })
    }

    fn read_dir_entries(&self, parsed: &EntryUrl) -> Result<Vec<DirectoryEntry>, FileSystemError> {
        let read_dir = self
            .runtime
            .block_on(self.sftp.read_dir(remote(parsed)))
            .map_err(map_sftp_error)?;

        let entries = read_dir
            .filter(|entry| {
                let name = entry.file_name();
                name != "." && name != ".."
            })
            .map(|entry| {
                let attrs = entry.metadata();
                let kind = kind_of(&attrs);
                let name = entry.file_name();
                DirectoryEntry {
                    name: name.clone(),
                    path: parsed.join(&name).to_string(),
                    kind,
                    modified_at: modified_millis(&attrs),
                    // SFTP v3 exposes no birth time.
                    created_at: None,
                    created_fallback: false,
                    size: (kind == EntryKind::File).then(|| attrs.size.unwrap_or(0)),
                    hidden: name.starts_with('.'),
                    read_only: attrs.permissions.is_some_and(|mode| mode & 0o200 == 0),
                    broken_link: None,
                    attributes: 0,
                }
            })
            .collect::<Vec<_>>();
        Ok(entries)
    }
}

async fn connect_session(
    host: &str,
    port: u16,
    username: &str,
    password: Option<&str>,
    identity_file: Option<&str>,
) -> Result<SftpSession, FileSystemError> {
    let config = Arc::new(russh::client::Config::default());
    let refusal = Arc::new(Mutex::new(None));
    let handler = KnownHostsHandler {
        host: host.to_owned(),
        port,
        refusal: refusal.clone(),
        #[cfg(test)]
        known_hosts_path: None,
    };
    let mut session = russh::client::connect(config, (host, port), handler)
        .await
        .map_err(|error| {
            // The host-key refusal is the one connect failure whose reason is
            // ours; everything else is genuinely "could not reach".
            let reason = refusal.lock().ok().and_then(|mut slot| slot.take());
            match reason {
                Some(reason) => FileSystemError::PermissionDenied(reason),
                None => FileSystemError::Io(format!("Could not reach the SFTP server: {error}")),
            }
        })?;

    authenticate_session(&mut session, username, password, identity_file).await?;

    let channel = session
        .channel_open_session()
        .await
        .map_err(|error| FileSystemError::Io(format!("Could not open an SFTP channel: {error}")))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| {
            FileSystemError::Io(format!("The server has no SFTP subsystem: {error}"))
        })?;

    SftpSession::new(channel.into_stream())
        .await
        .map_err(|error| FileSystemError::Io(format!("Could not start the SFTP session: {error}")))
}

/// Authenticates an SFTP session using an optional explicit identity file,
/// password, SSH agent, and default `~/.ssh` private keys.
///
/// When an explicit `identity_file` is supplied, it is attempted first (trying
/// an empty passphrase, then the supplied `password` as a passphrase). If no
/// key succeeds, password auth, SSH agent, and default keys follow in order.
async fn authenticate_session(
    session: &mut russh::client::Handle<KnownHostsHandler>,
    username: &str,
    password: Option<&str>,
    identity_file: Option<&str>,
) -> Result<(), FileSystemError> {
    if let Some(key_path) = identity_file
        && try_identity_file(session, username, key_path, password).await
    {
        return Ok(());
    }

    if let Some(password) = password {
        let authenticated = session
            .authenticate_password(username, password)
            .await
            .map_err(|error| FileSystemError::Io(format!("SFTP authentication failed: {error}")))?;
        if authenticated.success() {
            return Ok(());
        }
    }

    if try_agent_auth(session, username).await {
        return Ok(());
    }

    if try_default_keys(session, username, password).await {
        return Ok(());
    }

    if password.is_none() {
        let authenticated = session
            .authenticate_password(username, "")
            .await
            .map_err(|error| FileSystemError::Io(format!("SFTP authentication failed: {error}")))?;
        if authenticated.success() {
            return Ok(());
        }
    }

    Err(FileSystemError::PermissionDenied(
        "The server rejected the account or password. Check the credentials or SSH key/agent configuration.".into(),
    ))
}

fn expand_tilde_path(raw: &str, home: Option<&std::path::Path>) -> std::path::PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    if let Some(home) = home {
        if trimmed == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
            return home.join(rest);
        }
    }
    std::path::PathBuf::from(trimmed)
}

async fn try_identity_file(
    session: &mut russh::client::Handle<KnownHostsHandler>,
    username: &str,
    key_path: &str,
    passphrase: Option<&str>,
) -> bool {
    let path = expand_tilde_path(key_path, dirs::home_dir().as_deref());
    if !path.is_file() {
        return false;
    }
    let key = match russh::keys::load_secret_key(&path, None) {
        Ok(key) => key,
        Err(_) => {
            let Some(pass) = passphrase else {
                return false;
            };
            match russh::keys::load_secret_key(&path, Some(pass)) {
                Ok(key) => key,
                Err(_) => return false,
            }
        }
    };
    let mut rsa_hash = None;
    let hash_alg =
        negotiated_rsa_hash(session, &mut rsa_hash, key.public_key().algorithm()).await;
    let with_hash = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
    matches!(
        session.authenticate_publickey(username, with_hash).await,
        Ok(result) if result.success()
    )
}

/// One concrete host entry parsed from `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConfigHost {
    pub alias: String,
    pub host_name: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
}

/// Reads concrete `Host` entries from the user's `~/.ssh/config`.
pub fn list_ssh_config_hosts() -> Vec<SshConfigHost> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let Ok(content) = std::fs::read_to_string(home.join(".ssh").join("config")) else {
        return Vec::new();
    };
    parse_ssh_config(&content, Some(&home))
}

/// Pure parser for OpenSSH client config files. Wildcard/negated `Host` blocks
/// are skipped; leading `~` in `IdentityFile` is expanded when `home` is known.
pub fn parse_ssh_config(content: &str, home: Option<&std::path::Path>) -> Vec<SshConfigHost> {
    #[derive(Default)]
    struct Block {
        aliases: Vec<String>,
        host_name: Option<String>,
        port: Option<u16>,
        user: Option<String>,
        identity_file: Option<String>,
        proxy_jump: Option<String>,
    }

    fn flush(block: Option<Block>, out: &mut Vec<SshConfigHost>) {
        let Some(block) = block else {
            return;
        };
        for alias in block.aliases {
            if alias.is_empty() || alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
                continue;
            }
            out.push(SshConfigHost {
                host_name: block.host_name.clone().unwrap_or_else(|| alias.clone()),
                alias,
                port: block.port,
                user: block.user.clone(),
                identity_file: block.identity_file.clone(),
                proxy_jump: block.proxy_jump.clone(),
            });
        }
    }

    let mut out = Vec::new();
    let mut current: Option<Block> = None;

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().trim_start_matches('=').trim()))
        else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if key == "host" {
            flush(current.take(), &mut out);
            current = Some(Block {
                aliases: value.split_whitespace().map(str::to_owned).collect(),
                ..Block::default()
            });
            continue;
        }
        if key == "match" {
            flush(current.take(), &mut out);
            continue;
        }
        let Some(block) = current.as_mut() else {
            continue;
        };
        match key.as_str() {
            "hostname" => block.host_name = Some(value.to_owned()),
            "port" => block.port = value.parse::<u16>().ok(),
            "user" => block.user = Some(value.to_owned()),
            "identityfile" => {
                if block.identity_file.is_none() {
                    let expanded = expand_tilde_path(value, home);
                    block.identity_file = Some(expanded.to_string_lossy().into_owned());
                }
            }
            "proxyjump" => {
                if !value.eq_ignore_ascii_case("none") {
                    block.proxy_jump = Some(value.to_owned());
                }
            }
            _ => {}
        }
    }
    flush(current.take(), &mut out);
    out
}

async fn negotiated_rsa_hash(
    session: &russh::client::Handle<KnownHostsHandler>,
    cached: &mut Option<Option<russh::keys::HashAlg>>,
    algorithm: russh::keys::Algorithm,
) -> Option<russh::keys::HashAlg> {
    if !algorithm.is_rsa() {
        return None;
    }
    if let Some(cached) = *cached {
        return cached;
    }
    let resolved = session
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();
    *cached = Some(resolved);
    resolved
}

async fn connect_agent() -> Option<
    russh::keys::agent::client::AgentClient<
        Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>,
    >,
> {
    use russh::keys::agent::client::AgentClient;

    #[cfg(unix)]
    {
        AgentClient::connect_env()
            .await
            .ok()
            .map(AgentClient::dynamic)
    }
    #[cfg(windows)]
    {
        if let Ok(client) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            return Some(client.dynamic());
        }
        AgentClient::connect_pageant()
            .await
            .ok()
            .map(AgentClient::dynamic)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

async fn try_agent_auth(
    session: &mut russh::client::Handle<KnownHostsHandler>,
    username: &str,
) -> bool {
    let Some(mut agent) = connect_agent().await else {
        return false;
    };
    let Ok(identities) = agent.request_identities().await else {
        return false;
    };
    let mut rsa_hash = None;
    for identity in identities {
        let key = identity.public_key().into_owned();
        let hash_alg = negotiated_rsa_hash(session, &mut rsa_hash, key.algorithm()).await;
        if let Ok(result) = session
            .authenticate_publickey_with(username, key, hash_alg, &mut agent)
            .await
            && result.success()
        {
            return true;
        }
    }
    false
}

fn default_identity_paths_in(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let ssh_dir = home.join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .into_iter()
        .map(|name| ssh_dir.join(name))
        .collect()
}

async fn try_default_keys(
    session: &mut russh::client::Handle<KnownHostsHandler>,
    username: &str,
    passphrase: Option<&str>,
) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    let mut rsa_hash = None;
    for path in default_identity_paths_in(&home) {
        if !path.is_file() {
            continue;
        }
        let key = match russh::keys::load_secret_key(&path, None) {
            Ok(key) => key,
            Err(_) => {
                let Some(pass) = passphrase else {
                    continue;
                };
                match russh::keys::load_secret_key(&path, Some(pass)) {
                    Ok(key) => key,
                    Err(_) => continue,
                }
            }
        };
        let hash_alg =
            negotiated_rsa_hash(session, &mut rsa_hash, key.public_key().algorithm()).await;
        let with_hash = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
        if let Ok(result) = session.authenticate_publickey(username, with_hash).await
            && result.success()
        {
            return true;
        }
    }
    false
}

/// Verifies a connection attempt before it is saved, using the credentials
/// typed into the connect dialog rather than any stored ones.
pub fn test_backend(
    host: &str,
    port: Option<u16>,
    username: Option<&str>,
    password: Option<&str>,
    identity_file: Option<&str>,
) -> Result<(), FileSystemError> {
    let backend = SftpBackend::connect_with(host, port, username, password, identity_file)?;
    backend
        .runtime
        .block_on(backend.sftp.canonicalize("/"))
        .map(|_| ())
        .map_err(map_sftp_error)
}

impl FileSystemBackend for SftpBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resumable_write: true,
            edit_properties: true,
            ..Capabilities::remote_default()
        }
    }

    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        let parsed = parse_dir(path)?;
        let mut entries = self.read_dir_entries(&parsed)?;
        entries.sort_by_cached_key(entry_sort_key);

        Ok(DirectoryView {
            path: parsed.to_string(),
            breadcrumbs: sftp_breadcrumbs(&parsed),
            entries,
            // Remote backends list in one piece; only local reads stream.
            stream_id: None,
        })
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &super::search::SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<super::types::SearchResponse, FileSystemError> {
        super::search::search_vfs_tree(self, root, query, filters, is_current)
    }

    fn create_entry(
        &self,
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        validate_entry_name(name)?;
        let parsed = parse_dir(directory)?;
        let target = parsed.join(name);

        match kind {
            NewEntryKind::File => {
                // `create` truncates, so the absence check must come first
                // to preserve the never-overwrite contract.
                let exists = self
                    .runtime
                    .block_on(self.sftp.try_exists(remote(&target)))
                    .map_err(map_sftp_error)?;
                if exists {
                    return Err(FileSystemError::AlreadyExists(target.to_string()));
                }

                let file = self
                    .runtime
                    .block_on(self.sftp.create(remote(&target)))
                    .map_err(map_sftp_error)?;
                self.runtime
                    .block_on(file.close())
                    .map_err(|error| FileSystemError::Io(error.to_string()))?;
            }
            NewEntryKind::Directory => {
                self.runtime
                    .block_on(self.sftp.create_dir(remote(&target)))
                    .map_err(map_sftp_error)?;
            }
        }

        Ok(target.to_string())
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        validate_entry_name(new_name)?;
        let parsed = parse_dir(path)?;
        let Some((parent, _old_name)) = parsed.pop() else {
            return Err(FileSystemError::InvalidInput(
                "The server root cannot be renamed".into(),
            ));
        };
        let destination = parent.join(new_name);

        self.runtime
            .block_on(self.sftp.rename(remote(&parsed), remote(&destination)))
            .map_err(map_sftp_error)
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let parsed = parse_dir(path)?;
        let attrs = self
            .runtime
            .block_on(self.sftp.metadata(remote(&parsed)))
            .map_err(map_sftp_error)?;

        Ok(EntryStat {
            kind: kind_of(&attrs),
            size: attrs.size.unwrap_or(0),
            modified_at: modified_millis(&attrs),
        })
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        let parsed = parse_dir(path)?;
        if parsed.segments().is_empty() {
            return Ok(());
        }

        self.runtime
            .block_on(self.sftp.create_dir(remote(&parsed)))
            .map_err(map_sftp_error)
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let parsed = parse_dir(path)?;
        if parsed.segments().is_empty() {
            return Err(FileSystemError::NotDirectory(path.to_owned()));
        }

        let file = self
            .runtime
            .block_on(self.sftp.open(remote(&parsed)))
            .map_err(map_sftp_error)?;

        Ok(Box::new(SftpReadAdapter {
            runtime: Arc::clone(&self.runtime),
            file,
            buffer: Vec::new(),
            position: 0,
            eof: false,
        }))
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let parsed = parse_dir(path)?;
        if parsed.segments().is_empty() {
            return Err(FileSystemError::InvalidInput(format!(
                "Not a file path: {path}"
            )));
        }

        let file = self
            .runtime
            .block_on(self.sftp.create(remote(&parsed)))
            .map_err(map_sftp_error)?;

        Ok(Box::new(SftpWriteAdapter {
            runtime: Arc::clone(&self.runtime),
            file: Some(file),
        }))
    }

    fn open_write_at(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<Box<dyn Write + Send>, FileSystemError> {
        let parsed = parse_dir(path)?;
        if parsed.segments().is_empty() {
            return Err(FileSystemError::InvalidInput(format!(
                "Not a file path: {path}"
            )));
        }

        // No CREATE/TRUNCATE: a merge only ever resumes a partial the previous
        // run left behind. If the file disappeared in between, the open fails
        // and the engine falls back to the full overwrite instead of writing
        // the remainder past a sparse hole.
        let mut file = self
            .runtime
            .block_on(self.sftp.open_with_flags(remote(&parsed), OpenFlags::WRITE))
            .map_err(map_sftp_error)?;
        self.runtime
            .block_on(file.seek(std::io::SeekFrom::Start(offset)))
            .map_err(|error| FileSystemError::Io(error.to_string()))?;

        Ok(Box::new(SftpWriteAdapter {
            runtime: Arc::clone(&self.runtime),
            file: Some(file),
        }))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        let parsed = parse_dir(path)?;
        if parsed.segments().is_empty() {
            return Err(FileSystemError::InvalidInput(format!(
                "Refusing to delete the server root: {path}"
            )));
        }

        // Symlinks are removed as files even when they point at directories.
        let attrs = self
            .runtime
            .block_on(self.sftp.symlink_metadata(remote(&parsed)))
            .map_err(map_sftp_error)?;

        self.runtime
            .block_on(async {
                if attrs.is_dir() && !attrs.is_symlink() {
                    self.sftp.remove_dir(remote(&parsed)).await
                } else {
                    self.sftp.remove_file(remote(&parsed)).await
                }
            })
            .map_err(map_sftp_error)
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        let from = parse_dir(source)?;
        let to = parse_dir(destination)?;

        // SFTP cannot rename across servers; the transfer engine falls back
        // to copy + delete on error.
        if from.server().map(Server::authority_text) != to.server().map(Server::authority_text) {
            return Err(FileSystemError::InvalidInput(
                "Cannot rename across SFTP servers".into(),
            ));
        }

        self.runtime
            .block_on(self.sftp.rename(remote(&from), remote(&to)))
            .map_err(map_sftp_error)
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        let parsed = parse_dir(path)?;
        let attrs = self
            .runtime
            .block_on(self.sftp.symlink_metadata(remote(&parsed)))
            .map_err(map_sftp_error)?;

        let kind = kind_of(&attrs);
        let target = if kind == EntryKind::Symlink {
            self.runtime
                .block_on(self.sftp.read_link(remote(&parsed)))
                .ok()
        } else {
            None
        };

        // SFTP reports POSIX attributes; servers that omit them (rare) fall
        // back to the view-only basic section.
        let platform = match attrs.permissions {
            Some(mode) => PlatformProperties::Unix(UnixProperties {
                mode,
                uid: attrs.uid.unwrap_or(0),
                gid: attrs.gid.unwrap_or(0),
                user_name: attrs.user.clone(),
                group_name: attrs.group.clone(),
                immutable: false,
                append_only: false,
                has_extended_acl: false,
                acl_summary: Vec::new(),
                selinux_context: None,
            }),
            None => PlatformProperties::Basic,
        };

        let name = parsed
            .file_name()
            .map(str::to_owned)
            .unwrap_or_else(|| parsed.server().expect("checked by parse_dir").host.clone());

        Ok(FileProperties {
            path: parsed.to_string(),
            name,
            kind,
            size: attrs.size,
            created_at: None, // SFTP v3 has no birth time
            modified_at: modified_millis(&attrs),
            accessed_at: accessed_millis(&attrs),
            target,
            platform,
        })
    }

    fn update_properties(
        &self,
        path: &str,
        changes: &PropertyChanges,
    ) -> Result<(), FileSystemError> {
        let parsed = parse_dir(path)?;
        let remote_path = remote(&parsed);
        let mut attrs = FileAttributes::empty();
        let mut has_change = false;

        if let Some(mode) = changes.mode {
            attrs.permissions = Some(mode & 0o7777);
            has_change = true;
        }

        if let Some(owner) = &changes.owner {
            // The SFTP protocol only accepts numeric uid/gid.
            let uid = match &owner.user {
                Some(user) => Some(parse_account_id(user)?),
                None => None,
            };
            let gid = match &owner.group {
                Some(group) => Some(parse_account_id(group)?),
                None => None,
            };
            if uid.is_some() || gid.is_some() {
                attrs.uid = uid;
                attrs.gid = gid;
                has_change = true;
            }
        }

        if has_change {
            self.runtime
                .block_on(self.sftp.set_metadata(remote_path, attrs))
                .map_err(map_sftp_error)?;
        }

        Ok(())
    }
}

fn parse_dir(path: &str) -> Result<EntryUrl, FileSystemError> {
    let url = EntryUrl::parse(path)?;
    if url.scheme() != Scheme::Sftp {
        return Err(FileSystemError::InvalidInput(format!(
            "Not an SFTP path: {path}"
        )));
    }
    Ok(url)
}

fn validate_entry_name(name: &str) -> Result<(), FileSystemError> {
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(FileSystemError::InvalidInput(format!(
            "Invalid entry name: {name}"
        )));
    }
    Ok(())
}

fn kind_of(attrs: &FileAttributes) -> EntryKind {
    if attrs.is_symlink() {
        EntryKind::Symlink
    } else if attrs.is_dir() {
        EntryKind::Directory
    } else if attrs.is_regular() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

fn modified_millis(attrs: &FileAttributes) -> Option<u64> {
    attrs
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis() as u64)
}

fn accessed_millis(attrs: &FileAttributes) -> Option<u64> {
    attrs
        .accessed()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis() as u64)
}

/// SFTP setstat accepts numeric ids only; account names cannot be resolved
/// through the protocol, unlike the local backend.
fn parse_account_id(value: &str) -> Result<u32, FileSystemError> {
    value.trim().parse::<u32>().map_err(|_| {
        FileSystemError::InvalidInput(format!(
            "SFTP ownership changes need a numeric id, got: {value}"
        ))
    })
}

fn local_user_name() -> Option<String> {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

fn map_sftp_error(error: SftpError) -> FileSystemError {
    match &error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => FileSystemError::NotFound(error.to_string()),
            StatusCode::PermissionDenied => FileSystemError::PermissionDenied(error.to_string()),
            // OpenSSH reports "File exists" as a generic failure.
            StatusCode::Failure if status.error_message.contains("exists") => {
                FileSystemError::AlreadyExists(error.to_string())
            }
            _ => FileSystemError::Io(error.to_string()),
        },
        SftpError::Timeout => {
            FileSystemError::Io(format!("The SFTP server did not respond in time: {error}"))
        }
        _ => FileSystemError::Io(error.to_string()),
    }
}

fn sftp_breadcrumbs(path: &EntryUrl) -> Vec<Breadcrumb> {
    let server = path.server().expect("checked by parse_dir");
    let mut accumulated = path.with_segments(Vec::new());
    let mut breadcrumbs = vec![Breadcrumb {
        name: server.host.clone(),
        path: accumulated.to_string(),
    }];

    for segment in path.segments() {
        accumulated = accumulated.join(segment);
        breadcrumbs.push(Breadcrumb {
            name: segment.clone(),
            path: accumulated.to_string(),
        });
    }

    breadcrumbs
}

/// Adapts the async sequential `File` reader to a byte-stream `Read`,
/// buffering one chunk per round trip.
struct SftpReadAdapter {
    runtime: Arc<tokio::runtime::Runtime>,
    file: SftpFile,
    buffer: Vec<u8>,
    position: usize,
    eof: bool,
}

impl Read for SftpReadAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.position >= self.buffer.len() && !self.eof {
            let mut chunk = vec![0u8; READ_CHUNK];
            let read = self
                .runtime
                .block_on(self.file.read(&mut chunk))
                .map_err(|error| io::Error::other(error.to_string()))?;
            if read == 0 {
                self.eof = true;
                break;
            }
            chunk.truncate(read);
            self.buffer = chunk;
            self.position = 0;
        }

        let available = &self.buffer[self.position..];
        let count = available.len().min(buf.len());
        buf[..count].copy_from_slice(&available[..count]);
        self.position += count;
        Ok(count)
    }
}

/// Adapts the async `File` writer to a byte-stream `Write`. The handle is
/// closed on drop so pending writes are confirmed by the server.
struct SftpWriteAdapter {
    runtime: Arc<tokio::runtime::Runtime>,
    file: Option<SftpFile>,
}

impl Write for SftpWriteAdapter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the SFTP upload has already finished",
            ));
        };
        self.runtime
            .block_on(file.write_all(buf))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Flush is the engine's end-of-upload signal: close the remote handle
        // and return the server's close verdict instead of leaving it for Drop,
        // where a failed close could only be logged.
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        self.runtime
            .block_on(async move {
                let mut file = file;
                file.flush().await?;
                file.close().await
            })
            .map_err(|error| io::Error::other(error.to_string()))
    }
}

impl Drop for SftpWriteAdapter {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            // Dropping without close discards pending write errors.
            if let Err(error) = self.runtime.block_on(file.close()) {
                log::debug!("SFTP upload did not close cleanly: {error}");
            }
        }
    }
}

#[cfg(test)]
mod sftp_tests {
    use super::*;

    /// A known-hosts file in a scratch directory, so the handler tests never
    /// touch the real `~/.ssh/known_hosts`.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("dae-sftp-handler-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create the scratch directory");
            Self(path.join("known_hosts"))
        }

        fn handler(
            &self,
            host: &str,
            port: u16,
        ) -> (KnownHostsHandler, Arc<Mutex<Option<String>>>) {
            let refusal = Arc::new(Mutex::new(None));
            (
                KnownHostsHandler {
                    host: host.to_owned(),
                    port,
                    refusal: refusal.clone(),
                    known_hosts_path: Some(self.0.clone()),
                },
                refusal,
            )
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Some(parent) = self.0.parent() {
                let _ = std::fs::remove_dir_all(parent);
            }
        }
    }

    const KEY_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const KEY_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    fn key(openssh: &str) -> russh::keys::PublicKey {
        russh::keys::PublicKey::from_openssh(openssh).expect("parse the fixture key")
    }

    #[test]
    fn the_handler_accepts_first_contact_then_requires_the_same_key() {
        let scratch = Scratch::new("known");
        let (mut handler, refusal) = scratch.handler("nas.local", 2222);

        assert!(
            handler.accept(&key(KEY_A), false),
            "an unknown host is trusted on first contact"
        );
        assert!(refusal.lock().unwrap().is_none());

        assert!(
            handler.accept(&key(KEY_A), false),
            "the same key stays accepted"
        );

        assert!(
            !handler.accept(&key(KEY_B), false),
            "a changed key must refuse the handshake"
        );
        let reason = refusal
            .lock()
            .unwrap()
            .clone()
            .expect("the reason is recorded");
        assert!(
            reason.contains("ssh-keygen -R \"[nas.local]:2222\""),
            "the refusal tells the user how to repair it: {reason}"
        );
    }

    #[test]
    fn a_certificate_is_pinned_by_its_key() {
        let scratch = Scratch::new("cert");
        let (mut handler, _) = scratch.handler("nas.local", 22);

        // The same key presented inside a certificate is the same pin: the
        // flag only changes what is logged, never whether the key is trusted.
        assert!(handler.accept(&key(KEY_A), false));
        assert!(handler.accept(&key(KEY_A), true));
        assert!(!handler.accept(&key(KEY_B), true));
    }

    #[test]
    fn parses_sftp_urls() {
        let path = parse_dir("sftp://nas.local:2222/home/user/docs").unwrap();
        let server = path.server().unwrap();
        assert_eq!(server.host, "nas.local");
        assert_eq!(server.port, Some(2222));
        assert_eq!(path.segments(), ["home", "user", "docs"]);
        assert_eq!(path.to_string(), "sftp://nas.local:2222/home/user/docs");
        assert_eq!(remote(&path), "/home/user/docs");

        let root = parse_dir("sftp://nas.local").unwrap();
        assert!(root.segments().is_empty());
        assert_eq!(root.to_string(), "sftp://nas.local");
        assert_eq!(remote(&root), "/");

        let trailing = parse_dir("sftp://nas.local/home/user/").unwrap();
        assert_eq!(trailing.segments(), ["home", "user"]);

        let dotted = parse_dir("sftp://nas.local/home/../user/./docs").unwrap();
        assert_eq!(dotted.segments(), ["home", "user", "docs"]);

        let ipv6 = parse_dir("sftp://[::1]/home").unwrap();
        assert_eq!(ipv6.server().unwrap().host, "[::1]");
        assert_eq!(ipv6.segments(), ["home"]);
    }

    #[test]
    fn a_username_hint_never_leaks_into_the_host() {
        let path = parse_dir("sftp://user@nas:22/home").unwrap();
        let server = path.server().unwrap();
        assert_eq!(server.host, "nas");
        assert_eq!(server.username.as_deref(), Some("user"));
        assert_eq!(server.authority_text(), "nas:22");
        assert_eq!(path.to_string(), "sftp://nas:22/home");
    }

    #[test]
    fn joins_child_paths_and_resolves_parents() {
        let path = parse_dir("sftp://nas.local/home/user").unwrap();
        assert_eq!(
            path.join("new.txt").to_string(),
            "sftp://nas.local/home/user/new.txt"
        );

        let (parent, name) = path.pop().unwrap();
        assert_eq!(parent.to_string(), "sftp://nas.local/home");
        assert_eq!(name, "user");

        let child = parse_dir("sftp://nas.local/home").unwrap();
        let (root_parent, child_name) = child.pop().unwrap();
        assert_eq!(root_parent.to_string(), "sftp://nas.local");
        assert_eq!(child_name, "home");

        // `rename_entry` turns this `None` into "The server root cannot be
        // renamed", so a root that pops is a root that can be renamed.
        let root = parse_dir("sftp://nas.local").unwrap();
        assert!(root.pop().is_none());
    }

    #[test]
    fn rejects_malformed_hosts_and_ports() {
        assert!(parse_dir("sftp://:22/home").is_err());
        let bad_port = parse_dir("sftp://nas.local:99999/home").unwrap_err();
        assert!(matches!(bad_port, FileSystemError::InvalidInput(_)));

        let not_sftp = parse_dir("smb://nas.local/share").unwrap_err();
        assert!(matches!(not_sftp, FileSystemError::InvalidInput(_)));
    }

    #[test]
    fn builds_breadcrumbs() {
        let path = parse_dir("sftp://nas.local:2222/home/user/docs").unwrap();
        let breadcrumbs = sftp_breadcrumbs(&path);

        let names: Vec<_> = breadcrumbs
            .iter()
            .map(|crumb| crumb.name.as_str())
            .collect();
        assert_eq!(names, vec!["nas.local", "home", "user", "docs"]);
        assert_eq!(breadcrumbs[0].path, "sftp://nas.local:2222");
        assert_eq!(breadcrumbs[3].path, "sftp://nas.local:2222/home/user/docs");

        let root = parse_dir("sftp://nas.local").unwrap();
        assert_eq!(sftp_breadcrumbs(&root).len(), 1);
    }

    #[test]
    fn parses_numeric_owner_ids_only() {
        assert_eq!(parse_account_id("1000").unwrap(), 1000);
        assert_eq!(parse_account_id(" 1001 ").unwrap(), 1001);
        assert!(matches!(
            parse_account_id("alice"),
            Err(FileSystemError::InvalidInput(_))
        ));
    }

    #[test]
    fn maps_status_codes() {
        let not_found = SftpError::Status(russh_sftp::protocol::Status {
            id: 1,
            status_code: StatusCode::NoSuchFile,
            error_message: "no such file".into(),
            language_tag: String::new(),
        });
        assert!(matches!(
            map_sftp_error(not_found),
            FileSystemError::NotFound(_)
        ));

        let exists = SftpError::Status(russh_sftp::protocol::Status {
            id: 2,
            status_code: StatusCode::Failure,
            error_message: "File exists".into(),
            language_tag: String::new(),
        });
        assert!(matches!(
            map_sftp_error(exists),
            FileSystemError::AlreadyExists(_)
        ));

        assert!(matches!(
            map_sftp_error(SftpError::Timeout),
            FileSystemError::Io(_)
        ));
    }

    #[test]
    fn default_identity_paths_list_standard_openssh_keys() {
        let home = std::path::Path::new("/home/alice");
        let paths = default_identity_paths_in(home);
        let names: Vec<_> = paths
            .iter()
            .filter_map(|path| path.file_name().and_then(|name| name.to_str()))
            .collect();
        assert_eq!(names, vec!["id_ed25519", "id_ecdsa", "id_rsa"]);
        assert!(
            paths
                .iter()
                .all(|path| path.parent() == Some(&home.join(".ssh")))
        );
    }

    #[test]
    fn parses_ssh_config_hosts_and_skips_wildcards() {
        let cfg = r#"
# Global defaults
Host *
    ServerAliveInterval 60

Host prod web-1
    HostName 203.0.113.10
    Port 2222
    User deploy
    IdentityFile ~/.ssh/id_prod
    ProxyJump bastion.example.com

Host staging
    User alice
    ProxyJump none

Host !blocked
    HostName 10.0.0.1

Match host foo
    User ignored
"#;
        let home = std::path::Path::new("/home/alice");
        let hosts = parse_ssh_config(cfg, Some(home));
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "prod");
        assert_eq!(hosts[0].host_name, "203.0.113.10");
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(
            hosts[0].identity_file.as_deref(),
            Some(home.join(".ssh/id_prod").to_string_lossy().as_ref())
        );
        assert_eq!(hosts[0].proxy_jump.as_deref(), Some("bastion.example.com"));
        assert_eq!(hosts[1].alias, "web-1");
        assert_eq!(hosts[2].alias, "staging");
        assert_eq!(hosts[2].host_name, "staging");
        assert_eq!(hosts[2].proxy_jump, None);
    }
}
