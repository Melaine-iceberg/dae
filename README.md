# dae

An aesthetic desktop file manager with an integrated terminal. Built with Rust
and Qt Quick (QML + Qt Bridge / `cxx`).

## Highlights

- **Tabs, views, and workspaces.** Drag tabs between windows, pin or lock a
  root folder, save named workspaces, and switch between list (with optional
  tree-in-list expansion), grid, column, and split views with inline rename,
  directory comparison, sync actions, flatten view, and a floating shelf.
- **Local, network, cloud, and archives.** Browse mounted and unmounted
  UDisks2 volumes, WSL distros, an enhanced Trash, SSH/SFTP (custom keys and
  `~/.ssh/config`), SMB, FTP/FTPS, WebDAV, S3/R2/MinIO, and `rclone.conf`
  remotes, plus in-place archive browsing and creation (`.zip`, `.7z`, `.tar`,
  `.tar.gz`, `.tar.zst`, `.zst`, `.tar.xz`, `.tar.bz2`, and `rar`/`iso` browse)
  with encryption and incremental `.zip` write-back.
- **Steerable transfers and file tools.** Multi-slot concurrent transfers with
  pause, resume, speed limit, conflict thumbnail comparison, SHA-256 post-copy
  verification, serial/same-drive queue modes, per-operation elevation, File
  Locksmith, side-by-side text/image Diff Viewer, image rotate/convert/EXIF
  strip, split/combine large files, bulk rename, duplicate finder, disk space
  analyzer, and checksum manifests.
- **Search, previews, Git, and terminal.** Name and content search (with whole
  word, custom globs, pagination, and find/replace preview), high-fidelity
  image/PDF/Office/OpenDocument/CSV/JSON/YAML/font previews with inline text
  quick edit, a Git commit/stage/stash/diff panel, and a `libghostty-vt`
  terminal rendered via QRhi.
- **Configurable and portable.** Human-editable `settings.toml`, rebindable
  shortcuts, custom actions, built-in and custom templates, one-click `.zip`
  config bundle export/import (excluding plaintext passwords), optional OS
  accent and window backdrop materials, and 9 UI languages.

See [`docs/features.md`](docs/features.md) for the full feature breakdown.

## Install

Every release ships artifacts built from the Qt shell (`apps/dae` + `qml/`):

| Platform | Artifact | Notes |
| --- | --- | --- |
| Windows | `dae_<version>_x64.msix` | Packaged identity (`dae://` owned by manifest); updates via new MSIX package. Cannot register as default folder handler due to MSIX registry virtualization. |
| Windows | `dae-<version>-windows-x86_64.zip` | Portable build with self-updates from `latest-qt.json`. Use this if you want dae as the default folder handler. |
| Linux (`x86_64` / `aarch64`) | `dae_<version>_{amd64,arm64}.deb`, `dae-<version>-1.{x86_64,aarch64}.rpm` | Install with `apt`, `dnf`, or `zypper`. Includes AppStream metadata; recommends GStreamer plugins for media previews. |
| Linux (`x86_64` / `aarch64`) | `dae-<version>-{x86_64,aarch64}.AppImage`, `dae-<version>-linux-{x86_64,aarch64}.zip` | Portable builds (AppImage is single-file; zip supports self-updates). Install system GStreamer plugins separately if media playback is needed. |
| Linux (AUR / Flatpak) | [`packaging/aur/`](packaging/aur/README.md), [`packaging/flatpak/`](packaging/flatpak/README.md) | AUR `PKGBUILD` templates (`dae-bin` / `dae`) and Flatpak manifest evaluation with sandbox trade-offs. |

**No macOS release artifact or CI check is currently active** (release bundles
were removed on 2026-11-01, and the macOS leg in `qt-check.yml` was removed on
2026-12-30). See [`docs/packaging.md`](docs/packaging.md) §1 for details,
Linux GStreamer package names, and installer verification steps.

## Quick start

```bash
export QMAKE=/path/to/Qt/6.12.1/msvc2022_64/bin/qmake   # or gcc/macos kit
export PATH=/path/to/Qt/6.12.1/msvc2022_64/bin:$PATH

# Linux / macOS only (once per libghostty-vt pin):
bash scripts/build-ghostty-vt.sh

cargo build -p dae-app
cargo run -p dae-app
```

Full prerequisites, scripts, tests, CI/release workflow, and app icon tooling
live in [`docs/development.md`](docs/development.md).

## Documentation

| Document | Contents |
| --- | --- |
| [`docs/features.md`](docs/features.md) | Complete feature guide across views, remote/cloud, transfers, tools, previews, Git, terminal, and config |
| [`docs/development.md`](docs/development.md) | Prerequisites, build commands, scripts, testing, CI/releases, Linux GStreamer, and app icon pipeline |
| [`docs/architecture.md`](docs/architecture.md) | Repository layout, performance notes, appearance defaults, and decision log overview |
| [`docs/architecture-optimization.md`](docs/architecture-optimization.md) | Architecture audit, open-source references, and staged refactoring roadmap (Chinese) |
| [`docs/packaging.md`](docs/packaging.md) | MSIX, `.deb`, `.rpm`, and portable zip packaging and verification checklists |
| [`docs/qml-aot.md`](docs/qml-aot.md) | Build-time QML AOT (`qmlcachegen`), `qmltc`, and `qmllint` setup and startup measurements |
| [`docs/pgo-bolt.md`](docs/pgo-bolt.md) | LLVM IR PGO and Linux BOLT post-link optimisation guide |
| [`docs/qt-platform-parity.md`](docs/qt-platform-parity.md) | Cross-platform manual verification checklists |
| [`docs/roadmap-next.md`](docs/roadmap-next.md) | Product roadmap and completed §1–§4 milestones |
| [`docs/decisions/README.md`](docs/decisions/README.md) | Architecture and performance decision log (Chinese) |
| [`docs/ui-redesign/proposal.md`](docs/ui-redesign/proposal.md) | UI design tokens, typography, and appearance rationale |

## License

GPL-3.0-or-later — see [`LICENSE`](LICENSE).
