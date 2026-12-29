# Architecture

High-level layout, engine boundary, performance methodology, appearance
defaults, and decision log overview for `dae`.

The Tauri 2 + React 19 shell this repository originally grew up with was
removed on 2026-11-01 once the Qt Quick shell reached feature parity; see
[`decisions/engine-qt-quick.md`](decisions/engine-qt-quick.md) §9.13. The Qt
bridge has since migrated onto Qt Bridge (`qtbridge` + `cxx`); see
[`decisions/qtbridge-migration.md`](decisions/qtbridge-migration.md).

## Where Things Live

- **`apps/dae/`** — the binary. `src/main.rs` creates the application and QML
  engine; `build.rs` embeds QML/i18n/font/shader resources, synthesizes the
  `dae` QML module metadata for tooling, and drives `qmlcachegen`, `qmltc`, and
  `qmllint`; `cpp/` holds the QML cache registration anchor.
- **`crates/dae-core/`** — engine-agnostic domain logic with no Qt dependency:
  - Filesystem backends (`local`, `sftp`, `smb`, `ftp`, `webdav`, `s3`, `rclone`,
    `archive` / `archive_view`, `cloud`).
  - Shared directory-listing row model (`fs/entry_codec.rs`).
  - File utilities (`diff`, `image_tools`, `split_combine`, `bulk_rename`,
    `duplicates`, `space_analyzer`, `checksums`, `compare`, `structured_preview`,
    `font_meta`, `templates`, `workspaces`, `tags`, `trash_view`).
  - Process/system services (`pty`, `ghostty_vt`, `document`, `thumbnails`,
    `search`, `search_index`, `file_index`, `update`, `config_bundle`,
    `settings`).
  - `ghostty-vt/` holds the pinned `libghostty-vt` version and Windows DLL.
- **`crates/dae-qt/`** — the Qt Quick shell bridge (the only crate allowed to
  depend on Qt):
  - QML-facing models and singleton controllers (`workspace`, `model`,
    `terminal`, `appearance`, `preferences`, `preview`, `properties`,
    `search_model`, `git_branch_model`, `tags`, `workspace_store`,
    `bulk_rename_bridge`, `file_tools_bridge`, `compare_bridge`, `diff_bridge`,
    `updater`, `file_chooser`).
  - `cpp/` for platform-specific code: window chrome and hit testing, materials,
    IME focus guard, QRhi terminal renderer (`terminal_item.cpp`), native
    `IPreviewHandler` hosting (`preview_host.cpp`), document/image providers
    (`image_provider.cpp`), macOS menu/platform reads, Wayland background blur,
    and direct `.ts` translation loading (`translator.cpp`).
- **`qml/`** — the QML interface (`Theme.qml` is the token source of truth):
  - Main shell decomposed into `ShellWindow.qml`, `ShellToolbar.qml`,
    `ShellStatusBar.qml`, `ShellInspector.qml`, `ShellSplitPane.qml`,
    `ShellSplitQuickBar.qml`, `ShellCompareBanner.qml`, `ShellContextMenus.qml`,
    `ShellDialogs.qml`, and `ShellShortcuts.qml`.
  - Listing surface decomposed into `FileList.qml`, `FileListHeader.qml`,
    `FileListInlineRename.qml`, `ListRow.qml`, `FileGrid.qml`, and
    `ColumnView.qml`.
  - Modular settings pages (`SettingsPanel.qml` + `Settings*Page.qml`), tool
    dialogs, previews, `i18n/dae_*.ts` (9 languages), and `shaders/`.
- **`scripts/`** — packaging, signing, icon generation, `libghostty-vt` build,
  PGO/BOLT, `qmllint`, and accessibility audit scripts.
- **`bench/`** — standalone microbenchmarks and verification harnesses
  (`text-render-check`, `pixel-audit`, `io-backends`, `listing-pipeline`, etc.).
- **`packaging/`** — `.desktop` entries, launcher wrapper, macOS plist and
  entitlements, and `icons/` (source artworks and derived sets).
- **`Assets/`** — MSIX tile resources Windows indexes by name.

## Performance

Changes are evaluated by measurement; [`decisions/`](decisions/README.md)
records benchmarks, trade-offs, and reopening conditions.

- **Text rendering and fonts.** Recorded in
  [`decisions/platform-performance.md`](decisions/platform-performance.md) and
  [`decisions/windows-backdrop-and-text-aa.md`](decisions/windows-backdrop-and-text-aa.md):
  Windows defaults to `NativeTextRendering` with `PreferVerticalHinting`
  (`DAE_TEXT_RENDER=qt` reverts it), fonts ship inside the binary (Google Sans
  Flex with platform CJK fallbacks), and the four-DPR pixel audit lives under
  `bench/text-render-check` and `bench/pixel-audit`.
- **Platform and backend optimisations.** Windows `SegmentHeap`,
  `NtQueryDirectoryFileEx`, background EcoQoS, Linux QRhi/mimalloc tuning, and
  shared `dae-core` caching are tracked in
  [`decisions/windows-performance-opportunities-round2.md`](decisions/windows-performance-opportunities-round2.md),
  [`decisions/linux-performance-opportunities-round5.md`](decisions/linux-performance-opportunities-round5.md),
  and
  [`decisions/backend-performance-opportunities.md`](decisions/backend-performance-opportunities.md).
- **Build-time optimisations.** Release builds enable QML AOT
  ([`qml-aot.md`](qml-aot.md)) plus optional LLVM IR PGO and Linux-only
  post-link BOLT ([`pgo-bolt.md`](pgo-bolt.md)). The C++ bridge joins the LLVM
  profile when compiled with clang matching rustc's LLVM major; prebuilt Qt is
  not profiled.

## Appearance

The shell defaults to dae's own accent colour and opaque chrome so the app looks
consistent across platforms rather than mimicking whichever desktop it runs on.

- **OS accent tracking** is opt-in: `crates/dae-qt/src/platform.rs` reads it
  (`HKCU\…\DWM!AccentColor` on Windows, `org.freedesktop.appearance accent-color`
  on Linux), `cpp/platform_watch.cpp` watches changes, and QML applies it when
  `Appearance.accent` requests `system`.
- **Window materials** (Mica / Acrylic, Wayland background effect, macOS
  vibrancy) are likewise opt-in. Category colours stay fixed so a symlink keeps
  its familiar visual cue.
- Design tokens and rationale live in
  [`ui-redesign/proposal.md`](ui-redesign/proposal.md) (§5.2, §6.1, §14) and
  [`ui-redesign/m3-2026.md`](ui-redesign/m3-2026.md).

## Decisions & Planning

- [`decisions/README.md`](decisions/README.md) — engineering decision log
  (written in Chinese), covering the Qt Quick migration, Qt Bridge port,
  directory enumeration, SFTP TOFU, thumbnail/icon pipelines, and platform
  performance rounds. Records describing only the retired WebView shell are
  archived on the `tauri` branch.
- [`architecture-optimization.md`](architecture-optimization.md) — architecture
  bottleneck audit, open-source references (Yazi, Dolphin/KIO, OpenDAL, Files,
  Nautilus), and staged modularization roadmap (Chinese).
- [`roadmap-next.md`](roadmap-next.md) — recent feature and structure roadmap
  (§1–§4 completed).
- [`product-audit-and-roadmap.md`](product-audit-and-roadmap.md) — prior P0–P2
  product audit and roadmap.
- [`files-parity.md`](files-parity.md) & [`managers-parity.md`](managers-parity.md)
  — cross-platform parity tracking against mainstream file managers.
