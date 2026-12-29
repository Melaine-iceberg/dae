# Features

Complete feature overview for `dae` (`apps/dae` + `crates/dae-core` +
`crates/dae-qt` + `qml/`).

## Tabs, Views & Selection

- **Tabs and windows.** Drag tabs between windows with a Chromium-style
  placeholder animation, pin tabs, lock a root folder, save and restore named
  workspaces, and tear tabs off into their own window on demand.
- **Views for the job.** List view (with optional tree-in-list expansion), grid
  view, Miller column view, split pane (with directory comparison and sync
  actions), flatten view, and a floating shelf.
- **Consistent inline rename.** Press `F2` (or slow double-click / context menu)
  to rename in place across list, grid, and column views with stem-only
  selection (respecting `showExtensions`), live validation, and conflict hints.
- **Conditional selection.** Select all, invert selection, select by glob
  pattern (`*`/`?`, comma or semicolon separated), select same extension, files
  only, or folders only — wired to rebindable shortcuts, the context menu, and
  the command palette.
- **Enhanced Trash.** Instant filter bar (matching name, original path, and
  Chinese pinyin), 4-column sortable headers (original timestamps and byte
  sizes), and cross-platform "Restore to…" with collision-safe renaming.
- **Tagged, sorted, grouped.** Colour tags stored in NTFS alternate data streams
  or xattrs where supported and in dae's index elsewhere, per-directory view
  layouts, grouping by name/date/size/type/tag, and an inspector pane with
  permissions and on-demand hashes.

## Locations, Remote & Archives

- **Local and virtual locations.** Mounted volumes (including unmounted Linux
  block devices via UDisks2), WSL distros, favourites, recents, and Trash.
- **Network and cloud storage.**
  - SSH/SFTP with `ssh-agent`, default `~/.ssh` keys, custom private key and
    passphrase picker, `~/.ssh/config` host alias chips (noting `ProxyJump`),
    and editing saved connections (preserving or migrating credentials).
  - SMB, FTP/FTPS, and WebDAV connections.
  - S3 / R2 / MinIO object storage and importing remotes from `rclone.conf`
    without hosting bundled OAuth secrets.
- **Archives.** Browse `.zip`, `.7z`, `.rar`, `.iso`, `.tar`, `.tar.gz`,
  `.tar.zst`, `.zst`, `.tar.xz`, and `.tar.bz2` in place with on-demand
  password prompts and incremental `.zip` write-back. Create archives with
  configurable compression levels and split volumes.

## Transfers & File Operations

- **Steerable multi-slot transfers.** Pause, cancel, and resume copies (merging
  into what already landed rather than restarting) and enforce a process-wide
  speed limit. Multiple transfer slots run concurrently so a slow SFTP copy or
  an unanswered conflict dialog only holds its own slot.
- **Refined conflict handling and verification.** Beyond replace / skip / keep
  both ("apply to all"), supports replacing only when the source is newer or
  sizes differ, side-by-side thumbnail comparisons for image conflicts,
  optional post-copy SHA-256 verification, and queue concurrency modes
  (`parallel`, `same_drive_serial`, `serial`).
- **Progress and elevation.** Material 2026 task progress card with wavy
  indicators alongside the transfer queue. Operations requiring higher
  privileges replay only that single operation via an elevated copy of the
  binary rather than elevating the whole app.
- **File Locksmith.** "Check what's using it" inspects which processes hold
  selected files (recursing into selected folders), names them with PIDs on
  delete failures, and provides a two-click terminate flow while refusing to
  kill dae itself.
- **Templates and New File.** Built-in starter templates (Markdown, plain text,
  JSON, Shell/PowerShell script) plus user-configured template folders (whole
  directory trees copy recursively and undo/redo preserve the template). The
  New File dialog remembers recently used extensions as quick chips.
- **Advanced filesystem properties.** Edit creation/modification/access
  timestamps (Touch) singly or in batch, recursively apply POSIX permissions /
  owners or Windows attributes to folder contents, and explicitly create
  Symlinks, Hardlinks, or Windows Junctions (and edit existing symlink targets).

## Built-in Tools

- **Side-by-side Diff Viewer.** Line-level text diff and side-by-side image
  comparison for any two selected files or double-clicked directory comparison
  entries (`diffHash` / `newer`).
- **Image quick tools.** Lossless rotation (90°/180°), batch resize and format
  conversion (PNG/JPEG/WebP), and one-click EXIF privacy metadata stripping.
- **Split & Combine.** Split large files into fixed-size volumes (for FAT32
  limits or segmented transfers) and recombine them.
- **Bulk Rename.** Sequence, find/replace (regex & case transform), metadata
  template tokens (EXIF, dimensions, media tags, parent, timestamps), saved
  presets, and `vidir`-style external editor round-trips.
- **Disk Space Analyzer & Duplicate Finder.** Folder usage breakdown and
  duplicate grouping with optional hardlink replacement.
- **Checksums.** Generate and verify `.sha256` / `.md5` / `.sha1` manifests.

## Search, Previews, Git & Terminal

- **Search.** Name search (including inside opened archives and remote
  directories), Chinese pinyin and `/` instant directory filtering, and
  content search with whole-word matching, custom include/exclude globs,
  paginated hit loading, and cross-file find-and-replace preview. Named
  searches save text, mode, scope, and filters to the sidebar.
- **High-fidelity previews and quick edit.**
  - Full-resolution image/SVG zoom and video posters.
  - Native Windows `IPreviewHandler` hosting for PDF, Office, and PowerToys
    formats (`.qoi`, `.gcode`, `.stl`), and high-DPI page-by-page rendering
    (WinRT `Windows.Data.Pdf`, Poppler `pdfinfo`/`pdftoppm`, optional Microsoft
    Office COM or headless ONLYOFFICE `x2t` PDF export).
  - Bounded structured text fallback for `.docx`, `.xlsx`, and `.pptx`, plus
    OpenDocument (`.odt`, `.ods`, `.odp`) parsing.
  - CSV/TSV table preview, collapsible JSON/YAML tree preview, font specimen
    preview (`.ttf`, `.otf`, `.woff2`), and inline quick edit/save for plain
    text and Markdown.
- **Git panel.** Per-folder status badges, branch switching/creation,
  Fetch/Pull/Push/Sync, changed file list, quick Stage/Unstage, Commit, Stash,
  and single-file Diff viewing.
- **Integrated terminal.** A `libghostty-vt` terminal panel beside the listing,
  rendered through a QRhi glyph atlas with dirty-row scene-graph updates.

## Configuration, Localization & OS Integration

- **Human-editable configuration.** `settings.toml` holds explorer preferences,
  rebindable shortcuts, fonts, transfer defaults, templates, and custom actions.
- **One-click config bundle export/import.** Package or merge-restore shortcuts,
  custom actions, tag definitions, named workspaces, bulk-rename presets, and
  template files in a portable `.zip` archive (strictly excluding plaintext
  passwords, connection credentials, cloud accounts, and indices).
- **9 UI languages.** English, Simplified Chinese, Traditional Chinese,
  Japanese, Korean, French, German, Spanish, and Russian — backed by Qt
  Linguist `.ts` files parsed directly at runtime.
- **System-native chrome (optional).** Window backdrop materials (Mica /
  Acrylic on Windows, Wayland background effect on Linux, vibrancy on macOS)
  and OS accent colour tracking are opt-in; defaults stay opaque with dae's own
  accent. See [`ui-redesign/proposal.md`](ui-redesign/proposal.md) §14.
- **Desktop integration.** Windows taskbar Jump List ("已固定" and "常用"
  folders; see `crates/dae-qt/src/jump_list.rs`), `dae://` deep links, Linux
  `org.freedesktop.FileManager1` and XDG `FileChooser` portal support, and
  default file manager registration (portable Windows zip / Linux packages).
