//! Reads `rclone.conf` INI profiles so users can import S3 / R2 / MinIO / SFTP /
//! WebDAV / FTP / SMB remotes into `ConnectDialog` with one click.

use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RcloneRemote {
    pub name: String,
    /// One of `"s3"`, `"sftp"`, `"webdav"`, `"ftp"`, `"smb"`.
    pub protocol: String,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    /// Plaintext secret (e.g. S3 `secret_access_key`). Empty for obscured passwords.
    pub password: String,
    /// True when `rclone.conf` held an obscured password (`pass = ...`) the user should re-enter.
    pub password_obscured: bool,
    pub region: String,
    pub bucket: String,
    pub use_tls: bool,
    pub path_style: bool,
    pub identity_file: String,
}

pub fn default_rclone_conf_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RCLONE_CONFIG").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    if let Some(cfg) = dirs::config_dir() {
        let candidate = cfg.join("rclone").join("rclone.conf");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    dirs::home_dir().map(|h| h.join(".config").join("rclone").join("rclone.conf"))
}

pub fn list_rclone_remotes(custom_path: Option<&Path>) -> Vec<RcloneRemote> {
    let path = match custom_path {
        Some(p) => Some(p.to_path_buf()),
        None => default_rclone_conf_path(),
    };
    let Some(path) = path else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_rclone_conf(&text)
}

fn split_endpoint_host_port(raw: &str, default_tls: bool) -> (String, Option<u16>, bool) {
    let mut s = raw.trim();
    let mut use_tls = default_tls;
    if let Some(rest) = s.strip_prefix("https://") {
        use_tls = true;
        s = rest;
    } else if let Some(rest) = s.strip_prefix("http://") {
        use_tls = false;
        s = rest;
    }
    let authority = s.split('/').next().unwrap_or(s);
    if authority.starts_with('[')
        && let Some(end) = authority.find(']')
    {
        let host = authority[..=end].to_owned();
        let port = authority[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok());
        return (host, port, use_tls);
    }
    if let Some((h, p)) = authority.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h.to_owned(), Some(port), use_tls);
    }
    (authority.to_owned(), None, use_tls)
}

pub fn parse_rclone_conf(text: &str) -> Vec<RcloneRemote> {
    let mut sections: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_map: HashMap<String, String> = HashMap::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() > 2 {
            if let Some(prev) = current_name.take() {
                sections.push((prev, std::mem::take(&mut current_map)));
            }
            current_name = Some(line[1..line.len() - 1].trim().to_owned());
            continue;
        }
        if current_name.is_some()
            && let Some((k, v)) = line.split_once('=')
        {
            current_map.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    if let Some(last) = current_name {
        sections.push((last, current_map));
    }

    let mut out = Vec::new();
    for (name, kv) in sections {
        let rtype = kv.get("type").map(String::as_str).unwrap_or("").to_ascii_lowercase();
        let get = |k: &str| kv.get(k).cloned().unwrap_or_default();
        match rtype.as_str() {
            "s3" => {
                let provider = get("provider").to_ascii_lowercase();
                let region = if !get("region").is_empty() {
                    get("region")
                } else if provider == "cloudflare" {
                    "auto".to_owned()
                } else {
                    "us-east-1".to_owned()
                };
                let raw_endpoint = if !get("endpoint").is_empty() {
                    get("endpoint")
                } else if provider == "aws" || provider.is_empty() {
                    format!("s3.{region}.amazonaws.com")
                } else {
                    String::new()
                };
                if raw_endpoint.is_empty() {
                    continue;
                }
                let (host, port, use_tls) = split_endpoint_host_port(&raw_endpoint, true);
                let path_style = match get("force_path_style").to_ascii_lowercase().as_str() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => provider != "aws" && !host.ends_with(".amazonaws.com"),
                };
                out.push(RcloneRemote {
                    name,
                    protocol: "s3".to_owned(),
                    host,
                    port,
                    username: get("access_key_id"),
                    password: get("secret_access_key"),
                    password_obscured: false,
                    region,
                    bucket: get("bucket"),
                    use_tls,
                    path_style,
                    identity_file: String::new(),
                });
            }
            "sftp" => {
                let host = get("host");
                if host.is_empty() {
                    continue;
                }
                let port = get("port").parse::<u16>().ok();
                let obscured = !get("pass").is_empty();
                out.push(RcloneRemote {
                    name,
                    protocol: "sftp".to_owned(),
                    host,
                    port,
                    username: get("user"),
                    password: String::new(),
                    password_obscured: obscured,
                    region: String::new(),
                    bucket: String::new(),
                    use_tls: true,
                    path_style: false,
                    identity_file: get("key_file"),
                });
            }
            "webdav" => {
                let raw_url = get("url");
                if raw_url.is_empty() {
                    continue;
                }
                let (host, port, use_tls) = split_endpoint_host_port(&raw_url, true);
                let obscured = !get("pass").is_empty();
                out.push(RcloneRemote {
                    name,
                    protocol: "webdav".to_owned(),
                    host,
                    port: port.or(Some(if use_tls { 443 } else { 80 })),
                    username: get("user"),
                    password: String::new(),
                    password_obscured: obscured,
                    region: String::new(),
                    bucket: String::new(),
                    use_tls,
                    path_style: false,
                    identity_file: String::new(),
                });
            }
            "ftp" => {
                let host = get("host");
                if host.is_empty() {
                    continue;
                }
                let port = get("port").parse::<u16>().ok();
                let explicit_tls = get("explicit_tls").eq_ignore_ascii_case("true");
                let obscured = !get("pass").is_empty();
                out.push(RcloneRemote {
                    name,
                    protocol: if explicit_tls { "ftps" } else { "ftp" }.to_owned(),
                    host,
                    port,
                    username: get("user"),
                    password: String::new(),
                    password_obscured: obscured,
                    region: String::new(),
                    bucket: String::new(),
                    use_tls: explicit_tls,
                    path_style: false,
                    identity_file: String::new(),
                });
            }
            "smb" => {
                let host = get("host");
                if host.is_empty() {
                    continue;
                }
                let port = get("port").parse::<u16>().ok();
                let obscured = !get("pass").is_empty();
                out.push(RcloneRemote {
                    name,
                    protocol: "smb".to_owned(),
                    host,
                    port,
                    username: get("user"),
                    password: String::new(),
                    password_obscured: obscured,
                    region: String::new(),
                    bucket: String::new(),
                    use_tls: false,
                    path_style: false,
                    identity_file: String::new(),
                });
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_s3_r2_minio_sftp_webdav_ftp_and_smb() {
        let conf = r#"
[r2prod]
type = s3
provider = Cloudflare
access_key_id = r2ak
secret_access_key = r2sk
endpoint = https://abc123.r2.cloudflarestorage.com

[minio]
type = s3
provider = Minio
endpoint = http://127.0.0.1:9000
access_key_id = minioadmin
secret_access_key = miniosecret
force_path_style = true

[aws]
type = s3
provider = AWS
region = ap-southeast-1
access_key_id = AKIA
secret_access_key = SECRET

[box]
type = sftp
host = box.local
port = 2222
user = dev
key_file = ~/.ssh/id_ed25519
pass = obscured123

[dav]
type = webdav
url = https://dav.example.com/dav
user = alice
pass = obscured456

[ftpbox]
type = ftp
host = ftp.example.com
user = bob
explicit_tls = true

[nas]
type = smb
host = nas.local
user = carol
"#;
        let list = parse_rclone_conf(conf);
        assert_eq!(list.len(), 7);

        assert_eq!(list[0].name, "r2prod");
        assert_eq!(list[0].protocol, "s3");
        assert_eq!(list[0].host, "abc123.r2.cloudflarestorage.com");
        assert_eq!(list[0].region, "auto");
        assert!(list[0].use_tls);
        assert!(list[0].path_style);
        assert_eq!(list[0].username, "r2ak");
        assert_eq!(list[0].password, "r2sk");

        assert_eq!(list[1].name, "minio");
        assert_eq!(list[1].host, "127.0.0.1");
        assert_eq!(list[1].port, Some(9000));
        assert!(!list[1].use_tls);
        assert!(list[1].path_style);

        assert_eq!(list[2].name, "aws");
        assert_eq!(list[2].host, "s3.ap-southeast-1.amazonaws.com");
        assert!(!list[2].path_style);

        assert_eq!(list[3].protocol, "sftp");
        assert_eq!(list[3].port, Some(2222));
        assert_eq!(list[3].identity_file, "~/.ssh/id_ed25519");
        assert!(list[3].password_obscured);

        assert_eq!(list[4].protocol, "webdav");
        assert_eq!(list[4].port, Some(443));
        assert!(list[4].password_obscured);

        assert_eq!(list[5].protocol, "ftps");
        assert_eq!(list[6].protocol, "smb");
    }
}
