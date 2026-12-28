use super::error::FileSystemError;
use super::progress::{
    FileOperationKind, FileOperationProgressReporter, FileOperationProgressReporterTrait,
    emit_preparing,
};
use super::types::{EntryKind, display_name_from_path, path_to_string};
use super::url::Scheme;
use super::vfs::{self, FileSystemBackend};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, Password};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipWriter};

const STREAM_CHUNK_BYTES: usize = 256 * 1024;

pub(crate) fn zip_error(error: zip::result::ZipError) -> FileSystemError {
    FileSystemError::Io(error.to_string())
}

/// Password failures get a dedicated kind so the frontend can retry with a
/// user-supplied password instead of surfacing a raw io error.
fn zip_password_error(error: zip::result::ZipError) -> FileSystemError {
    match error {
        ZipError::InvalidPassword => {
            FileSystemError::WrongPassword("fs.archive_wrong_password".into())
        }
        other => zip_error(other),
    }
}

fn sevenz_error(error: sevenz_rust2::Error) -> FileSystemError {
    match error {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => {
            FileSystemError::WrongPassword("fs.archive_wrong_password".into())
        }
        other => FileSystemError::Io(other.to_string()),
    }
}

/// True when the format can carry a password. Zip reads ZipCrypto and WinZip
/// AES and writes WinZip AES-256; tar has no notion of encryption at all.
fn format_supports_password(format: ArchiveFormat) -> bool {
    matches!(format, ArchiveFormat::Zip | ArchiveFormat::SevenZip)
}

/// Archive containers the explorer can create and extract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveFormat {
    Zip,
    Tar,
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "tar.zst")]
    TarZst,
    #[serde(rename = "zst")]
    Zst,
    #[serde(rename = "tar.xz")]
    TarXz,
    #[serde(rename = "tar.bz2")]
    TarBz2,
    #[serde(rename = "7z")]
    SevenZip,
    /// Read-only: extracted through an external tool (`unrar`, `7z` or
    /// `bsdtar`). The UnRAR licence does not fit this project, so no library
    /// is linked and a machine without a tool gets an explanation.
    Rar,
    /// Read-only: extracted through an external tool (`7z` or `bsdtar`).
    Iso,
}

/// Compression level preset shared across all writable archive formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompressionLevel {
    Store,
    Fast,
    #[default]
    Normal,
    Maximum,
}

impl CompressionLevel {
    pub fn from_str_lossy(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "store" | "none" | "0" => Self::Store,
            "fast" | "1" => Self::Fast,
            "maximum" | "max" | "ultra" | "9" => Self::Maximum,
            _ => Self::Normal,
        }
    }
}

/// Extra archive creation options (level, split volumes, custom filename).
#[derive(Debug, Clone, Default)]
pub struct CompressOptions {
    pub password: Option<String>,
    pub level: CompressionLevel,
    pub split_volume_bytes: Option<u64>,
    pub archive_name: Option<String>,
}

impl ArchiveFormat {
    /// The file extension (without leading dot) archives of this format use.
    fn extension(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::Tar => "tar",
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::TarZst => "tar.zst",
            ArchiveFormat::Zst => "zst",
            ArchiveFormat::TarXz => "tar.xz",
            ArchiveFormat::TarBz2 => "tar.bz2",
            ArchiveFormat::SevenZip => "7z",
            ArchiveFormat::Rar => "rar",
            ArchiveFormat::Iso => "iso",
        }
    }

    /// True when this format can only be handled by an external program: dae
    /// cannot create it, and its built-in readers do not decode it.
    pub fn needs_external_tool(self) -> bool {
        matches!(self, ArchiveFormat::Rar | ArchiveFormat::Iso)
    }

    /// Detects the format of an existing file from its name (case-insensitive),
    /// covering common aliases such as `.tgz`, `.tzst`, `.txz`, `.tbz2`.
    fn from_file_name(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_lowercase();

        if name.ends_with(".zip") {
            Some(ArchiveFormat::Zip)
        } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Some(ArchiveFormat::TarGz)
        } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
            Some(ArchiveFormat::TarZst)
        } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
            Some(ArchiveFormat::TarXz)
        } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
            Some(ArchiveFormat::TarBz2)
        } else if name.ends_with(".zst") {
            Some(ArchiveFormat::Zst)
        } else if name.ends_with(".tar") {
            Some(ArchiveFormat::Tar)
        } else if name.ends_with(".7z") {
            Some(ArchiveFormat::SevenZip)
        } else if name.ends_with(".rar") {
            Some(ArchiveFormat::Rar)
        } else if name.ends_with(".iso") {
            Some(ArchiveFormat::Iso)
        } else {
            None
        }
    }
}

/// See `commands::compress_entries` for the contract; this half is engine-free.
pub async fn compress_entries(
    sources: Vec<String>,
    destination_dir: String,
    format: ArchiveFormat,
    password: Option<String>,
    operation_id: String,
    host: std::sync::Arc<dyn crate::host::Host>,
) -> Result<String, FileSystemError> {
    compress_entries_with_options(
        sources,
        destination_dir,
        format,
        CompressOptions {
            password,
            ..Default::default()
        },
        operation_id,
        host,
    )
    .await
}

/// Compresses entries with explicit compression level, optional split volumes,
/// password, and archive filename.
pub async fn compress_entries_with_options(
    sources: Vec<String>,
    destination_dir: String,
    format: ArchiveFormat,
    options: CompressOptions,
    operation_id: String,
    host: std::sync::Arc<dyn crate::host::Host>,
) -> Result<String, FileSystemError> {
    if sources.is_empty() {
        return Err(FileSystemError::InvalidInput(
            "Choose at least one entry before compressing".into(),
        ));
    }

    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Compress);

    tokio::task::spawn_blocking(move || {
        let progress = FileOperationProgressReporter::new(
            std::sync::Arc::clone(&host),
            operation_id,
            FileOperationKind::Compress,
        );
        compress_sync_with_options(sources, &destination_dir, format, &options, &progress)
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

/// See `commands::extract_archive` for the contract; this half is engine-free.
pub async fn extract_archive(
    archive_path: String,
    destination_dir: Option<String>,
    password: Option<String>,
    operation_id: String,
    host: std::sync::Arc<dyn crate::host::Host>,
) -> Result<String, FileSystemError> {
    emit_preparing(host.as_ref(), &operation_id, FileOperationKind::Extract);

    tokio::task::spawn_blocking(move || {
        let progress = FileOperationProgressReporter::new(
            std::sync::Arc::clone(&host),
            operation_id,
            FileOperationKind::Extract,
        );
        extract_sync(
            &archive_path,
            destination_dir.as_deref(),
            password.as_deref(),
            &progress,
        )
    })
    .await
    .map_err(|error| FileSystemError::Internal(error.to_string()))?
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn compress_sync(
    sources: Vec<String>,
    destination_dir: &str,
    format: ArchiveFormat,
    password: Option<&str>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<String, FileSystemError> {
    compress_sync_with_options(
        sources,
        destination_dir,
        format,
        &CompressOptions {
            password: password.map(str::to_owned),
            ..Default::default()
        },
        progress,
    )
}

pub(super) fn compress_sync_with_options(
    sources: Vec<String>,
    destination_dir: &str,
    format: ArchiveFormat,
    options: &CompressOptions,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<String, FileSystemError> {
    if vfs::scheme_of(destination_dir)? != Scheme::Local {
        return Err(FileSystemError::InvalidInput(
            "Archives can only be created in local folders".into(),
        ));
    }

    let password = options.password.as_deref().filter(|value| !value.is_empty());
    if password.is_some() && !format_supports_password(format) {
        return Err(FileSystemError::InvalidInput(
            "fs.archive_password_unsupported".into(),
        ));
    }

    let resolved = sources
        .into_iter()
        .map(|path| {
            let backend = vfs::resolve(&path)?;
            Ok((path, backend))
        })
        .collect::<Result<Vec<_>, FileSystemError>>()?;

    if format == ArchiveFormat::Zst {
        if resolved.len() != 1 {
            return Err(FileSystemError::InvalidInput(
                "fs.archive_zst_single_file_only".into(),
            ));
        }
        let stat = resolved[0].1.stat(&resolved[0].0)?;
        if stat.kind != EntryKind::File {
            return Err(FileSystemError::InvalidInput(
                "fs.archive_zst_single_file_only".into(),
            ));
        }
    }

    let archive_stem = options
        .archive_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let ext_dot = format!(".{}", format.extension());
            if s.len() > ext_dot.len()
                && s[s.len() - ext_dot.len()..].eq_ignore_ascii_case(&ext_dot)
            {
                s[..s.len() - ext_dot.len()].to_owned()
            } else {
                s.to_owned()
            }
        })
        .unwrap_or_else(|| {
            if resolved.len() == 1 {
                if format == ArchiveFormat::Zst {
                    display_name_from_path(&resolved[0].0)
                } else {
                    archive_stem_of(&resolved[0].0)
                }
            } else {
                "Archive".to_owned()
            }
        });

    let archive_path = unique_archive_path(destination_dir, &archive_stem, format.extension())?;
    let archive_probe = [path_to_string(&archive_path)];
    let mut sink = ArchiveSink::create(format, &archive_path, password, options.level)
        .map_err(|error| super::occupancy::annotate_lock_error(&archive_probe, error))?;

    // Sizing pass so the progress bar knows the uncompressed byte total.
    let mut total = 0_u64;
    for (path, backend) in &resolved {
        total += entry_tree_size(backend.as_ref(), path)
            .map_err(|error| super::occupancy::annotate_lock_error(std::slice::from_ref(path), error))?;
    }
    progress.start(total);

    for (path, backend) in resolved {
        let root_name = display_name_from_path(&path);
        add_tree_to_archive(backend.as_ref(), &path, &root_name, &mut sink, progress)?;
    }

    sink.finish()
        .map_err(|error| super::occupancy::annotate_lock_error(&archive_probe, error))?;

    // Split volumes when requested and the created archive exceeds the threshold.
    if let Some(vol_bytes) = options.split_volume_bytes.filter(|&b| b >= 64 * 1024)
        && std::fs::metadata(&archive_path).is_ok_and(|m| m.len() > vol_bytes)
    {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let parts = super::split_combine::split_file(
            &archive_path,
            Path::new(destination_dir),
            vol_bytes,
            false,
            |_, _| {},
            &cancel,
        )?;
        let _ = std::fs::remove_file(&archive_path);
        if let Some(first_part) = parts.into_iter().next() {
            progress.finish();
            return Ok(first_part);
        }
    }

    progress.finish();

    Ok(path_to_string(&archive_path))
}

pub(super) fn extract_sync(
    archive_path: &str,
    destination_dir: Option<&str>,
    password: Option<&str>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<String, FileSystemError> {
    if vfs::scheme_of(archive_path)? != Scheme::Local {
        return Err(FileSystemError::InvalidInput(
            "Archives can only be extracted from local folders".into(),
        ));
    }

    let archive = PathBuf::from(archive_path);
    if !archive.is_file() {
        return Err(FileSystemError::NotFound(archive_path.to_owned()));
    }

    // Transparent split-volume archive extraction: when handed `foo.zip.001`
    // (or any recognized archive format followed by `.001`), reassemble into a
    // temporary file with the base extension and extract normally.
    let mut _temp_combined: Option<tempfile::NamedTempFile> = None;
    let effective_archive = if let Some((_parent, base_name, idx, _width)) =
        super::split_combine::split_base_and_index(&archive)
        && idx == 1
        && ArchiveFormat::from_file_name(Path::new(&base_name)).is_some()
    {
        let suffix = format!(".{base_name}");
        let temp = tempfile::Builder::new()
            .suffix(&suffix)
            .tempfile()
            .map_err(FileSystemError::from)?;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        super::split_combine::combine_files(&archive, Some(temp.path()), |_, _| {}, &cancel)?;
        let path_copy = temp.path().to_path_buf();
        _temp_combined = Some(temp);
        path_copy
    } else {
        archive.clone()
    };

    let format = ArchiveFormat::from_file_name(&effective_archive).ok_or_else(|| {
        FileSystemError::InvalidInput(format!(
            "Unsupported archive format: {}",
            display_name_from_path(archive_path)
        ))
    })?;

    if password.is_some() && !format_supports_password(format) {
        return Err(FileSystemError::InvalidInput(
            "fs.archive_password_unsupported".into(),
        ));
    }

    // RAR and ISO have no in-process reader. The destination is decided the
    // same way a built-in extraction decides it, then the tool does the work.
    if format.needs_external_tool() {
        let destination_root = match destination_dir {
            Some(directory) => {
                if vfs::scheme_of(directory)? != Scheme::Local {
                    return Err(FileSystemError::InvalidInput(
                        "Archives can only be extracted into local folders".into(),
                    ));
                }
                let path = PathBuf::from(directory);
                std::fs::create_dir_all(&path)?;
                path
            }
            None => unique_destination_dir(&archive, &extraction_stem_of(&archive))?,
        };
        progress.start(0);
        let probe = [path_to_string(&destination_root), archive_path.to_owned()];
        extract_external(&effective_archive, format, &destination_root, password)
            .map_err(|error| super::occupancy::annotate_lock_error(&probe, error))?;
        progress.finish();
        return Ok(path_to_string(&destination_root));
    }

    // Encrypted zips fail late (mid-read) without a password, so probe the
    // flags up front and ask for one before touching the destination.
    if password.is_none()
        && format == ArchiveFormat::Zip
        && zip_has_encrypted_entries(&effective_archive)?
    {
        return Err(FileSystemError::WrongPassword(
            "fs.archive_wrong_password".into(),
        ));
    }

    // Smart extraction: an archive that holds exactly one directory extracts
    // into the archive's own folder, so the user gets `foo/` rather than
    // `foo/foo`. Anything else keeps the "one new folder named after the
    // archive" rule.
    let single_root = if destination_dir.is_none() {
        top_level_root(&effective_archive, format, password)?
    } else {
        None
    };

    // Sizing pass first: it also rejects unsafe entry names before any part of
    // the destination is created, so a malicious archive leaves nothing behind.
    let total = measure_uncompressed_size(&effective_archive, format, password)?;
    progress.start(total);

    let destination_root = match destination_dir {
        Some(directory) => {
            if vfs::scheme_of(directory)? != Scheme::Local {
                return Err(FileSystemError::InvalidInput(
                    "Archives can only be extracted into local folders".into(),
                ));
            }

            let path = PathBuf::from(directory);
            std::fs::create_dir_all(&path)?;
            path
        }
        None => match format {
            ArchiveFormat::Zst => archive
                .parent()
                .map(Path::to_path_buf)
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| PathBuf::from(".")),
            _ => match single_root {
                Some(_) => archive
                    .parent()
                    .map(Path::to_path_buf)
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or_else(|| PathBuf::from(".")),
                None => unique_destination_dir(&archive, &extraction_stem_of(&archive))?,
            },
        },
    };

    let probe = [path_to_string(&destination_root), archive_path.to_owned()];
    let extracted = match format {
        ArchiveFormat::Zip => extract_zip(&effective_archive, &destination_root, password, progress),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2 => {
            extract_tar(&effective_archive, &destination_root, format, progress)
        }
        ArchiveFormat::Zst => {
            let written = extract_zst(&effective_archive, &archive, &destination_root, progress)?;
            progress.start(written);
            Ok(())
        }
        ArchiveFormat::SevenZip => {
            let sevenz_password = password.map(Password::new).unwrap_or_else(Password::empty);
            extract_sevenzip(&effective_archive, &destination_root, &sevenz_password, progress)
        }
        ArchiveFormat::Rar | ArchiveFormat::Iso => {
            return Err(FileSystemError::Unsupported(
                "fs.archive_needs_external_tool".into(),
            ));
        }
    };
    extracted.map_err(|error| super::occupancy::annotate_lock_error(&probe, error))?;

    progress.finish();

    Ok(path_to_string(&destination_root))
}

// -- Compression ----------------------------------------------------------------

/// Sink that hides the per-format writer differences behind one interface.
enum ArchiveSink {
    Zip {
        writer: Box<ZipWriter<std::fs::File>>,
        options: SimpleFileOptions,
        /// WinZip AES-256 when set; directory entries stay plaintext.
        password: Option<String>,
    },
    Tar {
        builder: tar::Builder<TarBackend>,
    },
    Zst {
        encoder: zstd::stream::write::Encoder<'static, std::fs::File>,
    },
    SevenZip {
        writer: ArchiveWriter<std::fs::File>,
    },
}

/// Destination of a tar builder; compressed streams need an explicit finish to
/// write their trailer, which plain `flush` cannot express through `dyn Write`.
enum TarBackend {
    Plain(std::fs::File),
    Gz(GzEncoder<std::fs::File>),
    Zst(zstd::stream::write::Encoder<'static, std::fs::File>),
    Xz(lzma_rust2::XzWriter<std::fs::File>),
    Bz2(bzip2::write::BzEncoder<std::fs::File>),
}

impl Write for TarBackend {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            TarBackend::Plain(file) => file.write(buffer),
            TarBackend::Gz(encoder) => encoder.write(buffer),
            TarBackend::Zst(encoder) => encoder.write(buffer),
            TarBackend::Xz(encoder) => encoder.write(buffer),
            TarBackend::Bz2(encoder) => encoder.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            TarBackend::Plain(file) => file.flush(),
            TarBackend::Gz(encoder) => encoder.flush(),
            TarBackend::Zst(encoder) => encoder.flush(),
            TarBackend::Xz(encoder) => encoder.flush(),
            TarBackend::Bz2(encoder) => encoder.flush(),
        }
    }
}

impl ArchiveSink {
    fn create(
        format: ArchiveFormat,
        path: &Path,
        password: Option<&str>,
        level: CompressionLevel,
    ) -> Result<Self, FileSystemError> {
        match format {
            ArchiveFormat::Zip => {
                let file = std::fs::File::create(path)?;
                let options = match level {
                    CompressionLevel::Store => SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Stored)
                        .large_file(true),
                    CompressionLevel::Fast => SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Deflated)
                        .compression_level(Some(1))
                        .large_file(true),
                    CompressionLevel::Normal => SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Deflated)
                        .compression_level(Some(6))
                        .large_file(true),
                    CompressionLevel::Maximum => SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Deflated)
                        .compression_level(Some(9))
                        .large_file(true),
                };
                Ok(ArchiveSink::Zip {
                    writer: Box::new(ZipWriter::new(file)),
                    options,
                    password: password.map(str::to_owned),
                })
            }
            ArchiveFormat::Tar => {
                let file = std::fs::File::create(path)?;
                Ok(ArchiveSink::Tar {
                    builder: tar::Builder::new(TarBackend::Plain(file)),
                })
            }
            ArchiveFormat::TarGz => {
                let file = std::fs::File::create(path)?;
                let comp = match level {
                    CompressionLevel::Store => Compression::none(),
                    CompressionLevel::Fast => Compression::fast(),
                    CompressionLevel::Normal => Compression::default(),
                    CompressionLevel::Maximum => Compression::best(),
                };
                let encoder = GzEncoder::new(file, comp);
                Ok(ArchiveSink::Tar {
                    builder: tar::Builder::new(TarBackend::Gz(encoder)),
                })
            }
            ArchiveFormat::TarZst => {
                let file = std::fs::File::create(path)?;
                let zstd_level = match level {
                    CompressionLevel::Store | CompressionLevel::Fast => 1,
                    CompressionLevel::Normal => 3,
                    CompressionLevel::Maximum => 15,
                };
                let encoder = zstd::stream::write::Encoder::new(file, zstd_level)?;
                Ok(ArchiveSink::Tar {
                    builder: tar::Builder::new(TarBackend::Zst(encoder)),
                })
            }
            ArchiveFormat::Zst => {
                let file = std::fs::File::create(path)?;
                let zstd_level = match level {
                    CompressionLevel::Store | CompressionLevel::Fast => 1,
                    CompressionLevel::Normal => 3,
                    CompressionLevel::Maximum => 15,
                };
                let encoder = zstd::stream::write::Encoder::new(file, zstd_level)?;
                Ok(ArchiveSink::Zst { encoder })
            }
            ArchiveFormat::TarXz => {
                let file = std::fs::File::create(path)?;
                let preset = match level {
                    CompressionLevel::Store => 0,
                    CompressionLevel::Fast => 1,
                    CompressionLevel::Normal => 6,
                    CompressionLevel::Maximum => 9,
                };
                let encoder = lzma_rust2::XzWriter::new(
                    file,
                    lzma_rust2::XzOptions::with_preset(preset),
                )?;
                Ok(ArchiveSink::Tar {
                    builder: tar::Builder::new(TarBackend::Xz(encoder)),
                })
            }
            ArchiveFormat::TarBz2 => {
                let file = std::fs::File::create(path)?;
                let comp = match level {
                    CompressionLevel::Store | CompressionLevel::Fast => bzip2::Compression::fast(),
                    CompressionLevel::Normal => bzip2::Compression::default(),
                    CompressionLevel::Maximum => bzip2::Compression::best(),
                };
                let encoder = bzip2::write::BzEncoder::new(file, comp);
                Ok(ArchiveSink::Tar {
                    builder: tar::Builder::new(TarBackend::Bz2(encoder)),
                })
            }
            ArchiveFormat::SevenZip => {
                let mut writer = ArchiveWriter::create(path).map_err(sevenz_error)?;
                let sz_level = match level {
                    CompressionLevel::Store => 0,
                    CompressionLevel::Fast => 1,
                    CompressionLevel::Normal => 5,
                    CompressionLevel::Maximum => 9,
                };
                if let Some(password) = password {
                    // AES-256 first, then LZMA2: data is compressed and then
                    // encrypted, and the header is encrypted as well.
                    writer.set_content_methods(vec![
                        AesEncoderOptions::new(Password::new(password)).into(),
                        Lzma2Options::from_level(sz_level).into(),
                    ]);
                } else {
                    writer.set_content_methods(vec![Lzma2Options::from_level(sz_level).into()]);
                }
                Ok(ArchiveSink::SevenZip { writer })
            }
            // Read-only formats: extraction is delegated to an external tool,
            // and creating one is out of scope (the RAR encoder is
            // proprietary and an ISO writer is a different product).
            ArchiveFormat::Rar | ArchiveFormat::Iso => Err(FileSystemError::Unsupported(
                "fs.archive_cannot_create".into(),
            )),
        }
    }

    fn add_directory(&mut self, arc_name: &str) -> Result<(), FileSystemError> {
        match self {
            ArchiveSink::Zip {
                writer, options, ..
            } => writer
                .add_directory(arc_name.to_owned(), *options)
                .map_err(zip_error),
            ArchiveSink::Tar { builder } => {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                header.set_size(0);
                header.set_mtime(0);
                builder
                    .append_data(&mut header, arc_name, std::io::empty())
                    .map_err(FileSystemError::from)
            }
            ArchiveSink::Zst { .. } => Err(FileSystemError::InvalidInput(
                "fs.archive_zst_single_file_only".into(),
            )),
            ArchiveSink::SevenZip { writer } => writer
                .push_archive_entry(
                    ArchiveEntry::new_directory(arc_name),
                    None::<std::io::Empty>,
                )
                .map(|_| ())
                .map_err(sevenz_error),
        }
    }

    fn add_file(
        &mut self,
        arc_name: &str,
        size: u64,
        reader: &mut dyn Read,
    ) -> Result<(), FileSystemError> {
        match self {
            ArchiveSink::Zip {
                writer,
                options,
                password,
            } => {
                let options = match password {
                    Some(password) => options.with_aes_encryption(AesMode::Aes256, password),
                    None => *options,
                };
                writer
                    .start_file(arc_name.to_owned(), options)
                    .map_err(zip_error)?;
                copy_chunked(reader, writer)?;
                Ok(())
            }
            ArchiveSink::Tar { builder } => {
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(size);
                header.set_mtime(0);
                builder
                    .append_data(&mut header, arc_name, reader)
                    .map_err(FileSystemError::from)
            }
            ArchiveSink::Zst { encoder } => {
                copy_chunked(reader, encoder)?;
                Ok(())
            }
            ArchiveSink::SevenZip { writer } => {
                let mut entry = ArchiveEntry::new_file(arc_name);
                entry.size = size;
                writer
                    .push_archive_entry(entry, Some(reader))
                    .map(|_| ())
                    .map_err(sevenz_error)
            }
        }
    }

    fn finish(self) -> Result<(), FileSystemError> {
        match self {
            ArchiveSink::Zip { writer, .. } => {
                writer.finish().map_err(zip_error)?;
            }
            ArchiveSink::Tar { builder } => {
                let backend = builder.into_inner().map_err(FileSystemError::from)?;
                match backend {
                    TarBackend::Plain(mut file) => file.flush()?,
                    TarBackend::Gz(encoder) => {
                        let mut file = encoder.finish()?;
                        file.flush()?;
                    }
                    TarBackend::Zst(encoder) => {
                        let mut file = encoder.finish()?;
                        file.flush()?;
                    }
                    TarBackend::Xz(encoder) => {
                        let mut file = encoder.finish()?;
                        file.flush()?;
                    }
                    TarBackend::Bz2(encoder) => {
                        let mut file = encoder.finish()?;
                        file.flush()?;
                    }
                }
            }
            ArchiveSink::Zst { encoder } => {
                let mut file = encoder.finish()?;
                file.flush()?;
            }
            ArchiveSink::SevenZip { writer } => {
                let mut file = writer.finish()?;
                file.flush()?;
            }
        }

        Ok(())
    }
}

/// Streams `reader` to `writer` in fixed chunks so memory stays flat for
/// arbitrarily large entries.
fn copy_chunked(reader: &mut dyn Read, writer: &mut dyn Write) -> Result<(), FileSystemError> {
    let mut buffer = vec![0_u8; STREAM_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..read])?;
    }
}

/// Reader proxy that reports consumed bytes to the progress reporter.
struct CountingReader<'a> {
    inner: Box<dyn Read + Send>,
    progress: &'a dyn FileOperationProgressReporterTrait,
    path: String,
}

impl<'a> CountingReader<'a> {
    fn new(
        inner: Box<dyn Read + Send>,
        progress: &'a dyn FileOperationProgressReporterTrait,
        path: &str,
    ) -> Self {
        Self {
            inner,
            progress,
            path: path.to_owned(),
        }
    }
}

impl Read for CountingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if read > 0 {
            self.progress.advance_by(read as u64, Path::new(&self.path));
        }
        Ok(read)
    }
}

/// Writer proxy that reports produced bytes to the progress reporter.
struct CountingWriter<'a> {
    inner: std::fs::File,
    progress: &'a dyn FileOperationProgressReporterTrait,
    path: String,
}

impl<'a> CountingWriter<'a> {
    fn new(
        inner: std::fs::File,
        progress: &'a dyn FileOperationProgressReporterTrait,
        path: &str,
    ) -> Self {
        Self {
            inner,
            progress,
            path: path.to_owned(),
        }
    }
}

impl Write for CountingWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buffer)?;
        if written > 0 {
            self.progress
                .advance_by(written as u64, Path::new(&self.path));
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// "报告.doc" → "报告"; "photos" → "photos"; hidden ".gitignore" → ".gitignore".
fn archive_stem_of(path: &str) -> String {
    let name = display_name_from_path(path);
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => name,
    }
}

/// Stem used for the default extraction folder. Double extensions are stripped
/// whole ("photos.tar.gz" → "photos") and the original casing is preserved.
pub(super) fn extraction_stem_of(path: &Path) -> String {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return archive_stem_of(&path_to_string(path));
    };

    for suffix in [
        ".tar.gz", ".tgz", ".tar.zst", ".tzst", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tbz",
        ".zst", ".tar", ".zip", ".7z",
    ] {
        let stem_length = name.len().saturating_sub(suffix.len());
        if name.len() > suffix.len()
            && name.is_char_boundary(stem_length)
            && name[stem_length..].eq_ignore_ascii_case(suffix)
            && !name[..stem_length].is_empty()
        {
            return name[..stem_length].to_owned();
        }
    }

    name.to_owned()
}

fn unique_archive_path(
    directory: &str,
    stem: &str,
    extension: &str,
) -> Result<PathBuf, FileSystemError> {
    let local = vfs::resolve(directory)?;

    let mut attempt = 0_u32;
    loop {
        let file_name = if attempt == 0 {
            format!("{stem}.{}", extension)
        } else {
            format!("{stem} {attempt}.{}", extension)
        };

        let candidate = PathBuf::from(directory).join(file_name);
        match local.stat(&path_to_string(&candidate)) {
            Err(FileSystemError::NotFound(_)) => return Ok(candidate),
            Err(error) => return Err(error),
            Ok(_) => attempt += 1,
        }
    }
}

/// Creates a fresh folder named `stem` (suffixed " 2", " 3", … on clashes)
/// next to `archive` and returns its path.
fn unique_destination_dir(archive: &Path, stem: &str) -> Result<PathBuf, FileSystemError> {
    let parent = archive
        .parent()
        .ok_or_else(|| FileSystemError::InvalidInput("The archive has no parent folder".into()))?;

    let mut attempt = 0_u32;
    loop {
        let folder_name = if attempt == 0 {
            stem.to_owned()
        } else {
            format!("{stem} {attempt}")
        };

        let candidate = parent.join(folder_name);
        match candidate.try_exists() {
            Ok(false) => {
                std::fs::create_dir_all(&candidate)?;
                return Ok(candidate);
            }
            Ok(true) => attempt += 1,
            Err(error) => return Err(FileSystemError::from(error)),
        }
    }
}

fn entry_tree_size(backend: &dyn FileSystemBackend, path: &str) -> Result<u64, FileSystemError> {
    let stat = backend.stat(path)?;

    match stat.kind {
        EntryKind::Directory => {
            let mut total = 0;
            for entry in backend.read_dir(path)?.entries {
                total += entry_tree_size(backend, &entry.path)?;
            }
            Ok(total)
        }
        EntryKind::File => Ok(stat.size),
        _ => Ok(0),
    }
}

fn add_tree_to_archive(
    backend: &dyn FileSystemBackend,
    path: &str,
    arc_name: &str,
    sink: &mut ArchiveSink,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let annotate = |error| super::occupancy::annotate_lock_error(&[path.to_owned()], error);
    let stat = backend.stat(path).map_err(annotate)?;

    match stat.kind {
        EntryKind::Directory => {
            sink.add_directory(arc_name)?;

            let entries = backend.read_dir(path).map_err(annotate)?.entries;
            for entry in entries {
                let child_arc = format!("{arc_name}/{}", entry.name);
                add_tree_to_archive(backend, &entry.path, &child_arc, sink, progress)?;
            }

            Ok(())
        }
        EntryKind::File => {
            let reader = backend.open_read(path).map_err(annotate)?;
            let mut counting = CountingReader::new(reader, progress, path);
            sink.add_file(arc_name, stat.size, &mut counting)
                .map_err(annotate)
        }
        // Symlinks and special nodes are skipped; archives stay portable.
        _ => Ok(()),
    }
}

// -- Extraction -----------------------------------------------------------------

/// Splits an archive entry name into path components, rejecting absolute
/// paths, drive prefixes, and parent traversal ("zip slip" attacks).
fn validated_components(name: &str) -> Result<Vec<&str>, FileSystemError> {
    let mut components = Vec::new();

    for component in name.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => {
                return Err(FileSystemError::InvalidInput(format!(
                    "Blocked unsafe archive entry: {name}"
                )));
            }
            part if part.contains(':') => {
                return Err(FileSystemError::InvalidInput(format!(
                    "Blocked unsafe archive entry: {name}"
                )));
            }
            part => components.push(part),
        }
    }

    Ok(components)
}

/// Maps an archive entry name onto a path inside `root`.
fn sanitized_entry_path(root: &Path, name: &str) -> Result<PathBuf, FileSystemError> {
    let mut path = root.to_path_buf();
    for component in validated_components(name)? {
        path.push(component);
    }
    Ok(path)
}

/// Sums the uncompressed file sizes without writing anything, so the progress
/// bar knows its total — and every entry name is safe — before extraction
/// starts.
fn measure_uncompressed_size(
    archive_path: &Path,
    format: ArchiveFormat,
    password: Option<&str>,
) -> Result<u64, FileSystemError> {
    match format {
        ArchiveFormat::Zip => {
            let file = std::fs::File::open(archive_path)?;
            let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;

            let mut total = 0;
            for index in 0..archive.len() {
                // Encrypted entries refuse plain `by_index`, so route through
                // the decrypting variant whenever a password is available.
                let entry = if let Some(password) = password {
                    archive
                        .by_index_decrypt(index, password.as_bytes())
                        .map_err(zip_password_error)?
                } else {
                    archive.by_index(index).map_err(zip_error)?
                };
                let name = entry.name().map_err(zip_error)?;
                validated_components(&name)?;
                if !entry.is_dir() {
                    total += entry.size();
                }
            }
            Ok(total)
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2 => {
            let reader = open_tar_reader(archive_path, format)?;
            let mut archive = tar::Archive::new(reader);

            let mut total = 0;
            for entry in archive.entries().map_err(FileSystemError::from)? {
                let entry = entry?;
                if matches!(
                    entry.header().entry_type(),
                    tar::EntryType::Regular | tar::EntryType::Continuous
                ) {
                    validated_components(&entry.path()?.to_string_lossy())?;
                    total += entry.header().size().map_err(FileSystemError::from)?;
                }
            }
            Ok(total)
        }
        ArchiveFormat::Zst => Ok(0),
        ArchiveFormat::SevenZip => {
            let sevenz_password = password.map(Password::new).unwrap_or_else(Password::empty);
            let reader =
                ArchiveReader::open(archive_path, sevenz_password).map_err(sevenz_error)?;
            let mut total = 0;
            for entry in &reader.archive().files {
                validated_components(&entry.name)?;
                if !entry.is_directory {
                    total += entry.size;
                }
            }
            Ok(total)
        }
        ArchiveFormat::Rar | ArchiveFormat::Iso => Err(FileSystemError::Unsupported(
            "fs.archive_needs_external_tool".into(),
        )),
    }
}

/// The directory every entry of the archive lives under, when there is
/// exactly one and no entry sits directly at the top level. This is what makes
/// "extract here" land on the archive's own folder instead of nesting it.
fn top_level_root(
    archive_path: &Path,
    format: ArchiveFormat,
    password: Option<&str>,
) -> Result<Option<String>, FileSystemError> {
    let mut components: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut has_top_level_file = false;
    let mut collect = |name: &str| -> Result<(), FileSystemError> {
        let name = name.trim_matches('/');
        if name.is_empty() {
            return Ok(());
        }
        validated_components(name)?;
        match name.split_once(['/', '\\']) {
            Some((root, _)) => {
                components.insert(root.to_ascii_lowercase());
            }
            None => has_top_level_file = true,
        }
        Ok(())
    };

    match format {
        ArchiveFormat::Zip => {
            let file = std::fs::File::open(archive_path)?;
            let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
            for index in 0..archive.len() {
                let entry = if let Some(password) = password {
                    archive
                        .by_index_decrypt(index, password.as_bytes())
                        .map_err(zip_password_error)?
                } else {
                    archive.by_index(index).map_err(zip_error)?
                };
                collect(&entry.name().map_err(zip_error)?)?;
            }
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2 => {
            let reader = open_tar_reader(archive_path, format)?;
            let mut archive = tar::Archive::new(reader);
            for entry in archive.entries().map_err(FileSystemError::from)? {
                let entry = entry?;
                collect(&entry.path()?.to_string_lossy())?;
            }
        }
        ArchiveFormat::Zst => return Ok(None),
        ArchiveFormat::SevenZip => {
            let sevenz_password = password.map(Password::new).unwrap_or_else(Password::empty);
            let reader =
                ArchiveReader::open(archive_path, sevenz_password).map_err(sevenz_error)?;
            for entry in &reader.archive().files {
                collect(&entry.name)?;
            }
        }
        ArchiveFormat::Rar | ArchiveFormat::Iso => return Ok(None),
    }

    if has_top_level_file || components.len() != 1 {
        return Ok(None);
    }
    Ok(components.into_iter().next())
}

/// External extraction for the formats dae does not decode. `7z` handles both
/// RAR and ISO; `unrar` and `bsdtar` are the narrower fallbacks. The tool is
/// chosen per call rather than cached, because installing one while the app is
/// running is a normal thing to do.
fn extract_external(
    archive_path: &Path,
    format: ArchiveFormat,
    destination: &Path,
    password: Option<&str>,
) -> Result<(), FileSystemError> {
    use crate::fs::actions::command_available;

    let seven_zip = ["7z", "7zz", "7za"]
        .into_iter()
        .find(|program| command_available(program));
    if let Some(program) = seven_zip {
        let mut command = std::process::Command::new(program);
        command
            .arg("x")
            .arg("-y")
            .arg("-bd")
            .arg(format!("-o{}", destination.to_string_lossy()))
            .arg(archive_path);
        if let Some(password) = password.filter(|value| !value.is_empty()) {
            command.arg(format!("-p{password}"));
        }
        return run_extract_command(command, program);
    }

    if format == ArchiveFormat::Rar && command_available("unrar") {
        let mut command = std::process::Command::new("unrar");
        command
            .arg("x")
            .arg("-y")
            .arg("-o+")
            .arg(archive_path)
            .arg(destination);
        if let Some(password) = password.filter(|value| !value.is_empty()) {
            command.arg(format!("-p{password}"));
        }
        return run_extract_command(command, "unrar");
    }

    if command_available("bsdtar") {
        let mut command = std::process::Command::new("bsdtar");
        command
            .arg("x")
            .arg("-f")
            .arg(archive_path)
            .arg("-C")
            .arg(destination);
        return run_extract_command(command, "bsdtar");
    }

    Err(FileSystemError::Unsupported(format!(
        "fs.archive_missing_tool:{}",
        format.extension()
    )))
}

fn run_extract_command(
    mut command: std::process::Command,
    program: &str,
) -> Result<(), FileSystemError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .output()
        .map_err(|error| FileSystemError::Internal(format!("{program}: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(FileSystemError::Internal(if stderr.is_empty() {
            format!("{program} exited with {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(())
}

/// The external formats this machine can open right now, for the menu gate.
pub fn external_formats() -> Vec<&'static str> {
    use crate::fs::actions::command_available;
    let seven = ["7z", "7zz", "7za"].into_iter().any(command_available);
    let mut formats = Vec::new();
    if seven || command_available("unrar") || command_available("bsdtar") {
        formats.push("rar");
    }
    if seven || command_available("bsdtar") {
        formats.push("iso");
    }
    formats
}

fn open_tar_reader(
    archive_path: &Path,
    format: ArchiveFormat,
) -> Result<Box<dyn Read>, FileSystemError> {
    let file = std::fs::File::open(archive_path)?;
    match format {
        ArchiveFormat::TarGz => Ok(Box::new(GzDecoder::new(file))),
        ArchiveFormat::TarZst => Ok(Box::new(zstd::stream::read::Decoder::new(file)?)),
        ArchiveFormat::TarXz => Ok(Box::new(lzma_rust2::XzReader::new(file, true))),
        ArchiveFormat::TarBz2 => Ok(Box::new(bzip2::read::BzDecoder::new(file))),
        _ => Ok(Box::new(file)),
    }
}

fn extract_zst(
    archive_path: &Path,
    display_archive: &Path,
    root: &Path,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<u64, FileSystemError> {
    let out_name = extraction_stem_of(display_archive);
    let destination = sanitized_entry_path(root, &out_name)?;
    let file = std::fs::File::open(archive_path)?;
    let mut decoder = zstd::stream::read::Decoder::new(file)?;
    let output = std::fs::File::create(&destination)?;
    let mut writer = CountingWriter::new(output, progress, &out_name);
    let mut buffer = vec![0_u8; STREAM_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let read = decoder.read(&mut buffer)?;
        if read == 0 {
            return Ok(total);
        }
        writer.write_all(&buffer[..read])?;
        total += read as u64;
    }
}

/// True when any file entry of the zip carries the encryption flag.
fn zip_has_encrypted_entries(archive_path: &Path) -> Result<bool, FileSystemError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;

    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(zip_error)?;
        if !entry.is_dir() && entry.encrypted() {
            return Ok(true);
        }
    }

    Ok(false)
}

fn extract_zip(
    archive_path: &Path,
    root: &Path,
    password: Option<&str>,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;

    for index in 0..archive.len() {
        let mut entry = if let Some(password) = password {
            archive
                .by_index_decrypt(index, password.as_bytes())
                .map_err(zip_password_error)?
        } else {
            archive.by_index(index).map_err(zip_error)?
        };

        // Symlinks and special nodes are skipped; extraction stays portable.
        if entry.is_symlink() {
            continue;
        }

        let name = entry.name().map_err(zip_error)?;
        let destination = sanitized_entry_path(root, &name)?;

        if entry.is_dir() {
            std::fs::create_dir_all(&destination)?;
            continue;
        }

        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let output = std::fs::File::create(&destination)?;
        let mut writer = CountingWriter::new(output, progress, &name);
        copy_chunked(&mut entry, &mut writer)?;
    }

    Ok(())
}

fn extract_tar(
    archive_path: &Path,
    root: &Path,
    format: ArchiveFormat,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let reader = open_tar_reader(archive_path, format)?;
    let mut archive = tar::Archive::new(reader);

    for entry in archive.entries().map_err(FileSystemError::from)? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();

        match entry.header().entry_type() {
            tar::EntryType::Directory => {
                let destination = sanitized_entry_path(root, &name)?;
                std::fs::create_dir_all(&destination)?;
            }
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                let destination = sanitized_entry_path(root, &name)?;
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent)?;
                }

                let output = std::fs::File::create(&destination)?;
                let mut writer = CountingWriter::new(output, progress, &name);
                copy_chunked(&mut entry, &mut writer)?;
            }
            // Hard links, symlinks, devices, and fifos are skipped.
            _ => {}
        }
    }

    Ok(())
}

fn extract_sevenzip(
    archive_path: &Path,
    root: &Path,
    password: &Password,
    progress: &dyn FileOperationProgressReporterTrait,
) -> Result<(), FileSystemError> {
    let mut reader = ArchiveReader::open(archive_path, password.clone()).map_err(sevenz_error)?;

    reader
        .for_each_entries(|entry, data| {
            let name = entry.name.as_str();

            if entry.is_directory {
                let destination =
                    sanitized_entry_path(root, name).map_err(std::io::Error::other)?;
                std::fs::create_dir_all(&destination)?;
                return Ok(true);
            }

            let destination = sanitized_entry_path(root, name).map_err(std::io::Error::other)?;
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }

            let output = std::fs::File::create(&destination)?;
            let mut writer = CountingWriter::new(output, progress, name);
            std::io::copy(data, &mut writer)?;

            Ok(true)
        })
        .map_err(sevenz_error)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::test_support::TestProgress;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::Ordering as AtomicOrdering;

    fn make_archive_source_tree(root: &Path) {
        fs::create_dir_all(root.join("资料").join("nested")).expect("create nested directory");
        fs::write(root.join("root.txt"), "root content").expect("write root file");
        fs::write(root.join("资料/nested/leaf.txt"), "leaf content").expect("write leaf file");
    }

    #[test]
    fn compresses_and_extracts_every_archive_format() {
        let root = std::env::temp_dir().join(format!("dae-archive-test-{}", std::process::id()));
        let source = root.join("bundle");
        let output = root.join("output");
        fs::create_dir_all(&source).expect("create source directory");
        fs::create_dir_all(&output).expect("create output directory");
        make_archive_source_tree(&source);

        for format in [
            ArchiveFormat::Zip,
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::TarZst,
            ArchiveFormat::TarXz,
            ArchiveFormat::TarBz2,
            ArchiveFormat::SevenZip,
        ] {
            let compress_progress = TestProgress::new();
            let archive_path = compress_sync(
                vec![source.to_string_lossy().into_owned()],
                &output.to_string_lossy(),
                format,
                None,
                &compress_progress,
            )
            .expect("compress archive");

            let created = Path::new(&archive_path);
            assert!(created.is_file(), "archive exists: {archive_path}");
            assert_eq!(
                compress_progress.completed.load(AtomicOrdering::Relaxed),
                compress_progress.total.load(AtomicOrdering::Relaxed),
                "compression progress completes for {format:?}"
            );

            let extract_progress = TestProgress::new();
            let destination = extract_sync(&archive_path, None, None, &extract_progress)
                .expect("extract archive");

            let extracted_root = Path::new(&destination).join("bundle");
            assert_eq!(
                fs::read_to_string(extracted_root.join("root.txt")).expect("read extracted root"),
                "root content",
                "round-trip preserves files for {format:?}"
            );
            assert_eq!(
                fs::read_to_string(extracted_root.join("资料/nested/leaf.txt"))
                    .expect("read extracted leaf"),
                "leaf content",
                "round-trip preserves nested unicode paths for {format:?}"
            );
            assert_eq!(
                extract_progress.completed.load(AtomicOrdering::Relaxed),
                extract_progress.total.load(AtomicOrdering::Relaxed),
                "extraction progress completes for {format:?}"
            );

            fs::remove_dir_all(destination).expect("remove extraction folder");
        }

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn rejects_path_traversal_entries_during_extraction() {
        use std::io::Write;

        let root = std::env::temp_dir().join(format!("dae-zip-slip-test-{}", std::process::id()));
        fs::create_dir_all(&root).expect("create test directory");

        let archive_path = root.join("malicious.zip");
        let file = fs::File::create(&archive_path).expect("create malicious archive");
        let mut writer = ZipWriter::new(file);
        writer
            .start_file("../escaped.txt", SimpleFileOptions::default())
            .expect("start traversal entry");
        writer.write_all(b"escaped").expect("write traversal entry");
        writer.finish().expect("finish malicious archive");

        let error = extract_sync(
            &archive_path.to_string_lossy(),
            None,
            None,
            &TestProgress::new(),
        )
        .expect_err("traversal entries must be blocked");

        fs::remove_file(&archive_path).expect("remove malicious archive");
        fs::remove_dir(&root).expect("remove test directory");

        assert!(matches!(error, FileSystemError::InvalidInput(_)));
        assert!(!root.join("../escaped.txt").exists());
    }

    #[test]
    fn compresses_and_extracts_password_protected_sevenzip() {
        let root =
            std::env::temp_dir().join(format!("dae-7z-password-test-{}", std::process::id()));
        let source = root.join("bundle");
        let output = root.join("output");
        fs::create_dir_all(&source).expect("create source directory");
        fs::create_dir_all(&output).expect("create output directory");
        make_archive_source_tree(&source);

        let archive_path = compress_sync(
            vec![source.to_string_lossy().into_owned()],
            &output.to_string_lossy(),
            ArchiveFormat::SevenZip,
            Some("正确密码123"),
            &TestProgress::new(),
        )
        .expect("compress encrypted archive");

        // Without a password the encrypted header cannot be read.
        let error = extract_sync(&archive_path, None, None, &TestProgress::new())
            .expect_err("extracting without the password must fail");
        assert!(matches!(error, FileSystemError::WrongPassword(_)));

        // A wrong password is rejected the same way.
        let error = extract_sync(&archive_path, None, Some("错误密码"), &TestProgress::new())
            .expect_err("a wrong password must be rejected");
        assert!(matches!(error, FileSystemError::WrongPassword(_)));

        // The correct password round-trips the content.
        let destination = extract_sync(
            &archive_path,
            None,
            Some("正确密码123"),
            &TestProgress::new(),
        )
        .expect("extract with the correct password");
        assert_eq!(
            fs::read_to_string(Path::new(&destination).join("bundle/root.txt"))
                .expect("read extracted root"),
            "root content"
        );

        fs::remove_dir_all(destination).expect("remove extraction folder");
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn rejects_passwords_for_formats_without_encryption() {
        let root = std::env::temp_dir().join(format!(
            "dae-archive-password-unsupported-{}",
            std::process::id()
        ));
        let source = root.join("bundle");
        fs::create_dir_all(&source).expect("create source directory");
        fs::write(source.join("root.txt"), "root content").expect("write root file");

        for format in [ArchiveFormat::Tar, ArchiveFormat::TarGz] {
            let error = compress_sync(
                vec![source.to_string_lossy().into_owned()],
                &root.to_string_lossy(),
                format,
                Some("secret"),
                &TestProgress::new(),
            )
            .expect_err("formats without encryption must reject passwords");
            assert!(matches!(error, FileSystemError::InvalidInput(_)));
        }

        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn extracts_password_protected_zip() {
        use std::io::Write;
        use zip::unstable::write::FileOptionsExt;

        let root =
            std::env::temp_dir().join(format!("dae-zip-password-test-{}", std::process::id()));
        fs::create_dir_all(&root).expect("create test directory");

        // The zip writer only offers the legacy ZipCrypto scheme, which is
        // exactly what decades of existing encrypted zips use. Since 8.0 it
        // returns a `Result`, rejecting an empty password outright.
        let archive_path = root.join("secret.zip");
        let file = fs::File::create(&archive_path).expect("create encrypted zip");
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(
                "root.txt",
                SimpleFileOptions::default()
                    .with_deprecated_encryption(b"letmein")
                    .expect("apply legacy ZipCrypto encryption"),
            )
            .expect("start encrypted entry");
        writer
            .write_all(b"secret content")
            .expect("write encrypted entry");
        writer.finish().expect("finish encrypted zip");

        // Without a password the encrypted entries are detected up front.
        let error = extract_sync(
            &archive_path.to_string_lossy(),
            None,
            None,
            &TestProgress::new(),
        )
        .expect_err("extracting an encrypted zip without a password must fail");
        assert!(matches!(error, FileSystemError::WrongPassword(_)));

        // The correct password decrypts the content.
        let destination = extract_sync(
            &archive_path.to_string_lossy(),
            None,
            Some("letmein"),
            &TestProgress::new(),
        )
        .expect("extract with the correct password");
        assert_eq!(
            fs::read_to_string(Path::new(&destination).join("root.txt"))
                .expect("read extracted file"),
            "secret content"
        );

        fs::remove_dir_all(destination).expect("remove extraction folder");
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn compresses_and_extracts_password_protected_zip() {
        let root =
            std::env::temp_dir().join(format!("dae-zip-create-password-{}", std::process::id()));
        let source = root.join("bundle");
        let output = root.join("output");
        fs::create_dir_all(&source).expect("create source directory");
        fs::create_dir_all(&output).expect("create output directory");
        make_archive_source_tree(&source);

        let archive_path = compress_sync(
            vec![source.to_string_lossy().into_owned()],
            &output.to_string_lossy(),
            ArchiveFormat::Zip,
            Some("正确密码123"),
            &TestProgress::new(),
        )
        .expect("compress encrypted zip");

        // The writer must actually encrypt the file entries (WinZip AES).
        assert!(
            zip_has_encrypted_entries(Path::new(&archive_path)).expect("probe encryption flag"),
            "created zip carries encrypted entries"
        );

        // Without a password the encrypted entries are detected up front.
        let error = extract_sync(&archive_path, None, None, &TestProgress::new())
            .expect_err("extracting without the password must fail");
        assert!(matches!(error, FileSystemError::WrongPassword(_)));

        // A wrong password is rejected the same way.
        let error = extract_sync(&archive_path, None, Some("错误密码"), &TestProgress::new())
            .expect_err("a wrong password must be rejected");
        assert!(matches!(error, FileSystemError::WrongPassword(_)));

        // The correct password round-trips the content, nested unicode included.
        let destination = extract_sync(
            &archive_path,
            None,
            Some("正确密码123"),
            &TestProgress::new(),
        )
        .expect("extract with the correct password");
        let extracted_root = Path::new(&destination).join("bundle");
        assert_eq!(
            fs::read_to_string(extracted_root.join("root.txt")).expect("read extracted root"),
            "root content"
        );
        assert_eq!(
            fs::read_to_string(extracted_root.join("资料/nested/leaf.txt"))
                .expect("read extracted leaf"),
            "leaf content"
        );

        fs::remove_dir_all(destination).expect("remove extraction folder");
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn derives_extraction_folder_stems_from_archive_names() {
        assert_eq!(extraction_stem_of(Path::new("Photos.tar.gz")), "Photos");
        assert_eq!(extraction_stem_of(Path::new("backup.TGZ")), "backup");
        assert_eq!(extraction_stem_of(Path::new("报告.zip")), "报告");
        assert_eq!(extraction_stem_of(Path::new("bundle.7z")), "bundle");
        assert_eq!(extraction_stem_of(Path::new("archive.tar")), "archive");
        assert_eq!(extraction_stem_of(Path::new("backup.tar.zst")), "backup");
        assert_eq!(extraction_stem_of(Path::new("backup.tzst")), "backup");
        assert_eq!(extraction_stem_of(Path::new("backup.tar.xz")), "backup");
        assert_eq!(extraction_stem_of(Path::new("backup.tar.bz2")), "backup");
        assert_eq!(extraction_stem_of(Path::new("data.bin.zst")), "data.bin");
    }

    #[test]
    fn compresses_and_extracts_single_zst_and_split_volumes() {
        let root = std::env::temp_dir().join(format!("dae-zst-split-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let output = root.join("output");
        fs::create_dir_all(&output).unwrap();
        let file = root.join("big.bin");
        let payload: Vec<u8> = (0..180_000).map(|i| ((i * 7) % 253) as u8).collect();
        fs::write(&file, &payload).unwrap();

        // Single-file .zst round-trip
        let zst_path = compress_sync(
            vec![file.to_string_lossy().into_owned()],
            &output.to_string_lossy(),
            ArchiveFormat::Zst,
            None,
            &TestProgress::new(),
        )
        .unwrap();
        assert!(zst_path.ends_with(".zst"));
        let extract_dir = root.join("zst_out");
        extract_sync(
            &zst_path,
            Some(&extract_dir.to_string_lossy()),
            None,
            &TestProgress::new(),
        )
        .unwrap();
        assert_eq!(fs::read(extract_dir.join("big.bin")).unwrap(), payload);

        // Split-volume uncompressed zip + transparent .001 extract
        let first_part = compress_sync_with_options(
            vec![file.to_string_lossy().into_owned()],
            &output.to_string_lossy(),
            ArchiveFormat::Zip,
            &CompressOptions {
                password: None,
                level: CompressionLevel::Store,
                split_volume_bytes: Some(70_000),
                archive_name: Some("vol_archive".to_owned()),
            },
            &TestProgress::new(),
        )
        .unwrap();
        assert!(first_part.ends_with(".zip.001"));
        let vol_out = root.join("vol_out");
        extract_sync(
            &first_part,
            Some(&vol_out.to_string_lossy()),
            None,
            &TestProgress::new(),
        )
        .unwrap();
        assert_eq!(fs::read(vol_out.join("big.bin")).unwrap(), payload);

        let _ = fs::remove_dir_all(&root);
    }
}
