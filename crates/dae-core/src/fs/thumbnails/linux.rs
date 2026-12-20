//! Linux: the desktop's own thumbnailers, run for the formats the `image` crate
//! cannot decode — video first frames, PDF pages, HEIC and AVIF photos.
//!
//! This is the Linux backend behind [`super::extract`], and the reason that
//! entry point takes the source's mtime: freshness here is a file comparison
//! against the shared cache, not a cache key.
//!
//! Why a spec and not an API. Nothing on this platform answers "give me a
//! thumbnail of this file" the way `IShellItemImageFactory` does on Windows or
//! `NSWorkspace` does on macOS. What it has instead is the freedesktop
//! Thumbnailing spec: packages drop a `.thumbnailer` file into
//! `$XDG_DATA_DIRS/thumbnailers/` naming the MIME types they render and an
//! `Exec=` line with `%i`/`%o`/`%s` holes to fill, and the agreed output is
//! cached in `$XDG_CACHE_HOME/thumbnails/`. So this module is a reader of those
//! two things plus a process spawner — the same shape as [`crate::fs::icons`]
//! and for the same reason: no GTK, no D-Bus, no display connection, nothing
//! that has to hop to the main thread. Both shells call it from their render
//! pools, and a producer that needed a realized display would undo the one thing
//! those pools exist to avoid.
//!
//! Why writing into the shared cache is worth a directory outside the app's own
//! tree: every file manager and image viewer on the desktop reads and writes it,
//! so a clip another application already thumbnailed is served here without
//! spawning anything, a thumbnail made here is free for the next viewer, and
//! both survive this app's restarts — which the shells' in-memory render caches
//! do not.
//!
//! Key compatibility is best-effort. The spec fixes the layout and the name
//! (`MD5` of the file's URI, plus the basename above the smallest bucket) but
//! not the URI's escaping, and GLib's `g_filename_to_uri` is what the common
//! writers use, so [`file_uri_for`] follows it rather than the stricter encoding
//! the `url` crate would apply. Getting this wrong is benign: the entry lands
//! under a name nobody looks for, and the worst case is regenerating a thumbnail
//! that was already on disk. A key can produce a miss, never a wrong picture.
//!
//! Freshness is the spec's rule rather than an invention: a cached thumbnail is
//! valid while it is at least as new as its source. The key carries no mtime, so
//! that comparison is the only invalidation a shared thumbnail directory has.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use super::{Thumbnail, cache};
use crate::fs::icons::BitmapLayout;
use crate::fs::shell_commands::desktop_entry;
use crate::xdg::{cache_home, data_roots};

// The labelled result this module produces is [`super::Thumbnail`]: the mime
// travels with the bytes as it does for [`crate::fs::icons::FileIcon`]. Generic
// `.thumbnailer` and `pdftoppm` producers write a PNG the shared desktop cache
// reads back; the video fast path instead writes raw BGRA pixels straight into
// the private DAE1 cache, skipping the PNG encode/decode round trip.

/// Where every application's thumbnails are kept, under the cache home.
const THUMBNAIL_DIR: &str = "thumbnails";
/// The spec's directory recording that a file has already produced nothing.
const FAIL_DIR: &str = "fail";
/// The subdirectory `gnome-desktop` writes its failures into, read as well as
/// our own so a file Nautilus gave up on is not tried again here.
const GNOME_FAIL_DIR: &str = "gnome-thumbnail-factory";

/// How long a producer may run before it is killed.
///
/// Bounded because the callers are the three threads of the render pool: a
/// thumbnailer stuck on a damaged stream would otherwise hold one of them for as
/// long as the process lived, and three stuck decoders stop every thumbnail in
/// the app rather than just the broken one. Fifteen seconds is well past any
/// healthy first-frame decode, and past the point where showing the type icon is
/// the better answer.
const PRODUCER_TIMEOUT: Duration = Duration::from_secs(15);

/// How often the fallback wait looks for an exit. The pidfd path sleeps not at
/// all: it is woken the moment the child exits. This interval is only what a
/// kernel without `pidfd_open` pays, and it stays short enough that a hung
/// producer is reaped promptly once the deadline passes.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The PNG signature every produced file is checked against.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Upper bound for one raw frame read from a decoder's stdout (8192² BGRA), and
/// for the verbose stderr ffmpeg emits for one thumbnail.
const RAW_FRAME_MAX_BYTES: usize = 64 * 1024 * 1024;
const PRODUCER_STDERR_MAX_BYTES: usize = 512 * 1024;
const RAW_MAX_EDGE: u32 = 8192;

/// The four size buckets the spec defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bucket {
    Normal,
    Large,
    XLarge,
    XXLarge,
}

impl Bucket {
    /// The bucket a request for `size` device pixels falls into.
    const fn for_size(size: u32) -> Self {
        match size {
            0..=128 => Self::Normal,
            129..=256 => Self::Large,
            257..=512 => Self::XLarge,
            _ => Self::XXLarge,
        }
    }

    /// The directory the spec gives this bucket, and the name every other writer
    /// on the desktop uses for it.
    const fn directory(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
            Self::XLarge => "x-large",
            Self::XXLarge => "xx-large",
        }
    }

    /// The edge length handed to a producer as `%s`.
    ///
    /// The bucket's own size rather than the request's, because `%s` is what the
    /// producer is told to *make*, and a one-off 200px render written into
    /// `normal/` would then be read back by the next viewer as the 128 the spec
    /// promises that directory holds.
    const fn edge(self) -> u32 {
        match self {
            Self::Normal => 128,
            Self::Large => 256,
            Self::XLarge => 512,
            Self::XXLarge => 1024,
        }
    }
}

/// Where one file's thumbnail belongs, relative to the thumbnails root.
struct CacheEntry {
    bucket: Bucket,
    /// `<bucket>/<key>.png`, the path shared with every other viewer.
    thumbnail: PathBuf,
    /// `fail/<key>.png`, written when a producer tried and produced nothing.
    failure: PathBuf,
}

impl CacheEntry {
    /// Keyed by the file's URI, so a cached thumbnail is interchangeable with the
    /// one the rest of the desktop would have written for the same file.
    ///
    /// The smallest bucket keys on the digest alone; larger ones append the
    /// basename, because a 512px and a 1024px render of the *same* file must not
    /// share a path, and the digest alone would make them do exactly that.
    fn for_path(path: &str, size: u32) -> Self {
        let bucket = Bucket::for_size(size);
        let digest = md5_hex(&file_uri_for(path));

        let name = match bucket {
            Bucket::Normal => format!("{digest}.png"),
            _ => {
                let basename = Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                format!("{digest}-{basename}.png")
            }
        };

        Self {
            bucket,
            thumbnail: PathBuf::from(bucket.directory()).join(&name),
            failure: PathBuf::from(FAIL_DIR).join(&name),
        }
    }

    /// Where a failure for this file would be recorded: our own path and the one
    /// GNOME's factory writes.
    fn failure_paths(&self, root: &Path) -> Vec<PathBuf> {
        let name = self
            .failure
            .file_name()
            .expect("a cache entry always carries a name");

        vec![
            root.join(&self.failure),
            root.join(FAIL_DIR).join(GNOME_FAIL_DIR).join(name),
        ]
    }
}

/// Lowercase hex MD5 of `input`.
///
/// MD5 because the spec names it, not because it is a good choice for anything
/// else: this is a cache key over a path, and every other writer on the desktop
/// computes the same digest, which is what makes reading their thumbnails
/// possible at all.
fn md5_hex(input: &str) -> String {
    use md5::Digest as _;

    let mut digest = md5::Md5::new();
    digest.update(input.as_bytes());
    lowercase_hex(&digest.finalize())
}

fn lowercase_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    hex
}

/// The `file://` URI a path is known by, escaped the way GLib's
/// `g_filename_to_uri` escapes it.
///
/// The keep-list is what GLib passes through: the unreserved characters, the
/// sub-delims, `:` and `@`. `url::Url::from_file_path` — the obvious alternative
/// already in the tree — escapes `@`, `(` and `,` as well, so its encoding of a
/// path containing any of them hashes to a key no other thumbnailer computes, and
/// the shared cache would miss exactly the files whose names are not plain.
fn file_uri_for(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let mut uri = String::with_capacity(path.len() + 7);
    uri.push_str("file://");

    for byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b'/'
            | b':'
            | b'='
            | b'@' => {
                uri.push(*byte as char);
            }
            // `;`, `#`, `%`, `"`, `\`, a space and every non-ASCII byte are
            // escaped, the last as its UTF-8 octets — which is why this walks
            // bytes rather than characters.
            other => {
                uri.push('%');
                uri.push(HEX[usize::from(other >> 4)] as char);
                uri.push(HEX[usize::from(other & 0x0f)] as char);
            }
        }
    }

    uri
}

/// One `.thumbnailer` file, reduced to what running it needs.
struct Thumbnailer {
    /// The raw `Exec` line, placeholders still in it: the input, the output and
    /// the size change between requests, so expansion happens per request.
    exec: String,
    /// The first word of `Exec=`, resolved once when the list is read. A `PATH`
    /// scan per thumbnail request was the cost this field removes.
    program: PathBuf,
    /// The `MimeType=` list, lowercased.
    mime_types: Vec<String>,
}

/// Whether the declared types cover `mime`.
///
/// Exact match or the bucket glob (`video/*`), which is the whole vocabulary a
/// `.thumbnailer` file uses. There is no "any file" spelling here as there is in
/// a KDE service menu, and no inheritance: a handler declaring `video/mp4` does
/// not claim `video/quicktime`. Walking the shared MIME database's parent chain
/// would mean parsing that database, and shipped entries name their types out in
/// full anyway.
fn covers(mime_types: &[String], mime: &str) -> bool {
    mime_types.iter().any(|declared| {
        declared == mime
            || match declared.split_once('/') {
                Some((category, "*")) => mime
                    .strip_prefix(category)
                    .is_some_and(|rest| rest.starts_with('/')),
                // Anything else — a declared type with no slash, or a specific
                // subtype that did not match above — claims nothing.
                _ => false,
            }
    })
}

/// The program a `.thumbnailer` names, resolved the way a shell would.
///
/// Both spellings are what packages ship today: `/usr/bin/glycin-thumbnailer`
/// absolute, `ffmpegthumbnailer` to be found on `PATH`.
fn resolve_program(word: &str) -> Option<PathBuf> {
    let candidate = Path::new(word);
    if candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    which(word)
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file() && is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        // Only reachable when this file is compiled on a non-Unix host to be
        // type-checked, where the answer is never used.
        let _ = path;
        true
    }
}

/// Every `.thumbnailer` file the data roots declare, most specific root first so
/// a user's override wins over the packaged entry.
///
/// Cached for the life of the process. Installing a package adds a thumbnailer,
/// and the alternative is re-reading a directory of small INI files per request;
/// the same trade [`crate::fs::icons::linux`] makes for the icon theme chain,
/// with the same consequence — a thumbnailer installed while this app runs is
/// picked up on the next launch.
fn thumbnailers() -> &'static Vec<Thumbnailer> {
    static CACHE: LazyLock<Vec<Thumbnailer>> = LazyLock::new(read_thumbnailers);

    &CACHE
}

fn read_thumbnailers() -> Vec<Thumbnailer> {
    let mut found: Vec<Thumbnailer> = Vec::new();
    let mut claimed: Vec<OsString> = Vec::new();

    for root in data_roots() {
        let Ok(entries) = std::fs::read_dir(root.join("thumbnailers")) else {
            continue;
        };

        // Sorted, because `read_dir` gives no order and two packages claiming the
        // same type in one directory would otherwise pick a winner per run.
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "thumbnailer")
            })
            .collect();
        paths.sort();

        for path in paths {
            let Some(name) = path.file_name().map(OsString::from) else {
                continue;
            };
            // A file of this name in an earlier root is the more specific one;
            // this root's copy is the override that did not happen.
            if claimed.contains(&name) {
                continue;
            }
            claimed.push(name);

            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            found.extend(parse_thumbnailer(&text));
        }
    }

    found
}

/// Parses one `.thumbnailer` file, or rejects it.
///
/// The format is the desktop-entry INI dialect — same groups, same `Key=value`
/// lines, same comment rules — so it is read with the parser `shell_commands`
/// already wrote for `.desktop` files rather than a second one that would have to
/// be kept in step with the first.
///
/// An entry whose handler is not on the machine is dropped here rather than at
/// request time. That is `TryExec=` in all but name, and it is why a machine
/// without ffmpeg answers a video with the type icon at once instead of failing to
/// spawn once per file per scroll. Shipped files spell the check inconsistently —
/// `TryExec=ffmpegthumbnailer` bare against `Exec=ffmpegthumbnailer …`, and some
/// declare no `TryExec=` at all — so the first word of `Exec=` is the answer that
/// is always there, and `TryExec=` is consulted only when it names something the
/// machine does not have.
fn parse_thumbnailer(text: &str) -> Option<Thumbnailer> {
    let entry = desktop_entry::parse_groups(text).remove("Thumbnailer Entry")?;

    let exec = entry.get("Exec")?.trim();
    if exec.is_empty() {
        return None;
    }

    // `MimeType=` is a semicolon-separated list with a required trailing
    // separator, and mixed case in the wild: `audio/AMR` next to `video/mp4`.
    let mime_types: Vec<String> = entry
        .get("MimeType")
        .map(|value| {
            value
                .split(';')
                .map(str::trim)
                .filter(|mime| !mime.is_empty())
                .map(str::to_ascii_lowercase)
                .collect()
        })
        .unwrap_or_default();
    if mime_types.is_empty() {
        return None;
    }

    if entry
        .get("TryExec")
        .is_some_and(|try_exec| resolve_program(try_exec.trim()).is_none())
    {
        return None;
    }

    let words = desktop_entry::split_exec(exec);
    let program = resolve_program(words.first()?)?;
    Some(Thumbnailer {
        exec: exec.to_owned(),
        program,
        mime_types,
    })
}

/// What renders one file.
enum Producer<'a> {
    /// A `.thumbnailer` entry, run by expanding its `Exec` line.
    Thumbnailer { exec: &'a str, program: &'a Path },
    /// Nothing installed claims this type, so the frame is rendered directly.
    Ffmpeg { program: &'a Path },
    /// No `.thumbnailer` claims PDFs on this machine; poppler's command-line
    /// renderer is the common fallback and writes the first page directly as
    /// a PNG at the requested edge.
    Pdftoppm { program: &'a Path },
}

/// The producer for a path's MIME type, or `None` when nothing installed can
/// render it.
///
/// The programs are borrowed from the process-wide caches (`thumbnailers()`,
/// `ffmpeg_program()` and `pdftoppm_program()`); a request never scans `PATH`
/// and never clones an `Exec` line.
fn producer_for(path: &str) -> Option<Producer<'static>> {
    let mime = mime_for(path)?;

    if let Some(thumbnailer) = thumbnailers()
        .iter()
        .find(|entry| covers(&entry.mime_types, &mime))
    {
        return Some(Producer::Thumbnailer {
            exec: &thumbnailer.exec,
            program: &thumbnailer.program,
        });
    }

    if mime == "application/pdf" {
        return pdftoppm_program().map(|program| Producer::Pdftoppm { program });
    }

    // Video plus the image formats the `image` crate cannot decode. The rest are
    // documents, whose renderers are exactly what the `.thumbnailer` files above
    // declare: a type that reached here with no handler has no handler, and a
    // video decoder would not help it.
    let decodable = mime.starts_with("video/")
        || matches!(
            mime.as_ref(),
            "image/heic" | "image/heif" | "image/avif" | "image/jxl"
        );
    if decodable {
        return ffmpeg_program().map(|program| Producer::Ffmpeg { program });
    }

    None
}

/// `ffmpeg` on `PATH`, resolved once for the process. Every video without a
/// `.thumbnailer` asks this question, and answering it used to walk `PATH` per
/// file.
fn ffmpeg_program() -> Option<&'static Path> {
    static FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("ffmpeg"));

    FFMPEG.as_deref()
}

/// `pdftoppm` on `PATH`, resolved once for the process, for PDFs on machines
/// whose desktop ships no PDF thumbnailer (minimal installs, headless hosts).
fn pdftoppm_program() -> Option<&'static Path> {
    static PDFTOPPM: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("pdftoppm"));

    PDFTOPPM.as_deref()
}

/// Types spelled out that `mime_guess` does not know, paired with the MIME name
/// the shipped handlers declare for them.
///
/// This exists because `mime_guess` fails *silently* on a type it lacks: it
/// answers `application/octet-stream`, which `producer_for` used to read as "no
/// handler claims this file" — the exact 404 this module exists to avoid. An
/// extension missing from this table is a file whose thumbnail quietly
/// disappears, so this is the place a newly shipped handler's type gets added.
///
/// The names are the ones `glycin-thumbnailer`'s `.thumbnailer` files declare,
/// which is what makes the match work at all: a handler is matched by MIME, and
/// a name invented here would match nothing.
const EXTENSION_MIMES: &[(&str, &str)] = &[
    ("qoi", "image/qoi"),
    ("exr", "image/x-exr"),
    ("dds", "image/vnd-ms.dds"),
];

/// The MIME type for `path`, or `None` when the path has no extension.
///
/// `mime_guess` answers every extension it knows with a guessed type, and every
/// one it does not with `application/octet-stream` — which is indistinguishable
/// from a file that genuinely is an opaque stream. Consulting the table on that
/// answer is what keeps a `.qoi` from reading as "nothing installed claims this
/// file".
fn mime_for(path: &str) -> Option<Cow<'_, str>> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();

    if let Some(guessed) = mime_guess::from_ext(&extension)
        .first()
        .map(|mime| mime.essence_str().to_owned())
    {
        return Some(Cow::Owned(guessed));
    }

    Some(
        EXTENSION_MIMES
            .iter()
            .find(|(candidate, _)| *candidate == extension)
            .map_or(Cow::Borrowed(OCTET_STREAM), |(_, mime)| {
                Cow::Borrowed(*mime)
            }),
    )
}

/// The type `mime_guess` falls back to for an extension it does not know, and
/// the one no `.thumbnailer` file will ever declare.
const OCTET_STREAM: &str = "application/octet-stream";

/// Expands a `.thumbnailer` `Exec` line into argv.
///
/// Not a shell: the line is split with the desktop entry's own quoting rules and
/// the codes substituted, so a selected filename containing `;` or `$(…)` stays
/// the single argument its author wrote. Evaluating these lines through `/bin/sh`
/// would give a path a meaning no thumbnailer spec defines, and an `Exec=` is data
/// written by whoever packaged the handler.
fn expand_exec(
    exec: &str,
    program: &Path,
    input_uri: &str,
    output: &Path,
    size: u32,
) -> Vec<String> {
    let mut arguments = Vec::new();

    for (index, word) in desktop_entry::split_exec(exec).into_iter().enumerate() {
        // The first word is the program already resolved when the thumbnailer
        // list was read; only the argument words need their codes expanded.
        let argument = match index {
            0 => program.display().to_string(),
            _ => substitute_codes(&word, input_uri, output, size),
        };
        if !argument.is_empty() {
            arguments.push(argument);
        }
    }

    arguments
}

/// Substitutes the thumbnailer codes inside one argument.
fn substitute_codes(word: &str, input_uri: &str, output: &Path, size: u32) -> String {
    let mut result = String::with_capacity(word.len());
    let mut characters = word.chars();

    while let Some(character) = characters.next() {
        if character != '%' {
            result.push(character);
            continue;
        }
        match characters.next() {
            Some('%') => result.push('%'),
            Some('i') | Some('u') | Some('f') => result.push_str(input_uri),
            Some('o') => result.push_str(&output.display().to_string()),
            Some('s') => result.push_str(&size.to_string()),
            // An unknown code expands to nothing, as the desktop-entry grammar
            // requires of codes a thumbnailer line has no business carrying.
            Some(_) | None => {}
        }
    }

    result
}

/// The scale filter both outputs share: `decrease` rather than a bare `W:H`,
/// which would stretch a non-square frame into the wrong aspect.
fn scale_filter(size: u32) -> String {
    format!("scale=w={size}:h={size}:force_original_aspect_ratio=decrease")
}

/// One ffmpeg invocation that writes two candidate frames from the same file.
///
/// The first output seeks a second in, past the black opening most consumer
/// footage starts with. A clip shorter than that seek makes libavformat return
/// nothing, so the second output decodes from frame one — in the *same*
/// process. The retry used to be a second cold `fork+exec`, which for a
/// sub-second clip was the dominant cost of the whole thumbnail.
fn ffmpeg_command(
    program: &Path,
    input_uri: &str,
    seeked: &Path,
    from_start: &Path,
    size: u32,
) -> Vec<String> {
    let mut arguments = vec![
        program.display().to_string(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        // No terminal is attached to a render worker, and ffmpeg reading stdin
        // from one would stop at an interactive prompt nobody is there to answer.
        "-nostdin".to_owned(),
        "-y".to_owned(),
    ];

    for (input, output) in [(Some("1"), seeked), (None, from_start)] {
        // Seeking *before* `-i` is the fast path: libavformat jumps to the
        // nearest keyframe instead of decoding from the start of a
        // multi-gigabyte clip.
        if let Some(seek) = input {
            arguments.extend(["-ss".to_owned(), seek.to_owned()]);
        }
        let index = arguments
            .iter()
            .filter(|argument| *argument == "-i")
            .count();
        arguments.extend(["-i".to_owned(), input_uri.to_owned()]);
        arguments.extend([
            "-map".to_owned(),
            format!("{index}:v"),
            "-frames:v".to_owned(),
            "1".to_owned(),
            "-an".to_owned(),
            "-vf".to_owned(),
            scale_filter(size),
            output.display().to_string(),
        ]);
    }
    arguments
}

/// One raw frame decoded from a video, at its size-bucket long edge.
struct RawFrame {
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

/// How a raw-video attempt ended. `Rejected` lets the caller fall through to
/// the shared-cache producer; `TimedOut` does not record a failure.
enum RawOutcome {
    Frame(RawFrame),
    Rejected,
    TimedOut,
}

/// Whether this path's MIME type is video, the only type the raw fast path
/// handles (HEIC/AVIF/JXL still use the generic PNG producer).
fn is_video_path(path: &str) -> bool {
    mime_for(path).is_some_and(|mime| mime.starts_with("video/"))
}

fn is_ffmpegthumbnailer(program: &Path) -> bool {
    program
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "ffmpegthumbnailer")
}

/// Raw video cache identity and read/write over the private DAE1 store.
fn read_cached_video(
    root: Option<&Path>,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
) -> Option<Thumbnail> {
    let key = cache::video_key(path, size, modified)?;
    let pixels = cache::read_entry(root?, &key)?;
    Some(Thumbnail {
        mime: if pixels.bgra {
            "image/bgra8"
        } else {
            "image/rgba8"
        },
        bytes: pixels.bytes,
        path: None,
        bitmap: Some(BitmapLayout {
            width: pixels.width,
            height: pixels.height,
            stride: pixels.stride,
            premultiplied: pixels.premultiplied,
        }),
        bgra: pixels.bgra,
    })
}

fn write_cached_video(
    root: Option<&Path>,
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    frame: &RawFrame,
) {
    let Some(key) = cache::video_key(path, size, modified) else {
        return;
    };
    let Some(stride) = frame.width.checked_mul(4) else {
        return;
    };
    cache::write_entry(
        root,
        &key,
        frame.width,
        frame.height,
        stride,
        false,
        true,
        &frame.bytes,
    );
}

fn raw_thumbnail(frame: RawFrame) -> Thumbnail {
    let stride = frame.width.saturating_mul(4);
    Thumbnail {
        mime: "image/bgra8",
        bytes: frame.bytes,
        path: None,
        bitmap: Some(BitmapLayout {
            width: frame.width,
            height: frame.height,
            stride,
            premultiplied: false,
        }),
        bgra: true,
    }
}

/// Hardware accelerators tried for the ffmpeg raw path, in preference order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HwAccel {
    Vaapi,
    Cuda,
}

impl HwAccel {
    const ALL: [Self; 2] = [Self::Vaapi, Self::Cuda];

    fn init_device(self) -> &'static str {
        match self {
            Self::Vaapi => "vaapi=va",
            Self::Cuda => "cuda=cu",
        }
    }

    fn input_args(self) -> &'static [&'static str] {
        match self {
            Self::Vaapi => &["-hwaccel", "vaapi", "-hwaccel_output_format", "vaapi"],
            Self::Cuda => &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"],
        }
    }

    fn filter(self, size: u32) -> String {
        match self {
            Self::Vaapi => format!(
                "scale_vaapi=w={size}:h={size}:force_original_aspect_ratio=decrease,hwdownload,format=nv12,format=bgra,showinfo"
            ),
            Self::Cuda => format!(
                "scale_cuda=w={size}:h={size}:force_original_aspect_ratio=decrease,hwdownload,format=nv12,format=bgra,showinfo"
            ),
        }
    }
}

/// Hardware decode is opt-in: an external ffmpeg process pays its
/// VA-API/NVDEC initialization on every thumbnail, which on the measured AMD
/// host costs more wall time than the software raw path even though it cuts
/// CPU several-fold. `DAE_THUMBNAIL_HWACCEL=1` trades that wall time for CPU.
fn hardware_accel() -> Option<HwAccel> {
    static CACHE: LazyLock<Option<HwAccel>> = LazyLock::new(|| {
        let enabled = std::env::var_os("DAE_THUMBNAIL_HWACCEL")
            .is_some_and(|value| !value.is_empty() && value != std::ffi::OsStr::new("0"));
        if !enabled {
            return None;
        }
        let program = ffmpeg_program()?;
        HwAccel::ALL
            .into_iter()
            .find(|accel| probe_hwaccel(program, *accel))
    });

    *CACHE
}

fn probe_hwaccel(program: &Path, accel: HwAccel) -> bool {
    let argv = vec![
        program.display().to_string(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-init_hw_device".to_owned(),
        accel.init_device().to_owned(),
        "-f".to_owned(),
        "lavfi".to_owned(),
        "-i".to_owned(),
        "color=c=black:s=64x64:d=0.04".to_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "null".to_owned(),
        "-".to_owned(),
    ];
    matches!(run(&argv), Outcome::Succeeded)
}

/// The offscreen scale filter for the software raw path.
fn raw_scale_filter(size: u32) -> String {
    format!("scale=w={size}:h={size}:force_original_aspect_ratio=decrease,format=bgra,showinfo")
}

/// One ffmpeg invocation that writes one raw BGRA frame to stdout.
///
/// Unlike the PNG fallback this has a single output: the seeked frame is tried
/// first, and only a clip too short for that seek pays a second run from frame
/// one. `showinfo` puts the post-scale dimensions on stderr, which is the only
/// metadata a rawvideo stream carries.
fn ffmpeg_raw_command(
    program: &Path,
    input_uri: &str,
    size: u32,
    seek: Option<&str>,
    accel: Option<HwAccel>,
) -> Vec<String> {
    let mut arguments = vec![
        program.display().to_string(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "info".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
    ];
    if let Some(accel) = accel {
        arguments.extend(
            accel
                .input_args()
                .iter()
                .map(|argument| (*argument).to_owned()),
        );
    }
    if let Some(seek) = seek {
        arguments.extend(["-ss".to_owned(), seek.to_owned()]);
    }
    arguments.extend([
        "-i".to_owned(),
        input_uri.to_owned(),
        "-map".to_owned(),
        "0:v:0".to_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-an".to_owned(),
        "-vf".to_owned(),
        accel.map_or_else(|| raw_scale_filter(size), |accel| accel.filter(size)),
        "-f".to_owned(),
        "rawvideo".to_owned(),
        "-pix_fmt".to_owned(),
        "bgra".to_owned(),
        "pipe:1".to_owned(),
    ]);
    arguments
}

/// What one captured child wrote to its two pipes.
struct CapturedRun {
    succeeded: bool,
    timed_out: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Default for CapturedRun {
    fn default() -> Self {
        Self {
            succeeded: false,
            timed_out: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }
}

fn read_bounded<R: Read>(mut reader: Option<R>, limit: usize) -> Vec<u8> {
    let Some(reader) = reader.as_mut() else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = limit.saturating_sub(bytes.len());
                if room > 0 {
                    bytes.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    bytes
}

/// Runs a producer while draining both pipes, so a frame larger than the pipe
/// buffer cannot deadlock it. The wait still goes through `wait_within`, which
/// keeps the pidfd timeout wake-up.
fn run_captured(argv: &[String]) -> CapturedRun {
    let Some((program, arguments)) = argv.split_first() else {
        return CapturedRun::default();
    };
    let Ok(mut child) = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return CapturedRun::default();
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (status, stdout, stderr) = std::thread::scope(|scope| {
        let stdout_reader = scope.spawn(move || read_bounded(stdout, RAW_FRAME_MAX_BYTES));
        let stderr_reader = scope.spawn(move || read_bounded(stderr, PRODUCER_STDERR_MAX_BYTES));
        let status = wait_within(&mut child);
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        (
            status,
            stdout_reader.join().unwrap_or_default(),
            stderr_reader.join().unwrap_or_default(),
        )
    });
    CapturedRun {
        succeeded: status.is_some_and(|status| status.success()),
        timed_out: status.is_none(),
        stdout,
        stderr,
    }
}

fn parse_showinfo_dimensions(stderr: &[u8]) -> Option<(u32, u32)> {
    let text = String::from_utf8_lossy(stderr);
    text.lines().find_map(|line| {
        if !line.contains("Parsed_showinfo") || !line.contains("fmt:") {
            return None;
        }
        let (_, rest) = line.split_once(" s:")?;
        let (width, height) = rest.split_once('x')?;
        let width = width.parse::<u32>().ok()?;
        let digits: String = height.chars().take_while(char::is_ascii_digit).collect();
        let height = digits.parse::<u32>().ok()?;
        (width > 0 && height > 0).then_some((width, height))
    })
}

fn parse_rgb_dimensions(stderr: &[u8]) -> Option<(u32, u32)> {
    let text = String::from_utf8_lossy(stderr);
    let mut dimensions = None;
    for line in text.lines() {
        if !line.contains("thumb_scale") || !line.contains("-> w:") {
            continue;
        }
        let Some((_, rest)) = line.split_once("-> w:") else {
            continue;
        };
        let Some((width, rest)) = rest.split_once(" h:") else {
            continue;
        };
        let Ok(width) = width.parse::<u32>() else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let Ok(height) = digits.parse::<u32>() else {
            continue;
        };
        if width > 0 && height > 0 {
            dimensions = Some((width, height));
        }
    }
    dimensions
}

fn raw_frame_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > RAW_MAX_EDGE || height > RAW_MAX_EDGE {
        return None;
    }
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

fn raw_frame_from_stdout(stdout: Vec<u8>, (width, height): (u32, u32)) -> Option<RawFrame> {
    let expected = raw_frame_len(width, height)?;
    (stdout.len() == expected).then_some(RawFrame {
        width,
        height,
        bytes: stdout,
    })
}

/// Converts ffmpegthumbnailer's packed RGB24 into the BGRA bytes the DAE1
/// cache and QImage's little-endian `Format_ARGB32` share, with opaque alpha.
fn rgb_to_bgra(rgb: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > RAW_MAX_EDGE || height > RAW_MAX_EDGE {
        return None;
    }
    let pixels = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if rgb.len() != pixels.checked_mul(3)? {
        return None;
    }
    let mut bgra = Vec::with_capacity(pixels.checked_mul(4)?);
    for pixel in rgb.chunks_exact(3) {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xff]);
    }
    Some(bgra)
}

fn run_ffmpeg_raw_candidate(
    program: &Path,
    input_uri: &str,
    size: u32,
    seek: Option<&str>,
    accel: Option<HwAccel>,
) -> RawOutcome {
    let argv = ffmpeg_raw_command(program, input_uri, size, seek, accel);
    let run = run_captured(&argv);
    if run.timed_out {
        return RawOutcome::TimedOut;
    }
    if !run.succeeded || run.stdout.is_empty() {
        return RawOutcome::Rejected;
    }
    let dimensions = parse_showinfo_dimensions(&run.stderr);
    let Some(dimensions) = dimensions else {
        return RawOutcome::Rejected;
    };
    match raw_frame_from_stdout(run.stdout, dimensions) {
        Some(frame) => RawOutcome::Frame(frame),
        None => RawOutcome::Rejected,
    }
}

/// One ffmpeg process that emits both candidate frames: the seeked frame on
/// stdout and the from-start fallback into a staged file. Short clips use this
/// instead of paying a second cold spawn when the 1 s seek runs past the end.
fn ffmpeg_raw_pair_command(
    program: &Path,
    input_uri: &str,
    size: u32,
    accel: Option<HwAccel>,
    fallback: &Path,
) -> Vec<String> {
    let filter = accel.map_or_else(|| raw_scale_filter(size), |accel| accel.filter(size));
    let mut arguments = vec![
        program.display().to_string(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "info".to_owned(),
        "-nostdin".to_owned(),
        "-y".to_owned(),
    ];
    for (index, (seek, output)) in [
        (Some("1"), "pipe:1".to_owned()),
        (None, fallback.display().to_string()),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(accel) = accel {
            arguments.extend(
                accel
                    .input_args()
                    .iter()
                    .map(|argument| (*argument).to_owned()),
            );
        }
        if let Some(seek) = seek {
            arguments.extend(["-ss".to_owned(), seek.to_owned()]);
        }
        arguments.extend([
            "-i".to_owned(),
            input_uri.to_owned(),
            "-map".to_owned(),
            format!("{index}:v:0"),
            "-frames:v".to_owned(),
            "1".to_owned(),
            "-an".to_owned(),
            "-vf".to_owned(),
            filter.clone(),
            "-f".to_owned(),
            "rawvideo".to_owned(),
            "-pix_fmt".to_owned(),
            "bgra".to_owned(),
            output,
        ]);
    }
    arguments
}

fn run_ffmpeg_raw_pair_candidate(
    program: &Path,
    input_uri: &str,
    size: u32,
    accel: Option<HwAccel>,
    root: &Path,
    entry: &CacheEntry,
) -> RawOutcome {
    let Some(fallback) = staged_output_with_extension(root, entry, "raw") else {
        return RawOutcome::Rejected;
    };
    let argv = ffmpeg_raw_pair_command(program, input_uri, size, accel, &fallback);
    let run = run_captured(&argv);
    let cleanup = || {
        let _ = std::fs::remove_file(&fallback);
    };
    if run.timed_out {
        cleanup();
        return RawOutcome::TimedOut;
    }
    // ffmpeg exits non-zero when the seeked output is empty even though the
    // from-start output landed, so the files decide the outcome.
    let Some(dimensions) = parse_showinfo_dimensions(&run.stderr) else {
        cleanup();
        return RawOutcome::Rejected;
    };
    let expected = raw_frame_len(dimensions.0, dimensions.1);
    let from_stdout = expected.is_some_and(|expected| run.stdout.len() == expected);
    let frame = if from_stdout {
        raw_frame_from_stdout(run.stdout, dimensions)
    } else {
        let bytes = std::fs::read(&fallback).unwrap_or_default();
        raw_frame_from_stdout(bytes, dimensions)
    };
    cleanup();
    match frame {
        Some(frame) => RawOutcome::Frame(frame),
        None => RawOutcome::Rejected,
    }
}

/// Container-duration hint for choosing the single-process pair path on clips
/// too short for the 1 s seek. Unknown containers fall back to the normal
/// seeked-then-from-start path.
fn video_is_short(path: &str) -> bool {
    crate::fs::media_meta::read_media_preview_sync(path)
        .ok()
        .and_then(|preview| preview.duration_ms)
        .is_some_and(|duration_ms| duration_ms <= 1500)
}

fn ffmpeg_raw_attempt(
    program: &Path,
    input_uri: &str,
    size: u32,
    accel: Option<HwAccel>,
    short: bool,
    root: &Path,
    entry: &CacheEntry,
) -> RawOutcome {
    if short {
        return run_ffmpeg_raw_pair_candidate(program, input_uri, size, accel, root, entry);
    }
    match run_ffmpeg_raw_candidate(program, input_uri, size, Some("1"), accel) {
        RawOutcome::Rejected => {}
        outcome => return outcome,
    }
    run_ffmpeg_raw_candidate(program, input_uri, size, None, accel)
}

fn raw_ffmpeg_attempt(
    program: &Path,
    path: &str,
    input_uri: &str,
    size: u32,
    root: &Path,
    entry: &CacheEntry,
) -> RawOutcome {
    let short = video_is_short(path);
    if let Some(accel) = hardware_accel() {
        match ffmpeg_raw_attempt(program, input_uri, size, Some(accel), short, root, entry) {
            RawOutcome::Rejected => {}
            outcome => return outcome,
        }
    }
    ffmpeg_raw_attempt(program, input_uri, size, None, short, root, entry)
}

/// `ffmpegthumbnailer -c rgb` writes the same pixels as its PNG mode without
/// the PNG encode/decode; `-V` is the only way it reports the scaled dimensions
/// because the RGB file itself has no header.
fn ffmpegthumbnailer_raw_attempt(
    exec: &str,
    program: &Path,
    input_uri: &str,
    size: u32,
    root: &Path,
    entry: &CacheEntry,
) -> RawOutcome {
    let Some(staged) = staged_output_with_extension(root, entry, "rgb") else {
        return RawOutcome::Rejected;
    };
    let mut argv = expand_exec(exec, program, input_uri, &staged, size);
    argv.extend(["-c".to_owned(), "rgb".to_owned(), "-V".to_owned()]);
    let run = run_captured(&argv);
    let cleanup = || {
        let _ = std::fs::remove_file(&staged);
    };
    if run.timed_out {
        cleanup();
        return RawOutcome::TimedOut;
    }
    if !run.succeeded {
        cleanup();
        return RawOutcome::Rejected;
    }
    let Some((width, height)) = parse_rgb_dimensions(&run.stderr) else {
        cleanup();
        return RawOutcome::Rejected;
    };
    let rgb = std::fs::read(&staged).unwrap_or_default();
    cleanup();
    let Some(bytes) = rgb_to_bgra(&rgb, width, height) else {
        return RawOutcome::Rejected;
    };
    RawOutcome::Frame(RawFrame {
        width,
        height,
        bytes,
    })
}

/// One producer run, with the distinction [`extract`] needs in order to decide
/// whether the file itself is at fault.
#[derive(Debug)]
enum Rendered {
    /// The staged output, ready to be published.
    Frame { staged: PathBuf },
    /// Exited non-zero, could not be started, or wrote nothing usable: a property
    /// of this file, worth recording so a later pass does not retry it.
    Rejected,
    /// The deadline passed. Nothing about the file is known, and recording it
    /// would punish every later scroll for one busy moment.
    TimedOut,
}

/// A thumbnail of `path` at `size` device pixels, or `None` when there is nothing
/// to make one with.
///
/// `modified` is the source's mtime, which the caller has already paid for: it is
/// the freshness test for both a cached thumbnail and a recorded failure, and
/// asking again would be a second read of the same inode on the thread this whole
/// pipeline exists to keep free of blocking work.
///
/// `None` is the frontend's 404, and therefore its type icon. Three different
/// reasons answer it, and the caller has no use for the distinction: nothing on
/// this machine renders this type, the producer failed, or the producer wrote
/// something that is not a PNG.
pub(super) fn extract(
    path: &str,
    size: u32,
    modified: Option<SystemTime>,
    cache_only: bool,
) -> Option<Thumbnail> {
    let root = cache_home()?.join(THUMBNAIL_DIR);
    let entry = CacheEntry::for_path(path, size);
    let edge = entry.bucket.edge();
    let video = is_video_path(path);
    let private_root = cache::cache_root();

    // Raw video pixels are the fastest hit: no PNG decode, no shared-cache
    // file open. A stale or absent entry falls through to the shared cache
    // and then to a producer. The cache key uses the bucket edge, the same
    // geometry the shared desktop buckets promise.
    if video {
        if let Some(cached) = read_cached_video(private_root, path, edge, modified) {
            return Some(cached);
        }
    }

    // Up to date, so nothing is spawned and no decoder is paid for. The file is
    // handed to the renderer as a path: reading it here only to copy it across
    // the bridge would be the round trip this branch no longer pays.
    if let Some(path) = fresh_path(&root.join(&entry.thumbnail), modified) {
        return Some(png_file(path));
    }

    if cache_only {
        return None;
    }

    // Before the failure directories: a machine with no handler for this type
    // has nothing to retry, and neither `fail/` path can change that. Checking
    // them first cost two stats per scroll for every unsupported format.
    let producer = producer_for(path)?;

    // Already tried since the file last changed.
    if entry
        .failure_paths(&root)
        .iter()
        .any(|failure| is_fresh(failure, modified))
    {
        return None;
    }

    let input_uri = file_uri_for(path);

    // Video fast path: skip the shared PNG encode/decode and write raw BGRA
    // straight into the private DAE1 cache. An installed
    // `ffmpegthumbnailer` keeps its own seek/overlay semantics; `ffmpeg` uses
    // hardware decode when a device initializes, then software raw.
    if video {
        let raw = match &producer {
            Producer::Thumbnailer { exec, program } if is_ffmpegthumbnailer(program) => Some(
                ffmpegthumbnailer_raw_attempt(exec, program, &input_uri, edge, &root, &entry),
            ),
            Producer::Ffmpeg { program } => Some(raw_ffmpeg_attempt(
                program, path, &input_uri, edge, &root, &entry,
            )),
            _ => None,
        };
        if let Some(outcome) = raw {
            match outcome {
                RawOutcome::Frame(frame) => {
                    write_cached_video(private_root, path, edge, modified, &frame);
                    return Some(raw_thumbnail(frame));
                }
                RawOutcome::TimedOut => return None,
                RawOutcome::Rejected => {}
            }
        }
    }

    let outcome = attempt(
        &producer,
        path,
        &input_uri,
        &root,
        &entry,
        entry.bucket.edge(),
    );

    match outcome {
        Rendered::Frame { staged } => Some(publish(&root, &entry, staged)),
        Rendered::Rejected => {
            record_failure(&root, &entry);
            None
        }
        Rendered::TimedOut => None,
    }
}

/// The `pdftoppm` invocation for one first-page PNG. `-singlefile` writes the
/// exact output prefix plus `.png`; the staged path already carries that
/// suffix, so the prefix is the staged path without its extension.
fn pdf_command(program: &Path, input: &str, output_prefix: &Path, size: u32) -> Vec<String> {
    vec![
        program.display().to_string(),
        "-f".to_owned(),
        "1".to_owned(),
        "-l".to_owned(),
        "1".to_owned(),
        "-singlefile".to_owned(),
        "-scale-to".to_owned(),
        size.to_string(),
        "-png".to_owned(),
        input.to_owned(),
        output_prefix.display().to_string(),
    ]
}

/// Runs a producer once and reads what it wrote.
///
/// The ffmpeg fallback stages two outputs from one process: the seeked frame
/// and, as its fallback, the first frame. A `.thumbnailer` and `pdftoppm`
/// write exactly the one path named.
fn attempt(
    producer: &Producer<'_>,
    path: &str,
    input_uri: &str,
    root: &Path,
    entry: &CacheEntry,
    edge: u32,
) -> Rendered {
    match producer {
        Producer::Thumbnailer { exec, program } => {
            let Some(staged) = staged_output(root, entry) else {
                return Rendered::Rejected;
            };
            let argv = expand_exec(exec, program, input_uri, &staged, edge);
            // A handler that exits non-zero is a miss: only a zero exit with a
            // PNG-signature file counts, as it always has.
            run_and_collect(&argv, vec![staged], false)
        }
        Producer::Ffmpeg { program } => {
            let Some(seeked) = staged_output(root, entry) else {
                return Rendered::Rejected;
            };
            let Some(from_start) = staged_output(root, entry) else {
                let _ = std::fs::remove_file(&seeked);
                return Rendered::Rejected;
            };
            let argv = ffmpeg_command(program, input_uri, &seeked, &from_start, edge);
            // ffmpeg can exit non-zero because one of its two outputs ended up
            // empty while the other wrote a perfectly good frame; the file
            // signature decides.
            run_and_collect(&argv, vec![seeked, from_start], true)
        }
        Producer::Pdftoppm { program } => {
            let Some(staged) = staged_output(root, entry) else {
                return Rendered::Rejected;
            };
            let prefix = staged.with_extension("");
            let argv = pdf_command(program, path, &prefix, edge);
            run_and_collect(&argv, vec![staged], false)
        }
    }
}

/// Runs `argv` and returns the first staged file that looks like a PNG.
fn run_and_collect(argv: &[String], staged: Vec<PathBuf>, accept_failure: bool) -> Rendered {
    let succeeded = match run(argv) {
        Outcome::Succeeded => true,
        Outcome::Failed => false,
        Outcome::TimedOut => {
            for path in &staged {
                let _ = std::fs::remove_file(path);
            }
            return Rendered::TimedOut;
        }
    };
    if !succeeded && !accept_failure {
        for path in &staged {
            let _ = std::fs::remove_file(path);
        }
        return Rendered::Rejected;
    }

    let chosen = staged.iter().find(|path| produced_png(path)).cloned();
    for path in staged {
        if chosen.as_ref() != Some(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
    match chosen {
        Some(staged) => Rendered::Frame { staged },
        None => Rendered::Rejected,
    }
}

/// How a producer's run ended.
enum Outcome {
    /// Exited zero.
    Succeeded,
    /// Non-zero exit, or a spawn that never happened.
    Failed,
    /// Killed at [`PRODUCER_TIMEOUT`].
    TimedOut,
}

fn run(argv: &[String]) -> Outcome {
    let Some((program, arguments)) = argv.split_first() else {
        return Outcome::Failed;
    };

    let Ok(mut child) = Command::new(program)
        .args(arguments)
        // All three handles closed: a producer's chatter is nobody's input, and a
        // child holding a pipe this end never reads can block on its own exit.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Outcome::Failed;
    };

    match wait_within(&mut child) {
        Some(status) if status.success() => Outcome::Succeeded,
        Some(_) => Outcome::Failed,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            Outcome::TimedOut
        }
    }
}

/// Waits for the child until [`PRODUCER_TIMEOUT`] passes.
///
/// Linux wakes on a pidfd the moment the child exits, so a healthy producer
/// costs no polling sleep at all. Kernels without `pidfd_open` (before 5.3), or
/// a syscall refused by seccomp, fall back to the timed `try_wait` loop.
fn wait_within(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + PRODUCER_TIMEOUT;

    #[cfg(target_os = "linux")]
    match wait_with_pidfd(child, deadline) {
        PidfdWait::Exited(status) => return Some(status),
        PidfdWait::TimedOut => return None,
        PidfdWait::Unavailable => {}
    }

    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        std::thread::sleep(POLL_INTERVAL.min(remaining));
    }
}

/// What the pidfd half of [`wait_within`] concluded.
#[cfg(target_os = "linux")]
enum PidfdWait {
    Exited(ExitStatus),
    TimedOut,
    /// No pidfd path on this kernel, or it failed in a way that leaves the child
    /// waitable: the caller polls instead.
    Unavailable,
}

/// Waits on the child's pidfd with `poll`, which returns as soon as the process
/// exits rather than on the next 20 ms tick.
#[cfg(target_os = "linux")]
fn wait_with_pidfd(child: &mut Child, deadline: Instant) -> PidfdWait {
    let pid = child.id();
    // SAFETY: `pidfd_open` takes two integers and no pointers.
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if descriptor < 0 {
        // ESRCH means the child exited before the descriptor was opened;
        // `try_wait` still has the status. Every other error (ENOSYS, EPERM from
        // a seccomp profile) hands the wait back to the polling loop.
        if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return match child.try_wait() {
                Ok(Some(status)) => PidfdWait::Exited(status),
                _ => PidfdWait::Unavailable,
            };
        }
        return PidfdWait::Unavailable;
    }
    // SAFETY: `pidfd_open` returned a descriptor this process owns.
    let descriptor = unsafe { OwnedFd::from_raw_fd(descriptor as libc::c_int) };

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return PidfdWait::TimedOut;
        }
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut poll = libc::pollfd {
            fd: descriptor.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized `pollfd` is valid for the duration of the call.
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready == 0 {
            return PidfdWait::TimedOut;
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return PidfdWait::Unavailable;
        }
        if poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return PidfdWait::Unavailable;
        }
        match child.try_wait() {
            Ok(Some(status)) => return PidfdWait::Exited(status),
            // The descriptor can become readable just before the zombie is
            // visible to `waitpid`; the next poll is already satisfied.
            Ok(None) => continue,
            Err(_) => return PidfdWait::Unavailable,
        }
    }
}

/// Whether a produced file is a non-empty PNG.
///
/// The signature check is the boundary. A handler is asked for a `.png` name and
/// picks its encoder from that extension, but the bytes come back from a program
/// somebody else wrote, and the protocol serves them labelled `image/png` — so a
/// handler that ignored the extension would be a broken image in the listing
/// rather than the miss it is here.
///
/// Only the signature is read: the file is published as a path, so reading the
/// whole frame here would be work the renderer repeats.
fn produced_png(staged: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(staged) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() < PNG_SIGNATURE.len() as u64 {
        return false;
    }
    let Ok(mut file) = File::open(staged) else {
        return false;
    };
    let mut signature = [0u8; PNG_SIGNATURE.len()];
    std::io::Read::read_exact(&mut file, &mut signature).is_ok() && signature == PNG_SIGNATURE
}

fn png_file(path: PathBuf) -> Thumbnail {
    Thumbnail {
        mime: "image/png",
        bytes: Vec::new(),
        path: Some(path),
        bitmap: None,
        bgra: false,
    }
}

fn png_bytes(bytes: Vec<u8>) -> Thumbnail {
    Thumbnail {
        mime: "image/png",
        bytes,
        path: None,
        bitmap: None,
        bgra: false,
    }
}

/// Moves a rendered thumbnail into the shared cache and hands back its path.
///
/// Renamed rather than copied, so an entry appears in the cache complete or not at
/// all — a viewer reading the same directory concurrently never sees half a PNG.
/// The renderer opens the published file itself, so the frame is never read and
/// copied across the bridge. Failing to publish is not a failure to thumbnail:
/// the cache directory may be unwritable, and the frame in hand is still the
/// answer the request wants (at the cost of the one read that path avoids).
fn publish(root: &Path, entry: &CacheEntry, staged: PathBuf) -> Thumbnail {
    let destination = root.join(&entry.thumbnail);
    if std::fs::rename(&staged, &destination).is_ok() {
        return png_file(destination);
    }

    let bytes = std::fs::read(&staged).unwrap_or_default();
    let _ = std::fs::remove_file(&staged);
    png_bytes(bytes)
}

/// The path a producer writes to.
///
/// Inside the destination bucket, so publishing is a rename on one filesystem
/// rather than a copy across the `/tmp`-is-tmpfs split, and named so nothing else
/// reads it as a cached thumbnail — a half-written file must not be the one the
/// next viewer loads.
fn staged_output(root: &Path, entry: &CacheEntry) -> Option<PathBuf> {
    staged_output_with_extension(root, entry, "png")
}

fn staged_output_with_extension(
    root: &Path,
    entry: &CacheEntry,
    extension: &str,
) -> Option<PathBuf> {
    let directory = root.join(&entry.thumbnail);
    let directory = directory.parent()?;
    std::fs::create_dir_all(directory).ok()?;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    Some(directory.join(format!(
        ".dae-thumbnail-{}-{}.{extension}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )))
}

/// Whether `file` exists and is at least as new as its source.
fn is_fresh(file: &Path, modified: Option<SystemTime>) -> bool {
    fresh_metadata(file, modified).is_some()
}

fn fresh_path(file: &Path, modified: Option<SystemTime>) -> Option<PathBuf> {
    // An empty file is a producer that died mid-write, not a thumbnail; the old
    // read path rejected it by reading zero bytes, and the stat can do the same
    // without the read.
    fresh_metadata(file, modified)
        .filter(|metadata| metadata.len() > 0)
        .map(|_| file.to_path_buf())
}

/// The metadata of a fresh cache file, or `None` when it is missing, not a file,
/// or older than its source.
fn fresh_metadata(file: &Path, modified: Option<SystemTime>) -> Option<std::fs::Metadata> {
    let metadata = std::fs::metadata(file).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let fresh = match (metadata.modified().ok(), modified) {
        (Some(cached), Some(source)) => cached >= source,
        // A source that cannot be dated cannot be shown to be newer than the
        // cached copy, which is the ordinary reading of the rule — and an exotic
        // filesystem is a reason to serve a possibly stale frame, not a reason to
        // spawn a decoder on every scroll.
        (Some(_), None) => true,
        (None, _) => false,
    };
    fresh.then_some(metadata)
}

/// Records that this file produced nothing, so the next request does not try.
fn record_failure(root: &Path, entry: &CacheEntry) {
    let directory = root.join(FAIL_DIR);
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    // An empty file is the record; its mtime is the statement about when the
    // failure was last true.
    let Some(name) = entry.failure.file_name() else {
        return;
    };
    let _ = File::create(directory.join(name));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    /// A directory of this test's own, removed when it ends. Per-test rather than
    /// per-run because the binary runs these in parallel.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let directory = std::env::temp_dir().join(format!(
                "dae-thumbnailer-test-{}-{}-{name}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&directory).expect("create the scratch directory");
            Self(directory)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// A file stamped `modified`, which is how the freshness rule gets a
        /// source older than the thumbnail made from it.
        fn file(&self, name: &str, bytes: &[u8], modified: SystemTime) -> PathBuf {
            let path = self.path(name);
            let mut handle = File::create(&path).expect("write the scratch file");
            handle.write_all(bytes).expect("fill the scratch file");
            handle
                .set_modified(modified)
                .expect("stamp the scratch file");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sizes_map_to_their_bucket_and_its_edge() {
        assert_eq!(Bucket::for_size(44), Bucket::Normal);
        assert_eq!(Bucket::for_size(128), Bucket::Normal);
        // The boundary is the bucket's edge, not its middle: one pixel over
        // belongs to the next directory.
        assert_eq!(Bucket::for_size(129), Bucket::Large);
        assert_eq!(Bucket::for_size(256), Bucket::Large);
        assert_eq!(Bucket::for_size(257), Bucket::XLarge);
        assert_eq!(Bucket::for_size(512), Bucket::XLarge);
        assert_eq!(Bucket::for_size(513), Bucket::XXLarge);

        // The directory names every other writer on the desktop uses; inventing
        // `huge` here would put our output where nobody looks.
        assert_eq!(
            [
                Bucket::Normal.directory(),
                Bucket::Large.directory(),
                Bucket::XLarge.directory(),
                Bucket::XXLarge.directory()
            ],
            ["normal", "large", "x-large", "xx-large"]
        );
        assert_eq!(Bucket::Normal.edge(), 128);
        assert_eq!(Bucket::XXLarge.edge(), 1024);
    }

    /// The digest is asserted against `md5sum` on the URI GLib produces, not
    /// against this module's own helper, so a change to either half of the key is
    /// caught rather than restated.
    #[test]
    fn keys_a_normal_thumbnail_on_the_uri_alone() {
        let entry = CacheEntry::for_path("/tmp/x.mp4", 128);

        assert_eq!(
            entry.thumbnail,
            PathBuf::from("normal/df913687c5b473efcc4df2a445c2f347.png")
        );
        assert_eq!(
            entry.failure,
            PathBuf::from("fail/df913687c5b473efcc4df2a445c2f347.png")
        );
    }

    #[test]
    fn a_larger_bucket_carries_the_basename_too() {
        let entry = CacheEntry::for_path("/tmp/x.mp4", 512);

        // Two renderings of one file must not land on one path, and the basename
        // is the spec's answer rather than a digest of the size.
        assert_eq!(
            entry.thumbnail,
            PathBuf::from("x-large/df913687c5b473efcc4df2a445c2f347-x.mp4.png")
        );
        assert_ne!(
            CacheEntry::for_path("/tmp/x.mp4", 512).thumbnail,
            CacheEntry::for_path("/tmp/x.mp4", 1024).thumbnail
        );
    }

    /// What makes reading another application's thumbnail possible. The escapes
    /// are GLib's observed behaviour — measured against `g_filename_to_uri` over
    /// the whole printable-ASCII range, not guessed — and `url::Url::from_file_path`
    /// differs from it on `@`, `(` and `,`. A stricter key is a cache that silently
    /// never hits.
    #[test]
    fn escapes_a_path_the_way_glib_does() {
        assert_eq!(file_uri_for("/tmp/x.mp4"), "file:///tmp/x.mp4");
        assert_eq!(file_uri_for("/tmp/a b.mp4"), "file:///tmp/a%20b.mp4");
        assert_eq!(file_uri_for("/tmp/a%b.mp4"), "file:///tmp/a%25b.mp4");
        assert_eq!(file_uri_for("/tmp/a#b.mp4"), "file:///tmp/a%23b.mp4");
        assert_eq!(file_uri_for("/tmp/a;b.mp4"), "file:///tmp/a%3Bb.mp4");
        assert_eq!(file_uri_for("/tmp/中.mp4"), "file:///tmp/%E4%B8%AD.mp4");

        // Passed through, because GLib passes them through.
        for character in [
            '@', '(', ')', ',', ':', '=', '+', '*', '!', '~', '$', '&', '\'',
        ] {
            let path = format!("/tmp/a{character}b.mp4");
            assert!(
                file_uri_for(&path).contains(character),
                "{character} was escaped: {}",
                file_uri_for(&path)
            );
        }

        // Escaped, in the same sweep, with the hex in the uppercase GLib writes.
        for (character, code) in [
            ('"', "%22"),
            ('<', "%3C"),
            ('>', "%3E"),
            ('?', "%3F"),
            ('[', "%5B"),
            ('\\', "%5C"),
            (']', "%5D"),
            ('^', "%5E"),
            ('`', "%60"),
            ('{', "%7B"),
            ('|', "%7C"),
            ('}', "%7D"),
        ] {
            let path = format!("/tmp/a{character}b.mp4");
            assert_eq!(file_uri_for(&path), format!("file:///tmp/a{code}b.mp4"));
        }
    }

    #[test]
    fn covers_the_declared_type_and_its_bucket_glob() {
        let declared = vec![
            "video/mp4".to_owned(),
            "image/*".to_owned(),
            "no-slash".to_owned(),
        ];

        assert!(covers(&declared, "video/mp4"));
        assert!(covers(&declared, "image/png"));
        // No inheritance: a handler for one subtype does not claim its sibling.
        assert!(!covers(&declared, "video/quicktime"));
        assert!(!covers(&declared, "text/plain"));
        // A declared type with no slash is not a bucket glob.
        assert!(!covers(&declared, "no-slash-too"));
        assert!(!covers(&[], "video/mp4"));
    }

    /// The bug this table exists to prevent, stated as the assertion that would
    /// have caught it: a type `mime_guess` has never heard of still has to reach
    /// the handler that declares it.
    ///
    /// `mime_guess` answers an unknown extension with `application/octet-stream`
    /// rather than with nothing, so the miss was invisible — `producer_for` read
    /// it as "no handler claims this file" and answered 404 for a `.qoi` that
    /// `glycin-thumbnailer` renders happily. The type is matched against a
    /// handler's `MimeType=` list, so the names below have to be the ones the
    /// shipped `.thumbnailer` files declare, not the ones that read best.
    #[test]
    fn a_type_mime_guess_does_not_know_still_reaches_its_handler() {
        for (extension, mime) in EXTENSION_MIMES {
            let path = format!("/tmp/frame.{extension}");
            assert_eq!(
                mime_for(&path).as_deref(),
                Some(*mime),
                "{extension} must not fall through to {OCTET_STREAM}"
            );

            // The declared list glycin ships for exactly these, verbatim.
            let shipped = vec![
                "image/qoi".to_owned(),
                "image/x-exr".to_owned(),
                "image/vnd-ms.dds".to_owned(),
            ];
            assert!(covers(&shipped, mime), "no shipped handler declares {mime}");
        }
    }

    /// Everything `mime_guess` does know still goes through it, so the table can
    /// only ever be a fallback and never a second opinion.
    #[test]
    fn a_known_type_is_left_to_the_shared_database() {
        for (path, expected) in [
            ("/tmp/a.jpg", "image/jpeg"),
            ("/tmp/a.png", "image/png"),
            ("/tmp/a.avif", "image/avif"),
            ("/tmp/a.jxl", "image/jxl"),
            ("/tmp/a.mp4", "video/mp4"),
            ("/tmp/A.JPG", "image/jpeg"),
        ] {
            assert_eq!(mime_for(path).as_deref(), Some(expected), "{path}");
        }

        // An extension nobody knows is still answered, so the caller gets a
        // type to compare against rather than a hole in the lookup.
        assert_eq!(mime_for("/tmp/frame.zzz").as_deref(), Some(OCTET_STREAM));
        // And a path with no extension has nothing to guess from at all.
        assert_eq!(mime_for("/tmp/frame"), None);
    }

    /// The shape Arch's `ffmpegthumbnailer` package ships, with `sh` standing
    /// in for the handler: every Unix session has it on PATH, so the parse is
    /// tested without depending on what the host happens to have installed.
    #[cfg(unix)]
    #[test]
    fn reads_a_declared_thumbnailer() {
        let parsed = parse_thumbnailer(
            "[Thumbnailer Entry]\n\
             TryExec=sh\n\
             Exec=/bin/sh -i %i -o %o -s %s -f\n\
             MimeType=video/mp4;video/quicktime;\n",
        )
        .expect("an entry with an installed handler");

        assert_eq!(parsed.exec, "/bin/sh -i %i -o %o -s %s -f");
        assert_eq!(
            parsed.program,
            Path::new("/bin/sh"),
            "the first word is resolved when the list is read, not per request"
        );
        // Lowercased on the way in, because shipped files write `audio/AMR`
        // beside `video/mp4` and the lookup mime is lowercase.
        assert_eq!(parsed.mime_types, ["video/mp4", "video/quicktime"]);
    }

    /// `TryExec=` is the spec's way of saying "this handler may not be here"; a
    /// machine without it must answer with an icon rather than a failed spawn per
    /// file, which is why the check runs when the list is built and not per
    /// request.
    #[test]
    fn rejects_a_thumbnailer_whose_handler_is_not_installed() {
        assert!(
            parse_thumbnailer(
                "[Thumbnailer Entry]\n\
                 Exec=dae-no-such-thumbnailer-zzz -i %i -o %o -s %s\n\
                 MimeType=video/mp4;\n"
            )
            .is_none()
        );

        assert!(
            parse_thumbnailer(
                "[Thumbnailer Entry]\n\
                 TryExec=dae-no-such-thumbnailer-zzz\n\
                 Exec=/bin/sh %i %o %s\n\
                 MimeType=video/mp4;\n"
            )
            .is_none()
        );
    }

    #[test]
    fn rejects_an_entry_that_cannot_render_anything() {
        // No `MimeType=` means nothing matches it, and a `TryExec`/`Exec` pair
        // that resolves is not enough to make it useful.
        assert!(parse_thumbnailer("[Thumbnailer Entry]\nExec=/bin/sh %i %o\n").is_none());
        assert!(parse_thumbnailer("[Thumbnailer Entry]\nMimeType=;\nExec=/bin/sh %i\n").is_none());
        // The group name is the spec's; a `.desktop` handed to this parser is not
        // a thumbnailer.
        assert!(
            parse_thumbnailer("[Desktop Entry]\nType=Application\nExec=x\nMimeType=text/plain;\n")
                .is_none()
        );
    }

    /// The load-bearing one for safety: the input arrives as *one* argument no
    /// matter what it contains, because the line is never handed to a shell.
    #[test]
    fn expands_the_codes_without_letting_a_path_become_arguments() {
        let output = Path::new("/cache/normal/out.png");
        let arguments = expand_exec(
            "/bin/sh -i %i -o %o -s %s",
            Path::new("/bin/sh"),
            "file:///tmp/a; rm -rf / ;x.mp4",
            output,
            128,
        );

        assert_eq!(
            arguments,
            vec![
                "/bin/sh",
                "-i",
                "file:///tmp/a; rm -rf / ;x.mp4",
                "-o",
                "/cache/normal/out.png",
                "-s",
                "128",
            ]
        );
    }

    #[test]
    fn knows_the_input_codes_glycin_and_ffmpeg_based_handlers_each_use() {
        let output = Path::new("/o.png");

        // `%u` is what glycin's shipped lines ask for; `%i` is the spec's.
        for code in ["%i", "%u", "%f"] {
            let line = format!("/bin/sh --input {code} --output %o");
            let arguments = expand_exec(&line, Path::new("/bin/sh"), "file:///x.mp4", output, 128);
            assert_eq!(
                arguments[2], "file:///x.mp4",
                "{code} did not carry the input"
            );
        }

        // A code written into the middle of an argument still substitutes.
        assert_eq!(
            expand_exec(
                "/bin/sh --size=%s",
                Path::new("/bin/sh"),
                "file:///x.mp4",
                output,
                512
            )[1],
            "--size=512"
        );
        // `%%` is a literal percent, and an unknown code expands to nothing —
        // dropping the word after it instead would shift every code the line
        // goes on to use.
        assert_eq!(
            expand_exec(
                "/bin/sh 100%% %z --size=%s --end",
                Path::new("/bin/sh"),
                "file:///x.mp4",
                output,
                128
            ),
            ["/bin/sh", "100%", "--size=128", "--end"]
        );
    }

    #[test]
    fn seeks_past_the_black_opening_and_keeps_a_start_fallback() {
        let arguments = ffmpeg_command(
            Path::new("/usr/bin/ffmpeg"),
            "file:///x.mp4",
            Path::new("/seeked.png"),
            Path::new("/start.png"),
            256,
        );

        let inputs: Vec<usize> = arguments
            .iter()
            .enumerate()
            .filter(|(_, argument)| *argument == "-i")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(inputs.len(), 2, "one process, two input instances");
        // `-ss` before `-i` is the fast keyframe seek; after it, ffmpeg decodes
        // the whole prefix to find the frame, which is the cost this avoids.
        let seek = arguments
            .iter()
            .position(|argument| argument == "-ss")
            .expect("a seek");
        assert!(seek < inputs[0], "the seek must precede its input");
        assert_eq!(
            &arguments[seek + 1..seek + 2],
            ["1"],
            "the first candidate is one second in"
        );
        assert!(
            !arguments[inputs[1]..].iter().any(|a| a == "-ss"),
            "the fallback decodes from frame one"
        );
        assert_eq!(
            arguments
                .iter()
                .filter(|a| a.as_str() == "scale=w=256:h=256:force_original_aspect_ratio=decrease")
                .count(),
            2,
            "both candidates keep their aspect: {arguments:?}"
        );
        assert!(arguments.iter().any(|a| a == "/seeked.png"));
        assert!(arguments.iter().any(|a| a == "/start.png"));
    }

    #[test]
    fn renders_only_the_first_pdf_page_to_the_staged_prefix() {
        let arguments = pdf_command(
            Path::new("/usr/bin/pdftoppm"),
            "/tmp/report one.pdf",
            Path::new("/cache/large/.dae-thumbnail-1-2"),
            256,
        );
        assert_eq!(
            arguments,
            [
                "/usr/bin/pdftoppm",
                "-f",
                "1",
                "-l",
                "1",
                "-singlefile",
                "-scale-to",
                "256",
                "-png",
                "/tmp/report one.pdf",
                "/cache/large/.dae-thumbnail-1-2",
            ]
        );
    }

    #[test]
    fn a_producer_that_ignored_the_png_extension_is_a_miss() {
        let scratch = Scratch::new("collect");
        let written = scratch.file("out.png", b"\x89PNG\r\n\x1a\nrest", SystemTime::now());
        assert!(produced_png(&written));

        // A JPEG, and an empty file, are both reads of a handler that did not do
        // what it was asked — which the protocol must not serve as a PNG.
        let jpeg = scratch.file("jpeg.png", b"\xff\xd8\xff\xe0not a png", SystemTime::now());
        assert!(!produced_png(&jpeg));
        let empty = scratch.file("empty.png", b"", SystemTime::now());
        assert!(!produced_png(&empty));
        assert!(!produced_png(&scratch.path("absent.png")));
    }

    /// The freshness rule, which is the only invalidation a shared thumbnail
    /// directory has: the key carries no mtime.
    #[test]
    fn a_thumbnail_outlives_its_source_only_if_it_is_newer() {
        let scratch = Scratch::new("fresh");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let new = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000);

        let thumb = scratch.file("thumb.png", b"pixels", new);
        assert!(
            is_fresh(&thumb, Some(old)),
            "the file predates the thumbnail"
        );
        assert!(
            !is_fresh(&thumb, Some(new + Duration::from_secs(1))),
            "the file was replaced"
        );
        // A source that cannot be dated cannot be shown to be newer, so the
        // cached frame stands.
        assert!(is_fresh(&thumb, None));
        assert!(!is_fresh(&scratch.path("absent.png"), Some(old)));

        assert_eq!(
            fresh_path(&thumb, Some(old)).expect("a fresh path"),
            thumb,
            "a hit hands back the cached file, not its bytes"
        );
        assert!(fresh_path(&thumb, Some(new + Duration::from_secs(1))).is_none());
        assert_eq!(
            std::fs::read(fresh_path(&thumb, Some(old)).expect("read")).unwrap(),
            b"pixels"
        );

        // A zero-byte file is a dead producer, and the path handoff must not
        // turn it into a decode the old read path would have skipped.
        let empty = scratch.file("empty.png", b"", new);
        assert!(fresh_path(&empty, Some(old)).is_none());
    }

    #[test]
    fn a_failure_is_recorded_under_the_spec_path() {
        let scratch = Scratch::new("fail");
        let entry = CacheEntry::for_path("/tmp/x.mp4", 512);
        record_failure(&scratch.path("thumbnails"), &entry);

        let recorded = scratch.path("thumbnails").join(&entry.failure);
        assert!(recorded.is_file(), "{recorded:?}");
        assert_eq!(recorded.metadata().expect("size").len(), 0);
        // And it is what a later request reads before spawning anything.
        assert!(entry.failure_paths(&scratch.path("thumbnails")).len() >= 2);
    }

    #[cfg(unix)]
    #[test]
    fn finds_a_program_the_way_a_shell_would() {
        use std::ffi::OsStr;

        // Which directory holds `sh` is the host's business (`/bin` and `/usr/bin`
        // are the same tree on some, and the search order is theirs), so the test
        // pins the contract rather than the path.
        let found = which("sh").expect("`sh` is on PATH for any Unix session");
        assert_eq!(found.file_name(), Some(OsStr::new("sh")));
        assert!(found.is_file());
        assert_eq!(which("dae-no-such-program-zzz"), None);
        // An absolute path is taken as written, and a directory is not a program.
        assert!(resolve_program("sh").is_some());
        assert!(resolve_program("/tmp").is_none());
        assert!(resolve_program("dae-no-such-program-zzz").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_finished_child_is_reaped_through_its_pidfd_when_available() {
        let mut child = Command::new("sh")
            .args(["-c", "exit 7"])
            .spawn()
            .expect("spawn sh");

        match wait_with_pidfd(&mut child, Instant::now() + Duration::from_secs(5)) {
            PidfdWait::Exited(status) => assert_eq!(status.code(), Some(7)),
            PidfdWait::TimedOut => panic!("the child did not exit within the deadline"),
            // An old kernel or a seccomp profile; this test still owns the child.
            PidfdWait::Unavailable => {
                assert_eq!(child.wait().expect("reap the child").code(), Some(7));
            }
        }
    }

    /// Prints the costs the three changes in this section remove: the per-request
    /// `PATH` scan, the 20 ms polling floor under a producer, and the full read
    /// of a cache hit.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib --release -- --ignored --nocapture reports_thumbnail_pipeline_costs
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "prints thumbnail pipeline timings against the host"]
    fn reports_thumbnail_pipeline_costs() {
        use std::hint::black_box;
        use std::time::Instant;

        let median_us = |body: &dyn Fn()| -> f64 {
            let mut samples = Vec::with_capacity(15);
            for _ in 0..15 {
                let started = Instant::now();
                body();
                samples.push(started.elapsed().as_secs_f64() * 1e6);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        };

        // Warm the process-wide list before timing the cached path.
        let Some(producer) = producer_for("/tmp/x.mp4") else {
            panic!("the host has no video thumbnailer for this measurement");
        };

        let resolve_us = median_us(&|| {
            black_box(resolve_program("ffmpegthumbnailer"));
        });
        let command_us = median_us(&|| {
            black_box(match &producer {
                Producer::Thumbnailer { exec, program } => expand_exec(
                    exec,
                    program,
                    "file:///tmp/x.mp4",
                    Path::new("/tmp/out.png"),
                    128,
                ),
                Producer::Ffmpeg { program } => ffmpeg_command(
                    program,
                    "file:///tmp/x.mp4",
                    Path::new("/tmp/seeked.png"),
                    Path::new("/tmp/start.png"),
                    128,
                ),
                Producer::Pdftoppm { program } => pdf_command(
                    program,
                    "/tmp/x.pdf",
                    Path::new("/tmp/out"),
                    128,
                ),
            });
        });

        let spawn_sleeper = || {
            Command::new("sh")
                .args(["-c", "sleep 0.005"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn sh")
        };

        let pidfd_ms = median_us(&|| {
            let mut child = spawn_sleeper();
            black_box(wait_within(&mut child).expect("the child exited"));
        }) / 1e3;

        let polling_ms = median_us(&|| {
            let mut child = spawn_sleeper();
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => {}
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }) / 1e3;

        let scratch = Scratch::new("bench");
        let cached = scratch.file("cached.png", &[0u8; 32 * 1024], SystemTime::now());
        let stat_us = median_us(&|| {
            black_box(fresh_path(&cached, Some(SystemTime::UNIX_EPOCH)));
        });
        let read_us = median_us(&|| {
            black_box(std::fs::read(&cached).expect("read the cache file"));
        });

        println!();
        println!("thumbnail pipeline on this host (median of 15)");
        println!("  resolve a thumbnailer    {resolve_us:>8.1} us (the old per-request PATH scan)");
        println!("  producer_for + build     {command_us:>8.1} us (both programs cached)");
        println!("  pidfd wait (5 ms child)  {pidfd_ms:>8.2} ms");
        println!("  polling wait (5 ms child){polling_ms:>8.2} ms");
        println!("  cache-hit stat           {stat_us:>8.1} us");
        println!("  cache-hit read (32 KiB)  {read_us:>8.1} us");
    }

    /// The whole chain once, against the host's real producers: generate a
    /// clip, render it through the installed video thumbnailer, and prove the
    /// raw frame lands in the private DAE1 cache and is served from it on the
    /// second request. Hosts without the raw video path still prove the generic
    /// shared-cache behavior.
    ///
    /// ```bash
    /// cargo test -p dae-core --lib -- --ignored --nocapture an_end_to_end_video_thumbnail_is_a_cache_path
    /// ```
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs ffmpeg and a video .thumbnailer on the host"]
    fn an_end_to_end_video_thumbnail_is_a_cache_path() {
        let Some(ffmpeg) = which("ffmpeg") else {
            eprintln!("skipped: no ffmpeg on PATH");
            return;
        };
        let Some(producer) = producer_for("/tmp/x.mp4") else {
            eprintln!("skipped: no video thumbnailer installed");
            return;
        };

        let scratch = Scratch::new("e2e");
        let video = scratch.path("clip.mp4");
        let generated = Command::new(ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.3:size=64x64:rate=10",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&video)
            .status();
        if !generated.is_ok_and(|status| status.success()) {
            eprintln!("skipped: could not generate a test video");
            return;
        }

        let path = video.to_str().expect("a UTF-8 temp path");
        let modified = std::fs::metadata(&video)
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        let raw_path = matches!(&producer, Producer::Ffmpeg { .. })
            || matches!(&producer, Producer::Thumbnailer { program, .. } if is_ffmpegthumbnailer(program));

        assert!(
            extract(path, 128, modified, true).is_none(),
            "a cache-only miss must not spawn a producer"
        );
        let first = extract(path, 128, modified, false).expect("the host produced a frame");
        if raw_path {
            let bitmap = first.bitmap.expect("raw frame carries its geometry");
            assert!(bitmap.width > 0 && bitmap.height > 0);
            assert!(first.bgra);
            assert!(first.path.is_none());
            assert_eq!(
                first.bytes.len(),
                usize::try_from(bitmap.stride).unwrap() * usize::try_from(bitmap.height).unwrap()
            );

            let private = cache::cache_root().expect("private cache root");
            let key = cache::video_key(path, 128, modified).expect("video cache key");
            let cached = private.join(format!("{key}.rgba"));
            assert!(cached.is_file(), "{cached:?}");

            let second =
                extract(path, 128, modified, false).expect("the second request hits the cache");
            assert!(second.path.is_none());
            assert_eq!(second.bytes, first.bytes);
            assert_eq!(second.bitmap, first.bitmap);
            let cached_only = extract(path, 128, modified, true)
                .expect("a cache-only hit serves the raw entry");
            assert_eq!(cached_only.bytes, first.bytes);

            let _ = std::fs::remove_file(cached);
        } else {
            assert!(
                first.bytes.is_empty(),
                "a published frame travels as a cache path"
            );
            let cached = first.path.expect("a cache path");
            assert!(cached.is_file(), "{cached:?}");

            let second =
                extract(path, 128, modified, false).expect("the second request hits the cache");
            assert_eq!(second.path.as_deref(), Some(cached.as_path()));
            assert!(second.bytes.is_empty());

            let _ = std::fs::remove_file(cached);
        }

        for failure in CacheEntry::for_path(path, 128)
            .failure_paths(&cache_home().expect("a cache home").join(THUMBNAIL_DIR))
        {
            let _ = std::fs::remove_file(failure);
        }
    }

    #[test]
    fn raw_ffmpeg_command_keeps_the_seek_and_bgra_contract() {
        let vaapi = ffmpeg_raw_command(
            Path::new("/usr/bin/ffmpeg"),
            "file:///x.mp4",
            128,
            Some("1"),
            Some(HwAccel::Vaapi),
        );
        assert_eq!(
            &vaapi[vaapi.len() - 5..],
            ["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"]
        );
        assert!(vaapi.windows(2).any(|pair| pair == ["-hwaccel", "vaapi"]));
        let seek = vaapi
            .iter()
            .position(|argument| argument == "-ss")
            .expect("a seek");
        let input = vaapi
            .iter()
            .position(|argument| argument == "-i")
            .expect("an input");
        assert!(seek < input, "the seek must precede its input");
        assert_eq!(&vaapi[seek + 1], "1");
        let filter = vaapi
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .expect("a filter");
        assert!(filter.contains("scale_vaapi=w=128:h=128"));
        assert!(filter.contains("hwdownload,format=nv12,format=bgra,showinfo"));

        let software = ffmpeg_raw_command(
            Path::new("/usr/bin/ffmpeg"),
            "file:///x.mp4",
            128,
            None,
            None,
        );
        assert!(!software.iter().any(|argument| argument == "-hwaccel"));
        assert!(!software.iter().any(|argument| argument == "-ss"));
        let filter = software
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .expect("a filter");
        assert_eq!(
            filter,
            "scale=w=128:h=128:force_original_aspect_ratio=decrease,format=bgra,showinfo"
        );
    }

    #[test]
    fn raw_ffmpeg_pair_keeps_both_candidates_in_one_process() {
        let command = ffmpeg_raw_pair_command(
            Path::new("/usr/bin/ffmpeg"),
            "file:///x.mp4",
            128,
            None,
            Path::new("/cache/start.raw"),
        );
        assert_eq!(
            command.iter().filter(|argument| *argument == "-i").count(),
            2,
            "one process handles both candidates"
        );
        assert_eq!(
            command.iter().filter(|argument| *argument == "-map").count(),
            2
        );
        let first_input = command.iter().position(|argument| argument == "-i").unwrap();
        let seek = command.iter().position(|argument| argument == "-ss").unwrap();
        assert!(seek < first_input, "the seek must precede its input");
        assert!(command.iter().any(|argument| argument == "pipe:1"));
        assert!(command.iter().any(|argument| argument == "/cache/start.raw"));
        assert_eq!(
            command
                .iter()
                .filter(|argument| argument.contains("scale=w=128:h=128"))
                .count(),
            2
        );
    }

    #[test]
    fn parses_raw_frame_dimensions_from_both_decoders() {
        let showinfo =
            b"[Parsed_showinfo_4 @ 0x1] n: 1 pts: 0 fmt:bgra cl:left sar:1/1 s:96x54 i:P\n";
        assert_eq!(parse_showinfo_dimensions(showinfo), Some((96, 54)));
        assert_eq!(parse_showinfo_dimensions(b"nothing here"), None);

        let thumbnailer = b"[thumb_scale @ 0x1] w:1920 h:1080 -> w:54 h:96 fmt:rgb24 csp:gbr\n";
        assert_eq!(parse_rgb_dimensions(thumbnailer), Some((54, 96)));
        assert_eq!(parse_rgb_dimensions(b"[thumb_scale @ 0x1] w:1 h:1\n"), None);
    }

    #[test]
    fn rgb_pixels_convert_to_opaque_bgra() {
        let bgra = rgb_to_bgra(&[1, 2, 3, 4, 5, 6], 2, 1).expect("two pixels");
        assert_eq!(bgra, vec![3, 2, 1, 0xff, 6, 5, 4, 0xff]);
        assert!(rgb_to_bgra(&[1, 2, 3], 2, 1).is_none(), "short input");
        assert!(rgb_to_bgra(&[], 0, 1).is_none(), "empty geometry");
    }

    /// The spawn half of the module, which nothing above touches: a producer that
    /// really runs, really writes where `%o` pointed, and really ends up at the
    /// path another application would read.
    ///
    /// Stubbed rather than ffmpeg or glycin because those are the host's, not the
    /// test's — the machine this runs on may have neither, and the point here is
    /// the argv, the staging directory and the rename, not the decoder.
    #[cfg(unix)]
    #[test]
    fn a_producer_frame_is_staged_then_renamed_into_the_cache() {
        let scratch = Scratch::new("pipeline");
        let script = scratch.path("producer.sh");
        // The octal escapes are printf's, and the bytes are a PNG header so
        // `collect` accepts the frame the way it accepts a real one.
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '\\211PNG\\r\\n\\032\\nstub' > \"$1\"\n",
        )
        .expect("write the stub producer");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("make the stub producer runnable");

        let root = scratch.path("thumbnails");
        let entry = CacheEntry::for_path("/tmp/x.mp4", 256);
        let exec = format!("{} %o", script.display());
        let producer = Producer::Thumbnailer {
            exec: &exec,
            program: &script,
        };

        let staged = match attempt(
            &producer,
            "/tmp/x.mp4",
            "file:///tmp/x.mp4",
            &root,
            &entry,
            256,
        ) {
            Rendered::Frame { staged } => staged,
            _ => panic!("the stub producer ran nothing"),
        };
        // Staged inside the bucket it will be published into, and not under a name
        // a viewer would pick up.
        assert_eq!(
            staged.parent(),
            Some(root.join(&entry.thumbnail).parent().unwrap())
        );
        assert!(
            staged
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".dae-")
        );

        let published = root.join(&entry.thumbnail);
        let thumbnail = publish(&root, &entry, staged.clone());
        assert_eq!(
            thumbnail.path.as_deref(),
            Some(published.as_path()),
            "a published frame travels as the cache path"
        );
        assert!(
            thumbnail.bytes.is_empty(),
            "the frame is not read into memory on the way out"
        );
        assert_eq!(
            std::fs::read(&published).expect("published"),
            b"\x89PNG\r\n\x1a\nstub"
        );
        assert!(!staged.exists(), "the staged file outlived the rename");

        // And the next request is a path handoff, not a spawn or a read.
        assert_eq!(
            fresh_path(&published, Some(SystemTime::UNIX_EPOCH)).expect("cache hit"),
            published
        );
    }

    /// A handler that exits non-zero is a miss the module records, not one it
    /// retries at every scroll.
    #[cfg(unix)]
    #[test]
    fn a_producer_that_fails_leaves_no_frame_and_records_the_miss() {
        let scratch = Scratch::new("failing");
        let script = scratch.path("producer.sh");
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").expect("write the stub producer");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("make the stub producer runnable");

        let root = scratch.path("thumbnails");
        let entry = CacheEntry::for_path("/tmp/x.mp4", 128);
        let exec = format!("{} %o", script.display());
        let rendered = attempt(
            &Producer::Thumbnailer {
                exec: &exec,
                program: &script,
            },
            "/tmp/x.mp4",
            "file:///tmp/x.mp4",
            &root,
            &entry,
            128,
        );
        assert!(matches!(rendered, Rendered::Rejected), "got {rendered:?}");

        record_failure(&root, &entry);
        assert!(root.join(&entry.failure).is_file());
    }
}
