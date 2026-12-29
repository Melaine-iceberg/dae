//! Pure-Rust font metadata inspector for `.ttf`, `.otf`, `.ttc`, `.woff`, and `.woff2`.

use crate::fs::actions::command_available;
use serde::Serialize;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "woff2", "woff", "ttc"];

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontPreviewInfo {
    pub format: String,
    pub family: String,
    pub subfamily: String,
    pub full_name: String,
    pub version: String,
    pub designer: String,
    pub manufacturer: String,
    pub copyright: String,
    pub license: String,
    pub glyph_count: u32,
    pub units_per_em: u16,
    pub weight_class: u16,
    pub num_tables: u16,
    pub sfnt_size: u64,
    pub file_size: u64,
    pub loadable_url: Option<String>,
}

pub fn is_font_path(name: &str) -> bool {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .is_some_and(|ext| FONT_EXTENSIONS.contains(&ext.as_str()))
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub fn read_font_preview(path: &Path) -> Option<FontPreviewInfo> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FONT_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_FONT_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut info = parse_font_bytes(&bytes, meta.len())?;
    if matches!(info.format.as_str(), "TTF" | "OTF" | "TTC") {
        info.loadable_url = url::Url::from_file_path(path).ok().map(|u| u.to_string());
    } else if info.format == "WOFF2" {
        info.loadable_url = try_decompress_woff2(path);
    }
    Some(info)
}

fn try_decompress_woff2(path: &Path) -> Option<String> {
    if !command_available("woff2_decompress") {
        return None;
    }
    let out_dir = std::env::temp_dir().join("dae-font-preview");
    let _ = fs::create_dir_all(&out_dir);
    let file_name = path.file_name()?.to_string_lossy();
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(&file_name);
    let tmp_in = out_dir.join(format!("{stem}.woff2"));
    let tmp_out = out_dir.join(format!("{stem}.ttf"));
    if !tmp_out.is_file() {
        fs::copy(path, &tmp_in).ok()?;
        let status = Command::new("woff2_decompress")
            .arg(&tmp_in)
            .status()
            .ok()?;
        let _ = fs::remove_file(&tmp_in);
        if !status.success() || !tmp_out.is_file() {
            return None;
        }
    }
    url::Url::from_file_path(&tmp_out).ok().map(|u| u.to_string())
}

pub fn parse_font_bytes(bytes: &[u8], file_size: u64) -> Option<FontPreviewInfo> {
    if bytes.len() < 12 {
        return None;
    }
    let sig = &bytes[0..4];
    match sig {
        b"wOF2" => parse_woff2_header(bytes, file_size),
        b"wOFF" => parse_woff1_header(bytes, file_size),
        b"ttcf" => {
            let first_offset = read_u32(bytes, 12)? as usize;
            let mut info = parse_sfnt_at(bytes, first_offset, file_size)?;
            info.format = "TTC".to_owned();
            Some(info)
        }
        [0x00, 0x01, 0x00, 0x00] | b"true" | b"typ1" | b"OTTO" => {
            parse_sfnt_at(bytes, 0, file_size)
        }
        _ => None,
    }
}

fn parse_woff2_header(bytes: &[u8], file_size: u64) -> Option<FontPreviewInfo> {
    if bytes.len() < 48 {
        return None;
    }
    let flavor = &bytes[4..8];
    let format = if flavor == b"OTTO" { "WOFF2 (OTF)" } else { "WOFF2" };
    let num_tables = read_u16(bytes, 12)?;
    let total_sfnt_size = read_u32(bytes, 16)? as u64;
    let major = read_u16(bytes, 24)?;
    let minor = read_u16(bytes, 26)?;
    Some(FontPreviewInfo {
        format: format.to_owned(),
        version: format!("{major}.{minor}"),
        num_tables,
        sfnt_size: total_sfnt_size,
        file_size,
        ..FontPreviewInfo::default()
    })
}

fn parse_woff1_header(bytes: &[u8], file_size: u64) -> Option<FontPreviewInfo> {
    if bytes.len() < 44 {
        return None;
    }
    let num_tables = read_u16(bytes, 12)?;
    let total_sfnt_size = read_u32(bytes, 16)? as u64;
    let major = read_u16(bytes, 20)?;
    let minor = read_u16(bytes, 22)?;
    Some(FontPreviewInfo {
        format: "WOFF".to_owned(),
        version: format!("{major}.{minor}"),
        num_tables,
        sfnt_size: total_sfnt_size,
        file_size,
        ..FontPreviewInfo::default()
    })
}

fn parse_sfnt_at(bytes: &[u8], base: usize, file_size: u64) -> Option<FontPreviewInfo> {
    let sfnt_sig = bytes.get(base..base + 4)?;
    let format = if sfnt_sig == b"OTTO" { "OTF" } else { "TTF" };
    let num_tables = read_u16(bytes, base + 4)?;
    let mut name_table: Option<(usize, usize)> = None;
    let mut maxp_table: Option<(usize, usize)> = None;
    let mut head_table: Option<(usize, usize)> = None;
    let mut os2_table: Option<(usize, usize)> = None;

    for idx in 0..num_tables as usize {
        let entry = base + 12 + idx * 16;
        let tag = bytes.get(entry..entry + 4)?;
        let offset = read_u32(bytes, entry + 8)? as usize;
        let length = read_u32(bytes, entry + 12)? as usize;
        if offset.saturating_add(length) > bytes.len() {
            continue;
        }
        match tag {
            b"name" => name_table = Some((offset, length)),
            b"maxp" => maxp_table = Some((offset, length)),
            b"head" => head_table = Some((offset, length)),
            b"OS/2" => os2_table = Some((offset, length)),
            _ => {}
        }
    }

    let mut info = FontPreviewInfo {
        format: format.to_owned(),
        num_tables,
        sfnt_size: file_size,
        file_size,
        ..FontPreviewInfo::default()
    };

    if let Some((off, len)) = maxp_table
        && len >= 6
    {
        info.glyph_count = read_u16(bytes, off + 4).unwrap_or(0) as u32;
    }
    if let Some((off, len)) = head_table
        && len >= 20
    {
        info.units_per_em = read_u16(bytes, off + 18).unwrap_or(0);
    }
    if let Some((off, len)) = os2_table
        && len >= 6
    {
        info.weight_class = read_u16(bytes, off + 4).unwrap_or(0);
    }
    if let Some((off, len)) = name_table {
        parse_name_table(&bytes[off..off + len], &mut info);
    }
    Some(info)
}

fn parse_name_table(table: &[u8], info: &mut FontPreviewInfo) {
    let Some(count) = read_u16(table, 2) else {
        return;
    };
    let Some(storage_off) = read_u16(table, 4) else {
        return;
    };
    let storage_off = storage_off as usize;

    let mut scores: [u8; 16] = [0; 16];
    for idx in 0..count as usize {
        let rec = 6 + idx * 12;
        let (Some(platform), Some(encoding), Some(lang), Some(name_id), Some(str_len), Some(str_off)) = (
            read_u16(table, rec),
            read_u16(table, rec + 2),
            read_u16(table, rec + 4),
            read_u16(table, rec + 6),
            read_u16(table, rec + 8),
            read_u16(table, rec + 10),
        ) else {
            break;
        };
        let slot = match name_id {
            0 => 0,
            1 => 1,
            2 => 2,
            4 => 4,
            5 => 5,
            8 => 8,
            9 => 9,
            13 => 13,
            _ => continue,
        };
        // Prefer Windows Unicode BMP English (3/1/0x0409), then any Unicode, then MacRoman.
        let priority = match (platform, encoding, lang) {
            (3, 1 | 10, 0x0409) => 5,
            (3, 1 | 10, _) => 4,
            (0, _, _) => 3,
            (1, 0, 0) => 2,
            (1, 0, _) => 1,
            _ => continue,
        };
        if priority <= scores[slot] {
            continue;
        }
        let start = storage_off.saturating_add(str_off as usize);
        let end = start.saturating_add(str_len as usize);
        let Some(raw) = table.get(start..end) else {
            continue;
        };
        let decoded = if platform == 3 || platform == 0 {
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            raw.iter()
                .map(|&b| if b < 0x80 { b as char } else { '?' })
                .collect()
        };
        let trimmed = decoded.trim().to_owned();
        if trimmed.is_empty() {
            continue;
        }
        scores[slot] = priority;
        match name_id {
            0 => info.copyright = trimmed,
            1 => info.family = trimmed,
            2 => info.subfamily = trimmed,
            4 => info.full_name = trimmed,
            5 => info.version = trimmed,
            8 => info.manufacturer = trimmed,
            9 => info.designer = trimmed,
            13 => info.license = trimmed,
            _ => {}
        }
    }
}

#[allow(dead_code)]
fn _keep_pathbuf_used(_: PathBuf) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_sfnt(family: &str, style: &str) -> Vec<u8> {
        let mut storage = Vec::new();
        let mut recs = Vec::new();
        for (id, val) in [(1u16, family), (2u16, style), (4u16, "Test Sans Regular")] {
            let utf16: Vec<u8> = val.encode_utf16().flat_map(u16::to_be_bytes).collect();
            let off = storage.len() as u16;
            let len = utf16.len() as u16;
            storage.extend_from_slice(&utf16);
            recs.extend_from_slice(&3u16.to_be_bytes());
            recs.extend_from_slice(&1u16.to_be_bytes());
            recs.extend_from_slice(&0x0409u16.to_be_bytes());
            recs.extend_from_slice(&id.to_be_bytes());
            recs.extend_from_slice(&len.to_be_bytes());
            recs.extend_from_slice(&off.to_be_bytes());
        }
        let mut name_table = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes());
        name_table.extend_from_slice(&3u16.to_be_bytes());
        name_table.extend_from_slice(&(6u16 + recs.len() as u16).to_be_bytes());
        name_table.extend_from_slice(&recs);
        name_table.extend_from_slice(&storage);

        let mut maxp = vec![0u8; 6];
        maxp[4..6].copy_from_slice(&256u16.to_be_bytes());

        let mut head = vec![0u8; 20];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());

        let mut os2 = vec![0u8; 6];
        os2[4..6].copy_from_slice(&400u16.to_be_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&[0u8; 6]);
        let tables: [(&[u8; 4], &[u8]); 4] = [
            (b"OS/2", &os2),
            (b"head", &head),
            (b"maxp", &maxp),
            (b"name", &name_table),
        ];
        let mut data_off = 12 + tables.len() * 16;
        for (tag, data) in tables {
            out.extend_from_slice(tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&(data_off as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            data_off += data.len();
        }
        for (_, data) in tables {
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn parses_sfnt_and_woff2_headers() {
        assert!(is_font_path("Inter.TTF"));
        assert!(is_font_path("Inter.woff2"));
        assert!(!is_font_path("notes.txt"));

        let sfnt = build_minimal_sfnt("Test Sans", "Regular");
        let info = parse_font_bytes(&sfnt, sfnt.len() as u64).expect("sfnt info");
        assert_eq!(info.format, "TTF");
        assert_eq!(info.family, "Test Sans");
        assert_eq!(info.subfamily, "Regular");
        assert_eq!(info.full_name, "Test Sans Regular");
        assert_eq!(info.glyph_count, 256);
        assert_eq!(info.units_per_em, 1000);
        assert_eq!(info.weight_class, 400);

        let mut woff2 = vec![0u8; 48];
        woff2[0..4].copy_from_slice(b"wOF2");
        woff2[4..8].copy_from_slice(b"OTTO");
        woff2[12..14].copy_from_slice(&11u16.to_be_bytes());
        woff2[16..20].copy_from_slice(&65536u32.to_be_bytes());
        woff2[24..26].copy_from_slice(&2u16.to_be_bytes());
        woff2[26..28].copy_from_slice(&1u16.to_be_bytes());
        let w = parse_font_bytes(&woff2, 1234).expect("woff2 info");
        assert_eq!(w.format, "WOFF2 (OTF)");
        assert_eq!(w.num_tables, 11);
        assert_eq!(w.sfnt_size, 65536);
        assert_eq!(w.version, "2.1");
    }
}
