# Development Guide

Build instructions, prerequisites, tooling scripts, CI/release workflow,
testing checklists, and app icon regeneration for `dae`.

## Prerequisites

- **Rust** — stable toolchain, version 1.85 or newer (edition 2024).
- **Qt 6.12.1** — Qt Quick and `qtmultimedia` (`qtshadertools` is optional;
  `build.rs` uses `qsb` when present and falls back to committed `.qsb`
  shaders). Both `crates/dae-qt/build.rs` and `apps/dae/build.rs` look up
  `qmake6` / `qmake` via `QMAKE` or `PATH`.
- **Zig 0.17.1** (Linux and macOS only) — builds the pinned `libghostty-vt`
  static library via `scripts/build-ghostty-vt.sh`. Windows links the vendored
  `ghostty-vt.dll` and needs no Zig.
- **Platform build dependencies**:
  - **Linux** — `build-essential curl wget file pkg-config` plus GL,
    XCB/Wayland, xkbcommon, fontconfig, dbus, and secret development headers
    (authoritative list: the `qt` job in `.github/workflows/release.yml`).
  - **Windows** — MSVC build tools. [`winapp`](https://github.com/microsoft/winappCli)
    is needed only for the MSIX packaging script.
  - **macOS** — Xcode command line tools.
- **[Bun](https://bun.sh/) and Node 24** — only for release tooling in
  `scripts/` (packaging, icons, PGO/BOLT, signing) and the version metadata
  read by CI. A plain `cargo build` does not require either.

## Getting Started

```bash
export QMAKE=/path/to/Qt/6.12.1/msvc2022_64/bin/qmake   # or the gcc/macos kit
export PATH=/path/to/Qt/6.12.1/msvc2022_64/bin:$PATH

# Linux / macOS only (once per libghostty-vt pin):
bash scripts/build-ghostty-vt.sh

cargo build -p dae-app
cargo run -p dae-app
```

Release builds compile QML ahead of time (`qmlcachegen`), while debug builds
skip AOT by default to keep QML edit loops fast. `qmlcachegen`, `qmltc`, and
`qmllint` are all resolved from the same Qt installation as `QMAKE` (see
[`qml-aot.md`](qml-aot.md)).

A *deployed* build needs `platforms/` next to the executable; without it the
updater refuses to run so a `target/debug` binary never replaces itself.

To test the Windows MSIX package locally:

```bash
bun install             # release scripts only
bun run pack:msix       # builds the shell, deploys Qt, packs the MSIX
bun run verify:msix     # installs it, checks launch, dae://, and upgrade leg
```

## Linux Media Playback (GStreamer)

Qt Multimedia's Linux backend decodes through GStreamer. The Qt plugin ships
inside the package; the runtime and codec plugins come from the system. Both
the `.deb` and `.rpm` recommend the decoder packages (`gstreamer1.0-plugins-base`,
`-good`, `-bad`, `gstreamer1.0-libav` on Debian/Ubuntu; `gstreamer1-plugins-base`,
`-good`, `gstreamer1-plugin-libav` on Fedora/RHEL; `gstreamer-plugins-*` on
openSUSE). On a minimal install or when running the portable zip, install them
manually:

```bash
sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav
```

If missing, the preview pane reports which packages are absent instead of
failing silently.

## Scripts

Release and check scripts live in `package.json` and `scripts/`:

| Command | What it does |
| --- | --- |
| `cargo build -p dae-app` | Builds the Qt shell (add `--release` for the shipped profile) |
| `cargo test -p dae-core` | Runs domain unit and integration tests (filesystems, archives, config bundle, terminal, updater) |
| `cargo test -p dae-qt --lib` | Runs bridge unit tests (models, appearance, logging, platform reads, highlighting) |
| `bun run test:rust` / `test:rust:setup` | Runs the workspace test suite through `cargo-nextest` |
| `bun run lint:qml` | Runs the build-time `qmllint` gate (`DAE_QML_LINT=1 cargo check -p dae-app`) |
| `DAE_QML_TYPEC=1 cargo check -p dae-app` | Runs the build-time `qmltc` type-compilation guard |
| `bun run a11y:audit` | Verifies every QML interactive control declares an `Accessible.name` (`scripts/a11y-audit.mjs`) |
| `bun run pack:msix` | Windows: builds the shell, runs `windeployqt`, and packs the MSIX (`scripts/pack-msix.ps1`) |
| `bun run verify:msix` | Windows: installs a `.msix` and checks launch, `dae://`, and upgrade (`scripts/msix-verify.ps1`; `-InspectOnly` inspects only) |
| `bun run update:feed` | Builds `latest-qt.json` from the signed per-platform zips (`scripts/qt-update-feed.mjs`) |
| `bun run icons:icon` | Re-renders master icons, previews, and MSIX tiles (see [App Icon](#app-icon)) |
| `bun run perf:pgo:qt:instrument` / `:train` / `:merge` / `:build` | Staged LLVM IR PGO build for the shell (see [`pgo-bolt.md`](pgo-bolt.md)) |
| `bun run perf:pgo:qt:build:bolt` | Same as above plus post-link BOLT pass (Linux only) |
| `bun run perf:bolt:qt` | Full BOLT pipeline on the Qt shell (Linux only) |
| `bun run perf:post-link` | Standalone BOLT step called by `release.yml` |

## Testing

Rust tests use [cargo-nextest](https://nexte.st/):

```bash
bun run test:rust:setup    # cargo binstall -y cargo-nextest
bun run test:rust
```

- **QML static checks.** `DAE_QML_LINT=1 DAE_QML_TYPEC=1 cargo check -p dae-app`
  exercises both `qmllint` and `qmltc` against the synthesized `dae` QML module
  metadata generated by `apps/dae/build.rs`.
- **Accessibility audit.** `bun run a11y:audit` parses QML files statically to
  ensure pointer/keyboard controls declare `Accessible.name` (or opt out via
  `Accessible.ignored: true` / `// a11y:decorative`). Accepted debt is tracked
  in `scripts/a11y-baseline.json` (currently 0 known findings).
- **Fast bridge loop.** `cargo test -p dae-qt --lib` is the quickest loop when
  iterating on Qt models and bridge code.
- **Manual platform checklists.** Chrome, menus, IME, thumbnails, and installers
  are verified against [`qt-platform-parity.md`](qt-platform-parity.md) §4.
  Linux was validated on Wayland/X11, fcitx5, and `.rpm` on 2026-11-01
  ([`decisions/engine-qt-quick.md`](decisions/engine-qt-quick.md) §9.14).

## CI & Releases

- **`qt-check.yml`** builds the shell on Linux and macOS on every push to
  `main` with `DAE_QML_AOT=1`, `DAE_QML_TYPEC=1`, and `DAE_QML_LINT=1`, then
  runs `cargo test --package dae-qt --lib` to catch platform-specific Rust, C++,
  and QML tooling regressions before release day.
- **`release.yml`** runs when a `v*` tag is pushed. The tag must match the
  version in `package.json` and the three workspace crates (`apps/dae`,
  `crates/dae-qt`, `crates/dae-core`) or the `draft` job fails immediately.
  The `qt` legs build, zip, minisign, and upload per-platform archives; `msix`
  attaches the Windows package; `qt-feed` writes and uploads `latest-qt.json`
  last. Draft releases are published manually. See [`packaging.md`](packaging.md)
  for signing details and verification steps.

## App Icon

The app icon ships paired light and dark variants (a white goose with an
amber-orange beak peeking from a layered folder and document sheet) and follows
the OS colour scheme at runtime:

- `packaging/icons/source/goose-source.svg` / `goose-source-dark.svg` — vector source artworks
- `packaging/icons/source/goose-source.png` / `goose-source.jpg` / `goose-source-dark.png` — 2048×2048 raster exports
- `packaging/icons/source/goose-master.png` / `goose-master-dark.png` — 1024×1024 rounded masters
- `packaging/icons/source/goose-preview.png` / `goose-preview-dark.png` — 256px previews
- `packaging/icons/icon.ico` / `icon-dark.ico` — Windows exe icon resources (1 and 2)
- `packaging/icons/dark/*.png` — dark icon PNGs embedded in QRC alongside the light set
- `Assets/AppList.targetsize-*_altform-lightunplated.png` / `_altform-unplated.png` — MSIX taskbar theme variants

`bun run icons:icon` re-renders the master, preview, and MSIX tiles in
`Assets/`. Per-size PNGs and `icon.ico` are generated from that master via
`bun tauri icon packaging/icons/source/goose-master.png` (`@tauri-apps/cli`
remains in `devDependencies` for icon generation and signing only).
