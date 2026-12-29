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
use super::local::{build_breadcrumbs, validate_entry_name};
use super::search::SearchFilters;
use super::types::{
    Breadcrumb, DirectoryEntry, DirectoryView, EntryKind, EntryStat, FileProperties, NewEntryKind,
    SearchResponse,
};
use super::url::{EntryUrl, Location};
use super::vfs::{CancellationToken, Capabilities, FileSystemBackend, ListStreamHeader, ListStreamSink, SharedBackend};
use flate2::read::GzDecoder;
use sevenz_rust2::{Archive as SevenZipArchive, BlockDecoder, EncoderMethod, Password};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child as ProcessChild, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::SystemTime;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

/// The archive formats this backend can browse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrowsedFormat {
    Zip,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    TarBz2,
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
            Self::TarZst => "TAR.ZST",
            Self::TarXz => "TAR.XZ",
            Self::TarBz2 => "TAR.BZ2",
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
        } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
            Some(Self::TarZst)
        } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
            Some(Self::TarXz)
        } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
            Some(Self::TarBz2)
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

/// Returns the local archive file path when `path` is an `archive:` URL.
pub fn archive_target_from_url(path: &str) -> Option<String> {
    let url = EntryUrl::parse(path).ok()?;
    let Location::Archive { target, .. } = url.location() else {
        return None;
    };
    target.local_path().map(str::to_owned)
}

/// True when `path` points inside a local `.zip` archive supporting incremental write-back.
pub fn is_writable_archive_path(path: &str) -> bool {
    let Some(target) = archive_target_from_url(path) else {
        return false;
    };
    BrowsedFormat::detect(Path::new(&target)) == Some(BrowsedFormat::Zip)
}

fn password_key(target: &Path) -> PathBuf {
    let canon = super::types::canonical_path(target).unwrap_or_else(|_| target.to_path_buf());
    #[cfg(windows)]
    {
        PathBuf::from(canon.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        canon
    }
}

fn archive_passwords() -> &'static Mutex<HashMap<PathBuf, String>> {
    static PASSWORDS: LazyLock<Mutex<HashMap<PathBuf, String>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    &PASSWORDS
}

fn cached_password(target: &Path) -> Option<String> {
    archive_passwords()
        .lock()
        .ok()
        .and_then(|map| map.get(&password_key(target)).cloned())
}

/// Stores an in-memory password for browsing/opening encrypted entries of `target`
/// and invalidates any cached member index for `target`.
pub fn set_archive_password(target: &Path, password: &str) {
    if let Ok(mut map) = archive_passwords().lock() {
        map.insert(password_key(target), password.to_owned());
    }
    invalidate_cache(target);
}

/// Clears any cached browse password for `target` and drops its cached index.
pub fn clear_archive_password(target: &Path) {
    if let Ok(mut map) = archive_passwords().lock() {
        map.remove(&password_key(target));
    }
    invalidate_cache(target);
}

/// True when a browse password has been supplied for `target` in this session.
pub fn has_archive_password(target: &Path) -> bool {
    cached_password(target).is_some()
}

/// Returns `(archive_target_path, current_password)` when `path` is an `archive:` URL.
pub(crate) fn password_state_for_url(path: &str) -> Option<(String, Option<String>)> {
    let target = archive_target_from_url(path)?;
    let password = cached_password(Path::new(&target));
    Some((target, password))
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
    /// The byte range after the local header, index, encryption state, plus compression method.
    Zip {
        index: usize,
        start: u64,
        compressed: u64,
        method: zip::CompressionMethod,
        encrypted: bool,
    },
    /// The byte offset of the member's data inside the uncompressed TAR file.
    Tar { data_start: u64 },
    /// The uncompressed byte offset of the member's data inside a compressed TAR stream.
    TarStream { data_start: u64 },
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
    /// Tracks implied parent directories seen during listing/stat so a recursive
    /// directory delete inside a ZIP does not fail on the parent after its last child vanishes.
    implied_dirs: Mutex<HashSet<Vec<String>>>,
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
        implied_dirs: Mutex::new(HashSet::new()),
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
        attributes: 0,
    })
}

fn map_zip_password_error(error: zip::result::ZipError, had_password: bool) -> FileSystemError {
    let msg = error.to_string().to_ascii_lowercase();
    if matches!(error, zip::result::ZipError::InvalidPassword)
        || msg.contains("password")
        || msg.contains("encrypted")
    {
        if had_password {
            FileSystemError::WrongPassword("fs.archive_encrypted fs.archive_wrong_password".into())
        } else {
            FileSystemError::WrongPassword("fs.archive_encrypted".into())
        }
    } else {
        zip_error(error)
    }
}

fn zip_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let file = std::fs::File::open(target)?;
    let mut archive = ZipArchive::new(file).map_err(zip_error)?;
    let password = cached_password(target);
    let mut members = Vec::with_capacity(archive.len());
    let mut verify_index: Option<usize> = None;

    for index in 0..archive.len() {
        // Raw reads metadata without decrypting every file upfront.
        let entry = archive.by_index_raw(index).map_err(zip_error)?;
        let encrypted = entry.encrypted();
        if encrypted && password.is_none() {
            return Err(FileSystemError::WrongPassword("fs.archive_encrypted".into()));
        }
        if encrypted && !entry.is_dir() && verify_index.is_none() {
            verify_index = Some(index);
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
                index,
                start: entry.data_start().ok_or_else(|| {
                    FileSystemError::Io(format!("zip data start unavailable: {raw_name}"))
                })?,
                compressed: entry.compressed_size(),
                method: entry.compression(),
                encrypted,
            },
            segments,
        });
    }

    if let (Some(pw), Some(idx)) = (password.as_deref(), verify_index) {
        let mut decrypted = archive
            .by_index_decrypt(idx, pw.as_bytes())
            .map_err(|err| map_zip_password_error(err, true))?;
        let mut sink = std::io::sink();
        if let Err(err) = std::io::copy(&mut decrypted.by_ref().take(128 * 1024), &mut sink) {
            let lower = err.to_string().to_ascii_lowercase();
            if err.kind() == std::io::ErrorKind::InvalidData
                || lower.contains("password")
                || lower.contains("decrypt")
                || lower.contains("hmac")
                || lower.contains("crc")
            {
                return Err(FileSystemError::WrongPassword(
                    "fs.archive_encrypted fs.archive_wrong_password".into(),
                ));
            }
            return Err(FileSystemError::from(err));
        }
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

fn open_compressed_tar_reader(
    target: &Path,
    format: BrowsedFormat,
) -> Result<Box<dyn Read + Send>, FileSystemError> {
    let file = BufReader::new(std::fs::File::open(target)?);
    match format {
        BrowsedFormat::TarGz => Ok(Box::new(GzDecoder::new(file))),
        BrowsedFormat::TarZst => {
            let decoder = zstd::stream::read::Decoder::new(file)?;
            Ok(Box::new(decoder))
        }
        BrowsedFormat::TarXz => Ok(Box::new(lzma_rust2::XzReader::new(file, true))),
        BrowsedFormat::TarBz2 => Ok(Box::new(bzip2::read::BzDecoder::new(file))),
        _ => Err(FileSystemError::InvalidInput(
            "Not a compressed tar archive".into(),
        )),
    }
}

fn tar_stream_members(target: &Path, format: BrowsedFormat) -> Result<Vec<Member>, FileSystemError> {
    let decoder = open_compressed_tar_reader(target, format)?;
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
        if let Some(member) = tar_member_from(&entry, MemberData::TarStream { data_start })? {
            members.push(member);
        }
    }
    Ok(members)
}

fn sevenz_browse_error(error: sevenz_rust2::Error, had_password: bool) -> FileSystemError {
    match error {
        sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_) => {
            if had_password {
                FileSystemError::WrongPassword(
                    "fs.archive_encrypted fs.archive_wrong_password".into(),
                )
            } else {
                FileSystemError::WrongPassword("fs.archive_encrypted".into())
            }
        }
        other => FileSystemError::Io(other.to_string()),
    }
}

fn sevenzip_members(target: &Path) -> Result<Vec<Member>, FileSystemError> {
    let password = cached_password(target);
    let had_password = password.is_some();
    let sevenz_pw = password
        .as_deref()
        .map(Password::new)
        .unwrap_or_else(Password::empty);
    let archive = SevenZipArchive::open_with_password(target, &sevenz_pw)
        .map_err(|e| sevenz_browse_error(e, had_password))?;
    let has_aes = archive.blocks.iter().any(|block| {
        block
            .coders
            .iter()
            .any(|coder| coder.encoder_method_id() == EncoderMethod::ID_AES256_SHA256)
    });
    if has_aes && !had_password {
        return Err(FileSystemError::WrongPassword("fs.archive_encrypted".into()));
    }
    if has_aes {
        // Verify password against the first non-empty file block so a bad password is caught immediately.
        if let Some((idx, entry)) = archive
            .files
            .iter()
            .enumerate()
            .find(|(_, f)| !f.is_directory && f.size > 0 && !f.is_anti_item)
        {
            if let Some(Some(block_idx)) = archive.stream_map.file_block_index.get(idx).copied() {
                let mut file = std::fs::File::open(target)?;
                let decoder = BlockDecoder::new(1, block_idx, &archive, &sevenz_pw, &mut file);
                let target_name = entry.name.clone();
                if let Err(err) = decoder.for_each_entries(&mut |e, data| {
                    if e.name == target_name {
                        let mut buf = [0u8; 4096];
                        let _ = data.read(&mut buf)?;
                        Ok(false)
                    } else {
                        std::io::copy(data, &mut std::io::sink())?;
                        Ok(true)
                    }
                }) {
                    return Err(sevenz_browse_error(err, true));
                }
            }
        }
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
    let password = cached_password(target);
    let had_password = password.is_some();
    match tool {
        ExternalTool::SevenZip(program) => {
            let mut command = Command::new(program);
            let pw_arg = match password.as_deref() {
                Some(pw) => format!("-p{pw}"),
                None => "-p".to_owned(),
            };
            command
                .arg("l")
                .arg("-slt")
                .arg("-ba")
                .arg("-sccUTF-8")
                .arg(pw_arg)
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
                    return Err(FileSystemError::WrongPassword(if had_password {
                        "fs.archive_encrypted fs.archive_wrong_password".into()
                    } else {
                        "fs.archive_encrypted".into()
                    }));
                }
                return Err(FileSystemError::Io(if stderr.trim().is_empty() {
                    format!("{program} exited with {}", output.status)
                } else {
                    stderr.trim().to_owned()
                }));
            }
            parse_7z_slt(&String::from_utf8_lossy(&output.stdout), had_password)
        }
        ExternalTool::Unrar => {
            let mut command = Command::new("unrar");
            let pw_arg = match password.as_deref() {
                Some(pw) => format!("-p{pw}"),
                None => "-p-".to_owned(),
            };
            command.arg("lt").arg(pw_arg).arg(target);
            configure_background_command(&mut command);
            let output = command
                .output()
                .map_err(|error| FileSystemError::Io(format!("unrar: {error}")))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                if stderr.to_ascii_lowercase().contains("password")
                    || stderr.to_ascii_lowercase().contains("encrypted")
                {
                    return Err(FileSystemError::WrongPassword(if had_password {
                        "fs.archive_encrypted fs.archive_wrong_password".into()
                    } else {
                        "fs.archive_encrypted".into()
                    }));
                }
                return Err(FileSystemError::Io(if stderr.trim().is_empty() {
                    format!("unrar exited with {}", output.status)
                } else {
                    stderr.trim().to_owned()
                }));
            }
            parse_unrar_lt(&String::from_utf8_lossy(&output.stdout), had_password)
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

fn parse_7z_slt(stdout: &str, allow_encrypted: bool) -> Result<Vec<Member>, FileSystemError> {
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
        if *encrypted && !allow_encrypted {
            return Err(FileSystemError::WrongPassword("fs.archive_encrypted".into()));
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

fn parse_unrar_lt(stdout: &str, allow_encrypted: bool) -> Result<Vec<Member>, FileSystemError> {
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
        if *encrypted && !allow_encrypted {
            return Err(FileSystemError::WrongPassword("fs.archive_encrypted".into()));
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
    let password = cached_password(target);
    let mut command = match tool {
        ExternalTool::SevenZip(program) => {
            let mut command = Command::new(program);
            let pw_arg = match password.as_deref() {
                Some(pw) => format!("-p{pw}"),
                None => "-p".to_owned(),
            };
            command
                .arg("x")
                .arg("-so")
                .arg("-y")
                .arg("-bd")
                .arg(pw_arg)
                .arg(target)
                .arg(raw_name);
            command
        }
        ExternalTool::Unrar => {
            let mut command = Command::new("unrar");
            let pw_arg = match password.as_deref() {
                Some(pw) => format!("-p{pw}"),
                None => "-p-".to_owned(),
            };
            command
                .arg("p")
                .arg("-inul")
                .arg(pw_arg)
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

fn index_cache() -> &'static Mutex<IndexCache> {
    static CACHE: LazyLock<Mutex<IndexCache>> = LazyLock::new(|| Mutex::new(IndexCache::default()));
    &CACHE
}

/// Drops any cached archive index entry matching `target` (called after password change or ZIP mutation).
pub fn invalidate_cache(target: &Path) {
    let target_key = password_key(target);
    if let Ok(mut guard) = index_cache().lock() {
        guard
            .entries
            .retain(|k, _| k != target && password_key(k) != target_key);
    }
    super::directory_cache::global().invalidate_prefix(&format!(
        "archive:{}!",
        crate::types::path_to_string(target)
    ));
    super::vfs::worker::notify_archive_mutated(target);
}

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

    let mut guard = index_cache().lock().expect("archive index cache poisoned");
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
        BrowsedFormat::TarGz
        | BrowsedFormat::TarZst
        | BrowsedFormat::TarXz
        | BrowsedFormat::TarBz2 => tar_stream_members(target, format)?,
        BrowsedFormat::SevenZip => sevenzip_members(target)?,
        BrowsedFormat::Rar | BrowsedFormat::Iso => external_members(target, format)?,
    });

    let mut guard = index_cache().lock().expect("archive index cache poisoned");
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

fn zip_write_lock(target: &Path) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = password_key(target);
    let mut guard = LOCKS.lock().expect("zip write lock table poisoned");
    Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

struct TempFileGuard(Option<PathBuf>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn next_temp_path(target: &Path, tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let base = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive.zip");
    let pid = std::process::id();
    target.with_file_name(format!(".{base}.dae-{tag}-{pid}-{id}.tmp"))
}

fn start_zip_file(
    writer: &mut ZipWriter<std::fs::File>,
    name: &str,
    password: Option<&str>,
) -> Result<(), FileSystemError> {
    let base = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    match password {
        Some(pw) if !pw.is_empty() => writer
            .start_file(name, base.with_aes_encryption(AesMode::Aes256, pw))
            .map_err(zip_error),
        _ => writer.start_file(name, base).map_err(zip_error),
    }
}

fn add_zip_dir(
    writer: &mut ZipWriter<std::fs::File>,
    name: &str,
    password: Option<&str>,
) -> Result<(), FileSystemError> {
    let base = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    match password {
        Some(pw) if !pw.is_empty() => writer
            .add_directory(name, base.with_aes_encryption(AesMode::Aes256, pw))
            .map_err(zip_error),
        _ => writer.add_directory(name, base).map_err(zip_error),
    }
}

fn rewrite_zip_atomic<F>(target: &Path, mut mutate: F) -> Result<(), FileSystemError>
where
    F: FnMut(
        &mut ZipArchive<std::fs::File>,
        &mut ZipWriter<std::fs::File>,
    ) -> Result<(), FileSystemError>,
{
    let lock = zip_write_lock(target);
    let _write_guard = lock
        .lock()
        .map_err(|_| FileSystemError::Internal("fs.zip_write_lock_poisoned".into()))?;

    let tmp_path = next_temp_path(target, "rw");
    let mut cleanup = TempFileGuard(Some(tmp_path.clone()));

    {
        let src_file = std::fs::File::open(target)?;
        let mut archive = ZipArchive::new(src_file).map_err(zip_error)?;
        let dst_file = std::fs::File::create(&tmp_path)?;
        let mut writer = ZipWriter::new(dst_file);

        mutate(&mut archive, &mut writer)?;
        let out_file = writer.finish().map_err(zip_error)?;
        drop(out_file);
        drop(archive);
    }

    std::fs::rename(&tmp_path, target)?;
    cleanup.0 = None;
    invalidate_cache(target);
    Ok(())
}

fn copy_existing_zip_filtering<P>(
    archive: &mut ZipArchive<std::fs::File>,
    writer: &mut ZipWriter<std::fs::File>,
    mut keep: P,
) -> Result<(), FileSystemError>
where
    P: FnMut(&[String]) -> bool,
{
    for index in 0..archive.len() {
        let raw_entry = archive.by_index_raw(index).map_err(zip_error)?;
        let raw_name = raw_entry.name().map_err(zip_error)?;
        let segments = super::url::normalize_segments(&raw_name);
        if segments.is_empty() || !keep(&segments) {
            continue;
        }
        writer.raw_copy_file(raw_entry).map_err(zip_error)?;
    }
    Ok(())
}

fn has_exact_or_implied_entry(members: &[Member], target_segments: &[String]) -> bool {
    members.iter().any(|m| {
        m.segments == target_segments
            || (m.segments.len() > target_segments.len()
                && m.segments.starts_with(target_segments))
    })
}

/// Removes multiple `archive:` URL entries pointing into `target` in one atomic ZIP rewrite.
pub fn zip_remove_entries(target: &Path, paths: &[String]) -> Result<(), FileSystemError> {
    if BrowsedFormat::detect(target) != Some(BrowsedFormat::Zip) {
        return Err(read_only(&target.to_string_lossy()));
    }
    let mut prefixes: Vec<Vec<String>> = Vec::with_capacity(paths.len());
    for p in paths {
        let url = EntryUrl::parse(p)?;
        if let Location::Archive { segments, .. } = url.location() {
            if !segments.is_empty() {
                prefixes.push(segments.clone());
            }
        }
    }
    if prefixes.is_empty() {
        return Ok(());
    }
    rewrite_zip_atomic(target, |archive, writer| {
        copy_existing_zip_filtering(archive, writer, |segs| {
            !prefixes.iter().any(|pref| segs.starts_with(pref))
        })
    })
}

struct ZipSpoolWriter {
    target: PathBuf,
    inner_name: String,
    inner_segments: Vec<String>,
    spool_path: PathBuf,
    spool_file: Option<std::fs::File>,
    committed: bool,
}

impl Write for ZipSpoolWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Some(f) = self.spool_file.as_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "zip spool already closed",
            ));
        };
        f.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.committed {
            return Ok(());
        }
        let Some(mut f) = self.spool_file.take() else {
            return Ok(());
        };
        f.flush()?;
        f.seek(SeekFrom::Start(0))?;

        let cached_pw = cached_password(&self.target);
        let inner_name = self.inner_name.clone();
        let inner_segments = self.inner_segments.clone();
        let src = std::cell::RefCell::new(Some(f));

        let res = rewrite_zip_atomic(&self.target, |archive, writer| {
            copy_existing_zip_filtering(archive, writer, |segs| segs != inner_segments.as_slice())?;
            start_zip_file(writer, &inner_name, cached_pw.as_deref())?;
            let mut reader = src
                .borrow_mut()
                .take()
                .ok_or_else(|| FileSystemError::Internal("missing zip spool handle".into()))?;
            std::io::copy(&mut reader, writer)?;
            Ok(())
        });

        let _ = std::fs::remove_file(&self.spool_path);
        match res {
            Ok(()) => {
                self.committed = true;
                Ok(())
            }
            Err(err) => Err(std::io::Error::other(err.to_string())),
        }
    }
}

impl Drop for ZipSpoolWriter {
    fn drop(&mut self) {
        self.spool_file.take();
        let _ = std::fs::remove_file(&self.spool_path);
    }
}

impl FileSystemBackend for ArchiveBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities::archive(self.format == BrowsedFormat::Zip)
    }

    fn list_stream(
        &self,
        path: &str,
        cancel: &CancellationToken,
        sink: &mut dyn ListStreamSink,
    ) -> Result<(), FileSystemError> {
        cancel.check()?;
        let url = EntryUrl::parse(path)?;
        let inner = self.split(path)?;
        let members = self.members()?;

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
        if self.format == BrowsedFormat::Zip {
            if let Ok(mut implied) = self.implied_dirs.lock() {
                for child in &children {
                    if child.directory
                        && child.member.is_none_or(|m| {
                            m.segments != [inner.as_slice(), &[child.name.clone()]].concat()
                        })
                    {
                        let mut seg = inner.clone();
                        seg.push(child.name.clone());
                        implied.insert(seg);
                    }
                }
            }
        }
        if !sink.on_header(ListStreamHeader {
            path: url.to_string(),
            breadcrumbs: self.breadcrumbs(&inner),
        }) {
            return Ok(());
        }
        for chunk in children.chunks(super::listing::FIRST_BATCH_SIZE) {
            cancel.check()?;
            let entries = chunk
                .iter()
                .map(|child| directory_entry(&url, &child.name, child))
                .collect::<Result<Vec<_>, _>>()?;
            if !entries.is_empty() && !sink.on_batch(entries) {
                return Ok(());
            }
        }
        Ok(())
    }

    fn search(
        &self,
        root: &str,
        query: &str,
        filters: &SearchFilters,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<SearchResponse, FileSystemError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let parsed = super::search_query::SearchQuery::parse(query);
        if parsed.has_syntax && parsed.is_empty() {
            return Ok(SearchResponse {
                entries: Vec::new(),
                truncated: false,
            });
        }
        let folded_query = query.to_lowercase();
        let base_url = EntryUrl::parse(root)?;
        let base = self.split(root)?;
        let members = self.members()?;

        const MAX_ARCHIVE_RESULTS: usize = 200;
        let mut seen_dirs: HashSet<Vec<String>> = HashSet::new();
        let mut candidates = Vec::new();
        let mut truncated = false;

        let push_candidate = |candidates: &mut Vec<super::types::SearchEntry>,
                              rel_segs: &[String],
                              is_dir: bool,
                              size: u64,
                              modified_at: Option<u64>| {
            if let Some(max_depth) = filters.max_depth
                && rel_segs.len() > max_depth
            {
                return;
            }
            let Some(name) = rel_segs.last() else {
                return;
            };
            let rel_path = rel_segs.join("/");
            let mut full_segs = base.clone();
            full_segs.extend(rel_segs.iter().cloned());
            let full_path = base_url.with_segments(full_segs).to_string();
            let matched = if parsed.has_syntax {
                let cand = super::search_query::SearchCandidate {
                    name,
                    path: &full_path,
                    relative_path: &rel_path,
                    is_dir,
                    size: (!is_dir).then_some(size),
                    modified_at,
                };
                parsed.matches(&cand, None)
            } else {
                name.to_lowercase().contains(&folded_query)
            };
            if !matched {
                return;
            }
            let hit = super::types::SearchEntry {
                name: name.clone(),
                path: full_path,
                relative_path: rel_path,
                kind: if is_dir {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                },
                modified_at,
                size: (!is_dir).then_some(size),
                hidden: name.starts_with('.'),
                read_only: self.format != BrowsedFormat::Zip,
            };
            if filters.keeps(&hit) {
                candidates.push(hit);
            }
        };

        for member in members.iter() {
            if !is_current() {
                return Ok(SearchResponse {
                    entries: Vec::new(),
                    truncated: false,
                });
            }
            let Some(rest) = member.segments.strip_prefix(base.as_slice()) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            for depth in 1..rest.len() {
                let dir_segs = rest[..depth].to_vec();
                if seen_dirs.insert(dir_segs.clone()) {
                    push_candidate(&mut candidates, &dir_segs, true, 0, None);
                }
            }
            if member.is_dir {
                let dir_segs = rest.to_vec();
                if seen_dirs.insert(dir_segs.clone()) {
                    push_candidate(&mut candidates, &dir_segs, true, 0, member.modified_ms);
                }
            } else {
                push_candidate(&mut candidates, rest, false, member.size, member.modified_ms);
            }
            if candidates.len() >= 5 * MAX_ARCHIVE_RESULTS {
                truncated = true;
                break;
            }
        }

        truncated |= candidates.len() > MAX_ARCHIVE_RESULTS;
        let entries = if parsed.has_syntax {
            super::local::search::rank_and_truncate_needles(candidates, &parsed.ranking_needles())
        } else {
            super::local::search::rank_and_truncate(candidates, &folded_query)
        };
        Ok(SearchResponse { entries, truncated })
    }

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
        if self.format == BrowsedFormat::Zip {
            if let Ok(mut implied) = self.implied_dirs.lock() {
                for child in &children {
                    if child.directory && child.member.is_none_or(|m| m.segments != [inner.as_slice(), &[child.name.clone()]].concat()) {
                        let mut seg = inner.clone();
                        seg.push(child.name.clone());
                        implied.insert(seg);
                    }
                }
            }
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
        directory: &str,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<String, FileSystemError> {
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(directory));
        }
        validate_entry_name(name)?;
        let url = EntryUrl::parse(directory)?;
        let mut target_segments = self.split(directory)?;
        target_segments.push(name.to_owned());

        let members = self.members()?;
        if has_exact_or_implied_entry(&members, &target_segments) {
            return Err(FileSystemError::AlreadyExists(url.join(name).to_string()));
        }

        let inner_key = target_segments.join("/");
        let cached_pw = cached_password(&self.target);
        rewrite_zip_atomic(&self.target, |archive, writer| {
            copy_existing_zip_filtering(archive, writer, |_| true)?;
            match kind {
                NewEntryKind::Directory => {
                    add_zip_dir(writer, &format!("{inner_key}/"), cached_pw.as_deref())
                }
                NewEntryKind::File => start_zip_file(writer, &inner_key, cached_pw.as_deref()),
            }
        })?;
        Ok(url.join(name).to_string())
    }

    fn rename_entry(&self, path: &str, new_name: &str) -> Result<(), FileSystemError> {
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(path));
        }
        validate_entry_name(new_name)?;
        let old_url = EntryUrl::parse(path)?;
        let old_segments = self.split(path)?;
        if old_segments.is_empty() {
            return Err(FileSystemError::InvalidInput("fs.cannot_rename_archive_root".into()));
        }
        let (parent_url, _) = old_url
            .pop()
            .ok_or_else(|| FileSystemError::InvalidInput(path.to_owned()))?;
        let new_url = parent_url.join(new_name);
        self.rename_to(path, &new_url.to_string())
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
        if members.iter().any(|member| {
            member.segments.len() > inner.len() && member.segments.starts_with(&inner)
        }) {
            if self.format == BrowsedFormat::Zip {
                if let Ok(mut implied) = self.implied_dirs.lock() {
                    implied.insert(inner);
                }
            }
            return Ok(EntryStat {
                kind: EntryKind::Directory,
                size: 0,
                modified_at: None,
            });
        }
        Err(FileSystemError::NotFound(path.to_owned()))
    }

    fn mkdir(&self, path: &str) -> Result<(), FileSystemError> {
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(path));
        }
        let inner = self.split(path)?;
        if inner.is_empty() {
            return Err(FileSystemError::AlreadyExists(path.to_owned()));
        }
        let members = self.members()?;
        if has_exact_or_implied_entry(&members, &inner) {
            return Err(FileSystemError::AlreadyExists(path.to_owned()));
        }
        let dir_key = format!("{}/", inner.join("/"));
        let cached_pw = cached_password(&self.target);
        rewrite_zip_atomic(&self.target, |archive, writer| {
            copy_existing_zip_filtering(archive, writer, |_| true)?;
            add_zip_dir(writer, &dir_key, cached_pw.as_deref())
        })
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
                index,
                start,
                compressed,
                method,
                encrypted,
            } => {
                if !*encrypted {
                    let mut file = std::fs::File::open(&self.target)?;
                    file.seek(SeekFrom::Start(*start))?;
                    let range = file.take(*compressed);
                    return match method {
                        zip::CompressionMethod::Stored => Ok(Box::new(range)),
                        zip::CompressionMethod::Deflated => {
                            Ok(Box::new(flate2::read::DeflateDecoder::new(range)))
                        }
                        other => Err(FileSystemError::Unsupported(format!(
                            "fs.archive_method_unsupported: {other:?}"
                        ))),
                    };
                }

                let Some(password) = cached_password(&self.target) else {
                    return Err(FileSystemError::WrongPassword("fs.archive_encrypted".into()));
                };
                let target = self.target.clone();
                let entry_index = *index;
                let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(4);
                std::thread::spawn(move || {
                    let Ok(file) = std::fs::File::open(&target) else {
                        let _ = tx.send(Err(std::io::Error::other("failed to open zip")));
                        return;
                    };
                    let mut archive = match ZipArchive::new(file) {
                        Ok(a) => a,
                        Err(e) => {
                            let _ = tx.send(Err(std::io::Error::other(e.to_string())));
                            return;
                        }
                    };
                    let mut entry = match archive.by_index_decrypt(entry_index, password.as_bytes())
                    {
                        Ok(e) => e,
                        Err(e) => {
                            let _ = tx.send(Err(std::io::Error::other(e.to_string())));
                            return;
                        }
                    };
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        match entry.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if tx.send(Ok(buf[..n].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e));
                                break;
                            }
                        }
                    }
                });
                Ok(Box::new(ChannelReader {
                    rx,
                    current: Vec::new(),
                    pos: 0,
                }))
            }
            // `data_start` was recorded at scan time; the iterator had
            // already consumed the header and any long-name extension.
            MemberData::Tar { data_start } => {
                let mut file = std::fs::File::open(&self.target)?;
                file.seek(SeekFrom::Start(*data_start))?;
                Ok(Box::new(file.take(member.size)))
            }
            MemberData::TarStream { data_start } => {
                let mut decoder = open_compressed_tar_reader(&self.target, self.format)?;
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
                let cached_pw = cached_password(&self.target);
                let had_password = cached_pw.is_some();
                let sevenz_pw = cached_pw
                    .as_deref()
                    .map(Password::new)
                    .unwrap_or_else(Password::empty);
                let archive = SevenZipArchive::open_with_password(&self.target, &sevenz_pw)
                    .map_err(|e| sevenz_browse_error(e, had_password))?;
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
                    let decoder = BlockDecoder::new(
                        1,
                        block_index,
                        &archive,
                        &sevenz_pw,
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
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(path));
        }
        let inner = self.split(path)?;
        if inner.is_empty() {
            return Err(FileSystemError::InvalidInput("fs.cannot_write_archive_root".into()));
        }
        let spool_path = next_temp_path(&self.target, "entry");
        let spool_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&spool_path)?;
        Ok(Box::new(ZipSpoolWriter {
            target: self.target.clone(),
            inner_name: inner.join("/"),
            inner_segments: inner,
            spool_path,
            spool_file: Some(spool_file),
            committed: false,
        }))
    }

    fn remove(&self, path: &str) -> Result<(), FileSystemError> {
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(path));
        }
        let inner = self.split(path)?;
        if inner.is_empty() {
            return Err(FileSystemError::InvalidInput("fs.cannot_delete_archive_root".into()));
        }
        let members = self.members()?;
        let exists = has_exact_or_implied_entry(&members, &inner);
        if !exists {
            let was_implied = self
                .implied_dirs
                .lock()
                .ok()
                .is_some_and(|mut set| set.remove(&inner));
            if was_implied {
                return Ok(());
            }
            return Err(FileSystemError::NotFound(path.to_owned()));
        }
        rewrite_zip_atomic(&self.target, |archive, writer| {
            copy_existing_zip_filtering(archive, writer, |segs| !segs.starts_with(&inner))
        })
    }

    fn rename_to(&self, source: &str, destination: &str) -> Result<(), FileSystemError> {
        if self.format != BrowsedFormat::Zip {
            return Err(read_only(source));
        }
        let old_segments = self.split(source)?;
        let dst_target = archive_target_from_url(destination)
            .ok_or_else(|| FileSystemError::InvalidInput(destination.to_owned()))?;
        if password_key(Path::new(&dst_target)) != password_key(&self.target) {
            return Err(FileSystemError::Unsupported("fs.cross_archive_rename_unsupported".into()));
        }
        let new_segments = self.split(destination)?;
        if old_segments.is_empty() || new_segments.is_empty() {
            return Err(FileSystemError::InvalidInput("fs.cannot_rename_archive_root".into()));
        }
        if old_segments == new_segments {
            return Ok(());
        }
        let members = self.members()?;
        if !has_exact_or_implied_entry(&members, &old_segments) {
            return Err(FileSystemError::NotFound(source.to_owned()));
        }
        if has_exact_or_implied_entry(&members, &new_segments) {
            return Err(FileSystemError::AlreadyExists(destination.to_owned()));
        }

        rewrite_zip_atomic(&self.target, |archive, writer| {
            for index in 0..archive.len() {
                let raw_entry = archive.by_index_raw(index).map_err(zip_error)?;
                let raw_name = raw_entry.name().map_err(zip_error)?;
                let segs = super::url::normalize_segments(&raw_name);
                if segs.is_empty() {
                    continue;
                }
                if let Some(rest) = segs.strip_prefix(old_segments.as_slice()) {
                    let mut target_segs = new_segments.clone();
                    target_segs.extend(rest.iter().cloned());
                    let mut renamed = target_segs.join("/");
                    if raw_entry.is_dir() && !renamed.ends_with('/') {
                        renamed.push('/');
                    }
                    writer
                        .raw_copy_file_rename(raw_entry, renamed)
                        .map_err(zip_error)?;
                } else {
                    writer.raw_copy_file(raw_entry).map_err(zip_error)?;
                }
            }
            Ok(())
        })
    }

    fn properties(&self, path: &str) -> Result<FileProperties, FileSystemError> {
        // Read-only is the default's answer for edits; this override exists
        // only so the properties dialog keeps its basic page.
        let stat = self.stat(path)?;
        Ok(FileProperties::basic(path, stat))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // Non-ZIP archive containers stay read-only even though ZIP supports write-back.
        let tar_path = dir.join("readonly.tar");
        build_tar(&tar_path);
        let tar_root = format!("archive:{}!", tar_path.to_string_lossy());
        let tar_backend = resolve(&tar_root);
        assert!(matches!(
            tar_backend.create_entry(&tar_root, "x", NewEntryKind::File),
            Err(FileSystemError::Unsupported(_))
        ));
        assert!(matches!(
            tar_backend.remove(&format!("{tar_root}/top.txt")),
            Err(FileSystemError::Unsupported(_))
        ));

        // An encrypted member refuses the whole tree until a valid password is provided.
        let secret = dir.join("secret.zip");
        let file = std::fs::File::create(&secret).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .with_aes_encryption(zip::AesMode::Aes256, "swordfish");
        zip.start_file("hidden.txt", options).unwrap();
        zip.write_all(b"classified").unwrap();
        zip.finish().unwrap();
        let secret_root = format!("archive:{}!", secret.to_string_lossy());
        let error = resolve(&secret_root).read_dir(&secret_root).unwrap_err();
        assert!(error.to_string().contains("fs.archive_encrypted"));

        set_archive_password(&secret, "wrong");
        let wrong_err = resolve(&secret_root).read_dir(&secret_root).unwrap_err();
        assert!(wrong_err.to_string().contains("fs.archive_wrong_password"));

        set_archive_password(&secret, "swordfish");
        let unlocked = resolve(&secret_root).read_dir(&secret_root).unwrap();
        assert_eq!(names(&unlocked), ["hidden.txt"]);
        let mut decrypted = String::new();
        resolve(&secret_root)
            .open_read(&format!("{secret_root}/hidden.txt"))
            .unwrap()
            .read_to_string(&mut decrypted)
            .unwrap();
        assert_eq!(decrypted, "classified");
        clear_archive_password(&secret);
    }

    #[test]
    fn supports_zip_incremental_write_mkdir_rename_and_remove() {
        let dir = scratch("zip-write");
        let zip_path = dir.join("writable.zip");
        build_zip(&zip_path);
        let root = format!("archive:{}!", zip_path.to_string_lossy());
        let backend = resolve(&root);
        assert!(is_writable_archive_path(&root));

        let created_dir = backend
            .create_entry(&root, "assets", NewEntryKind::Directory)
            .unwrap();
        assert!(created_dir.ends_with("/assets"));

        let file_url = backend
            .create_entry(&created_dir, "hello.txt", NewEntryKind::File)
            .unwrap();
        let mut writer = backend.open_write(&file_url).unwrap();
        writer.write_all(b"updated zip content").unwrap();
        writer.flush().unwrap();

        let mut read_back = String::new();
        backend
            .open_read(&file_url)
            .unwrap()
            .read_to_string(&mut read_back)
            .unwrap();
        assert_eq!(read_back, "updated zip content");

        backend.rename_entry(&created_dir, "media").unwrap();
        let moved_view = backend.read_dir(&format!("{root}/media")).unwrap();
        assert_eq!(names(&moved_view), ["hello.txt"]);

        backend.remove(&format!("{root}/media")).unwrap();
        let root_view = backend.read_dir(&root).unwrap();
        assert!(!names(&root_view).iter().any(|n| n == "media"));

        // Existing untouched entries survive intact.
        let mut readme = String::new();
        backend
            .open_read(&format!("{root}/docs/readme.txt"))
            .unwrap()
            .read_to_string(&mut readme)
            .unwrap();
        assert_eq!(readme, "the quick brown fox");
    }

    #[test]
    fn archive_search_supports_plain_wildcard_depth_and_subdir() {
        let dir = tempfile::tempdir().expect("temp dir");
        let zip_path = dir.path().join("sample.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("readme.md", opts).unwrap();
            zip.write_all(b"hi").unwrap();
            zip.start_file("src/main.rs", opts).unwrap();
            zip.write_all(b"fn main() {}").unwrap();
            zip.start_file("src/nested/lib.rs", opts).unwrap();
            zip.write_all(b"pub fn lib() {}").unwrap();
            zip.finish().unwrap();
        }
        let zip_str = super::super::types::path_to_string(&zip_path);
        let root_url = format!("archive:{zip_str}!");
        let backend = open_backend(&EntryUrl::parse(&root_url).unwrap()).unwrap();

        let all_rs = backend
            .search(&root_url, "*.rs", &SearchFilters::default(), &|| true)
            .expect("wildcard archive search");
        let mut names: Vec<&str> = all_rs.entries.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["lib.rs", "main.rs"]);

        let depth1 = backend
            .search(
                &root_url,
                "readme",
                &SearchFilters {
                    max_depth: Some(1),
                    ..SearchFilters::default()
                },
                &|| true,
            )
            .expect("depth 1 search");
        assert_eq!(depth1.entries.len(), 1);
        assert_eq!(depth1.entries[0].name, "readme.md");

        let depth1_rs = backend
            .search(
                &root_url,
                "*.rs",
                &SearchFilters {
                    max_depth: Some(1),
                    ..SearchFilters::default()
                },
                &|| true,
            )
            .expect("depth 1 wildcard");
        assert!(depth1_rs.entries.is_empty());

        let sub_url = format!("archive:{zip_str}!/src");
        let sub_res = backend
            .search(&sub_url, "lib", &SearchFilters::default(), &|| true)
            .expect("subdir archive search");
        assert_eq!(sub_res.entries.len(), 1);
        assert_eq!(sub_res.entries[0].relative_path, "nested/lib.rs");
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
        let secret_root = format!("archive:{}!", secret.to_string_lossy());
        let err = resolve(&secret_root).read_dir(&secret_root).unwrap_err();
        assert!(err.to_string().contains("fs.archive_encrypted"));

        let preview = inspect_archive(&secret, 50).unwrap();
        assert!(preview.encrypted);
        assert!(!preview.browsable);

        set_archive_password(&secret, "hunter2");
        let unlocked = resolve(&secret_root).read_dir(&secret_root).unwrap();
        assert_eq!(names(&unlocked), ["docs", "top.txt"]);
        let mut unlocked_text = String::new();
        resolve(&secret_root)
            .open_read(&format!("{secret_root}/docs/readme.txt"))
            .unwrap()
            .read_to_string(&mut unlocked_text)
            .unwrap();
        assert_eq!(unlocked_text, "7z readme");
        clear_archive_password(&secret);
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

    #[test]
    fn browses_tar_zst_xz_and_bz2_in_place() {
        let dir = scratch("modern-tar");
        let build = |name: &str, format: crate::fs::archive::ArchiveFormat| {
            let src = dir.join("src");
            let _ = std::fs::remove_dir_all(&src);
            std::fs::create_dir_all(src.join("docs")).unwrap();
            std::fs::write(src.join("docs/hello.txt"), b"modern-tar-ok").unwrap();
            let out_dir = dir.join(format!("out-{name}"));
            std::fs::create_dir_all(&out_dir).unwrap();
            let archived = crate::fs::archive::compress_sync(
                vec![src.to_string_lossy().into_owned()],
                &out_dir.to_string_lossy(),
                format,
                None,
                &crate::fs::test_support::TestProgress::new(),
            )
            .unwrap();
            let path = std::path::PathBuf::from(archived);
            let root = format!("archive:{}!", path.to_string_lossy());
            let view = resolve(&root).read_dir(&root).unwrap();
            assert_eq!(names(&view), ["src"]);
            let mut content = String::new();
            resolve(&root)
                .open_read(&format!("{root}/src/docs/hello.txt"))
                .unwrap()
                .read_to_string(&mut content)
                .unwrap();
            assert_eq!(content, "modern-tar-ok");
        };
        build("zst", crate::fs::archive::ArchiveFormat::TarZst);
        build("xz", crate::fs::archive::ArchiveFormat::TarXz);
        build("bz2", crate::fs::archive::ArchiveFormat::TarBz2);
    }
}
