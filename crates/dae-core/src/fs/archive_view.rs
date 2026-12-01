//! The `archive:` backend: one archive file on the local disk, one read-only
//! tree (docs/decisions/archive-browse.md).
//!
//! Browsing and previewing are index-based, never full-archive extraction:
//! ZIP's central directory, TAR/TAR.GZ header scans, and 7Z headers produce a
//! flat member list cached in-process, and `read_dir` slices children out of it.
//! RAR and ISO are supported when `7z`, `unrar`, or `bsdtar` is installed.
//!
//! The one thing this backend refuses to guess is encryption: an encrypted
//! archive answers `fs.archive_encrypted` for the whole tree, because listing
//! names while withholding content is a worse answer than "extract me".

use super::actions::command_available;
use super::archive::zip_error;
use super::error::FileSystemError;
use super::local::build_breadcrumbs;
use super::search::SearchFilters;
use super::types::{
    Breadcrumb, DirectoryEntry, DirectoryView, EntryKind, EntryStat, FileProperties, NewEntryKind,
    SearchResponse,
};
use super::url::{EntryUrl, Location};
use super::vfs::{FileSystemBackend, SharedBackend};
use flate2::read::GzDecoder;
use sevenz_rust2::{Archive as SevenZipArchive, BlockDecoder, EncoderMethod, Password};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child as ProcessChild, ChildStdout, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::SystemTime;

/// The archive formats this backend can browse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrowsedFormat {
    Zip,
    Tar,
    TarGz,
    SevenZip,
    Rar,
    Iso,
}

impl BrowsedFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
            Self::SevenZip => "7Z",
            Self::Rar => "RAR",
            Self::Iso => "ISO",
        }
    }

    fn detect(path: &Path) -> Option<Self> {
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_lowercase();
        if name.ends_with(".zip") {
            Some(Self::Zip)
        } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Some(Self::TarGz)
        } else if name.ends_with(".tar") {
            Some(Self::Tar)
        } else if name.ends_with(".7z") {
            Some(Self::SevenZip)
        } else if name.ends_with(".rar") {
            Some(Self::Rar)
        } else if name.ends_with(".iso") {
            Some(Self::Iso)
        } else {
            None
        }
    }

    /// The browsable subset of `archive::ArchiveFormat`'s name detection.
    /// A remote target is rejected by `open_backend`, not here — the reason
    /// ("no seekable file") belongs to the whole archive, not its name.
    fn of_path(path: &Path) -> Result<Self, FileSystemError> {
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_lowercase();
        let Some(format) = Self::detect(path) else {
            return Err(FileSystemError::InvalidInput(format!(
                "fs.archive_format_unsupported: {name}"
            )));
        };
        if matches!(format, Self::Rar | Self::Iso) && external_tool_for(format).is_none() {
            return Err(FileSystemError::InvalidInput(format!(
                "fs.archive_format_unsupported: {name}"
            )));
        }
        Ok(format)
    }
}

/// True when the filename carries an archive extension recognized by dae.
pub fn is_archive_file_name(path: &str) -> bool {
    BrowsedFormat::detect(Path::new(path)).is_some()
}

/// True when `path` is a local archive file that the `archive:` backend can
/// browse directly in-place.
pub fn is_browsable_archive_path(path: &str) -> bool {
    super::vfs::is_local_path(path) && BrowsedFormat::of_path(Path::new(path)).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExternalTool {
    SevenZip(&'static str),
    Unrar,
    Bsdtar,
}

fn external_tool_for(format: BrowsedFormat) -> Option<ExternalTool> {
    if !matches!(format, BrowsedFormat::Rar | BrowsedFormat::Iso) {
        return None;
    }
    if let Some(program) = ["7z", "7zz", "7za"]
        .into_iter()
        .find(|program| command_available(program))
    {
        return Some(ExternalTool::SevenZip(program));
    }
    if format == BrowsedFormat::Rar && command_available("unrar") {
        return Some(ExternalTool::Unrar);
    }
    if command_available("bsdtar") {
        return Some(ExternalTool::Bsdtar);
    }
    None
}

#[derive(Debug, Clone)]
enum MemberData {
    /// The byte range after the local header, plus how it was compressed.
    Zip {
        start: u64,
        compressed: u64,
        method: zip::CompressionMethod,
    },
    /// The byte offset of the member's data inside the uncompressed TAR file.
    Tar { data_start: u64 },
    /// The uncompressed byte offset of the member's data inside the TAR.GZ stream.
    TarGz { data_start: u64 },
    /// The file index and raw entry name inside the 7Z archive.
    SevenZip { file_index: usize, entry_name: String },
    /// Raw archive entry name passed to the external extraction tool.
    External { raw_name: String },
}

/// One archive member with its inner path split into sanitized segments.
#[derive(Debug, Clone)]
struct Member {
    segments: Vec<String>,
    is_dir: bool,
    size: u64,
    modified_ms: Option<u64>,
    data: MemberData,
}

/// The backend for one archive file. Stateless beyond the target: both ZIP
/// central directories and TAR scans share the process-wide LRU index cache
/// keyed by path, modification time, and size.
pub struct ArchiveBackend {
    target: PathBuf,
    /// The verbatim local path text, so child paths round-trip exactly the
    /// way the shell typed the archive.
    target_text: String,
    format: BrowsedFormat,
}

/// Opens the backend for one `archive:` URL. Only a local target can browse:
/// a remote target has no seekable file, and random access — not streaming —
/// is what both formats' indexes assume.
pub fn open_backend(url: &EntryUrl) -> Result<SharedBackend, FileSystemError> {
    let Location::Archive { target, .. } = url.location() else {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.archive_local_only: {url}"
        )));
    };
    let Some(target_text) = target.local_path() else {
        return Err(FileSystemError::InvalidInput(format!(
            "fs.archive_local_only: {url}"
        )));
    };
    let format = BrowsedFormat::of_path(Path::new(target_text))?;
    Ok(Arc::new(ArchiveBackend {
        target: PathBuf::from(target_text),
        target_text: target_text.to_owned(),
        format,
    }))
}

impl ArchiveBackend {
    /// Splits one archive path back into the backend's own target and the
    /// inner segments. Every method re-parses — paths are the only state a
    /// caller carries, and re-parsing is cheaper than caching per call.
    fn split(&self, path: &str) -> Result<Vec<String>, FileSystemError> {
        let url = EntryUrl::parse(path)?;
        match url.location() {
            Location::Archive { segments, .. } => Ok(segments.clone()),
            _ => Err(FileSystemError::InvalidInput(format!(
                "fs.archive_local_only: {path}"
            ))),
        }
    }

    /// The member index for this backend's target.
    fn members(&self) -> Result<Arc<Vec<Member>>, FileSystemError> {
        cached_members(&self.target, self.format)
    }

    fn breadcrumbs(&self, inner: &[String]) -> Vec<Breadcrumb> {
        let mut crumbs = build_breadcrumbs(&self.target);
        // The archive file itself is replaced by its `archive:` root, so the
        // last crumb never points back at the container as a plain file.
        crumbs.pop();
        let mut archive_path = format!("archive:{}!", self.target_text);
        crumbs.push(Breadcrumb {
            name: self
                .target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.target_text.clone()),
            path: archive_path.clone(),
        });
        for segment in inner {
            archive_path.push('/');
            archive_path.push_str(segment);
            crumbs.push(Breadcrumb {
                name: segment.clone(),
                path: archive_path.clone(),
            });
        }
        crumbs
    }
}

/// A read_dir child: a member, or a directory the index only implies (ZIP
/// routinely omits explicit entries for intermediate folders).
struct Child<'a> {
    name: String,
    member: Option<&'a Member>,
    directory: bool,
}

fn children_of<'a>(members: &'a [Member], prefix: &[String]) -> Vec<Child<'a>> {
    let mut children: Vec<Child<'a>> = Vec::new();
    for member in members {
        let Some(rest) = member.segments.strip_prefix(prefix) else {
            continue;
        };
        let Some(name) = rest.first() else {
            continue;
        };
        let directory = rest.len() > 1 || member.is_dir;
        match children.iter_mut().find(|child| child.name == *name) {
            // An explicit member outranks an earlier implied directory.
            Some(existing) => {
                if existing.member.is_none() && !directory {
                    *existing = Child {
                        name: name.clone(),
                        member: Some(member),
                        directory: false,
                    };
                }
            }
            None => children.push(Child {
                name: name.clone(),
                member: Some(member),
                directory,
            }),
        }
    }
    children.sort_by(|a, b| a.name.cmp(&b.name));
    children
}

fn directory_entry(
    url: &EntryUrl,
    name: &str,
    child: &Child<'_>,
) -> Result<DirectoryEntry, FileSystemError> {
    let member = child.member;
    let directory = child.directory || member.is_some_and(|member| member.is_dir);
    Ok(DirectoryEntry {
        name: name.to_owned(),
        path: url.join(name).to_string(),
        kind: if directory {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        modified_at: member.and_then(|member| member.modified_ms),
        created_at: None,
        created_fallback: false,
        size: member.filter(|_| !directory).map(|member| member.size),
        hidden: name.starts_with('.'),
        read_only: false,
        broken_link: None,
    })
}

fn zip_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let file = std::fs::File::open(target)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
    let mut members = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        // Raw: the index reads metadata only, and by_index would insist on
        // a password for AES members before `encrypted()` could be seen.
        let entry = archive.by_index_raw(index).map_err(zip_error)?;
        if entry.encrypted() {
            return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
        }
        let raw_name = entry.name().map_err(zip_error)?;
        let segments = super::url::normalize_segments(&raw_name);
        if segments.is_empty() {
            continue;
        }
        members.push(Member {
            is_dir: entry.is_dir(),
            size: entry.size(),
            modified_ms: entry.last_modified().and_then(zip_modified_ms),
            data: MemberData::Zip {
                start: entry.data_start().ok_or_else(|| {
                    FileSystemError::Io(format!("zip data start unavailable: {raw_name}"))
                })?,
                compressed: entry.compressed_size(),
                method: entry.compression(),
            },
            segments,
        });
    }
    Ok(members)
}

/// ZIP's local timestamp is DOS-era civil fields with no epoch handy and no
/// `chrono` in this crate; days-from-civil is five lines and keeps the
/// conversion where the data lives.
fn zip_modified_ms(time: zip::DateTime) -> Option<u64> {
    let year = i64::from(time.year());
    let month = i64::from(time.month());
    let day = i64::from(time.day());
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days.checked_mul(86_400)?
        + i64::from(time.hour()) * 3_600
        + i64::from(time.minute()) * 60
        + i64::from(time.second());
    seconds.checked_mul(1000)?.try_into().ok()
}
/// A reader that shares its byte position, so a `tar::Archive` scan can
/// record where each member's data starts without reading the data.
struct CountingReader<R> {
    inner: R,
    position: Arc<std::sync::atomic::AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.position
            .fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(read)
    }
}

fn tar_member_from<R: Read>(
    entry: &tar::Entry<'_, R>,
    data: MemberData,
) -> Result<Option<Member>, FileSystemError> {
    let segments = super::url::normalize_segments(&entry.path()?.to_string_lossy());
    if segments.is_empty() {
        return Ok(None);
    }
    Ok(Some(Member {
        is_dir: entry.header().entry_type().is_dir(),
        size: entry.size(),
        modified_ms: entry
            .header()
            .mtime()
            .ok()
            .and_then(|s| s.checked_mul(1000)),
        data,
        segments,
    }))
}

fn tar_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let file = std::fs::File::open(target)?;
    let mut archive = tar::Archive::new(file);
    let mut members = Vec::new();
    // Plain TAR is seekable: `entries_with_seek` jumps over member payloads
    // and reads only the 512-byte headers, keeping large-archive scans fast.
    for entry in archive.entries_with_seek()? {
        let entry = entry?;
        let data_start = entry.raw_file_position();
        if let Some(member) = tar_member_from(&entry, MemberData::Tar { data_start })? {
            members.push(member);
        }
    }
    Ok(members)
}

fn tar_gz_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let file = BufReader::new(std::fs::File::open(target)?);
    let decoder = GzDecoder::new(file);
    let position = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counting = CountingReader {
        inner: decoder,
        position: Arc::clone(&position),
    };
    let mut archive = tar::Archive::new(counting);
    let mut members = Vec::new();
    for entry in archive.entries()? {
        let entry = entry?;
        // The iterator yields each entry with its data still unread, so the
        // shared counter holds the uncompressed data start offset here.
        let data_start = position.load(std::sync::atomic::Ordering::Relaxed);
        if let Some(member) = tar_member_from(&entry, MemberData::TarGz { data_start })? {
            members.push(member);
        }
    }
    Ok(members)
}

fn sevenz_browse_error(error: sevenz_rust2::Error) -> FileSystemError {
    match error {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => {
            FileSystemError::InvalidInput("fs.archive_encrypted".into())
        }
        other => FileSystemError::Io(other.to_string()),
    }
}

fn sevenzip_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let archive = SevenZipArchive::open_with_password(target, &Password::empty())
        .map_err(sevenz_browse_error)?;
    if archive.blocks.iter().any(|block| {
        block
            .coders
            .iter()
            .any(|coder| coder.encoder_method_id() == EncoderMethod::ID_AES256_SHA256)
    }) {
        return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
    }
    let mut members = Vec::with_capacity(archive.files.len());
    for (file_index, entry) in archive.files.iter().enumerate() {
        if entry.is_anti_item {
            continue;
        }
        let segments = super::url::normalize_segments(&entry.name);
        if segments.is_empty() {
            continue;
        }
        let modified_ms = if entry.has_last_modified_date {
            SystemTime::from(entry.last_modified_date)
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_millis() as u64)
        } else {
            None
        };
        members.push(Member {
            segments,
            is_dir: entry.is_directory,
            size: entry.size,
            modified_ms,
            data: MemberData::SevenZip {
                file_index,
                entry_name: entry.name.clone(),
            },
        });
    }
    Ok(members)
}

fn configure_background_command(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn external_members(target: &Path, format: BrowsedFormat) -> Result<Vec<Member>, FileSystemError> {
    let tool = external_tool_for(format).ok_or_else(|| {
        FileSystemError::InvalidInput(format!(
            "fs.archive_format_unsupported: {}",
            target.display()
        ))
    })?;
    match tool {
        ExternalTool::SevenZip(program) => {
            let mut command = Command::new(program);
            command
                .arg("l")
                .arg("-slt")
                .arg("-ba")
                .arg("-sccUTF-8")
                .arg("-p")
                .arg(target);
            configure_background_command(&mut command);
            let output = command
                .output()
                .map_err(|error| FileSystemError::Io(format!("{program}: {error}")))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                if stderr.to_ascii_lowercase().contains("wrong password")
                    || stderr.to_ascii_lowercase().contains("encrypted")
                {
                    return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
                }
                return Err(FileSystemError::Io(if stderr.trim().is_empty() {
                    format!("{program} exited with {}", output.status)
                } else {
                    stderr.trim().to_owned()
                }));
            }
            parse_7z_slt(&String::from_utf8_lossy(&output.stdout))
        }
        ExternalTool::Unrar => {
            let mut command = Command::new("unrar");
            command.arg("lt").arg("-p-").arg(target);
            configure_background_command(&mut command);
            let output = command
                .output()
                .map_err(|error| FileSystemError::Io(format!("unrar: {error}")))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                if stderr.to_ascii_lowercase().contains("password")
                    || stderr.to_ascii_lowercase().contains("encrypted")
                {
                    return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
                }
                return Err(FileSystemError::Io(if stderr.trim().is_empty() {
                    format!("unrar exited with {}", output.status)
                } else {
                    stderr.trim().to_owned()
                }));
            }
            parse_unrar_lt(&String::from_utf8_lossy(&output.stdout))
        }
        ExternalTool::Bsdtar => {
            let mut command = Command::new("bsdtar");
            command.arg("-tf").arg(target);
            configure_background_command(&mut command);
            let output = command
                .output()
                .map_err(|error| FileSystemError::Io(format!("bsdtar: {error}")))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(FileSystemError::Io(if stderr.trim().is_empty() {
                    format!("bsdtar exited with {}", output.status)
                } else {
                    stderr.trim().to_owned()
                }));
            }
            let mut members = Vec::new();
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let raw = line.trim_end_matches('\r');
                if raw.is_empty() {
                    continue;
                }
                let is_dir = raw.ends_with('/') || raw.ends_with('\\');
                let segments = super::url::normalize_segments(raw);
                if segments.is_empty() {
                    continue;
                }
                members.push(Member {
                    segments,
                    is_dir,
                    size: 0,
                    modified_ms: None,
                    data: MemberData::External {
                        raw_name: raw.to_owned(),
                    },
                });
            }
            Ok(members)
        }
    }
}

fn parse_7z_slt(stdout: &str) -> Result<Vec<Member>, FileSystemError> {
    let mut members = Vec::new();
    let mut path: Option<String> = None;
    let mut size: u64 = 0;
    let mut is_dir = false;
    let mut encrypted = false;

    let flush = |members: &mut Vec<Member>,
                 path: &mut Option<String>,
                 size: &mut u64,
                 is_dir: &mut bool,
                 encrypted: &mut bool|
     -> Result<(), FileSystemError> {
        if *encrypted {
            return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
        }
        if let Some(raw_name) = path.take() {
            let segments = super::url::normalize_segments(&raw_name);
            if !segments.is_empty() {
                members.push(Member {
                    segments,
                    is_dir: *is_dir,
                    size: if *is_dir { 0 } else { *size },
                    modified_ms: None,
                    data: MemberData::External { raw_name },
                });
            }
        }
        *size = 0;
        *is_dir = false;
        *encrypted = false;
        Ok(())
    };

    for line in stdout.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            flush(
                &mut members,
                &mut path,
                &mut size,
                &mut is_dir,
                &mut encrypted,
            )?;
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(" = ") {
            match key.trim() {
                "Path" => path = Some(value.to_owned()),
                "Size" => size = value.trim().parse::<u64>().unwrap_or(0),
                "Folder" => is_dir = value.trim() == "+",
                "Attributes" if value.trim_start().starts_with('D') => is_dir = true,
                "Encrypted" if value.trim() == "+" => encrypted = true,
                _ => {}
            }
        }
    }
    flush(
        &mut members,
        &mut path,
        &mut size,
        &mut is_dir,
        &mut encrypted,
    )?;
    Ok(members)
}

fn parse_unrar_lt(stdout: &str) -> Result<Vec<Member>, FileSystemError> {
    let mut members = Vec::new();
    let mut name: Option<String> = None;
    let mut size: u64 = 0;
    let mut is_dir = false;
    let mut encrypted = false;

    let flush = |members: &mut Vec<Member>,
                 name: &mut Option<String>,
                 size: &mut u64,
                 is_dir: &mut bool,
                 encrypted: &mut bool|
     -> Result<(), FileSystemError> {
        if *encrypted {
            return Err(FileSystemError::InvalidInput("fs.archive_encrypted".into()));
        }
        if let Some(raw_name) = name.take() {
            let segments = super::url::normalize_segments(&raw_name);
            if !segments.is_empty() {
                members.push(Member {
                    segments,
                    is_dir: *is_dir,
                    size: if *is_dir { 0 } else { *size },
                    modified_ms: None,
                    data: MemberData::External { raw_name },
                });
            }
        }
        *size = 0;
        *is_dir = false;
        *encrypted = false;
        Ok(())
    };

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(
                &mut members,
                &mut name,
                &mut size,
                &mut is_dir,
                &mut encrypted,
            )?;
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let value = value.trim();
            match key.trim() {
                "Name" => name = Some(value.to_owned()),
                "Type" => is_dir = value.eq_ignore_ascii_case("Directory"),
                "Size" => size = value.parse::<u64>().unwrap_or(0),
                "Flags" if value.to_ascii_lowercase().contains("encrypted") => encrypted = true,
                _ => {}
            }
        }
    }
    flush(
        &mut members,
        &mut name,
        &mut size,
        &mut is_dir,
        &mut encrypted,
    )?;
    Ok(members)
}

struct ChannelReader {
    rx: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
    current: Vec<u8>,
    pos: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.current.len() {
            match self.rx.recv() {
                Ok(Ok(chunk)) => {
                    self.current = chunk;
                    self.pos = 0;
                }
                Ok(Err(err)) => return Err(err),
                Err(_) => return Ok(0),
            }
        }
        let available = &self.current[self.pos..];
        let count = available.len().min(buf.len());
        buf[..count].copy_from_slice(&available[..count]);
        self.pos += count;
        Ok(count)
    }
}

struct ProcessStdoutReader {
    child: ProcessChild,
    stdout: Option<ChildStdout>,
}

impl Read for ProcessStdoutReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(0);
        };
        let n = stdout.read(buf)?;
        if n == 0 {
            self.stdout.take();
            let status = self.child.wait()?;
            if !status.success() {
                return Err(std::io::Error::other(format!(
                    "archive helper exited with {status}"
                )));
            }
        }
        Ok(n)
    }
}

impl Drop for ProcessStdoutReader {
    fn drop(&mut self) {
        self.stdout.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn open_external_entry(
    target: &Path,
    format: BrowsedFormat,
    raw_name: &str,
) -> Result<Box<dyn Read + Send>, FileSystemError> {
    let tool = external_tool_for(format).ok_or_else(|| {
        FileSystemError::Unsupported(format!(
            "fs.archive_format_unsupported: {}",
            target.display()
        ))
    })?;
    let mut command = match tool {
        ExternalTool::SevenZip(program) => {
            let mut command = Command::new(program);
            command
                .arg("x")
                .arg("-so")
                .arg("-y")
                .arg("-bd")
                .arg("-p")
                .arg(target)
                .arg(raw_name);
            command
        }
        ExternalTool::Unrar => {
            let mut command = Command::new("unrar");
            command
                .arg("p")
                .arg("-inul")
                .arg("-p-")
                .arg(target)
                .arg(raw_name);
            command
        }
        ExternalTool::Bsdtar => {
            let mut command = Command::new("bsdtar");
            command.arg("-xOf").arg(target).arg(raw_name);
            command
        }
    };
    configure_background_command(&mut command);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| FileSystemError::Io(error.to_string()))?;
    let stdout = child.stdout.take();
    Ok(Box::new(ProcessStdoutReader { child, stdout }))
}

struct CachedIndex {
    format: BrowsedFormat,
    mtime_ms: u64,
    size: u64,
    last_used: u64,
    members: Arc<Vec<Member>>,
}

#[derive(Default)]
struct IndexCache {
    clock: u64,
    entries: HashMap<PathBuf, CachedIndex>,
}

const INDEX_CACHE_CAP: usize = 32;

/// The archive index cache: one parse per `(path, format, mtime, size)`,
/// process-wide with LRU eviction at [`INDEX_CACHE_CAP`].
fn cached_members(
    target: &Path,
    format: BrowsedFormat,
) -> Result<Arc<Vec<Member>>, FileSystemError> {
    let metadata = std::fs::metadata(target)?;
    let mtime_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let size = metadata.len();

    static CACHE: LazyLock<Mutex<IndexCache>> = LazyLock::new(|| Mutex::new(IndexCache::default()));
    let mut guard = CACHE.lock().expect("archive index cache poisoned");
    if let Some(entry) = guard.entries.get(target)
        && entry.format == format
        && entry.mtime_ms == mtime_ms
        && entry.size == size
    {
        let members = Arc::clone(&entry.members);
        guard.clock = guard.clock.wrapping_add(1);
        let stamp = guard.clock;
        if let Some(entry) = guard.entries.get_mut(target) {
            entry.last_used = stamp;
        }
        return Ok(members);
    }
    // Parse outside the cache lock so a large archive does not stall other tabs.
    drop(guard);

    let members = Arc::new(match format {
        BrowsedFormat::Zip => zip_members(target)?,
        BrowsedFormat::Tar => tar_members(target)?,
        BrowsedFormat::TarGz => tar_gz_members(target)?,
        BrowsedFormat::SevenZip => sevenzip_members(target)?,
        BrowsedFormat::Rar | BrowsedFormat::Iso => external_members(target, format)?,
    });

    let mut guard = CACHE.lock().expect("archive index cache poisoned");
    if guard.entries.len() >= INDEX_CACHE_CAP
        && !guard.entries.contains_key(target)
        && let Some(oldest_key) = guard
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
    {
        guard.entries.remove(&oldest_key);
    }
    guard.clock = guard.clock.wrapping_add(1);
    let stamp = guard.clock;
    guard.entries.insert(
        target.to_owned(),
        CachedIndex {
            format,
            mtime_ms,
            size,
            last_used: stamp,
            members: Arc::clone(&members),
        },
    );
    Ok(members)
}

#[cfg(test)]
fn tar_index(target: &Path) -> Result<Arc<Vec<Member>>, FileSystemError> {
    cached_members(target, BrowsedFormat::Tar)
}

#[cfg(test)]
fn zip_index(target: &Path) -> Result<Arc<Vec<Member>>, FileSystemError> {
    cached_members(target, BrowsedFormat::Zip)
}

/// One entry in an archive preview tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePreviewEntry {
    pub name: String,
    pub inner_path: String,
    pub depth: usize,
    pub is_dir: bool,
    pub size: u64,
}

/// Snapshot of an archive's contents for the preview pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePreview {
    pub format_label: &'static str,
    pub folder_count: usize,
    pub file_count: usize,
    pub total_uncompressed_size: u64,
    pub encrypted: bool,
    pub browsable: bool,
    pub error: Option<String>,
    pub entries: Vec<ArchivePreviewEntry>,
    pub truncated: bool,
}

#[derive(Default)]
struct PreviewNode {
    is_dir: bool,
    size: u64,
    children: BTreeMap<String, PreviewNode>,
}

impl PreviewNode {
    fn insert(&mut self, segments: &[String], is_dir: bool, size: u64) {
        let Some((head, tail)) = segments.split_first() else {
            return;
        };
        let child = self.children.entry(head.clone()).or_default();
        if tail.is_empty() {
            if is_dir || !child.children.is_empty() {
                child.is_dir = true;
            } else {
                child.is_dir = false;
                child.size = size;
            }
        } else {
            child.is_dir = true;
            child.insert(tail, is_dir, size);
        }
    }

    fn count_totals(&self, folders: &mut usize, files: &mut usize, total_size: &mut u64) {
        for child in self.children.values() {
            if child.is_dir || !child.children.is_empty() {
                *folders += 1;
                child.count_totals(folders, files, total_size);
            } else {
                *files += 1;
                *total_size = total_size.saturating_add(child.size);
            }
        }
    }

    fn sorted_children(&self) -> Vec<(&String, &PreviewNode)> {
        let mut list: Vec<_> = self.children.iter().collect();
        list.sort_by(|(name_a, node_a), (name_b, node_b)| {
            let dir_a = node_a.is_dir || !node_a.children.is_empty();
            let dir_b = node_b.is_dir || !node_b.children.is_empty();
            dir_b
                .cmp(&dir_a)
                .then_with(|| name_a.to_lowercase().cmp(&name_b.to_lowercase()))
                .then_with(|| name_a.cmp(name_b))
        });
        list
    }
}

/// Builds a breadth-balanced tree preview of `members` capped at `max_entries`.
/// Expanding level-by-level ensures top-level entries remain visible even when
/// an early subfolder contains thousands of files, while keeping tree order.
fn build_preview_tree(members: &[Member], max_entries: usize) -> (usize, usize, u64, Vec<ArchivePreviewEntry>, bool) {
    let mut root = PreviewNode::default();
    for member in members {
        root.insert(&member.segments, member.is_dir, member.size);
    }

    let mut folder_count = 0usize;
    let mut file_count = 0usize;
    let mut total_size = 0u64;
    root.count_totals(&mut folder_count, &mut file_count, &mut total_size);

    let total_items = folder_count + file_count;
    if max_entries == 0 || total_items == 0 {
        return (
            folder_count,
            file_count,
            total_size,
            Vec::new(),
            total_items > 0 && max_entries == 0,
        );
    }

    // Select which nodes to show via BFS so shallow levels are prioritized.
    let mut included: std::collections::HashSet<Vec<String>> = std::collections::HashSet::new();
    let mut queue: VecDeque<(&PreviewNode, Vec<String>)> = VecDeque::new();
    queue.push_back((&root, Vec::new()));

    while let Some((node, prefix)) = queue.pop_front() {
        for (name, child) in node.sorted_children() {
            if included.len() >= max_entries {
                break;
            }
            let mut path = prefix.clone();
            path.push(name.clone());
            included.insert(path.clone());
            if (child.is_dir || !child.children.is_empty()) && !child.children.is_empty() {
                queue.push_back((child, path));
            }
        }
        if included.len() >= max_entries {
            break;
        }
    }

    let mut entries = Vec::with_capacity(included.len());
    fn emit(
        node: &PreviewNode,
        prefix: &mut Vec<String>,
        depth: usize,
        included: &std::collections::HashSet<Vec<String>>,
        entries: &mut Vec<ArchivePreviewEntry>,
    ) {
        for (name, child) in node.sorted_children() {
            prefix.push(name.clone());
            if included.contains(prefix.as_slice()) {
                let is_dir = child.is_dir || !child.children.is_empty();
                entries.push(ArchivePreviewEntry {
                    name: name.clone(),
                    inner_path: prefix.join("/"),
                    depth,
                    is_dir,
                    size: if is_dir { 0 } else { child.size },
                });
                if is_dir && !child.children.is_empty() {
                    emit(child, prefix, depth + 1, included, entries);
                }
            }
            prefix.pop();
        }
    }

    let mut prefix = Vec::new();
    emit(&root, &mut prefix, 0, &included, &mut entries);

    let truncated = total_items > entries.len();
    (folder_count, file_count, total_size, entries, truncated)
}

/// Reads an archive's index (reusing [`cached_members`]) for the preview pane.
pub fn inspect_archive(target: &Path, max_entries: usize) -> Option<ArchivePreview> {
    let detected = BrowsedFormat::detect(target)?;
    let format_label = detected.label();

    let format = match BrowsedFormat::of_path(target) {
        Ok(format) => format,
        Err(_) => {
            return Some(ArchivePreview {
                format_label,
                folder_count: 0,
                file_count: 0,
                total_uncompressed_size: 0,
                encrypted: false,
                browsable: false,
                error: Some(format!("fs.archive_missing_tool:{}", detected.label())),
                entries: Vec::new(),
                truncated: false,
            });
        }
    };

    match cached_members(target, format) {
        Ok(members) => {
            let (folder_count, file_count, total_uncompressed_size, entries, truncated) =
                build_preview_tree(&members, max_entries);
            Some(ArchivePreview {
                format_label,
                folder_count,
                file_count,
                total_uncompressed_size,
                encrypted: false,
                browsable: true,
                error: None,
                entries,
                truncated,
            })
        }
        Err(error) => {
            let text = error.to_string();
            let encrypted = text.contains("fs.archive_encrypted");
            Some(ArchivePreview {
                format_label,
                folder_count: 0,
                file_count: 0,
                total_uncompressed_size: 0,
                encrypted,
                browsable: false,
                error: if encrypted { None } else { Some(text) },
                entries: Vec::new(),
                truncated: false,
            })
        }
    }
}

fn read_only(path: &str) -> FileSystemError {
    FileSystemError::Unsupported(format!("fs.archive_read_only: {path}"))
}

impl FileSystemBackend for ArchiveBackend {
    fn read_dir(&self, path: &str) -> Result<DirectoryView, FileSystemError> {
        let url = EntryUrl::parse(path)?;
        let inner = self.split(path)?;
        let members = self.members()?;

        // `read_dir` on a member file is the same mistake it is on the local
        // disk; say so rather than handing back a one-row view.
        if !inner.is_empty()
            && let Some(member) = members.iter().find(|member| member.segments == inner)
            && !member.is_dir
            && !members.iter().any(|candidate| {
                candidate.segments.len() > inner.len() && candidate.segments.starts_with(&inner)
            })
        {
            return Err(FileSystemError::NotDirectory(path.to_owned()));
        }

        let children = children_of(&members, &inner);
        if !inner.is_empty()
            && children.is_empty()
            && !members
                .iter()
                .any(|member| member.segments == inner && member.is_dir)
        {
            return Err(FileSystemError::NotFound(path.to_owned()));
        }
        let entries = children
            .iter()
            .map(|child| directory_entry(&url, &child.name, child))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(DirectoryView {
            path: url.to_string(),
            breadcrumbs: self.breadcrumbs(&inner),
            entries,
            stream_id: None,
        })
    }

    fn create_entry(
        &self,
        _directory: &str,
        _name: &str,
        _kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        Err(read_only(_directory))
    }

    fn rename_entry(&self, path: &str, _new_name: &str) -> Result<(), FileSystemError> {
        Err(read_only(path))
    }

    fn stat(&self, path: &str) -> Result<EntryStat, FileSystemError> {
        let inner = self.split(path)?;
        let members = self.members()?;
        if inner.is_empty() {
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        if let Some(member) = members.iter().find(|member| member.segments == inner) {
            return Ok(EntryStat {
                kind: if member.is_dir {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                },
                size: member.size,
                modified_at: member.modified_ms,
            });
        }
        // No member owns the path, but members live under it: the index
        // implies the directory the archive never wrote down.
        if members.iter().any(|member| {
            member.segments.len() > inner.len() && member.segments.starts_with(&inner)
        }) {
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        Err(FileSystemError::NotFound(path.to_owned()))
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        Err(read_only(path))
    }

    fn open_read(&self, path: &str) -> Result<Box<dyn Read + Send>, FileSystemError> {
        let inner = self.split(path)?;
        let members = self.members()?;
        let member = members
            .iter()
            .find(|member| member.segments == inner && !member.is_dir)
            .or_else(|| members.iter().find(|member| member.segments == inner))
            .ok_or_else(|| FileSystemError::NotFound(path.to_owned()))?;
        if member.is_dir {
            return Err(FileSystemError::NotDirectory(path.to_owned()));
        }
        match &member.data {
            MemberData::Zip {
                start,
                compressed,
                method,
            } => {
                let mut file = std::fs::File::open(&self.target)?;
                file.seek(SeekFrom::Start(*start))?;
                let range = file.take(*compressed);
                match method {
                    zip::CompressionMethod::Stored => Ok(Box::new(range)),
                    zip::CompressionMethod::Deflated => {
                        Ok(Box::new(flate2::read::DeflateDecoder::new(range)))
                    }
                    other => Err(FileSystemError::Unsupported(format!(
                        "fs.archive_method_unsupported: {other:?}"
                    ))),
                }
            }
            // `data_start` was recorded at scan time; the iterator had
            // already consumed the header and any long-name extension.
            MemberData::Tar { data_start } => {
                let mut file = std::fs::File::open(&self.target)?;
                file.seek(SeekFrom::Start(*data_start))?;
                Ok(Box::new(file.take(member.size)))
            }
            MemberData::TarGz { data_start } => {
                let file = BufReader::new(std::fs::File::open(&self.target)?);
                let mut decoder = GzDecoder::new(file);
                if *data_start > 0 {
                    let skipped = std::io::copy(
                        &mut decoder.by_ref().take(*data_start),
                        &mut std::io::sink(),
                    )?;
                    if skipped < *data_start {
                        return Err(FileSystemError::Io(
                            "Unexpected end of compressed archive stream".into(),
                        ));
                    }
                }
                Ok(Box::new(decoder.take(member.size)))
            }
            MemberData::SevenZip {
                file_index,
                entry_name,
            } => {
                if member.size == 0 {
                    return Ok(Box::new(std::io::empty()));
                }
                let archive =
                    SevenZipArchive::open_with_password(&self.target, &Password::empty())
                        .map_err(sevenz_browse_error)?;
                let Some(block_index) = archive
                    .stream_map
                    .file_block_index
                    .get(*file_index)
                    .copied()
                    .flatten()
                else {
                    return Ok(Box::new(std::io::empty()));
                };
                let mut file = std::fs::File::open(&self.target)?;
                let target_name = entry_name.clone();
                let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(4);
                std::thread::spawn(move || {
                    let empty_password = Password::empty();
                    let decoder = BlockDecoder::new(
                        1,
                        block_index,
                        &archive,
                        &empty_password,
                        &mut file,
                    );
                    let mut found = false;
                    let res = decoder.for_each_entries(&mut |entry, data| {
                        if entry.name == target_name {
                            found = true;
                            let mut buf = vec![0u8; 64 * 1024];
                            loop {
                                let read = data.read(&mut buf)?;
                                if read == 0 {
                                    break;
                                }
                                if tx.send(Ok(buf[..read].to_vec())).is_err() {
                                    return Ok(false);
                                }
                            }
                            Ok(false)
                        } else {
                            std::io::copy(data, &mut std::io::sink())?;
                            Ok(true)
                        }
                    });
                    if let Err(err) = res {
                        let _ = tx.send(Err(std::io::Error::other(err.to_string())));
                    } else if !found {
                        let _ = tx.send(Err(std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            target_name,
                        )));
                    }
                });
                Ok(Box::new(ChannelReader {
                    rx,
                    current: Vec::new(),
                    pos: 0,
                }))
            }
            MemberData::External { raw_name } => {
                open_external_entry(&self.target, self.format, raw_name)
            }
        }
    }

    fn open_write(&self, path: &str) -> Result<Box<dyn std::io::Write + Send>, FileSystemError> {
        Err(read_only(path))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        Err(read_only(path))
    }

    fn rename_to(&self, source: &str, _destination: &str) -> Result<(), FileSystemError> {
        Err(read_only(source))
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        // Read-only is the default's answer for edits; this override exists
        // only so the properties dialog keeps its basic page.
        let stat = self.stat(path)?;
        Ok(FileProperties::basic(path, stat))
    }

    fn search(
        &self,
        _root: &str,
        _query: &str,
        _filters: &SearchFilters,
        _is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        Err(FileSystemError::InvalidInput("fs.search_local_only".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dae-archive-view-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn build_zip(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.add_directory("docs", options).unwrap();
        zip.start_file("docs/readme.txt", options).unwrap();
        zip.write_all(b"the quick brown fox").unwrap();
        zip.start_file("docs/data.bin", options).unwrap();
        zip.write_all(&vec![7u8; 100_000]).unwrap();
        zip.start_file("docs/nested/deep.txt", options).unwrap();
        zip.write_all(b"deep").unwrap();
        zip.start_file("top.txt", options).unwrap();
        zip.write_all(b"top level").unwrap();
        zip.finish().unwrap();
    }

    fn build_tar(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut tar = tar::Builder::new(file);
        let mut header = tar::Header::new_gnu();
        for (name, body) in [
            ("docs/readme.txt", b"tar member" as &[u8]),
            ("top.bin", b"\x00\x01"),
        ] {
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, std::io::Cursor::new(body))
                .unwrap();
        }
        tar.finish().unwrap();
    }

    fn resolve(path: &str) -> SharedBackend {
        super::super::vfs::resolve(path).unwrap()
    }

    fn names(view: &DirectoryView) -> Vec<String> {
        view.entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    #[test]
    fn browses_a_zip_tree_from_the_central_directory() {
        let dir = scratch("zip");
        let zip_path = dir.join("notes.zip");
        build_zip(&zip_path);
        let root = format!("archive:{}!", zip_path.to_string_lossy());

        let backend = resolve(&root);
        let view = backend.read_dir(&root).unwrap();
        assert_eq!(names(&view), ["docs", "top.txt"]);
        assert_eq!(view.entries[0].kind, EntryKind::Directory);
        assert_eq!(view.entries[1].size, Some(9));
        assert_eq!(view.stream_id, None);
        // Breadcrumbs: local ancestors, then the archive root by name.
        let last = view.breadcrumbs.last().unwrap();
        assert_eq!(last.name, "notes.zip");
        assert_eq!(last.path, root);

        let docs = format!("{root}/docs");
        let view = backend.read_dir(&docs).unwrap();
        assert_eq!(names(&view), ["data.bin", "nested", "readme.txt"]);

        let nested = format!("{docs}/nested");
        let view = backend.read_dir(&nested).unwrap();
        assert_eq!(names(&view), ["deep.txt"]);

        let deep = format!("{nested}/deep.txt");
        let stat = backend.stat(&deep).unwrap();
        assert_eq!(stat.kind, EntryKind::File);
        let mut text = String::new();
        backend
            .open_read(&deep)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "deep");

        // A zip without explicit directory entries still implies them.
        let readme = format!("{docs}/readme.txt");
        let mut text = String::new();
        backend
            .open_read(&readme)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "the quick brown fox");
    }

    #[test]
    fn open_read_serves_stored_and_deflated_members() {
        let dir = scratch("zip-range");
        let zip_path = dir.join("mixed.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("stored.bin", stored).unwrap();
        zip.write_all(&vec![9u8; 50_000]).unwrap();
        zip.start_file("deflated.bin", deflated).unwrap();
        zip.write_all(&vec![3u8; 50_000]).unwrap();
        zip.finish().unwrap();

        let backend = resolve(&format!("archive:{}!", zip_path.to_string_lossy()));
        for name in ["stored.bin", "deflated.bin"] {
            let path = format!("archive:{}!/{name}", zip_path.to_string_lossy());
            let mut bytes = Vec::new();
            backend
                .open_read(&path)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            let expected = match name {
                "stored.bin" => vec![9u8; 50_000],
                _ => vec![3u8; 50_000],
            };
            assert_eq!(bytes, expected, "{name} round-trips byte for byte");
        }
    }

    #[test]
    fn browses_a_tar_with_a_cached_index() {
        let dir = scratch("tar");
        let tar_path = dir.join("notes.tar");
        build_tar(&tar_path);
        let root = format!("archive:{}!", tar_path.to_string_lossy());

        let backend = resolve(&root);
        let view = backend.read_dir(&root).unwrap();
        assert_eq!(names(&view), ["docs", "top.bin"]);

        let member = format!("{root}/docs/readme.txt");
        let mut text = String::new();
        backend
            .open_read(&member)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "tar member");

        // The second read goes through the cache; a rewrite that changes the
        // file's millisecond timestamp drops it. The sleep is what makes the
        // mtime move: both writes happen inside this one test.
        let before = tar_index(&tar_path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&tar_path, std::fs::read(&tar_path).unwrap()).unwrap();
        let after = tar_index(&tar_path).unwrap();
        assert!(!Arc::ptr_eq(&before, &after), "mtime change re-scans");
    }

    #[test]
    fn rejects_encrypted_zips_unsupported_formats_and_writes() {
        let dir = scratch("guards");
        // Any non-zip extension is rejected at resolve, before any read.
        let junk = dir.join("plain.txt");
        std::fs::write(&junk, b"not an archive").unwrap();
        let error = super::super::vfs::resolve(&format!("archive:{}!", junk.to_string_lossy()))
            .err()
            .expect("a plain text file is not browsable");
        assert!(error.to_string().contains("fs.archive_format_unsupported"));

        // Unsupported container extension is rejected at resolve.
        let cab = dir.join("bundle.cab");
        std::fs::write(&cab, b"pretend").unwrap();
        let error = super::super::vfs::resolve(&format!("archive:{}!", cab.to_string_lossy()))
            .err()
            .expect("cab is not browsable in-process");
        assert!(error.to_string().contains("fs.archive_format_unsupported"));

        let zip_path = dir.join("open.zip");
        build_zip(&zip_path);
        let backend = resolve(&format!("archive:{}!", zip_path.to_string_lossy()));
        let root = format!("archive:{}!", zip_path.to_string_lossy());
        assert!(matches!(
            backend.create_entry(&root, "x", NewEntryKind::File),
            Err(FileSystemError::Unsupported(_))
        ));
        assert!(matches!(
            backend.remove(&format!("{root}/top.txt")),
            Err(FileSystemError::Unsupported(_))
        ));

        // An encrypted member refuses the whole tree.
        let secret = dir.join("secret.zip");
        let file = std::fs::File::create(&secret).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .with_aes_encryption(zip::AesMode::Aes256, "swordfish");
        zip.start_file("hidden.txt", options).unwrap();
        zip.write_all(b"classified").unwrap();
        zip.finish().unwrap();
        let error = resolve(&format!("archive:{}!", secret.to_string_lossy()))
            .read_dir(&format!("archive:{}!", secret.to_string_lossy()))
            .unwrap_err();
        assert!(error.to_string().contains("fs.archive_encrypted"));
    }

    #[test]
    fn archive_paths_parse_join_and_clamp() {
        let url = EntryUrl::parse("archive:/K:/code/notes.zip!/docs").unwrap();
        assert_eq!(url.scheme(), crate::fs::url::Scheme::Archive);
        assert_eq!(url.segments(), ["docs"]);
        assert_eq!(url.file_name().unwrap(), "docs");
        let joined = url.join("2026");
        assert_eq!(joined.to_string(), "archive:/K:/code/notes.zip!/docs/2026");
        let (parent, name) = joined.pop().unwrap();
        assert_eq!(name, "2026");
        assert_eq!(parent.to_string(), "archive:/K:/code/notes.zip!/docs");

        // A remote target parses; the backend rejects it, not the parser.
        let remote = EntryUrl::parse("archive:smb://nas/share/x.zip!/a").unwrap();
        assert_eq!(remote.to_string(), "archive:smb://nas/share/x.zip!/a");
        let error = super::super::vfs::resolve(&remote.to_string())
            .err()
            .expect("a remote archive target cannot be browsed");
        assert!(error.to_string().contains("fs.archive_local_only"));

        // `..` clamps at the archive root; nested archives and the `://`
        // spelling are refused.
        assert_eq!(
            EntryUrl::parse("archive:/K:/x.zip!/../../escape")
                .unwrap()
                .to_string(),
            "archive:/K:/x.zip!/escape"
        );
        assert!(EntryUrl::parse("archive:archive:/K:/x.zip!/a").is_err());
        assert!(EntryUrl::parse("archive://K:/x.zip!/a").is_err());
        assert!(EntryUrl::parse("archive:/K:/x.zip").is_err());
    }

    #[test]
    fn zip_cache_and_missing_or_file_read_dir_behave_consistently() {
        let dir = scratch("zip-cache-errors");
        let zip_path = dir.join("tree.zip");
        build_zip(&zip_path);
        let root = format!("archive:{}!", zip_path.to_string_lossy());
        let backend = resolve(&root);

        let first = zip_index(&zip_path).unwrap();
        let second = zip_index(&zip_path).unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "second zip index read hits cache"
        );

        assert!(matches!(
            backend.read_dir(&format!("{root}/top.txt")),
            Err(FileSystemError::NotDirectory(_))
        ));
        assert!(matches!(
            backend.read_dir(&format!("{root}/does-not-exist")),
            Err(FileSystemError::NotFound(_))
        ));

        // Explicit empty directories remain browsable.
        let empty_zip = dir.join("empty-dir.zip");
        {
            let file = std::fs::File::create(&empty_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.add_directory("blank", options).unwrap();
            zip.finish().unwrap();
        }
        let empty_root = format!("archive:{}!", empty_zip.to_string_lossy());
        let empty_backend = resolve(&empty_root);
        let view = empty_backend
            .read_dir(&format!("{empty_root}/blank"))
            .unwrap();
        assert!(view.entries.is_empty());
    }

    fn build_tar_gz(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        for (name, body) in [
            ("docs/readme.txt", b"tgz member" as &[u8]),
            ("src/main.rs", b"fn main() {}" as &[u8]),
        ] {
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, std::io::Cursor::new(body))
                .unwrap();
        }
        let encoder = tar.into_inner().unwrap();
        encoder.finish().unwrap();
    }

    fn build_7z(path: &Path, password: Option<&str>) {
        use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter};

        let mut writer = ArchiveWriter::create(path).unwrap();
        if let Some(password) = password {
            writer.set_content_methods(vec![
                AesEncoderOptions::new(Password::new(password)).into(),
                Lzma2Options::default().into(),
            ]);
        }
        writer
            .push_archive_entry(ArchiveEntry::new_directory("docs"), None::<std::io::Empty>)
            .unwrap();
        for (name, body) in [
            ("docs/readme.txt", b"7z readme" as &[u8]),
            ("top.txt", b"7z top" as &[u8]),
        ] {
            let mut entry = ArchiveEntry::new_file(name);
            entry.size = body.len() as u64;
            writer
                .push_archive_entry(entry, Some(std::io::Cursor::new(body)))
                .unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn browses_tar_gz_and_reads_members_without_extracting() {
        let dir = scratch("tgz");
        let tgz_path = dir.join("bundle.tar.gz");
        build_tar_gz(&tgz_path);
        let root = format!("archive:{}!", tgz_path.to_string_lossy());

        assert!(is_browsable_archive_path(&tgz_path.to_string_lossy()));
        let backend = resolve(&root);
        let view = backend.read_dir(&root).unwrap();
        assert_eq!(names(&view), ["docs", "src"]);

        let mut text = String::new();
        backend
            .open_read(&format!("{root}/src/main.rs"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "fn main() {}");
    }

    #[test]
    fn browses_7z_and_rejects_encrypted_7z() {
        let dir = scratch("7z");
        let sz_path = dir.join("bundle.7z");
        build_7z(&sz_path, None);
        let root = format!("archive:{}!", sz_path.to_string_lossy());

        assert!(is_browsable_archive_path(&sz_path.to_string_lossy()));
        let backend = resolve(&root);
        let view = backend.read_dir(&root).unwrap();
        assert_eq!(names(&view), ["docs", "top.txt"]);

        let mut text = String::new();
        backend
            .open_read(&format!("{root}/docs/readme.txt"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "7z readme");

        // Partial read (like preview's 64 KB cap) stops cleanly without error.
        let mut head = [0u8; 2];
        backend
            .open_read(&format!("{root}/top.txt"))
            .unwrap()
            .read_exact(&mut head)
            .unwrap();
        assert_eq!(&head, b"7z");

        let secret = dir.join("secret.7z");
        build_7z(&secret, Some("hunter2"));
        let err = resolve(&format!("archive:{}!", secret.to_string_lossy()))
            .read_dir(&format!("archive:{}!", secret.to_string_lossy()))
            .unwrap_err();
        assert!(err.to_string().contains("fs.archive_encrypted"));

        let preview = inspect_archive(&secret, 50).unwrap();
        assert!(preview.encrypted);
        assert!(!preview.browsable);
    }

    #[test]
    fn inspects_archive_into_a_breadth_balanced_preview_tree() {
        let dir = scratch("preview");
        let zip_path = dir.join("project.zip");
        build_zip(&zip_path);

        let preview = inspect_archive(&zip_path, 200).unwrap();
        assert_eq!(preview.format_label, "ZIP");
        assert_eq!(preview.folder_count, 2); // docs, docs/nested
        assert_eq!(preview.file_count, 4);
        assert!(preview.browsable);
        assert!(!preview.encrypted);
        assert!(!preview.truncated);
        // Folders first, alphabetical, with depths.
        let summary: Vec<(&str, usize, bool)> = preview
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.depth, entry.is_dir))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("docs", 0, true),
                ("nested", 1, true),
                ("deep.txt", 2, false),
                ("data.bin", 1, false),
                ("readme.txt", 1, false),
                ("top.txt", 0, false),
            ]
        );

        // Truncated preview keeps top-level siblings visible.
        let capped = inspect_archive(&zip_path, 3).unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.entries.len(), 3);
    }
}
