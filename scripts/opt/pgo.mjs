// Staged LLVM IR PGO for the app (`docs/pgo-bolt.md`).
//
//   bun run perf:pgo:instrument   # build with -Cprofile-generate
//   … use the app for a few minutes …
//   bun run perf:pgo:merge        # llvm-profdata merge -> .perf/pgo/dae.profdata
//   bun run perf:pgo:build        # build with -Cprofile-use
//
// The split is deliberate: what the profile says is entirely a function of how
// the instrumented build was used, so the training run belongs to whoever knows
// the hot paths. `train` exists for the one case where there is nobody to drive
// the app — the release workflow — and it only replays a scripted workload.

import path from "node:path";
import { existsSync, rmSync } from "node:fs";
import {
  appBinary,
  boltLinkFlags,
  buildShell,
  fail,
  fileSize,
  findLlvmTool,
  humanSize,
  IS_LINUX,
  IS_WINDOWS,
  isElf,
  isMain,
  listFiles,
  PROFILE_USE_ARGS,
  pgoProfilePath,
  pgoRawDir,
  perfDir,
  prepareCorpus,
  profiledCxxEnv,
  lldLinker,
  qtDir,
  repoRoot,
  resetProfileDirectory,
  resolveShell,
  run,
  runCli,
  runTrainingWorkload,
  rustcLlvmVersion,
  rustflagsEnv,
  say,
  step,
  toolVersion,
  warn,
  warnOnLlvmMismatch,
  which,
} from "./lib.mjs";

const USAGE = `LLVM IR PGO for dae.

  bun scripts/opt/pgo.mjs instrument [--bolt]   build with -Cprofile-generate
  bun scripts/opt/pgo.mjs train [--seconds N]   instrument, replay a workload, merge (CI)
  bun scripts/opt/pgo.mjs merge                 llvm-profdata merge the raw counters
  bun scripts/opt/pgo.mjs build [--bolt]        build with -Cprofile-use
  bun scripts/opt/pgo.mjs flags [--bolt]        print $GITHUB_ENV lines for a CI build
  bun scripts/opt/pgo.mjs status                tool versions and artifact sizes
  bun scripts/opt/pgo.mjs clean                 remove ${path.relative(repoRoot, perfDir) || ".perf"}/

Options
  --qt              profile the Qt Quick shell (\`cargo build -p dae-app\`,
                    apps/dae) instead of the Tauri shell. Also enabled by
                    DAE_PERF_SHELL=qt.
  --bolt            also link with --emit-relocs and keep symbols, i.e. the
                    input LLVM BOLT needs (see scripts/opt/bolt.mjs). Linux only:
                    the flag is a GNU ld flag and BOLT only rewrites ELF. When
                    ld.lld reports the same LLVM major as rustc, the link also
                    gets -fuse-ld=lld (DAE_LLD=0 opts out; a mismatch falls back
                    to GNU ld with a warning).
  --seconds N       training run length for \`train\` (default 45)
  --target TRIPLE   cross build, as in \`cargo build --target\`; also where the
                    produced binary is looked for (macOS aarch64 on CI)
  --bundle          let \`build\` produce installers as well (Tauri only; slow)
`;

function parseArgs(argv) {
  const [command, ...rest] = argv;
  const flags = { bolt: false, bundle: false, qt: false, seconds: 45, target: "" };
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (arg === "--qt") flags.qt = true;
    else if (arg === "--bolt") flags.bolt = true;
    else if (arg === "--bundle") flags.bundle = true;
    else if (arg === "--seconds") flags.seconds = Number(rest[(index += 1)]);
    else if (arg.startsWith("--seconds=")) flags.seconds = Number(arg.slice("--seconds=".length));
    else if (arg === "--target") flags.target = rest[(index += 1)] ?? "";
    else if (arg.startsWith("--target=")) flags.target = arg.slice("--target=".length);
    else if (arg === "--help" || arg === "-h") {
      console.error(USAGE);
      process.exit(0);
    } else fail(`unknown argument ${arg}\n\n${USAGE}`);
  }
  // `appBinary()` resolves the target sub-directory from this variable, so a
  // cross build looks in `target/<triple>/release/` instead of the host's.
  if (flags.target) process.env.DAE_PERF_TARGET_TRIPLE = flags.target;
  // Every lib.mjs helper reads this, including the default parameter values
  // that `bolt.mjs`/`post-link.mjs` rely on.
  if (flags.qt) process.env.DAE_PERF_SHELL = "qt";
  return { command, flags };
}

const targetArgs = (target) => (target ? ["--target", target] : []);

const profdataTool = () => {  const tool = findLlvmTool("llvm-profdata", {
    hint: "Install it with `rustup component add llvm-tools-preview` — rustc writes profraw files that a mismatched LLVM may not read.",
  });
  warnOnLlvmMismatch(tool);
  return tool;
};

const rawProfiles = () => listFiles(pgoRawDir, [".profraw"]);

/** Both shells build and *run* instrumented helper binaries before the app
 *  exists: Tauri's `beforeBuildCommand` runs `bindings:export`, and cargo
 *  compiles and runs every build script. Those counters describe the build
 *  tooling, not the app, so they are thrown away as soon as the build is done:
 *  whatever is in the directory afterwards was produced by the training run
 *  and nothing else. */
function dropBuildTimeProfiles() {
  const stale = rawProfiles();
  if (stale.length) say(`dropping ${stale.length} profraw file(s) written by build-time programs`);
  resetProfileDirectory(pgoRawDir);
}

const instrumentFlags = () => ["-C", `profile-generate=${pgoRawDir}`];

/** The instrumented build is the only one that links compiler-rt's profiling
 *  runtime, and `perf-train` is what lets the app's training hook
 *  (`apps/dae/src/main.rs`) calls
 *  `__llvm_profile_write_file` — flushing the counters itself instead of
 *  trusting the exit path to finish. Any other build with this feature fails to
 *  link, so it cannot be switched on by accident. */
const TRAIN_FEATURE_ARGS = ["--features", "perf-train"];

const useFlags = () => ["-C", `profile-use=${pgoProfilePath}`, ...PROFILE_USE_ARGS];

/** The C++ half of the Qt bridge, handed to `apps/dae/build.rs` and
 *  `crates/dae-qt/build.rs`. It only applies where the C++ compiler is clang
 *  with the same LLVM major as rustc; those build scripts warn and ignore the
 *  variable for MSVC/GCC, whose profiles `llvm-profdata` cannot merge.
 *
 *  `profiledCxxEnv` also picks clang on Linux, where `cc` would otherwise
 *  default to GCC and silently leave the bridge out of the profile.
 *
 *  The Tauri shell has no cxx-qt bridge, so it gets nothing. */
function cxxProfileEnv(kind) {
  if (resolveShell() !== "qt") return {};
  const compiler = profiledCxxEnv();
  return kind === "generate"
    ? { ...compiler, DAE_PERF_CXX_PROFILE_GENERATE: pgoRawDir }
    : { ...compiler, DAE_PERF_CXX_PROFILE_USE: pgoProfilePath };
}

function describeArtifacts() {
  const raw = rawProfiles();
  const exe = appBinary();
  say(`profiles: ${path.relative(repoRoot, pgoRawDir)} (${raw.length} profraw, ${humanSize(raw.reduce((sum, file) => sum + fileSize(file), 0))})`);
  say(`merged:   ${path.relative(repoRoot, pgoProfilePath)} (${existsSync(pgoProfilePath) ? humanSize(fileSize(pgoProfilePath)) : "missing"})`);
  say(`binary:   ${path.relative(repoRoot, exe)} (${existsSync(exe) ? humanSize(fileSize(exe)) : "missing"})`);
}

const warnBoltPlatform = (bolt) => {
  if (bolt && !IS_LINUX) {
    warn(
      "--bolt adds `-Wl,--emit-relocs`, which only GNU ld–style linkers accept, and LLVM BOLT " +
        "only rewrites ELF binaries — this is a Linux-only flag",
    );
  }
};

function instrument({ bolt, target }) {
  step("instrumented build (-Cprofile-generate)");
  warnBoltPlatform(bolt);
  resetProfileDirectory(pgoRawDir);
  profdataTool();
  say(`profile directory emptied: ${path.relative(repoRoot, pgoRawDir)}`);
  buildShell({
    env: { ...rustflagsEnv(instrumentFlags()), ...cxxProfileEnv("generate") },
    args: [...targetArgs(target), ...TRAIN_FEATURE_ARGS],
  });
  dropBuildTimeProfiles();

  const suffix = resolveShell() === "qt" ? ":qt" : "";
  const exe = appBinary();
  console.log(
    [
      "",
      "Now train the binary that was just built:",
      "",
      `  ${exe}`,
      "",
      "Open a few real directories (the ones that feel slow), run a search, open a",
      "terminal, switch views — a few minutes of ordinary use is what the profile",
      "should describe. Then close it and run:",
      "",
      `  bun run perf:pgo${suffix}:merge`,
      "",
      bolt
        ? `The merge is followed by \`bun run perf:pgo${suffix}:build --bolt\`, which keeps symbols\nand relocations so scripts/opt/bolt.mjs can run LLVM BOLT afterwards.`
        : `The merge is followed by \`bun run perf:pgo${suffix}:build\`.`,
    ]
      .filter(Boolean)
      .join("\n"),
  );
}

function merge() {
  step("llvm-profdata merge");
  const raw = rawProfiles();
  if (!raw.length) {
    fail(
      `no .profraw files in ${path.relative(repoRoot, pgoRawDir)}.\n` +
        "Build with `bun run perf:pgo:instrument`, run that binary, then merge. " +
        "If you did run it: rustc writes the counters next to the exe only when " +
        "`LLVM_PROFILE_FILE` is unset, so an inherited value in your shell would " +
        "have sent them elsewhere.",
    );
  }
  const tool = profdataTool();
  const mergeArgs = ["merge", "-o", pgoProfilePath, ...raw];
  let summaryTool = tool;
  let merged = run(tool, mergeArgs, { capture: true, allowFailure: true, quiet: true });
  if (!merged.ok && /zlib/i.test(merged.stderr ?? "")) {
    // rustup's llvm-profdata is built without zlib on some hosts. A clang-cl
    // instrumented C++ bridge writes compressed profraw in LLVM 23, which that
    // reader rejects even though its profdata reader is fine. A full LLVM
    // install on PATH ships the same LLVM major with zlib support; same-major
    // profraw/profdata is the compatibility rule that matters.
    const fallback = which("llvm-profdata");
    if (fallback && path.resolve(fallback) !== path.resolve(tool)) {
      warn(
        "rustc's llvm-profdata was built without zlib and cannot read the compressed profraw " +
          `written by the clang-instrumented C++ units; retrying with ${fallback}`,
      );
      warnOnLlvmMismatch(fallback);
      summaryTool = fallback;
      merged = run(fallback, mergeArgs, { capture: true, allowFailure: true, quiet: true });
    }
  }
  if (!merged.ok) {
    fail(
      `llvm-profdata merge exited with ${merged.status ?? "an error"}` +
        (merged.stderr
          ? `\n${merged.stderr.trim().split("\n").slice(-10).join("\n")}`
          : "\nSet DAE_LLVM_PROFDATA to a same-LLVM llvm-profdata built with zlib."),
    );
  }
  step("merged");
  say(`${path.relative(repoRoot, pgoProfilePath)} — ${humanSize(fileSize(pgoProfilePath))} from ${raw.length} profraw file(s)`);
  // The only honest signal that the training run covered anything: a profile
  // with data in it reports tens of thousands of functions and a non-zero total
  // count. An empty one reports zero, and `-Cprofile-use` would then do nothing
  // at all while still looking like a successful build.
  const summary = run(summaryTool, ["show", pgoProfilePath], { capture: true, quiet: true, allowFailure: true });
  for (const line of (summary.stdout ?? "").split("\n")) {
    if (/^(Total functions|Total count|Maximum function count|Total number of blocks):/.test(line.trim())) {
      say(line.trim());
    }
  }
  say(`next: bun run perf:pgo${resolveShell() === "qt" ? ":qt" : ""}:build`);
}

function build({ bolt, bundle, target }) {
  step(`profile-use build${bolt ? " + BOLT link flags" : ""}`);
  warnBoltPlatform(bolt);
  if (!existsSync(pgoProfilePath)) {
    fail(
      `no merged profile at ${path.relative(repoRoot, pgoProfilePath)}.\n` +
        "Run `bun run perf:pgo:instrument`, use the app, then `bun run perf:pgo:merge`.",
    );
  }
  const env = {
    ...rustflagsEnv([...(bolt ? boltLinkFlags() : []), ...useFlags()]),
    ...cxxProfileEnv("use"),
  };
  // The release profile strips, which removes exactly what BOLT reads. The
  // post-link step strips the binary again once BOLT is done with it.
  if (bolt) env.CARGO_PROFILE_RELEASE_STRIP = "false";
  buildShell({ env, bundle, args: targetArgs(target) });

  const exe = appBinary();
  step("built");
  describeArtifacts();
  if (bolt) {
    say("next: bun run perf:bolt   (Linux only — BOLT rewrites ELF, not PE or Mach-O)");
  }
}

function flags({ bolt }) {
  // stdout is appended to $GITHUB_ENV by the workflow, so it must contain
  // nothing but assignments; the diagnostics from rustflagsEnv go to stderr.
  warnBoltPlatform(bolt);
  const extra = [...(bolt ? boltLinkFlags() : []), ...(existsSync(pgoProfilePath) ? useFlags() : [])];
  if (!existsSync(pgoProfilePath)) {
    warn(
      `no merged profile at ${path.relative(repoRoot, pgoProfilePath)}: ` +
        "this build gets the link flags but no profile, so it is not PGO",
    );
  }
  const env = rustflagsEnv(extra);
  const compiler = profiledCxxEnv();
  const lines = [
    `CARGO_ENCODED_RUSTFLAGS=${env.CARGO_ENCODED_RUSTFLAGS}`,
    ...(bolt ? ["CARGO_PROFILE_RELEASE_STRIP=false"] : []),
    ...Object.entries(compiler).map(([name, value]) => `${name}=${value}`),
  ];
  // The C++ bridge reads its own profile through the build script; on MSVC or
  // GCC the build script warns and ignores it, so the Rust profile is still
  // used. Only emitted when a profile exists, matching the Rust flag above.
  if (resolveShell() === "qt" && existsSync(pgoProfilePath)) {
    lines.push(`DAE_PERF_CXX_PROFILE_USE=${pgoProfilePath}`);
  }
  process.stdout.write(`${lines.join("\n")}\n`);
}

async function train({ seconds, target }) {
  step(`PGO training run (${seconds}s)`);
  if (!Number.isFinite(seconds) || seconds <= 0) fail("--seconds must be a positive number");
  resetProfileDirectory(pgoRawDir);
  profdataTool();
  // `prepareCorpus` returns the large natural-order directory; listing the
  // corpus root instead would never create enough rows for the worker sort.
  const corpus = prepareCorpus();
  buildShell({
    env: { ...rustflagsEnv(instrumentFlags()), ...cxxProfileEnv("generate") },
    args: [...targetArgs(target), ...TRAIN_FEATURE_ARGS],
  });
  dropBuildTimeProfiles();

  const exe = appBinary();
  if (!existsSync(exe)) fail(`the instrumented build produced no binary at ${exe}`);
  // No `LLVM_PROFILE_FILE` here: rustc already told the runtime to write into
  // `pgoRawDir`, and the app quits cleanly (DAE_PERF_TRAIN_QUIT_MS), so the
  // default per-process naming is what we want. The C++ units are compiled with
  // a file name in the same directory, so one merge sees both halves.
  await runTrainingWorkload({ exe, seconds, directory: corpus, shell: resolveShell() });

  const raw = rawProfiles();
  if (!raw.length) {
    fail(
      `the training run wrote no .profraw files into ${path.relative(repoRoot, pgoRawDir)}.\n` +
        "The app most likely never started (no display, Qt's bin directory not on " +
        "PATH, or a missing WebKit/Qt platform plugin), so there is nothing to merge.\n" +
        `Read ${path.relative(repoRoot, path.join(perfDir, "training.log"))}: ` +
        "`[perf] training quit armed` means the binary started, `profile counters flushed` " +
        "means the counters reached the disk. The first without the second means the flush " +
        "is missing from the build (no `perf-train`), and neither means the app never started.",
    );
  }
  merge();
}

function status() {
  step("shell");
  say(`${resolveShell()} — ${path.relative(repoRoot, qtDir)}`);
  step("toolchain");
  const rustcLlvm = rustcLlvmVersion();
  say(`rustc LLVM ${rustcLlvm ?? "unknown"}`);
  for (const tool of ["llvm-profdata", "llvm-bolt", "merge-fdata", "perf2bolt"]) {
    const found = findLlvmTool(tool, { required: false });
    say(`${tool.padEnd(14)} ${found ? `${found} (${toolVersion(found)})` : "not found"}`);
  }
  // The BOLT build only adds its own lld flag when the LLVM major matches; the
  // status line mirrors that decision so a surprising link does not take
  // another fat-LTO build to diagnose. (qt-build-utils may still choose lld.)
  if (IS_LINUX) {
    const lld = lldLinker();
    say(
      `${"ld.lld".padEnd(14)} ${
        lld.usable
          ? `${lld.path} (LLD ${lld.version}, usable)`
          : `${lld.reason}${lld.disabled ? "" : " — this script will not add -fuse-ld=lld"}`
      }`,
    );
  }
  // The C++ half also matters on Windows: MSVC's cl.exe cannot contribute to
  // the profile, while a same-LLVM clang-cl can. Print the decision either way.
  if (IS_LINUX || IS_WINDOWS) {
    const compiler = profiledCxxEnv();
    say(
      `${"C++ profile".padEnd(14)} ${
        compiler.CXX ?? "no matching clang (C++ bridge stays out of the profile)"
      }`,
    );
  }
  step("artifacts");
  describeArtifacts();
  const exe = appBinary();
  if (existsSync(exe)) say(`binary format: ${isElf(exe) ? "ELF (BOLT-able)" : "not ELF (BOLT cannot rewrite it)"}`);
}

function clean() {
  step(`removing ${path.relative(repoRoot, perfDir)}`);
  rmSync(perfDir, { recursive: true, force: true });
  say("done");
}

if (isMain(import.meta.url)) runCli(async () => {
  const { command, flags: parsed } = parseArgs(process.argv.slice(2));
  switch (command) {
    case "instrument":
      return instrument(parsed);
    case "train":
      return train(parsed);
    case "merge":
      return merge();
    case "build":
      return build(parsed);
    case "flags":
      return flags(parsed);
    case "status":
      return status();
    case "clean":
      return clean();
    default:
      console.error(USAGE);
      process.exit(command ? 1 : 0);
  }
});
