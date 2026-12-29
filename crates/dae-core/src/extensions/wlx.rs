//! WLX previewer extension contract, external runner, and HTML sanitizer.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::FileSystemError;
use crate::fs::vfs::CancellationToken;

use super::manifest::{PreviewOutputFormat, PreviewerSpec};

/// Input context handed to a WLX preview extension.
#[derive(Debug, Clone)]
pub struct PreviewRequest {
    pub path: String,
    pub name: String,
    pub category: String,
    pub dark: bool,
    pub width: u32,
    pub height: u32,
}

/// Output returned by a WLX preview extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewOutput {
    pub format: PreviewOutputFormat,
    pub title: Option<String>,
    pub content: String,
    pub truncated: bool,
    pub provider_id: String,
    pub provider_name: String,
}

/// Contract implemented by built-in or external WLX previewers.
pub trait PreviewExtension: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn priority(&self) -> i32;
    fn matches(&self, path: &str, name: &str, category: &str) -> bool;
    fn render(
        &self,
        req: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Result<Option<PreviewOutput>, FileSystemError>;
}

/// External process-backed WLX previewer spawned directly without a shell.
pub struct ExternalPreviewer {
    full_id: String,
    spec: PreviewerSpec,
}

impl ExternalPreviewer {
    pub fn new(extension_id: &str, spec: PreviewerSpec) -> Self {
        Self {
            full_id: format!("{extension_id}.{}", spec.id),
            spec,
        }
    }

    fn expand_args(&self, req: &PreviewRequest) -> Vec<String> {
        let dir = Path::new(&req.path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let theme = if req.dark { "dark" } else { "light" };
        let width = req.width.to_string();
        let height = req.height.to_string();

        self.spec
            .args
            .iter()
            .map(|arg| {
                arg.replace("%f", &req.path)
                    .replace("%d", &dir)
                    .replace("%n", &req.name)
                    .replace("%t", theme)
                    .replace("%w", &width)
                    .replace("%h", &height)
            })
            .collect()
    }
}

impl PreviewExtension for ExternalPreviewer {
    fn id(&self) -> &str {
        &self.full_id
    }

    fn name(&self) -> &str {
        &self.spec.name
    }

    fn priority(&self) -> i32 {
        self.spec.priority
    }

    fn matches(&self, _path: &str, name: &str, category: &str) -> bool {
        if !self.spec.extensions.is_empty() {
            let ext = Path::new(name)
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase());
            let ext_hit = ext
                .as_deref()
                .is_some_and(|e| self.spec.extensions.iter().any(|allowed| allowed == e));
            if !ext_hit {
                return false;
            }
        }
        if !self.spec.categories.is_empty() {
            let cat_lower = category.to_ascii_lowercase();
            let cat_hit = self
                .spec
                .categories
                .iter()
                .any(|allowed| allowed == &cat_lower);
            if !cat_hit {
                return false;
            }
        }
        true
    }

    fn render(
        &self,
        req: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Result<Option<PreviewOutput>, FileSystemError> {
        if cancel.is_cancelled() {
            return Ok(None);
        }

        let mut command = Command::new(&self.spec.command);
        command
            .args(self.expand_args(req))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(FileSystemError::from)?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        };

        let limit = self.spec.max_output_bytes;
        let (tx, rx) = mpsc::channel();
        let reader_handle = thread::spawn(move || {
            let mut buf = Vec::with_capacity(limit.min(64 * 1024));
            let mut truncated = false;
            let mut limited = stdout.take(limit.saturating_add(1) as u64);
            let _ = limited.read_to_end(&mut buf);
            if buf.len() > limit {
                buf.truncate(limit);
                truncated = true;
            }
            let _ = tx.send((buf, truncated));
        });

        let deadline = Instant::now() + Duration::from_millis(self.spec.timeout_ms);
        let status = loop {
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                // Do not join reader_handle: a grandchild process may still hold stdout open.
                return Ok(None);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        // Do not join reader_handle: a grandchild process may still hold stdout open.
                        return Err(FileSystemError::Internal(format!(
                            "extension.preview_timeout:{}",
                            self.full_id
                        )));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(FileSystemError::from(err));
                }
            }
        };

        let (bytes, truncated) = rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
        let _ = reader_handle.join();

        if !status.success() || bytes.is_empty() {
            return Ok(None);
        }

        let raw_text = String::from_utf8_lossy(&bytes).into_owned();
        if raw_text.trim().is_empty() {
            return Ok(None);
        }

        let (format, title, content) = parse_output(self.spec.output_format, raw_text);
        let final_content = match format {
            PreviewOutputFormat::Html => sanitize_preview_html(&content),
            _ => content,
        };
        if final_content.trim().is_empty() {
            return Ok(None);
        }

        Ok(Some(PreviewOutput {
            format,
            title,
            content: final_content,
            truncated,
            provider_id: self.full_id.clone(),
            provider_name: self.spec.name.clone(),
        }))
    }
}

fn parse_output(
    configured: PreviewOutputFormat,
    raw: String,
) -> (PreviewOutputFormat, Option<String>, String) {
    if configured != PreviewOutputFormat::Json {
        return (configured, None, raw);
    }

    if let Ok(value) = serde_json::from_str::<Value>(&raw) {
        if let Some(obj) = value.as_object() {
            let content = obj
                .get("content")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(content) = content {
                let format = match obj.get("format").and_then(Value::as_str) {
                    Some("markdown") | Some("md") => PreviewOutputFormat::Markdown,
                    Some("html") => PreviewOutputFormat::Html,
                    _ => PreviewOutputFormat::PlainText,
                };
                let title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                return (format, title, content);
            }
        }
        if let Ok(pretty) = serde_json::to_string_pretty(&value) {
            return (PreviewOutputFormat::PlainText, None, pretty);
        }
    }

    (PreviewOutputFormat::PlainText, None, raw)
}

/// Sanitizes extension-supplied HTML for safe display inside QML `Text`
/// (`RichText` mode).
///
/// Strips dangerous container elements (`<script>`, `<style>`, `<iframe>`,
/// `<object>`, `<embed>`) along with their contents, drops event-handler
/// attributes (`on*=`), and neutralizes `javascript:` / `vbscript:` /
/// `data:text/html` URL attributes.
pub fn sanitize_preview_html(input: &str) -> String {
    const STRIP_CONTAINERS: &[&str] = &["script", "style", "iframe", "object", "embed"];

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let next = input[i..]
                .find('<')
                .map_or(input.len(), |offset| i + offset);
            out.push_str(&input[i..next]);
            i = next;
            continue;
        }

        let Some(tag_rel_end) = find_tag_end(input, i) else {
            // Unclosed `<`, escape it so it cannot swallow later markup.
            out.push_str("&lt;");
            i += 1;
            continue;
        };
        let tag_end = i + tag_rel_end;
        let inner = input[i + 1..tag_end].trim();

        if inner.starts_with('!') {
            // Drop HTML comments / doctypes / declarations.
            i = tag_end + 1;
            continue;
        }

        let (is_closing, name_src) = if let Some(rest) = inner.strip_prefix('/') {
            (true, rest.trim_start())
        } else {
            (false, inner)
        };
        let tag_name_len = name_src
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            .count();
        let tag_name = name_src[..tag_name_len].to_ascii_lowercase();

        if !is_closing && STRIP_CONTAINERS.contains(&tag_name.as_str()) {
            let self_closing = inner.ends_with('/');
            if self_closing {
                i = tag_end + 1;
            } else {
                i = skip_until_closing_tag(input, tag_end + 1, &tag_name);
            }
            continue;
        }
        if is_closing && STRIP_CONTAINERS.contains(&tag_name.as_str()) {
            i = tag_end + 1;
            continue;
        }

        if is_closing {
            out.push_str("</");
            out.push_str(&tag_name);
            out.push('>');
        } else {
            let attrs_src = &name_src[tag_name_len..];
            let sanitized_attrs = sanitize_attributes(attrs_src);
            out.push('<');
            out.push_str(&tag_name);
            out.push_str(&sanitized_attrs);
            if inner.trim_end().ends_with('/') {
                out.push_str(" /");
            }
            out.push('>');
        }
        i = tag_end + 1;
    }

    out
}

fn find_tag_end(input: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, b) in input[start + 1..].bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(offset + 1),
            None => {}
        }
    }
    None
}

fn skip_until_closing_tag(input: &str, mut from: usize, tag_name: &str) -> usize {
    let lower = input.to_ascii_lowercase();
    let needle = format!("</{tag_name}");
    while let Some(rel) = lower[from..].find(&needle) {
        let abs = from + rel;
        let after = abs + needle.len();
        if let Some(ch) = lower[after..].bytes().next()
            && !ch.is_ascii_whitespace()
            && ch != b'>'
        {
            from = after;
            continue;
        }
        if let Some(close_rel) = lower[after..].find('>') {
            return after + close_rel + 1;
        }
        return input.len();
    }
    input.len()
}

fn sanitize_attributes(raw: &str) -> String {
    let mut out = String::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let attr_name = &raw[name_start..i];
        let attr_lower = attr_name.to_ascii_lowercase();

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let attr_value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let val = &raw[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(val)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                Some(&raw[val_start..i])
            }
        } else {
            None
        };

        if attr_lower.starts_with("on") || attr_lower == "srcdoc" || attr_lower == "formaction" {
            continue;
        }
        if matches!(attr_lower.as_str(), "href" | "src" | "xlink:href" | "action")
            && let Some(val) = attr_value
            && is_unsafe_uri(val)
        {
            continue;
        }

        out.push(' ');
        out.push_str(attr_name);
        if let Some(val) = attr_value {
            out.push_str("=\"");
            out.push_str(&val.replace('"', "&quot;"));
            out.push('"');
        }
    }

    out
}

fn is_unsafe_uri(value: &str) -> bool {
    let compact: String = value
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && !ch.is_control())
        .collect::<String>()
        .to_ascii_lowercase();
    compact.starts_with("javascript:")
        || compact.starts_with("vbscript:")
        || compact.starts_with("data:text/html")
}
