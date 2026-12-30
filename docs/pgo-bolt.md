# PGO 与 BOLT：编译期和后链接的两种优化

> **2026-12-02 更新：Windows PGO 复测（P3）——旧排序退化消失，启动仍无收益。**
> 用 2,600 行自然序语料重新训练后，旧 119,990 行 `sort` 的 +3.5% 退化已经消失：
> 120,000 行自然序目录 7 轮交替，`sort` 中位 **55.8 → 45.9 ms（−17.7%）**，PGO 组
> 43.7–48.7 ms 与基线组 51.6–61.0 ms 完全不重叠。启动三项仍无可测收益（2,600 行
> 语料 PGO 反而慢 4–9 ms，120,000 行在噪声内）。C++ 半在 Windows 上现在也能进入同一份
> `.profdata`：本机 LLVM 23.1.7 的 `clang-cl` 编译 cxx-qt 桥与 QML AOT，profile 函数数
> 49,001 → **85,908**，完整训练 / merge / `-Cprofile-use` 构建 / 启动均通过；代价是
> rustup 的 `llvm-profdata` 不带 zlib，合并 clang 压缩过的 profraw 需要 PATH 上同 LLVM
> 主版本的 `llvm-profdata`（`pgo.mjs merge` 已自动回退）。数据与复现见 §10。
>
> **2026-12-01 更新：Linux lld 选择与 A/B 闭环（P3）。** `--bolt` 构建现在显式带
> `-fuse-ld=lld`（`scripts/opt/lib.mjs::lldLinkFlags()`），并在链接前检查 PATH 上的
> `ld.lld` 与 rustc 是同一 LLVM 主版本；不匹配时只警告，不添加这个 flag，让
> `cxx-qt` 的 `qt-build-utils` 或编译器默认值决定（上游仍可能自己选 lld/gold/mold）。
> 实测同一份 PGO profile 的 `--bolt` 重链接：
> **GNU ld.bfd 136.6 s → LLD 23.1.5 117.2 s（−14.2%）**。需要先说明：`qt-build-utils`
> 在本机已经会自动选 lld，所以这不是「默认从 bfd 换成 lld」的收益，而是把既有选择
> 变成显式、可校验，并让 CI 在没有 `lld` 包装器时也能落到同一版本。
> `profiledCxxEnv()` 同时改为优先找 `clang++-<rustc LLVM major>` 与
> `/usr/lib/llvm-<major>/bin/clang++`，C++ 桥不再取决于 `clang++` 符号链接指向哪一份。
> BOLT 的 `-dyno-stats` 与 `DAE_STARTUP_PERF=1` A/B 见 §9：训练负载上动态指令数
> **−1.4%**、总分支 **−6.6%**，但启动三个标记的中位差都在 ±1.6 ms 内、小于组内散布，
> **没有可测的启动收益**。
>
> **状态：已接入；2026-11-18 旧语料 A/B 无可测收益，2026-12-02 新语料在完成重排上转为正收益（§10）。** 两个壳都接上了：
> `qt`（`apps/dae`，cxx-qt 桥）与已退役的 Tauri 腿的脚本同源。本地流程（Windows）与
> `release.yml` 都覆盖，Linux 额外带 LLVM BOLT；每一步都有降级路径。
>
> **2026-11-30 更新：训练覆盖已补齐。** 脚本化语料改为 2,600 条非定宽名，越过
> `WORKER_SORT_MIN_ROWS` 迫使完成重排执行；QML 驱动在 `DAE_PERF_TRAIN_QUIT_MS` 存在时
> 滚动列表/网格、搜索并切换视图。Linux 的 `CXX` 由 `profiledCxxEnv` 自动选与 rustc
> 同 LLVM 主版本的 `clang++`，C++ 桥与 QML AOT 单元进入同一份 profile。旧 A/B 的
> 结论（没有正数）仍然有效。验证数据见
> [`docs/decisions/linux-qt-startup.md`](decisions/linux-qt-startup.md) §4。
>
> **A/B 的数字（Windows x64，Ryzen 9 7940H，K: ReFS，同一份工作区代码，两两交替采样）：**
> 下表是 2026-11-18 旧定宽语料的 A/B，保留作对照；2026-12-02 自然序语料的结果见 §10。
>
> | 口径 | 基线（plain release） | `-Cprofile-use` | 判读 |
> |---|---:|---:|---|
> | 启动 `qml-root-completed`（7 次/组，中位） | 1098.98 ms | 1079.79 ms | −1.7%，但组内散布 ±40 ms，逐对比符号翻转 → 噪声内 |
> | 启动 `first-frame`（同上） | 1231.94 ms | 1206.83 ms | −2.0%，同上 |
> | 启动 `qml-first-list`（同上） | 1470.56 ms | 1459.73 ms | −0.7%，同上 |
> | 完成重排 `sort`（119,990 行 worker，5 次/组，`DAE_LOG=debug` 的 `re-sort` 行） | 78.3 ms（75.0–81.4） | 81.1 ms（79.4–83.8） | **+3.5%，两组分布几乎不重叠，是变慢不是噪声** |
> | 同上 `reset` | 85.1 ms | 86.9 ms | +2%，边缘 |
>
> **判读：这份 profile 是 `train` 用语料目录跑出来的，而语料是定宽名字，`rows_are_sorted`
> 守卫通过、完成重排序路径一次都没执行——`-Cprofile-use` 拿不到它的计数，把这条真实热点
> 当冷路径布局，反而吃了 3.5%。启动时间线由 Qt DLL、字体数据库、QML 实例化主导，本来
> 就不是 IR PGO 动得到的。** 结论：不要用这份脚本化 profile 宣称收益；要让 PGO 值回构建，
> 训练负载必须含自然序目录的导航（`huge-natural` 一类，逼出 `re-sort`），或者干脆不用
> ——当前 profile 下，plain release 与 PGO 打平（启动）且排序更慢。
>
> 收益的复现命令与语料见 §3 与本节末尾的「A/B 复现」；按 `docs/decisions/` 的习惯，
> 没有正数之前，任何地方都不要写「PGO 让 dae 更快」。
>
> 选择哪个壳：`--qt`（或 `DAE_PERF_SHELL=qt`）。不带参数时仍是 Tauri，直到旧壳退役。

改动只有少数几处是产品代码/配置，其余都是脚本：

| 文件 | 作用 |
|---|---|
| `scripts/opt/lib.mjs` | 壳选择、rustflags 合并、LLVM 工具查找、训练负载 |
| `scripts/opt/pgo.mjs` | 分阶段 PGO（instrument / merge / build） |
| `scripts/opt/bolt.mjs` | BOLT（instrument / collect / merge / optimize） |
| `scripts/opt/post-link.mjs` | `beforeBundleCommand` 钩子，BOLT 的接线点 |
| `scripts/install-llvm.sh` | GitHub Actions 上安装与 rustc 同 LLVM 主版本的 clang/lld/BOLT |
| `src-tauri/tauri.perf.conf.json` | 只被 CI 的 Tauri Linux 腿 `--config` 加进去 |
| `src-tauri/src/lib.rs` | Tauri 的训练退出钩子（见 §3） |
| `apps/dae/Cargo.toml`、`apps/dae/src/main.rs` | `perf-train` feature 与 Qt 的训练退出钩子（见 §3） |
| `apps/dae/build.rs`、`crates/dae-qt/build.rs` | cxx-qt C++ 半的 profile flag（见 §2.1） |
| `.github/workflows/release.yml` | 两条腿都训练/导出 flag；Linux 的 BOLT 与 `tauri.perf.conf.json` |
| `.github/workflows/perf-check.yml` | 手动检查 `--qt` 的训练链路 |

`[profile.release]` 本身没改：`strip = true` 是发货想要的，BOLT 构建通过
`CARGO_PROFILE_RELEASE_STRIP=false` 从环境覆盖它，因为 `tauri build` 只会编 `release`
这个 profile，没有 `--profile` 可选。

## 1. 为什么是这两种

- **PGO（IR 插桩）** 让编译器知道「哪个分支常走、哪个调用点是单态的」。rustc 的接口是
  `-Cprofile-generate` / `-Cprofile-use`，profile 是 LLVM 的 IR 级插桩数据，所以叫
  「LLVM IR PGO」，与 Clang 的 `-fprofile-generate` 是同一套 runtime（`compiler-rt`）。
- **BOLT** 在**链接之后**重写已经固定的机器码：按 profile 重排基本块、把冷函数拆到远处、
  做 ICF。它拿到的信息是 PGO 拿不到的——链接器把各 crate 的 `.text` 按什么顺序拼起来、
  fat LTO 之后内联成了什么样。两者不重复，叠加才合理。

### 顺带回答「CSPGO」

如果指的是 Clang 的 `-fcs-profile-generate`（context-sensitive PGO），**rustc 没有这个开关**，
不是「没接」，是上游没有暴露：rustc 只转译 `-Cprofile-generate/-Cprofile-use` 两个选项，
没有第二遍 CSPGO 的入口。要 CSPGO 只能等 rustc 支持，或者把热点 crate 改成 C/C++ 并用
Clang 编——那不属于这个项目。所以这里做的是「LLVM IR 插桩 PGO」，不是 CSPGO。

## 2. 前置条件

```bash
rustup component add llvm-tools-preview   # llvm-profdata：必须和 rustc 同版本 LLVM
```

`llvm-profdata` **优先从 rustc 的 sysroot 里取**（`$(rustc --print sysroot)/lib/rustlib/<host>/bin`），
而不是 PATH 上的随便一个 LLVM：profraw 是带版本的格式，版本不匹配的后果不是立刻报错，
而是在两小时后的 `-Cprofile-use` 阶段才发现 profile 读不了。找不到时会退到 PATH 与
`/usr/lib/llvm-*/bin`，并**警告版本不一致**而不是静默继续。

BOLT 不在 rustup 里，要单独装（ELF / Linux 才有）：

```bash
sudo apt install llvm-bolt        # Ubuntu 25.04+、Debian 13+、Fedora 42+
# 或者 LLVM 官方仓库 / 发行版的 bolt-NN 包，二进制在 /usr/lib/llvm-NN/bin/llvm-bolt
```

工具路径可以用 `DAE_LLVM_PROFDATA`、`DAE_LLVM_BOLT`、`DAE_MERGE_FDATA`、`DAE_LLVM_STRIP` 覆盖。
`bun run perf:pgo:status`（或 `perf:pgo:qt:status`）会列出版本、产物大小、以及目标二进制
能不能被 BOLT 处理。

BOLT 构建还要求 `ld.lld` 与 rustc 同 LLVM 主版本（`lld` 包，二进制名 `ld.lld`）：

```bash
sudo apt install lld clang        # Ubuntu/Debian；版本需与 rustc 的 LLVM 主版本一致
```

`--bolt` 构建会检查 PATH 上的 `ld.lld --version`。主版本一致才加
`-C link-arg=-fuse-ld=lld`；否则打印 `not adding -fuse-ld=lld: …`，不添加这个
flag，`build`/`flags` 仍能完成。注意这只控制本脚本：`cxx-qt` 的 `qt-build-utils`
仍可能按自己的探测选择 lld。要固定最终链接器，显式用 `RUSTFLAGS` 指定
（`-fuse-ld=bfd` 会同时让 `qt-build-utils` 让路）。`perf:pgo:status` 会把这次构建
会选的 `ld.lld` 路径/版本和 C++ profile 编译器一起打印出来。

**GitHub Actions 的版本现实：** `ubuntu-26.04` 镜像（20261129 构建）预装
Clang 20.1.8 / 21.1.8 / 22.1.2，Ubuntu 26.04 仓库最高 LLVM 22（默认 21），
而 rustc 1.100.1 是 LLVM 23.1.5。CI 因此通过 `scripts/install-llvm.sh 23` 从
apt.llvm.org 安装 `clang-23` / `lld-23` / `bolt-23` / `libclang-rt-23-dev`，并把
`ld.lld`、`lld`、`llvm-bolt`、`merge-fdata`、`perf2bolt` 的未版本化名链接到
`/usr/local/bin`（先于 `/usr/bin`）。这样 `profiledCxxEnv()` 能找到 `clang++-23`，
`lldLinker()` 能拿到 LLD 23，`findLlvmTool("llvm-bolt")` 也拿到 BOLT 23。
`release.yml` 的安装是尽力而为：镜像不可达时回退发行版 BOLT，发布仍继续（C++ 半可能
不进 profile）；`perf-check.yml` 不带回退，专门让这条链路的失败变红。该安装脚本已在
`ubuntu-base-26.04` chroot 中实跑通过（`ld.lld`/`llvm-bolt` 23.1.7，`clang++-23` 23.1.7，
`libclang_rt.profile-x86_64.a` 就位）。

### 2.1 C++ 半：cxx-qt 桥里能被优化的只有这一小块

Qt 本体是预编译 DLL/dylib，PGO 动不到；启动路径上属于本项目的 C++ 只有 cxx-qt 生成的
胶水与 `crates/dae-qt/cpp/` 的桥接文件。它们在 `apps/dae/build.rs` 与
`crates/dae-qt/build.rs` 里通过 `cc` 编译，所以 PGO 脚本把两个环境变量交给构建脚本：

| 变量 | 阶段 | flag |
|---|---|---|
| `DAE_PERF_CXX_PROFILE_GENERATE` | 插桩 | `-fprofile-generate=<raw>` |
| `DAE_PERF_CXX_PROFILE_USE` | 使用 | `-fprofile-use=<profdata>` |

**必须使用 LLVM IR 级 PGO flag（`-fprofile-generate` / `-fprofile-use`），而不是前端 AST 级的 `-fprofile-instr-*`。** `rustc` 的 `-Cprofile-generate` / `-Cprofile-use` 产出并消费的是 `Instrumentation level: IR` 的 profile；此前混用前端 `-fprofile-instr-*` 会导致 clang 在 `-fprofile-instr-use` 阶段报 `function control flow change detected (hash mismatch) ... count discarded [-Wbackend-plugin]` 并丢弃 C++ 计数。2026-12-30（见 §11）改为 IR flag 后，C++ 桥、QML AOT 单元以及 `crates/dae-qt/build.rs` 里编译的内置 tree-sitter C 语法全部无警告共用同一份 `.profdata`。

**只有 clang / clang-cl 能参与**，而且它的 LLVM 主版本必须和 rustc 的一致——profraw 是带版本的，
MSVC / GCC 的 profile 数据 `llvm-profdata` 根本无法合并。构建脚本检测到不是 clang/clang-cl 或
版本不一致时会打一条 `cargo:warning` 并跳过 C++ 半，**Rust 半照常**。因此：

- macOS（Qt 用的就是 clang，且版本与 rustc 一致时）：C++ 桥也进 profile；
- Windows：`profiledCxxEnv` 在 `CXX` 未显式设置时，按 PATH 上的 `clang-cl`、
  `C:\Program Files\LLVM\bin\clang-cl.exe`、`DAE_LLVM_DIR` 的顺序找一份与 rustc 同 LLVM
  主版本的 clang-cl。clang-cl 使用 MSVC ABI 和同一套 Qt MSVC 导入库，cxx-qt 桥与 QML AOT
  因此能和 Rust 进同一份 `.profdata`（2026-12-02 实测，见 §10）。`release.yml` 的 Windows
  Qt 腿会在训练前下载 LLVM 23.1.7 并把 `bin` 放进 `GITHUB_PATH`，所以正式发布的 C++ 半也
  进 profile；Tauri 腿没有 cxx-qt 桥，不受影响。找不到匹配的 clang-cl 时
  保持 MSVC `cl.exe`，C++ 半不进 profile。注意 rustup 的 `llvm-profdata` 在 Windows 上
  可能不带 zlib，读不了 clang 写出的压缩 profraw；`pgo.mjs merge` 会回退到 PATH 上同
  LLVM 主版本的 `llvm-profdata`（也可用 `DAE_LLVM_PROFDATA` 显式指定）；
- Linux：`scripts/opt/lib.mjs::profiledCxxEnv` 在 `CXX` 未显式设置时，按
  `clang++-<rustc LLVM major>`、`clang++`、`/usr/lib/llvm-<major>/bin/clang++`
  （以及 `/usr/local/lib`）的顺序找第一份主版本匹配的 clang++，不再只看 PATH 上
  `clang++` 符号链接指向的版本。显式 `CXX` 仍然优先，脚本只检查并警告版本不一致，
  不会覆盖它。找不到匹配的 clang 时才回落 GCC，并由构建脚本警告。
  `pgo.mjs flags` 也会把选中的 `CXX`/`CC` 写进 `$GITHUB_ENV`，所以 CI 的正式产物同样覆盖
  C++ 半。

这不是「少接了一半」，而是「另一半的工具链不支持同一份 profile」。Qt 本体无论哪种
情况都不会被优化。

## 3. 本地：分阶段手动跑

PGO 的效果**完全取决于训练期间你怎么用这个 app**。所以本地流程刻意拆成三步，
中间那步由人来跑（CI 里没有人，才退化成脚本负载，见 §5）。

```bash
# 旧 WebView 壳（默认）
bun run perf:pgo:instrument      # ① 插桩构建，输出 .perf/pgo/raw/ 的空目录
                                 #    自己去用那个 exe：打开真正慢的目录、搜索、开终端、切视图
bun run perf:pgo:merge           # ② llvm-profdata merge → .perf/pgo/dae.profdata
bun run perf:pgo:build           # ③ -Cprofile-use 重新编译

# Qt 壳（apps/dae，产物在 target/release/dae）
bun run perf:pgo:qt:instrument
bun run perf:pgo:qt:merge
bun run perf:pgo:qt:build
```

`--qt` 走的是 `cargo build --release -p dae-app`，不经过 Tauri CLI，也没有 bundler；
`--target TRIPLE` 会原样交给 cargo，并从 `target/<triple>/release/` 找 exe。两个壳共用
`.perf/pgo/` 的产物——同时训练两个壳会互相覆盖，想并行就把 `DAE_PERF_DIR` 指到不同目录。

Qt 壳启动时还需要 Qt 的运行时 DLL：本机把 `K:/Qt/<ver>/msvc2022_64/bin` 放进 `PATH`
（CI 由 `install-qt-action` 做）。只设 `QMAKE` 够编译，不够运行；缺 DLL 时进程会在
`logging::init` 之前退出，`training.log` 是空的，训练脚本只会报「没有 profraw」。

Tauri 脚本构建时**默认带上 `--config src-tauri/tauri.release.conf.json`**（可用
`DAE_TAURI_BUILD_ARGS` 改）。这不是为了省事：release 构建如果没合并那份 overlay，
`plugins.updater` 是 `null`，updater 插件在初始化时就 panic——
`PluginInitialization("updater", "invalid type: null, expected struct Config")`，
app 根本起不来，也就采不到任何 profile。本地已经因为这个原因跑空过一次。Qt 壳没有这份
overlay，`--qt` 不需要它。

训练跑出来的 stderr 写在 `.perf/training.log`：两个壳的 release 构建在 Windows 上都是
`windows_subsystem = "windows"`，本身没有控制台，进程提前退出时，那段日志是唯一能看出
为什么的地方。

要接着上 BOLT，第 ③ 步加 `--bolt`，它会额外做两件事：链接时加 `-Wl,--emit-relocs`、
用 `CARGO_PROFILE_RELEASE_STRIP=false` 保留符号表——这两样正是 BOLT 的输入要求，
而 `[profile.release]` 的 `strip = true` 恰好会把它们删掉：

```bash
bun run perf:pgo:build -- --bolt   # 或者 bun scripts/opt/pgo.mjs build --bolt
bun run perf:bolt                  # instrument → 跑训练负载 → merge-fdata → 重写 → strip
bun run perf:pgo:qt:build:bolt     # Qt 壳；随后 post-link.mjs --qt（release.yml 的 Linux 腿）
bun run perf:bolt:qt
```

`perf:bolt` 默认把结果留在 `.perf/bolt/dae.bolt`（原 exe 不动），确认没问题后
`--in-place` 覆盖，或者手动拷过去。`perf:bolt status` 会先检查 `.symtab` 与 `.rela.text`
是否存在——缺任何一样都直接说明该用什么 flag 重编，而不是丢一个 BOLT 的内部报错。

### 训练负载是怎么被采集的

这一节是**实测出来的**，不是设计出来的。PGO 的计数器在 CRT 的 `atexit` /
`.fini_array` 钩子里写出，BOLT 的插桩 runtime 同理。所以“怎么让进程结束”就成了关键，
而下面每一条都试过、都不行：

| 结束方式 | 结果 |
|---|---|
| `kill` / `TerminateProcess` | 钩子一个不跑，无 profile |
| 关主窗口 | WebView 壳时期实测：进程根本不结束，预热标签池里的隐藏窗口还活着（池随该壳归档，Qt 壳无池） |
| `AppHandle::exit(0)`（WebView 壳事件循环的退出路径） | Windows 上走到 `ExitProcess`，**跳过 CRT 的 atexit**，无 profile。已实测：exit code 0、干净退出、一个 profraw 都没有 |
| compiler-rt 的 continuous mode（`LLVM_PROFILE_FILE=…%c.profraw`） | 文件停在 20 MB 的 “truncated profile data”，`llvm-profdata merge` 直接拒收 |

所以唯一可行的是**进程从 CRT 的 exit 出去**。钩子只有一份，在
`--features perf-train` 的构建里存在：`apps/dae/src/main.rs` 的 `perf_train::arm`
（WebView 壳曾有一份同构的 `spawn_training_quit`，随该壳归档）。`DAE_PERF_TRAIN_QUIT_MS` 设置时，
后台线程睡 N 毫秒后调 `exit(0)`（CRT 的那个，不是 `std::process::exit`）。
没设置时（即所有正常启动）它什么都不做。这个差别不是理论：同一个 instrumented
小程序，用 CRT `exit` 退出会写出 7.8 KB 的 profraw，用 `std::process::exit` 退出什么都没有。

Qt 壳比 Tauri 壳更进一步：计数器先由 `__llvm_profile_write_file` 落盘，然后
Unix 用 `_exit`、Windows 用 `TerminateProcess` 直接结束——都不跑 Qt / 平台插件的
teardown。原因是实测：Windows 上 `_exit` 仍会走到 `ExitProcess` 的 DLL detach，
Qt 的 D3D11 后端在那里多花 **约 20 s**（并打一条 `QDxgiVSyncService not destroyed in
time`），而 harness 的宽限期只有训练时长 +20 s；xvfb 下则可能永远不结束。C++ 半的计数器
也由同一个 compiler-rt runtime 写出（见 §2.1），所以 `perf-train` 只打开一处就覆盖两者。

**Tauri 壳最初的 Linux `exit` 不返回。** CI 里 Windows / macOS 都拿到了 profile（20 MiB /
14.5 MiB），Linux 每次都是：训练进程活过自己的定时器 → harness 在 45+20 秒后 SIGTERM →
`.perf/pgo/raw` 一个 profraw 都没有。`xvfb-run` 下的 `exit` 卡在退出路径上（GTK/WebKit 的
teardown 与 `atexit` 钩子），进程既没活着完成也没退出。v0.5.0 的 Linux 产物就是这样发出去的：
BOLT 有（它的 runtime 每 5 秒自己 dump，不依赖退出），PGO 没有。

现在的做法是不再依赖退出路径：

- `perf-train` 这个 feature 只给 `-Cprofile-generate` 的构建开。它让
  `spawn_training_quit` 直接调 compiler-rt 的 `__llvm_profile_write_file()`——也就是它自己
  `atexit` 钩子调的那个函数——把计数器先落盘，然后走 `_exit`（**不进入任何 exit 钩子**，
  因此绕开卡住的那段 teardown）。
- Windows / macOS 仍是 `exit(0)`：那条路本来就通，不动。
- 没开这个 feature 的构建根本引用不到那个符号，所以它不会误开——反过来，给非插桩构建
  开 `perf-train` 会**链接失败**，这正是想要的约束。
- 应用还会往 stderr 打两行：`[perf] training quit armed: …ms`（钩子挂上了）和
  `[perf] profile counters flushed (status N)`（计数器落盘了）。两行都没有，说明应用
  根本没走到 setup——那是另一类问题，不是退出路径的问题。harness 在失败时会把
  `.perf/training.log` 的尾巴打出来。

BOLT 那一侧还叠了一层保险：插桩时加 `-instrumentation-sleep-time=5`
`-instrumentation-no-counters-clear`，runtime 会 fork 一个 watcher 每 5 秒把累计计数器
dump 一次，所以即使训练进程被意外杀掉，也能拿到最后一份数据。PGO 没有等价机制，
只能靠干净退出。

## 4. BOLT 只做 Linux，这不是没接

BOLT 只认 **ELF**（x86-64 / AArch64）。Windows 是 PE/COFF、macOS 是 Mach-O，两者都没有
等价的「链接后重排」工具，所以：

- `bolt.mjs` 在非 ELF 上直接说明原因并退出；
- `release.yml` 只给 Linux 腿加 `src-tauri/tauri.perf.conf.json`，Windows 与 macOS 的产物
  不经过任何后链接步骤。

## 5. CI 是怎么接的

`release.yml` 的 **`build`（Tauri）与 `qt` 两条矩阵都跑标准两阶段 PGO**，Linux 额外多一层
BOLT。Qt 的两条腿在训练前都会装一份与 rustc 同 LLVM 主版本的 clang：Linux 用
`scripts/install-llvm.sh 23`；Windows 下载官方 LLVM 23.1.7 的 `clang+llvm-…tar.xz` 到
`%RUNNER_TEMP%\llvm-23.1.7`，解压后把 `bin` 追加到 `GITHUB_PATH`，所以 clang-cl 编译的
cxx-qt 桥与 QML AOT 会和 Rust 进同一份 profile。安装是 best-effort：下载或版本检查失败
只发 `::warning title=Windows clang-cl unavailable::`，训练与发布继续，C++ 半退回 MSVC。

1. `bun scripts/opt/pgo.mjs train --seconds 60 --target <triple> [--qt]`：插桩构建 → 启动 app、
   打开生成的 `corpus-v2` 语料（`huge-natural` 6,000 条、`media` 24 张 PNG、`workspace` 与 `bundle.zip`）并跑 60 秒（Linux 无 DISPLAY/WAYLAND_DISPLAY 时套
   `xvfb-run`）→ merge。训练进程在 `DAE_PERF_TRAIN_QUIT_MS` 控制下由 QML 依次执行 28 步交互循环（≈25.2 s/轮，含滚动、即时过滤、排序切换、名称/内容搜索、网格缩略图、预览、分栏视图与压缩包浏览；见 §3、§11 与
   [`docs/decisions/linux-qt-startup.md`](decisions/linux-qt-startup.md) §4）。
   这一步 `continue-on-error`。`--target` 是矩阵里的字段，当前两条腿（Windows、
   Linux）都是空串；非空时它既传给构建命令，也决定去 `target/<triple>/release/`
   找 exe，交叉编译的腿靠的就是这个。
   `--qt` 使这一步走 `cargo build -p dae-app`，并把 C++ bridge 的 profile 变量交给
   构建脚本（§2.1）。
2. `bun scripts/opt/pgo.mjs flags [--qt] <matrix.perf_flags> >> $GITHUB_ENV`：把
   `CARGO_ENCODED_RUSTFLAGS`（含 `-Cprofile-use`）交给后面的构建；`--qt` 还会导出
   `DAE_PERF_CXX_PROFILE_USE`。只有 Linux 的 `perf_flags` 是 `--bolt`，会额外带
   `-C link-arg=-Wl,--emit-relocs` 和 `CARGO_PROFILE_RELEASE_STRIP=false`——这两样是
   GNU ld / ELF 专属，不能上另外两条腿。
3. 真正的产物用**这套 flag** 编出来。Tauri 腿由 `tauri-action` 构建，Linux 的
   `--config src-tauri/tauri.perf.conf.json` 让 `beforeBundleCommand` 在**链接之后、打包之前**
   跑 `post-link.mjs`。Qt 腿则是 `cargo build --release -p dae-app` 之后直接跑
   `post-link.mjs --qt`。Linux 腿因此在打包（deb/rpm/AppImage、portable zip、MSIX、
   `latest-qt.json` 指向的 zip）之前完成 BOLT 与 strip；Windows/macOS 没有 BOLT，
   符号剥离由 release profile 自己完成。
4. `beforeBundleCommand` 是唯一能插进「已经链接、还没打包」这个窗口的 Tauri 钩子；
   Qt 没有这个钩子，所以 release 步骤自己按同样的顺序调用 `post-link.mjs`。

代价：每条腿多一次全量插桩构建（不论平台）+ 60 秒训练。实测本机 fat LTO 单次链接约 8 分钟，
所以单腿 CI 时间大致 +40~60%；`llvm-tools` 是 `dtolnay/rust-toolchain` 装的，不靠源。
Qt 腿另有 `windeployqt` / `macdeployqt` / `linuxdeploy` 的时间，那本来就在。

**降级语义**（重要，别把它当成失败）：

| 情况 | 结果 |
|---|---|
| 训练跑不起来（runner 没有可用的 GUI 会话 / 缺 WebKit 或 Qt 平台插件） | 没有 profdata → `flags` 不导出 `-Cprofile-use`，产物是普通 release 构建 |
| 训练失败（macOS/Windows 都算） | 同上；Linux 还会保留 BOLT 的链接 flag（只是没有 PGO） |
| Qt 腿的 C++ 编译器不是 clang，或 LLVM 主版本与 rustc 不同 | 构建脚本打 `cargo:warning`，C++ 半不进 profile；Rust 半照常（Linux 上脚本会自动选匹配的 clang，只有显式 `CXX` 指错时才走到这里） |
| `llvm-bolt` 没装 | `post-link` 打印原因、strip 之后继续打包 |
| 二进制没有 `.rela.text` | 同上：跳过 BOLT，不跳过打包 |
| BOLT 中途失败 | 打警告、还原原始二进制、继续打包（`DAE_PERF_STRICT=1` 可以让它硬失败） |
| `DAE_PERF_SKIP_BOLT=1` | 显式跳过 BOLT，只 strip |

一句话：**优化器坏了不能拦住发版**。真正要留意的信号是日志里的 `BOLT skipped:`、
`::warning title=BOLT unavailable::`、`PGO — instrument and train` 那一步是不是红的，
以及 `-dyno-stats` 那段数字。

## 6. 几个已经踩过/会踩的坑

- **`RUSTFLAGS` 会把 `.cargo/config.toml` 的 rustflags 整个换掉。**
  `src-tauri/.cargo/config.toml` 里给 Windows 加的那条 `/STACK:8388608` 就是为了躲
  `STATUS_STACK_OVERFLOW`，如果 PGO 构建直接 `export RUSTFLAGS=…`，它会被**悄悄丢掉**。
  所以脚本先把 config 里的数组读出来、追加自己的 flag，再以 `CARGO_ENCODED_RUSTFLAGS`
  交给 cargo（这是唯一不会在含空格的路径上被按空白切开的形态）。
- **`beforeBuildCommand` 会污染 profile。** 它先跑 `bindings:export`，也就是**再编一个带
  插桩的二进制并运行它**；那些 profraw 描述的是构建工具，不是 app。脚本在构建完成后
  清空一次 `raw/`，所以目录里留下的只可能是训练那次。（实测一次构建就留下 70 个。）
- **release 构建必须带 `tauri.release.conf.json`。** 不带时 `plugins.updater` 是 `null`，
  updater 插件在初始化时 panic，app 连窗口都出不来。脚本已默认带上这份 overlay。
- **`lto = "fat"` + `--emit-relocs` 与 lld。** `qt-build-utils` 在本机本来就会给
  Qt 链接加 `-fuse-ld=lld`（没有 lld 时退 gold/mold），所以 `--bolt` 构建此前也常是
  lld 链接；P3 把它改成显式 flag 并加 LLVM 主版本检查（§2、§9）。`llvm-bolt` 能正常
  消费 lld 的 `--emit-relocs` 输出，实测没有「找不到重定位目标」的问题。若遇到，
  先用 `perf:pgo:status` 确认 `ld.lld` 版本；`RUSTFLAGS='-C link-arg=-fuse-ld=bfd'`
  可以强制 bfd 做对照。
- **BOLT 版本不等于 rustc 的 LLVM 版本**（Ubuntu 26.04 上 `llvm-bolt` 是 21，rustc 是 23）。
  BOLT 读的是 ELF，不要求版本一致，只是新版本对个别段的处理更全；失败就降级。
- **`.perf/` 是产物，不要提交。** 已在 `.gitignore` 里。
- **脚本化训练负载覆盖完成重排、滚动、搜索与视图切换，但仍不如人练得准。**
  语料是 2,600 条非定宽名（越过 `WORKER_SORT_MIN_ROWS`），QML 驱动在
  `DAE_PERF_TRAIN_QUIT_MS` 存在时执行约 9 秒一轮的滚动/搜索/视图循环。2026-11-30 的
  本地验证里，profile 覆盖了 `DirectoryListModel::start_worker_sort`、140 个 C++ 桥函数
  与搜索模型（`llvm-profdata show --covered`），日志也有
  `re-sort: 2600 rows, sort 1.5 ms, permute 0.1 ms`。正式发布前如果在意收益，仍应该用
  本地训练出来的 `.profdata`（可以传进 CI 复用，但 BOLT 的 fdata 必须对应 CI 自己链接
  出来的那个二进制，不能跨机构复用）。
- **训练相关的产品代码只有三处**：`DAE_PERF_TRAIN_QUIT_MS` 的退出钩子
  （`apps/dae/src/main.rs::perf_train`）、只读环境变量的
  `WindowController::training_run`、以及 `ShellWindow.qml` 里仅在该变量存在时运行的
  `trainingDriver` 计时器。不设变量时它们全都不运行；如果不想要脚本化负载，删掉计时器
  与 `training_run` 即可，退出钩子仍能单独保留（CI 采 profile 需要它）。
- **Qt 的训练会经过单实例锁。** `activation::claim()` 发现已有 dae 在跑时会让本次进程直接
  退出，训练因此得到空 profile。CI 是干净会话所以不成问题；本地训练前先关掉正在运行的实例。
- **Qt 的 C++ 半没有独立的 `llvm-profdata merge`。** clang 的 profraw 与 rustc 的在同一目录，
  一次 `merge` 同时收下；C++ 若被跳过（§2.1），profile 只是少了那些函数，不影响 Rust。
- **`perf-train` 只能开在插桩构建上。** 它引用的 `__llvm_profile_write_file` 由
  `-Cprofile-generate` 带进来的 compiler-rt 提供；给别的构建开它会链接失败。`pgo.mjs` 只在
  `instrument` / `train` 里传，`build` 不传——那边是 `-Cprofile-use`，没有那个运行时。

## 7. 怎么确认它真的生效了

- **`.github/workflows/perf-check.yml`（手动触发，只跑 Linux）**：它会用 `--qt` 完整跑一遍
  插桩 → 训练 → merge，并把 `.perf/training.log` 和 `.perf/pgo/` 传成 artifact。
  release 腿那一步是 `continue-on-error`，空的 profile 与成功的发布长得一模一样；
  这个 workflow 是专门让它可以变红的地方。改训练链路前后都应跑一次。
- `perf:pgo:qt:status` 第一行会写明当前选的是哪个壳，`binary:` 则直接给出 Qt 的
  `target/release/dae`（Tauri 是 `src-tauri/target/release/dae`）。选错壳时先看这两行。
- `perf:pgo:merge` 结尾会打印 `llvm-profdata show` 的摘要：`Total functions` 应该在几万这个量级、
  `Total count` 不为 0。为 0 就说明训练没跑出东西（本地实测：一次 24 秒的启动+列目录 =
  63,858 个函数、12,547,845 次计数、20 MiB profdata）。
- `.perf/training.log` 里那两行 `[perf] training quit armed` / `[perf] profile counters
  flushed` 是训练链路的两个断点：前者说明进程起来了、定时器挂上了（带 epoch 毫秒，可以拿去
  对 job log 的时间戳），后者说明计数器落了盘。只有前者 → 要么退出路径没走完，要么
  `perf-train` 没编进去（`grep -a "profile counters flushed" target/release/dae` 一秒判定）；
  两者都没有 → 应用没启动起来（缺 WebKit/Qt 平台插件、没显示、配置不对）。
- **定时器从进程启动算起，不是从 `setup` 算起。** harness 的宽限期也是从 spawn 算的，
  两边必须是同一个起点。两个壳都在 `main` 的第一行挂定时器，而不是等窗口建好；xvfb 下
  （软件 GL、font cache 冷启动）建窗这一段可能就有几十秒，晚挂的计时点会落到 harness 的
  65 秒之后——这正是 Linux 那条腿之前一直"超时"的形态。
- **Qt 训练日志里没有 WebKit 的噪声，但可能多一行单实例锁。** 如果看到进程立刻以 0 退出，
  先按 §6 关掉正在运行的 dae，再重跑训练。
- `-Cprofile-use` 本身**不会**告诉你“匹配了多少”，除非加 `-Cllvm-args=-pgo-warn-missing-function`。
  默认不加：这个 crate 上它会吐 **77,886 行** "no profile data available for function …"（build script、
  没被训练覆盖的 crate 都在里面），把有用的信号埋掉。调试某份 profile 时用
  `DAE_PGO_WARN_MISSING=1` 再打开。
- BOLT 的输出里有 `BOLT-INFO: … reordered`、`BOLT-INFO: ICF folded N functions`，
  以及 `-dyno-stats` 前后两列动态指令数。
- 二进制大小与 `.text` 布局会变；`perf:bolt status` 里 `optimized` 一项不应为 missing。

## 8. 还没做

- **PGO 的收益集中在完成重排，不在启动。** 2026-12-02 在 Windows 用 2,600 行自然序语料
  重新训练后，120,000 行自然序目录的 `sort` 从 55.8 ms 降到 45.9 ms（−17.7%，两组分布
  不重叠，§10）；启动三个标记仍无可测收益（§9.3 的 Linux 结果与 §10 的 Windows 结果一致）。
  BOLT 只在 Linux 的 `-dyno-stats` 训练负载上给出 −1.4% 动态指令数。不要引用这份 profile
  宣称启动收益。
- **没有把本地训练的 profdata 接进 CI。** 现在 CI 自己练，覆盖率比旧语料高，但仍低于
  真实使用。

- **没有 macOS/Windows 的等价后链接步骤**（BOLT 只认 ELF，不存在等价物）；PGO 三平台都已开。
- **没有 sign 之后的验证**：`latest.json` 的签名是否始终指向 BOLT 后的产物，需要一次真实
  的 tag 发布来确认（这条是 CI 改动里唯一没被本地验证过的部分）。

### A/B 复现（Windows，文首数字的来源）

```bash
# 基线与 PGO 各一份二进制，同一工作区代码
bun run perf:pgo:qt:train --seconds 90   # 产出 .perf/pgo/dae.profdata
cargo build --release -p dae-app          # 基线；拷走并连同 ghostty-vt.dll 一起放
bun run perf:pgo:qt:build                 # -Cprofile-use 的那份

# 启动时间线：DAE_STARTUP_PERF=1 各 7 次交替，取 `qml-root-completed` /
# `first-frame` / `qml-first-list` 的中位（标记打到 stderr）。
# Rust 重负载：自然序语料逼出完成重排，读 debug 日志的 re-sort 行。
./bench/listing-pipeline/target/release/listing-pipeline prepare K:/dae-listing-bench/huge 120000
# …再用 IMG_<n%997><n>.png 形状重建一个 huge-natural（定宽名字守卫会通过，
# 重排路径就不被执行）…
DAE_LOG=debug <exe> K:/dae-listing-bench/huge-natural   # 各 5 次，读
# %LOCALAPPDATA%/com.melaine.dae/logs/dae.log 的
# "re-sort: 119990 rows, sort … ms, permute … ms, reset … ms"
```

## 9. 2026-12-01 Linux lld / BOLT / A/B 实测（P3）

环境：Ryzen 9 7940H / 38 GB / CachyOS 7.3.6；rustc 1.100.1（LLVM 23.1.5），
clang/clang++ 23.1.5、`ld.lld` 23.1.5、GNU ld.bfd 2.47、`llvm-bolt` 23.1.5，
系统 Qt 6.12.1，`QT_QPA_PLATFORM=offscreen`。同一份工作区、同一个 `.perf/pgo/dae.profdata`。
训练 profile：94,036 个函数 / 32,720,440 次计数 / 24.3 MiB；`llvm-profdata show --covered`
里有 200 个 C++ 桥符号（31 个 `dae_qt$cxxbridge…` + 169 个 `_ZN6dae_qt…`），说明
`profiledCxxEnv()` 选中的 clang++ 23 与 Rust 半确实进了同一份 profile。

### 9.1 链接器：bfd vs lld（同一份 `--bolt` flags）

两次构建只差最终链接器；其余都是 `-Cprofile-use`、`-Wl,--emit-relocs`、
`CARGO_PROFILE_RELEASE_STRIP=false`，且先各自完成一次冷构建，再
`touch apps/dae/src/main.rs` 只重做 dae-app 的 fat-LTO + 链接（下表是这次重链接的墙钟）：

| 链接器 | 复现 flag | 重链接耗时 | 产物 |
|---|---|---:|---:|
| GNU ld.bfd 2.47 | `RUSTFLAGS='-C link-arg=-fuse-ld=bfd' DAE_LLD=0` | 136.6 s | 180.1 MiB |
| LLD 23.1.5 | `bun scripts/opt/pgo.mjs build --qt --bolt` | **117.2 s** | 179.0 MiB |

−14.2%。`strace -f -e execve` 确认最终链接分别 exec 了 `/usr/bin/ld.bfd` 与
`/usr/bin/ld.lld`；两者产物都有 `.rela.text` 和 `.symtab`，`llvm-bolt` 都能消费
（§9.2 的输入就是 lld 产物）。完整冷构建分别是 232 s / 229 s——编译占大头，链接器差异
在这个口径里被稀释，报数据时不要混用。

需要保留的上下文：`cxx-qt` 的 `qt-build-utils` 在本机本来就会自动加 `-fuse-ld=lld`
（它检查 `CARGO_ENCODED_RUSTFLAGS` 里有没有 `-fuse-ld`，没有就按 `lld`→`gold`→`mold` 探测）。
所以这 −14.2% 不是「本仓库把默认链接器从 bfd 换成了 lld」的收益，而是 **bfd 与 lld 在同一
BOLT 构建上的差距**。P3 实际改动是把选择显式化、校验 `ld.lld` 与 rustc 同为 LLVM 23，
并让没有 `lld` 包装器、只有 `ld.lld` 的环境也能用上它。

### 9.2 BOLT `-dyno-stats`

输入是 §9.1 的 lld PGO 产物；BOLT 插桩跑 60 s 训练负载（每 5 s dump），
`merge-fdata` 得到 16.6 MiB fdata，优化用完整 pass 集：

| 指标 | 优化前 | 优化后 | 变化 |
|---|---:|---:|---:|
| 执行指令数 | 401,249,771 | 395,619,775 | **−1.4%** |
| 总分支 | 55,618,410 | 51,927,200 | **−6.6%** |
| 已 taken 分支 | 23,614,334 | 9,504,191 | **−59.8%** |
| 函数调用 / 间接调用 / PLT | 10,681,514 / 4,829,472 / 926,538 | 不变 | = |

布局侧：ICF 折叠 425 / 48,805 个函数；基本块重排影响 3,017 个函数（占已 profile 的
74.53%）；冷热拆分分出 1.56 MB hot / 2.31 MB cold。这些是训练负载（2,600 行自然序目录、
滚动/搜索/视图切换）上的动态计数，不是启动时间。

### 9.3 启动时间线（`DAE_STARTUP_PERF=1`）

4 份二进制、7 轮交替、每轮打开 `.perf/corpus/huge-natural`，取中位（ms）：

| 二进制 | `first-frame` | `qml-root-completed` | `qml-first-list` |
|---|---:|---:|---:|
| 基线（plain release） | 151.01 | 115.33 | 154.93 |
| PGO（lld） | 149.79 | 114.27 | 153.33 |
| PGO + BOLT | 150.80 | 114.95 | 154.03 |
| PGO（bfd，链接器对照） | 151.07 | 116.12 | 154.82 |

组内散布比组间差大一个量级：基线 `first-frame` 149.64–163.05 ms，PGO(lld)
148.78–161.47 ms，PGO+BOLT 148.71–157.74 ms。三个标记的中位差都在 ±1.6 ms 内，
**没有可测的启动收益**；这与 Windows 文首的结论一致——启动时间线由 Qt 初始化、字体
数据库和 QML 实例化主导，不是 IR PGO / BOLT 重排能动的部分。

### 9.4 完成重排（2600 行自然序目录）

同样交替 7 轮，读 debug 日志的 `re-sort: 2600 rows, sort … ms, permute … ms, reset … ms`
首行，取中位：

| 二进制 | `sort` | `permute` | `reset` |
|---|---:|---:|---:|
| 基线 | 1.4 ms（1.1–1.5） | 0.0 ms | 14.1 ms（14.0–14.8） |
| PGO（lld） | 1.4 ms（1.3–1.6） | 0.0 ms | 14.5 ms（14.1–18.6） |
| PGO + BOLT | 1.4 ms（1.2–1.5） | 0.0 ms | 13.9 ms（13.8–14.6） |

2,600 行的排序段只有 1.4 ms，本身就在计时噪声里；没有可判读的 PGO/BOLT 差异。
Windows 那次 119,990 行的 3.5% 退化来自旧语料没覆盖完成重排；新语料已覆盖
`DirectoryListModel::start_worker_sort`，但在这台机器的 2,600 行规模上仍看不出收益。

### 9.5 结论

- `--bolt` 构建显式使用与 rustc 同 LLVM 主版本的 lld；不匹配时脚本不添加该 flag
  （上游 `qt-build-utils` 仍可能自己选 lld/gold/mold）。这是版本护栏，不是新的默认值。
- bfd → lld 的 BOLT 重链接在这台机器上快 14.2%，BOLT 能正常读 lld 的 `--emit-relocs`。
- BOLT 在训练负载上减少 1.4% 动态指令、6.6% 分支；启动与 2,600 行重排都没有可测收益。
  维持既有结论：**不宣称 PGO/BOLT 让 dae 更快**，只保留管线与每次发布前的
  `-dyno-stats` / 启动 A/B 作为回归信号。
- CI 方面 `release.yml` 与 `perf-check.yml` 现在安装 `clang` 与 `lld`；版本不匹配时
  `pgo.mjs` 会打印回退原因，仍能产出普通 PGO/BOLT 构建。

## 10. 2026-12-02 Windows PGO 复测与 clang-cl C++（P3）

环境：Ryzen 9 7940H / 39.2 GB / Windows 11 26340；rustc 1.100.1（LLVM 23.1.5）；
Qt 6.12.1 msvc2022_64；MSVC `cl.exe` 14.52.37025；`[profile.release]` 的 fat LTO；
数据目录在 `K:`（ReFS）。训练是 `bun scripts/opt/pgo.mjs train --seconds 90 --qt`
打开 2,600 行自然序目录，QML 驱动滚动、搜索与视图切换；profile 为
49,001 functions / 18,863,328 counts / 13.6 MiB。基线是同一工作区的 plain release。

### 10.1 启动时间线（`DAE_STARTUP_PERF=1`，7 轮交替，中位 ms）

2,600 行语料（训练语料）：

| 标记 | 基线 | PGO | PGO−基线（配对中位） | PGO 更慢的轮数 |
|---|---:|---:|---:|---:|
| `first-frame` | 1091.44（1052.54–1131.92） | 1102.95（1067.49–1139.40） | +5.34 ms | 6/7 |
| `qml-root-completed` | 905.81（883.81–930.00） | 911.72（899.41–941.51） | +8.82 ms | 6/7 |
| `qml-first-list` | 1172.09（1121.83–1219.26） | 1175.27（1144.72–1213.68） | +4.06 ms | 4/7 |

120,000 行自然序目录：

| 标记 | 基线 | PGO | 配对中位 |
|---|---:|---:|---:|
| `first-frame` | 936.74（887.81–1042.35） | 918.28（884.11–1075.75） | +7.81 ms |
| `qml-root-completed` | 769.30（746.41–860.15） | 755.70（740.97–880.89） | −1.76 ms |
| `qml-first-list` | 1005.35（956.36–1118.92） | 985.11（954.20–1153.51） | +8.67 ms |

配对符号在 7 轮里翻转，2,600 行组甚至比基线慢 0.5–1%。**启动没有可测的 PGO 收益**，
这与 §9.3 的 Linux 结果一致：启动由 Qt 初始化、字体数据库和 QML 实例化主导。

### 10.2 完成重排（自然序目录，7 轮交替，中位 ms）

| 目录规模 | 指标 | 基线 | PGO | 变化 |
|---:|---|---:|---:|---:|
| 120,000 行 | `sort` | 55.8（51.6–61.0） | **45.9（43.7–48.7）** | **−17.7%** |
| 120,000 行 | `permute` | 6.7（5.2–8.3） | 7.0（5.5–10.0） | 噪声 |
| 120,000 行 | `reset` | 40.3（34.0–42.5） | 37.7（36.2–48.5） | 分布重叠 |
| 2,600 行 | `sort` | 0.9（0.6–1.2） | 0.7（0.5–0.8） | 亚毫秒，噪声 |
| 2,600 行 | `reset` | 48.4（40.5–51.3） | 42.2（38.2–46.3） | −12.8%，分布重叠 |

旧 119,990 行 +3.5% 退化的根因是旧语料没覆盖 `start_worker_sort`，profile 把它当冷路径；
2,600 行自然序训练后，`llvm-profdata show --covered` 能看到
`DirectoryListModel::start_worker_sort` / `resort_rows`。120,000 行时 PGO 的 7 个
`sort` 样本全部低于基线的 7 个样本（43.7–48.7 vs 51.6–61.0），**退化消失并转为明确收益**。
2,600 行本身只有亚毫秒的排序段，看不出差异。

### 10.3 Windows C++ 半：clang-cl 与 Rust 共用 `.profdata`

- 安装官方 LLVM 23.1.7（`clang-cl` / `lld-link` 23.1.7，与 rustc 的 LLVM 23 同主版本）。
  `clang-cl` 目标为 `x86_64-pc-windows-msvc`，使用 MSVC ABI；Qt 6.12.1 仍是 MSVC 预编译
  DLL，二者通过同一套导入库链接。cxx-qt 生成的桥、`cpp/` 桥接文件与 QML AOT 单元都编译
  通过，应用能正常启动并加载 QML。
- `profiledCxxEnv()` 现在在 Windows 上按 PATH → `C:\Program Files\LLVM\bin` →
  `DAE_LLVM_DIR` 查找同 LLVM 主版本的 `clang-cl.exe`；两个 `build.rs` 的 profile 钩子
  接受 `is_like_clang_cl()`。找到时 `pgo.mjs flags` 会把 `CXX`/`CC` 导出给正式构建；
  找不到时保持 MSVC，C++ 半不进 profile。
- 同一份 2,600 行训练语料（45 s）下：C++ 半进 profile 后函数数 **49,001 → 85,908**，
  profdata 13.6 MiB → 23.1 MiB；`llvm-profdata show --covered` 有 3,859 个 MSVC 修饰名
  （`?setRunning@ChromeSpinnerItem@dae_qt…`、`?list@?$QmlMetaType@…` 等），说明桥与
  QML AOT 的计数确实合并进来了。
- 迁移后的二进制 7 轮交替对照 plain release：120,000 行 `sort` 43.0 → 34.8 ms
  （−19.1%，基线 40.9–44.0、PGO 33.3–37.1，不重叠）；启动三项 +0.3%~+1.5%，仍是平线。
  这一组与 §10.1 的绝对值不同（系统已有其它负载/缓存状态不同），只做组内比较。
- 合并时 rustup 的 `llvm-profdata` 报 “profile uses zlib compression but the profile
  reader was built without zlib support”：clang 23 的 instrumented C++ 写压缩 profraw，
  而 rustup 的工具未编入 zlib。PATH 上官方 LLVM 的 `llvm-profdata`（同为 LLVM 23）可以
  正常 merge；`pgo.mjs merge` 现在检测该错误并自动回退到 PATH 上的工具，仍失败时提示
  `DAE_LLVM_PROFDATA`。
- 已知无害告警：profile-use 构建会为生成的 QML cache loader 报
  `function control flow change detected (hash mismatch) … [-Wbackend-plugin]`，因为训练与
  正式构建的 QML 单元内容不同；计数被丢弃，构建继续。（**2026-12-30 更正**：根因是
  此前 `build.rs` 混用了前端 `-fprofile-instr-*` 与 Rust 的 IR PGO；改为
  `-fprofile-generate` / `-fprofile-use` 后告警归零，见 §11。）

### 10.4 结论

- **Windows PGO 保留**：收益在 120,000 行完成重排（−17.7%~−19.1%），不在启动；旧
  +3.5% 退化已由自然序训练语料消除。
- **Windows C++ 半可以进 profile**：同 LLVM 主版本的 clang-cl 与 MSVC Qt 预编译库 ABI
  兼容，构建/训练/merge/profile-use 全链路通过。默认仍按工具链自动选择；没有匹配的
  clang-cl 时退回 MSVC，不会让发布失败。
- 复现：`pgo.mjs train --seconds 90 --qt` → 拷贝 plain release 作基线 → `pgo.mjs build --qt`
  → `DAE_STARTUP_PERF=1` 打开 `.perf/corpus/huge-natural`（2,600 行）与
  `K:/dae-listing-bench/huge-natural`（120,000 行），交替 7 轮，读 stderr 标记与
  `%LOCALAPPDATA%/com.melaine.dae/logs/dae.log` 的 `re-sort:` 行。
- 本机陷阱：PATH 中若混入第三方（如 scoop Python）的 `vcruntime140.dll`，instrumented
  exe 会在 `main` 之前以 `0xC0000135` 退出且日志为空；训练/测量时让 Qt bin 与
  System32 优先，或去掉该 PATH 项。

## 11. 2026-12-30 Linux PGO 策略升级与真实负载 A/B 实测

环境：Ryzen 9 7940H / 38 GiB / CachyOS Linux；`rustc 1.101.0`（LLVM `23.1.8`），
`clang`/`clang++` `23.1.7`、`ld.lld` `23.1.7`、系统 Qt `6.12.1`；`[profile.release]`
（`codegen-units = 1`、`lto = "fat"`、`opt-level = 3`、`panic = "abort"`、`strip = true`）。
运行与测量统一使用 `QT_QPA_PLATFORM=offscreen` 与隔离的 `XDG_*` / `TMPDIR` 目录。

### 11.1 策略改动（解决 5 处覆盖缺口与 IR/FE 失配）

1. **对齐 C++ 与 Rust 的 LLVM IR PGO**（`apps/dae/build.rs`、`crates/dae-qt/build.rs`）：
   将 `-fprofile-instr-generate` / `-fprofile-instr-use`（Clang 前端 AST PGO）改为
   `-fprofile-generate=<dir>` / `-fprofile-use=<profdata>`（LLVM IR PGO，加
   `-Wno-profile-instr-unprofiled` / `-Wno-profile-instr-out-of-date`），并把
   `crates/dae-qt/build.rs` 中的内置 tree-sitter C 语法一并接入 `apply_cxx_profile`。
2. **升级为真实多目录语料 `corpus-v2`**（`scripts/opt/lib.mjs::prepareCorpus`）：
   - `huge-natural/`：6,000 个混杂 ASCII 自然序（`IMG_1..4200`，降序奇数→升序偶数创建，确保未排序）与中文文件名（`第1..900章_文档.md`、`项目笔记_1..900.txt`），多种扩展名、非零文件大小与跨 30 天的 `mtime`，以及 24 个子目录；
   - `media/`：24 张纯 Node `zlib` 生成的合法 256×256 RGB PNG（`photo_01..24.png`），覆盖真实缩略图解码；
   - `workspace/`：多级代码树（含真实 Rust 源码 `src/engine.rs`、Markdown `docs/architecture.md`、嵌套 JSON `config/settings.json`、300 个 `entry-*` 与 40 个中文文件），覆盖语法高亮、结构化预览及有命中的名称/内容搜索；
   - `bundle.zip`：80 个嵌套 deflate 条目的合法 ZIP 压缩包，覆盖 `archive:` VFS 浏览。
3. **扩展真实交互训练驱动**（`qml/ShellWindow.qml::trainingDriver`）：
   `interval: 900`、`28` 步循环（≈25.2 s/轮，55 s 训练覆盖 ≈2 轮），依次驱动列表滚动、ASCII/中文即时过滤（`IMG_1` / `文档`）、5 组排序（`size` desc、`modified` desc、`type` asc、`name` desc/asc）、有命中的名称搜索（`IMG_42` / `entry`）、`media/` 网格视图与 PNG 缩略图、Inspector 预览（PNG / Rust / Markdown / JSON）、内容搜索（`DirectoryListModel`）、Column 视图与 `archive:` ZIP 浏览，最后恢复初始偏好。
4. **修复 Linux Wayland/headless 与配置隔离**（`scripts/opt/lib.mjs::runTrainingWorkload`）：
   移除废弃的 WebKitGTK 环境变量与无条件 `LIBGL_ALWAYS_SOFTWARE=1`；同时检测 `DISPLAY` 与 `WAYLAND_DISPLAY`（新增 `DAE_PERF_HEADLESS=1` 显式 offscreen 模式）；每次训练隔离 `.perf/training-home/{config,cache,data}` 并清空 `cache`，确保冷缩略图解码真实执行且不污染用户配置。

### 11.2 Profile 覆盖对比

`DAE_PERF_HEADLESS=1 node scripts/opt/pgo.mjs train --qt --seconds 55` 干净退出（`profile counters flushed (status 0)`）：

| 指标 | 旧 Linux profile（§9） | 新 IR PGO profile（v2） |
|---|---:|---:|
| `.profdata` 体积 | 24.3 MiB | **36.3 MiB** |
| Total functions | 94,036 | **112,697** |
| Total blocks | — | **956,663** |
| Total count | 32,720,440 | **267,868,407（8.2×）** |
| `profile-use` clang 哈希失配告警 | 存在（FE/IR 混用） | **0 条** |

`llvm-profdata show --covered`（共 12,913 条已覆盖函数）命中全部关键热路径：
`start_worker_sort`（5）、`sort_rows`（4）、`natural_cmp`（1）、`instant_filter`（2）、
`pinyin`（3）、`search_walk`（3）、`SearchModel`（85）、`search_file_contents_sync`（19）、
`decode_png_rgba`（3）、`preview_highlight`（8）、`pulldown_cmark`（57）、`archive_view`（29）、
`zip_read`（11）、`tree_sitter`（54）、`cpp/`（48）、`dae_qt`（1,769）、`QmlCacheGeneratedCode`（7,785）。

### 11.3 成对交替 A/B 实测结果

**二进制度量**：`dae-baseline` `142,471,088 B`（135.9 MiB）→ `dae-pgo` **`137,170,296 B`（130.8 MiB，−3.7%）**。

**1. 完整应用 120,000 行完成重排（`DAE_LOG=debug`，7 轮交替）**：

| 指标 | 基线（plain release） | PGO（IR v2） | 变化 |
|---|---:|---:|---:|
| `re-sort sort` | 86.4（84.9–86.9）ms | **59.3（58.6–62.1）ms** | **−31.4%（−27.1 ms，不重叠）** |
| `re-sort permute` | 4.2（3.7–4.5）ms | 4.2（3.7–4.7）ms | +0.0% |
| `re-sort layout` | 0.0 ms | 0.0 ms | = |

**2. 完整应用 `perf stat`（120k 启动 + 完成重排，5 轮交替）**：

| 硬件计数器 | 基线 | PGO（IR v2） | 变化 |
|---|---:|---:|---:|
| `instructions` | 5798.46（5776.92–5826.90）M | **5105.65（5066.30–5116.16）M** | **−11.9%（不重叠）** |
| `cycles` | 3644.26（3450.35–3783.32）M | **3320.87（3260.12–3429.23）M** | **−8.9%（不重叠）** |
| `branches` | 1248.39（1242.98–1254.21）M | **1129.29（1122.66–1132.89）M** | **−9.5%（不重叠）** |
| `branch-misses` | 23.22（22.29–23.33）M | 22.47（22.17–22.82）M | −3.3% |
| `L1-icache-load-misses` | 1.71（1.66–1.73）M | 1.65（1.63–1.69）M | −4.0% |

**3. 完整应用启动时间线（`DAE_STARTUP_PERF=1`，7 轮交替，中位 ms）**：

| 目录 | 标记 | 基线 | PGO（IR v2） | 变化 |
|---|---|---:|---:|---:|
| 6k `huge-natural` | `shell-frame` | 26.72（25.34–27.18） | 26.52（25.58–28.02） | −0.7% |
| 6k `huge-natural` | `qml-root-completed` | 136.47（135.31–139.10） | 133.93（132.94–136.57） | −1.9% |
| 6k `huge-natural` | `qml-loaded` | 144.70（143.69–147.84） | 143.93（140.90–147.58） | −0.5% |
| 6k `huge-natural` | `qml-first-model` | 159.95（157.92–163.91） | 157.38（155.65–161.44） | −1.6% |
| 6k `huge-natural` | `first-frame` | 165.43（163.37–169.39） | 163.88（161.46–167.70） | −0.9% |
| 6k `huge-natural` | `qml-first-list` | 196.24（194.26–200.47） | 195.75（192.11–199.17） | −0.2% |
| 120k `mixed-natural` | `shell-frame` | 27.12（25.89–28.58） | 26.56（25.58–27.36） | −2.1% |
| 120k `mixed-natural` | `qml-root-completed` | 136.68（135.42–141.22） | 136.20（132.72–140.03） | −0.4% |
| 120k `mixed-natural` | `qml-loaded` | 142.61（141.45–147.13） | 142.32（138.83–145.57） | −0.2% |
| 120k `mixed-natural` | `qml-first-model` | 163.53（160.44–165.46） | 162.18（157.86–164.73） | −0.8% |
| 120k `mixed-natural` | `first-frame` | 163.84（160.75–166.10） | 162.50（158.46–165.06） | −0.8% |
| 120k `mixed-natural` | `qml-first-list` | 202.72（198.55–206.38） | 201.08（196.04–204.85） | −0.8% |

所有启动标记中位均有微幅下降（−0.2% 至 −2.1%），但组内区间仍有重叠，属于边缘收益/噪声区间。

**4. 核心与桥接微基准（独立测试二进制 `test-dae-core-*` / `test-dae-qt-*`，5 轮交替，括号内注明复测）**：

| 基准 | 基线 | PGO（IR v2） | 变化 / 判读 |
|---|---:|---:|---|
| `qt:role_format_120k`（120k × 5 roles） | 79.60（78.00–81.00）ms | **63.70（63.10–65.10）ms** | **−20.0%（不重叠）** |
| `core:large_listing:linux_rows` | 47.89（46.93–48.59）ms | 47.83（47.10–53.13）ms | −0.1%（噪声） |
| `core:large_listing:listing` | 141.48（138.00–143.80）ms | 145.25（135.04–150.73）ms | +2.7%（重叠） |
| `core:large_listing:std_rows` | 133.09（131.72–133.58）ms | 134.88（130.15–139.58）ms | +1.3%（重叠） |
| `core:large_listing:std_walk` | 28.66（28.18–29.31）ms | 28.73（27.88–29.34）ms | +0.2%（噪声） |
| `core:name_search` | 2.16（2.05–2.24）ms | 2.13（2.09–2.25）ms | −1.4%（噪声） |
| `core:content_search:cached` | 220.20（214.58–227.14）ms | 219.53（211.47–225.48）ms | −0.3%（噪声） |
| `core:content_search:fresh` | 1185.61（1120.49–1196.98）ms | 1197.83（1184.12–1242.09）ms | +1.0%（重叠） |
| `qt:png_thumb_decode:qt_median`（7 轮） | 15.92（15.45–16.45）ms | 15.74（15.57–16.28）ms | −1.1%（噪声） |
| `qt:png_thumb_decode:native_median`（7 轮） | 12.66（12.42–13.22）ms | 12.68（12.50–12.90）ms | +0.2%（噪声） |
| `qt:completion_sort:sort_35803_folded` | 6.20（6.20–6.30）ms | 6.50（6.40–6.60）ms | +4.8%（5 轮不重叠；9 轮复测 6.20 [6.10–6.40] → 6.60 [6.40–6.70]，+6.5% 边界接触） |
| `qt:completion_sort:sort_120000_folded` | 27.50（27.10–27.60）ms | 27.70（27.50–27.90）ms | +0.7%（9 轮复测 27.60 → 28.10，+1.8%，重叠） |
| `qt:name_filter:asset-` | 1.84（1.67–2.07）ms | 2.03（1.76–2.11）ms | +10.3%（9 轮复测 1.94 → 2.07，+6.7%，重叠） |
| `qt:name_filter:bundle-` | 5.42（5.32–6.13）ms | 5.82（5.74–6.04）ms | +7.4%（9 轮复测 5.77 → 6.16，+6.8%，重叠） |
| `qt:name_filter:bd` | 2.17（2.07–2.27）ms | 2.12（2.00–2.17）ms | −2.3%（9 轮复测 2.19 → 2.10，−4.1%，重叠） |

> 注：独立测试二进制中的 `sort_35803_folded`（纯 `Vec<String>` 排序）与 `name_filter`（合成 `Bundle-` 前缀）出现了小幅偏移（+0.13–0.40 ms），原因是这些仅存在于单元测试里的单态化闭包不在正式应用 `.profdata` 中；而在真实 `dae-pgo` 应用二进制上，120k `re-sort sort`（−31.4%）、`perf stat`（指令数 −11.9%、周期 −8.9%、分支 −9.5%）与 `role_format_120k`（−20.0%）均取得明确的不重叠收益。
