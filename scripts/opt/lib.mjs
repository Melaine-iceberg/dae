// Shared plumbing for the PGO / BOLT builds. `docs/pgo-bolt.md` explains the
// flow; this file owns the parts that were easy to get wrong:
//
//   * **RUSTFLAGS.** A `.cargo/config.toml` in the workspace root sets flags
//     through `target.<triple>.rustflags`. Setting the `RUSTFLAGS` environment
//     variable *replaces* that array in cargo, so a PGO build that just
//     exported `RUSTFLAGS=-Cprofile-generate=…` would silently drop them (the
//     Windows stack reserve used to be one such flag, in the retired
//     `src-tauri/.cargo/config.toml`). Every profile flag below is therefore
//     appended to the flags cargo would have used anyway, and the result is
//     handed over as `CARGO_ENCODED_RUSTFLAGS`, the only form cargo splits
//     without word-splitting on paths that contain spaces.
//   * **LLVM tools.** `llvm-profdata` must come from the toolchain rustc uses,
//     not from whatever LLVM happens to be on PATH (a mismatched profraw
//     version is an error at profile-use time, hours later). The rustup
//     `llvm-tools` component is preferred; BOLT is never in it, so it falls
//     back to distro paths.
//   * **Training runs.** A GUI app in a headless CI job needs a display, a
//     corpus to list, and — because both profile runtimes write their counters
//     from exit handlers — a *clean* way out of the process. The app grows one
//     for this (`DAE_PERF_TRAIN_QUIT_MS`, see `spawn_training_quit` in
//     `apps/dae/src/main.rs`), and both callers share `runTrainingWorkload`.

import { spawn, spawnSync } from "node:child_process";
import {
  closeSync,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  readdirSync,
  readSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { deflateRawSync, deflateSync } from "node:zlib";

export const repoRoot = path.resolve(import.meta.dirname, "..", "..");
export const qtDir = path.join(repoRoot, "apps", "dae");
export const IS_WINDOWS = process.platform === "win32";
export const IS_LINUX = process.platform === "linux";
export const IS_MACOS = process.platform === "darwin";

/** Which shell the scripts profile. There is exactly one now: the Qt Quick
 *  shell (`apps/dae`, cxx-qt bridge), built from the repository root. The
 *  WebView shell these scripts were written for was retired on 2026-11-01
 *  (`docs/decisions/engine-qt-quick.md` §9.13); the `--qt` flag survives
 *  because it is what the release workflow and the script docs pass. */
export const SHELLS = ["qt"];

export function resolveShell(shell) {
  const name = shell ?? process.env.DAE_PERF_SHELL ?? "qt";
  if (name === "tauri") {
    fail(
      "the Tauri shell has been retired — profile the Qt shell instead (no flag, or --qt)",
    );
  }
  if (!SHELLS.includes(name)) fail(`unknown shell "${name}" — expected one of ${SHELLS.join(", ")}`);
  return name;
}

/** Profiles are build output, so they live beside the build: untracked, and
 *  outside `target/` so that `cargo clean` does not throw away a profile that
 *  cost a full instrumented build plus a manual training run to produce. */
export const perfDir = process.env.DAE_PERF_DIR
  ? path.resolve(process.env.DAE_PERF_DIR)
  : path.join(repoRoot, ".perf");
export const pgoDir = path.join(perfDir, "pgo");
export const pgoRawDir = path.join(pgoDir, "raw");
export const pgoProfilePath = path.join(pgoDir, "dae.profdata");
export const boltDir = path.join(perfDir, "bolt");
export const boltDataPath = path.join(boltDir, "dae.fdata");
export const corpusDir = path.join(perfDir, "corpus");

// ---------------------------------------------------------------------------
// output

export class PerfError extends Error {}

const paint = (code) => (text) =>
  process.stderr.isTTY && !process.env.NO_COLOR ? `\u001b[${code}m${text}\u001b[0m` : text;
const dim = paint("2");
const bold = paint("1");
const yellow = paint("33");
const red = paint("31");

// Everything diagnostic goes to stderr: `pgo.mjs flags` writes `$GITHUB_ENV`
// lines to stdout and must not be interrupted by a log line.
export const say = (message) => console.error(`${dim("·")} ${message}`);
export const step = (message) => console.error(`\n${bold("▸")} ${bold(message)}`);
export const warn = (message) => console.error(`${yellow("!")} ${message}`);
const detail = (message) => console.error(`  ${dim(message)}`);

export function fail(message) {
  throw new PerfError(message);
}

export function humanSize(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KiB", "MiB", "GiB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

export const fileSize = (file) => (existsSync(file) ? statSync(file).size : 0);

// ---------------------------------------------------------------------------
// processes

export const which = (binary) => {
  const names = IS_WINDOWS
    ? [binary, `${binary}.exe`, `${binary}.cmd`, `${binary}.bat`]
    : [binary];
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
    if (!dir) continue;
    for (const name of names) {
      const candidate = path.join(dir, name);
      if (existsSync(candidate) && statSync(candidate).isFile()) return candidate;
    }
  }
  return null;
};

/** Run to completion, inheriting stdio unless the caller wants the output.
 *  Throws `PerfError` on a non-zero exit: a failed `cargo build` must never be
 *  mistaken for a produced profile. */
export function run(command, args, options = {}) {
  const { env, cwd = repoRoot, capture = false, allowFailure = false, quiet = false } = options;
  if (!quiet) detail(`$ ${command} ${summarizeArgs(args).join(" ")}`);
  const result = spawnSync(command, args, {
    cwd,
    env: { ...process.env, ...env },
    encoding: "utf8",
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) {
    if (allowFailure) return { ok: false, stdout: "", stderr: String(result.error) };
    fail(`could not run ${command}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    if (allowFailure) {
      return { ok: false, status: result.status, stdout: result.stdout ?? "", stderr: result.stderr ?? "" };
    }
    const stderr = (result.stderr ?? "").trim();
    fail(
      `${command} ${args[0] ?? ""} exited with ${result.status}` +
        (stderr ? `\n${stderr.split("\n").slice(-20).join("\n")}` : ""),
    );
  }
  return { ok: true, status: 0, stdout: result.stdout ?? "", stderr: result.stderr ?? "" };
}

const quoteArg = (arg) => (/^[\w@%+=:,./-]+$/.test(arg) ? arg : JSON.stringify(arg));

/** `llvm-profdata merge` takes one argument per profraw; a real training run
 *  leaves hundreds, and printing all of them buries the actual command. */
const summarizeArgs = (args) => {
  if (args.length <= 10) return args.map(quoteArg);
  return [...args.slice(0, 6).map(quoteArg), `… (+${args.length - 6} more)`];
};

const firstLine = (text) => (text ?? "").split("\n").map((line) => line.trim()).find(Boolean) ?? "";

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const rustcVerbose = () => {
  const { stdout } = run("rustc", ["-vV"], { capture: true, quiet: true });
  return stdout;
};

/** The host triple is the one cargo compiles for by default, so it is also the
 *  table in `.cargo/config.toml` whose `rustflags` apply. */
export const hostTriple = () => {
  const match = /^host:\s*(\S+)$/m.exec(rustcVerbose());
  if (!match) fail("could not read the host triple from `rustc -vV`");
  return match[1];
};

export const rustcLlvmVersion = () => {
  const match = /^LLVM version:\s*(\S+)$/m.exec(rustcVerbose());
  return match ? match[1] : null;
};

// ---------------------------------------------------------------------------
// rustflags

/** The `rustflags` arrays cargo would use for `triple`, read out of the
 *  workspace's `.cargo/config.toml`.
 *
 *  The workspace is the repository root, so its config (if one is ever added)
 *  lives in `.cargo/config.toml`. There is none today — the file this parser
 *  was written for belonged to the retired Tauri package — but the release
 *  profiles would silently lose its flags if one came back and the PGO build
 *  simply exported `RUSTFLAGS`.
 *
 *  A hand-written parser is used instead of a TOML dependency because bun and
 *  node disagree about what is available (`Bun.TOML` exists; node has no TOML
 *  at all) and this file only ever holds arrays of strings. It fails loudly on
 *  anything it does not understand rather than returning `[]`, so a future edit
 *  to the config cannot silently drop the stack reserve. */
export function cargoConfigRustflags(triple, shell) {
  const configRoot = repoRoot;
  const file = path.join(configRoot, ".cargo", "config.toml");
  if (!existsSync(file)) return [];
  const text = readFileSync(file, "utf8");
  const sections = new Map();
  let current = "";

  for (const line of text.split("\n")) {
    const header = /^\s*\[([^\]]+)\]\s*(?:#.*)?$/.exec(line);
    if (header) {
      current = header[1].replace(/["']/g, "").replace(/\s+/g, "");
      if (!sections.has(current)) sections.set(current, []);
      continue;
    }
    if (current) sections.get(current).push(line);
  }

  const parseFlags = (name, body) => {
    const joined = body.join("\n");
    if (!/^\s*rustflags\s*=/m.test(joined)) return null;
    const array = /^\s*rustflags\s*=\s*\[([\s\S]*?)\]/m.exec(joined);
    if (!array) fail(`${path.relative(repoRoot, file)}: could not parse rustflags under [${name}]`);
    const flags = [...array[1].matchAll(/"([^"]*)"|'([^']*)'/g)].map((m) => m[1] ?? m[2]);
    if (!flags.length) fail(`${path.relative(repoRoot, file)}: rustflags under [${name}] is empty`);
    return flags;
  };

  const fromTarget = parseFlags(`target.${triple}`, sections.get(`target.${triple}`) ?? []);
  if (fromTarget) return fromTarget;

  for (const name of sections.keys()) {
    if (/^target\.cfg\(/.test(name) && sections.get(name).join("\n").includes("rustflags")) {
      warn(
        `[${name}] sets rustflags; cargo would apply it only when the cfg matches, ` +
          "and this script does not evaluate cfg — add the flags here if the build needs them",
      );
    }
  }

  return parseFlags("build", sections.get("build") ?? []) ?? [];
}

/** Environment for a build whose extra flags are `extra`.
 *
 *  Ambient flags win over the config exactly the way cargo resolves them,
 *  unless there are none — in which case the config's flags are carried over,
 *  which is the whole point. */
export function rustflagsEnv(extra, { shell } = {}) {
  const selected = resolveShell(shell);
  const triple = hostTriple();
  const ambientEncoded = process.env.CARGO_ENCODED_RUSTFLAGS;
  const ambient = process.env.RUSTFLAGS?.trim();

  let base;
  if (ambientEncoded) {
    base = ambientEncoded.split("\u001f").filter(Boolean);
    say("using CARGO_ENCODED_RUSTFLAGS from the environment as the base");
  } else if (ambient) {
    base = ambient.split(/\s+/).filter(Boolean);
    say("using RUSTFLAGS from the environment as the base");
  } else {
    base = cargoConfigRustflags(triple, selected);
    if (base.length) {
      const configRoot = repoRoot;
      say(`carrying ${path.relative(repoRoot, path.join(configRoot, ".cargo", "config.toml"))} rustflags for ${triple}`);
    }
  }

  const flags = [...base, ...extra];
  say(`rustflags: ${flags.join(" ")}`);
  return { CARGO_ENCODED_RUSTFLAGS: flags.join("\u001f"), RUSTFLAGS: "" };
}

// ---------------------------------------------------------------------------
// LLVM tools

const TOOL_ENV = {
  "llvm-profdata": "DAE_LLVM_PROFDATA",
  "llvm-bolt": "DAE_LLVM_BOLT",
  "merge-fdata": "DAE_MERGE_FDATA",
  perf2bolt: "DAE_PERF2BOLT",
  "llvm-strip": "DAE_LLVM_STRIP",
};

const llvmVersionDirs = () => {
  if (!IS_LINUX) return [];
  const roots = ["/usr/lib", "/usr/local/lib"];
  const found = [];
  for (const root of roots) {
    if (!existsSync(root)) continue;
    for (const entry of readdirSync(root)) {
      const match = /^llvm-(\d+)$/.exec(entry);
      if (match) found.push({ version: Number(match[1]), dir: path.join(root, entry, "bin") });
    }
  }
  return found.sort((a, b) => b.version - a.version).map((entry) => entry.dir);
};

const versionedNames = (binary) => {
  if (!IS_LINUX) return [];
  const names = [];
  for (let major = 25; major >= 14; major -= 1) names.push(`${binary}-${major}`);
  return names;
};

/** Locate an LLVM tool, preferring the toolchain rustc itself uses. Returns
 *  `null` when the tool is missing and the caller can cope. */
export function findLlvmTool(binary, { required = true, hint = "" } = {}) {
  const searched = [];
  const consider = (candidate) => {
    if (!candidate) return null;
    searched.push(candidate);
    return existsSync(candidate) && statSync(candidate).isFile() ? candidate : null;
  };

  const explicit = process.env[TOOL_ENV[binary] ?? `DAE_${binary.toUpperCase().replace(/-/g, "_")}`];
  let hit = consider(explicit);
  if (hit) return hit;

  if (!process.env.DAE_LLVM_DIR) {
    const sysroot = run("rustc", ["--print", "sysroot"], { capture: true, quiet: true }).stdout.trim();
    hit = consider(path.join(sysroot, "lib", "rustlib", hostTriple(), "bin", IS_WINDOWS ? `${binary}.exe` : binary));
    if (hit) return hit;
  } else {
    hit = consider(path.join(process.env.DAE_LLVM_DIR, IS_WINDOWS ? `${binary}.exe` : binary));
    if (hit) return hit;
  }

  hit = which(binary);
  if (hit) return hit;

  for (const name of versionedNames(binary)) {
    hit = which(name);
    if (hit) return hit;
  }
  for (const dir of llvmVersionDirs()) {
    hit = consider(path.join(dir, binary));
    if (hit) return hit;
  }
  if (IS_MACOS) {
    for (const dir of ["/opt/homebrew/opt/llvm/bin", "/usr/local/opt/llvm/bin"]) {
      hit = consider(path.join(dir, binary));
      if (hit) return hit;
    }
  }
  if (IS_WINDOWS) hit = consider(path.join("C:\\Program Files\\LLVM\\bin", `${binary}.exe`));
  if (hit) return hit;

  if (!required) return null;
  fail(
    `could not find ${binary}. Tried:\n` +
      [...new Set(searched)].slice(0, 12).map((entry) => `  ${entry}`).join("\n") +
      (hint ? `\n${hint}` : "") +
      `\nPoint ${TOOL_ENV[binary] ?? "the matching environment variable"} at it to override.`,
  );
}

export const toolVersion = (binary) => {
  const { stdout } = run(binary, ["--version"], { capture: true, quiet: true, allowFailure: true });
  const version = /\b(\d+\.\d+\.\d+)\b/.exec(stdout ?? "");
  return version ? version[1] : firstLine(stdout);
};

/** Warn — never fail — when the profile tool and rustc disagree about LLVM.
 *  profraw and profdata formats are versioned, so a mismatch is either a hard
 *  error at `-Cprofile-use` time or, worse, a silently ignored profile. */
export function warnOnLlvmMismatch(profdataBinary) {
  const rustcLlvm = rustcLlvmVersion();
  const tool = /(\d+)\.(\d+)\.(\d+)/.exec(toolVersion(profdataBinary));
  if (!rustcLlvm || !tool) return;
  const rustcMajor = Number(rustcLlvm.split(".")[0]);
  if (rustcMajor !== Number(tool[1])) {
    warn(
      `llvm-profdata is LLVM ${tool[1]}.${tool[2]}.${tool[3]} but rustc was built with LLVM ${rustcLlvm}; ` +
        "profiles written by this toolchain may not be readable",
    );
  }
}

const isExecutable = (file) => {
  if (!file || !existsSync(file)) return false;
  const stat = statSync(file);
  return stat.isFile() && (IS_WINDOWS || (stat.mode & 0o111) !== 0);
};

/** Whether the linker `-fuse-ld=lld` would actually resolve to a version we
 *  can trust.
 *
 *  The flag takes a linker *name*, not a path, so the compiler driver looks up
 *  `ld.lld` on PATH. Checking that binary — the one the driver will run — is
 *  the only way to know the LLVM major. lld's relocation and section handling
 *  changes with LLVM, and `-Wl,--emit-relocs` output is exactly what BOLT
 *  consumes, so a mismatched lld is a worse default than GNU ld: it may link,
 *  fold or discard relocations differently from the tool that will read them.
 *  `DAE_LLD=0` suppresses this flag only; it cannot override a linker another
 *  build script (cxx-qt's `qt-build-utils`) chooses on its own. */
export function lldLinker() {
  if (!IS_LINUX) return { usable: false, reason: "not Linux" };
  if (process.env.DAE_LLD === "0" || process.env.DAE_LLD === "false") {
    return { usable: false, disabled: true, reason: "DAE_LLD disabled it" };
  }
  const binary = which("ld.lld");
  if (!binary) return { usable: false, reason: "ld.lld is not on PATH (install lld)" };
  const rustcLlvm = rustcLlvmVersion();
  if (!rustcLlvm) return { usable: false, reason: "could not read rustc's LLVM version" };
  const { stdout } = run(binary, ["--version"], { capture: true, quiet: true, allowFailure: true });
  const match = /LLD\s+(\d+)\.(\d+)\.(\d+)/.exec(stdout ?? "");
  if (!match) return { usable: false, reason: `${binary} did not report an LLD version` };
  const rustcMajor = rustcLlvm.split(".")[0];
  const version = `${match[1]}.${match[2]}.${match[3]}`;
  if (rustcMajor !== match[1]) {
    return {
      usable: false,
      reason: `${binary} is LLD ${version} but rustc is LLVM ${rustcLlvm}; install an lld from the same LLVM major`,
    };
  }
  return { usable: true, path: binary, version };
}

/** `-fuse-ld=lld` when a same-LLVM lld is on PATH; nothing otherwise, leaving
 *  the choice to the compiler default or another build script. The fallback is
 *  deliberate: lld is an optimisation of the BOLT build, never a requirement
 *  for it, and the GCC on these runners accepts `-fuse-ld=lld`. */
export function lldLinkFlags() {
  const lld = lldLinker();
  if (!lld.usable) {
    if (!lld.disabled) warn(`not adding -fuse-ld=lld: ${lld.reason}`);
    return [];
  }
  say(`linking with ${lld.path} (LLD ${lld.version}, same LLVM major as rustc)`);
  return ["-C", "link-arg=-fuse-ld=lld"];
}

/** The properties BOLT needs and the release profile removes: emitted
 *  relocations, and an intact symbol table. The lld half is separate because a
 *  version mismatch must fall back to GNU ld instead of failing the build. */
export function boltLinkFlags() {
  return [...lldLinkFlags(), "-C", "link-arg=-Wl,--emit-relocs"];
}

/**
 * Extra `-C` flags for a `-Cprofile-use` build.
 *
 * Empty on purpose. `-C llvm-args=-pgo-warn-missing-function` is the flag every
 * PGO guide suggests, and on this crate it emits **77,886 lines** of "no profile
 * data available for function …" — build scripts and untrained crates drown out
 * the handful of lines that would matter. A profile's health is checked with
 * `llvm-profdata show` after the merge instead (`pgo.mjs merge` prints it). Set
 * `DAE_PGO_WARN_MISSING=1` to get those warnings back while debugging.
 */
export const PROFILE_USE_ARGS = process.env.DAE_PGO_WARN_MISSING
  ? ["-C", "llvm-args=-pgo-warn-missing-function"]
  : [];

/**
 * The LLVM major a clang-family compiler reports, or `null` when it is not
 * clang. Dividing `clang++-23` from `clang++` matters: distro packages usually
 * install only the versioned binary, and the plain symlink can lag behind.
 */
const clangMajor = (compiler) => {
  const { stdout } = run(compiler, ["--version"], { capture: true, quiet: true, allowFailure: true });
  const match = /clang version (\d+)\./.exec(stdout ?? "");
  return match ? Number(match[1]) : null;
};

/** A clang++ whose LLVM major matches rustc's, preferring a versioned binary
 *  over the unversioned symlink. */
function matchingClang() {
  const rustcLlvm = rustcLlvmVersion();
  if (!rustcLlvm) return null;
  const major = Number(rustcLlvm.split(".")[0]);
  const candidates = [];
  for (const name of [`clang++-${major}`, "clang++"]) {
    const found = which(name);
    if (found) candidates.push(found);
  }
  for (const root of ["/usr/lib", "/usr/local/lib"]) {
    candidates.push(path.join(root, `llvm-${major}`, "bin", "clang++"));
  }
  for (const candidate of [...new Set(candidates)]) {
    if (!isExecutable(candidate)) continue;
    if (clangMajor(candidate) === major) return { path: candidate, major };
  }
  return null;
}

/** A clang-cl whose LLVM major matches rustc's, for the MSVC target. Official
 *  Windows LLVM packages install `clang-cl.exe` under `C:\Program Files\LLVM`;
 *  a PATH entry (CI, a scoop/choco install, `DAE_LLVM_DIR`) wins first. */
function matchingClangCl(major) {
  const candidates = [
    which("clang-cl"),
    which(`clang-cl-${major}`),
    path.join("C:\\Program Files\\LLVM", "bin", "clang-cl.exe"),
    process.env.DAE_LLVM_DIR ? path.join(process.env.DAE_LLVM_DIR, "clang-cl.exe") : null,
  ];
  for (const candidate of [...new Set(candidates)]) {
    if (!isExecutable(candidate)) continue;
    if (clangMajor(candidate) === major) return candidate;
  }
  return null;
}

/**
 * The C++ compiler the profiled builds should use.
 *
 * `crates/dae-qt/build.rs` and `apps/dae/build.rs` only add the LLVM profile
 * flags when the `cc` build runs clang (or clang-cl), and only when its LLVM
 * major matches rustc's (`llvm-profdata` cannot merge GCC/MSVC data, and
 * profraw is versioned). Linux defaults to GCC, so a profiled build would
 * silently leave the whole C++ bridge — cxx-qt glue, `qml_cache_init.cpp` and
 * the QML AOT units — out of the profile. The search below prefers
 * `clang++-<major>` and `/usr/lib/llvm-<major>/bin/clang++` over whatever
 * `clang++` points at, so a machine with several LLVM releases installed cannot
 * pick the wrong half of the profile by PATH order. Windows defaults to
 * `cl.exe`, so it looks for a same-LLVM `clang-cl.exe` instead; clang-cl uses
 * the MSVC ABI and the same Qt import libraries. macOS's default compiler is
 * already clang and needs no override. A missing or mismatched compiler keeps
 * the old behaviour and the build script's warning explains why. An explicit
 * `CXX` always wins; it is only checked, never overridden.
 */
export function profiledCxxEnv() {
  const rustcLlvm = rustcLlvmVersion();
  if (!rustcLlvm) return {};
  const rustcMajor = Number(rustcLlvm.split(".")[0]);

  if (process.env.CXX) {
    const major = clangMajor(process.env.CXX);
    if (major === null) {
      warn(
        `CXX=${process.env.CXX} does not report a clang version; the C++ bridge will be ` +
          "left out of the profile by its build script",
      );
    } else if (major !== rustcMajor) {
      warn(
        `CXX=${process.env.CXX} is clang/LLVM ${major} but rustc is LLVM ${rustcMajor}; ` +
          "the C++ bridge will be left out of the profile",
      );
    }
    return {};
  }

  if (IS_WINDOWS) {
    const clangCl = matchingClangCl(rustcMajor);
    if (!clangCl) {
      warn(
        `no clang-cl for LLVM ${rustcMajor} found (tried clang-cl on PATH, ` +
          "C:\\Program Files\\LLVM\\bin and DAE_LLVM_DIR); the C++ bridge stays out of the profile",
      );
      return {};
    }
    return { CC: clangCl, CXX: clangCl };
  }

  if (!IS_LINUX) return {};

  const clang = matchingClang();
  if (!clang) {
    warn(
      `no clang++ for LLVM ${rustcMajor} found (tried clang++-${rustcMajor}, clang++, ` +
        `/usr/lib/llvm-${rustcMajor}/bin/clang++); the C++ bridge stays out of the profile`,
    );
    return {};
  }
  const ccDir = path.dirname(clang.path);
  const ccCandidates = [
    path.join(ccDir, IS_WINDOWS ? "clang.exe" : "clang"),
    which(`clang-${rustcMajor}`),
    which("clang"),
  ].filter(isExecutable);
  const cc = ccCandidates.find((candidate) => clangMajor(candidate) === rustcMajor);
  return { CXX: clang.path, ...(cc ? { CC: cc } : {}) };
}

// ---------------------------------------------------------------------------
// build outputs

export const targetDir = (shell) => {
  const configured = process.env.CARGO_TARGET_DIR;
  const root = repoRoot;
  return configured ? path.resolve(repoRoot, configured) : path.join(root, "target");
};

/** The binary the Qt shell produced. A cross build (`--target`) puts the exe
 *  one directory deeper, which is what `DAE_PERF_TARGET_TRIPLE` describes; a
 *  host build writes `target/release/dae`. The triple directory is preferred
 *  only when a binary is actually in it, so a stale `--target` variable cannot
 *  send a later step looking at a file that was never written. */
export const appBinary = (profile = "release", shell) => {
  const selected = resolveShell(shell);
  const name = IS_WINDOWS ? "dae.exe" : "dae";
  const bare = path.join(targetDir(selected), profile, name);
  const triple = process.env.DAE_PERF_TARGET_TRIPLE || "";
  if (!triple) return bare;
  const scoped = path.join(targetDir(selected), triple, profile, name);
  return existsSync(scoped) || !existsSync(bare) ? scoped : bare;
};

/** `cargo build -p dae-app` with the given environment. No bundler and no
 *  frontend step: the Qt shell's QML is compiled into the binary by its build
 *  script, so this is the same artifact `release.yml` packages. */
export function qtBuild({ args = [], env = {} } = {}) {
  const cargo = which("cargo");
  if (!cargo) fail("cargo is not on PATH");
  return run(cargo, ["build", "--release", "--package", "dae-app", ...args], { env });
}

/** Build the shell these scripts profile. The `bundle` argument is accepted
 *  and ignored: installers are `release.yml`'s job, and a profiled binary is an
 *  intermediate artifact that is about to be rebuilt. */
export function buildShell({ shell, args = [], env = {} } = {}) {
  resolveShell(shell);
  return qtBuild({ args, env });
}

export const isElf = (file) => {
  if (!existsSync(file)) return false;
  // Read four bytes, not the whole binary: this runs on a 100MB+ exe.
  let fd;
  try {
    fd = openSync(file, "r");
    const head = Buffer.alloc(4);
    readSync(fd, head, 0, 4, 0);
    return head.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
};

// ---------------------------------------------------------------------------
// training

const CORPUS_VERSION = "v2";

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let j = 0; j < 8; j += 1) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i += 1) {
    c = CRC32_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  const body = Buffer.concat([typeBuf, data]);
  crcBuf.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([length, body, crcBuf]);
}

function makePng(width, height, seed) {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // 8-bit
  ihdr[9] = 2; // RGB
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const stride = 1 + width * 3;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y += 1) {
    const row = y * stride;
    raw[row] = 0; // filter: None
    for (let x = 0; x < width; x += 1) {
      const idx = row + 1 + x * 3;
      raw[idx] = (x + seed * 37 + ((x ^ y) & 0x1f)) & 0xff;
      raw[idx + 1] = (y + seed * 73 + ((x * 3 + y) & 0x1f)) & 0xff;
      raw[idx + 2] = ((x + y) / 2 + seed * 109 + ((y & 0xf) * 4)) & 0xff;
    }
  }

  return Buffer.concat([
    sig,
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", deflateSync(raw, { level: 6 })),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

function makeZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  const dosTime = 0x5420;
  const dosDate = 0x5b95; // 2025-12-21

  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.name, "utf8");
    const raw = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data, "utf8");
    const compressed = deflateRawSync(raw, { level: 6 });
    const checksum = crc32(raw);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4); // version needed
    local.writeUInt16LE(0x0800, 6); // UTF-8
    local.writeUInt16LE(8, 8); // deflate
    local.writeUInt16LE(dosTime, 10);
    local.writeUInt16LE(dosDate, 12);
    local.writeUInt32LE(checksum, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);
    localParts.push(local, nameBuf, compressed);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4); // version made by
    central.writeUInt16LE(20, 6); // version needed
    central.writeUInt16LE(0x0800, 8); // UTF-8
    central.writeUInt16LE(8, 10); // deflate
    central.writeUInt16LE(dosTime, 12);
    central.writeUInt16LE(dosDate, 14);
    central.writeUInt32LE(checksum, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(raw.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, nameBuf);

    offset += local.length + nameBuf.length + compressed.length;
  }

  const centralBuf = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  return Buffer.concat([...localParts, centralBuf, eocd]);
}

function makePayload(size, label) {
  if (size <= 0) return "";
  const unit = `// ${label} DirectoryListModel render_frame workspace_entry 文档\n`;
  return unit.repeat(Math.ceil(size / unit.length)).slice(0, size);
}

function buildRustSource() {
  const lines = [
    "// Realistic Rust fixture for tree-sitter highlighting and content search.",
    "use std::collections::BTreeMap;",
    "use std::path::PathBuf;",
    "",
    "pub struct DirectoryListModel {",
    "    pub path: PathBuf,",
    "    pub rows: Vec<EntryRow>,",
    "    pub cache: BTreeMap<String, usize>,",
    "}",
    "",
    "#[derive(Clone, Debug)]",
    "pub struct EntryRow {",
    "    pub name: String,",
    "    pub size: u64,",
    "    pub modified_at: i64,",
    "    pub is_dir: bool,",
    "}",
    "",
    "impl DirectoryListModel {",
    "    pub fn new(path: PathBuf) -> Self {",
    "        Self { path, rows: Vec::new(), cache: BTreeMap::new() }",
    "    }",
    "",
    "    pub fn render_frame(&self, offset: usize, limit: usize) -> Vec<&EntryRow> {",
    "        self.rows.iter().skip(offset).take(limit).collect()",
    "    }",
    "",
  ];
  for (let i = 0; i < 45; i += 1) {
    lines.push(`    pub fn natural_cmp_${i}(&self, left: &str, right: &str) -> std::cmp::Ordering {`);
    lines.push(`        let bonus = ${i}usize.saturating_add(left.len());`);
    lines.push(`        let _ = (bonus, self.cache.len(), \"workspace_entry\");`);
    lines.push("        left.cmp(right)");
    lines.push("    }");
    lines.push("");
  }
  lines.push("}");
  return `${lines.join("\n")}\n`;
}

function buildMarkdownSource() {
  const lines = [
    "# dae 训练语料架构说明",
    "",
    "本文档用于覆盖 `pulldown-cmark` Markdown 预览与内容搜索路径。",
    "",
    "| 模块 | 职责 | 关键字 |",
    "| --- | --- | --- |",
    "| `DirectoryListModel` | 目录列表与排序 | `natural_cmp` |",
    "| `FileGrid` | 网格缩略图渲染 | `render_frame` |",
    "| `SearchModel` | 名称与全文搜索 | `workspace_entry` |",
    "",
    "```rust",
    "fn preview_fixture(model: &DirectoryListModel) -> usize {",
    "    model.render_frame(0, 64).len()",
    "}",
    "```",
    "",
  ];
  for (let i = 1; i <= 26; i += 1) {
    lines.push(`## 第 ${i} 节：管线阶段 ${i}`);
    lines.push("");
    lines.push(`- 节点 \`stage_${i}\` 处理目录缓存、图标查询与 \`DirectoryListModel\` 增量更新。`);
    lines.push(`- 中文检索样例：设计文档与项目笔记 ${i}，对应关键字 \`workspace_entry\`。`);
    lines.push(`- 排序路径：\`render_frame\` 保持自然序与文件大小/修改时间一致。`);
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}

function buildJsonSource() {
  const modules = [];
  for (let i = 0; i < 16; i += 1) {
    modules.push({
      id: `mod-${i}`,
      name: `workspace_entry_${i}`,
      enabled: i % 3 !== 0,
      priority: (i * 17) % 100,
      label: `模块_${i + 1}`,
      tags: ["DirectoryListModel", "render_frame", i % 2 === 0 ? "list" : "grid"],
    });
  }
  return `${JSON.stringify({ version: 2, profile: "pgo-training", modules }, null, 2)}\n`;
}

/** A realistic multi-folder corpus covering natural-order completion sorting,
 *  CJK/Unicode filtering, varied sizes/mtimes, real PNG thumbnails, syntax-
 *  highlighted source/Markdown/JSON previews, content search, and archive VFS.
 *  Returns `huge-natural/` so callers open the large unsorted directory first. */
export function prepareCorpus(count = 300) {
  const marker = path.join(corpusDir, `.corpus-${CORPUS_VERSION}`);
  const naturalDir = path.join(corpusDir, "huge-natural");
  if (existsSync(marker) && existsSync(naturalDir)) return naturalDir;

  clearDirectory(corpusDir);

  // 1. huge-natural/: 6,000 files (4,200 unpadded ASCII + 1,800 CJK) + 24 subdirs.
  mkdirSync(naturalDir, { recursive: true });
  const baseEpochSec = 1767000000; // 2025-12-29T10:40:00Z
  const extPool = [".png", ".rs", ".ts", ".md", ".json", ".log", ".pdf", ".txt"];

  for (let d = 1; d <= 24; d += 1) {
    mkdirSync(path.join(naturalDir, `folder_${d}`), { recursive: true });
  }

  const writeDated = (filePath, contents, seed) => {
    writeFileSync(filePath, contents);
    const mtimeSec = baseEpochSec - ((seed * 3793) % (30 * 86400));
    utimesSync(filePath, mtimeSec, mtimeSec);
  };

  // descending odds then ascending evens guarantees unsorted filesystem order.
  const imgOrder = [];
  for (let number = 4199; number >= 1; number -= 2) imgOrder.push(number);
  for (let number = 2; number <= 4200; number += 2) imgOrder.push(number);
  for (const number of imgOrder) {
    const ext = number % 3 === 0 || (number >= 42 && number <= 49) || (number >= 420 && number <= 429) || number === 4200
      ? ".png"
      : extPool[number % extPool.length];
    const size = number % 17 === 0 ? 0 : ((number * 73) % 4096) + 16;
    const name = `IMG_${number}${ext}`;
    writeDated(path.join(naturalDir, name), makePayload(size, name), number);
  }

  for (let i = 1; i <= 900; i += 1) {
    const chName = `第${i}章_文档.md`;
    writeDated(
      path.join(naturalDir, chName),
      makePayload(((i * 97) % 3072) + 32, chName),
      4200 + i,
    );
    const noteName = `项目笔记_${i}.txt`;
    writeDated(
      path.join(naturalDir, noteName),
      makePayload(((i * 131) % 2048) + 24, noteName),
      5100 + i,
    );
  }

  // 2. media/: 24 valid 256x256 RGB PNG images for real thumbnail decoding.
  const mediaDir = path.join(corpusDir, "media");
  mkdirSync(mediaDir, { recursive: true });
  for (let i = 1; i <= 24; i += 1) {
    const name = `photo_${String(i).padStart(2, "0")}.png`;
    writeDated(path.join(mediaDir, name), makePng(256, 256, i), 7000 + i);
  }

  // 3. workspace/: realistic multi-level project tree for previews and search.
  const wsDir = path.join(corpusDir, "workspace");
  const wsDirs = ["src", "src/features/explorer", "docs", "config", "bench", "assets"];
  for (const dir of wsDirs) mkdirSync(path.join(wsDir, dir), { recursive: true });

  writeFileSync(path.join(wsDir, "src", "engine.rs"), buildRustSource());
  writeFileSync(path.join(wsDir, "docs", "architecture.md"), buildMarkdownSource());
  writeFileSync(path.join(wsDir, "config", "settings.json"), buildJsonSource());

  const wsExtensions = [".rs", ".ts", ".tsx", ".md", ".json", ".toml"];
  for (let index = 0; index < count; index += 1) {
    const dir = wsDirs[index % wsDirs.length];
    const extension = wsExtensions[index % wsExtensions.length];
    const file = path.join(wsDir, dir, `entry-${String(index).padStart(4, "0")}${extension}`);
    const body = [
      `// workspace_entry ${index} in ${dir}`,
      `// DirectoryListModel render_frame natural_cmp`,
      `// 中文内容搜索样例：文档索引_${index}`,
      `export const item_${index} = "${dir}/entry-${index}";`,
      "",
    ].join("\n");
    writeDated(file, body, 8000 + index);
  }

  for (let i = 1; i <= 20; i += 1) {
    const idx = String(i).padStart(2, "0");
    writeDated(
      path.join(wsDir, "src", `模块_${idx}.rs`),
      `// 模块_${idx} DirectoryListModel render_frame workspace_entry\npub fn module_${i}() -> usize { ${i} }\n`,
      9000 + i,
    );
    writeDated(
      path.join(wsDir, "docs", `设计文档_${idx}.md`),
      `# 设计文档 ${idx}\n\n涉及 \`DirectoryListModel\` 与 \`render_frame\`（\`workspace_entry\`）。\n`,
      9100 + i,
    );
  }

  // 4. bundle.zip: real deflated ZIP archive with 80 nested entries.
  const zipEntries = [];
  const zipDirs = ["src", "docs", "assets"];
  for (let i = 0; i < 80; i += 1) {
    const dir = zipDirs[i % zipDirs.length];
    const ext = dir === "src" ? ".rs" : dir === "docs" ? ".md" : ".txt";
    zipEntries.push({
      name: `${dir}/archive_item_${String(i).padStart(2, "0")}${ext}`,
      data: makePayload(256 + (i % 8) * 192, `zip-${dir}-${i}`),
    });
  }
  writeFileSync(path.join(corpusDir, "bundle.zip"), makeZip(zipEntries));

  writeFileSync(marker, `${CORPUS_VERSION}\n`);
  return naturalDir;
}

const clearDirectory = (dir) => {
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
};

export const resetProfileDirectory = (dir) => {
  clearDirectory(dir);
  return dir;
};

/** Files with one of `extensions`, searched recursively. */
export function listFiles(dir, extensions) {
  if (!existsSync(dir)) return [];
  const found = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...listFiles(full, extensions));
    else if (extensions.some((extension) => entry.name.endsWith(extension))) found.push(full);
  }
  return found.sort();
}

const TRAINING_ENV = {
  NO_AT_BRIDGE: "1",
};

/**
 * Launch the app on the corpus, let it settle, then let it *quit itself*.
 *
 * `DAE_PERF_TRAIN_QUIT_MS` (see `spawn_training_quit` in `apps/dae/src/main.rs`)
 * makes the app call `AppHandle::exit` after the given delay, which is a clean
 * shutdown: `atexit` and `.fini_array` hooks run, and that is where both profile
 * runtimes write their counters. Killing the process instead was tried and does
 * not work — compiler-rt's continuous mode (`LLVM_PROFILE_FILE=…%c`) leaves a
 * truncated profraw that `llvm-profdata` refuses, and BOLT's runtime only dumps
 * on its timer, which misses everything after the last tick.
 *
 * The kill path below stays as a backstop for a build without the hook (an
 * older binary, or a platform where the app refuses to quit).
 */
export async function runTrainingWorkload({ exe, seconds = 60, env = {}, directory, shell } = {}) {
  if (!existsSync(exe)) fail(`no binary at ${exe} — build it first`);
  const selected = resolveShell(shell);
  const corpus = directory ?? prepareCorpus();
  const binaryArgs = [corpus];

  // Leave a second of slack so the app is up and painted before the timer ends.
  const quitAfterMs = Math.max(1000, (seconds - 1) * 1000);
  const childEnv = { ...process.env, ...TRAINING_ENV, DAE_PERF_TRAIN_QUIT_MS: String(quitAfterMs), ...env };

  let command = exe;
  let commandArgs = binaryArgs;
  const headless = childEnv.DAE_PERF_HEADLESS === "1";
  if (IS_LINUX) {
    // Isolate XDG directories so training neither mutates the user's real config
    // nor skips cold thumbnail/icon decoding via warm user caches.
    const trainingHome = path.join(perfDir, "training-home");
    const configHome = path.join(trainingHome, "config");
    const cacheHome = path.join(trainingHome, "cache");
    const dataHome = path.join(trainingHome, "data");
    mkdirSync(configHome, { recursive: true });
    clearDirectory(cacheHome);
    mkdirSync(dataHome, { recursive: true });
    if (!("XDG_CONFIG_HOME" in env)) childEnv.XDG_CONFIG_HOME = configHome;
    if (!("XDG_CACHE_HOME" in env)) childEnv.XDG_CACHE_HOME = cacheHome;
    if (!("XDG_DATA_HOME" in env)) childEnv.XDG_DATA_HOME = dataHome;

    if (headless) {
      childEnv.QT_QPA_PLATFORM ??= "offscreen";
      childEnv.LIBGL_ALWAYS_SOFTWARE ??= "1";
      say(`headless mode: QT_QPA_PLATFORM=${childEnv.QT_QPA_PLATFORM}`);
    } else if (!childEnv.DISPLAY && !childEnv.WAYLAND_DISPLAY && !childEnv.QT_QPA_PLATFORM) {
      const xvfb = which("xvfb-run");
      if (xvfb) {
        say(`no DISPLAY/WAYLAND_DISPLAY: running under ${xvfb}`);
        childEnv.LIBGL_ALWAYS_SOFTWARE ??= "1";
        command = xvfb;
        commandArgs = ["-a", "-s", "-screen 0 1440x900x24", exe, ...binaryArgs];
      } else {
        warn("no DISPLAY/WAYLAND_DISPLAY and no xvfb-run: falling back to QT_QPA_PLATFORM=offscreen");
        if (selected === "qt") {
          childEnv.QT_QPA_PLATFORM = "offscreen";
          childEnv.LIBGL_ALWAYS_SOFTWARE ??= "1";
        }
      }
    }
  }

  say(`training: ${path.basename(exe)} on ${corpus} — app quits itself after ${Math.round(quitAfterMs / 1000)}s`);

  // The app's own output is the only clue when it dies before the timer — a
  // panic in a `windows_subsystem = "windows"` build is otherwise completely
  // silent. Keep it, and show the tail when the run ends early.
  mkdirSync(perfDir, { recursive: true });
  const logFile = path.join(perfDir, "training.log");
  const logFd = openSync(logFile, "w");
  // An inherited profile path (a shell that exported it, or a previous run)
  // would send the counters somewhere this script does not read.
  if (!("LLVM_PROFILE_FILE" in env)) delete childEnv.LLVM_PROFILE_FILE;

  const child = spawn(command, commandArgs, {
    cwd: repoRoot,
    env: childEnv,
    stdio: ["ignore", "ignore", logFd],
    detached: IS_LINUX,
  });
  const output = () => {
    const text = existsSync(logFile) ? readFileSync(logFile, "utf8").trim() : "";
    return text ? `\n${text.split("\n").slice(-12).join("\n")}` : "";
  };

  const exited = new Promise((resolve) => child.once("exit", (code, signal) => resolve({ code, signal })));
  // Wait out the training window plus a shutdown grace period: WebKit teardown
  // and the profile flush both happen after `exit(0)` is requested.
  const early = await Promise.race([exited, sleep((seconds + 20) * 1000).then(() => null)]);

  if (early) {
    const clean = early.code === 0;
    if (clean) say(`training run finished (code 0)`);
    else {
      warn(
        `the training run exited with code ${early.code}${early.signal ? `, signal ${early.signal}` : ""} ` +
          `before its timer — the profile covers only what it reached${output()}`,
      );
    }
  } else {
    // Backstop: the app never asked to go, so nothing has been written yet.
    // The tail is printed here as well as above: whether the hook armed at all
    // is the difference between "the timer never started" and "it fired and the
    // exit did not finish", and that decision belongs to whoever reads this.
    warn(
      `the app did not quit on its own within ${seconds + 20}s; killing it ` +
        `(the profile will be incomplete)${output()}`,
    );
    signal(child, "SIGTERM");
    const stopped = await Promise.race([exited, sleep(4000).then(() => null)]);
    if (!stopped) {
      signal(child, "SIGKILL");
      await Promise.race([exited, sleep(4000)]);
    }
  }

  closeSync(logFd);
  return corpus;
}

const signal = (child, name) => {
  if (child.pid === undefined) return;
  try {
    if (IS_LINUX) process.kill(-child.pid, name);
    else child.kill(name === "SIGKILL" ? "SIGKILL" : "SIGTERM");
  } catch {
    // already gone, or the group no longer exists
  }
};

// ---------------------------------------------------------------------------
// CLI entry

export const isMain = (url) => {
  const entry = process.argv[1];
  if (!entry) return false;
  try {
    return path.resolve(entry) === path.resolve(fileURLToPath(url));
  } catch {
    return false;
  }
};

/** Wrap a CLI body: `PerfError` prints its message and exits 1, anything else
 *  keeps its stack because it is a bug in this script, not in the build. */
export const runCli = (body) => {
  body().catch((error) => {
    if (error instanceof PerfError) {
      console.error(`\n${red("✖")} ${error.message}`);
      process.exit(1);
    }
    console.error(error);
    process.exit(1);
  });
};
