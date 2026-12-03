#!/usr/bin/env python3
"""Launch debug `dae` under Qt 6.12 `qmlpreview` for live QML hot reloading.

`crates/dae-qt/build.rs` defines `QT_QML_DEBUG` in debug builds and
`apps/dae/build.rs` generates `<OUT_DIR>/dae_resources.qrc` mapping every
`qrc:/qt/qml/dae/qml/*` resource URL to the workspace file on disk. Passing that
`.qrc` to Qt 6.12's `qmlpreview --resource` turns on in-place QML updates so
edits under `qml/` reload in the running window without rebuilding Rust or C++.

Notes:
  - Close any already-running `dae` instance first; single-instance activation
    (`dae_qt_activation_claim`) forwards arguments to the existing owner and
    exits a second launch.
  - Because Qt's `DAE_SHELL_FIRST=1` placeholder waits for a real exposed window
    frame, pass `DAE_SHELL_FIRST=0` when running headless/offscreen probes.
  - Adding/removing QML files still requires one debug build so `build.rs`
    refreshes `dae_resources.qrc`.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def exe_suffix() -> str:
    return ".exe" if os.name == "nt" else ""


def find_qmlpreview() -> Path | None:
    tool_name = f"qmlpreview{exe_suffix()}"

    qmake_env = os.environ.get("QMAKE")
    if qmake_env:
        candidate = Path(qmake_env).parent / tool_name
        if candidate.is_file():
            return candidate

    for var in ("QT_ROOT_DIR", "QTDIR"):
        qt_dir = os.environ.get(var)
        if qt_dir:
            candidate = Path(qt_dir) / "bin" / tool_name
            if candidate.is_file():
                return candidate

    direct = shutil.which("qmlpreview")
    if direct:
        return Path(direct)

    for qmake_name in ("qmake6", "qmake"):
        qmake_path = shutil.which(qmake_name)
        if qmake_path:
            candidate = Path(qmake_path).resolve().parent / tool_name
            if candidate.is_file():
                return candidate

    return None


def cargo_target_dir() -> Path:
    configured = os.environ.get("CARGO_TARGET_DIR")
    if configured:
        return Path(configured)
    return ROOT / "target"


def find_latest_qrc(target_dir: Path) -> Path | None:
    candidates = list(target_dir.glob("debug/build/dae-app/*/out/dae_resources.qrc"))
    candidates.extend(
        target_dir.glob("*/debug/build/dae-app/*/out/dae_resources.qrc")
    )
    if not candidates:
        return None
    return max(candidates, key=lambda path: path.stat().st_mtime)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run debug `dae` with Qt 6.12 QML Hot Reloading (`qmlpreview`)."
    )
    parser.add_argument(
        "--no-build",
        action="store_true",
        help="Reuse existing target/debug binary and generated dae_resources.qrc.",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Pass --verbose to qmlpreview to inspect resource mapping and updates.",
    )
    parser.add_argument(
        "--interactive",
        action="store_true",
        help="Pass --interactive to qmlpreview (`restart`, `replay`, `quit` prompt).",
    )
    parser.add_argument(
        "-o",
        "--output",
        help="Forward -o/--output <file.qtd> to qmlpreview.",
    )
    parser.add_argument(
        "-r",
        "--replay",
        help="Forward -r/--replay <file.qtd> to qmlpreview.",
    )
    args, extra = parser.parse_known_args()
    if extra and extra[0] == "--":
        extra = extra[1:]

    qmlpreview = find_qmlpreview()
    if qmlpreview is None:
        print(
            "error: could not locate qmlpreview (set QMAKE, QT_ROOT_DIR, QTDIR, or PATH)",
            file=sys.stderr,
        )
        return 1

    if not args.no_build:
        build_env = os.environ.copy()
        # Preview attaches QT_QML_DEBUG and bypasses AOT units; skip slow AOT/typec/lint
        # compilation unless the caller explicitly requests them via DAE_PREVIEW_KEEP_AOT=1.
        if build_env.get("DAE_PREVIEW_KEEP_AOT") != "1":
            for var in ("DAE_QML_AOT", "DAE_QML_TYPEC", "DAE_QML_LINT"):
                build_env.pop(var, None)
        print("building debug dae-app...", file=sys.stderr)
        built = subprocess.run(
            ["cargo", "build", "--package", "dae-app"],
            cwd=ROOT,
            env=build_env,
        )
        if built.returncode != 0:
            return built.returncode

    target_dir = cargo_target_dir()
    exe_path = target_dir / "debug" / f"dae{exe_suffix()}"
    if not exe_path.is_file():
        print(f"error: debug binary not found at {exe_path}", file=sys.stderr)
        return 1

    qrc_path = find_latest_qrc(target_dir)
    if qrc_path is None:
        print(
            f"error: dae_resources.qrc not found under {target_dir / 'debug'}",
            file=sys.stderr,
        )
        return 1

    cmd = [str(qmlpreview)]
    if args.verbose:
        cmd.append("--verbose")
    if args.interactive:
        cmd.append("--interactive")
    if args.output:
        cmd.extend(["--output", args.output])
    if args.replay:
        cmd.extend(["--replay", args.replay])
    cmd.extend(["--resource", str(qrc_path), str(exe_path), *extra])

    run_env = os.environ.copy()
    # Prevent stale runtime .qmlc disk cache entries from shadowing edited QML files.
    run_env.setdefault("QML_DISABLE_DISK_CACHE", "1")

    print(f"qmlpreview: {qmlpreview}", file=sys.stderr)
    print(f"resource:   {qrc_path}", file=sys.stderr)
    print(f"executable: {exe_path}", file=sys.stderr)
    return subprocess.run(cmd, cwd=ROOT, env=run_env).returncode


if __name__ == "__main__":
    raise SystemExit(main())
