//! High-fidelity document preview rendering: PDF pages and Office-to-PDF export.
//!
//! PDFs are rasterised page-by-page at the caller's requested pixel width:
//! - On Windows, via WinRT `Windows.Data.Pdf.PdfDocument` (built into the OS,
//!   no external runtime, vector-sharp at any DPI and zoom).
//! - On Linux, via Poppler's `pdfinfo` / `pdftoppm` when installed.
//!
//! Office documents (`.docx`, `.doc`, `.pptx`, `.ppt`, `.xlsx`, `.xls`, `.rtf`,
//! `.odt`, `.odp`, `.ods`, etc.) are converted to a cached PDF in
//! `<local-cache>/com.melaine.dae/doc-preview-cache/` so they render with true
//! layout, fonts, images, charts, slide themes and borders instead of stripped
//! text:
//! - On Windows, Microsoft Office COM automation runs first (pixel-accurate
//!   Word/PowerPoint/Excel export with macros disabled, read-only, no window,
//!   and singleton safety so an already-open PowerPoint session is never quit),
//!   falling back to headless ONLYOFFICE (`x2t`) when available.
//! - Elsewhere, headless ONLYOFFICE (`x2t`) is used when installed.
//!
//! When no converter is installed or a file cannot be converted (for example,
//! password-protected documents), callers can still show the structured text
//! fallback from [`super::office`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::vfs;

const CACHE_DIR: &str = "doc-preview-cache";
const CONVERTER_VERSION: &str = "pdf-v1";
const CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;
const CACHE_TRIM_PERCENT: u64 = 90;
/// Bounded timeout for a single Office / ONLYOFFICE PDF export so a damaged
/// file or unexpected prompt never pins a worker thread indefinitely.
#[cfg_attr(not(any(windows, target_os = "linux", target_os = "macos")), allow(dead_code))]
const CONVERT_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap for rasterised PDF page width (4K-class crispness without runaway
/// memory on extreme zoom).
pub const MAX_PAGE_WIDTH: u32 = 4096;
/// Hard cap for how many pages we query upfront for layout metadata.
const MAX_METADATA_PAGES: u32 = 2000;
/// Maximum Office source file size eligible for background PDF conversion.
const MAX_OFFICE_CONVERT_BYTES: u64 = 96 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Pdf,
    Word,
    Slides,
    Workbook,
}

impl DocumentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Word => "word",
            Self::Slides => "slides",
            Self::Workbook => "workbook",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PageSize {
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
pub struct DocumentInfo {
    pub kind: DocumentKind,
    pub pdf_path: String,
    pub page_count: u32,
    pub page_sizes: Vec<PageSize>,
    pub encrypted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentError {
    Unsupported,
    Encrypted,
    Unavailable,
    Cancelled,
    TooLarge,
    Timeout,
    Failed(String),
}

impl std::fmt::Display for DocumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("fs.document_unsupported"),
            Self::Encrypted => f.write_str("fs.document_encrypted"),
            Self::Unavailable => f.write_str("fs.document_unavailable"),
            Self::Cancelled => f.write_str("fs.document_cancelled"),
            Self::TooLarge => f.write_str("fs.document_too_large"),
            Self::Timeout => f.write_str("fs.document_timeout"),
            Self::Failed(detail) => write!(f, "fs.document_failed: {detail}"),
        }
    }
}

impl std::error::Error for DocumentError {}

const WORD_CONVERT_EXTENSIONS: &[&str] = &[
    "docx", "docm", "dotx", "dotm", "doc", "dot", "rtf", "odt", "wps",
];
const SLIDES_CONVERT_EXTENSIONS: &[&str] = &[
    "pptx", "pptm", "potx", "potm", "ppsx", "ppsm", "ppt", "pot", "pps", "odp", "dps",
];
const WORKBOOK_CONVERT_EXTENSIONS: &[&str] = &[
    "xlsx", "xlsm", "xltx", "xltm", "xls", "xlt", "ods", "et",
];

fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Classifies a file name into a high-fidelity document kind, if supported.
pub fn classify_document(name: &str) -> Option<DocumentKind> {
    let ext = extension_of(name);
    if ext == "pdf" {
        Some(DocumentKind::Pdf)
    } else if WORD_CONVERT_EXTENSIONS.contains(&ext.as_str()) {
        Some(DocumentKind::Word)
    } else if SLIDES_CONVERT_EXTENSIONS.contains(&ext.as_str()) {
        Some(DocumentKind::Slides)
    } else if WORKBOOK_CONVERT_EXTENSIONS.contains(&ext.as_str()) {
        Some(DocumentKind::Workbook)
    } else {
        None
    }
}

pub fn is_pdf_path(name: &str) -> bool {
    classify_document(name) == Some(DocumentKind::Pdf)
}

pub fn is_office_document_path(name: &str) -> bool {
    matches!(
        classify_document(name),
        Some(DocumentKind::Word | DocumentKind::Slides | DocumentKind::Workbook)
    )
}

/// Whether this machine has at least one Office-to-PDF converter for `kind`.
pub fn can_convert_office(kind: DocumentKind) -> bool {
    if kind == DocumentKind::Pdf {
        return true;
    }
    #[cfg(windows)]
    {
        if windows_office::prog_id_available(kind) {
            return true;
        }
    }
    onlyoffice::x2t_program().is_some()
}

/// Returns whether a document can likely be opened as rendered PDF pages right now
/// without needing to touch the file contents.
pub fn supports_rendered_preview(path: &str, name: &str) -> bool {
    if !vfs::is_local_path(path) {
        return false;
    }
    match classify_document(name) {
        Some(DocumentKind::Pdf) => platform_pdf_available(),
        Some(kind) => platform_pdf_available() && can_convert_office(kind),
        None => false,
    }
}

fn platform_pdf_available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        linux_pdf::available()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Inspects a PDF file and returns its page count and per-page dimensions.
pub fn inspect_pdf(path: &str, kind: DocumentKind) -> Result<DocumentInfo, DocumentError> {
    if !vfs::is_local_path(path) {
        return Err(DocumentError::Unsupported);
    }
    #[cfg(windows)]
    {
        windows_pdf::inspect(path, kind)
    }
    #[cfg(target_os = "linux")]
    {
        linux_pdf::inspect(path, kind)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (path, kind);
        Err(DocumentError::Unavailable)
    }
}

/// Renders one 0-based page of a PDF to PNG bytes scaled to `target_width`
/// device pixels (clamped to `[32, MAX_PAGE_WIDTH]`).
pub fn render_pdf_page_png(
    path: &str,
    page_index: u32,
    target_width: u32,
) -> Result<Vec<u8>, DocumentError> {
    if !vfs::is_local_path(path) {
        return Err(DocumentError::Unsupported);
    }
    let width = target_width.clamp(32, MAX_PAGE_WIDTH);
    #[cfg(windows)]
    {
        windows_pdf::render_page_png(path, page_index, width)
    }
    #[cfg(target_os = "linux")]
    {
        linux_pdf::render_page_png(path, page_index, width)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (path, page_index, width);
        Err(DocumentError::Unavailable)
    }
}

/// Renders the first page of a PDF fitted within `max_edge × max_edge`, used
/// by thumbnail providers as a reliable fallback-free producer on Windows.
pub fn render_pdf_thumbnail_png(path: &str, max_edge: u32) -> Option<Vec<u8>> {
    if !vfs::is_local_path(path) || max_edge == 0 {
        return None;
    }
    let edge = max_edge.clamp(16, MAX_PAGE_WIDTH);
    #[cfg(windows)]
    {
        windows_pdf::render_thumbnail_png(path, edge).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = edge;
        None
    }
}

/// Ensures a PDF exists for an Office document (returning the cached path when
/// already converted and still fresh). Checks `is_cancelled` before launching
/// an external converter so rapid selection changes never spawn a backlog of
/// Office processes.
pub fn convert_office_to_pdf(
    path: &str,
    kind: DocumentKind,
    is_cancelled: impl Fn() -> bool,
) -> Result<PathBuf, DocumentError> {
    if kind == DocumentKind::Pdf {
        return Ok(PathBuf::from(path));
    }
    if !vfs::is_local_path(path) {
        return Err(DocumentError::Unsupported);
    }
    let metadata = std::fs::metadata(path)
        .map_err(|err| DocumentError::Failed(err.to_string()))?;
    if !metadata.is_file() {
        return Err(DocumentError::Failed("not a file".to_owned()));
    }
    if metadata.len() > MAX_OFFICE_CONVERT_BYTES {
        return Err(DocumentError::TooLarge);
    }
    let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
    let key = cache_key(path, modified, metadata.len());
    let root = cache_root().ok_or_else(|| {
        DocumentError::Failed("no local cache directory".to_owned())
    })?;
    let target = root.join(format!("{key}.pdf"));

    if is_valid_cached_pdf(&target) {
        touch_best_effort(&target);
        return Ok(target);
    }
    if is_cancelled() {
        return Err(DocumentError::Cancelled);
    }

    // Serialize heavy Office exports and deduplicate concurrent requests for
    // the exact same revision.
    static CONVERT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
    static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));

    let _guard = CONVERT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if is_valid_cached_pdf(&target) {
        touch_best_effort(&target);
        return Ok(target);
    }
    if is_cancelled() {
        return Err(DocumentError::Cancelled);
    }

    {
        let mut active = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active.insert(key.clone());
    }
    struct ActiveGuard(String);
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            if let Ok(mut active) = IN_FLIGHT.lock() {
                active.remove(&self.0);
            }
        }
    }
    let _active = ActiveGuard(key.clone());

    std::fs::create_dir_all(root)
        .map_err(|err| DocumentError::Failed(err.to_string()))?;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_pdf = root.join(format!(".tmp-{}-{seq}.pdf", std::process::id()));
    let _ = std::fs::remove_file(&temp_pdf);

    let result = run_converters(path, kind, &temp_pdf, root);
    match result {
        Ok(()) if is_valid_cached_pdf(&temp_pdf) => {
            if std::fs::rename(&temp_pdf, &target).is_err() {
                let _ = std::fs::copy(&temp_pdf, &target);
                let _ = std::fs::remove_file(&temp_pdf);
            }
            if is_valid_cached_pdf(&target) {
                trim_cache_if_needed(root, &target);
                Ok(target)
            } else {
                Err(DocumentError::Failed("failed to commit cached pdf".to_owned()))
            }
        }
        Ok(()) => {
            let _ = std::fs::remove_file(&temp_pdf);
            Err(DocumentError::Failed("converter produced empty pdf".to_owned()))
        }
        Err(err) => {
            let _ = std::fs::remove_file(&temp_pdf);
            Err(err)
        }
    }
}

fn run_converters(
    source_path: &str,
    kind: DocumentKind,
    out_pdf: &Path,
    cache_root: &Path,
) -> Result<(), DocumentError> {
    #[cfg(windows)]
    let office_err = {
        if windows_office::prog_id_available(kind) {
            match windows_office::export_to_pdf(source_path, kind, out_pdf) {
                Ok(()) => return Ok(()),
                Err(DocumentError::Encrypted) => return Err(DocumentError::Encrypted),
                Err(err) => {
                    log::debug!(
                        target: "dae",
                        "Office COM export failed for {source_path}: {err}"
                    );
                    Some(err)
                }
            }
        } else {
            None
        }
    };
    #[cfg(not(windows))]
    let office_err: Option<DocumentError> = {
        let _ = kind;
        None
    };

    if onlyoffice::x2t_program().is_some() {
        onlyoffice::export_to_pdf(source_path, out_pdf, cache_root)
    } else if let Some(err) = office_err {
        Err(err)
    } else {
        Err(DocumentError::Unavailable)
    }
}

fn cache_root() -> Option<&'static Path> {
    static ROOT: LazyLock<Option<PathBuf>> = LazyLock::new(resolve_cache_root);
    ROOT.as_deref()
}

fn resolve_cache_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
    #[cfg(not(windows))]
    let base = dirs::cache_dir()?;
    Some(
        PathBuf::from(base)
            .join(crate::paths::APP_IDENTIFIER)
            .join(CACHE_DIR),
    )
}

fn cache_key(path: &str, modified: SystemTime, size: u64) -> String {
    use md5::Digest as _;
    let stamp = modified
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut digest = md5::Md5::new();
    digest.update(CONVERTER_VERSION.as_bytes());
    digest.update([0]);
    digest.update(path.as_bytes());
    digest.update([0]);
    digest.update(stamp.to_le_bytes());
    digest.update(size.to_le_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hash = digest.finalize();
    let mut hex = String::with_capacity(hash.len() * 2);
    for byte in hash {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    hex
}

fn is_valid_cached_pdf(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() >= 16)
        .unwrap_or(false)
}

fn touch_best_effort(path: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn trim_cache_if_needed(root: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("pdf") {
                return None;
            }
            Some((meta.modified().unwrap_or(UNIX_EPOCH), path, meta.len()))
        })
        .collect();
    let mut total: u64 = files.iter().fold(0, |acc, (_, _, len)| acc.saturating_add(*len));
    if total <= CACHE_MAX_BYTES {
        return;
    }
    let target = CACHE_MAX_BYTES / 100 * CACHE_TRIM_PERCENT;
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, path, len) in files {
        if total <= target {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

// ---------------------------------------------------------------------------
// ONLYOFFICE headless converter fallback (x2t) — Windows / Linux / macOS
// ---------------------------------------------------------------------------

mod onlyoffice {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::LazyLock;
    use std::time::Instant;

    use super::{CONVERT_TIMEOUT, DocumentError};

    /// ONLYOFFICE internal format code for PDF output (`TaskQueueDataConvert`).
    const FORMAT_PDF: u32 = 513;

    pub(super) fn x2t_program() -> Option<&'static Path> {
        static X2T: LazyLock<Option<PathBuf>> = LazyLock::new(find_x2t);
        X2T.as_deref()
    }

    fn find_x2t() -> Option<PathBuf> {
        if let Some(found) = which("x2t") {
            return Some(found);
        }
        #[cfg(windows)]
        {
            let candidates = [
                r"C:\Program Files\ONLYOFFICE\DesktopEditors\converter\x2t.exe",
                r"C:\Program Files\ONLYOFFICE\DesktopEditors\x2t.exe",
                r"C:\Program Files (x86)\ONLYOFFICE\DesktopEditors\converter\x2t.exe",
                r"C:\Program Files (x86)\ONLYOFFICE\DesktopEditors\x2t.exe",
            ];
            for candidate in candidates {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                for rel in [
                    r"Programs\ONLYOFFICE\DesktopEditors\converter\x2t.exe",
                    r"Programs\ONLYOFFICE\DesktopEditors\x2t.exe",
                ] {
                    let path = PathBuf::from(&local).join(rel);
                    if path.is_file() {
                        return Some(path);
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            for candidate in [
                "/opt/onlyoffice/desktopeditors/converter/x2t",
                "/opt/onlyoffice/documentserver/server/FileConverter/bin/x2t",
                "/usr/bin/x2t",
            ] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            for candidate in [
                "/Applications/ONLYOFFICE.app/Contents/Resources/converter/x2t",
                "/Applications/ONLYOFFICE.app/Contents/MacOS/x2t",
            ] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    fn which(name: &str) -> Option<PathBuf> {
        let exe = if cfg!(windows) && !name.ends_with(".exe") {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join(&exe))
            .find(|p| p.is_file())
    }

    fn xml_escape(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for ch in input.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                other => out.push(other),
            }
        }
        out
    }

    fn system_font_dir() -> &'static str {
        #[cfg(windows)]
        {
            r"C:\Windows\Fonts"
        }
        #[cfg(target_os = "macos")]
        {
            "/System/Library/Fonts"
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            "/usr/share/fonts"
        }
    }

    pub(super) fn export_to_pdf(
        source_path: &str,
        out_pdf: &Path,
        cache_root: &Path,
    ) -> Result<(), DocumentError> {
        let program = x2t_program().ok_or(DocumentError::Unavailable)?;
        let work_dir = tempfile::tempdir_in(cache_root)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let produced = work_dir.path().join("output.pdf");
        let params_xml = work_dir.path().join("params.xml");

        let source_clean = dunce::simplified(Path::new(source_path))
            .to_string_lossy()
            .into_owned();
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <TaskQueueDataConvert xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\n\
             <m_sKey>dae_preview</m_sKey>\n\
             <m_sFileFrom>{}</m_sFileFrom>\n\
             <m_sFileTo>{}</m_sFileTo>\n\
             <m_nFormatTo>{FORMAT_PDF}</m_nFormatTo>\n\
             <m_sFontDir>{}</m_sFontDir>\n\
             <m_sTempDir>{}</m_sTempDir>\n\
             <m_bEmbeddedFonts>false</m_bEmbeddedFonts>\n\
             </TaskQueueDataConvert>\n",
            xml_escape(&source_clean),
            xml_escape(&produced.to_string_lossy()),
            xml_escape(system_font_dir()),
            xml_escape(&work_dir.path().to_string_lossy()),
        );
        std::fs::write(&params_xml, xml)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;

        let mut cmd = Command::new(program);
        if let Some(parent) = program.parent() {
            cmd.current_dir(parent);
        }
        cmd.arg(&params_xml)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let deadline = Instant::now() + CONVERT_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return Err(DocumentError::Failed(format!(
                            "x2t exited with {status}"
                        )));
                    }
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(DocumentError::Timeout);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(DocumentError::Failed(err.to_string()));
                }
            }
        }

        if !produced.is_file() {
            return Err(DocumentError::Failed("x2t produced no pdf".to_owned()));
        }
        if std::fs::rename(&produced, out_pdf).is_err() {
            std::fs::copy(&produced, out_pdf)
                .map_err(|err| DocumentError::Failed(err.to_string()))?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Windows native PDF rendering via WinRT Windows.Data.Pdf.PdfDocument
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod windows_pdf {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::UNIX_EPOCH;

    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Graphics::Imaging::BitmapEncoder;
    use windows::Storage::Streams::{
        DataReader, IRandomAccessStream, InMemoryRandomAccessStream,
    };
    use windows::UI::Color;
    use windows::Win32::System::Com::{STGM_READ, STGM_SHARE_DENY_NONE};
    use windows::Win32::System::WinRT::{
        BSOS_DEFAULT, CreateRandomAccessStreamOverStream, RO_INIT_MULTITHREADED, RoInitialize,
    };
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
    use windows::core::PCWSTR;

    use super::{DocumentError, DocumentInfo, DocumentKind, MAX_METADATA_PAGES, PageSize};

    const PDF_CACHE_CAPACITY: usize = 4;

    struct CachedDoc {
        path: String,
        modified_ns: u128,
        size: u64,
        doc: PdfDocument,
    }

    thread_local! {
        static WINRT_READY: () = {
            unsafe {
                // Succeeds if fresh, or returns RPC_E_CHANGED_MODE when Qt or
                // WIC already initialized this thread as an STA — both work for
                // Windows.Data.Pdf.
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
        };
        static DOC_CACHE: RefCell<VecDeque<CachedDoc>> = const { RefCell::new(VecDeque::new()) };
    }

    fn open_cached(path: &str) -> Result<PdfDocument, DocumentError> {
        WINRT_READY.with(|_| ());
        let meta = std::fs::metadata(path)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let modified_ns = meta
            .modified()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let size = meta.len();

        let cached = DOC_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(pos) = cache
                .iter()
                .position(|entry| entry.path == path && entry.modified_ns == modified_ns && entry.size == size)
            {
                let entry = cache.remove(pos).unwrap();
                let doc = entry.doc.clone();
                cache.push_back(entry);
                return Some(doc);
            }
            None
        });
        if let Some(doc) = cached {
            return Ok(doc);
        }

        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let stream = unsafe {
            SHCreateStreamOnFileEx(
                PCWSTR::from_raw(wide.as_ptr()),
                (STGM_READ.0 | STGM_SHARE_DENY_NONE.0) as u32,
                0,
                false,
                None,
            )
        }
        .map_err(|err| DocumentError::Failed(err.to_string()))?;

        let ras: IRandomAccessStream = unsafe {
            CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT)
        }
        .map_err(|err| DocumentError::Failed(err.to_string()))?;

        let op = PdfDocument::LoadFromStreamAsync(&ras)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let doc = op.join().map_err(|err| {
            // ERROR_WRONG_PASSWORD / E_ACCESSDENIED from Windows.Data.Pdf
            let code = err.code().0 as u32;
            if code == 0x8007_052B || code == 0x8007_0005 || err.message().to_ascii_lowercase().contains("password") {
                DocumentError::Encrypted
            } else {
                DocumentError::Failed(err.to_string())
            }
        })?;

        DOC_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.retain(|entry| entry.path != path);
            if cache.len() >= PDF_CACHE_CAPACITY {
                cache.pop_front();
            }
            cache.push_back(CachedDoc {
                path: path.to_owned(),
                modified_ns,
                size,
                doc: doc.clone(),
            });
        });

        Ok(doc)
    }

    pub(super) fn inspect(path: &str, kind: DocumentKind) -> Result<DocumentInfo, DocumentError> {
        let doc = open_cached(path)?;
        let encrypted = doc.IsPasswordProtected().unwrap_or(false);
        let page_count = doc
            .PageCount()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let limit = page_count.min(MAX_METADATA_PAGES);
        let mut page_sizes = Vec::with_capacity(limit as usize);
        for index in 0..limit {
            let page = doc
                .GetPage(index)
                .map_err(|err| DocumentError::Failed(err.to_string()))?;
            let size = page
                .Size()
                .map_err(|err| DocumentError::Failed(err.to_string()))?;
            let w = if size.Width.is_finite() && size.Width > 0.0 {
                size.Width
            } else {
                595.0
            };
            let h = if size.Height.is_finite() && size.Height > 0.0 {
                size.Height
            } else {
                842.0
            };
            page_sizes.push(PageSize { w, h });
        }
        Ok(DocumentInfo {
            kind,
            pdf_path: path.to_owned(),
            page_count,
            page_sizes,
            encrypted,
        })
    }

    fn render_with_size(
        path: &str,
        page_index: u32,
        target_width: Option<u32>,
        target_height: Option<u32>,
    ) -> Result<Vec<u8>, DocumentError> {
        let doc = open_cached(path)?;
        let page_count = doc
            .PageCount()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if page_index >= page_count {
            return Err(DocumentError::Failed("page index out of range".to_owned()));
        }
        let page = doc
            .GetPage(page_index)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;

        let options = PdfPageRenderOptions::new()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        options
            .SetBackgroundColor(Color {
                A: 255,
                R: 255,
                G: 255,
                B: 255,
            })
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if let Ok(png_id) = BitmapEncoder::PngEncoderId() {
            let _ = options.SetBitmapEncoderId(png_id);
        }

        if let Some(w) = target_width {
            let w = w.clamp(16, super::MAX_PAGE_WIDTH);
            options
                .SetDestinationWidth(w)
                .map_err(|err| DocumentError::Failed(err.to_string()))?;
        } else if let Some(h) = target_height {
            let h = h.clamp(16, super::MAX_PAGE_WIDTH);
            options
                .SetDestinationHeight(h)
                .map_err(|err| DocumentError::Failed(err.to_string()))?;
        }

        let output = InMemoryRandomAccessStream::new()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        page.RenderWithOptionsToStreamAsync(&output, &options)
            .map_err(|err| DocumentError::Failed(err.to_string()))?
            .join()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;

        let byte_len = output
            .Size()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if byte_len == 0 || byte_len > 64 * 1024 * 1024 {
            return Err(DocumentError::Failed("rendered page size out of bounds".to_owned()));
        }
        let input = output
            .GetInputStreamAt(0)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let reader = DataReader::CreateDataReader(&input)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let len_u32 = u32::try_from(byte_len)
            .map_err(|_| DocumentError::Failed("rendered page too large".to_owned()))?;
        reader
            .LoadAsync(len_u32)
            .map_err(|err| DocumentError::Failed(err.to_string()))?
            .join()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let mut bytes = vec![0u8; len_u32 as usize];
        reader
            .ReadBytes(&mut bytes)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        Ok(bytes)
    }

    pub(super) fn render_page_png(
        path: &str,
        page_index: u32,
        target_width: u32,
    ) -> Result<Vec<u8>, DocumentError> {
        render_with_size(path, page_index, Some(target_width), None)
    }

    pub(super) fn render_thumbnail_png(path: &str, max_edge: u32) -> Result<Vec<u8>, DocumentError> {
        let doc = open_cached(path)?;
        if doc.PageCount().unwrap_or(0) == 0 {
            return Err(DocumentError::Failed("empty pdf".to_owned()));
        }
        let page = doc
            .GetPage(0)
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        let size = page
            .Size()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if size.Width >= size.Height {
            render_with_size(path, 0, Some(max_edge), None)
        } else {
            render_with_size(path, 0, None, Some(max_edge))
        }
    }
}

// ---------------------------------------------------------------------------
// Windows Microsoft Office headless COM PDF export
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod windows_office {
    use std::path::Path;
    use std::sync::mpsc;

    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
        CoInitializeEx, CoUninitialize, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
        DISPATCH_PROPERTYPUT, DISPPARAMS, IDispatch,
    };
    use windows::Win32::System::Ole::{DISPID_PROPERTYPUT, GetActiveObject};
    use windows::Win32::System::Variant::{
        VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_ERROR, VT_I4,
        VariantClear, VariantInit,
    };
    use windows::core::{BSTR, GUID, HSTRING, Interface, PCWSTR};

    use super::{CONVERT_TIMEOUT, DocumentError, DocumentKind};

    const LOCALE_USER_DEFAULT: u32 = 0x0400;
    const MSO_AUTOMATION_SECURITY_FORCE_DISABLE: i32 = 3;
    const WD_EXPORT_FORMAT_PDF: i32 = 17;
    const WD_DO_NOT_SAVE_CHANGES: i32 = 0;
    const WD_ALERTS_NONE: i32 = 0;
    const PP_SAVE_AS_PDF: i32 = 32;
    const PP_ALERTS_NONE: i32 = 1;
    const XL_TYPE_PDF: i32 = 0;
    const XL_LANDSCAPE: i32 = 2;

    fn prog_id_for(kind: DocumentKind) -> Option<&'static str> {
        match kind {
            DocumentKind::Word => Some("Word.Application"),
            DocumentKind::Slides => Some("PowerPoint.Application"),
            DocumentKind::Workbook => Some("Excel.Application"),
            DocumentKind::Pdf => None,
        }
    }

    pub(super) fn prog_id_available(kind: DocumentKind) -> bool {
        let Some(prog_id) = prog_id_for(kind) else {
            return false;
        };
        let wide: Vec<u16> = prog_id.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { CLSIDFromProgID(PCWSTR::from_raw(wide.as_ptr())).is_ok() }
    }

    pub(super) fn export_to_pdf(
        source_path: &str,
        kind: DocumentKind,
        out_pdf: &Path,
    ) -> Result<(), DocumentError> {
        let source = dunce::simplified(Path::new(source_path))
            .to_string_lossy()
            .replace('/', "\\");
        let output = dunce::simplified(out_pdf)
            .to_string_lossy()
            .replace('/', "\\");

        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("dae-office-pdf".to_owned())
            .spawn(move || {
                let res = unsafe { run_in_sta(&source, kind, &output) };
                let _ = tx.send(res);
            })
            .map_err(|err| DocumentError::Failed(err.to_string()))?;

        match rx.recv_timeout(CONVERT_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(DocumentError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(DocumentError::Failed("office export worker exited".to_owned()))
            }
        }
    }

    struct ComApartment;
    impl ComApartment {
        unsafe fn init_sta() -> Result<Self, DocumentError> {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                if hr.is_err() {
                    return Err(DocumentError::Failed(format!("CoInitializeEx: {hr:?}")));
                }
            }
            Ok(Self)
        }
    }
    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    struct Var(VARIANT);
    impl Var {
        unsafe fn empty() -> Self {
            Self(unsafe { VariantInit() })
        }
        fn missing() -> Self {
            const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;
            let mut v = VARIANT::default();
            unsafe {
                *v.Anonymous.Anonymous = VARIANT_0_0 {
                    vt: VT_ERROR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        scode: DISP_E_PARAMNOTFOUND,
                    },
                };
            }
            Self(v)
        }
        fn bool(value: bool) -> Self {
            let mut v = VARIANT::default();
            unsafe {
                *v.Anonymous.Anonymous = VARIANT_0_0 {
                    vt: VT_BOOL,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        boolVal: windows::Win32::Foundation::VARIANT_BOOL(if value {
                            -1
                        } else {
                            0
                        }),
                    },
                };
            }
            Self(v)
        }
        fn i32(value: i32) -> Self {
            let mut v = VARIANT::default();
            unsafe {
                *v.Anonymous.Anonymous = VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: value },
                };
            }
            Self(v)
        }
        fn bstr(value: &str) -> Self {
            let b = BSTR::from(value);
            let mut v = VARIANT::default();
            unsafe {
                *v.Anonymous.Anonymous = VARIANT_0_0 {
                    vt: VT_BSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        bstrVal: std::mem::ManuallyDrop::new(b),
                    },
                };
            }
            Self(v)
        }
        fn into_raw(self) -> VARIANT {
            let me = std::mem::ManuallyDrop::new(self);
            unsafe { std::ptr::read(&me.0) }
        }
        unsafe fn into_dispatch(mut self) -> Option<Disp> {
            unsafe {
                let inner = &*self.0.Anonymous.Anonymous;
                if inner.vt == VT_DISPATCH {
                    let disp_opt = (*inner.Anonymous.pdispVal).clone();
                    let _ = VariantClear(&mut self.0);
                    return disp_opt.map(Disp);
                }
                None
            }
        }
        unsafe fn as_i32(&self) -> Option<i32> {
            unsafe {
                let inner = &*self.0.Anonymous.Anonymous;
                if inner.vt == VT_I4 {
                    Some(inner.Anonymous.lVal)
                } else {
                    None
                }
            }
        }
    }
    impl Drop for Var {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    #[derive(Clone)]
    struct Disp(IDispatch);

    impl Disp {
        unsafe fn get_id(&self, name: &str) -> Result<i32, DocumentError> {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let ptr = PCWSTR::from_raw(wide.as_ptr());
            let mut dispid = 0i32;
            unsafe {
                self.0
                    .GetIDsOfNames(&GUID::zeroed(), &ptr, 1, LOCALE_USER_DEFAULT, &mut dispid)
            }
            .map_err(|err| DocumentError::Failed(format!("{name}: {err}")))?;
            Ok(dispid)
        }

        unsafe fn get_prop(&self, name: &str) -> Result<Var, DocumentError> {
            let dispid = unsafe { self.get_id(name)? };
            let mut params = DISPPARAMS::default();
            let mut result = unsafe { Var::empty() };
            unsafe {
                self.0.Invoke(
                    dispid,
                    &GUID::zeroed(),
                    LOCALE_USER_DEFAULT,
                    DISPATCH_PROPERTYGET,
                    &mut params,
                    Some(&mut result.0),
                    None,
                    None,
                )
            }
            .map_err(|err| DocumentError::Failed(format!("get {name}: {err}")))?;
            Ok(result)
        }

        unsafe fn put_prop(&self, name: &str, value: Var) -> Result<(), DocumentError> {
            let dispid = unsafe { self.get_id(name)? };
            let mut raw = [value.into_raw()];
            let mut named = [DISPID_PROPERTYPUT];
            let mut params = DISPPARAMS {
                rgvarg: raw.as_mut_ptr(),
                rgdispidNamedArgs: named.as_mut_ptr(),
                cArgs: 1,
                cNamedArgs: 1,
            };
            let res = unsafe {
                self.0.Invoke(
                    dispid,
                    &GUID::zeroed(),
                    LOCALE_USER_DEFAULT,
                    DISPATCH_PROPERTYPUT,
                    &mut params,
                    None,
                    None,
                    None,
                )
            };
            unsafe {
                let _ = VariantClear(&mut raw[0]);
            }
            res.map_err(|err| DocumentError::Failed(format!("put {name}: {err}")))?;
            Ok(())
        }

        unsafe fn call(&self, name: &str, args: Vec<Var>) -> Result<Var, DocumentError> {
            let dispid = unsafe { self.get_id(name)? };
            // COM IDispatch expects arguments in reverse order.
            let mut raw: Vec<VARIANT> = args.into_iter().rev().map(Var::into_raw).collect();
            let mut params = DISPPARAMS {
                rgvarg: if raw.is_empty() {
                    std::ptr::null_mut()
                } else {
                    raw.as_mut_ptr()
                },
                rgdispidNamedArgs: std::ptr::null_mut(),
                cArgs: raw.len() as u32,
                cNamedArgs: 0,
            };
            let mut result = unsafe { Var::empty() };
            let res = unsafe {
                self.0.Invoke(
                    dispid,
                    &GUID::zeroed(),
                    LOCALE_USER_DEFAULT,
                    DISPATCH_METHOD,
                    &mut params,
                    Some(&mut result.0),
                    None,
                    None,
                )
            };
            for item in &mut raw {
                unsafe {
                    let _ = VariantClear(item);
                }
            }
            res.map_err(|err| classify_com_error(name, &err))?;
            Ok(result)
        }
    }

    fn classify_com_error(name: &str, err: &windows::core::Error) -> DocumentError {
        let code = err.code().0 as u32;
        let msg = err.message().to_ascii_lowercase();
        if msg.contains("password") || code == 0x800A_1520 || code == 0x800A_03EC {
            // Word's "incorrect password" error is 0x800A1520; Excel/PPT may
            // surface message text mentioning password.
            if msg.contains("password") || code == 0x800A_1520 {
                return DocumentError::Encrypted;
            }
        }
        DocumentError::Failed(format!("call {name}: {err}"))
    }

    unsafe fn clsid(prog_id: &str) -> Result<GUID, DocumentError> {
        let h = HSTRING::from(prog_id);
        unsafe { CLSIDFromProgID(&h) }
            .map_err(|err| DocumentError::Failed(format!("CLSID {prog_id}: {err}")))
    }

    unsafe fn create_app(prog_id: &str) -> Result<Disp, DocumentError> {
        let id = unsafe { clsid(prog_id)? };
        let disp: IDispatch = unsafe { CoCreateInstance(&id, None, CLSCTX_LOCAL_SERVER) }
            .map_err(|err| DocumentError::Failed(format!("create {prog_id}: {err}")))?;
        Ok(Disp(disp))
    }

    unsafe fn get_or_create_app(prog_id: &str) -> Result<(Disp, bool), DocumentError> {
        let id = unsafe { clsid(prog_id)? };
        let mut unknown = None;
        if unsafe { GetActiveObject(&id, None, &mut unknown) }.is_ok()
            && let Some(unk) = unknown
            && let Ok(disp) = unk.cast::<IDispatch>()
        {
            return Ok((Disp(disp), false));
        }
        let disp: IDispatch = unsafe { CoCreateInstance(&id, None, CLSCTX_LOCAL_SERVER) }
            .map_err(|err| DocumentError::Failed(format!("create {prog_id}: {err}")))?;
        Ok((Disp(disp), true))
    }

    unsafe fn run_in_sta(
        source: &str,
        kind: DocumentKind,
        output: &str,
    ) -> Result<(), DocumentError> {
        let _apt = unsafe { ComApartment::init_sta()? };
        match kind {
            DocumentKind::Word => unsafe { export_word(source, output) },
            DocumentKind::Slides => unsafe { export_powerpoint(source, output) },
            DocumentKind::Workbook => unsafe { export_excel(source, output) },
            DocumentKind::Pdf => Ok(()),
        }
    }

    unsafe fn export_word(source: &str, output: &str) -> Result<(), DocumentError> {
        let app = unsafe { create_app("Word.Application")? };
        unsafe {
            let _ = app.put_prop("Visible", Var::bool(false));
            let _ = app.put_prop("DisplayAlerts", Var::i32(WD_ALERTS_NONE));
            let _ = app.put_prop(
                "AutomationSecurity",
                Var::i32(MSO_AUTOMATION_SECURITY_FORCE_DISABLE),
            );
        }
        let result = (|| {
            let docs = unsafe { app.get_prop("Documents")?.into_dispatch() }
                .ok_or_else(|| DocumentError::Failed("Word.Documents missing".to_owned()))?;
            // Open(FileName, ConfirmConversions, ReadOnly, AddToRecentFiles, PasswordDocument)
            let doc = unsafe {
                docs.call(
                    "Open",
                    vec![
                        Var::bstr(source),
                        Var::bool(false),
                        Var::bool(true),
                        Var::bool(false),
                        Var::bstr("\u{1}"),
                    ],
                )?
                .into_dispatch()
            }
            .ok_or_else(|| DocumentError::Failed("Word.Open returned null".to_owned()))?;

            let export_res = unsafe {
                doc.call(
                    "SaveAs2",
                    vec![Var::bstr(output), Var::i32(WD_EXPORT_FORMAT_PDF)],
                )
            };
            unsafe {
                let _ = doc.call("Close", vec![Var::i32(WD_DO_NOT_SAVE_CHANGES)]);
            }
            drop(doc);
            drop(docs);
            export_res.map(|_| ())
        })();
        unsafe {
            let _ = app.call("Quit", vec![Var::i32(WD_DO_NOT_SAVE_CHANGES)]);
        }
        result
    }

    unsafe fn export_powerpoint(source: &str, output: &str) -> Result<(), DocumentError> {
        let (app, owns_app) = unsafe { get_or_create_app("PowerPoint.Application")? };
        let prev_alerts = if !owns_app {
            unsafe { app.get_prop("DisplayAlerts").ok().and_then(|v| v.as_i32()) }
        } else {
            None
        };
        if owns_app {
            unsafe {
                let _ = app.put_prop(
                    "AutomationSecurity",
                    Var::i32(MSO_AUTOMATION_SECURITY_FORCE_DISABLE),
                );
            }
        }
        unsafe {
            let _ = app.put_prop("DisplayAlerts", Var::i32(PP_ALERTS_NONE));
        }

        let presentations = unsafe { app.get_prop("Presentations")?.into_dispatch() }
            .ok_or_else(|| DocumentError::Failed("PowerPoint.Presentations missing".to_owned()))?;
        let result = (|| {
            // Open(FileName, ReadOnly, Untitled, WithWindow)
            let pres = unsafe {
                presentations
                    .call(
                        "Open",
                        vec![
                            Var::bstr(source),
                            Var::i32(-1), // msoTrue
                            Var::i32(0),  // msoFalse
                            Var::i32(0),  // msoFalse (headless)
                        ],
                    )?
                    .into_dispatch()
            }
            .ok_or_else(|| DocumentError::Failed("PowerPoint.Open returned null".to_owned()))?;

            let save_res =
                unsafe { pres.call("SaveAs", vec![Var::bstr(output), Var::i32(PP_SAVE_AS_PDF)]) };
            unsafe {
                let _ = pres.call("Close", vec![]);
            }
            save_res.map(|_| ())
        })();

        if let Some(prev) = prev_alerts {
            unsafe {
                let _ = app.put_prop("DisplayAlerts", Var::i32(prev));
            }
        }
        // PowerPoint is a single-instance EXE: only quit when this call launched
        // it AND no presentations remain open (so a user opening a deck mid-
        // preview never loses their window).
        let can_quit = owns_app
            && unsafe {
                presentations
                    .get_prop("Count")
                    .ok()
                    .and_then(|v| v.as_i32())
                    .unwrap_or(1)
                    == 0
            };
        drop(presentations);
        if can_quit {
            unsafe {
                let _ = app.call("Quit", vec![]);
            }
        }
        result
    }

    unsafe fn export_excel(source: &str, output: &str) -> Result<(), DocumentError> {
        let app = unsafe { create_app("Excel.Application")? };
        unsafe {
            let _ = app.put_prop("Visible", Var::bool(false));
            let _ = app.put_prop("DisplayAlerts", Var::bool(false));
            let _ = app.put_prop("ScreenUpdating", Var::bool(false));
            let _ = app.put_prop("EnableEvents", Var::bool(false));
            let _ = app.put_prop("AskToUpdateLinks", Var::bool(false));
            let _ = app.put_prop(
                "AutomationSecurity",
                Var::i32(MSO_AUTOMATION_SECURITY_FORCE_DISABLE),
            );
        }
        let result = (|| {
            let books = unsafe { app.get_prop("Workbooks")?.into_dispatch() }
                .ok_or_else(|| DocumentError::Failed("Excel.Workbooks missing".to_owned()))?;
            // Open(Filename, UpdateLinks, ReadOnly, Format, Password, WriteResPassword, IgnoreReadOnlyRecommended)
            let book = unsafe {
                books
                    .call(
                        "Open",
                        vec![
                            Var::bstr(source),
                            Var::i32(0),
                            Var::bool(true),
                            Var::missing(),
                            Var::bstr("\u{1}"),
                            Var::bstr("\u{1}"),
                            Var::bool(true),
                        ],
                    )?
                    .into_dispatch()
            }
            .ok_or_else(|| DocumentError::Failed("Excel.Open returned null".to_owned()))?;

            // Fit each worksheet horizontally to one page so wide tables remain
            // legible instead of splitting into narrow column strips.
            if let Ok(sheets_var) = unsafe { book.get_prop("Worksheets") }
                && let Some(sheets) = unsafe { sheets_var.into_dispatch() }
            {
                let count = unsafe {
                    sheets
                        .get_prop("Count")
                        .ok()
                        .and_then(|v| v.as_i32())
                        .unwrap_or(0)
                };
                for idx in 1..=count.min(32) {
                    if let Ok(sheet_var) = unsafe { sheets.call("Item", vec![Var::i32(idx)]) }
                        && let Some(sheet) = unsafe { sheet_var.into_dispatch() }
                        && let Ok(ps_var) = unsafe { sheet.get_prop("PageSetup") }
                        && let Some(ps) = unsafe { ps_var.into_dispatch() }
                    {
                        unsafe {
                            let _ = ps.put_prop("Zoom", Var::bool(false));
                            let _ = ps.put_prop("FitToPagesWide", Var::i32(1));
                            let _ = ps.put_prop("FitToPagesTall", Var::bool(false));
                            if let Ok(used_var) = sheet.get_prop("UsedRange")
                                && let Some(used) = used_var.into_dispatch()
                                && let Ok(cols_var) = used.get_prop("Columns")
                                && let Some(cols) = cols_var.into_dispatch()
                                && cols
                                    .get_prop("Count")
                                    .ok()
                                    .and_then(|v| v.as_i32())
                                    .unwrap_or(0)
                                    > 6
                            {
                                let _ = ps.put_prop("Orientation", Var::i32(XL_LANDSCAPE));
                            }
                        }
                    }
                }
            }

            let export_res = unsafe {
                book.call(
                    "ExportAsFixedFormat",
                    vec![Var::i32(XL_TYPE_PDF), Var::bstr(output)],
                )
            };
            unsafe {
                let _ = book.call("Close", vec![Var::bool(false)]);
            }
            drop(book);
            drop(books);
            export_res.map(|_| ())
        })();
        unsafe {
            let _ = app.call("Quit", vec![]);
        }
        result
    }
}

// ---------------------------------------------------------------------------
// Linux PDF rendering via poppler (pdfinfo / pdftoppm)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod linux_pdf {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::LazyLock;

    use super::{DocumentError, DocumentInfo, DocumentKind, PageSize};

    fn which(name: &str) -> Option<PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
    }

    fn pdfinfo_program() -> Option<&'static std::path::Path> {
        static BIN: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("pdfinfo"));
        BIN.as_deref()
    }

    fn pdftoppm_program() -> Option<&'static std::path::Path> {
        static BIN: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("pdftoppm"));
        BIN.as_deref()
    }

    pub(super) fn available() -> bool {
        pdfinfo_program().is_some() && pdftoppm_program().is_some()
    }

    pub(super) fn inspect(path: &str, kind: DocumentKind) -> Result<DocumentInfo, DocumentError> {
        let bin = pdfinfo_program().ok_or(DocumentError::Unavailable)?;
        let out = Command::new(bin)
            .arg(path)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
            if stderr.contains("password") || stderr.contains("encrypted") {
                return Err(DocumentError::Encrypted);
            }
            return Err(DocumentError::Failed(stderr));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut page_count = 0u32;
        let mut default_w = 595.0f32;
        let mut default_h = 842.0f32;
        let mut encrypted = false;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Pages:") {
                page_count = rest.trim().parse().unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("Encrypted:") {
                encrypted = rest.trim().starts_with("yes");
            } else if let Some(rest) = line.strip_prefix("Page size:") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() >= 3 && parts[1] == "x" {
                    if let (Ok(w), Ok(h)) = (parts[0].parse::<f32>(), parts[2].parse::<f32>())
                        && w > 0.0
                        && h > 0.0
                    {
                        default_w = w;
                        default_h = h;
                    }
                }
            }
        }
        if page_count == 0 {
            return Err(DocumentError::Failed("zero pages".to_owned()));
        }
        let limit = page_count.min(super::MAX_METADATA_PAGES) as usize;
        let page_sizes = vec![
            PageSize {
                w: default_w,
                h: default_h,
            };
            limit
        ];
        Ok(DocumentInfo {
            kind,
            pdf_path: path.to_owned(),
            page_count,
            page_sizes,
            encrypted,
        })
    }

    pub(super) fn render_page_png(
        path: &str,
        page_index: u32,
        target_width: u32,
    ) -> Result<Vec<u8>, DocumentError> {
        let bin = pdftoppm_program().ok_or(DocumentError::Unavailable)?;
        let page_num = (page_index + 1).to_string();
        let out = Command::new(bin)
            .args([
                "-png",
                "-f",
                &page_num,
                "-l",
                &page_num,
                "-scale-to-x",
                &target_width.to_string(),
                "-scale-to-y",
                "-1",
                "-singlefile",
                path,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|err| DocumentError::Failed(err.to_string()))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err(DocumentError::Failed("pdftoppm failed".to_owned()));
        }
        Ok(out.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_pdf_and_office_extensions() {
        assert_eq!(classify_document("report.PDF"), Some(DocumentKind::Pdf));
        assert_eq!(classify_document("slides.pptx"), Some(DocumentKind::Slides));
        assert_eq!(classify_document("legacy.ppt"), Some(DocumentKind::Slides));
        assert_eq!(classify_document("memo.docx"), Some(DocumentKind::Word));
        assert_eq!(classify_document("legacy.doc"), Some(DocumentKind::Word));
        assert_eq!(classify_document("sheet.xlsx"), Some(DocumentKind::Workbook));
        assert_eq!(classify_document("old.xls"), Some(DocumentKind::Workbook));
        assert_eq!(classify_document("notes.md"), None);
        assert_eq!(classify_document("photo.png"), None);
    }

    #[test]
    fn cache_key_changes_with_every_freshness_input() {
        let t1 = UNIX_EPOCH + Duration::from_secs(100);
        let t2 = UNIX_EPOCH + Duration::from_secs(101);
        let k1 = cache_key("C:/a.pptx", t1, 1000);
        assert_eq!(k1, cache_key("C:/a.pptx", t1, 1000));
        assert_ne!(k1, cache_key("C:/b.pptx", t1, 1000));
        assert_ne!(k1, cache_key("C:/a.pptx", t2, 1000));
        assert_ne!(k1, cache_key("C:/a.pptx", t1, 1001));
    }

    #[test]
    #[ignore = "set DAE_DOC_VERIFY_DIR to a directory containing deck.pptx, report.docx, sheet.xlsx and word_saveas2.pdf"]
    fn verifies_real_document_conversion_and_rendering() {
        let dir = PathBuf::from(
            std::env::var("DAE_DOC_VERIFY_DIR").expect("DAE_DOC_VERIFY_DIR required"),
        );
        let out_dir = dir.join("rendered");
        std::fs::create_dir_all(&out_dir).expect("create rendered dir");

        for (file, kind, width) in [
            ("word_saveas2.pdf", DocumentKind::Pdf, 1600u32),
            ("deck.pptx", DocumentKind::Slides, 1920u32),
            ("report.docx", DocumentKind::Word, 1600u32),
            ("sheet.xlsx", DocumentKind::Workbook, 1600u32),
        ] {
            let src = dir.join(file);
            let src_str = src.to_string_lossy().into_owned();
            let started = std::time::Instant::now();
            let pdf = convert_office_to_pdf(&src_str, kind, || false)
                .unwrap_or_else(|err| panic!("convert failed for {file}: {err}"));
            let pdf_str = pdf.to_string_lossy().into_owned();
            let info = inspect_pdf(&pdf_str, kind)
                .unwrap_or_else(|err| panic!("inspect failed for {file}: {err}"));
            assert!(info.page_count >= 1, "{file} should have at least 1 page");
            println!(
                "{file}: converted+inspected in {:.2}s, pages={}, sizes={:?}, pdf={}",
                started.elapsed().as_secs_f64(),
                info.page_count,
                info.page_sizes,
                pdf_str
            );
            for page in 0..info.page_count {
                let t_page = std::time::Instant::now();
                let png = render_pdf_page_png(&pdf_str, page, width)
                    .unwrap_or_else(|err| panic!("render page {page} failed for {file}: {err}"));
                assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{file} page {page} is not PNG");
                let out_path = out_dir.join(format!("{file}.p{page}.png"));
                std::fs::write(&out_path, &png).expect("write rendered png");
                println!(
                    "  page {page}: {} bytes in {:.2}s -> {}",
                    png.len(),
                    t_page.elapsed().as_secs_f64(),
                    out_path.display()
                );
            }
        }
    }
}
