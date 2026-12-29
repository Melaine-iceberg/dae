//! The preview pane's state.
//!
//! One controller per window. `open()` reads the entry's metadata and, when the
//! extension calls for it, a bounded text peek and media tags. The work runs on
//! the shared Tokio runtime and is applied back on the Qt thread; a newer
//! `open()` bumps a generation so a slow file cannot overwrite the current one.
//!
//! `preload()` is the speculative half: the shell hands it the rows around the
//! selection, and it fills the same snapshot cache on a dedicated low-priority
//! runtime, so arrowing through a folder finds the next preview already read.
//! A newer selection bumps the preload epoch and the tasks that have not
//! started their content reads drop themselves.
//!
//! Thumbnails are not decoded here: `PreviewPanel.qml` asks the
//! `thumbnail://` image provider for the bytes, which keeps decoding off the
//! GUI thread and behind its own cache.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use qtbridge::{QmlElement, QmlObject, qobject};
use dae_core::fs::archive_view::{self, ArchivePreview};
use dae_core::fs::font_meta::{self, FontPreviewInfo};
use dae_core::fs::media_meta;
use dae_core::fs::structured_preview;
use dae_core::fs::url::Scheme;
use dae_core::fs::vfs;
use dae_core::fs::{document, office, preview, service};
use dae_core::types::{EntryKind, FileProperties, display_name_from_path};
use serde::Serialize;

use crate::errors;
use crate::format;
use crate::markdown_model;
use crate::model;
use crate::office_markup;
use crate::preview_markup::{self, MarkdownBlock, SourceKind};
use crate::runtime;

const PREVIEW_READ_BYTES: u32 = 64 * 1024;
/// Bounded entry list for archive previews: enough to inspect a project tree
/// without turning a huge tarball into a DOM/QML layout spike.
const PREVIEW_ARCHIVE_ENTRIES: usize = 200;
/// Neighbor speculation skips sequential/external archives larger than this so
/// hovering next to a multi-GB `.tar.gz`/`.rar`/`.iso` does not trigger a full
/// background decompress or subprocess scan before the user actually selects it.
const PRELOAD_SEQUENTIAL_ARCHIVE_MAX_BYTES: u64 = 32 * 1024 * 1024;
/// The whole OOXML container has to be read before any part can be opened, so
/// this is the pane's one large read. The core refuses anything above it.
const PREVIEW_OFFICE_BYTES: u32 = 48 * 1024 * 1024;
/// Maximum local image size loaded directly via `file://` for native
/// resolution and vector SVG sharpness. Larger files stay on the bounded
/// `image://thumbnail/?preview=1` path.
const MAX_DIRECT_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Message shown for password-protected PDF or Office documents.
const ENCRYPTED_DOCUMENT_MESSAGE: &str = "This document is password-protected.";
/// A `.doc`/`.xls`/`.ppt` is an OLE compound file, not a ZIP: reading it needs
/// a converter, so the pane says what to do instead of staying blank.
const LEGACY_OFFICE_MESSAGE: &str =
    "Legacy Office formats cannot be previewed. Save a .docx, .xlsx or .pptx copy first.";
/// OpenDocument and the Apple iWork bundles: known, not parsed.
const UNSUPPORTED_OFFICE_MESSAGE: &str = "This document format has no preview yet.";

#[cxx::bridge]
pub mod ffi {
    unsafe extern "C++" {
        include!("image_provider.h");
        #[namespace = "dae_qt"]
        #[rust_name = "register_thumbnail_provider"]
        fn dae_qt_register_thumbnail_provider_ptr(engine_ptr: usize);
    }
}

/// Registers the `thumbnail://` and `fileicon://` providers before the QML
/// root is loaded.
pub fn register_image_providers(engine_ptr: usize) {
    ffi::register_thumbnail_provider(engine_ptr);
    crate::icons::register_provider(engine_ptr);
}

/// Whether the pane should give this file an image slot: formats Qt decodes
/// itself, plus the ones the desktop can produce (PDF, video, HEIC) — the
/// desktop set only for local files, because a producer needs the file on
/// this disk. Remote rows still get the formats the in-process decoders
/// read, pulled bounded through `fs::thumbnails::fetch_remote`.
fn has_thumbnail(path: &str) -> bool {
    if vfs::is_local_path(path) {
        preview::is_thumbnail_path(path) || dae_core::fs::thumbnails::is_supported_path(path)
    } else {
        preview::is_thumbnail_path(path)
    }
}

#[derive(Clone, Default)]
struct Snapshot {
    name: String,
    is_directory: bool,
    size_text: String,
    modified_text: String,
    kind_text: String,
    child_count: i32,
    child_names: Vec<String>,
    content: String,
    content_html: String,
    markdown_blocks: Arc<Vec<MarkdownBlock>>,
    source_kind: SourceKind,
    source_path: String,
    dark: bool,
    truncated: bool,
    has_text: bool,
    has_thumbnail: bool,
    thumbnail_revision: String,
    image_url: String,
    image_is_vector: bool,
    image_native_width: i32,
    image_native_height: i32,
    has_document: bool,
    document_pdf_path: String,
    document_kind: String,
    document_page_count: i32,
    document_page_sizes_json: String,
    document_revision: String,
    document_error: String,
    needs_document_conversion: bool,
    media_text: String,
    media_kind: String,
    media_url: String,
    office: Option<office::OfficePreview>,
    office_html: String,
    office_format: String,
    office_truncated: bool,
    office_error: String,
    has_archive: bool,
    archive_format: String,
    archive_folder_count: i32,
    archive_file_count: i32,
    archive_total_text: String,
    archive_encrypted: bool,
    archive_browsable: bool,
    archive_truncated: bool,
    archive_error: String,
    archive_entries_json: String,
    structured_kind: String,
    structured_json: String,
    has_font: bool,
    font_url: String,
    font_info_json: String,
    extension_preview_kind: String,
    extension_preview_text: String,
    extension_preview_provider: String,
    extension_preview_truncated: bool,
    can_edit: bool,
    remote: bool,
}

/// How many snapshots the cache keeps. Each holds at most a 64 KiB peek plus
/// its rendered HTML and an Office body, so the ceiling is a few tens of MB
/// even for a folder of large documents — and arrowing back and forth stays
/// inside it.
const SNAPSHOT_CACHE_ENTRIES: usize = 16;
/// How many neighbours one `preload()` call may queue. The shell sends the
/// next two rows and the previous one; the cap keeps a longer list from
/// turning speculation into a directory walk.
const PRELOAD_NEIGHBORS: usize = 3;

/// Snapshots by path, dated by the same mtime-size revision the thumbnail URL
/// carries. A hit means the file has not changed since the read, so the pane
/// can skip the content reads entirely; a file edited on disk misses and is
/// read again. FIFO eviction: the oldest speculation is the least likely to
/// be reached next.
struct SnapshotCache {
    entries: HashMap<String, (String, Snapshot)>,
    order: VecDeque<String>,
}

fn snapshot_cache() -> &'static Mutex<SnapshotCache> {
    static CACHE: OnceLock<Mutex<SnapshotCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(SnapshotCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

fn cache_get(path: &str, revision: &str) -> Option<Snapshot> {
    let cache = snapshot_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache
        .entries
        .get(path)
        .filter(|(cached, _)| cached == revision)
        .map(|(_, snapshot)| snapshot.clone())
}

fn cache_insert(path: &str, revision: &str, snapshot: &Snapshot) {
    let mut cache = snapshot_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if !cache.entries.contains_key(path) {
        if cache.entries.len() >= SNAPSHOT_CACHE_ENTRIES
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.entries.remove(&oldest);
        }
        cache.order.push_back(path.to_owned());
    }
    cache
        .entries
        .insert(path.to_owned(), (revision.to_owned(), snapshot.clone()));
}

fn cache_remove(path: &str) {
    let mut cache = snapshot_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.entries.remove(path);
    cache.order.retain(|item| item != path);
}

fn cache_update_document(
    path: &str,
    revision: &str,
    info: &document::DocumentInfo,
    page_sizes_json: &str,
) {
    let mut cache = snapshot_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some((cached_rev, snapshot)) = cache.entries.get_mut(path)
        && cached_rev == revision
    {
        snapshot.has_document = true;
        snapshot.document_pdf_path = info.pdf_path.clone();
        snapshot.document_kind = info.kind.as_str().to_owned();
        snapshot.document_page_count = info.page_count.min(i32::MAX as u32) as i32;
        snapshot.document_page_sizes_json = page_sizes_json.to_owned();
        snapshot.document_revision = revision.to_owned();
        snapshot.document_error.clear();
        snapshot.needs_document_conversion = false;
    }
}

/// The freshness stamp of a snapshot: the same pair the thumbnail provider
/// versions its URL with, so text and image agree on what "changed" means.
fn revision_of(properties: &FileProperties) -> String {
    format!(
        "{}-{}",
        properties.modified_at.unwrap_or(0),
        properties.size.unwrap_or(0)
    )
}

macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(fn $setter(&mut self, value: $ty) {
            self.$field = value;
            self.$notify();
        })*
    };
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod preview_impl {
    use super::*;

    #[derive(Default)]
    pub struct PreviewController {
        path: String,
        name: String,
        is_directory: bool,
        size_text: String,
        modified_text: String,
        kind_text: String,
        child_count: i32,
        child_names: Vec<String>,
        content: String,
        content_html: String,
        is_markdown: bool,
        markdown_revision: i32,
        truncated: bool,
        has_text: bool,
        has_thumbnail: bool,
        thumbnail_revision: String,
        image_url: String,
        image_is_vector: bool,
        image_native_width: i32,
        image_native_height: i32,
        has_document: bool,
        document_loading: bool,
        document_pdf_path: String,
        document_kind: String,
        document_page_count: i32,
        document_page_sizes_json: String,
        document_revision: String,
        document_error: String,
        defer_document_conversion: bool,
        media_text: String,
        media_kind: String,
        media_url: String,
        has_office: bool,
        office_html: String,
        office_format: String,
        office_truncated: bool,
        office_error: String,
        has_archive: bool,
        archive_format: String,
        archive_folder_count: i32,
        archive_file_count: i32,
        archive_total_text: String,
        archive_encrypted: bool,
        archive_browsable: bool,
        archive_truncated: bool,
        archive_error: String,
        archive_entries_json: String,
        structured_kind: String,
        structured_json: String,
        has_font: bool,
        font_url: String,
        font_info_json: String,
        extension_preview_kind: String,
        extension_preview_text: String,
        extension_preview_provider: String,
        extension_preview_truncated: bool,
        can_edit: bool,
        edit_content: String,
        edit_loading: bool,
        edit_saving: bool,
        edit_error: String,
        loading: bool,
        error: String,
        remote: bool,
        generation: u64,
        /// Cancellation scope for interactive preview `open()` reads.
        open_scope: dae_core::scheduler::TaskScope,
        /// Cancellation scope for speculative neighbor `preload()` tasks.
        preload_scope: dae_core::scheduler::TaskScope,
        /// Cancellation scope for background Office-to-PDF conversion jobs so rapid
        /// selection changes cancel queued exports before launching Office.
        doc_scope: dae_core::scheduler::TaskScope,
        source_text: String,
        source_kind: SourceKind,
        source_path: String,
        /// The extracted document behind `office_html`, kept so a theme switch can
        /// re-render without opening the container again.
        source_office: Option<office::OfficePreview>,
        dark: bool,
    }


    impl PreviewController {
        qproperty!("path", Member = path, Notify = path_changed);
        qproperty!("name", Member = name, Notify = name_changed);
        qproperty!("isDirectory", Member = is_directory, Notify = is_directory_changed);
        qproperty!("sizeText", Member = size_text, Notify = size_text_changed);
        qproperty!("modifiedText", Member = modified_text, Notify = modified_text_changed);
        qproperty!("kindText", Member = kind_text, Notify = kind_text_changed);
        qproperty!("childCount", Member = child_count, Notify = child_count_changed);
        qproperty!("childNames", Member = child_names, Notify = child_names_changed);
        qproperty!("content", Member = content, Notify = content_changed);
        qproperty!("contentHtml", Member = content_html, Notify = content_html_changed);
        qproperty!("isMarkdown", Member = is_markdown, Notify = is_markdown_changed);
        qproperty!("markdownRevision", Member = markdown_revision, Notify = markdown_revision_changed);
        qproperty!("truncated", Member = truncated, Notify = truncated_changed);
        qproperty!("hasText", Member = has_text, Notify = has_text_changed);
        qproperty!("hasThumbnail", Member = has_thumbnail, Notify = has_thumbnail_changed);
        qproperty!("thumbnailRevision", Member = thumbnail_revision, Notify = thumbnail_revision_changed);
        qproperty!("imageUrl", Member = image_url, Notify = image_url_changed);
        qproperty!("imageIsVector", Member = image_is_vector, Notify = image_is_vector_changed);
        qproperty!("imageNativeWidth", Member = image_native_width, Notify = image_native_width_changed);
        qproperty!("imageNativeHeight", Member = image_native_height, Notify = image_native_height_changed);
        qproperty!("hasDocument", Member = has_document, Notify = has_document_changed);
        qproperty!("documentLoading", Member = document_loading, Notify = document_loading_changed);
        qproperty!("documentPdfPath", Member = document_pdf_path, Notify = document_pdf_path_changed);
        qproperty!("documentKind", Member = document_kind, Notify = document_kind_changed);
        qproperty!("documentPageCount", Member = document_page_count, Notify = document_page_count_changed);
        qproperty!("documentPageSizesJson", Member = document_page_sizes_json, Notify = document_page_sizes_json_changed);
        qproperty!("documentRevision", Member = document_revision, Notify = document_revision_changed);
        qproperty!("documentError", Member = document_error, Notify = document_error_changed);
        qproperty!("deferDocumentConversion", Member = defer_document_conversion, Notify = defer_document_conversion_changed);
        qproperty!("mediaText", Member = media_text, Notify = media_text_changed);
        qproperty!("mediaKind", Member = media_kind, Notify = media_kind_changed);
        qproperty!("mediaUrl", Member = media_url, Notify = media_url_changed);
        qproperty!("hasOffice", Member = has_office, Notify = has_office_changed);
        qproperty!("officeHtml", Member = office_html, Notify = office_html_changed);
        qproperty!("officeFormat", Member = office_format, Notify = office_format_changed);
        qproperty!("officeTruncated", Member = office_truncated, Notify = office_truncated_changed);
        qproperty!("officeError", Member = office_error, Notify = office_error_changed);
        qproperty!("hasArchive", Member = has_archive, Notify = has_archive_changed);
        qproperty!("archiveFormat", Member = archive_format, Notify = archive_format_changed);
        qproperty!("archiveFolderCount", Member = archive_folder_count, Notify = archive_folder_count_changed);
        qproperty!("archiveFileCount", Member = archive_file_count, Notify = archive_file_count_changed);
        qproperty!("archiveTotalText", Member = archive_total_text, Notify = archive_total_text_changed);
        qproperty!("archiveEncrypted", Member = archive_encrypted, Notify = archive_encrypted_changed);
        qproperty!("archiveBrowsable", Member = archive_browsable, Notify = archive_browsable_changed);
        qproperty!("archiveTruncated", Member = archive_truncated, Notify = archive_truncated_changed);
        qproperty!("archiveError", Member = archive_error, Notify = archive_error_changed);
        qproperty!("archiveEntriesJson", Member = archive_entries_json, Notify = archive_entries_json_changed);
        qproperty!("structuredKind", Member = structured_kind, Notify = structured_kind_changed);
        qproperty!("structuredJson", Member = structured_json, Notify = structured_json_changed);
        qproperty!("hasFont", Member = has_font, Notify = has_font_changed);
        qproperty!("fontUrl", Member = font_url, Notify = font_url_changed);
        qproperty!("fontInfoJson", Member = font_info_json, Notify = font_info_json_changed);
        qproperty!("extensionPreviewKind", Member = extension_preview_kind, Notify = extension_preview_kind_changed);
        qproperty!("extensionPreviewText", Member = extension_preview_text, Notify = extension_preview_text_changed);
        qproperty!("extensionPreviewProvider", Member = extension_preview_provider, Notify = extension_preview_provider_changed);
        qproperty!("extensionPreviewTruncated", Member = extension_preview_truncated, Notify = extension_preview_truncated_changed);
        qproperty!("canEdit", Member = can_edit, Notify = can_edit_changed);
        qproperty!("editContent", Member = edit_content, Notify = edit_content_changed);
        qproperty!("editLoading", Member = edit_loading, Notify = edit_loading_changed);
        qproperty!("editSaving", Member = edit_saving, Notify = edit_saving_changed);
        qproperty!("editError", Member = edit_error, Notify = edit_error_changed);
        qproperty!("loading", Member = loading, Notify = loading_changed);
        qproperty!("error", Member = error, Notify = error_changed);
        qproperty!("remote", Member = remote, Notify = remote_changed);

        #[qsignal]
        fn path_changed(&mut self);
        #[qsignal]
        fn name_changed(&mut self);
        #[qsignal]
        fn is_directory_changed(&mut self);
        #[qsignal]
        fn size_text_changed(&mut self);
        #[qsignal]
        fn modified_text_changed(&mut self);
        #[qsignal]
        fn kind_text_changed(&mut self);
        #[qsignal]
        fn child_count_changed(&mut self);
        #[qsignal]
        fn child_names_changed(&mut self);
        #[qsignal]
        fn content_changed(&mut self);
        #[qsignal]
        fn content_html_changed(&mut self);
        #[qsignal]
        fn is_markdown_changed(&mut self);
        #[qsignal]
        fn markdown_revision_changed(&mut self);
        #[qsignal]
        fn truncated_changed(&mut self);
        #[qsignal]
        fn has_text_changed(&mut self);
        #[qsignal]
        fn has_thumbnail_changed(&mut self);
        #[qsignal]
        fn thumbnail_revision_changed(&mut self);
        #[qsignal]
        fn image_url_changed(&mut self);
        #[qsignal]
        fn image_is_vector_changed(&mut self);
        #[qsignal]
        fn image_native_width_changed(&mut self);
        #[qsignal]
        fn image_native_height_changed(&mut self);
        #[qsignal]
        fn has_document_changed(&mut self);
        #[qsignal]
        fn document_loading_changed(&mut self);
        #[qsignal]
        fn document_pdf_path_changed(&mut self);
        #[qsignal]
        fn document_kind_changed(&mut self);
        #[qsignal]
        fn document_page_count_changed(&mut self);
        #[qsignal]
        fn document_page_sizes_json_changed(&mut self);
        #[qsignal]
        fn document_revision_changed(&mut self);
        #[qsignal]
        fn document_error_changed(&mut self);
        #[qsignal]
        fn defer_document_conversion_changed(&mut self);
        #[qsignal]
        fn media_text_changed(&mut self);
        #[qsignal]
        fn media_kind_changed(&mut self);
        #[qsignal]
        fn media_url_changed(&mut self);
        #[qsignal]
        fn has_office_changed(&mut self);
        #[qsignal]
        fn office_html_changed(&mut self);
        #[qsignal]
        fn office_format_changed(&mut self);
        #[qsignal]
        fn office_truncated_changed(&mut self);
        #[qsignal]
        fn office_error_changed(&mut self);
        #[qsignal]
        fn has_archive_changed(&mut self);
        #[qsignal]
        fn archive_format_changed(&mut self);
        #[qsignal]
        fn archive_folder_count_changed(&mut self);
        #[qsignal]
        fn archive_file_count_changed(&mut self);
        #[qsignal]
        fn archive_total_text_changed(&mut self);
        #[qsignal]
        fn archive_encrypted_changed(&mut self);
        #[qsignal]
        fn archive_browsable_changed(&mut self);
        #[qsignal]
        fn archive_truncated_changed(&mut self);
        #[qsignal]
        fn archive_error_changed(&mut self);
        #[qsignal]
        fn archive_entries_json_changed(&mut self);
        #[qsignal]
        fn structured_kind_changed(&mut self);
        #[qsignal]
        fn structured_json_changed(&mut self);
        #[qsignal]
        fn has_font_changed(&mut self);
        #[qsignal]
        fn font_url_changed(&mut self);
        #[qsignal]
        fn font_info_json_changed(&mut self);
        #[qsignal]
        fn extension_preview_kind_changed(&mut self);
        #[qsignal]
        fn extension_preview_text_changed(&mut self);
        #[qsignal]
        fn extension_preview_provider_changed(&mut self);
        #[qsignal]
        fn extension_preview_truncated_changed(&mut self);
        #[qsignal]
        fn can_edit_changed(&mut self);
        #[qsignal]
        fn edit_content_changed(&mut self);
        #[qsignal]
        fn edit_loading_changed(&mut self);
        #[qsignal]
        fn edit_saving_changed(&mut self);
        #[qsignal]
        fn edit_error_changed(&mut self);
        #[qsignal]
        fn edit_saved(&mut self, ok: bool, message: String);
        #[qsignal]
        fn loading_changed(&mut self);
        #[qsignal]
        fn error_changed(&mut self);
        #[qsignal]
        fn remote_changed(&mut self);

        notifying_setters! {
            set_path(String) => path, path_changed;
            set_name(String) => name, name_changed;
            set_is_directory(bool) => is_directory, is_directory_changed;
            set_size_text(String) => size_text, size_text_changed;
            set_modified_text(String) => modified_text, modified_text_changed;
            set_kind_text(String) => kind_text, kind_text_changed;
            set_child_count(i32) => child_count, child_count_changed;
            set_child_names(Vec<String>) => child_names, child_names_changed;
            set_content(String) => content, content_changed;
            set_content_html(String) => content_html, content_html_changed;
            set_is_markdown(bool) => is_markdown, is_markdown_changed;
            set_markdown_revision(i32) => markdown_revision, markdown_revision_changed;
            set_truncated(bool) => truncated, truncated_changed;
            set_has_text(bool) => has_text, has_text_changed;
            set_has_thumbnail(bool) => has_thumbnail, has_thumbnail_changed;
            set_thumbnail_revision(String) => thumbnail_revision, thumbnail_revision_changed;
            set_image_url(String) => image_url, image_url_changed;
            set_image_is_vector(bool) => image_is_vector, image_is_vector_changed;
            set_image_native_width(i32) => image_native_width, image_native_width_changed;
            set_image_native_height(i32) => image_native_height, image_native_height_changed;
            set_has_document(bool) => has_document, has_document_changed;
            set_document_loading(bool) => document_loading, document_loading_changed;
            set_document_pdf_path(String) => document_pdf_path, document_pdf_path_changed;
            set_document_kind(String) => document_kind, document_kind_changed;
            set_document_page_count(i32) => document_page_count, document_page_count_changed;
            set_document_page_sizes_json(String) => document_page_sizes_json, document_page_sizes_json_changed;
            set_document_revision(String) => document_revision, document_revision_changed;
            set_document_error(String) => document_error, document_error_changed;
            set_media_text(String) => media_text, media_text_changed;
            set_media_kind(String) => media_kind, media_kind_changed;
            set_media_url(String) => media_url, media_url_changed;
            set_has_office(bool) => has_office, has_office_changed;
            set_office_html(String) => office_html, office_html_changed;
            set_office_format(String) => office_format, office_format_changed;
            set_office_truncated(bool) => office_truncated, office_truncated_changed;
            set_office_error(String) => office_error, office_error_changed;
            set_has_archive(bool) => has_archive, has_archive_changed;
            set_archive_format(String) => archive_format, archive_format_changed;
            set_archive_folder_count(i32) => archive_folder_count, archive_folder_count_changed;
            set_archive_file_count(i32) => archive_file_count, archive_file_count_changed;
            set_archive_total_text(String) => archive_total_text, archive_total_text_changed;
            set_archive_encrypted(bool) => archive_encrypted, archive_encrypted_changed;
            set_archive_browsable(bool) => archive_browsable, archive_browsable_changed;
            set_archive_truncated(bool) => archive_truncated, archive_truncated_changed;
            set_archive_error(String) => archive_error, archive_error_changed;
            set_archive_entries_json(String) => archive_entries_json, archive_entries_json_changed;
            set_structured_kind(String) => structured_kind, structured_kind_changed;
            set_structured_json(String) => structured_json, structured_json_changed;
            set_has_font(bool) => has_font, has_font_changed;
            set_font_url(String) => font_url, font_url_changed;
            set_font_info_json(String) => font_info_json, font_info_json_changed;
            set_extension_preview_kind(String) => extension_preview_kind, extension_preview_kind_changed;
            set_extension_preview_text(String) => extension_preview_text, extension_preview_text_changed;
            set_extension_preview_provider(String) => extension_preview_provider, extension_preview_provider_changed;
            set_extension_preview_truncated(bool) => extension_preview_truncated, extension_preview_truncated_changed;
            set_can_edit(bool) => can_edit, can_edit_changed;
            set_edit_content(String) => edit_content, edit_content_changed;
            set_edit_loading(bool) => edit_loading, edit_loading_changed;
            set_edit_saving(bool) => edit_saving, edit_saving_changed;
            set_edit_error(String) => edit_error, edit_error_changed;
            set_loading(bool) => loading, loading_changed;
            set_error(String) => error, error_changed;
            set_remote(bool) => remote, remote_changed;
        }


        #[qslot]

        fn open(&mut self, path: String) {
            let path = path.to_string();
            let generation = self.generation.wrapping_add(1);
            self.generation = generation;
            // The selection moved: cancel stale open, speculation, and doc conversions.
            let cancel = self.open_scope.reset();
            self.preload_scope.reset();
            self.doc_scope.reset();

            // The previous snapshot stays on screen until the new one is ready.
            // Clearing it here collapsed the pane to a placeholder for every
            // selection, so moving through a folder flashed the whole preview.
            // `apply` swaps every field in one batch instead.
            self.set_error(String::new());
            self.set_loading(true);

            let dark = self.dark;
            let thread = self.get_thread_handle();
            runtime::spawn_in_lane(
                dae_core::scheduler::TaskLane::Preview,
                dae_core::scheduler::Priority::High,
                cancel.clone(),
                async move {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let result = load_snapshot(&path, dark, &cancel).await;
                    if cancel.is_cancelled() {
                        return;
                    }
                    thread.invoke_mut(move |preview| preview.apply(generation, path, result));
                },
            );
        }

        #[qslot]

        fn preload(&mut self, paths: Vec<String>) {
            let cancel = self.preload_scope.reset();
            let dark = self.dark;
            for path in paths.into_iter().take(PRELOAD_NEIGHBORS) {
                // A remote read's latency is unpredictable, and one stuck SFTP
                // request would hold the single preload lane for every local
                // neighbour behind it. Speculation stays on local disk.
                if !vfs::is_local_path(&path) {
                    continue;
                }
                let task_cancel = cancel.child();
                runtime::spawn_in_lane(
                    dae_core::scheduler::TaskLane::PreviewPreload,
                    dae_core::scheduler::Priority::Low,
                    task_cancel.clone(),
                    async move {
                        if task_cancel.is_cancelled() {
                            return;
                        }
                        let Ok(properties) = service::get_file_properties(path.clone()).await
                        else {
                            return;
                        };
                        // The stat is the cheap half; the content reads are what a
                        // moved-on selection must not pay for. Also skip large
                        // sequential/external archives during neighbor speculation.
                        if task_cancel.is_cancelled() || should_skip_preload(&properties) {
                            return;
                        }
                        snapshot_cached(properties, &path, dark, &task_cancel).await;
                    },
                );
            }
        }

        #[qslot]

        fn clear(&mut self) {
            let generation = self.generation.wrapping_add(1);
            self.generation = generation;
            self.open_scope.cancel();
            self.preload_scope.cancel();
            self.doc_scope.cancel();

            self.set_path(String::new());
            self.set_name(String::new());
            self.set_is_directory(false);
            self.set_size_text(String::new());
            self.set_modified_text(String::new());
            self.set_kind_text(String::new());
            self.set_child_count(0);
            self.set_child_names(Vec::new());
            self.set_content(String::new());
            self.set_content_html(String::new());
            self.set_is_markdown(false);
            self.set_markdown_revision(0);
            self.set_truncated(false);
            self.set_has_text(false);
            self.set_has_thumbnail(false);
            self.set_thumbnail_revision(String::new());
            self.set_image_url(String::new());
            self.set_image_is_vector(false);
            self.set_image_native_width(0);
            self.set_image_native_height(0);
            self.set_has_document(false);
            self.set_document_loading(false);
            self.set_document_pdf_path(String::new());
            self.set_document_kind(String::new());
            self.set_document_page_count(0);
            self.set_document_page_sizes_json(String::new());
            self.set_document_revision(String::new());
            self.set_document_error(String::new());
            self.set_media_text(String::new());
            self.set_media_kind(String::new());
            self.set_media_url(String::new());
            self.set_has_office(false);
            self.set_office_html(String::new());
            self.set_office_format(String::new());
            self.set_office_truncated(false);
            self.set_office_error(String::new());
            self.set_has_archive(false);
            self.set_archive_format(String::new());
            self.set_archive_folder_count(0);
            self.set_archive_file_count(0);
            self.set_archive_total_text(String::new());
            self.set_archive_encrypted(false);
            self.set_archive_browsable(false);
            self.set_archive_truncated(false);
            self.set_archive_error(String::new());
            self.set_archive_entries_json(String::new());
            self.set_structured_kind(String::new());
            self.set_structured_json(String::new());
            self.set_has_font(false);
            self.set_font_url(String::new());
            self.set_font_info_json(String::new());
            self.set_extension_preview_kind(String::new());
            self.set_extension_preview_text(String::new());
            self.set_extension_preview_provider(String::new());
            self.set_extension_preview_truncated(false);
            self.set_can_edit(false);
            self.set_edit_content(String::new());
            self.set_edit_loading(false);
            self.set_edit_saving(false);
            self.set_edit_error(String::new());
            self.set_loading(false);
            self.set_error(String::new());
            self.set_remote(false);
            self.source_text.clear();
            self.source_kind = SourceKind::Plain;
            self.source_path.clear();
            self.source_office = None;
        }

        fn apply(
            &mut self,
            generation: u64,
            path: String,
            result: Result<Snapshot, String>,
        ) {
            if self.generation != generation {
                return;
            }

            match result {
                Ok(snapshot) => {
                    let is_markdown = snapshot.source_kind.is_markdown();
                    let (html, markdown_revision) = if is_markdown {
                        let blocks = if snapshot.dark == self.dark {
                            Arc::clone(&snapshot.markdown_blocks)
                        } else {
                            Arc::new(preview_markup::render_markdown_blocks(
                                &snapshot.content,
                                &snapshot.source_path,
                                self.dark,
                            ))
                        };
                        (String::new(), markdown_model::publish(blocks))
                    } else {
                        let html = if snapshot.dark == self.dark {
                            snapshot.content_html.clone()
                        } else {
                            preview_markup::render(
                                &snapshot.content,
                                &snapshot.source_path,
                                &snapshot.source_kind,
                                self.dark,
                            )
                        };
                        (html, 0)
                    };
                    let office_html = match (&snapshot.office, snapshot.dark == self.dark) {
                        (Some(preview), false) => office_markup::render(preview, self.dark),
                        _ => snapshot.office_html.clone(),
                    };
                    let has_office = snapshot.office.is_some();
                    // Verify a cached converted PDF is still on disk before
                    // binding the page renderer to it.
                    let cached_doc_valid = snapshot.has_document
                        && !snapshot.document_pdf_path.is_empty()
                        && std::path::Path::new(&snapshot.document_pdf_path).is_file();
                    let needs_conversion = !snapshot.is_directory
                        && !cached_doc_valid
                        && (snapshot.needs_document_conversion
                            || (snapshot.has_document
                                && !snapshot.document_pdf_path.is_empty()
                                && snapshot.document_kind != "pdf"));
                    let start_conversion = needs_conversion && !self.defer_document_conversion;
                    self.set_path(path.to_owned());
                    self.set_name(snapshot.name.to_owned());
                    self.set_is_directory(snapshot.is_directory);
                    self.set_size_text(snapshot.size_text.to_owned());
                    self.set_modified_text(snapshot.modified_text.to_owned());
                    self.set_kind_text(snapshot.kind_text.to_owned());
                    self.set_child_count(snapshot.child_count);
                    self.set_child_names(snapshot.child_names);
                    self.set_content(snapshot.content.to_owned());
                    self.set_content_html(html.to_owned());
                    self.set_is_markdown(is_markdown);
                    self.set_markdown_revision(markdown_revision);
                    self.set_truncated(snapshot.truncated);
                    self.set_has_text(snapshot.has_text);
                    self.set_has_thumbnail(snapshot.has_thumbnail);
                    self.set_thumbnail_revision(snapshot.thumbnail_revision.to_owned());
                    self.set_image_url(snapshot.image_url.to_owned());
                    self.set_image_is_vector(snapshot.image_is_vector);
                    self.set_image_native_width(snapshot.image_native_width);
                    self.set_image_native_height(snapshot.image_native_height);
                    self.set_has_document(cached_doc_valid);
                    self.set_document_loading(start_conversion);
                    self.set_document_pdf_path(if cached_doc_valid {
                        snapshot.document_pdf_path.to_owned()
                    } else {
                        String::new()
                    });
                    self.set_document_kind(snapshot.document_kind.to_owned());
                    self.set_document_page_count(if cached_doc_valid {
                        snapshot.document_page_count
                    } else {
                        0
                    });
                    self.set_document_page_sizes_json(if cached_doc_valid {
                        snapshot.document_page_sizes_json.to_owned()
                    } else {
                        String::new()
                    });
                    self.set_document_revision(if cached_doc_valid {
                        snapshot.document_revision.to_owned()
                    } else {
                        String::new()
                    });
                    self.set_document_error(if cached_doc_valid {
                        String::new()
                    } else {
                        snapshot.document_error.to_owned()
                    });
                    self.set_media_text(snapshot.media_text.to_owned());
                    self.set_media_kind(snapshot.media_kind.to_owned());
                    self.set_media_url(snapshot.media_url.to_owned());
                    self.set_has_office(has_office);
                    self.set_office_html(office_html.to_owned());
                    self.set_office_format(snapshot.office_format.to_owned());
                    self.set_office_truncated(snapshot.office_truncated);
                    self.set_office_error(snapshot.office_error.to_owned());
                    self.set_has_archive(snapshot.has_archive);
                    self.set_archive_format(snapshot.archive_format.to_owned());
                    self.set_archive_folder_count(snapshot.archive_folder_count);
                    self.set_archive_file_count(snapshot.archive_file_count);
                    self.set_archive_total_text(snapshot.archive_total_text.to_owned());
                    self.set_archive_encrypted(snapshot.archive_encrypted);
                    self.set_archive_browsable(snapshot.archive_browsable);
                    self.set_archive_truncated(snapshot.archive_truncated);
                    self.set_archive_error(snapshot.archive_error.to_owned());
                    self.set_archive_entries_json(snapshot.archive_entries_json.to_owned());
                    self.set_structured_kind(snapshot.structured_kind.to_owned());
                    self.set_structured_json(snapshot.structured_json.to_owned());
                    self.set_has_font(snapshot.has_font);
                    self.set_font_url(snapshot.font_url.to_owned());
                    self.set_font_info_json(snapshot.font_info_json.to_owned());
                    self.set_extension_preview_kind(snapshot.extension_preview_kind.to_owned());
                    self.set_extension_preview_text(snapshot.extension_preview_text.to_owned());
                    self.set_extension_preview_provider(snapshot.extension_preview_provider.to_owned());
                    self.set_extension_preview_truncated(snapshot.extension_preview_truncated);
                    self.set_can_edit(snapshot.can_edit);
                    self.set_edit_content(String::new());
                    self.set_edit_loading(false);
                    self.set_edit_saving(false);
                    self.set_edit_error(String::new());
                    self.set_remote(snapshot.remote);
                    self.set_error(String::new());

                    let revision = snapshot.thumbnail_revision.clone();
                    let doc_kind = document::classify_document(&snapshot.name);
                    let source_path = snapshot.source_path.clone();
                    let rust = &mut *self;
                    rust.source_text = snapshot.content;
                    rust.source_kind = snapshot.source_kind;
                    rust.source_path = snapshot.source_path;
                    rust.source_office = snapshot.office;

                    if start_conversion
                        && let Some(kind) = doc_kind
                        && kind != document::DocumentKind::Pdf
                    {
                        self.spawn_document_conversion(generation, source_path, kind, revision);
                    }
                }
                Err(message) => {
                    // The retained snapshot belongs to the previous entry; drop it
                    // rather than pair its content with this file's name and error.
                    self.set_path(path.to_owned());
                    self.set_name(display_name_from_path(&path).to_owned());
                    self.set_is_directory(false);
                    self.set_size_text(String::new());
                    self.set_modified_text(String::new());
                    self.set_kind_text(String::new());
                    self.set_child_count(0);
                    self.set_child_names(Vec::new());
                    self.set_content(String::new());
                    self.set_content_html(String::new());
                    self.set_is_markdown(false);
                    self.set_markdown_revision(0);
                    self.set_truncated(false);
                    self.set_has_text(false);
                    self.set_has_thumbnail(false);
                    self.set_thumbnail_revision(String::new());
                    self.set_image_url(String::new());
                    self.set_image_is_vector(false);
                    self.set_image_native_width(0);
                    self.set_image_native_height(0);
                    self.set_has_document(false);
                    self.set_document_loading(false);
                    self.set_document_pdf_path(String::new());
                    self.set_document_kind(String::new());
                    self.set_document_page_count(0);
                    self.set_document_page_sizes_json(String::new());
                    self.set_document_revision(String::new());
                    self.set_document_error(String::new());
                    self.set_media_text(String::new());
                    self.set_media_kind(String::new());
                    self.set_media_url(String::new());
                    self.set_has_office(false);
                    self.set_office_html(String::new());
                    self.set_office_format(String::new());
                    self.set_office_truncated(false);
                    self.set_office_error(String::new());
                    self.set_has_archive(false);
                    self.set_archive_format(String::new());
                    self.set_archive_folder_count(0);
                    self.set_archive_file_count(0);
                    self.set_archive_total_text(String::new());
                    self.set_archive_encrypted(false);
                    self.set_archive_browsable(false);
                    self.set_archive_truncated(false);
                    self.set_archive_error(String::new());
                    self.set_archive_entries_json(String::new());
                    self.set_structured_kind(String::new());
                    self.set_structured_json(String::new());
                    self.set_has_font(false);
                    self.set_font_url(String::new());
                    self.set_font_info_json(String::new());
                    self.set_extension_preview_kind(String::new());
                    self.set_extension_preview_text(String::new());
                    self.set_extension_preview_provider(String::new());
                    self.set_extension_preview_truncated(false);
                    self.set_can_edit(false);
                    self.set_edit_content(String::new());
                    self.set_edit_loading(false);
                    self.set_edit_saving(false);
                    self.set_edit_error(String::new());
                    self.set_remote(!vfs::is_local_path(&path));
                    self.set_error(message.to_owned());

                    let rust = &mut *self;
                    rust.source_text.clear();
                    rust.source_kind = SourceKind::Plain;
                    rust.source_path.clear();
                    rust.source_office = None;
                }
            }
            // Last: every binding that also reads `loading` then sees the complete
            // snapshot instead of an intermediate state.
            self.set_loading(false);
        }

        /// Starts an Office-to-PDF conversion that was deferred because a
        /// native OS `IPreviewHandler` was expected to render the file. Called
        /// when the native handler fails or cannot initialize.
        #[qslot]
        fn load_for_edit(&mut self) {
            if !self.can_edit || self.path.is_empty() || self.edit_loading {
                return;
            }
            let path = self.path.clone();
            let generation = self.generation;
            self.set_edit_loading(true);
            self.set_edit_error(String::new());
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let result = preview::read_editable_text(path, 2 * 1024 * 1024).await;
                thread.invoke_mut(move |ctrl| {
                    if ctrl.generation != generation {
                        return;
                    }
                    ctrl.set_edit_loading(false);
                    match result {
                        Ok(loaded) => {
                            ctrl.set_edit_content(loaded.content);
                        }
                        Err(err) => {
                            ctrl.set_edit_error(errors::friendly_error(&err.to_string()));
                        }
                    }
                });
            });
        }

        #[qslot]
        fn save_edit(&mut self, text: String) {
            if !self.can_edit || self.path.is_empty() || self.edit_saving {
                return;
            }
            let path = self.path.clone();
            let generation = self.generation;
            self.set_edit_saving(true);
            self.set_edit_error(String::new());
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let result = preview::save_text_file(path.clone(), text.clone()).await;
                thread.invoke_mut(move |ctrl| {
                    if ctrl.generation != generation {
                        return;
                    }
                    ctrl.set_edit_saving(false);
                    match result {
                        Ok(_) => {
                            cache_remove(&path);
                            ctrl.set_edit_content(text);
                            ctrl.edit_saved(true, "Saved".to_owned());
                            ctrl.open(path);
                        }
                        Err(err) => {
                            let msg = errors::friendly_error(&err.to_string());
                            ctrl.set_edit_error(msg.clone());
                            ctrl.edit_saved(false, msg);
                        }
                    }
                });
            });
        }

        #[qslot]
        fn request_document_conversion(&mut self) {
            if self.path.is_empty()
                || self.is_directory
                || self.has_document
                || self.document_loading
                || !vfs::is_local_path(&self.path)
            {
                return;
            }
            let Some(kind) = document::classify_document(&self.name) else {
                return;
            };
            if kind == document::DocumentKind::Pdf
                || !document::supports_rendered_preview(&self.path, &self.name)
            {
                return;
            }
            self.set_document_loading(true);
            let generation = self.generation;
            let source_path = self.source_path.clone();
            let revision = self.thumbnail_revision.clone();
            self.spawn_document_conversion(generation, source_path, kind, revision);
        }

        fn spawn_document_conversion(
            &self,
            generation: u64,
            source_path: String,
            kind: document::DocumentKind,
            revision: String,
        ) {
            let cancel = self.doc_scope.reset();
            let thread = self.get_thread_handle();
            runtime::spawn_in_lane(
                dae_core::scheduler::TaskLane::Preview,
                dae_core::scheduler::Priority::Normal,
                cancel.clone(),
                async move {
                    let cancel_cb = cancel.clone();
                    let converted = tokio::task::spawn_blocking(move || {
                        let pdf = document::convert_office_to_pdf(
                            &source_path,
                            kind,
                            || cancel_cb.is_cancelled(),
                        )?;
                        let pdf_str = pdf.to_string_lossy().into_owned();
                        let info = document::inspect_pdf(&pdf_str, kind)?;
                        let sizes_json = serde_json::to_string(&info.page_sizes)
                            .unwrap_or_else(|_| "[]".to_owned());
                        cache_update_document(&source_path, &revision, &info, &sizes_json);
                        Ok::<_, document::DocumentError>((info, sizes_json, revision))
                    })
                    .await
                    .unwrap_or_else(|err| {
                        Err(document::DocumentError::Failed(err.to_string()))
                    });
                    if cancel.is_cancelled() {
                        return;
                    }
                    thread.invoke_mut(move |preview| {
                        preview.apply_document(generation, converted)
                    });
                },
            );
        }

        fn apply_document(
            &mut self,
            generation: u64,
            result: Result<(document::DocumentInfo, String, String), document::DocumentError>,
        ) {
            if self.generation != generation {
                return;
            }
            match result {
                Ok((info, page_sizes_json, revision)) => {
                    self.set_document_pdf_path(info.pdf_path);
                    self.set_document_kind(info.kind.as_str().to_owned());
                    self.set_document_page_count(info.page_count.min(i32::MAX as u32) as i32);
                    self.set_document_page_sizes_json(page_sizes_json);
                    self.set_document_revision(revision);
                    self.set_document_error(String::new());
                    self.set_has_document(true);
                }
                Err(document::DocumentError::Encrypted) => {
                    self.set_document_error(ENCRYPTED_DOCUMENT_MESSAGE.to_owned());
                    self.set_has_document(false);
                }
                Err(document::DocumentError::Cancelled) => {}
                Err(err) => {
                    log::debug!(
                        target: "dae",
                        "document preview unavailable for {}: {err}",
                        self.path
                    );
                    self.set_has_document(false);
                }
            }
            self.set_document_loading(false);
        }

        #[qslot]

        fn set_dark(&mut self, dark: bool) {
            if self.dark == dark {
                return;
            }
            self.dark = dark;
            let (source, path, kind, office) = (
                self.source_text.clone(),
                self.source_path.clone(),
                self.source_kind.clone(),
                self.source_office.clone(),
            );
            if kind.is_markdown() {
                let blocks = Arc::new(preview_markup::render_markdown_blocks(&source, &path, dark));
                let revision = markdown_model::publish(blocks);
                self.set_markdown_revision(revision);
            } else if kind != SourceKind::Plain {
                let html = preview_markup::render(&source, &path, &kind, dark);
                if html != self.content_html {
                    self.set_content_html(html.to_owned());
                }
            }
            // An Office body carries concrete colours too, so switching the theme
            // has to re-render it from the cached extraction.
            if let Some(preview) = office {
                let html = office_markup::render(&preview, dark);
                if html != self.office_html {
                    self.set_office_html(html.to_owned());
                }
            }
        }
    }
}

pub use preview_impl::PreviewController;

impl QmlElement for PreviewController {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "PreviewController";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

/// True when neighbor preloading should skip `properties` because indexing it
/// requires a sequential full-stream scan or external tool over a large file.
/// Interactive `open()` still previews these normally when selected.
fn should_skip_preload(properties: &FileProperties) -> bool {
    if properties.kind == EntryKind::Directory {
        return false;
    }
    let size = properties.size.unwrap_or(0);
    if size <= PRELOAD_SEQUENTIAL_ARCHIVE_MAX_BYTES {
        return false;
    }
    let lower = properties.name.to_ascii_lowercase();
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".rar")
        || lower.ends_with(".iso")
}

async fn load_snapshot(
    path: &str,
    dark: bool,
    cancel: &vfs::CancellationToken,
) -> Result<Snapshot, String> {
    let properties = service::get_file_properties(path.to_owned())
        .await
        .map_err(|error| friendly_preview_error(&error.to_string()))?;
    Ok(snapshot_cached(properties, path, dark, cancel).await)
}

/// The stat is done: answer from the cache when the file has not changed since
/// the cached read, otherwise read the body and cache it. Shared by the
/// interactive open and the preload lane, so a preload is exactly the read the
/// open would have done — the open then costs one stat.
async fn snapshot_cached(
    properties: FileProperties,
    path: &str,
    dark: bool,
    cancel: &vfs::CancellationToken,
) -> Snapshot {
    let revision = revision_of(&properties);
    if let Some(hit) = cache_get(&properties.path, &revision) {
        return hit;
    }
    let key = properties.path.clone();
    let snapshot = snapshot_body(properties, path, dark, cancel).await;
    if !cancel.is_cancelled() {
        cache_insert(&key, &revision, &snapshot);
    }
    snapshot
}

async fn run_wlx_preview(
    properties: &FileProperties,
    path: &str,
    dark: bool,
    override_tier: bool,
    cancel: &vfs::CancellationToken,
) -> Option<dae_core::extensions::PreviewOutput> {
    let registry = dae_core::extensions::global();
    if !registry.has_previewers() || cancel.is_cancelled() {
        return None;
    }
    let req = dae_core::extensions::PreviewRequest {
        path: path.to_owned(),
        name: properties.name.clone(),
        category: model::category_of(properties.kind, &properties.name).to_owned(),
        dark,
        width: 480,
        height: 480,
    };
    let worker_cancel = cancel.clone();
    let permit = dae_core::scheduler::global()
        .acquire(
            dae_core::scheduler::TaskLane::Extension,
            if override_tier {
                dae_core::scheduler::Priority::High
            } else {
                dae_core::scheduler::Priority::Normal
            },
            cancel,
        )
        .await?;
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let reg = dae_core::extensions::global();
        if override_tier {
            reg.preview_override(&req, &worker_cancel)
        } else {
            reg.preview_fallback(&req, &worker_cancel)
        }
    })
    .await
    .ok()
    .flatten();
    if cancel.is_cancelled() {
        return None;
    }
    result
}

async fn snapshot_body(
    properties: FileProperties,
    path: &str,
    dark: bool,
    cancel: &vfs::CancellationToken,
) -> Snapshot {
    let is_directory = properties.kind == EntryKind::Directory;

    // Positive-priority WLX preview extensions override built-in previews on local files.
    if !is_directory && vfs::is_local_path(path) {
        if let Some(ext_out) = run_wlx_preview(&properties, path, dark, true, cancel).await {
            let mut snapshot = snapshot_from(
                properties,
                None,
                None,
                None,
                (0, Vec::new()),
                None,
                String::new(),
                None,
                None,
                None,
                false,
                dark,
                None,
            );
            apply_extension_preview(&mut snapshot, ext_out, dark);
            return snapshot;
        }
    }

    let (text, media, exif) = if is_directory {
        (None, None, None)
    } else {
        // Cloud paths end in opaque provider ids, so extension checks belong
        // on the resolved name rather than on the path text.
        let name = properties.name.as_str();
        let text = if preview::may_have_text_preview(name) {
            preview::read_text_preview(path.to_owned(), PREVIEW_READ_BYTES)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        // Media tags come from the platform's metadata readers, which only
        // open local files. A remote clip still gets its name and size.
        let local = vfs::is_local_path(path);
        let media = if is_media_path(name) && local {
            media_meta::read_media_preview(path.to_owned()).await.ok()
        } else {
            None
        };
        // EXIF is a header read like the media probe, and only local files
        // have a reader behind them. An EXIF-less JPEG still previews.
        let exif = if local && media_meta::is_image_path(name) {
            media_meta::read_image_exif(path.to_owned()).await.ok()
        } else {
            None
        };
        (text, media, exif)
    };


    let children = if is_directory {
        folder_children(path).await
    } else {
        (0, Vec::new())
    };

    // Direct local PDF inspection (fast WinRT metadata read on Windows).
    // Office documents are inspected immediately as text fallback and converted
    // to PDF asynchronously only for the active interactive `open()` selection.
    let doc_probe = if !is_directory && vfs::is_local_path(path) {
        match document::classify_document(properties.name.as_str()) {
            Some(document::DocumentKind::Pdf) => {
                let pdf_path = path.to_owned();
                let res = tokio::task::spawn_blocking(move || {
                    document::inspect_pdf(&pdf_path, document::DocumentKind::Pdf)
                })
                .await
                .unwrap_or_else(|err| Err(document::DocumentError::Failed(err.to_string())));
                Some((document::DocumentKind::Pdf, Some(res)))
            }
            Some(kind) if document::supports_rendered_preview(path, properties.name.as_str()) => {
                Some((kind, None))
            }
            _ => None,
        }
    } else {
        None
    };

    // Office is a fourth kind of content, not a text peek: the body arrives as
    // sections, and the container has to be read whole. A failure becomes a
    // line in the pane instead of an error that hides the metadata.
    let (office, office_error) = if is_directory {
        (None, String::new())
    } else {
        let name = properties.name.as_str();
        if office::is_office_path(name) {
            match office::read_office_preview(path.to_owned(), PREVIEW_OFFICE_BYTES).await {
                Ok(preview) => (Some(preview), String::new()),
                Err(error) => (None, friendly_office_error(&error.to_string())),
            }
        } else if office::is_legacy_office_path(name) {
            (None, LEGACY_OFFICE_MESSAGE.to_owned())
        } else if office::is_unsupported_office_path(name) {
            (None, UNSUPPORTED_OFFICE_MESSAGE.to_owned())
        } else {
            (None, String::new())
        }
    };

    // Archive containers on the local disk: read the central directory /
    // header index into a tree preview, just like yazi, instead of dumping raw
    // archive bytes as hex.
    let archive = if !is_directory
        && vfs::is_local_path(path)
        && archive_view::is_archive_file_name(properties.name.as_str())
    {
        let archive_path = std::path::PathBuf::from(path);
        tokio::task::spawn_blocking(move || {
            archive_view::inspect_archive(&archive_path, PREVIEW_ARCHIVE_ENTRIES)
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let font = if !is_directory
        && vfs::is_local_path(path)
        && font_meta::is_font_path(properties.name.as_str())
    {
        let font_path = std::path::PathBuf::from(path);
        tokio::task::spawn_blocking(move || font_meta::read_font_preview(&font_path))
            .await
            .ok()
            .flatten()
    } else {
        None
    };

    // Fallback WLX preview extensions (`priority <= 0`) run before raw hex dump.
    let ext_fallback = if is_directory || !vfs::is_local_path(path) {
        None
    } else {
        let name = properties.name.as_str();
        let claimed = text.is_some()
            || media.is_some()
            || exif.is_some()
            || office.is_some()
            || doc_probe.is_some()
            || !office_error.is_empty()
            || archive.is_some()
            || font.is_some()
            || preview::is_thumbnail_path(name)
            || is_media_path(name);
        if claimed {
            None
        } else {
            run_wlx_preview(&properties, path, dark, false, cancel).await
        }
    };

    // The one honest preview of an unknown binary: its first bytes as a hex
    // view. Only when nothing else answered — an image keeps its picture,
    // media its tags, an Office container its sections, an archive its tree,
    // a font its specimen, a WLX extension its output — and only for a local file.
    let hex = if is_directory || !vfs::is_local_path(path) || ext_fallback.is_some() {
        None
    } else {
        let name = properties.name.as_str();
        let claimed = text.is_some()
            || media.is_some()
            || exif.is_some()
            || office.is_some()
            || doc_probe.is_some()
            || !office_error.is_empty()
            || archive.is_some()
            || font.is_some()
            || preview::is_thumbnail_path(name)
            || is_media_path(name);
        if claimed {
            None
        } else {
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || read_hex_preview(&path))
                .await
                .ok()
        }
    };

    let is_hex = text.is_none() && matches!(hex, Some(Ok(_)));
    let (text, forced_kind) = match (text, hex) {
        // A decodeable text always wins; the hex view is the fallback, not
        // a second opinion.
        (Some(text), _) => (Some(text), None),
        (None, Some(Ok(hex))) => (Some(hex), Some(SourceKind::Code(String::new()))),
        (None, None | Some(Err(_))) => (None, None),
    };

    let mut snapshot = snapshot_from(
        properties,
        text,
        media,
        exif,
        children,
        office,
        office_error,
        doc_probe,
        archive,
        font,
        is_hex,
        dark,
        forced_kind,
    );
    if let Some(ext_out) = ext_fallback {
        apply_extension_preview(&mut snapshot, ext_out, dark);
    }
    snapshot
}

fn apply_extension_preview(
    snapshot: &mut Snapshot,
    output: dae_core::extensions::PreviewOutput,
    dark: bool,
) {
    let kind = output.format.as_kind_str().to_owned();
    snapshot.extension_preview_kind = kind.clone();
    snapshot.extension_preview_provider = output.provider_name;
    snapshot.extension_preview_truncated = output.truncated;
    if kind == "markdown" {
        let blocks = Arc::new(preview_markup::render_markdown_blocks(
            &output.content,
            &snapshot.source_path,
            dark,
        ));
        snapshot.markdown_blocks = blocks;
        snapshot.source_kind = SourceKind::Markdown;
        snapshot.content = output.content.clone();
        snapshot.extension_preview_text = output.content;
    } else {
        snapshot.extension_preview_text = output.content;
    }
}

/// The first [`HEX_PREVIEW_BYTES`] of a local file as a hex listing, or the
/// error the read failed with. `truncated` says the file had more bytes
/// than the view shows.
fn read_hex_preview(
    path: &str,
) -> Result<preview::TextPreview, dae_core::error::FileSystemError> {
    use std::io::Read;

    let total = std::fs::metadata(path).map(|metadata| metadata.len())?;
    let reader = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(HEX_PREVIEW_BYTES as usize);
    reader
        .take(HEX_PREVIEW_BYTES.into())
        .read_to_end(&mut bytes)?;
    Ok(preview::TextPreview {
        content: format_hex(&bytes),
        truncated: total > bytes.len() as u64,
    })
}

/// One row per 16 bytes: an 8-digit offset, the bytes, then the printable
/// ASCII column with everything else shown as a dot. The address column is
/// the row's own identity, so the plain card's line numbers would only
/// repeat it.
fn format_hex(bytes: &[u8]) -> String {
    const WIDTH: usize = 16;
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(WIDTH).enumerate() {
        out.push_str(&format!("{:08x}  ", row * WIDTH));
        for index in 0..WIDTH {
            match chunk.get(index) {
                Some(byte) => out.push_str(&format!("{byte:02x} ")),
                None => out.push_str("   "),
            }
        }
        out.push(' ');
        for byte in chunk {
            out.push(if byte.is_ascii_graphic() || *byte == b' ' {
                *byte as char
            } else {
                '.'
            });
        }
        out.push('\n');
    }
    out
}

/// The hex view's read window. Not paginated on purpose: a full hex editor
/// is its own surface, this is a peek.
const HEX_PREVIEW_BYTES: u32 = 4096;

/// The pane names the first few children of a selected folder. This is a
/// bounded snapshot rather than a listing: no watcher, no sorting options, no
/// git scan. A folder the backend cannot enumerate keeps a zero count.
async fn folder_children(path: &str) -> (i32, Vec<String>) {
    if vfs::is_local_path(path) {
        let path = std::path::PathBuf::from(path);
        return tokio::task::spawn_blocking(move || read_children(&path))
            .await
            .unwrap_or((0, Vec::new()));
    }
    if matches!(vfs::scheme_of(path), Ok(Scheme::Archive)) {
        let path = path.to_owned();
        return tokio::task::spawn_blocking(move || read_archive_children(&path))
            .await
            .unwrap_or((0, Vec::new()));
    }
    (0, Vec::new())
}

fn read_archive_children(path: &str) -> (i32, Vec<String>) {
    const PREVIEW_NAMES: usize = 4;
    let Ok(backend) = vfs::resolve(path) else {
        return (0, Vec::new());
    };
    let Ok(view) = backend.read_dir(path) else {
        return (0, Vec::new());
    };
    let count = view.entries.len();
    let mut directories = Vec::new();
    let mut files = Vec::new();
    for entry in view.entries {
        if entry.kind == EntryKind::Directory {
            directories.push(entry.name);
        } else {
            files.push(entry.name);
        }
    }
    directories.sort();
    files.sort();
    directories.extend(files);
    directories.truncate(PREVIEW_NAMES);
    (count.min(i32::MAX as usize) as i32, directories)
}

fn read_children(path: &std::path::Path) -> (i32, Vec<String>) {
    const PREVIEW_NAMES: usize = 4;
    let Ok(entries) = std::fs::read_dir(path) else {
        return (0, Vec::new());
    };
    let mut directories = Vec::new();
    let mut files = Vec::new();
    let mut count = 0usize;
    for entry in entries.flatten() {
        count += 1;
        if directories.len() + files.len() >= PREVIEW_NAMES {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            directories.push(name);
        } else {
            files.push(name);
        }
    }
    directories.sort();
    files.sort();
    directories.extend(files);
    directories.truncate(PREVIEW_NAMES);
    (count.min(i32::MAX as usize) as i32, directories)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchivePreviewEntryJson {
    name: String,
    inner_path: String,
    depth: usize,
    is_dir: bool,
    size_text: String,
    category: &'static str,
}

fn encode_archive_entries(preview: &ArchivePreview) -> String {
    let entries: Vec<ArchivePreviewEntryJson> = preview
        .entries
        .iter()
        .map(|entry| ArchivePreviewEntryJson {
            name: entry.name.clone(),
            inner_path: entry.inner_path.clone(),
            depth: entry.depth,
            is_dir: entry.is_dir,
            size_text: if entry.is_dir {
                String::new()
            } else {
                format::size(entry.size)
            },
            category: model::category_of(
                if entry.is_dir {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                },
                &entry.name,
            ),
        })
        .collect();
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned())
}

#[allow(clippy::too_many_arguments)]
fn snapshot_from(
    properties: FileProperties,
    text: Option<preview::TextPreview>,
    media: Option<media_meta::MediaPreview>,
    exif: Option<media_meta::ImageExif>,
    children: (i32, Vec<String>),
    office: Option<office::OfficePreview>,
    office_error: String,
    doc_probe: Option<(
        document::DocumentKind,
        Option<Result<document::DocumentInfo, document::DocumentError>>,
    )>,
    archive: Option<ArchivePreview>,
    font: Option<FontPreviewInfo>,
    is_hex: bool,
    dark: bool,
    forced_kind: Option<SourceKind>,
) -> Snapshot {
    let is_directory = properties.kind == EntryKind::Directory;
    let is_local = vfs::is_local_path(&properties.path);
    let revision = revision_of(&properties);
    let (image_native_width, image_native_height) = exif
        .as_ref()
        .and_then(|e| e.dimensions)
        .map(|(w, h)| (w.min(i32::MAX as u32) as i32, h.min(i32::MAX as u32) as i32))
        .unwrap_or((0, 0));
    let image_is_vector = !is_directory
        && std::path::Path::new(&properties.name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let image_url = if !is_directory
        && is_local
        && preview::is_thumbnail_path(&properties.name)
        && properties.size.unwrap_or(0) <= MAX_DIRECT_IMAGE_BYTES
        && !crate::icons::is_cloud_placeholder(&properties.path)
    {
        preview_markup::file_url(&properties.path).unwrap_or_default()
    } else {
        String::new()
    };
    let (
        has_document,
        document_pdf_path,
        document_kind,
        document_page_count,
        document_page_sizes_json,
        document_revision,
        document_error,
        needs_document_conversion,
    ) = match doc_probe {
        Some((kind, Some(Ok(info)))) => (
            true,
            info.pdf_path,
            kind.as_str().to_owned(),
            info.page_count.min(i32::MAX as u32) as i32,
            serde_json::to_string(&info.page_sizes).unwrap_or_else(|_| "[]".to_owned()),
            revision.clone(),
            String::new(),
            false,
        ),
        Some((kind, Some(Err(document::DocumentError::Encrypted)))) => (
            false,
            String::new(),
            kind.as_str().to_owned(),
            0,
            String::new(),
            String::new(),
            ENCRYPTED_DOCUMENT_MESSAGE.to_owned(),
            false,
        ),
        Some((kind, None)) => (
            false,
            String::new(),
            kind.as_str().to_owned(),
            0,
            String::new(),
            String::new(),
            String::new(),
            true,
        ),
        _ => (
            false,
            String::new(),
            String::new(),
            0,
            String::new(),
            String::new(),
            String::new(),
            false,
        ),
    };
    let (structured_kind, structured_json) = if !is_hex && !is_directory {
        text.as_ref()
            .and_then(|t| structured_preview::parse_structured(&properties.name, &t.content))
            .map(|parsed| (parsed.kind_str().to_owned(), parsed.to_json()))
            .unwrap_or_default()
    } else {
        (String::new(), String::new())
    };
    let (has_font, font_url, font_info_json) = match &font {
        Some(info) => (
            true,
            info.loadable_url.clone().unwrap_or_default(),
            serde_json::to_string(info).unwrap_or_default(),
        ),
        None => (false, String::new(), String::new()),
    };
    let can_edit = is_local
        && !is_directory
        && !is_hex
        && text.is_some()
        && properties.size.unwrap_or(0) <= 2 * 1024 * 1024;
    let (content, truncated, has_text, source_kind, content_html, markdown_blocks) = match text {
        Some(text) => {
            let kind =
                forced_kind.unwrap_or_else(|| preview_markup::classify(&properties.name));
            let (html, blocks) = if kind.is_markdown() {
                (
                    String::new(),
                    Arc::new(preview_markup::render_markdown_blocks(
                        &text.content,
                        &properties.path,
                        dark,
                    )),
                )
            } else {
                (
                    preview_markup::render(&text.content, &properties.path, &kind, dark),
                    Arc::default(),
                )
            };
            (text.content, text.truncated, true, kind, html, blocks)
        }
        None => (
            String::new(),
            false,
            false,
            SourceKind::Plain,
            String::new(),
            Arc::default(),
        ),
    };
    // The media player still uses Qt's file backend, so a remote entry keeps
    // its metadata slot but gets no in-pane player.
    let media_kind = if !is_directory && vfs::is_local_path(&properties.path) {
        media_kind_of(&properties.name).to_owned()
    } else {
        String::new()
    };
    let media_url = if media_kind.is_empty() {
        String::new()
    } else {
        preview_markup::file_url(&properties.path).unwrap_or_default()
    };
    let (office_html, office_format, office_truncated) = match &office {
        Some(document) => (
            office_markup::render(document, dark),
            document.kind.label().to_owned(),
            document.truncated,
        ),
        None => (String::new(), String::new(), false),
    };
    let (
        has_archive,
        archive_format,
        archive_folder_count,
        archive_file_count,
        archive_total_text,
        archive_encrypted,
        archive_browsable,
        archive_truncated,
        archive_error,
        archive_entries_json,
    ) = match &archive {
        Some(archive) => (
            true,
            archive.format_label.to_owned(),
            archive.folder_count.min(i32::MAX as usize) as i32,
            archive.file_count.min(i32::MAX as usize) as i32,
            if archive.file_count > 0 {
                format::size(archive.total_uncompressed_size)
            } else {
                String::new()
            },
            archive.encrypted,
            archive.browsable,
            archive.truncated,
            archive
                .error
                .as_deref()
                .map(errors::friendly_error)
                .unwrap_or_default(),
            encode_archive_entries(archive),
        ),
        None => (
            false,
            String::new(),
            0,
            0,
            String::new(),
            false,
            false,
            false,
            String::new(),
            String::new(),
        ),
    };
    Snapshot {
        name: properties.name,
        is_directory,
        size_text: properties
            .size
            .map(format::size)
            .unwrap_or_else(|| "—".to_owned()),
        modified_text: properties
            .modified_at
            .map(format::timestamp)
            .unwrap_or_else(|| "—".to_owned()),
        kind_text: kind_label(properties.kind).to_owned(),
        child_count: children.0,
        child_names: children.1,
        content,
        content_html,
        markdown_blocks,
        source_kind,
        source_path: properties.path.clone(),
        dark,
        truncated,
        has_text,
        has_thumbnail: has_thumbnail(&properties.path),
        thumbnail_revision: revision,
        image_url,
        image_is_vector,
        image_native_width,
        image_native_height,
        has_document,
        document_pdf_path,
        document_kind,
        document_page_count,
        document_page_sizes_json,
        document_revision,
        document_error,
        needs_document_conversion,
        media_text: metadata_block(media, exif),
        media_kind,
        media_url,
        office,
        office_html,
        office_format,
        office_truncated,
        office_error,
        has_archive,
        archive_format,
        archive_folder_count,
        archive_file_count,
        archive_total_text,
        archive_encrypted,
        archive_browsable,
        archive_truncated,
        archive_error,
        archive_entries_json,
        structured_kind,
        structured_json,
        has_font,
        font_url,
        font_info_json,
        extension_preview_kind: String::new(),
        extension_preview_text: String::new(),
        extension_preview_provider: String::new(),
        extension_preview_truncated: false,
        can_edit,
        remote: !vfs::is_local_path(&properties.path),
    }
}

fn media_kind_of(name: &str) -> &'static str {
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if media_meta::is_video_extension(&extension) {
        "video"
    } else if media_meta::is_audio_extension(&extension) {
        "audio"
    } else {
        ""
    }
}

fn media_lines(media: media_meta::MediaPreview) -> String {
    let mut lines = Vec::new();
    if let Some(duration) = media.duration_ms {
        lines.push(format!("Duration: {}", duration_label(duration)));
    }
    if let (Some(width), Some(height)) = (media.width, media.height) {
        lines.push(format!("Dimensions: {width} × {height}"));
    }
    if let Some(bitrate) = media.bitrate_bps {
        lines.push(format!("Bitrate: {}", bitrate_label(bitrate)));
    }
    for (label, value) in media.tags {
        lines.push(format!("{label}: {value}"));
    }
    lines.join("\n")
}

/// The pane's metadata block: media tags when the file has a player, EXIF
/// fields when it is a photo, both when it is a motion-photo container.
fn metadata_block(
    media: Option<media_meta::MediaPreview>,
    exif: Option<media_meta::ImageExif>,
) -> String {
    let mut blocks = Vec::new();
    if let Some(media) = media {
        let text = media_lines(media);
        if !text.is_empty() {
            blocks.push(text);
        }
    }
    if let Some(exif) = exif {
        let text = exif_lines(exif);
        if !text.is_empty() {
            blocks.push(text);
        }
    }
    blocks.join("\n")
}

fn exif_lines(exif: media_meta::ImageExif) -> String {
    let mut lines = Vec::new();
    if let Some((width, height)) = exif.dimensions {
        lines.push(format!("Dimensions: {width} × {height}"));
    }
    if let Some(camera) = exif.camera {
        lines.push(format!("Camera: {camera}"));
    }
    if let Some(lens) = exif.lens {
        lines.push(format!("Lens: {lens}"));
    }
    if let Some(taken) = exif.taken {
        lines.push(format!("Taken: {taken}"));
    }
    if let Some(exposure) = exif.exposure {
        lines.push(format!("Exposure: {exposure}"));
    }
    if let Some(aperture) = exif.aperture {
        lines.push(format!("Aperture: {aperture}"));
    }
    if let Some(iso) = exif.iso {
        lines.push(format!("ISO: {iso}"));
    }
    if let Some(focal_length) = exif.focal_length {
        lines.push(format!("Focal length: {focal_length}"));
    }
    if let Some(gps) = exif.gps {
        lines.push(format!("GPS: {gps}"));
    }
    lines.join("\n")
}

fn duration_label(milliseconds: u64) -> String {
    let total_seconds = milliseconds / 1000;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn bitrate_label(bits_per_second: u64) -> String {
    if bits_per_second >= 1_000_000 {
        format!("{:.1} Mbps", bits_per_second as f64 / 1_000_000.0)
    } else {
        format!("{} kbps", bits_per_second / 1000)
    }
}

fn kind_label(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Directory => "Folder",
        EntryKind::File => "File",
        EntryKind::Symlink => "Symbolic link",
        EntryKind::Other => "Other",
    }
}

fn is_media_path(path: &str) -> bool {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    media_meta::is_audio_extension(&extension) || media_meta::is_video_extension(&extension)
}

fn friendly_preview_error(message: &str) -> String {
    if message.starts_with("The requested path was not found") {
        return "This item no longer exists".to_owned();
    }
    message.to_owned()
}

/// Office failures are three user-visible outcomes, not one: too large, no
/// text, unreadable. The core reports codes so the wording stays here.
fn friendly_office_error(message: &str) -> String {
    if message.contains("fs.office_too_large") {
        return "Office document is too large to preview.".to_owned();
    }
    if message.contains("fs.office_empty") {
        return "This Office document has no readable text.".to_owned();
    }
    "This Office file cannot be read. It may be encrypted or damaged.".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_clock_time() {
        assert_eq!(duration_label(65_000), "1:05");
        assert_eq!(duration_label(3_725_000), "1:02:05");
    }

    #[test]
    fn media_extensions_are_not_text() {
        assert!(is_media_path("C:/clip.MP4"));
        assert!(is_media_path("C:/song.flac"));
        assert!(!is_media_path("C:/main.rs"));
    }

    #[test]
    fn desktop_rendered_types_get_a_thumbnail_slot() {
        assert!(has_thumbnail("C:/tree/photo.jpg"));
        assert!(has_thumbnail("C:/tree/report.pdf"));
        assert!(has_thumbnail("C:/tree/clip.mp4"));
        assert!(!has_thumbnail("C:/tree/main.rs"));
    }

    #[test]
    fn remote_entries_get_the_formats_qt_decodes_but_not_the_desktop_set() {
        // Over the wire the pane still previews images...
        assert!(has_thumbnail("smb://nas/share/photo.jpg"));
        assert!(has_thumbnail("archive:/K:/shots.zip!/pixel.png"));
        // ...but a PDF or a video would need a local file for the desktop
        // producer, so it keeps the type glyph.
        assert!(!has_thumbnail("smb://nas/share/report.pdf"));
        assert!(!has_thumbnail("webdav://nas/clip.mp4"));
        assert!(!has_thumbnail("archive:/K:/shots.zip!/main.rs"));
    }

    #[test]
    fn network_entries_keep_the_desktop_produced_set_off() {
        // Images over the wire are covered above; what stayed local-only is
        // the desktop-produced set, whose producers read a local file.
        assert!(!has_thumbnail("smb://nas/media/report.pdf"));
        assert!(!has_thumbnail("sftp://nas/home/clip.mp4"));
        assert!(!has_thumbnail(
            "cloud://google_drive:me@example.com/photo.heic"
        ));
    }

    #[test]
    fn the_hex_view_lays_out_offset_bytes_and_ascii() {
        // `HI!` then a control byte, then padding to make the row's tail
        // visibly short.
        let bytes = [b'H', b'I', b'!', 0x00, b' '];
        let hex = format_hex(&bytes);
        let rows: Vec<&str> = hex.trim_end_matches('\n').split('\n').collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("HI!. "), "ASCII column with a dot for control");
        assert_eq!(
            rows[0].find("HI!. "),
            Some(8 + 2 + 16 * 3 + 1),
            "short rows pad so the ASCII column stays aligned"
        );

        // Row two gets its own address.
        let many: Vec<u8> = (0..20u8).collect();
        let hex = format_hex(&many);
        let rows: Vec<&str> = hex.trim_end_matches('\n').split('\n').collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[1].starts_with("00000010"));
    }

    #[test]
    fn the_hex_view_reads_a_bounded_window() {
        let root = std::env::temp_dir().join("dae-preview-hex");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let small = root.join("small.bin");
        std::fs::write(&small, b"abcd").unwrap();
        let preview = read_hex_preview(&small.to_string_lossy()).unwrap();
        assert!(!preview.truncated, "the whole file fits the window");
        assert!(preview.content.contains("61 62 63 64"), "the bytes are listed");
        assert!(preview.content.contains("abcd"), "and readable in the ASCII column");

        let big = root.join("big.bin");
        std::fs::write(&big, vec![0u8; HEX_PREVIEW_BYTES as usize + 1]).unwrap();
        let preview = read_hex_preview(&big.to_string_lossy()).unwrap();
        assert!(preview.truncated, "one byte past the window says so");
        let lines = preview.content.trim_end_matches('\n').split('\n').count();
        assert_eq!(lines, (HEX_PREVIEW_BYTES / 16) as usize, "exactly the window's rows");
    }

    #[test]
    fn a_folder_preview_counts_every_child_but_names_the_first_few() {
        let root = std::env::temp_dir().join("dae-preview-folder-children");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("b.txt"), b"x").unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();

        let (count, names) = read_children(&root);
        assert_eq!(count, 3);
        // Folders first, then files, each alphabetically.
        assert_eq!(names, vec!["sub", "a.txt", "b.txt"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn office_failures_read_as_three_different_outcomes() {
        assert_eq!(
            friendly_office_error("The requested operation has invalid input: fs.office_too_large"),
            "Office document is too large to preview."
        );
        assert_eq!(
            friendly_office_error("fs.office_empty"),
            "This Office document has no readable text."
        );
        assert_eq!(
            friendly_office_error("fs.office_unreadable"),
            "This Office file cannot be read. It may be encrypted or damaged."
        );
    }

    #[test]
    fn a_preloaded_snapshot_is_the_read_the_open_would_do() {
        let root = std::env::temp_dir().join("dae-preview-preload-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("notes.txt");
        std::fs::write(&file, b"the quick brown fox").unwrap();
        let path = file.to_string_lossy().into_owned();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let snapshot = runtime.block_on(async {
            let properties = service::get_file_properties(path.clone()).await.unwrap();
            snapshot_cached(properties, &path, true, &vfs::CancellationToken::new()).await
        });
        assert_eq!(snapshot.content, "the quick brown fox");
        assert!(snapshot.has_text);

        // The preload filled the cache under the file's own revision, so the
        // interactive open finds it without a second content read.
        let hit = cache_get(&path, &snapshot.thumbnail_revision)
            .expect("preload cached the snapshot");
        assert_eq!(hit.content, "the quick brown fox");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_snapshot_cache_dates_hits_and_evicts_the_oldest() {
        let base = "C:/dae-preview-cache-test/";
        let first = Snapshot {
            name: "first".to_owned(),
            ..Snapshot::default()
        };
        cache_insert(&format!("{base}a.txt"), "10-20", &first);
        assert_eq!(
            cache_get(&format!("{base}a.txt"), "10-20").unwrap().name,
            "first"
        );
        // A file edited on disk carries a new revision and misses.
        assert!(cache_get(&format!("{base}a.txt"), "11-20").is_none());
        assert!(cache_get(&format!("{base}missing.txt"), "10-20").is_none());

        // Re-reading the same path refreshes its entry in place.
        cache_insert(&format!("{base}a.txt"), "11-20", &first);
        assert!(cache_get(&format!("{base}a.txt"), "11-20").is_some());

        // Past the ceiling the oldest entry goes; the newest stays.
        for index in 0..SNAPSHOT_CACHE_ENTRIES {
            cache_insert(
                &format!("{base}fill{index}.txt"),
                "1-1",
                &Snapshot::default(),
            );
        }
        cache_insert(&format!("{base}overflow.txt"), "1-1", &Snapshot::default());
        assert!(cache_get(&format!("{base}overflow.txt"), "1-1").is_some());
        assert!(cache_get(&format!("{base}a.txt"), "11-20").is_none());
    }

    #[test]
    fn local_code_and_markdown_keep_their_markup_instead_of_falling_back_to_hex() {
        let root = std::env::temp_dir().join(format!("dae-preview-markup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let code = root.join("main.rs");
        std::fs::write(&code, b"fn main() { let x = 1; }\n").unwrap();
        let md = root.join("README.md");
        std::fs::write(&md, b"# Title\n\nhello **world**\n").unwrap();
        let bin = root.join("blob.bin");
        std::fs::write(&bin, [0x00, 0x01, 0x02, 0x7f]).unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let code_path = code.to_string_lossy().into_owned();
            let props = service::get_file_properties(code_path.clone()).await.unwrap();
            let cancel = vfs::CancellationToken::new();
            let snap = snapshot_body(props, &code_path, true, &cancel).await;
            assert_eq!(snap.source_kind, SourceKind::Code("rs".to_owned()));
            assert!(
                snap.content_html.contains("<span style=\"color:"),
                "expected syntax highlight spans, got: {}",
                snap.content_html
            );

            let md_path = md.to_string_lossy().into_owned();
            let props = service::get_file_properties(md_path.clone()).await.unwrap();
            let snap = snapshot_body(props, &md_path, true, &cancel).await;
            assert_eq!(snap.source_kind, SourceKind::Markdown);
            assert!(
                snap.markdown_blocks
                    .iter()
                    .any(|block| block.html.contains("<b>world</b>")),
                "expected virtualized markdown blocks, got: {:?}",
                snap.markdown_blocks
            );

            let bin_path = bin.to_string_lossy().into_owned();
            let props = service::get_file_properties(bin_path.clone()).await.unwrap();
            let snap = snapshot_body(props, &bin_path, true, &cancel).await;
            assert_eq!(snap.source_kind, SourceKind::Code(String::new()));
            assert!(snap.content.starts_with("00000000  00 01 02 7f"));
        });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archives_preview_as_entry_trees_and_archive_folders_count_children() {
        let root =
            std::env::temp_dir().join(format!("dae-preview-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let docs = root.join("src").join("docs");
        let out_plain = root.join("out_plain");
        let out_secret = root.join("out_secret");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&out_plain).unwrap();
        std::fs::create_dir_all(&out_secret).unwrap();
        std::fs::write(docs.join("readme.md"), b"# hello").unwrap();
        let main_rs = root.join("src").join("main.rs");
        std::fs::write(&main_rs, b"fn main() {}").unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let sources = vec![
                docs.to_string_lossy().into_owned(),
                main_rs.to_string_lossy().into_owned(),
            ];
            let host = Arc::new(dae_core::host::testing::RecordingHost::default());
            let zip_str = dae_core::fs::archive::compress_entries(
                sources.clone(),
                out_plain.to_string_lossy().into_owned(),
                dae_core::fs::archive::ArchiveFormat::Zip,
                None,
                "test-plain".to_owned(),
                Arc::clone(&host) as Arc<dyn dae_core::host::Host>,
            )
            .await
            .unwrap();

            let secret_str = dae_core::fs::archive::compress_entries(
                sources,
                out_secret.to_string_lossy().into_owned(),
                dae_core::fs::archive::ArchiveFormat::Zip,
                Some("pw".to_owned()),
                "test-secret".to_owned(),
                host,
            )
            .await
            .unwrap();

            let props = service::get_file_properties(zip_str.clone()).await.unwrap();
            let cancel = vfs::CancellationToken::new();
            let snap = snapshot_body(props, &zip_str, true, &cancel).await;
            assert!(snap.has_archive);
            assert!(!snap.has_text, "archive must not fall back to hex dump");
            assert!(snap.archive_browsable);
            assert!(!snap.archive_encrypted);
            assert_eq!(snap.archive_format, "ZIP");
            assert_eq!(snap.archive_folder_count, 1);
            assert_eq!(snap.archive_file_count, 2);
            assert!(snap.archive_entries_json.contains("\"readme.md\""));

            let inner_dir = format!("archive:{zip_str}!/docs");
            let inner_props = service::get_file_properties(inner_dir.clone())
                .await
                .unwrap();
            let inner_snap = snapshot_body(inner_props, &inner_dir, true, &cancel).await;
            assert!(inner_snap.is_directory);
            assert_eq!(inner_snap.child_count, 1);
            assert_eq!(inner_snap.child_names, vec!["readme.md"]);

            let secret_props = service::get_file_properties(secret_str.clone())
                .await
                .unwrap();
            let secret_snap = snapshot_body(secret_props, &secret_str, true, &cancel).await;
            assert!(secret_snap.has_archive);
            assert!(secret_snap.archive_encrypted);
            assert!(!secret_snap.has_text);
        });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn neighbor_preload_skips_only_large_sequential_archives() {
        let make = |name: &str, size: u64| {
            FileProperties::basic(
                &format!("/tmp/{name}"),
                dae_core::types::EntryStat {
                    kind: EntryKind::File,
                    size,
                    modified_at: None,
                },
            )
        };
        let huge = PRELOAD_SEQUENTIAL_ARCHIVE_MAX_BYTES + 1;
        assert!(should_skip_preload(&make("backup.tar.gz", huge)));
        assert!(should_skip_preload(&make("backup.TGZ", huge)));
        assert!(should_skip_preload(&make("disc.iso", huge)));
        assert!(should_skip_preload(&make("dump.rar", huge)));
        assert!(!should_skip_preload(&make("small.tar.gz", 1024)));
        assert!(!should_skip_preload(&make("huge.zip", huge)));
        assert!(!should_skip_preload(&make("huge.tar", huge)));
        assert!(!should_skip_preload(&make("huge.7z", huge)));
    }
}
