//! Extension manifest parsing, validation, and discovery.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::FileSystemError;
use crate::fs::actions;

/// Current supported extension manifest API version.
pub const EXTENSION_API_VERSION: u32 = 1;

const MANIFEST_FILE_NAME: &str = "extension.toml";
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_TIMEOUT_MS: u64 = 3_000;
const MIN_OUTPUT_BYTES: usize = 4 * 1024;
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_OUTPUT_BYTES: usize = 256 * 1024;
const MIN_COLUMN_WIDTH: i32 = 60;
const MAX_COLUMN_WIDTH: i32 = 420;
const DEFAULT_COLUMN_WIDTH: i32 = 120;

/// Output rendering format produced by a WLX preview extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewOutputFormat {
    #[default]
    PlainText,
    Markdown,
    Html,
    Json,
}

impl PreviewOutputFormat {
    pub const fn as_kind_str(self) -> &'static str {
        match self {
            Self::PlainText => "plain",
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Json => "plain",
        }
    }
}

/// Text alignment for a WDX custom column cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnAlign {
    #[default]
    Left,
    Right,
}

impl ColumnAlign {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Wire protocol used by an external WDX custom column command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WdxProtocol {
    #[default]
    BatchJson,
    PerFileStdout,
}

/// Specification of one WLX previewer declared in `extension.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PreviewerSpec {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub extensions: Vec<String>,
    pub categories: Vec<String>,
    /// Positive priority overrides built-in previewers for local files.
    /// Zero or negative priority runs as a fallback before hex dump.
    pub priority: i32,
    pub output_format: PreviewOutputFormat,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
}

impl Default for PreviewerSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            extensions: Vec::new(),
            categories: Vec::new(),
            priority: 0,
            output_format: PreviewOutputFormat::PlainText,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_output_bytes: DEFAULT_OUTPUT_BYTES,
        }
    }
}

/// Specification of one WDX metadata column provider declared in `extension.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ColumnProviderSpec {
    pub id: String,
    pub label: String,
    pub width: i32,
    pub align: ColumnAlign,
    pub command: String,
    pub args: Vec<String>,
    pub extensions: Vec<String>,
    pub categories: Vec<String>,
    pub protocol: WdxProtocol,
    pub timeout_ms: u64,
}

impl Default for ColumnProviderSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            width: DEFAULT_COLUMN_WIDTH,
            align: ColumnAlign::Left,
            command: String::new(),
            args: Vec::new(),
            extensions: Vec::new(),
            categories: Vec::new(),
            protocol: WdxProtocol::BatchJson,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

/// Raw `extension.toml` document structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExtensionManifest {
    pub api_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub platforms: Vec<String>,
    pub previewers: Vec<PreviewerSpec>,
    pub columns: Vec<ColumnProviderSpec>,
}

impl Default for ExtensionManifest {
    fn default() -> Self {
        Self {
            api_version: 0,
            id: String::new(),
            name: String::new(),
            version: String::new(),
            description: String::new(),
            enabled: true,
            platforms: Vec::new(),
            previewers: Vec::new(),
            columns: Vec::new(),
        }
    }
}

/// Validated extension manifest ready for registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedManifest {
    pub root_dir: PathBuf,
    pub manifest: ExtensionManifest,
}

/// Builds the canonical namespaced ID for a custom WDX column: `ext:<ext_id>.<col_id>`.
pub fn canonical_column_id(extension_id: &str, column_id: &str) -> String {
    format!("ext:{extension_id}.{column_id}")
}

/// Validates an extension or provider slug: 1..=64 chars of `[a-z0-9._-]`,
/// starting with `[a-z0-9]`, and containing no `..`.
pub fn is_valid_slug(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 || value.contains("..") {
        return false;
    }
    let mut chars = value.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    chars.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Validates a custom column ID stored in `settings.toml` / `views.toml`.
pub fn is_valid_custom_column_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("ext:") else {
        return false;
    };
    if rest.is_empty() || id.len() > 96 || rest.contains("..") {
        return false;
    }
    rest.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Returns the default extensions directory (`DAE_EXTENSIONS_DIR` if non-empty,
/// otherwise `<config_dir>/extensions`).
pub fn default_extensions_dir() -> Result<PathBuf, FileSystemError> {
    if let Some(dir) = std::env::var_os("DAE_EXTENSIONS_DIR").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    Ok(crate::paths::config_dir()?.join("extensions"))
}

fn normalize_extensions(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let cleaned = item.trim().trim_start_matches('.').to_ascii_lowercase();
        if !cleaned.is_empty() && !out.contains(&cleaned) {
            out.push(cleaned);
        }
    }
    out
}

fn normalize_categories(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let cleaned = item.trim().to_ascii_lowercase();
        if !cleaned.is_empty() && !out.contains(&cleaned) {
            out.push(cleaned);
        }
    }
    out
}

fn normalize_platforms(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|item| item.trim().to_ascii_lowercase())
        .filter(|item| matches!(item.as_str(), "windows" | "linux" | "macos"))
        .collect()
}

/// Resolves a manifest command relative to `ext_dir` when it contains a path
/// separator or starts with `.`, rejecting traversal outside `ext_dir`.
/// Bare executable names remain untouched for `PATH` resolution.
pub(crate) fn resolve_command_path(ext_dir: &Path, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty command".to_owned());
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Ok(trimmed.to_owned());
    }
    if trimmed.contains(['/', '\\']) || trimmed.starts_with('.') {
        for component in path.components() {
            if matches!(component, Component::ParentDir) {
                return Err(format!("command escapes extension directory: {trimmed}"));
            }
        }
        let joined = ext_dir.join(path);
        let canonical_dir = fs::canonicalize(ext_dir)
            .map_err(|err| format!("cannot canonicalize extension directory: {err}"))?;
        let canonical_cmd = fs::canonicalize(&joined)
            .map_err(|err| format!("command not found at {}: {err}", joined.display()))?;
        if !canonical_cmd.starts_with(&canonical_dir) {
            return Err(format!("command escapes extension directory: {trimmed}"));
        }
        return Ok(canonical_cmd.to_string_lossy().into_owned());
    }
    Ok(trimmed.to_owned())
}

/// Parses, normalizes, and validates a single `extension.toml` string.
pub fn parse_manifest(toml_text: &str, ext_dir: &Path) -> Result<LoadedManifest, String> {
    let mut manifest: ExtensionManifest =
        toml::from_str(toml_text).map_err(|err| format!("invalid TOML: {err}"))?;

    if manifest.api_version != EXTENSION_API_VERSION {
        return Err(format!(
            "unsupported apiVersion {} (expected {EXTENSION_API_VERSION})",
            manifest.api_version
        ));
    }

    manifest.id = manifest.id.trim().to_owned();
    if !is_valid_slug(&manifest.id) {
        return Err(format!("invalid extension id '{}'", manifest.id));
    }

    manifest.name = manifest.name.trim().to_owned();
    if manifest.name.is_empty() {
        manifest.name = manifest.id.clone();
    }
    manifest.version = manifest.version.trim().to_owned();
    manifest.description = manifest.description.trim().to_owned();
    manifest.platforms = normalize_platforms(manifest.platforms);

    let mut previewer_ids = HashSet::new();
    let mut valid_previewers = Vec::with_capacity(manifest.previewers.len());
    for mut spec in manifest.previewers {
        spec.id = spec.id.trim().to_owned();
        if !is_valid_slug(&spec.id) {
            return Err(format!("invalid previewer id '{}'", spec.id));
        }
        if !previewer_ids.insert(spec.id.clone()) {
            return Err(format!("duplicate previewer id '{}'", spec.id));
        }
        spec.name = spec.name.trim().to_owned();
        if spec.name.is_empty() {
            spec.name = manifest.name.clone();
        }
        spec.command = resolve_command_path(ext_dir, &spec.command)?;
        spec.extensions = normalize_extensions(spec.extensions);
        spec.categories = normalize_categories(spec.categories);
        spec.timeout_ms = spec.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        spec.max_output_bytes = spec
            .max_output_bytes
            .clamp(MIN_OUTPUT_BYTES, MAX_OUTPUT_BYTES);
        valid_previewers.push(spec);
    }
    manifest.previewers = valid_previewers;

    let mut column_ids = HashSet::new();
    let mut valid_columns = Vec::with_capacity(manifest.columns.len());
    for mut spec in manifest.columns {
        spec.id = spec.id.trim().to_owned();
        if !is_valid_slug(&spec.id) {
            return Err(format!("invalid column id '{}'", spec.id));
        }
        if !column_ids.insert(spec.id.clone()) {
            return Err(format!("duplicate column id '{}'", spec.id));
        }
        spec.label = spec.label.trim().to_owned();
        if spec.label.is_empty() {
            spec.label = spec.id.clone();
        }
        spec.width = spec.width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        spec.command = resolve_command_path(ext_dir, &spec.command)?;
        spec.extensions = normalize_extensions(spec.extensions);
        spec.categories = normalize_categories(spec.categories);
        spec.timeout_ms = spec.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        valid_columns.push(spec);
    }
    manifest.columns = valid_columns;

    Ok(LoadedManifest {
        root_dir: ext_dir.to_path_buf(),
        manifest,
    })
}

/// Discovers and validates all enabled, platform-compatible extensions in `dir`.
///
/// Missing `dir` returns an empty list cleanly. Invalid manifests, duplicate
/// extension/column IDs, and unavailable commands are logged and skipped so one
/// bad plugin never breaks startup or other extensions.
pub fn discover_manifests(dir: &Path) -> Vec<LoadedManifest> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            log::warn!(target: "dae::extensions", "cannot read extensions dir {}: {err}", dir.display());
            return Vec::new();
        }
    };

    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_dir())
        .collect();
    subdirs.sort();

    let current_platform = actions::platform_name();
    let mut seen_ext_ids = HashSet::new();
    let mut seen_col_ids = HashSet::new();
    let mut loaded = Vec::new();

    for subdir in subdirs {
        let manifest_path = subdir.join(MANIFEST_FILE_NAME);
        if !manifest_path.is_file() {
            continue;
        }
        let text = match fs::read_to_string(&manifest_path) {
            Ok(text) => text,
            Err(err) => {
                log::warn!(
                    target: "dae::extensions",
                    "failed to read {}: {err}",
                    manifest_path.display()
                );
                continue;
            }
        };
        let mut parsed = match parse_manifest(&text, &subdir) {
            Ok(parsed) => parsed,
            Err(reason) => {
                log::warn!(
                    target: "dae::extensions",
                    "skipping invalid manifest {}: {reason}",
                    manifest_path.display()
                );
                continue;
            }
        };
        if !parsed.manifest.enabled {
            continue;
        }
        if !parsed.manifest.platforms.is_empty()
            && !parsed
                .manifest
                .platforms
                .iter()
                .any(|p| p == current_platform)
        {
            continue;
        }
        if !seen_ext_ids.insert(parsed.manifest.id.clone()) {
            log::warn!(
                target: "dae::extensions",
                "skipping duplicate extension id '{}' at {}",
                parsed.manifest.id,
                manifest_path.display()
            );
            continue;
        }

        // Filter out individual providers whose commands are missing on this host.
        parsed.manifest.previewers.retain(|spec| {
            let ok = actions::command_available(&spec.command);
            if !ok {
                log::warn!(
                    target: "dae::extensions",
                    "previewer '{}.{}' skipped: command not found ({})",
                    parsed.manifest.id,
                    spec.id,
                    spec.command
                );
            }
            ok
        });
        parsed.manifest.columns.retain(|spec| {
            let full_id = canonical_column_id(&parsed.manifest.id, &spec.id);
            if !seen_col_ids.insert(full_id.clone()) {
                log::warn!(
                    target: "dae::extensions",
                    "column '{full_id}' skipped: duplicate id"
                );
                return false;
            }
            let ok = actions::command_available(&spec.command);
            if !ok {
                log::warn!(
                    target: "dae::extensions",
                    "column '{full_id}' skipped: command not found ({})",
                    spec.command
                );
            }
            ok
        });

        loaded.push(parsed);
    }

    loaded
}
