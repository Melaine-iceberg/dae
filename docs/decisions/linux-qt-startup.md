# Linux Qt 启动：按需 Alpha、字体预热否决与 PGO 训练覆盖

> **状态：已实施并实测**（`crates/dae-qt/cpp/window.h`、`crates/dae-qt/src/window.rs`、
> `apps/dae/src/main.rs`、`apps/dae/Cargo.toml`、`qml/ShellWindow.qml`、
> `qml/FileList.qml`、`qml/FileGrid.qml`、`scripts/opt/lib.mjs`、`scripts/opt/pgo.mjs`）。
> 被测量机器：Ryzen 9 7940H / Arch / Qt 6.12.1 / niri 26.04（Wayland），
> rustc 1.100 + LLVM 23.1.5，clang 23.1.5。
> 对应清单：[`linux-performance-opportunities.md`](linux-performance-opportunities.md) 第 10 项。

## 0. 结论先行

1. **Alpha 缓冲按需开启**：`QQuickWindow::setDefaultAlphaBuffer` 不再无条件为 `true`。
   Linux 上只有 `dae_qt_blur_supported()`（Wayland 且合成器提供
   `ext-background-effect-v1` + `BLUR` capability）为真时才开；X11 与不支持协议的
   Wayland 合成器保持不透明表面。Windows/macOS 不变（DWM / `NSVisualEffectView`
   总能合成，且设置面板可在运行期切换材质）。`DAE_ALPHA_BUFFER=0|1` 是 A/B 覆写。
2. **Linux 不做字体预热**：Fontconfig 扫描在真机上约 5 ms，Qt 的字形/字体引擎缓存
   是**按线程**的，工作线程里排 CJK 文本不会让 GUI 线程的首帧变快。7 次成对实测：
   `first-frame` 369.9 ms（预热）vs 371.8 ms（不预热），`qml-first-model`
   294.2 ms vs 285.6 ms——预热没有收益，Linux 保持原路径。Windows 的 CJK 预热
   （DirectWrite 全局缓存）保留。
3. **RHI 后端保持 OpenGL**：同一份二进制 7 次中位，`first-frame` OpenGL 380.0 ms，
   Vulkan 431.8 ms（+13.6%）；`qml-root-completed` 268.5 vs 283.9 ms。Qt 在 Linux
   上的默认选择就是 OpenGL，代码不再覆写（`QSG_RHI_BACKEND` 仍可手工 A/B）。
4. **PGO 训练覆盖完成重排与交互路径**：语料新增 2,600 条非定宽名
   （`IMG_1.png` … `IMG_2600.png`，创建顺序既非字典序也非自然序），越过
   `WORKER_SORT_MIN_ROWS = 2_048`，`rows_are_sorted` 守卫必然失败；训练进程由
   QML 驱动滚动、搜索与视图切换。Linux 的 C++ 桥（cxx-qt 胶水、`qml_cache_init.cpp`、
   QML AOT 单元）由脚本自动用与 rustc 同 LLVM 主版本的 `clang++` 编译，Rust 与 C++
   共用同一份 profile。

## 1. 按需 Alpha

### 改动

`window.h`：

```cpp
inline void dae_qt_enable_alpha(bool translucent)
{
    QQuickWindow::setDefaultAlphaBuffer(translucent);
    QQuickWindow::setTextRenderType(QQuickWindow::QtTextRendering); // 与 alpha 无关，保持
}
```

> 2026-12-21 注：P6 起 `dae_qt_enable_alpha()` 里的文本渲染类型改由
> `dae_text_render_native()` 选择：Windows 默认 `NativeTextRendering` +
> `PreferVerticalHinting`，Linux/macOS 仍保持 `QtTextRendering`，
> `DAE_TEXT_RENDER=qt` 可回退。见
> [`platform-performance.md`](platform-performance.md)。

`window.rs::alpha_buffer_needed()`：

- `DAE_ALPHA_BUFFER` 显式设置时以它为准（A/B 入口）；
- Linux：返回 `blur_supported()`；
- Windows/macOS：返回 `true`。

### 为什么按「能力」而不是按「设置」

`QQuickWindow::setDefaultAlphaBuffer` 是进程级静态量，只在新窗口创建时读取一次。
设置面板允许运行期打开背景效果并把材质应用到活动窗口，此时窗口已经存在；如果启动时
按 `settings.toml` 的 `blur = false` 关掉 alpha，再打开模糊只会得到没有 alpha 通道的
表面（透明区域按不透明合成），用户必须重启。能力判断没有这个问题：

- X11 上 `dae_qt_blur_supported()` 恒为 `false`，`material::resolve()` 永远返回
  `None`，alpha 是纯浪费——现在完全不分配 ARGB；
- Wayland 合成器不提供协议时同样恒为 `false`；
- 提供协议的合成器上保留 ARGB，因为模糊随时可能被用户打开。

对本机（niri 26.04 提供 `ext_background_effect_manager_v1` 且 capability 为
`BLUR`），默认仍是 alpha-on；这与改动前一致，收益出现在 X11 与无模糊协议的 Wayland。

### 验证

`WAYLAND_DEBUG=1` 对比默认与 `DAE_ALPHA_BUFFER=0` 的协议流：

| 条件 | `wl_surface.set_opaque_region` | 说明 |
|---|---:|---|
| 默认（niri，支持 blur） | 0 次 | 表面带 alpha |
| `DAE_ALPHA_BUFFER=0` | 2 次 | Qt 把窗口标为不透明 |
| `DAE_ALPHA_BUFFER=1` | 0 次 | 表面带 alpha |

即 alpha 开关确实改变了 Wayland 表面的不透明语义，而不只是改了一个 Qt 变量。

启动时间线（`DAE_STARTUP_PERF=1`，每条件 7 次中位，单位 ms；Wayland/niri）：

| 条件 | `shell-frame` | `qml-root-completed` | `qml-loaded` | `qml-first-model` | `first-frame` |
|---|---:|---:|---:|---:|---:|
| 默认（alpha on） | 172.6 | 261.1 | 278.7 | 294.2 | 369.9 |
| `DAE_ALPHA_BUFFER=0` | 177.4 | 265.8 | 282.3 | 287.5 | 374.7 |
| `DAE_ALPHA_BUFFER=1` | 167.2 | 257.9 | 278.9 | 286.8 | 372.7 |

X11（`QT_QPA_PLATFORM=xcb`，默认即为不透明）：

| 条件 | `shell-frame` | `qml-root-completed` | `qml-loaded` | `qml-first-model` | `first-frame` |
|---|---:|---:|---:|---:|---:|
| 默认（alpha off） | 205.7 | 295.4 | 304.3 | 403.4 | 410.9 |
| `DAE_ALPHA_BUFFER=1` | 203.2 | 295.6 | 303.7 | 418.3 | 424.8 |

启动时间线在噪声内（±10 ms）；收益不在启动，而在**整段会话不再有 ARGB 表面的合成与
带宽成本**。没有截图工具可用于像素级对比，Wayland 协议流与 X11 的代码路径是本节的可
观测证据。

## 2. 字体预热：评估后不做

改动只在测量分支里存在过：把 `dae_qt_warm_font_database` 的
`QFontDatabase::families()` 与 11/12 px CJK 采样排版移到 Linux 工作线程。7 次成对
（同一份二进制，`DAE_FONT_WARM=0` 跳过）：

| 条件 | `shell-frame` | `qml-root-completed` | `qml-loaded` | `qml-first-model` | `first-frame` |
|---|---:|---:|---:|---:|---:|
| 预热 | 172.6 | 261.1 | 278.7 | 294.2 | 369.9 |
| 不预热 | 168.8 | 263.6 | 279.6 | 285.6 | 371.8 |

工作线程自身耗时：`font-db warm` 约 5 ms，`cjk-warm` 约 5 ms（冷缓存首轮 57 ms）。
但这些工作没有让 GUI 线程的首帧提前，原因：

- Linux 的 Fontconfig 扫描本身只有几毫秒（缓存已存在时）；
- Qt 6 的字体引擎与字形缓存是 per-thread 的，工作线程排出的 CJK 面不会进入 GUI
  线程的缓存，首帧仍要自己建一次。

结论：Linux 不加预热；`main.rs` 只在 `#[cfg(windows)]` 下 spawn，代码注释记录了这次
否定结果。`DAE_FONT_WARM=0` 保留给 Windows 的 A/B。

## 3. RHI 后端

同一份 release 二进制、同一语料、7 次中位：

| 后端 | `shell-frame` | `qml-root-completed` | `qml-loaded` | `qml-first-model` | `first-frame` |
|---|---:|---:|---:|---:|---:|
| OpenGL（`QSG_RHI_BACKEND=opengl`） | 178.3 | 268.5 | 284.8 | 290.1 | 380.0 |
| Vulkan（`QSG_RHI_BACKEND=vulkan`） | 183.8 | 283.9 | 294.4 | 300.0 | 431.8 |

同一批里默认（不设变量，Qt 选 OpenGL）是 172.6 / 369.9；与显式 OpenGL 的差在
噪声内。Vulkan 在本机 NVIDIA 驱动上首帧慢约 52 ms。代码不设 `QSG_RHI_BACKEND`，
沿用 Qt 的默认；需要 A/B 时用环境变量，不需要改代码。

## 4. PGO 训练负载与 clang

### 4.1 语料

`scripts/opt/lib.mjs::prepareCorpus` 返回 `huge-natural/`：

- 2,600 个文件，`IMG_1.png` … `IMG_2600.png`（不补零）；
- 创建顺序为「降序奇数 → 升序偶数」，既不是自然序也不是字典序；
- 2,600 > `WORKER_SORT_MIN_ROWS`（2,048），`rows_are_sorted` 必然为假，
  完成重排（worker sort + permute）真正执行；
- 其余 `entry-####` 目录保留，供搜索（查询 `entry-01`）与图标路径使用。

旧语料 `entry-0000.ts` 是定宽的，readdir 顺序已经满足守卫——这正是 2026-11-18 A/B
里 `re-sort` 一次都没跑、PGO 反而慢 3.5% 的原因。

### 4.2 交互路径

训练进程设置 `DAE_PERF_TRAIN_QUIT_MS` 时，`WindowController.trainingRun()` 返回
`true`，`ShellWindow.qml` 的 `trainingDriver` 每 900 ms 推进一步（约 9 秒一轮）：

1. 记为当前 `viewMode`，列表滚动到 40%；
2. 滚动到 75%；
3. 回到顶部；
4. `searchQuery = "entry-01"` + `runSearch()`（名称搜索模型、过滤、高亮）；
5. 搜索结果中滚动 50%；
6. 清空查询并取消搜索；
7. 切换到网格视图（创建网格 delegate）；
8. 网格中滚动 50%；
9. 切回列表视图；
10. 恢复训练开始时的视图偏好。

滚动通过 `FileList.scrollToFraction` / `FileGrid.scrollToFraction` 执行，
`onContentYChanged` 会触发 `updateVisibleTags`，所以标签读取路径也进入 profile。
定时器只在训练环境变量存在时运行，正常启动的计时器 `running` 为假。视图切换用
`ExplorerPrefs.setString`，最后一步恢复原值，本地训练不会留下副作用。

### 4.3 C++ 半

`scripts/opt/lib.mjs::profiledCxxEnv()`：Linux 上若 `CXX` 未显式设置，选
`clang++`（并设 `CC=clang`），要求 `clang --version` 的主版本与
`rustc -vV` 的 `LLVM version` 一致；找不到或不一致则返回空对象，构建脚本照旧打
`cargo:warning` 并只 profile Rust 半。

`pgo.mjs` 的 `instrument` / `train` / `build` 把该环境交给 `cargo build`；
`pgo.mjs flags` 把 `CXX`/`CC` 一并写进 `$GITHUB_ENV`，所以 release CI 的正式产物
也让 C++ 桥进入同一份 profile。显式 `CXX` 永远优先。

验证：训练构建日志里没有 `C++ bridge is not profiled` 警告；`llvm-profdata show`
的函数计数包含 C++ 桥与 `dae` 的函数（见 §4.4）。

### 4.4 实测

命令：

```bash
DAE_LOG=debug bun scripts/opt/pgo.mjs train --seconds 15 --qt
```

插桩构建（cargo 冷启动，clang 重编 C++ 半）4 分 30 秒；15 秒训练结果：

- 训练目录 `.perf/corpus/huge-natural`，2,600 条；
- 合并出 1 个 23.9 MiB profraw：92,505 个函数、5,544,449 个基本块、11,952,123 次计数；
- 应用日志（`DAE_LOG=debug`）出现完成重排的 worker 路径：

  ```
  sort: 2600 rows, snapshot 0.0 ms
  re-sort: 2600 rows, sort 1.5 ms, permute 0.1 ms, reset 25.7 ms
  ```

- `llvm-profdata show --covered` 里能看到 `DirectoryListModel::start_worker_sort`、
  52 个 `search_model` 符号、140 个 `_ZN6dae_qt...` C++ 桥函数（含
  `image_provider.cpp`、`dae_qt_apply_backdrop`、`set_wayland_blur`），Rust 与 C++
  两半在同一份 profile 里；
- 14 秒内 QML 驱动跑了两轮搜索（日志两条 `platform index skipped`，间隔 9 秒）；
- 验证后 `target/release/dae` 是插桩版，发布前需重新执行普通 release 构建
  （或 `perf:pgo:qt:build`）。

这些数字证明**路径被覆盖**，不是「PGO 让 dae 更快」：旧 A/B 的负收益结论在重跑
A/B 之前仍然有效（`docs/pgo-bolt.md` §8）。

## 5. 复现

```bash
# 启动时间线（每条件 7 次，交替执行）
DAE_STARTUP_PERF=1 ./target/release/dae /tmp/empty-dir
DAE_FONT_WARM=0 DAE_STARTUP_PERF=1 ./target/release/dae /tmp/empty-dir
DAE_ALPHA_BUFFER=0 WAYLAND_DEBUG=1 ./target/release/dae /tmp/empty-dir
QT_QPA_PLATFORM=xcb DAE_STARTUP_PERF=1 ./target/release/dae /tmp/empty-dir
QSG_RHI_BACKEND=vulkan DAE_STARTUP_PERF=1 ./target/release/dae /tmp/empty-dir

# PGO（会重编插桩版；结束前先关掉正在运行的 dae）
DAE_LOG=debug bun scripts/opt/pgo.mjs train --seconds 15 --qt
llvm-profdata show .perf/pgo/dae.profdata | head
```
