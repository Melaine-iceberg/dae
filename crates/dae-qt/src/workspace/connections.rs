//! Extracted `Workspace` connections helpers and method implementations.


use dae_core::error::FileSystemError;
#[cfg(not(target_os = "linux"))]
use dae_core::fs::clipboard::clipboard_sequence as system_clipboard_sequence;
use dae_core::fs::cloud::accounts as cloud_accounts;
use dae_core::fs::cloud::oauth::{self as cloud_oauth, AuthorizeCloudAccountInput};
use dae_core::fs::cloud::provider::CloudProviderKind;
use dae_core::fs::connections::{self, Protocol, SaveConnectionInput};
use dae_core::fs::sidebar::{self, Favorite, PlaceKind};
use dae_core::fs::smb;
use dae_core::fs::types::display_name_from_path;
use qtbridge::QmlObject;

use super::Workspace;
use crate::errors::friendly_error;
use crate::runtime;

/// QML passes empty strings where the bridge means `None`.
pub(super) fn optional_string(value: &str) -> Option<String> {
    let value = value.to_string();
    (!value.is_empty()).then_some(value)
}

/// Validates the typed fields and turns them into the core's save contract.
/// Both Test and Connect go through here so the two paths cannot disagree
/// about what a blank port or a padded host means.
#[allow(clippy::too_many_arguments)]
pub(super) fn connection_input(
    protocol: &str,
    host: &str,
    port: &str,
    username: &str,
    password: &str,
    remember_password: bool,
    identity_file: &str,
    region: &str,
    bucket: &str,
    use_tls: bool,
    path_style: bool,
    previous_id: &str,
    keep_existing_password: bool,
) -> Result<SaveConnectionInput, String> {
    let protocol = protocol_from(&protocol.to_string())?;
    let host = host.to_string().trim().to_owned();
    if host.is_empty() {
        return Err("Enter a server address".into());
    }
    let username = username.to_string().trim().to_owned();
    let identity_file = identity_file.trim().to_owned();
    let region = region.trim().to_owned();
    let bucket = bucket.trim().trim_matches('/').to_owned();
    let previous_id = previous_id.trim().to_owned();
    let is_s3 = protocol == Protocol::S3;

    Ok(SaveConnectionInput {
        protocol,
        host,
        port: parse_port(&port.to_string())?,
        username: (!username.is_empty()).then_some(username),
        password: optional_string(password),
        remember_password,
        identity_file: (!identity_file.is_empty()).then_some(identity_file),
        region: (is_s3 && !region.is_empty()).then_some(region),
        bucket: (is_s3 && !bucket.is_empty()).then_some(bucket),
        use_tls: is_s3.then_some(use_tls),
        path_style: is_s3.then_some(path_style),
        previous_id: (!previous_id.is_empty()).then_some(previous_id),
        keep_existing_password,
    })
}

pub(super) fn protocol_from(value: &str) -> Result<Protocol, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "smb" => Ok(Protocol::Smb),
        "sftp" => Ok(Protocol::Sftp),
        "ftp" => Ok(Protocol::Ftp),
        "ftps" => Ok(Protocol::Ftps),
        "webdav" => Ok(Protocol::WebDav),
        "s3" => Ok(Protocol::S3),
        other => Err(format!("Unsupported connection protocol: {other}")),
    }
}

pub(super) fn parse_port(value: &str) -> Result<Option<u16>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<u16>() {
        Ok(port) if port > 0 => Ok(Some(port)),
        _ => Err("Port must be between 1 and 65535".into()),
    }
}

/// A place row carries its icon name; the menu sends that back when hiding.
pub(super) fn parse_place_kind(value: &str) -> Option<PlaceKind> {
    match value {
        "home" => Some(PlaceKind::Home),
        "desktop" => Some(PlaceKind::Desktop),
        "documents" => Some(PlaceKind::Documents),
        "downloads" => Some(PlaceKind::Downloads),
        "pictures" => Some(PlaceKind::Pictures),
        "music" => Some(PlaceKind::Music),
        "videos" => Some(PlaceKind::Videos),
        _ => None,
    }
}

impl Workspace {

    pub(super) fn add_favorite_impl(&mut self, path: String) {
        let path = path.to_string();
        if path.is_empty() {
            return;
        }
        let mut favorites = sidebar::load_favorites().unwrap_or_default();
        if favorites.iter().any(|favorite| favorite.path == path) {
            return;
        }
        favorites.push(Favorite {
            name: display_name_from_path(&path),
            path: path.clone(),
        });
        match sidebar::save_favorites(favorites) {
            Ok(()) => {
                self.set_status("Added to favorites".to_owned());
                self.emit_favorites_changed();
                // A folder the user favorited belongs in the taskbar menu, even
                // if it was deleted from it earlier.
                crate::jump_list::reinclude(&path);
                crate::jump_list::refresh();
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn add_favorite_paths_impl(&mut self, paths: Vec<String>) {
        let mut favorites = sidebar::load_favorites().unwrap_or_default();
        let mut added: Vec<String> = Vec::new();
        for path in paths.iter() {
            let path = path.to_string();
            if path.is_empty() || !std::path::Path::new(&path).is_dir() {
                continue;
            }
            if favorites.iter().any(|favorite| favorite.path == path) {
                continue;
            }
            favorites.push(Favorite {
                name: display_name_from_path(&path),
                path: path.clone(),
            });
            added.push(path);
        }
        if added.is_empty() {
            return;
        }
        match sidebar::save_favorites(favorites) {
            Ok(()) => {
                self.set_status("Added to favorites".to_owned());
                self.emit_favorites_changed();
                for path in &added {
                    crate::jump_list::reinclude(path);
                }
                crate::jump_list::refresh();
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn hide_place_impl(&mut self, kind: String) {
        let Some(place) = parse_place_kind(&kind.to_string()) else {
            return;
        };
        let mut hidden = sidebar::load_hidden_places().unwrap_or_default();
        if hidden.contains(&place) {
            return;
        }
        hidden.push(place);
        match sidebar::save_hidden_places(hidden) {
            Ok(()) => {
                self.set_status("Hidden from sidebar".to_owned());
                self.emit_places_changed();
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn show_all_places_impl(&mut self) {
        match sidebar::save_hidden_places(Vec::new()) {
            Ok(()) => {
                self.set_status("Restored hidden places".to_owned());
                self.emit_places_changed();
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn remove_favorite_impl(&mut self, path: String) {
        let path = path.to_string();
        let favorites: Vec<Favorite> = sidebar::load_favorites()
            .unwrap_or_default()
            .into_iter()
            .filter(|favorite| favorite.path != path)
            .collect();
        match sidebar::save_favorites(favorites) {
            Ok(()) => {
                self.set_status("Removed from favorites".to_owned());
                self.emit_favorites_changed();
                crate::jump_list::refresh();
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
            }
        }
    }


    pub(super) fn is_favorite_impl(&self, path: String) -> bool {
        let target = path.to_string();
        if target.is_empty() {
            return false;
        }
        sidebar::load_favorites()
            .unwrap_or_default()
            .iter()
            .any(|favorite| favorite.path.eq_ignore_ascii_case(&target) || favorite.path == target)
    }


    pub(super) fn toggle_favorite_impl(&mut self, path: String) {
        if self.is_favorite_impl(path.clone()) {
            self.remove_favorite_impl(path);
        } else {
            self.add_favorite_impl(path);
        }
    }


    pub(super) fn test_connection_impl(
        &mut self,
        protocol: String,
        host: String,
        port: String,
        username: String,
        password: String,
        identity_file: String,
        region: String,
        bucket: String,
        use_tls: bool,
        path_style: bool,
        previous_id: String,
        keep_existing_password: bool,
    ) {
        let input = match connection_input(
            &protocol,
            &host,
            &port,
            &username,
            &password,
            false,
            &identity_file,
            &region,
            &bucket,
            use_tls,
            path_style,
            &previous_id,
            keep_existing_password,
        ) {
            Ok(input) => input,
            Err(message) => {
                self.emit_connection_test_finished(false, String::from(message.as_str()));
                return;
            }
        };

        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let result = smb::test_connection(input).await;
            thread.invoke_mut(move |workspace| match result {
                Ok(()) => workspace
                    .emit_connection_test_finished(true, String::from("Connection test succeeded")),
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    workspace
                        .set_last_error(message.to_owned());
                    workspace
                        .emit_connection_test_finished(false, String::from(message.as_str()));
                }
            });
        });
    }


    pub(super) fn save_connection_impl(
        &mut self,
        protocol: String,
        host: String,
        port: String,
        username: String,
        password: String,
        remember_password: bool,
        identity_file: String,
        region: String,
        bucket: String,
        use_tls: bool,
        path_style: bool,
        previous_id: String,
        keep_existing_password: bool,
    ) {
        let input = match connection_input(
            &protocol,
            &host,
            &port,
            &username,
            &password,
            remember_password,
            &identity_file,
            &region,
            &bucket,
            use_tls,
            path_style,
            &previous_id,
            keep_existing_password,
        ) {
            Ok(input) => input,
            Err(message) => {
                self.emit_connection_save_finished(
                    false,
                    String::default(),
                    String::from(message.as_str()),
                );
                return;
            }
        };

        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let result = tokio::task::spawn_blocking(move || connections::save_connection(input))
                .await
                .map_err(|error| FileSystemError::Internal(error.to_string()))
                .and_then(|result| result);
            thread.invoke_mut(move |workspace| match result {
                Ok(connection) => {
                    workspace.emit_connections_changed();
                    workspace.emit_connection_save_finished(
                        true,
                        String::from(connection.id.as_str()),
                        String::default(),
                    );
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    workspace
                        .set_last_error(message.to_owned());
                    workspace.emit_connection_save_finished(
                        false,
                        String::default(),
                        String::from(message.as_str()),
                    );
                }
            });
        });
    }

    pub(super) fn connection_details_json_impl(&self, id: String) -> String {
        let Some((connection, has_password)) = connections::get_connection_details(&id) else {
            return String::new();
        };
        let payload = serde_json::json!({
            "id": connection.id,
            "protocol": connection.protocol,
            "host": connection.host,
            "port": connection.port.map(|p| p.to_string()).unwrap_or_default(),
            "username": connection.username.unwrap_or_default(),
            "identityFile": connection.identity_file.unwrap_or_default(),
            "region": connection.region.unwrap_or_default(),
            "bucket": connection.bucket.unwrap_or_default(),
            "useTls": connection.use_tls.unwrap_or(true),
            "pathStyle": connection.path_style.unwrap_or(true),
            "hasPassword": has_password,
        });
        payload.to_string()
    }

    pub(super) fn ssh_config_hosts_json_impl(&self) -> String {
        let hosts = dae_core::fs::sftp::list_ssh_config_hosts();
        serde_json::to_string(&hosts).unwrap_or_else(|_| "[]".to_owned())
    }

    pub(super) fn rclone_remotes_json_impl(&self) -> String {
        let remotes = dae_core::fs::rclone::list_rclone_remotes(None);
        serde_json::to_string(&remotes).unwrap_or_else(|_| "[]".to_owned())
    }

    pub(super) fn rclone_remotes_from_file_json_impl(&self, path: String) -> String {
        let trimmed = path.trim();
        let custom = (!trimmed.is_empty()).then(|| std::path::Path::new(trimmed));
        let remotes = dae_core::fs::rclone::list_rclone_remotes(custom);
        serde_json::to_string(&remotes).unwrap_or_else(|_| "[]".to_owned())
    }


    pub(super) fn delete_connection_impl(&mut self, id: String) {
        let id = id.to_string();
        if id.trim().is_empty() {
            return;
        }
        match connections::delete_connection(id) {
            Ok(()) => {
                self.set_status("Connection removed".to_owned());
                self.emit_connections_changed();
                let kind = "connection_delete".to_owned();
                self.emit_operation_finished(kind, String::default());
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
                let kind = "connection_delete".to_owned();
                self.emit_operation_failed(kind, message);
            }
        }
    }


    pub(super) fn authorize_cloud_account_impl(
        &mut self,
        provider: String,
        client_id: String,
        client_secret: String,
    ) {
        let provider = match CloudProviderKind::parse(provider.to_string().trim()) {
            Ok(provider) => provider,
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.emit_cloud_authorize_finished(false, String::from(message.as_str()));
                return;
            }
        };
        let client_id = client_id.to_string().trim().to_owned();
        if client_id.is_empty() {
            self.emit_cloud_authorize_finished(false, String::from("Enter a Client ID"));
            return;
        }

        let input = AuthorizeCloudAccountInput {
            provider,
            client_id,
            client_secret: optional_string(&client_secret),
        };
        let thread = self.get_thread_handle();
        runtime::spawn(async move {
            let result = cloud_oauth::authorize_cloud_account(input).await;
            thread.invoke_mut(move |workspace| match result {
                Ok(account) => {
                    workspace.emit_connections_changed();
                    workspace
                        .emit_cloud_authorize_finished(true, String::from(account.id.as_str()));
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    workspace
                        .set_last_error(message.to_owned());
                    workspace
                        .emit_cloud_authorize_finished(false, String::from(message.as_str()));
                }
            });
        });
    }


    pub(super) fn delete_cloud_account_impl(&mut self, id: String) {
        let id = id.to_string();
        if id.trim().is_empty() {
            return;
        }
        match cloud_accounts::delete_cloud_account(id) {
            Ok(()) => {
                self.set_status("Cloud account removed".to_owned());
                self.emit_connections_changed();
                let kind = "cloud_delete".to_owned();
                self.emit_operation_finished(kind, String::default());
            }
            Err(error) => {
                let message = friendly_error(&error.to_string());
                self.set_last_error(message.to_owned());
                let kind = "cloud_delete".to_owned();
                self.emit_operation_failed(kind, message);
            }
        }
    }
}
