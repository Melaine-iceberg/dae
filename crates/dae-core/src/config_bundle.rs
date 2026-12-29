//! Portable configuration bundle export and import (`.zip`).
//!
//! Packages user-owned configuration that is safe to move across machines:
//! keyboard shortcuts, custom actions, tag definitions, named workspaces,
//! bulk-rename presets, and user template files. Passwords, keyring entries,
//! saved remote connections, cloud accounts, rclone tokens, and file indices
//! are deliberately excluded.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::FileSystemError;
use crate::fs::atomic::write_atomic;
use crate::fs::bulk_rename::{self, BulkRenamePreset};
use crate::fs::tags::TagStore;
use crate::fs::templates;
use crate::fs::workspaces::{self, NamedWorkspace};
use crate::settings::{self, AppSettings, CustomAction};

pub const BUNDLE_SCHEMA_VERSION: u32 = 1;
pub const MAX_TEMPLATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_TEMPLATE_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

const MANIFEST_ENTRY: &str = "manifest.json";
const SHORTCUTS_ENTRY: &str = "shortcuts.json";
const ACTIONS_ENTRY: &str = "actions.json";
const TAGS_ENTRY: &str = "tags.toml";
const WORKSPACES_ENTRY: &str = "workspaces.json";
const PRESETS_ENTRY: &str = "bulk-rename-presets.json";
const TEMPLATES_PREFIX: &str = "templates/";

const WORKSPACES_FILE_NAME: &str = "workspaces.json";
const PRESETS_FILE_NAME: &str = "bulk-rename-presets.json";
const MAX_PRESETS: usize = 40;
const MAX_JSON_ENTRY_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BundleManifest {
    pub schema_version: u32,
    pub app_version: String,
    pub exported_at: u64,
    pub includes: BundleIncludes,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BundleIncludes {
    pub shortcuts: bool,
    pub actions: bool,
    pub tags: bool,
    pub workspaces: bool,
    pub bulk_rename_presets: bool,
    pub templates: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    pub shortcuts: usize,
    pub actions: usize,
    pub tags: usize,
    pub workspaces: usize,
    pub presets: usize,
    pub templates: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub shortcuts: usize,
    pub actions: usize,
    pub tags_added: usize,
    pub tags_updated: usize,
    pub workspaces: usize,
    pub presets: usize,
    pub templates: usize,
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn zip_err(error: zip::result::ZipError) -> FileSystemError {
    FileSystemError::Io(error.to_string())
}

fn invalid_input(code: &str) -> FileSystemError {
    FileSystemError::InvalidInput(code.to_owned())
}

/// Exports the live user configuration into `dest_zip`.
pub fn export_bundle(dest_zip: &Path) -> Result<ExportReport, FileSystemError> {
    let settings = settings::load_settings()?;
    let config_dir = crate::paths::config_dir()?;
    let tag_store = TagStore::app().unwrap_or_else(|| TagStore::new(config_dir.clone()));
    let workspaces_path = config_dir.join(WORKSPACES_FILE_NAME);
    let presets_path = config_dir.join(PRESETS_FILE_NAME);
    let templates_dir = templates::directory()?;
    export_bundle_with(
        dest_zip,
        &settings,
        &tag_store,
        &workspaces_path,
        &presets_path,
        &templates_dir,
    )
}

/// Imports a configuration bundle from `src_zip` into the live user config.
pub fn import_bundle(src_zip: &Path) -> Result<ImportReport, FileSystemError> {
    let base_settings = settings::load_settings()?;
    let config_dir = crate::paths::config_dir()?;
    let tag_store = TagStore::app().unwrap_or_else(|| TagStore::new(config_dir.clone()));
    let workspaces_path = config_dir.join(WORKSPACES_FILE_NAME);
    let presets_path = config_dir.join(PRESETS_FILE_NAME);
    let templates_dir = templates::directory()?;
    import_bundle_with(
        src_zip,
        base_settings,
        settings::save_settings,
        &tag_store,
        &workspaces_path,
        &presets_path,
        &templates_dir,
    )
}

pub(crate) fn export_bundle_with(
    dest_zip: &Path,
    settings: &AppSettings,
    tag_store: &TagStore,
    workspaces_path: &Path,
    presets_path: &Path,
    templates_dir: &Path,
) -> Result<ExportReport, FileSystemError> {
    if dest_zip.as_os_str().is_empty() {
        return Err(invalid_input("config_bundle.empty_path"));
    }

    let workspaces_list = workspaces::load_all_from(workspaces_path)?;
    let presets_list = load_presets_from(presets_path);
    let tag_count = tag_store.definitions().len();

    let tags_bytes = {
        let tmp = tempfile::NamedTempFile::new()?;
        tag_store.export_to(tmp.path())?;
        fs::read(tmp.path())?
    };

    let mut template_files = Vec::new();
    let mut total_template_bytes = 0u64;
    collect_template_files(
        templates_dir,
        templates_dir,
        &mut template_files,
        &mut total_template_bytes,
    )?;

    let report = ExportReport {
        shortcuts: settings.shortcuts.len(),
        actions: settings.actions.len(),
        tags: tag_count,
        workspaces: workspaces_list.len(),
        presets: presets_list.len(),
        templates: template_files.len(),
    };

    let manifest = BundleManifest {
        schema_version: BUNDLE_SCHEMA_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        exported_at: now_millis(),
        includes: BundleIncludes {
            shortcuts: true,
            actions: true,
            tags: true,
            workspaces: true,
            bulk_rename_presets: true,
            templates: !template_files.is_empty(),
        },
    };

    let parent = dest_zip
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp_file = tempfile::NamedTempFile::new_in(parent)?;

    let write_result = (|| -> Result<(), FileSystemError> {
        let mut writer = ZipWriter::new(temp_file.as_file_mut());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        write_json_entry(&mut writer, MANIFEST_ENTRY, &manifest, options)?;
        write_json_entry(&mut writer, SHORTCUTS_ENTRY, &settings.shortcuts, options)?;
        write_json_entry(&mut writer, ACTIONS_ENTRY, &settings.actions, options)?;

        writer.start_file(TAGS_ENTRY, options).map_err(zip_err)?;
        writer.write_all(&tags_bytes)?;

        write_json_entry(&mut writer, WORKSPACES_ENTRY, &workspaces_list, options)?;
        write_json_entry(&mut writer, PRESETS_ENTRY, &presets_list, options)?;

        for (rel_path, full_path) in &template_files {
            let entry_name = format!("{TEMPLATES_PREFIX}{rel_path}");
            let mut file = File::open(full_path)?;
            writer.start_file(entry_name, options).map_err(zip_err)?;
            std::io::copy(&mut file, &mut writer)?;
        }

        writer.finish().map_err(zip_err)?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = temp_file.close();
        return Err(error);
    }

    temp_file
        .as_file()
        .sync_all()
        .map_err(|error| FileSystemError::Io(error.to_string()))?;
    temp_file
        .persist(dest_zip)
        .map_err(|error| FileSystemError::Io(error.error.to_string()))?;

    Ok(report)
}

pub(crate) fn import_bundle_with<F>(
    src_zip: &Path,
    mut settings: AppSettings,
    save_settings_fn: F,
    tag_store: &TagStore,
    workspaces_path: &Path,
    presets_path: &Path,
    templates_dir: &Path,
) -> Result<ImportReport, FileSystemError>
where
    F: FnOnce(AppSettings) -> Result<AppSettings, FileSystemError>,
{
    let file = File::open(src_zip)?;
    let mut archive = ZipArchive::new(file).map_err(zip_err)?;

    // Validate manifest first before mutating anything on disk.
    let manifest_bytes = read_entry_capped(&mut archive, MANIFEST_ENTRY, MAX_JSON_ENTRY_BYTES)?
        .ok_or_else(|| invalid_input("config_bundle.invalid_manifest"))?;
    let manifest: BundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| invalid_input("config_bundle.invalid_manifest"))?;
    if manifest.schema_version != BUNDLE_SCHEMA_VERSION {
        return Err(invalid_input("config_bundle.unsupported_version"));
    }

    // Validate every template entry path and total size before writing any file.
    let mut template_entries = Vec::new();
    let mut total_template_bytes = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_err)?;
        let raw_name = entry.name().map_err(zip_err)?.into_owned();
        if !raw_name.starts_with(TEMPLATES_PREFIX) {
            continue;
        }
        let rel = &raw_name[TEMPLATES_PREFIX.len()..];
        if entry.is_dir() {
            if !rel.is_empty() {
                let trimmed = rel.trim_end_matches('/');
                if !trimmed.is_empty() {
                    validate_template_rel_path(trimmed)?;
                }
            }
            continue;
        }
        let clean_rel = validate_template_rel_path(rel)?;
        let declared_size = entry.size();
        if declared_size > MAX_TEMPLATE_FILE_BYTES {
            return Err(invalid_input("config_bundle.template_too_large"));
        }
        total_template_bytes = total_template_bytes.saturating_add(declared_size);
        if total_template_bytes > MAX_TEMPLATE_TOTAL_BYTES {
            return Err(invalid_input("config_bundle.template_too_large"));
        }
        template_entries.push((raw_name, clean_rel));
    }

    // Parse all structured entries before applying mutations.
    let shortcuts: Option<HashMap<String, String>> =
        read_json_entry(&mut archive, SHORTCUTS_ENTRY)?;
    let actions: Option<Vec<CustomAction>> = read_json_entry(&mut archive, ACTIONS_ENTRY)?;
    let tags_bytes: Option<Vec<u8>> =
        read_entry_capped(&mut archive, TAGS_ENTRY, MAX_JSON_ENTRY_BYTES)?;
    let workspaces_in: Option<Vec<NamedWorkspace>> =
        read_json_entry(&mut archive, WORKSPACES_ENTRY)?;
    let presets_in: Option<Vec<BulkRenamePreset>> =
        read_json_entry(&mut archive, PRESETS_ENTRY)?;

    // Read template contents with hard caps to guard against forged ZIP headers.
    let mut templates_payload = Vec::with_capacity(template_entries.len());
    let mut actual_total = 0u64;
    for (raw_name, rel_path) in template_entries {
        let entry = archive.by_name(&raw_name).map_err(zip_err)?;
        let mut bytes = Vec::new();
        entry
            .take(MAX_TEMPLATE_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if (bytes.len() as u64) > MAX_TEMPLATE_FILE_BYTES {
            return Err(invalid_input("config_bundle.template_too_large"));
        }
        actual_total = actual_total.saturating_add(bytes.len() as u64);
        if actual_total > MAX_TEMPLATE_TOTAL_BYTES {
            return Err(invalid_input("config_bundle.template_too_large"));
        }
        templates_payload.push((rel_path, bytes));
    }

    let mut report = ImportReport::default();

    // 1. Shortcuts and custom actions.
    let mut settings_dirty = false;
    if let Some(imported_shortcuts) = shortcuts {
        report.shortcuts = imported_shortcuts.len();
        for (id, binding) in imported_shortcuts {
            settings.shortcuts.insert(id, binding);
        }
        settings_dirty = true;
    }
    if let Some(imported_actions) = actions {
        report.actions = imported_actions.len();
        for incoming in imported_actions {
            if let Some(existing) = settings.actions.iter_mut().find(|a| a.id == incoming.id) {
                *existing = incoming;
            } else {
                settings.actions.push(incoming);
            }
        }
        settings_dirty = true;
    }
    if settings_dirty {
        save_settings_fn(settings)?;
    }

    // 2. Tag definitions.
    if let Some(bytes) = tags_bytes {
        let mut tmp = tempfile::NamedTempFile::new()?;
        tmp.write_all(&bytes)?;
        tmp.flush()?;
        let tag_report = tag_store.import_from(tmp.path())?;
        report.tags_added = tag_report.added;
        report.tags_updated = tag_report.updated;
    }

    // 3. Workspaces.
    if let Some(imported_workspaces) = workspaces_in {
        report.workspaces = imported_workspaces.len();
        let mut existing = workspaces::load_all_from(workspaces_path)?;
        for incoming in imported_workspaces {
            if let Some(slot) = existing.iter_mut().find(|item| {
                item.id == incoming.id || item.name.eq_ignore_ascii_case(&incoming.name)
            }) {
                *slot = incoming;
            } else {
                existing.push(incoming);
            }
        }
        workspaces::write_all_to(workspaces_path, &existing)?;
    }

    // 4. Bulk-rename presets.
    if let Some(imported_presets) = presets_in {
        report.presets = imported_presets.len();
        let mut existing = load_presets_from(presets_path);
        for incoming in imported_presets {
            if let Some(slot) = existing
                .iter_mut()
                .find(|item| item.id == incoming.id || item.name == incoming.name)
            {
                let keep_id = slot.id.clone();
                *slot = incoming;
                if !keep_id.is_empty() {
                    slot.id = keep_id;
                }
            } else {
                existing.insert(0, incoming);
            }
        }
        existing.truncate(MAX_PRESETS);
        save_presets_to(presets_path, &existing)?;
    }

    // 5. Templates.
    if !templates_payload.is_empty() {
        fs::create_dir_all(templates_dir)?;
        for (rel_path, bytes) in templates_payload {
            let dest = templates_dir.join(&rel_path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            write_atomic(&dest, &bytes)?;
            report.templates += 1;
        }
    }

    Ok(report)
}

fn write_json_entry<W: Write + std::io::Seek, T: Serialize>(
    writer: &mut ZipWriter<W>,
    name: &str,
    value: &T,
    options: SimpleFileOptions,
) -> Result<(), FileSystemError> {
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| FileSystemError::Internal(error.to_string()))?;
    writer.start_file(name, options).map_err(zip_err)?;
    writer.write_all(&bytes)?;
    Ok(())
}

fn read_entry_capped<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, FileSystemError> {
    let entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(zip_err(error)),
    };
    let mut bytes = Vec::new();
    entry.take(limit + 1).read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > limit {
        return Err(invalid_input("config_bundle.invalid_manifest"));
    }
    Ok(Some(bytes))
}

fn read_json_entry<R: Read + std::io::Seek, T: for<'de> Deserialize<'de>>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<T>, FileSystemError> {
    let Some(bytes) = read_entry_capped(archive, name, MAX_JSON_ENTRY_BYTES)? else {
        return Ok(None);
    };
    let parsed = serde_json::from_slice(&bytes)
        .map_err(|_| invalid_input("config_bundle.invalid_manifest"))?;
    Ok(Some(parsed))
}

fn validate_template_rel_path(raw: &str) -> Result<PathBuf, FileSystemError> {
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains(':')
    {
        return Err(invalid_input("config_bundle.unsafe_template_path"));
    }
    let path = Path::new(raw);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => return Err(invalid_input("config_bundle.unsafe_template_path")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(invalid_input("config_bundle.unsafe_template_path"));
    }
    Ok(clean)
}

fn collect_template_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf)>,
    total_bytes: &mut u64,
) -> Result<(), FileSystemError> {
    let entries = match fs::read_dir(current) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };

    let mut children = Vec::new();
    for entry in entries {
        children.push(entry?);
    }
    children.sort_by_key(|entry| entry.file_name());

    for entry in children {
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_template_files(root, &path, out, total_bytes)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let size = entry.metadata()?.len();
        if size > MAX_TEMPLATE_FILE_BYTES
            || total_bytes.saturating_add(size) > MAX_TEMPLATE_TOTAL_BYTES
        {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        if rel_str.is_empty() {
            continue;
        }
        *total_bytes = total_bytes.saturating_add(size);
        out.push((rel_str, path));
    }
    Ok(())
}

fn load_presets_from(path: &Path) -> Vec<BulkRenamePreset> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

fn save_presets_to(path: &Path, presets: &[BulkRenamePreset]) -> Result<(), FileSystemError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(presets)
        .map_err(|error| FileSystemError::Internal(error.to_string()))?;
    write_atomic(path, json.as_bytes())
}

/// Ensures `bulk_rename::load_presets` stays linked cleanly alongside the
/// config-bundle preset schema.
#[allow(dead_code)]
fn _assert_preset_type(_: fn() -> Vec<bulk_rename::BulkRenamePreset>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::workspaces::WorkspaceLayout;
    use std::cell::RefCell;

    fn sample_settings() -> AppSettings {
        let mut settings = AppSettings::default();
        settings
            .shortcuts
            .insert("explorer.copy".to_owned(), "Mod+Shift+C".to_owned());
        settings.actions.push(CustomAction {
            id: "fmt-rust".to_owned(),
            name: "Format Rust".to_owned(),
            command: "rustfmt".to_owned(),
            args: vec!["{path}".to_owned()],
            selection: "file".to_owned(),
            categories: Vec::new(),
            extensions: vec!["rs".to_owned()],
            platforms: Vec::new(),
            glyph: "code".to_owned(),
            placement: "submenu".to_owned(),
            terminal: false,
        });
        settings
    }

    #[test]
    fn round_trips_full_bundle_without_credentials() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_cfg = dir.path().join("src");
        let dst_cfg = dir.path().join("dst");
        fs::create_dir_all(src_cfg.join("templates/nested")).unwrap();
        fs::create_dir_all(&dst_cfg).unwrap();

        // Plant credential-bearing files in src config; they must never enter the archive.
        fs::write(
            src_cfg.join("connections.json"),
            r#"[{"id":"secret","password":"plaintext-password"}]"#,
        )
        .unwrap();
        fs::write(
            src_cfg.join("cloud-accounts.json"),
            r#"[{"email":"me@example.com","token":"secret-token"}]"#,
        )
        .unwrap();

        let src_tags = TagStore::new(src_cfg.clone());
        src_tags.create_tag("Work", "#3b82f6").unwrap();

        let src_ws_path = src_cfg.join(WORKSPACES_FILE_NAME);
        workspaces::save_workspace_at(
            &src_ws_path,
            Some("ws-1".to_owned()),
            "Coding".to_owned(),
            WorkspaceLayout {
                active_index: 0,
                tabs: vec![serde_json::json!({"surface": "folder", "path": "/tmp"})],
                split_enabled: false,
                split_ratio: None,
                split_active_index: 0,
                split_tabs: Vec::new(),
            },
        )
        .unwrap();

        let src_presets_path = src_cfg.join(PRESETS_FILE_NAME);
        save_presets_to(
            &src_presets_path,
            &[BulkRenamePreset {
                id: "preset-1".to_owned(),
                name: "Photos".to_owned(),
                mode: "template".to_owned(),
                template: "{exifDate}_{name}".to_owned(),
                ..BulkRenamePreset::default()
            }],
        )
        .unwrap();

        let src_templates = src_cfg.join("templates");
        fs::write(src_templates.join("note.md"), "# Hello\n").unwrap();
        fs::write(src_templates.join("nested/spec.json"), "{}\n").unwrap();

        let bundle = dir.path().join("backup.zip");
        let export_report = export_bundle_with(
            &bundle,
            &sample_settings(),
            &src_tags,
            &src_ws_path,
            &src_presets_path,
            &src_templates,
        )
        .unwrap();

        assert_eq!(export_report.tags, 1);
        assert_eq!(export_report.workspaces, 1);
        assert_eq!(export_report.presets, 1);
        assert_eq!(export_report.templates, 2);

        // Verify archive contains zero credential files or plaintext secrets.
        let mut archive = ZipArchive::new(File::open(&bundle).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert!(!names.iter().any(|name| name.contains("connections")));
        assert!(!names.iter().any(|name| name.contains("cloud-accounts")));
        assert!(!names.iter().any(|name| name.contains("rclone")));
        for i in 0..archive.len() {
            let mut body = String::new();
            let _ = archive.by_index(i).unwrap().read_to_string(&mut body);
            assert!(!body.contains("plaintext-password"));
            assert!(!body.contains("secret-token"));
        }

        // Import into a clean isolated config directory.
        let saved_settings: RefCell<Option<AppSettings>> = RefCell::new(None);
        let dst_tags = TagStore::new(dst_cfg.clone());
        let dst_ws_path = dst_cfg.join(WORKSPACES_FILE_NAME);
        let dst_presets_path = dst_cfg.join(PRESETS_FILE_NAME);
        let dst_templates = dst_cfg.join("templates");

        let import_report = import_bundle_with(
            &bundle,
            AppSettings::default(),
            |updated| {
                *saved_settings.borrow_mut() = Some(updated.clone());
                Ok(updated)
            },
            &dst_tags,
            &dst_ws_path,
            &dst_presets_path,
            &dst_templates,
        )
        .unwrap();

        assert_eq!(import_report.tags_added, 1);
        assert_eq!(import_report.tags_updated, 0);
        assert_eq!(import_report.workspaces, 1);
        assert_eq!(import_report.presets, 1);
        assert_eq!(import_report.templates, 2);

        let restored = saved_settings.into_inner().expect("settings saved");
        assert_eq!(
            restored.shortcuts.get("explorer.copy").map(String::as_str),
            Some("Mod+Shift+C")
        );
        assert!(restored.actions.iter().any(|action| action.id == "fmt-rust"));
        assert_eq!(dst_tags.definitions().len(), 1);
        assert_eq!(dst_tags.definitions()[0].name, "Work");
        assert_eq!(workspaces::load_all_from(&dst_ws_path).unwrap().len(), 1);
        assert_eq!(load_presets_from(&dst_presets_path).len(), 1);
        assert_eq!(
            fs::read_to_string(dst_templates.join("note.md")).unwrap(),
            "# Hello\n"
        );
        assert_eq!(
            fs::read_to_string(dst_templates.join("nested/spec.json")).unwrap(),
            "{}\n"
        );
    }

    #[test]
    fn rejects_zip_slip_template_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_path = dir.path().join("evil.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            let manifest = BundleManifest {
                schema_version: BUNDLE_SCHEMA_VERSION,
                app_version: "0.6.0".to_owned(),
                exported_at: 0,
                includes: BundleIncludes::default(),
            };
            write_json_entry(&mut writer, MANIFEST_ENTRY, &manifest, options).unwrap();
            writer
                .start_file("templates/../../evil.txt", options)
                .unwrap();
            writer.write_all(b"pwned").unwrap();
            writer.finish().unwrap();
        }

        let cfg = dir.path().join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        let err = import_bundle_with(
            &zip_path,
            AppSettings::default(),
            Ok,
            &TagStore::new(cfg.clone()),
            &cfg.join(WORKSPACES_FILE_NAME),
            &cfg.join(PRESETS_FILE_NAME),
            &cfg.join("templates"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("config_bundle.unsafe_template_path"));
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn rejects_missing_invalid_or_unsupported_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = dir.path().join("cfg");
        fs::create_dir_all(&cfg).unwrap();

        // Missing manifest.
        let missing = dir.path().join("missing.zip");
        {
            let mut writer = ZipWriter::new(File::create(&missing).unwrap());
            writer
                .start_file("shortcuts.json", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"{}").unwrap();
            writer.finish().unwrap();
        }
        assert!(
            import_bundle_with(
                &missing,
                AppSettings::default(),
                Ok,
                &TagStore::new(cfg.clone()),
                &cfg.join(WORKSPACES_FILE_NAME),
                &cfg.join(PRESETS_FILE_NAME),
                &cfg.join("templates"),
            )
            .unwrap_err()
            .to_string()
            .contains("config_bundle.invalid_manifest")
        );

        // Unsupported schema version.
        let future = dir.path().join("future.zip");
        {
            let mut writer = ZipWriter::new(File::create(&future).unwrap());
            let manifest = BundleManifest {
                schema_version: 99,
                app_version: "9.0.0".to_owned(),
                exported_at: 0,
                includes: BundleIncludes::default(),
            };
            write_json_entry(
                &mut writer,
                MANIFEST_ENTRY,
                &manifest,
                SimpleFileOptions::default(),
            )
            .unwrap();
            writer.finish().unwrap();
        }
        assert!(
            import_bundle_with(
                &future,
                AppSettings::default(),
                Ok,
                &TagStore::new(cfg.clone()),
                &cfg.join(WORKSPACES_FILE_NAME),
                &cfg.join(PRESETS_FILE_NAME),
                &cfg.join("templates"),
            )
            .unwrap_err()
            .to_string()
            .contains("config_bundle.unsupported_version")
        );
    }
}
