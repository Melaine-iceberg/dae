use super::error::FileSystemError;
use super::vfs::SharedBackend;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

const CONNECTIONS_FILE_NAME: &str = "connections.json";
const KEYRING_SERVICE: &str = "dae";

/// Storage protocols a user can connect to. Mirrors the network variants of
/// [`crate::fs::url::Scheme`] without the local case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Smb,
    Sftp,
    Ftp,
    Ftps,
    WebDav,
    S3,
}

impl Protocol {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Protocol::Smb => "smb",
            Protocol::Sftp => "sftp",
            Protocol::Ftp => "ftp",
            Protocol::Ftps => "ftps",
            Protocol::WebDav => "webdav",
            Protocol::S3 => "s3",
        }
    }
}

/// A saved server connection as persisted and exposed to the frontend.
/// Passwords never appear here: they live in the OS keychain (or the
/// session-scoped in-memory fallback), keyed by `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConnection {
    pub id: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_tls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_style: Option<bool>,
}

/// Resolved S3/R2/MinIO connection settings.
#[derive(Debug, Clone, Default)]
pub struct S3ConnectionConfig {
    pub region: String,
    pub bucket: Option<String>,
    pub use_tls: bool,
    pub path_style: bool,
}

/// Input for creating or updating a connection. `id` is derived from
/// protocol + host + port, so saving the same server again updates it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConnectionInput {
    pub protocol: Protocol,
    pub host: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    #[serde(default)]
    pub remember_password: bool,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub use_tls: Option<bool>,
    #[serde(default)]
    pub path_style: Option<bool>,
    #[serde(default)]
    pub previous_id: Option<String>,
    #[serde(default)]
    pub keep_existing_password: bool,
}

#[derive(Default)]
struct RegistryInner {
    config_dir: Option<PathBuf>,
    saved: Vec<StoredConnection>,
    /// Live protocol sessions keyed by `session_key`.
    sessions: HashMap<String, SharedBackend>,
    /// Passwords held only for this app run, when the OS keychain is
    /// unavailable (headless Linux without a Secret Service) or the user
    /// chose not to remember the credential.
    memory_passwords: HashMap<String, String>,
}

static REGISTRY: LazyLock<Mutex<RegistryInner>> =
    LazyLock::new(|| Mutex::new(RegistryInner::default()));

/// Loads persisted connections. Called once from app setup; safe to call
/// again (re-reads from disk).
pub fn init() -> Result<(), FileSystemError> {
    // Resolved by `crate::paths`, so both shells land in the same profile
    // directory instead of each deriving it from its own window handle.
    let config_dir = crate::paths::config_dir()?;

    let mut registry = REGISTRY.lock().expect("connection registry poisoned");
    registry.config_dir = Some(config_dir.clone());
    registry.saved = read_connections_file(&connections_path(&config_dir))?;
    Ok(())
}

/// Canonical identity of a server connection: `protocol://host[:port]`.
/// Also used as the keyring account and the live-session cache key, so one
/// server maps to exactly one saved connection and one open session.
pub fn session_key(protocol: Protocol, host: &str, port: Option<u16>) -> String {
    let host = normalize_host(host);
    match port {
        Some(port) => format!("{}://{host}:{port}", protocol.as_str()),
        None => format!("{}://{host}", protocol.as_str()),
    }
}

/// See `commands::list_connections` for the contract; this half is engine-free.
pub fn list_connections() -> Result<Vec<StoredConnection>, FileSystemError> {
    let registry = REGISTRY.lock().expect("connection registry poisoned");
    let mut connections = registry.saved.clone();
    connections.sort_by(|a, b| {
        a.protocol
            .as_str()
            .cmp(b.protocol.as_str())
            .then_with(|| a.host.cmp(&b.host))
    });
    Ok(connections)
}

/// See `commands::save_connection` for the contract; this half is engine-free.
pub fn save_connection(input: SaveConnectionInput) -> Result<StoredConnection, FileSystemError> {
    let host = normalize_host(&input.host);
    if host.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "A server host is required".into(),
        ));
    }

    let id = session_key(input.protocol, &host, input.port);
    let previous_id = input
        .previous_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let supplied_password = input
        .password
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let remember_password = input.remember_password;
    let identity_file = input
        .identity_file
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let connection = StoredConnection {
        id: id.clone(),
        protocol: input.protocol,
        host,
        port: input.port,
        username: input
            .username
            .map(|username| username.trim().to_owned())
            .filter(|username| !username.is_empty()),
        identity_file,
        region: input
            .region
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
        bucket: input
            .bucket
            .map(|v| v.trim().trim_matches('/').to_owned())
            .filter(|v| !v.is_empty()),
        use_tls: input.use_tls,
        path_style: input.path_style,
    };

    let migrated_password = if let Some(ref old_id) = previous_id
        && old_id != &id
        && input.keep_existing_password
        && supplied_password.is_none()
    {
        password_for(old_id)
    } else {
        None
    };

    {
        let mut registry = REGISTRY.lock().expect("connection registry poisoned");
        if let Some(ref old_id) = previous_id
            && old_id != &id
        {
            registry.saved.retain(|existing| existing.id != *old_id);
            registry.memory_passwords.remove(old_id);
            registry.sessions.remove(old_id);
        }
        registry.saved.retain(|existing| existing.id != id);
        registry.saved.push(connection.clone());
        // Credentials may have changed; force a fresh session on next access.
        registry.sessions.remove(&id);
        persist_locked(&mut registry)?;
    }

    if let Some(ref old_id) = previous_id
        && old_id != &id
        && let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, old_id)
    {
        let _ = entry.delete_credential();
    }

    if let Some(password) = supplied_password {
        apply_password_policy(&id, Some(&password), remember_password);
    } else if let Some(password) = migrated_password {
        apply_password_policy(&id, Some(&password), remember_password);
    } else if !input.keep_existing_password {
        apply_password_policy(&id, None, remember_password);
    }
    Ok(connection)
}

/// Returns non-sensitive details of a saved connection plus whether a password
/// is currently available in memory or the OS keychain.
pub fn get_connection_details(id: &str) -> Option<(StoredConnection, bool)> {
    let connection = {
        let registry = REGISTRY.lock().expect("connection registry poisoned");
        registry.saved.iter().find(|item| item.id == id).cloned()
    }?;
    let has_password = password_for(id).is_some();
    Some((connection, has_password))
}

/// Looks up the stored password for `id`, if any (used when testing an edited
/// connection with the password field left blank).
pub fn stored_password_for_id(id: &str) -> Option<String> {
    password_for(id)
}

/// See `commands::delete_connection` for the contract; this half is engine-free.
pub fn delete_connection(id: String) -> Result<(), FileSystemError> {
    let mut registry = REGISTRY.lock().expect("connection registry poisoned");
    registry.saved.retain(|existing| existing.id != id);
    registry.memory_passwords.remove(&id);
    registry.sessions.remove(&id);
    persist_locked(&mut registry)?;
    drop(registry);

    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &id) {
        // The credential may never have been stored; ignore that case.
        let _ = entry.delete_credential();
    }
    Ok(())
}

/// The credentials a backend should use when connecting to a server.
/// Anonymous (both `None`) when nothing was saved — the anonymous-first flow.
pub fn resolve_credentials(
    protocol: Protocol,
    host: &str,
    port: Option<u16>,
) -> (Option<String>, Option<String>) {
    let id = session_key(protocol, host, port);

    let username = {
        let registry = REGISTRY.lock().expect("connection registry poisoned");
        registry
            .saved
            .iter()
            .find(|existing| existing.id == id)
            .and_then(|existing| existing.username.clone())
    };

    let password = password_for(&id);
    (username, password)
}

/// The credentials and optional identity file for an SFTP server.
pub fn resolve_sftp_credentials(
    host: &str,
    port: Option<u16>,
) -> (Option<String>, Option<String>, Option<String>) {
    let id = session_key(Protocol::Sftp, host, port);

    let (username, identity_file) = {
        let registry = REGISTRY.lock().expect("connection registry poisoned");
        registry
            .saved
            .iter()
            .find(|existing| existing.id == id)
            .map(|existing| (existing.username.clone(), existing.identity_file.clone()))
            .unwrap_or((None, None))
    };

    let password = password_for(&id);
    (username, password, identity_file)
}

/// Resolves the saved S3/R2/MinIO options for `host` and `port`.
pub fn resolve_s3_config(host: &str, port: Option<u16>) -> S3ConnectionConfig {
    let id = session_key(Protocol::S3, host, port);
    let registry = REGISTRY.lock().expect("connection registry poisoned");
    if let Some(conn) = registry.saved.iter().find(|existing| existing.id == id) {
        S3ConnectionConfig {
            region: conn
                .region
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "auto".to_owned()),
            bucket: conn.bucket.clone(),
            use_tls: conn.use_tls.unwrap_or(true),
            path_style: conn.path_style.unwrap_or(true),
        }
    } else {
        S3ConnectionConfig {
            region: "auto".to_owned(),
            bucket: None,
            use_tls: true,
            path_style: true,
        }
    }
}

/// Returns the cached live session for a server, if one is open.
pub fn session_for(protocol: Protocol, host: &str, port: Option<u16>) -> Option<SharedBackend> {
    let key = session_key(protocol, host, port);
    let registry = REGISTRY.lock().expect("connection registry poisoned");
    registry.sessions.get(&key).cloned()
}

/// Caches (or replaces) the live session for a server.
pub fn store_session(protocol: Protocol, host: &str, port: Option<u16>, backend: SharedBackend) {
    let key = session_key(protocol, host, port);
    let mut registry = REGISTRY.lock().expect("connection registry poisoned");
    registry.sessions.insert(key, backend);
}

fn password_for(id: &str) -> Option<String> {
    {
        let registry = REGISTRY.lock().expect("connection registry poisoned");
        if let Some(password) = registry.memory_passwords.get(id) {
            return Some(password.clone());
        }
    }

    let entry = keyring::Entry::new(KEYRING_SERVICE, id).ok()?;
    entry.get_password().ok()
}

fn apply_password_policy(id: &str, password: Option<&str>, remember_password: bool) {
    let Some(password) = password.map(str::trim).filter(|p| !p.is_empty()) else {
        // No password supplied: keep whatever credential is already stored.
        return;
    };

    if !remember_password {
        let mut registry = REGISTRY.lock().expect("connection registry poisoned");
        registry
            .memory_passwords
            .insert(id.to_owned(), password.to_owned());
        drop(registry);

        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, id) {
            let _ = entry.delete_credential();
        }
        return;
    }

    match keyring::Entry::new(KEYRING_SERVICE, id).and_then(|entry| entry.set_password(password)) {
        Ok(()) => {
            let mut registry = REGISTRY.lock().expect("connection registry poisoned");
            registry.memory_passwords.remove(id);
        }
        Err(_) => {
            // No usable OS keychain (e.g. headless Linux): keep the password
            // for this session only.
            let mut registry = REGISTRY.lock().expect("connection registry poisoned");
            registry
                .memory_passwords
                .insert(id.to_owned(), password.to_owned());
        }
    }
}

fn persist_locked(registry: &mut RegistryInner) -> Result<(), FileSystemError> {
    let Some(config_dir) = registry.config_dir.clone() else {
        return Err(FileSystemError::Internal(
            "The connection store was not initialized".into(),
        ));
    };

    fs::create_dir_all(&config_dir)?;
    let contents = serde_json::to_string_pretty(&registry.saved)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    crate::fs::atomic::write_atomic(&connections_path(&config_dir), contents.as_bytes())
}

fn connections_path(config_dir: &std::path::Path) -> PathBuf {
    config_dir.join(CONNECTIONS_FILE_NAME)
}

fn read_connections_file(path: &std::path::Path) -> Result<Vec<StoredConnection>, FileSystemError> {
    match fs::read_to_string(path) {
        Ok(contents) => serde_json::from_str(&contents)
            .map_err(|error| FileSystemError::Internal(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn normalize_host(host: &str) -> String {
    host.trim().to_ascii_lowercase()
}

/// Points the store at `config_dir` and reloads from disk, without an app
/// handle. Test-only.
#[cfg(test)]
pub fn use_config_dir_for_tests(config_dir: PathBuf) -> Result<(), FileSystemError> {
    let mut registry = REGISTRY.lock().expect("connection registry poisoned");
    registry.config_dir = Some(config_dir.clone());
    registry.saved = read_connections_file(&connections_path(&config_dir))?;
    registry.sessions.clear();
    registry.memory_passwords.clear();
    Ok(())
}

/// Exercises the connection store through its public commands. One test
/// function because the registry is a process-global singleton.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_updates_and_deletes_connections() {
        let config_dir =
            std::env::temp_dir().join(format!("dae-connections-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&config_dir);
        use_config_dir_for_tests(config_dir.clone()).expect("initialize store");

        let saved = save_connection(SaveConnectionInput {
            protocol: Protocol::Smb,
            host: "  MyServer.Local  ".into(),
            port: Some(445),
            username: Some(" alice ".into()),
            password: Some("session-only".into()),
            // Session memory instead of the OS keychain keeps the test hermetic.
            remember_password: false,
            identity_file: None,
            region: None,
            bucket: None,
            use_tls: None,
            path_style: None,
            previous_id: None,
            keep_existing_password: false,
        })
        .expect("save connection");

        assert_eq!(saved.id, "smb://myserver.local:445");
        assert_eq!(saved.host, "myserver.local");
        assert_eq!(saved.username.as_deref(), Some("alice"));

        let listed = list_connections().expect("list connections");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], saved);

        let persisted = fs::read_to_string(config_dir.join("connections.json"))
            .expect("connections file exists");
        assert!(
            !persisted.contains("password"),
            "passwords must never be persisted"
        );
        assert!(!persisted.contains("session-only"));

        let (username, password) = resolve_credentials(Protocol::Smb, "MyServer.Local", Some(445));
        assert_eq!(username.as_deref(), Some("alice"));
        assert_eq!(password.as_deref(), Some("session-only"));

        // Saving the same server again updates in place and keeps the credential.
        save_connection(SaveConnectionInput {
            protocol: Protocol::Smb,
            host: "myserver.local".into(),
            port: Some(445),
            username: Some("bob".into()),
            password: None,
            remember_password: false,
            identity_file: None,
            region: None,
            bucket: None,
            use_tls: None,
            path_style: None,
            previous_id: None,
            keep_existing_password: true,
        })
        .expect("update connection");

        let listed = list_connections().expect("list after update");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].username.as_deref(), Some("bob"));
        let (_, password) = resolve_credentials(Protocol::Smb, "myserver.local", Some(445));
        assert_eq!(password.as_deref(), Some("session-only"));

        // Reopening the store reloads from disk.
        use_config_dir_for_tests(config_dir.clone()).expect("reload store");
        let listed = list_connections().expect("list after reload");
        assert_eq!(listed.len(), 1);

        delete_connection("smb://myserver.local:445".into()).expect("delete connection");
        assert!(list_connections().expect("list after delete").is_empty());
        let (_, password) = resolve_credentials(Protocol::Smb, "myserver.local", Some(445));
        assert_eq!(password, None);

        let ftps = save_connection(SaveConnectionInput {
            protocol: Protocol::Ftps,
            host: "Ftps.Local".into(),
            port: Some(2121),
            username: Some("carol".into()),
            password: Some("tls-secret".into()),
            remember_password: false,
            identity_file: None,
            region: None,
            bucket: None,
            use_tls: None,
            path_style: None,
            previous_id: None,
            keep_existing_password: false,
        })
        .expect("save FTPS connection");
        assert_eq!(ftps.id, "ftps://ftps.local:2121");
        assert_eq!(ftps.protocol, Protocol::Ftps);

        let (username, password) = resolve_credentials(Protocol::Ftps, "ftps.local", Some(2121));
        assert_eq!(username.as_deref(), Some("carol"));
        assert_eq!(password.as_deref(), Some("tls-secret"));

        use_config_dir_for_tests(config_dir.clone()).expect("reload FTPS connection");
        let listed = list_connections().expect("list FTPS after reload");
        assert_eq!(listed, vec![ftps]);

        delete_connection("ftps://ftps.local:2121".into()).expect("delete FTPS connection");

        // Editing an SFTP connection migrates its id and keeps the saved password.
        let sftp = save_connection(SaveConnectionInput {
            protocol: Protocol::Sftp,
            host: "box-a.local".into(),
            port: Some(22),
            username: Some("dev".into()),
            password: Some("sftp-secret".into()),
            remember_password: false,
            identity_file: Some("  ~/.ssh/id_work  ".into()),
            region: None,
            bucket: None,
            use_tls: None,
            path_style: None,
            previous_id: None,
            keep_existing_password: false,
        })
        .expect("save SFTP");
        assert_eq!(sftp.identity_file.as_deref(), Some("~/.ssh/id_work"));
        let (details, has_pw) = get_connection_details(&sftp.id).expect("details");
        assert_eq!(details.id, sftp.id);
        assert!(has_pw);

        let migrated = save_connection(SaveConnectionInput {
            protocol: Protocol::Sftp,
            host: "box-b.local".into(),
            port: Some(2222),
            username: Some("dev".into()),
            password: None,
            remember_password: false,
            identity_file: Some("~/.ssh/id_work".into()),
            region: None,
            bucket: None,
            use_tls: None,
            path_style: None,
            previous_id: Some(sftp.id.clone()),
            keep_existing_password: true,
        })
        .expect("migrate SFTP");
        assert!(get_connection_details(&sftp.id).is_none());
        let (u, p, id_file) = resolve_sftp_credentials("box-b.local", Some(2222));
        assert_eq!(u.as_deref(), Some("dev"));
        assert_eq!(p.as_deref(), Some("sftp-secret"));
        assert_eq!(id_file.as_deref(), Some("~/.ssh/id_work"));
        delete_connection(migrated.id).expect("delete migrated SFTP");

        fs::remove_dir_all(config_dir).expect("remove test directory");
    }
}
