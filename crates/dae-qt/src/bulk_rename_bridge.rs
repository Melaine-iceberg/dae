//! Qt singleton bridge for Bulk Rename metadata probing, rule presets, and
//! `yazi`/`vidir`-style external editor manifest round-trips.

use chrono::{DateTime, Local};
use dae_core::fs::bulk_rename::{
    self, BulkRenamePreset, RenameMetadata, load_presets, manifest_mtime_ms,
    probe_entries_metadata, read_external_manifest, save_presets, write_external_manifest,
};
use qtbridge::{QmlElement, QmlObject, qobject};
use std::collections::HashMap;
use std::path::PathBuf;

pub struct BulkRenameBridge {
    probe_generation: u64,
    metadata_busy: bool,
    metadata_json: String,
    presets: Vec<BulkRenamePreset>,
    presets_json: String,
    external_manifest_path: String,
    external_mtime_ms: i64,
}

impl Default for BulkRenameBridge {
    fn default() -> Self {
        let presets = load_presets();
        let presets_json = serde_json::to_string(&presets).unwrap_or_else(|_| "[]".to_owned());
        Self {
            probe_generation: 0,
            metadata_busy: false,
            metadata_json: "{}".to_owned(),
            presets,
            presets_json,
            external_manifest_path: String::new(),
            external_mtime_ms: 0,
        }
    }
}

fn format_local_parts(ms: Option<u64>) -> (String, String, String, String, String, String, String, String) {
    let Some(ms) = ms else {
        return Default::default();
    };
    let Some(dt_utc) = DateTime::from_timestamp_millis(ms as i64) else {
        return Default::default();
    };
    let local: DateTime<Local> = dt_utc.with_timezone(&Local);
    (
        local.format("%Y-%m-%d").to_string(),
        local.format("%Y-%m-%d_%H-%M-%S").to_string(),
        local.format("%Y").to_string(),
        local.format("%m").to_string(),
        local.format("%d").to_string(),
        local.format("%H").to_string(),
        local.format("%M").to_string(),
        local.format("%S").to_string(),
    )
}

fn exif_parts(taken: Option<&str>) -> (String, String, String, String, String, String, String, String) {
    let Some(raw) = taken else {
        return Default::default();
    };
    // Normalized EXIF is "YYYY-MM-DD HH:MM:SS".
    let clean = bulk_rename::sanitize_segment(raw);
    let date = raw.get(0..10).unwrap_or("").to_owned();
    let dt = clean.replace(' ', "_");
    let year = raw.get(0..4).unwrap_or("").to_owned();
    let month = raw.get(5..7).unwrap_or("").to_owned();
    let day = raw.get(8..10).unwrap_or("").to_owned();
    let hour = raw.get(11..13).unwrap_or("").to_owned();
    let minute = raw.get(14..16).unwrap_or("").to_owned();
    let second = raw.get(17..19).unwrap_or("").to_owned();
    (date, dt, year, month, day, hour, minute, second)
}

fn build_metadata_json(entries: &[RenameMetadata]) -> String {
    let mut map: HashMap<String, serde_json::Value> = HashMap::with_capacity(entries.len());
    for entry in entries {
        let (mod_ymd, mod_dt, mod_y, mod_m, mod_d, mod_h, mod_min, mod_s) =
            format_local_parts(entry.modified_ms);
        let (cre_ymd, cre_dt, cre_y, cre_m, cre_d, cre_h, cre_min, cre_s) =
            format_local_parts(entry.created_ms);
        let (ex_ymd, ex_dt, ex_y, ex_m, ex_d, ex_h, ex_min, ex_s) =
            exif_parts(entry.exif_taken.as_deref());

        let width_str = entry.width.map(|v| v.to_string()).unwrap_or_default();
        let height_str = entry.height.map(|v| v.to_string()).unwrap_or_default();
        let dims = match (entry.width, entry.height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => String::new(),
        };

        map.insert(
            entry.path.clone(),
            serde_json::json!({
                "parent": entry.parent,
                "modifiedDate": mod_ymd,
                "modifiedDateTime": mod_dt,
                "modifiedParts": { "yyyy": mod_y, "MM": mod_m, "dd": mod_d, "HH": mod_h, "mm": mod_min, "ss": mod_s },
                "createdDate": cre_ymd,
                "createdDateTime": cre_dt,
                "createdParts": { "yyyy": cre_y, "MM": cre_m, "dd": cre_d, "HH": cre_h, "mm": cre_min, "ss": cre_s },
                "exifDate": ex_ymd,
                "exifDateTime": ex_dt,
                "exifParts": { "yyyy": ex_y, "MM": ex_m, "dd": ex_d, "HH": ex_h, "mm": ex_min, "ss": ex_s },
                "exifCamera": entry.exif_camera.as_deref().unwrap_or(""),
                "width": width_str,
                "height": height_str,
                "dimensions": dims,
                "artist": entry.artist.as_deref().unwrap_or(""),
                "title": entry.title.as_deref().unwrap_or(""),
                "album": entry.album.as_deref().unwrap_or(""),
                "track": entry.track.as_deref().unwrap_or(""),
                "year": entry.year.as_deref().unwrap_or(""),
            }),
        );
    }
    serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_owned())
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
impl BulkRenameBridge {
    qproperty!("metadataBusy", Member = metadata_busy, Notify = metadata_busy_changed);
    qproperty!("metadataJson", Member = metadata_json, Notify = metadata_json_changed);
    qproperty!("presetsJson", Member = presets_json, Notify = presets_json_changed);
    qproperty!("externalManifestPath", Member = external_manifest_path, Notify = external_manifest_path_changed);

    #[qsignal]
    fn metadata_busy_changed(&mut self);
    #[qsignal]
    fn metadata_json_changed(&mut self);
    #[qsignal]
    fn presets_json_changed(&mut self);
    #[qsignal]
    fn external_manifest_path_changed(&mut self);

    fn finish_probe(&mut self, generation: u64, json: String) {
        if self.probe_generation != generation {
            return;
        }
        self.metadata_json = json;
        self.metadata_json_changed();
        self.metadata_busy = false;
        self.metadata_busy_changed();
    }

    #[qslot]
    fn probe_metadata(&mut self, paths: Vec<String>) {
        self.probe_generation = self.probe_generation.wrapping_add(1);
        let generation = self.probe_generation;
        if paths.is_empty() {
            self.metadata_json = "{}".to_owned();
            self.metadata_json_changed();
            if self.metadata_busy {
                self.metadata_busy = false;
                self.metadata_busy_changed();
            }
            return;
        }
        self.metadata_json = "{}".to_owned();
        self.metadata_json_changed();
        if !self.metadata_busy {
            self.metadata_busy = true;
            self.metadata_busy_changed();
        }
        let thread = self.get_thread_handle();
        crate::runtime::spawn(async move {
            let entries =
                tokio::task::spawn_blocking(move || probe_entries_metadata(&paths))
                    .await
                    .unwrap_or_default();
            let json = build_metadata_json(&entries);
            let _ = thread.invoke_mut(move |bridge| bridge.finish_probe(generation, json));
        });
    }

    #[qslot]
    fn save_preset(&mut self, preset_json: String) -> String {
        let Ok(mut preset) = serde_json::from_str::<BulkRenamePreset>(&preset_json) else {
            return "Invalid preset data".to_owned();
        };
        preset.name = preset.name.trim().to_owned();
        if preset.name.is_empty() {
            return "Preset name cannot be empty".to_owned();
        }
        if preset.id.is_empty() {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            preset.id = format!("preset-{stamp}");
        }
        if let Some(existing) = self
            .presets
            .iter_mut()
            .find(|p| p.id == preset.id || p.name == preset.name)
        {
            let keep_id = existing.id.clone();
            *existing = preset;
            existing.id = keep_id;
        } else {
            self.presets.insert(0, preset);
        }
        self.presets.truncate(40);
        if let Err(err) = save_presets(&self.presets) {
            return crate::errors::friendly_error(&err.to_string());
        }
        self.presets_json =
            serde_json::to_string(&self.presets).unwrap_or_else(|_| "[]".to_owned());
        self.presets_json_changed();
        String::new()
    }

    #[qslot]
    fn reload(&mut self) {
        self.presets = load_presets();
        self.presets_json =
            serde_json::to_string(&self.presets).unwrap_or_else(|_| "[]".to_owned());
        self.presets_json_changed();
    }

    #[qslot]
    fn delete_preset(&mut self, id: String) {
        let before = self.presets.len();
        self.presets.retain(|p| p.id != id);
        if self.presets.len() != before {
            let _ = save_presets(&self.presets);
            self.presets_json =
                serde_json::to_string(&self.presets).unwrap_or_else(|_| "[]".to_owned());
            self.presets_json_changed();
        }
    }

    #[qslot]
    fn open_external_editor(&mut self, names: Vec<String>) -> String {
        self.discard_external_editor();
        match write_external_manifest(&names) {
            Ok((path, mtime)) => {
                let path_str = path.to_string_lossy().into_owned();
                if let Err(err) = crate::platform::open_path(&path_str) {
                    let _ = std::fs::remove_file(&path);
                    return err;
                }
                self.external_manifest_path = path_str;
                self.external_mtime_ms = mtime as i64;
                self.external_manifest_path_changed();
                String::new()
            }
            Err(err) => crate::errors::friendly_error(&err.to_string()),
        }
    }

    #[qslot]
    fn external_changed(&self) -> bool {
        if self.external_manifest_path.is_empty() {
            return false;
        }
        let mtime = manifest_mtime_ms(std::path::Path::new(&self.external_manifest_path)) as i64;
        mtime > 0 && mtime != self.external_mtime_ms
    }

    #[qslot]
    fn read_external_editor(&mut self, expected_count: i32) -> String {
        if self.external_manifest_path.is_empty() {
            return "{\"ok\":false,\"names\":[],\"rowErrors\":[],\"error\":\"External manifest file has not been generated yet\"}"
                .to_owned();
        }
        let count = usize::try_from(expected_count).unwrap_or(0);
        let result = read_external_manifest(
            std::path::Path::new(&self.external_manifest_path),
            count,
        );
        self.external_mtime_ms = result.mtime_ms as i64;
        serde_json::to_string(&result).unwrap_or_else(|_| {
            "{\"ok\":false,\"names\":[],\"rowErrors\":[],\"error\":\"Could not encode parse result\"}"
                .to_owned()
        })
    }

    #[qslot]
    fn discard_external_editor(&mut self) {
        if !self.external_manifest_path.is_empty() {
            let _ = std::fs::remove_file(PathBuf::from(&self.external_manifest_path));
            self.external_manifest_path.clear();
            self.external_mtime_ms = 0;
            self.external_manifest_path_changed();
        }
    }
}

impl QmlElement for BulkRenameBridge {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "BulkRenameBridge";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}
