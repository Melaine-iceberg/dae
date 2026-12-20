# Linux 平台性能优化机会（第 5 轮）：终端 GPU 渲染、视频硬解与元数据批处理

> **日期：2026-12-20 · 基线：`8df5855` · 状态：P0-1 终端渲染器已实施并实测（§6）；P0-2 视频缩略图 raw/DAE1 与预览硬解验证已实施并实测（§7，硬解外部 ffmpeg 按实测改为 opt-in，DMA-BUF 零拷贝受 Qt GStreamer 后端限制）；P0-3 目录列举元数据已实测并部分实施（§8：`IORING_OP_STATX` 裸机实测无收益，未接入；Qt 本地流式列举懒元数据落地但默认关闭，通过设置页「文件列表 → 懒加载元数据」或 `DAE_LAZY_METADATA=1` opt-in，需要元数据的排序/过滤/分组回退 eager）；P1-1/P1-3 已实施并实测（§9：DAE1 mmap 与预乘缩放、Unix mimalloc `override`；target-cpu=native 实测无收益保持通用发行包，`DAE_TARGET_CPU` 仅作 opt-in）；P1-2 复核为不适用（§9.2：浮层已使用顶层 `BackdropWindow` + 合成器原生窗口模糊，`Glass.qml` 无调用点，本轮 shader 原型已撤销、未改产品）；P2 已实施并实测（§10：`m3_items` 场景图节点/几何/material 复用，4×1,000 帧堆分配 12,000 → 0、离屏渲染逐字节一致；`inotify` 自适应合并，单事件中位 75.4 → 16.4 ms、突发上限 75 ms；`statmount`/`listmount` 与 `fallocate` 预分配实测更慢未接入，其余项按前置条件未动）**
>
> 本文基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查，只列第 1–4 轮
> （[`linux-performance-opportunities.md`](linux-performance-opportunities.md)、
> [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md)、
> [`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md)、
> [`linux-performance-opportunities-round4.md`](linux-performance-opportunities-round4.md)）
> 尚未覆盖、且能继续榨取 Linux 平台性能的方向。本轮重点是**原生 GPU API**
> （Qt Quick 场景图 / QRhi 与原生纹理导入）和 **Linux 7.3 内核的批量元数据接口**。
> 每一项先记录现状与根因，再列优化方案和验收方法；除 §6–§9 记录的实施与
> 实测外，其余仍为规划，落地前按仓库惯例补 A/B 实测。
>
> 走查环境：AMD Ryzen 9 7940H（8C/16T，Radeon 780M）、Arch Linux、内核
> `7.3.9-2-cachyos`、Qt 6.12.1。本机 `gst-inspect-1.0` 可见 `va` 插件的
> `vah264dec` / `vah265dec` / `vaav1dec` 与 `nvcodec` 的 `nvh264dec` / `nvh265dec` /
> `nvav1dec`；视频缩略图仍走 `ffmpegthumbnailer` / `glycin` 外部进程。

## 0. 结论先行

优先级按「改动大小 × 触发频率 × 可测性」排：

| 优先级 | 项目 | 主要位置 | 结论 |
|---|---|---|---|
| **P0-1** | 终端渲染器仍是 `QQuickPaintedItem`：每帧 QPainter 光栅进 QImage 再整张上传；光标闪烁每 530 ms 也全量重绘 | `crates/dae-qt/cpp/terminal_item.h:51`、`crates/dae-qt/cpp/terminal_item.cpp:323,458,529,646` | **已实施并实测（§6）**：迁到 `QQuickItem` + 场景图节点（顶点色四边形、逐行字形节点共享图集、QRhi 纹理部分上传）；空闲闪烁 CPU 0.139 → 0.011 s，16 ms 脏行更新 CPU 3.82 → 0.31 s（独立 harness） |
| **P0-2** | 视频缩略图派生外部进程写 PNG，C++ 再解码 PNG；预览播放不保证走硬解 | `crates/dae-core/src/fs/thumbnails/linux.rs:462,629,699,862`、`crates/dae-qt/cpp/image_provider.cpp:598-630`、`qml/MediaPreview.qml` | **部分实施并实测（§7）**：视频缩略图经 `ffmpegthumbnailer -c rgb` 或 `ffmpeg -f rawvideo` 直出 BGRA 写 DAE1 缓存；默认 16×1080p/4K 8 线程池 142.5/217.4 → 130.0/214.8 ms（基本持平），无 `.thumbnailer` 的 ffmpeg fallback 16×4K 1925.3 → 1674.0 ms（−13%）、1 s 短片 487.6 → 480.3 ms；外部 VA-API/NVDEC 每进程初始化实测更慢（1080p 660 ms / 4K 2706 ms），保留 `DAE_THUMBNAIL_HWACCEL=1` opt-in；预览 GStreamer 已自动选 `nvh264dec`/`vah264dec`（3 s 4K 播放 CPU 3.10 → 1.75 s）；Qt 6.12 playbin 的 `soft-colorbalance+deinterlace`/`videoConvertScale` 强制系统内存，DMA-BUF 零拷贝未接入 |
| **P0-3** | 目录列举对每个条目一次 `statx`；120,000 条目流式路径 50.71 ms | `crates/dae-core/src/fs/local/linux_directory.rs:177,444,462` | **已实测并部分实施（§8）**：裸机 `IORING_OP_STATX` 无收益（35,803 条 16 线程 rayon `statx` 4.15 ms / CPU 53.7 ms vs `io_uring` 16 线程 5.46 ms / CPU 63–66 ms；120,000 条 14.08 vs 15.44 ms），未接入产品；懒元数据在 Qt 本地流式列举落地但默认关闭，设置页「文件列表 → 懒加载元数据」或 `DAE_LAZY_METADATA=1` opt-in（`d_type` 行先出、后台按 token 回填），35,803 `linux rows` 13.31 → 10.37 ms（−22%），流式完整 34.83 → 34.25 ms；120,000 41.54 → 30.65 ms（−26%），流式完整 101.93 → 99.93 ms（−2%，进程 CPU +18–22%），按元数据排序/过滤/分组回退 eager |
| **P1-1** | DAE1 缩略图缓存命中要读入 Rust `Vec` 再整图 `copy()` 成 `QImage`；PNG 全解后 CPU `QImage::scaled` | `crates/dae-qt/cpp/image_provider.cpp:349-362,586,615`、`crates/dae-core/src/fs/thumbnails/cache.rs:135-173` | **已实施并实测（§9.1）**：C++ 按 Rust 暴露的缓存路径直接 `QFile::map` 并校验 DAE1 头，用 cleanup 持有 mapping 包装 `QImage`，失败回退 Rust 读取；命中 0.023 vs 0.060 ms（2.6×）；平滑缩放先转 `ARGB32_Premultiplied`（0.61 → 0.19 ms，3.2×，像素等价）；8 张 1024² PNG 批量 `pixel_mismatches=0` |
| **P1-2** | `Glass.qml` 用 `ShaderEffectSource` 抓整窗再走两遍 `MultiEffect`，底层更新时成本随场景尺寸放大 | `qml/Glass.qml:138-146,155,168,212` | **不适用（§9.2）**：复核时浮层已全部迁到 `BackdropWindow` 顶层窗口，窗口模糊由合成器 `ext-background-effect-v1` / Windows Acrylic / macOS vibrancy 处理；`Glass.qml` 无任何实例引用，本轮 shader 原型已撤销，仅记录结论 |
| **P1-3** | mimalloc 只覆盖 Rust；Qt/QML 分配仍走 glibc；Rust 与 C++ bridge 均未设 `target-cpu` | `apps/dae/src/main.rs:21`、`crates/dae-qt/build.rs:83` | **已实测并实施（§9.3）**：Unix 启用 mimalloc `override`（符号已验证导出），120k 目录首屏/首列表 −5.7%/−6.0%、CPU −2.1%，代价 RSS +19%；`LD_PRELOAD` 无 CPU 收益且 RSS +21%；`target-cpu=native`（Rust+C++）实测无收益，发行包保持通用 ABI，新增 `DAE_TARGET_CPU` opt-in |
| **P2** | `m3_items.cpp` 每动画帧新建几何节点；`inotify` 固定 75 ms 合并；挂载表解析 `/proc/self/mountinfo` | `crates/dae-qt/cpp/m3_items.cpp:348,490`、`crates/dae-core/src/fs/local/linux_watch.rs`、`crates/dae-core/src/fs/mount_info.rs` | **已实施/实测（§10）**：`m3_items` 复用节点/几何/material（4 项 × 1,000 帧分配 12,000 → 0，离屏像素逐字节一致）；`inotify` 首事件 16 ms、突发 75 ms 封顶（16 视图单事件中位 75.437 → 16.367 ms）；`statmount` / `listmount` 38 挂载点 195.6 vs 139 µs、`fallocate(KEEP_SIZE)` 256 MiB btrfs 19.3 vs 16.6 ms / tmpfs 111.7 vs 102.2 ms，均更慢未接入；QRhi 行渲染器与 `IORING_OP_GETXATTR` 按原前置条件未动 |

## 1. 已落地基线与已否决方向（不重复建议）

- 目录枚举：128 KiB `getdents64` + `statx(dirfd, ...)`、批次并行、完成排序移出 GUI
  线程（35,803 条 10.40 ms / 120,000 条 50.71 ms，见
  [`linux-directory-enumeration.md`](linux-directory-enumeration.md) 与第 4 轮 §1）。
- 目录监听：Linux 共享 broker 每目录一个 inotify watch、75 ms 合并、溢出重扫；索引
  feeder 忽略感知的非递归 watch、burst 合并事务（第 3/4 轮）。
- 搜索与索引：Linux 纯名字搜索 `getdents64` + `d_type` 快走、命中才 `statx`；FTS5
  trigram + `name_folded`/`path_folded` + mmap；全卷索引按数据根收敛（第 4 轮 §6/§7）。
- 图标、标签 xattr、缩略图共享缓存与 `pidfd`、UDisks2 事件、挂载/强调色事件化、
  PGO + LLVM BOLT、QML AOT、光栅图标缓存、网格预热：各专项文档中已实施并实测。
- **已实测否决或受权限约束**：
  - 通用文件 I/O 整体换 `io_uring`（[`completion-io.md`](completion-io.md)）；
    注意它把「Linux 裸机 + 元数据密集 + 批量提交」列为重新考虑条件（§7），
    这正是本轮 P0-3 只针对 `statx`/`getdents` 批量的原因，不是回头改文件读写；
  - 非特权 `fanotify` 替代 `inotify` 整卷监听（`FAN_MARK_MOUNT` /
    `FAN_MARK_FILESYSTEM` 需要 `CAP_SYS_ADMIN`，见
    [`linux-file-index-watch.md`](linux-file-index-watch.md)）；
  - Linux Qt RHI 从默认 OpenGL 切到 Vulkan（首帧 431.8 ms vs 380.0 ms，+13.6%，
    见 [`linux-qt-startup.md`](linux-qt-startup.md) §3）；
  - Linux 工作线程字体预热（同文档 §2，实测无收益）；
  - `sha2 0.11.3` / `sha1 0.11.0` 已经按运行时 CPU 特性走 SHA-NI（读 crate 源码
    确认），哈希不需要换实现；
  - PNG 解码是 zlib inflate CPU-bound，排序/哈希受上传或 I/O 限制，不往 GPU 搬。

## 2. P0 项

### P0-1 终端渲染器：`QQuickPaintedItem` 的 QImage 光栅路径改为 QRhi / 场景图

#### 现状与根因

1. [`TerminalItem`](../../crates/dae-qt/cpp/terminal_item.h#L51) 继承
   `QQuickPaintedItem`。Qt 6.12 文档明确：`QQuickPaintedItem` 在 Qt 6 的 render target
   **始终是 `QImage`**，QPainter 先做 CPU 光栅绘制，再把整张图上传为纹理；
   `FramebufferObject` 从 Qt 6.9 起才在 OpenGL RHI 下启用硬件加速，其他 RHI 忽略。
2. [`TerminalItem::paint`](../../crates/dae-qt/cpp/terminal_item.cpp#L646) 每次调用
   都遍历整屏：背景 run、文本 run 的 `QString` 拼接与 `drawText`、选区/搜索高亮、
   光标、滚动条。`refresh()` 在 `:529` 无条件 `update()`；光标闪烁定时器
   （`:323`，530 ms）也调用 `update()`（`:326`）。终端面板在高 DPR 或大尺寸下，
   每次刷新都是「全量 CPU 绘制 + 整张纹理上传」。
3. 第 4 轮 §8.2 已让主等宽字体的 run 跳过重复 shaping，但每帧仍要构造文本、走
   QPainter 和 `drawCellText`。100,000 行输出的 2.30 s CPU 主要花在 PTY 读取与网格
   解析（[`listing-shell-costs.md`](listing-shell-costs.md) §10.5），不在刷新路径；
   本项赚的是绘制、上传、空闲闪烁和高 DPI 成本，两者要分开量。

#### 优化方案

1. **低风险 A/B**：构造函数加
   `setRenderTarget(QQuickPaintedItem::FramebufferObject)` 与
   `setOpaquePainting(true)`。Linux 默认 OpenGL RHI 下 QPainter 可走硬件加速；
   若用户启用了 Vulkan RHI 则被忽略。注意抗锯齿质量变化，先对比截图和帧时间。
2. **真正的 GPU 路径**：
   - 用自定义 `QSGRenderNode` 或 `QQuickRhiItem`（Qt 6.7+）直接向场景图提交绘制；
     也可以 `QSGGeometryNode` + 自定义 `QSGMaterial`。`QSGRenderNode` 不产生额外
     离屏目标，`QQuickRhiItem` 需要一次离屏渲染再合成，按实现成本取舍。
   - 等宽字体按 DPR 预栅格化到字形图集（键含 family / style / glyph / dpr，覆盖
     bold/italic、fallback family、CJK 与 emoji）；背景、字形、下划线/删除线、
     选区、搜索高亮、光标全部用实例化四边形绘制，字形用 alpha mask + per-instance
     前景色。
   - `crates/dae-qt/src/terminal.rs:496-541` 的帧格式已经区分 full / 脏行 / 位移帧：
     只更新受影响行的顶点区间，光标闪烁只改一个 quad，不再重传整张纹理。
   - 预编辑文本、宽字符（`FlagWide`）和 fallback 字体缩放要保持现有几何规则。
3. **桥接层顺手项**：`snapshot`/`snapshotFull` 目前经 `QList<quint8>` 返回；确认
   cxx-qt 的 `Vec<u8>` 转换是否逐元素拷贝，若是可改为 `QByteArray` 或共享缓冲。

#### 测量与验收

- 终端 100,000 行输出（真实 PTY）进程 CPU 与单帧 `paint` 时间，分开记录 PTY 解析
  与绘制；`QSG_RENDER_TIMING=1` 看渲染线程/同步时间；空闲聚焦时 10 s CPU（光标闪烁）
  应从整屏重绘降到接近 0。
- 像素对比：ASCII、CJK、emoji、粗体/斜体、下划线/删除线、宽字符、选区、搜索高亮、
  光标形状、滚动条与预编辑文本；至少覆盖 1× 与 2× DPR。

### P0-2 视频缩略图与预览：硬件解码 + DMA-BUF 零拷贝

#### 现状与根因

1. Linux 视频缩略图由
   [`thumbnails/linux.rs`](../../crates/dae-core/src/fs/thumbnails/linux.rs#L462)
   选择 `.thumbnailer`（本机是 `ffmpegthumbnailer`）或 `ffmpeg` 外部进程，
   [`extract`](../../crates/dae-core/src/fs/thumbnails/linux.rs#L699) 等待子进程退出，
   产物是写到共享缓存的 PNG；C++ 侧
   [`image_provider.cpp:598-630`](../../crates/dae-qt/cpp/image_provider.cpp#L598)
   再用 `QImageReader` 读 PNG。
2. 第 4 轮 §6.3 把系统缩略图池从 2 线程调到 8 线程（16×1080p MP4 + 16×QOI，
   256 px，32 张：729 → 230 ms），§8.6 补了 `pdftoppm` 回退（16 个 PDF：
   155.9 → 29.0 ms）；并发已到位，但每张视频仍付：进程启动 + 软件解码 +
   PNG 编码 + PNG 解码。
3. 预览播放由 [`MediaPreview.qml`](../../qml/MediaPreview.qml) 的 Qt Multimedia
   `MediaPlayer`/`VideoOutput` 承担（Linux 后端是 GStreamer）。本机已安装
   `plugins-bad` 的 `va` 插件（`vah264dec` / `vah265dec` / `vaav1dec`）与 `nvcodec`
   的 `nvh264dec` / `nvh265dec` / `nvav1dec`，但不保证 Qt 的 GStreamer 后端在每种
   文件上实际选中硬件解码器。

#### 优化方案

1. **缩略图快路径**：视频缩略图优先直接调用 `ffmpeg`，带 `-hwaccel vaapi`
   （NVIDIA 用 `-hwaccel cuda`）、GPU/VA-API 缩放过滤器和 `-f rawvideo -pix_fmt bgra`
   输出到 stdout，直接写入 DAE1 的 raw 缓存；跳过共享 PNG 编解码。保留
   `.thumbnailer` / 软件 `ffmpeg` 回退；保持现有 seek/首帧回退语义与旋转处理。
2. **缩略图深路径**：在 C++ bridge 或 Rust 侧进程内用 VA-API / Vulkan Video /
   NVDEC 解码首帧；缩略图只需读回一次 BGRA 进 DAE1 缓存，省掉进程启动和 PNG。
3. **预览零拷贝**：解码 surface 通过 DMA-BUF 导出，在场景图渲染线程导入为
   `QSGTexture`：
   - OpenGL：EGLImage + `QNativeInterface::QSGOpenGLTexture::fromNativeExternalOES`
     （Qt 6.1+），或 `fromNative(GLuint, ...)`；
   - Vulkan：`QNativeInterface::QSGVulkanTexture::fromNative(VkImage, VkImageLayout,
     QQuickWindow*, QSize)`（Qt 6.0+）；
   - 自定义 QRhi 路径可用 `QQuickWindow::rhi()`（Qt 6.6+）与
     `QQuickWindow::createTextureFromRhiTexture()`（Qt 6.6+，返回的 `QSGTexture`
     接管 `QRhiTexture` 所有权）。
   - Qt 文档要求场景图已初始化且在渲染线程调用；`QSGTexture` 由调用方负责删除，
     但不拥有底层原生对象。要处理 frame 生命周期（导入纹理的 buffer 在 GPU 用完后
     才能回收）。
4. **预览播放**：先用 `GST_DEBUG=3` / 进程 CPU 验证 Qt Multimedia 是否选中
   `vah264dec` / `nvh264dec` 等；如果后端不自动选，再考虑自定义 GStreamer pipeline
   或 `QVideoSink` + 原生纹理导入。检查发行包 `Recommends` 是否已覆盖 `va`/`nvcodec`
   所需插件。

#### 测量与验收

- 语料：16×1080p 与 16×4K MP4（H.264/HEVC/AV1），256 px 缩略图；记录墙钟、进程 CPU、
  GPU 利用率，和现有 230 ms 基线对比。
- 预览：1080p/4K 播放 30 s，记录进程 CPU、掉帧/帧间隔；与软件解码 A/B。
- 正确性：缩略图像素与现有路径对比（允许的差异记录在案）；10-bit/HDR、旋转、
  不支持的 profile、无 GPU/驱动失败必须回退现有路径；不能因零拷贝引入 frame
  泄漏或崩溃。

### P0-3 目录列举元数据：`io_uring` 批量 `statx` 与懒元数据

#### 现状与根因

1. [`LinuxDirectoryEntries::take_rows`](../../crates/dae-core/src/fs/local/linux_directory.rs#L136)
   为每个条目调用 [`row_for`](../../crates/dae-core/src/fs/local/linux_directory.rs#L444)，
   后者发
   [`statx_named`](../../crates/dae-core/src/fs/local/linux_directory.rs#L462)：
   `statx(dirfd, name, AT_SYMLINK_NOFOLLOW | AT_STATX_SYNC_AS_STAT,
   STATX_BASIC_STATS | STATX_BTIME)`；`d_type` 已给出 kind，但 size / mtime /
   btime / mode 仍要 `statx`。
2. 已有量测（[`linux-directory-enumeration.md`](linux-directory-enumeration.md) §1）：
   35,803 条目纯 `getdents64` walk 3.56 ms，建行 9.37 ms，出货流式路径 10.40 ms；
   120,000 条目流式路径 50.71 ms（第 4 轮 §1）。元数据读取是建行的主要成本。
   `crates/dae-core/src/fs/directory_size.rs` 的宽目录同样逐文件 `statx`。
3. `statx` 是同步系统调用，即使 rayon 并行，也要为每个条目付一次提交与唤醒；
   单层宽目录在 `directory_size.rs` 里还会把整个目录交给 rayon 的逐项循环。

#### 优化方案

1. **`io_uring` 批量元数据（不改产品行为）**：
   - 用 `IORING_OP_STATX` 一次提交几百个 SQE（`dirfd` + 名字指针，名字缓冲保持到
     CQE 回收），一次 `io_uring_enter` 收割；`user_data` 映射回行下标。内核 7.3
     同时有 `IORING_OP_GETDENTS`（Linux 6.8+）和 `IORING_OP_STATX`，可以把目录
     读取和 `statx` 放进同一个环流水化。
   - 同一个思路用于 `directory_size.rs` 的宽目录和索引 crawl 中 `DT_UNKNOWN`
     的补 `statx`。
   - 必须保留回退：`ENOSYS`、seccomp、`kernel.io_uring_disabled` 或环创建失败时走
     现有 `statx` + rayon 路径。先在**裸机**跑 harness；`completion-io.md` §7 的
     重开条件明确排除了 WSL2 基线，并指出此前没测批量提交 / registered buffers /
     SQPOLL。
2. **懒元数据（改行为，收益更大）**：
   - 默认排序是按名排序，`d_type` 已足够判定目录/文件/符号链接；先发只有
     name/kind/hidden 的 `ListingRow`，后台用批量 `statx` 补齐
     `size/modified/created/read_only/executable/broken_link`，优先补可见行，
     通过模型已有的按名补丁 / `dataChanged` 刷新（`crates/dae-qt/src/model.rs`）。
   - 排序键为 size/date、启用 size/date 过滤或分组需要元数据时，回退当前 eager
     `statx` 路径，或等元数据到齐后再排序。
   - `ListingRow` 的 `size/modified_at/created_at` 已是 `Option`，但
     `read_only`/`executable`/`broken_link` 需要区分「未知」与「false」；补一个
     元数据状态位或把 `broken_link` 的未知语义扩展过去。
   - 这是可见行为变化（大小/日期列可能短暂空白或延迟出现），需要产品确认后再做。

#### 测量与验收

- 35,803 与 120,000 条目的 fixture：首行/首屏延迟、完整列举墙钟与 CPU、`strace -c`
  的 `statx` 系统调用次数、`perf stat`；与现有 10.40 / 50.71 ms 对比。
- 正确性：`the_two_linux_walks_build_the_same_rows` 的字段一致性；悬空符号链接、
  可执行位、只读位、`created_fallback`、大小/日期排序与过滤、名称过滤、watcher
  补丁与懒元数据回填的竞态（删除/改名后迟到的 `statx` 结果必须丢弃）。

## 3. P1 项

### P1-1 DAE1 缩略图缓存 mmap 零拷贝与 CPU 缩放

#### 现状与根因

- 缓存命中路径：`thumbnails/cache.rs:135-173` 的 `read_entry` 把整张图读入 Rust
  `Vec<u8>`；跨 cxx 到 C++ 后，
  [`cachedThumbnailImage`](../../crates/dae-qt/cpp/image_provider.cpp#L349) 用
  `QImage` 包住字节再 `borrowed.copy()`（`:362`），至少两次整图拷贝。
- 本地图片解码后若超过目标尺寸，走 `QImage::scaled(..., SmoothTransformation)`
  （`image_provider.cpp:586,615`）。JPEG 已通过 `QImageReader::setScaledSize`
  做 DCT 缩放；PNG 仍全解再缩。

#### 优化方案

1. **mmap 零拷贝**：C++ 直接打开 DAE1 文件并 `QFile::map`，校验 20 字节头
   （magic、width/height/stride/flags）后跳过头部，用带 cleanup 回调的 `QImage`
   包住映射像素，并保持 `QFile`/映射对象存活到 `QImage` 销毁；失败时回退现有
   Rust 读取路径。收益在网格滚动和重启重进时的缓存命中。
2. **CPU 缩放**：评估 SIMD 缩放库（如 `fast_image_resize`）替代 Qt
   `SmoothTransformation`，像素结果需与现有路径一致或记录允许差异。
   **不要为网格缩略图做 GPU 全图上传再缩**：上传 4 MiB 全图换 256 KiB 结果，
   带宽比 CPU 缩放更差；GPU 缩放只适合预览面板的大图显示。
3. 可选：本地缩略图请求目前每次 `QFileInfo` 做一次 stat（`image_provider.cpp:530-540`）
   并忽略 URL 的 `v=mtime-size` revision；可以把 revision 作为快速键，缓存未命中
   再 stat 校验，减少请求路径的 stat。

#### 测量与验收

- 1,200 张图片目录：网格冷进入、重启重进、向下滚动 CPU 与最大帧间隔（沿用
  `backend-performance-opportunities.md` §10 的口径）；缓存命中单张耗时。
- 像素逐字节对比；mtime/size 变化必须 miss；损坏/截断缓存文件回退读取失败，
  不能崩溃。

### P1-2 `Glass.qml` 模糊的 GPU 路径

> **2026-12-20 复核：不适用，已撤销。** `Glass.qml` 在 `28aef27`（菜单迁顶层窗口 +
> 原生 behind-window blur）和 `e1a1b4e`（所有浮层统一到 `BackdropWindow`）之后已无
> 任何 QML 调用点；真实模糊由合成器/系统完成（Wayland
> `ext-background-effect-v1`、Windows Acrylic、macOS vibrancy），不需要也不会执行
> 本节的 `ShaderEffectSource`/`MultiEffect` 路径。下面的方案仅保留为历史记录。

#### 现状与根因

- [`Glass.qml:138-146`](../../qml/Glass.qml#L138) 用 `ShaderEffectSource` 把整个
  `scene` 抓成纹理，`live: true`；Qt 文档说明 `live: true` 在源 item 更新时刷新
  （不是无条件每帧）。底层场景在滚动、动画、光标闪烁时，每个浮层都会额外抓一张
  场景尺寸纹理。
- 之后 `blurred`（`:155`）做一次 `MultiEffect` 模糊 + 饱和度提升，`maskGrab`
  （`:168`）再抓遮罩，`backdrop`（`:212`）用第二遍 `MultiEffect` 做圆角遮罩。
  两层全尺寸离屏纹理 + 两遍 pass，菜单/对话框/提示框打开时成本随场景尺寸放大。
- 第 2 轮 QML 优化已经做了 `Loader { active: blurActive }` 与 `maskGrab` 非 live；
  这里不重复，只讨论 blur 本身的 GPU 成本。

#### 优化方案

1. 半分辨率（或四分之一）下采样后用**单 pass 双 Kawase / 高斯模糊**的自定义
   QRhi shader 替代两遍 `MultiEffect`，最后用 SDF 圆角裁剪；按视觉等效性调参。
2. 场景静止时冻结抓取（`live: false` + 内容变化时显式 `scheduleUpdate()`），
   滚动/动画期间再按需更新；避免浮层自身动画触发无意义的整窗重抓。
3. Wayland 下窗口背景已经由 `ext-background-effect-v1` 交给合成器模糊
   （`crates/dae-qt/cpp/window.h`），不要给窗口层重复做一遍；`Glass` 只负责
   窗口内浮层后面的模糊。
4. 验收：`QSG_RENDER_TIMING=1` 与 GPU 计数器对比菜单打开时静态/滚动两种状态；
   截图对比圆角、饱和度、文字可读性。

### P1-3 Qt 侧分配器与编译目标

#### 现状与根因

- [`apps/dae/src/main.rs:21`](../../apps/dae/src/main.rs#L21) 的
  `#[global_allocator]` 只覆盖 Rust 分配；Qt/QML 的 `QString`、`QQuickItem`、场景图
  节点仍走 glibc malloc。`mimalloc 0.1.52` 提供 `override` feature
  （`libmimalloc-sys` 的 `override`，定义全局 `malloc/free` 等符号）。
- 仓库没有 `.cargo/config.toml` 的 `target-cpu` 设置；`scripts/opt/` 只加
  PGO / BOLT / lld；`crates/dae-qt/build.rs:83` 的 `apply_cxx_profile` 只处理
  clang profile，C++ bridge 没有 `-march` / `-mtune`。Qt 本体是预编译的通用二进制，
  只有 Rust 与 C++ bridge 能吃到目标 CPU 优化。

#### 优化方案

1. 先用系统 `libmimalloc.so` 做 `LD_PRELOAD` A/B（不改仓库），量启动、滚动、列举、
   QML 创建/销毁的进程 CPU 与 RSS；确认 ELF 符号版本与 Qt 插件兼容后，再评估在
   `apps/dae/Cargo.toml` 启用 `mimalloc = { version = "0.1", features = ["override"] }`。
   注意 `#[global_allocator]` 与 `override` 同时存在时的行为要验证（两者都指向
   mimalloc 即可，但要确认没有双重初始化/符号冲突）。
2. 本机自编可试 Rust `-C target-cpu=native` 与 C++ `-march=native` /
   `-mtune=native`；发行包不能默认假设新 CPU，可用 `x86-64-v3`（AVX2）并明确
   最低要求，或对热点循环做运行时特性分派。验收用 `perf stat`（instructions /
   cycles）与已有列举/排序/滚动基准。
3. 已确认不需要动：`sha2 0.11.3` / `sha1 0.11.0` 已按运行时 CPU 特性使用 SHA-NI。

## 4. P2 低优先级与顺手项

- `crates/dae-qt/cpp/m3_items.cpp` 的 `updatePaintNode` 每次动画帧
  `nodeFromMesh` 新建 `QSGGeometryNode` 并 `delete oldNode`（`:348`、`:490` 等），
  可复用几何与 material、只更新顶点；只在加载/进度动画可见时有意义。
- 文件列表的自定义 QRhi 行渲染器（图集 + 实例化画所有可见行）理论上能减少
  delegate 与 draw call，但 `engine-qt-quick.md` 已测 12 万行 work p95
  1.60–1.66 ms；除非 `QSG_RENDER_TIMING=1` 在高 DPR/4K 下显示节点构建超预算，
  否则不建议先动这个大工程。
- `statmount` / `listmount`（Linux 6.8+）替代 `/proc/self/mountinfo` 文本解析；
  当前 `MountTable` 一次刷新已只有 0.154 ms（第 4 轮 §6.2），收益很小。
- `inotify` 固定 75 ms 合并可改成「首事件 16 ms 触发、突发期继续合并」的自适应
  窗口，降低单事件刷新延迟；用现有 `a_step1_event_latency_benchmark` 验证。
- 大文件复制回退路径可试 `fallocate(FALLOC_FL_KEEP_SIZE)` 预分配；`FICLONE` /
  `copy_file_range` / `posix_fadvise` 已做过，不重做。
- 若 profiling 显示可见行标签的 `getxattr` 成本突出，可评估 `io_uring` 的
  `IORING_OP_GETXATTR` 批量读取（当前标签已有缓存与补丁路径，先量再动）。

## 5. 建议实施顺序与验证入口

1. **P0-1 终端渲染器**：最独立、纯 GPU、无新依赖；先做 `FramebufferObject` 小
   A/B，再上字形图集 + 脏行实例化渲染。
2. **P0-2 视频硬解 + raw 缓存**：网格与预览收益最直接；先 ffmpeg 硬解快路径，
   再做进程内解码与 DMA-BUF 零拷贝。
3. **P0-3 批量 `statx`**：在裸机上补 `io_uring` harness（不要用 WSL2 基线），
   确认收益后再决定是否叠加懒元数据。
4. **P1（§9 已收口）**：DAE1 mmap、mimalloc `override` 与 target-cpu A/B 已落地；
   target-cpu=native 无收益，仅保留 `DAE_TARGET_CPU` opt-in；`Glass.qml` 的 shader
   路径经复核已不适用（实际是顶层 `BackdropWindow` 的原生合成器模糊），原型已撤销。

验证入口（沿用仓库已有脚本/基准，不新增全量慢测）：

- 目录列举：`DAE_LISTING_BENCH` + `reports_where_a_large_listing_spends_its_time`；
  `strace -c -e trace=statx,getdents64`；`perf stat`。
- 缩略图：`DAE_THUMB_BENCH` / `reports_system_thumbnail_pool_scaling`、
  `DAE_PNG_THUMB_BENCH` / `reports_png_thumbnail_decode_cost`；1,200 张图片网格
  重启/滚动基准。
- 终端：`reports_the_cost_of_streaming_terminal_output`（PTY 吞吐）；
  §6 的独立 harness（旧 `QQuickPaintedItem` 对场景图实现）量空闲闪烁与脏行更新 CPU，
  应用内用 `QSG_RENDER_TIMING=1` 复核。
- 启动与渲染：`DAE_STARTUP_PERF=1`、`QSG_RENDER_TIMING=1`、`QSG_INFO=1`。
- 测试：改动 Rust 时 `cargo test -p dae-core --lib --release` 对应模块与
  `cargo test -p dae-qt --lib`；C++ bridge 随 `dae-qt` 编译；像素/渲染改动附截图或
  逐字节对比记录。

## 6. P0-1 实施与实测记录（2026-12-20）

**改动**：

- `crates/dae-qt/cpp/terminal_item.h` / `terminal_item.cpp`：`TerminalItem` 从
  `QQuickPaintedItem` 改为 `QQuickItem`，删除 `paint(QPainter*)`，改用
  `updatePaintNode` 维护场景图节点：
  - 背景、选区、搜索高亮、下划线/删除线、光标、滚动条用
    `QSGGeometryNode` + `QSGVertexColorMaterial`（预乘顶点色；圆角滚动条用三角形扇）；
  - 每个终端行一个 `QSGGeometryNode`，共享自定义 `TerminalGlyphMaterial` 与字形图集
    纹理；字形按 `(codepoint, bold/italic, cells, fallback family, dpr)` 用 QPainter
    只栅格化一次，图集 1024²（DPR > 2 时 2048²），带 1 px 透明边距；
  - 自定义 `QSGTexture`（`QSGDynamicTexture` 子类）持有 `QRhiTexture`，在
    `commitTextureOperations` 里通过 `QRhiResourceUpdateBatch` 上传；初始/重置上传整张
    图集，后续新增字形只上传新增 tile 区域；
  - 帧格式原有的 full / shift / dirty-row 信息驱动 `m_rowDirty`：脏行补丁只重建对应
    行的字形几何，光标闪烁只重建 `overNode` 的小几何；预编辑文本走共享图集的独立节点；
  - 占位状态（无 session / 无帧）用 `QSGSimpleTextureNode` 缓存一张带文字的 QImage，
    切到内容态时换为 1×1 透明纹理避免空纹理警告；
  - 字体/DPR/网格尺寸变化会重置图集并标记全行重建；图集满时重置并重试一次。
- `crates/dae-qt/cpp/shaders/terminal.vert` / `terminal.frag` 与构建期 `.qsb`：
  顶点着色器用 `qsb --qt6 --batchable` 烘焙（场景图批处理需要重写器插入的
  `_qt_order` 属性；不带该变体时管线构建报 “No rewriter-inserted attribute found”
  并跳过绘制），片段着色器采样图集 alpha 并乘预乘顶点色；`crates/dae-qt/build.rs`
  在构建期找 `qsb`/`rcc`（支持 `DAE_QSB`/`DAE_RCC` 覆写与提交的 `.qsb` 回退），
  把两个 `.qsb` 编成 `/dae-terminal` Qt 资源，并补充版本化 Qt RHI 头文件路径。
- 保留 `terminal.rs` 的帧格式与桥接协议不变；没有新增运行时依赖。

**实测**（独立 harness：同一份 FakeSession 与 QML，Wayland，Qt 6.12.1，
1271×1394 逻辑像素 @1.5 DPR、163×61 网格，`-O2` 编译；对比 `HEAD` 的
`QQuickPaintedItem` 实现与新实现，测量窗口 0.7–5.0 s 的进程 CPU）：

| 场景 | 旧 `QQuickPaintedItem` | 新场景图实现 | 变化 |
|---|---:|---:|---:|
| 空闲聚焦、光标 530 ms 闪烁（4.3 s 窗口） | 0.138–0.140 s | **0.011 s** | **−92%（约 12.6×）** |
| 每 16 ms 一次脏行补丁（4.3 s 窗口，约 269 帧） | 3.788–3.845 s | **0.307–0.317 s** | **−92%（约 12.3×）** |

harness 仅代表绘制路径的 CPU 差异，不含应用其他线程；PTY 读取/网格解析成本
仍按 `listing-shell-costs.md` §10.5 单独计量。

**正确性与界面验证**：

- 独立 harness 截图核对：ASCII、CJK、粗体/斜体、下划线/删除线、宽字符、
  Nerd Font PUA 图标、制表符、块状光标、脏行补丁、无 session 的占位文案
  “终端未启动”，以及占位 ↔ 内容切换均正常；Qt 消息处理器无警告；
- `cargo check -p dae-qt`、`cargo build -p dae-app` 通过；隔离 `XDG_*` 启动
  `target/debug/dae /tmp` 到首帧正常（`first-frame 2242.33 ms`，未在应用内打开终端
  面板做整机 A/B）；
- 未在 Windows/macOS 上编译或运行验证；`build.rs` 的 `qsb`/`rcc`/RHI 头文件查找
  按 Qt 6 的版本化头文件布局与已提交 `.qsb` 回退实现。

## 7. P0-2 实施与实测记录（2026-12-20）

### 7.1 已实施：视频缩略图 raw BGRA 与 DAE1 缓存

**改动**：

- `crates/dae-core/src/fs/thumbnails/linux.rs`：
  - 新增视频 raw 管线：当视频由 `ffmpegthumbnailer` 渲染时，复用现有
    `.thumbnailer` 的 `Exec=` 参数（保留其 seek、`-f` 叠层与尺寸语义），只把输出
    改到同目录的 `.rgb` 暂存文件并追加 `-c rgb -V`；从 verbose 日志解析
    `thumb_scale ... -> w:W h:H`，校验 RGB24 字节数后转成不透明 BGRA，写入私有
    DAE1 缓存（`cache::video_key(path, bucket_edge, mtime)`）。解析或校验失败会
    回退原 PNG `.thumbnailer` 流程。
  - 当没有视频 `.thumbnailer`、走 `Producer::Ffmpeg` 时，视频改走 raw BGRA
    `ffmpeg -f rawvideo -pix_fmt bgra`：`showinfo` 的 `s:WxH` 提供尺寸，校验
    输出长度；正常视频单输出 `pipe:1`，先 `-ss 1` 取 seek 帧，只有该候选没产出
    时才再跑一次首帧回退。`media_meta` 能读出时长 ≤1.5 s 的短片时改为单进程
    双输出（seek 帧走 stdout、首帧回退写暂存文件），避免短片 seek 失败后多付
    一次冷启动；旧 PNG 实现每次都在一个进程里同时解两个候选。
  - 硬件解码路径保留为 `DAE_THUMBNAIL_HWACCEL=1` opt-in：首次使用探测
    VA-API（`vaapi=va`）再 CUDA（`cuda=cu`），命中后用
    `scale_vaapi`/`scale_cuda` 在 GPU 缩放到目标尺寸再 `hwdownload` 为 BGRA；
    硬件失败回退软件 raw。实测外部 ffmpeg 每进程的 VA-API/NVDEC 初始化代价
    高于软件 raw 的节省，因此默认关闭。
  - 子进程统一用 `run_captured` 并发清空 stdout/stderr（有界保存，避免大帧
    填满管道阻塞）并沿用 `pidfd` 超时；`cache_only` 现在真正短路为
    “只读缓存、不派生进程”；旋转由 ffmpeg 自动转置（实测 90° 元数据输出
    96×128）；10-bit 硬件滤镜失败时回退软件 raw。
- `crates/dae-core/src/fs/thumbnails.rs`、`windows.rs`、`macos.rs`：
  `Thumbnail` 增加 `bgra` 标志，仅在 Linux raw 视频路径置位；
  `cache::video_key` 在 Linux 也可用。
- `crates/dae-qt/src/icons.rs`、`cpp/icon_image.h`、`cpp/image_provider.cpp`：
  `ThumbnailImage.bgra` 透传到 `raw_image`（BGRA 时用 `QImage::Format_ARGB32`/
  `ARGB32_Premultiplied`）；provider 对 raw 结果按请求尺寸做与 PNG 路径一致的
  `KeepAspectRatio + SmoothTransformation` 缩小。

### 7.2 实测

语料：16 个不同路径（硬链接同内容）1080p H.264（1920×1080 1 s）与 16 个 4K
H.264（3840×2160 2 s，约 7.4 MB）；请求 256 px；每轮独立 `XDG_CACHE_HOME` 保证
冷缓存；`reports_system_thumbnail_pool_scaling` 的 8 线程行（3 轮中位）：

| 路径 / 语料 | 改动前 | 改动后 | 说明 |
|---|---:|---:|---|
| 默认 `ffmpegthumbnailer`，16×1080p | 142.5 ms | **130.0 ms** | 进程启动 + 解码主导；raw 跳过 PNG 写/解，墙钟约 −9%（接近噪声） |
| 默认 `ffmpegthumbnailer`，16×4K | 217.4 ms | **214.8 ms** | 同上，持平 |
| 无 `.thumbnailer` 的 ffmpeg fallback，16×1080p（1 s） | 487.6 ms（CPU 5.99 s） | **480.3 ms** | 短片走单进程双输出，墙钟持平；raw 省 PNG 编解码 |
| 无 `.thumbnailer` 的 ffmpeg fallback，16×4K（2 s） | 1925.3 ms（CPU 26.31 s） | **1674.0 ms** | 单候选 raw BGRA，墙钟 −13%；opt-in VA-API 为 2706.5 ms（CPU 5.81 s） |

改动前旧 fallback 行是重建旧 `ffmpeg_command`（一进程两路 PNG 输出）在同一语料上的
8 线程池外部测量；新行是 `reports_system_thumbnail_pool_scaling` 实测。

- 缓存命中：256×144 的 PNG `QImageReader` 解码 **0.221 ms** → DAE1 raw 拷贝
  **0.003 ms**（`qpng` 微基准，200 次平均）。
- 单文件外部 ffmpeg VA-API/NVDEC 对比（256 px，4 K 2 s）：软件 raw 326 ms，
  VA-API raw 412 ms，CUDA raw 529 ms；VA-API 的 CPU 明显更低（`-benchmark`
  30 帧 4K H.264：utime 0.064 s vs 0.797 s），但每进程初始化/GPU 串行使其
  在 8 线程池墙钟更差，故只保留 opt-in。
- 像素与旋转：`ffmpegthumbnailer -f -c png` 解码出的 RGB24 与
  `-f -c rgb -V` 逐字节一致（`h264-4k-2s.mp4`，`cmp` 通过）；ffmpeg 对带
  90° 旋转元数据的视频输出 96×128（软件与 VA-API 均验证）；10-bit HEVC
  软件 raw 与 VA-API raw 都能直出 BGRA。
- 发行包：`.deb` 的 `Recommends` 已含 `gstreamer1.0-plugins-bad`；Debian trixie
  的该包文件清单包含 `libgstva.so` 与 `libgstnvcodec.so`，所以 VA-API/NVDEC
  解码插件已被覆盖，未改打包清单。本机 Arch 将 `va` 拆在 `gst-plugin-va`、
  `nvcodec` 在 `gst-plugins-bad-libs`，两者均已安装并验证。

### 7.3 预览：硬解已自动选中，DMA-BUF 零拷贝受 Qt 后端限制

- 用独立 QML 探针（`MediaPlayer` + `VideoOutput`，Wayland，Qt 6.12.1）确认：
  GStreamer 自动插件选择在 H.264 上选中 **`nvh264dec`**（AMD iGPU 的
  `vah264dec` 经 `GST_PLUGIN_FEATURE_RANK` 禁用 `nvcodec` 时也可用）；无需改
  `MediaPreview.qml` 或设置全局 rank。3 s 4K 播放（800×450）进程 CPU：
  默认硬解 **1.748 s**，强制软件解码 **3.104 s**（`avdec_h264`），
  `vah264dec` 1.615 s；帧数 78 vs 86（解码器差异），最大帧间隔
  353 ms vs 188 ms（探针窗口含首帧等待，非播放器稳态指标）。
- **未接入 DMA-BUF 零拷贝的原因（实测 + Qt 6.12 源码）**：
  Qt GStreamer 后端把 `playbin3` 的默认 `soft-colorbalance+deinterlace`
  过滤器（`videoconvert`/`videoscale`/`videobalance`/`deinterlace`）和
  `QGstreamerVideoOutput` 的固定 `videoConvertScale`
  （`GstVideoConvertScale`，只输出系统内存）放在 decoder 与
  `QGstVideoRendererSink` 之间；`pixelAspectRatioCapsFilter` 也默认匹配
  系统内存。结果即使解码器输出 `memory:DMABuf`/`memory:GLMemory`，到达
  Qt 渲染器前也被下载到系统 NV12。`QT_GSTREAMER_OVERRIDE_VIDEO_CONVERSION_ELEMENT`
  只替换 relay sink 内部的 preprocess（在 `videoConvertScale` 之后），
  设成 `glupload ! glcolorconvert` 并设
  `QT_GSTREAMER_DISABLE_PIXEL_ASPECT_RATIO=1` 可把帧变成
  `RhiTextureHandle`/GLMemory（`Mapping textures from GL memory`），但
  4 K 3 s 播放 CPU 1.783 s（无收益），还破坏非 1:1 PAR 显示；因此未在
  应用里设置这两个环境变量。真正的零拷贝需要自定义 GStreamer pipeline +
  `QVideoSink`/原生纹理导入（或 Qt FFmpeg 后端），会绕开
  `QMediaPlayer` 的时长/seek/状态语义，留待后续专项。
- 进程内解码深路径也未在本轮落地：原型 GStreamer 进程内多线程池
  16×1080p/16×4K 为 667/824 ms（低于或接近外部 ffmpeg fallback，但远慢于
  默认 `ffmpegthumbnailer` 的 142/217 ms，且首条 pipeline 有 ~500 ms
  设备初始化）；libav 进程内绑定会给构建/发行包增加硬依赖，需要单独决策。

### 7.4 验证

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::thumbnails` | 34 passed / 3 ignored（含新增 raw/pair 命令、维度解析、RGB→BGRA、cache-only 单测） |
| `cargo test -p dae-core --lib -- --ignored --nocapture an_end_to_end_video_thumbnail_is_a_cache_path`（默认 `ffmpegthumbnailer`、`XDG_DATA_DIRS` 无 `.thumbnailer`、`DAE_THUMBNAIL_HWACCEL=1` 三种） | 通过：cache-only miss 不派生进程，首次 raw 帧写 DAE1，第二次与 cache-only 命中同字节；无 `.thumbnailer` 时走 ffmpeg raw；硬件 opt-in 通过 |
| `cargo check -p dae-qt` | 通过（C++ provider/raw_image 改动随 bridge 编译） |
| `XDG_CACHE_HOME=... DAE_THUMB_BENCH=... cargo test -p dae-core --lib --release -- --ignored --nocapture reports_system_thumbnail_pool_scaling` | 见 §7.2 |
| 独立 QML 探针（Wayland） | 确认 `nvh264dec`/`vah264dec` 选择与 CPU A/B；无 Qt 警告/崩溃 |

## 8. P0-3 实测与实施记录（2026-12-20）

### 8.1 `io_uring` 批量 `statx`：裸机实测否决，不接入

在裸机（Ryzen 9 7940H，16 线程，内核 `7.3.9-2-cachyos`，btrfs）上用
liburing 2.15 写独立 C harness，固定同一批目录名与同一请求
（`AT_SYMLINK_NOFOLLOW | AT_STATX_SYNC_AS_STAT`、`STATX_BASIC_STATS |
STATX_BTIME`），比较现有 `statx(dirfd, name)` 的 pthread 并行与
`IORING_OP_STATX`（队列深度 64/256/1024/4096、`IOSQE_ASYNC`、每线程独立环、
单环多线程），抄表：

| 语料 | 做法 | 墙钟 | 进程 CPU |
|---|---|---:|---:|
| 35,803 条 | 16 线程 `statx` | **4.15 ms** | **53.7 ms** |
| 35,803 条 | 16 线程 × 独立 `io_uring`（深度 256） | 5.46 ms | 63–66 ms |
| 35,803 条 | 单环 `io_uring`（深度 4096，`IOSQE_ASYNC`） | 18.74 ms | 78.3 ms |
| 120,000 条 | 12 线程 `statx` | **14.08 ms** | — |
| 120,000 条 | 16 线程 × 独立 `io_uring`（深度 256） | 15.44 ms | — |

tmpfs 上结论相同（35,803 条：16 线程 `statx` 3.48 ms，`io_uring` 4.93 ms）。
`io_uring` 每条目仍要 SQE/CQE 与内核工作队列开销；现有落地方案已经把 `statx`
摊到 rayon 的 16 线程，批量提交没有可省的提交/唤醒，反而多花 CPU。因此
**不把 `io_uring` 接入 `LinuxDirectoryEntries`、`directory_size.rs` 或索引
crawl**，也不新增依赖；`DT_UNKNOWN` 仍走既有 rayon `statx` 回退。
`IORING_OP_GETDENTS` 不在本机 linux/io_uring.h 与 liburing 2.15 的公开 UAPI 中，
且 120,000 条目只需约几十次 128 KiB `getdents64`，本来也不是瓶颈。

### 8.2 已实施：懒元数据（Linux 本地流式列举，默认关闭，设置页或 `DAE_LAZY_METADATA=1` opt-in）

- **core**
  - `crates/dae-core/src/fs/entry_codec.rs`：`ListingRow` 新增
    `metadata_loaded` / `metadata_token`；新增紧凑的 `RowMetadata`（按 token
    回填，不重复分配名字）。
  - `crates/dae-core/src/fs/local/linux_directory.rs`：
    - `LinuxDirectoryEntries::enable_lazy()` 启动 `dae-list-metadata` 工作线程；
      主 walk 用 `d_type` 直接建 `ListingRow`（name/kind/hidden，size/日期/权限
      留空），并把待补名字打包成连续的 NUL 分隔缓冲交给工作线程；
    - 工作线程按批用 rayon `statx`（符号链接再跟随一次判定 `broken_link`），
      只产出 `RowMetadata`；token 由主 walk 按条目递增分配；
    - `DT_UNKNOWN` 条目仍在主 walk 内 eager `statx`（它本来就需要先知道 kind）；
    - 新增 `drain_metadata` / `close_metadata` / `next_metadata_blocking`，
      worker 不能启动时 `enable_lazy` 返回 false，整条 walk 保持 eager。
  - `crates/dae-core/src/fs/local/directory.rs`：`open_canonical_listing_with(...,
    lazy_metadata)` 让 head（512 条）保持 eager，只对后续流式 remainder 开启懒
    元数据；`DirectoryListingCursor` 透传 metadata 批次。
  - `crates/dae-core/src/fs/listing.rs`：`BatchTarget::deliver_metadata`（默认
    空实现）、`MetadataBatch { stream_id, rows, done }`；reader 先发完所有行
    （最后一行的 `done=true` 立即发出，模型可以马上排序/显示完成态），随后把
    工作线程产出的 metadata 批次按顺序发出，最后发一个空 `done=true` 标记；
    行消息总在对应 metadata 之前，worker/线程启动失败也会发 done 标记解除
    模型的 pending 状态。
- **Qt 模型**（`crates/dae-qt/src/model.rs`）
  - `StoredRow` 增加 `metadata_loaded` / `metadata_token`；模型维护仅在 fill
    期间存在的 `metadata_index: HashMap<token, row_position>`，按 token 回填
    `size / modified_at / created_at / created_fallback / read_only /
    executable / broken_link`，保留 selection/tags/group，并用 `dataChanged`
    刷新；已由 watcher 补丁更新过的行（`metadata_loaded=true`）不会被迟到的
    stat 覆盖。
  - 待补文件的大小在 `ROLE_SIZE` 显示 `—`（不再误报 `0 B`）；未补完的符号
    链接先跳过 `schedule_link_checks`，由工作线程的 `broken_link` 答案负责。
  - 懒模式默认关闭；设置页「文件列表 → 懒加载元数据」写入
    `explorer-qt.ini` 的 `lazyMetadata=true/false`（默认 false），环境变量
    `DAE_LAZY_METADATA=1` 仍作为测试/强制覆盖。模型每次加载目录时读取配置，
    因此修改后对之后打开的目录生效，无需重启。且仅在 Linux 本地、非远程、非刷新、
    非 flattened/tree/compare、`filter == RowFilter::default()`、instant filter
    为空、当前排序键及分组不依赖 size/modified/created 时启用；否则走原 eager
    路径。实测完整 `streamed` 仅快 1.7–2.0% 而进程 CPU 多 18–22%，因此默认保持
    eager，等名称排序瓶颈优化后再评估是否改为默认。
  - fill 期间若用户改排序/分组、改过滤器或输入 instant filter，模型触发 reload
    （reload 按新状态选择 eager 或再次 lazy），避免对空元数据排序；watcher
    补丁/行列变换会失效 `metadata_index`；fill 的最终 `done` 清除 pending 并
    重新发布 counts（newest modified 等）。
  - 可见行为变化：对符合条件的本地大量目录，行先出现，大小/日期/只读/可执行/
    断链列在随后的后台 `statx` fill 中补齐（通常几十 ms 内）；这是 P0-3 文档
    里预期的可见行为变化。

### 8.3 实测

语料：`/home/melaine/dae-listing-bench/{big,huge}`（35,803 / 120,000 条，btrfs
`compress=zstd:1`，本机预热的 page cache），`cargo test -p dae-core --lib
--release -- --ignored --nocapture reports_where_a_large_listing_spends_its_time`
取 7 次中位（同一次构建内 A/B；cargo test 二进制使用系统堆，绝对值与第 4 轮
文档的 10.40 / 50.71 ms 不可直接相减，原因是堆与卷状态不同）：

| 指标 | 35,803 eager | 35,803 lazy | 120,000 eager | 120,000 lazy |
|---|---:|---:|---:|---:|
| `linux rows`（建行） | 13.31 ms | **10.37 ms（−22%）** | 41.54 ms | **30.65 ms（−26%）** |
| 行全部出货后等待 fill | — | 0.05 ms | — | 0.07 ms |
| `streamed`（head+加倍批+每批排序） | 34.83 ms | **34.25 ms（−1.7%）** | 101.93 ms | **99.93 ms（−2.0%）** |
| 进程 CPU（行+metadata worker） | 98.46 ms | 120.16 ms（+22%） | 312.90 ms | 369.11 ms（+18%） |

- 行出货（`linux lazy rows`）把 `statx` 从建行关键路径移走并和主 walk 重叠：
  35,803/120,000 条分别快 22%/26%，fill 只剩 0.05–0.07 ms 等待。
- `streamed` 完整时间收益小得多，因为每批的 `name_order` 排序占了约 60 ms
  （120,000 条：`linux rows` 41.54 vs `streamed` 101.93），且后台 `statx` 与
  排序/分配竞争 CPU 与分配器；进程 CPU 反而多 18–22%（两趟 rayon 调度加
  metadata 结构体写入）。这是延迟优先的权衡：首批行更早可用，完整 listing 的
  墙钟小幅改善，CPU 上升。由于完整 listing 收益仅 1.7–2.0% 而 CPU 成本明显，
  该模式默认关闭，需在设置页「文件列表 → 懒加载元数据」开启（或显式设置
  `DAE_LAZY_METADATA=1`）才启用。
- 未减少 `statx` 总次数（每条仍一次，符号链接多一次跟随）；变化是把它们移到
  工作线程并与行构建重叠。`head` 512 条保持 eager，因此首屏延迟不变（512 条
  的 statx 在 16 线程下成本很小，而 head 走 `DirectoryEntry` 不带 pending
  标记）。

### 8.4 验证

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::local::directory::tests` | 12 passed / 2 ignored；新增 `the_lazy_linux_walk_metadata_matches_the_eager_rows`：49 条 fixture（目录/文件/隐藏/只读/可执行/悬空符号链接）合并 fill 后与 eager 行逐字段相等 |
| `cargo test -p dae-core --lib fs::listing::tests` | 5 passed；新增 `a_lazy_stream_reports_done_before_the_metadata_fill_lands`：40 条 fixture，5 条 head 后 35 条按行先出、metadata 按 token 后到、最终 done 标记 |
| `cargo test -p dae-core --lib fs::entry_codec::tests` | 25 passed / 2 ignored |
| `cargo test -p dae-qt --lib` | 313 passed / 10 ignored；新增 `lazy_metadata_round_trips_through_the_document`、`lazy_metadata_is_opt_in_via_exactly_one`、`lazy_metadata_gate_is_opt_in_and_default_view_only` 与 `lazy_metadata_updates_fill_pending_rows_and_ignore_loaded_ones` |
| `cargo check -p dae-qt --lib`、`cargo build -p dae-app` | 通过 |
| `XDG_*` 隔离启动 `target/debug/dae /home/melaine/dae-listing-bench/big`（`DAE_LOG=info`，8 s） | 窗口保持运行，无 panic/崩溃；环境无截图工具，未做截图逐像素核对 |

## 9. P1 实施与实测记录（2026-12-20）

### 9.1 P1-1 DAE1 mmap 零拷贝与预乘缩放

**改动**：

- [`crates/dae-core/src/fs/thumbnails/cache.rs`](../../crates/dae-core/src/fs/thumbnails/cache.rs)、
  [`thumbnails.rs`](../../crates/dae-core/src/fs/thumbnails.rs)：抽出 `entry_path()`，
  新增 `cached_image_path()` 让调用方拿到与 `read_entry`/`write_entry` 完全一致的
  `.rgba` 路径；键仍由 path/边长/mtime/size/decoder version 的 MD5 决定。
- [`crates/dae-qt/src/icons.rs`](../../crates/dae-qt/src/icons.rs)：桥接
  `dae_qt_cached_image_path`；新增 `reports_mapped_thumbnail_cache_hit` 忽略测试
  （`dae_qt_benchmark_thumbnail_cache_rs` 对比 mmap 与 Rust 读取的像素/耗时，并验证
  截断、坏 magic、mtime 变化都回退为 miss）。
- [`crates/dae-qt/cpp/image_provider.cpp`](../../crates/dae-qt/cpp/image_provider.cpp)：
  - `loadMappedCachedThumbnail()` 打开缓存文件，校验 20 字节 DAE1 头（magic、
    width/height ≤ 8192、stride == width×4、flags 仅 bit 0/1、文件长度精确等于
    头 + stride×height），`QFile::map(0, size)` 后用带 cleanup 回调的 `QImage`
    包住 `base + 20`；cleanup 结构持有 `QFile` 并在最后一个 QImage 副本销毁时
    `unmap`。映射几何/权限失败或内容损坏时回退原 Rust 读取路径
    （`loadCachedThumbnailCopy`）。
  - `scaleThumbnail()` 统一所有缩放点（PNG/JPEG/系统缩略图/远程）：超过目标尺寸
    时先 `convertToFormat(QImage::Format_ARGB32_Premultiplied)` 再
    `scaled(..., SmoothTransformation)`，避免 Qt 对 straight-alpha 图像每次缩放
    先转预乘再转回；缓存与场景图本来就消费预乘像素。
  - [`jpeg_thumbnail.cpp`](../../crates/dae-qt/cpp/jpeg_thumbnail.cpp) 的 EXIF
    缩略图缩放同样先转预乘。
- 未新增依赖：评估了 `fast_image_resize` 一类 SIMD 缩放库，但 Qt 自身的
  premultiplied 平滑缩放在本机已经很快（见下），为缩放新增跨语言依赖/缓存版本
  迁移不划算；网格缩略图不做 GPU 全图上传（带宽比 CPU 缩放更差）的结论保持。

**实测**（本机 Ryzen 9 7940H，release，QT 6.12.1）：

| 项目 | 改动前/直通 | 改动后 | 变化 |
|---|---:|---:|---:|
| 256×256 DAE1 命中单张（`reports_mapped_thumbnail_cache_hit`，200 轮中位） | 0.0597 ms（Rust 读 + 整图 copy） | **0.0229 ms**（mmap 包装） | **2.6×** |
| 1024×1024 RGBA8888 → 256×256 `SmoothTransformation`（独立 C++/Qt 微基准） | 0.613 ms | **0.188 ms**（convert 0.097 + scale 0.12；若已是预乘直接 scale 0.121 ms） | **3.3×** |
| 8×1024² PNG 目录 `reports_png_thumbnail_decode_cost`（release，Qt reader vs Rust PNG） | Qt 58.43 ms | **native 50.15 ms** | −14.2%，`pixel_mismatches=0` |

- 像素：`reports_png_thumbnail_decode_cost` 对 8 张 PNG（含半透明 alpha）断言
  `pixel_mismatches=0`；独立微基准把 straight 直缩输出与预乘路径输出都转
  `ARGB32` 后逐字节相等。缓存版本保持 `image-v1`：新条目以 `premultiplied+bgra`
  标志存盘，旧条目的 straight 编码仍可读且显示等价。
- `reports_mapped_thumbnail_cache_hit`（release）输出
  `mapped_loaded=1 rust_loaded=1 pixel_mismatches=0`，随后把同一缓存文件截断、
  改坏 magic、改 mtime 后都得到 `mapped_loaded=0 rust_loaded=0`（无崩溃）。
- 未做：没有生成 1,200 张图片的网格滚动整机 A/B（环境无截图/输入自动化工具，
  且缓存镜像已由上述单张/像素/损坏测试覆盖）；网格滚动收益应按 2.6× 命中路径与
  3.3× 缩放路径在真实图片目录复测。

### 9.2 P1-2 复核：`Glass.qml` 已是死代码，原生窗口模糊才是实际路径

**结论**：本项提出的 `Glass.qml` 模糊路径在当前产品中**不会被实例化**，因此优化
它没有任何用户可见效果；本轮原计划在此项下的实现已全部撤销（`qml/Glass.qml`
恢复原状，新增的 `glass.frag`/`glass_blur.frag` 与 `.qsb` 已删除，`apps/dae/build.rs`
对应资源条目已移除）。

**核实**：

- `grep` 全仓 QML 没有任何 `Glass { ... }` 实例；`qml/Menu.qml`、`ToolTip.qml`、
  `Dialog.qml` 等浮层在 `28aef27`/`e1a1b4e` 后已统一迁到顶层
  [`qml/BackdropWindow.qml`](../../qml/BackdropWindow.qml)。`Glass.qml` 仍留在
  `apps/dae/build.rs` 的 QML 资源列表里，但从未被加载。
- 实际模糊请求走 `BackdropWindow.qml::syncBackdrop()` →
  `Shell.applyBackdropTone()` → [`crates/dae-qt/cpp/window.h`](../../crates/dae-qt/cpp/window.h)
  的 `dae_qt_apply_popup_backdrop_tone()`：
  - Wayland：`ext-background-effect-v1` 的 `set_blur_region`，由合成器在窗口表面
    背后做模糊（并支持圆角 plate 区域与 `popupShadowMargin` 内缩）；
  - Windows：DWM Acrylic（`SetWindowCompositionAttribute`）或 DWM blur behind；
  - macOS：原生 `NSVisualEffectView` 物化；不可用时
    `BackdropWindow` 回退纯色 `solidFallback`。
  `Theme.glassEnabled` 仍被 `BackdropWindow.blurRequested` 和 `Menu.qml` 的
  `onGlassEnabledChanged` 使用，控制是否请求原生模糊；`Theme.glassTint` 仍作为
  浮层 veil 使用。
- 之前用独立 QML harness 把旧/新 `Glass.qml` 单独渲染出的 CPU/截图数据只能证明
  那个未使用组件自身 shader 的行为，**不能代表应用路径**，不再作为 P1-2 的收益
  依据。若未来确实要恢复窗口内浮层模糊（例如嵌入式 overlay 不走顶层窗口），再按
  §3 的方案重新设计；当前原生路径已由合成器处理，不需要窗口内重复模糊。
- 未改动遗留的 `qml/Glass.qml`/`Theme.glassEdge`/`Theme.glassHighlight`/
  `daeGlassScene` 标记（它们仍是无调用点的历史死代码，删除属于独立清理，避免在
  本轮性能任务中顺手删除未请求的 UI 代码）。

### 9.3 P1-3 Qt 侧分配器与编译目标

**改动**：

- [`apps/dae/Cargo.toml`](../../apps/dae/Cargo.toml)：Unix 目标启用
  `mimalloc = { version = "0.1", default-features = false, features = ["override"] }`，
  Windows 保持原配置（prebuilt Qt DLL 从 `ucrtbase.dll` 导入 `malloc`，静态库
  override 触达不到，只受益于 Rust 的 `#[global_allocator]`）。`override` 同时
  导出 `malloc/free/calloc/realloc`，Qt/QML 与 C++ bridge 现在和 Rust 共用一个
  mimalloc 堆；`nm -D target/release/dae` 确认 `T malloc/free/calloc/realloc`。
- [`crates/dae-qt/build.rs`](../../crates/dae-qt/build.rs)、
  [`apps/dae/build.rs`](../../apps/dae/build.rs)：新增 `DAE_TARGET_CPU` 环境变量
  （opt-in，`-march=<cpu>`/`-mtune=<cpu>` 仅对 GCC/Clang；MSVC 忽略并 warning），
  与 `RUSTFLAGS="-C target-cpu=<cpu>"` 配合用于本机/发行包实验；默认构建仍为通用
  x86-64 ABI。
- `apps/dae/src/main.rs` 注释更新：说明 Unix 上 override 覆盖范围与 Windows 的
  限制。

**实测**（release，`DAE_QML_AOT=1`，同一二进制/同一隔离 `XDG_*` 环境交替运行，
每项 5 次中位数；目录为 `/home/melaine/dae-listing-bench/huge` 120,000 条，
另测 100 条小目录）：

| 条件（同批交替） | `first-frame` | `qml-first-list` | 进程 CPU | 峰值 RSS |
|---|---:|---:|---:|---:|
| 基线（Rust mimalloc + glibc，通用 ABI） | 815.2 ms | 882.9 ms | 1.49 s | 538 MB |
| `LD_PRELOAD=libmimalloc.so`（基线二进制） | 801.6 ms | 865.5 ms | 1.49 s | 652 MB（+21%） |
| **Unix `override`（本次实现）** | **772.7 ms** | **832.1 ms** | **1.46 s** | 617 MB（+15%） |

- 第二组交替测量（基线 / override / `target-cpu=native`，各 5 次）：基线
  `first-frame` 770.2 ms / 首列表 829.3 ms / CPU 1.41 s / RSS 515 MB；override
  **723.7 / 781.9 ms（−6.0% / −5.7%）/ 1.38 s（−2.1%）** / RSS 612 MB（+19%）；
  `target-cpu=native` 761.9 / 813.1 ms / 1.44 s / RSS 618 MB。
- 第三组 7 次交替测量同样方向：override 首列表 854.6 ms vs 基线 915.5 ms
  （−6.7%），CPU 1.50 vs 1.58 s（−4.9%），RSS 621 vs 546 MB（+13.8%）。
  100 条小目录上 override `first-frame` 612 vs 666 ms、首列表 664 vs 730 ms
  （−8~9%）、CPU 0.66 vs 0.72 s（−8%），RSS 509 vs 395 MB（+29%）。
- `LD_PRELOAD` 只覆盖 C++/Qt 的 libc malloc，与 Rust 的静态 mimalloc 形成两个堆：
  CPU 没有稳定收益（1.49 vs 1.49 s），RSS 多 21%，因此不作为最终方案；它的符号
  兼容性（Qt 平台/图像插件正常加载、启动无崩溃）已验证。
- 调参观察：`MIMALLOC_PURGE_DELAY=0`+`MIMALLOC_ARENA_EAGER_COMMIT=0` 可把 100 条
  小目录 RSS 压到 402 MB（接近基线 395 MB），但首列表收益从 −9% 收窄到 −5%；
  默认保持 mimalloc 默认值以换取启动/列表延迟，RSS 代价记录在此。
- `target-cpu=native`：`objdump -d` 中 `vpermd/vfmadd/vzeroupper` 计数从 391 →
  70,793，确认 Rust 与 C++ bridge 都吃到 AVX-512/FMA；但交替实测没有墙钟/CPU
  收益（首列表 813 vs override 782 ms，CPU 1.44 vs 1.38 s，RSS +20%），因此不把
  `x86-64-v3` 设为发行默认（不抬高最低 CPU 要求），只保留 `DAE_TARGET_CPU`
  opt-in。
- 未做：应用内滚动整机 CPU（无输入自动化工具）；启动/列举/排序/QML 创建（首帧与
  首列表 mark）已由上述同机交替测量覆盖。

**验证汇总**：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::thumbnails -- --test-threads=1` | 34 passed / 3 ignored |
| `cargo test -p dae-qt --lib` | 313 passed / 11 ignored |
| `XDG_CACHE_HOME=... cargo test -p dae-qt --lib --release -- --ignored --nocapture reports_mapped_thumbnail_cache_hit` | 1 passed；输出见 §9.1 |
| `DAE_PNG_THUMB_BENCH=... cargo test -p dae-qt --lib --release -- --ignored --nocapture reports_png_thumbnail_decode_cost` | 1 passed；`pixel_mismatches=0` |
| `DAE_QML_LINT=1 DAE_QML_TYPEC=1 cargo check -p dae-app` | 通过 |
| `DAE_QML_AOT=1 cargo build --release -p dae-app` | 通过（P1-2 撤销后 QML 资源恢复为仅 `shimmer.frag.qsb`） |
| 全仓 `grep Glass` / `BackdropWindow` 核实 | 见 §9.2：`Glass.qml` 无调用点，原生 `BackdropWindow` 模糊路径为实际实现 |
| release 二进制隔离 `XDG_*` 启动（120,000/100 条目录） | 无 panic/崩溃；override 的 `malloc/free` 符号导出已确认 |

## 10. P2 低优先级实施与实测记录（2026-12-20）

### 10.1 `m3_items.cpp`：复用场景图节点、几何与 material

**改动**：

- [`crates/dae-qt/cpp/m3_items.cpp`](../../crates/dae-qt/cpp/m3_items.cpp)：
  `nodeFromMesh` 改为 `updateMeshNode(oldNode, mesh)`，在上一帧的
  `QSGGeometryNode`、`QSGGeometry`、`QSGVertexColorMaterial` 上原地更新；只在
  顶点/索引数量变化时 `allocate()`，每次写入后调用
  `markVertexDataDirty()` / `markIndexDataDirty()` / `markDirty(DirtyGeometry)`。
  `M3ProgressItem`、`M3LoaderItem`、`ChromeTabShape`、`InkRippleItem`、
  `ChromeSpinnerItem` 共用该路径；空网格或不可见时仍删除旧节点并返回 `nullptr`。

**实测与验证**：

- 独立 Qt 6.12 offscreen harness 对 Progress/Loader/ChromeSpinner/ChromeTabShape
  连续 1,000 帧调用 `updatePaintNode`：旧实现每帧新建 node/geometry/material，
  共 12,000 次堆分配；新实现 0 次，节点、几何、material 指针保持不变
  （另验证 `InkRippleItem::burst` 后的节点复用）。
- 离线 QQuickView 静态组合渲染（400×240，RGBA8888，含 wavy progress、loader、
  带描边 tab、静态 spinner）：新旧实现输出均为 384,000 字节，SHA-256 同为
  `63b0c763e3ddcb850e55e2bdde3e8770e4647a7488d414af0a11d60f784173dd`，
  逐字节一致。
- `cargo build -p dae-qt` 通过。

### 10.2 `inotify` 自适应合并窗口

**改动**：

- [`crates/dae-core/src/fs/local/linux_watch.rs`](../../crates/dae-core/src/fs/local/linux_watch.rs)：
  固定 75 ms `COALESCE_WINDOW` 改为 `FIRST_EVENT_DELAY = 16 ms` 与
  `MAX_COALESCE_WINDOW = 75 ms`。`PendingChange` 记录首次事件时间 `opened_at`：
  首事件在 16 ms 后触发；后续事件把截止时间推到 `min(now + 16 ms, opened_at + 75 ms)`，
  截止时间变化时唤醒 coalescer；`take()` 同时清空 `deadline` 与 `opened_at`。
  单事件延迟降低，持续写入仍按原 75 ms 上限批量合并，所有名字仍进同一补丁。
- 新增纯状态单测 `adaptive_window_flushes_lone_events_early_and_caps_bursts`
  覆盖首事件、延展、75 ms 封顶后不再延后与下一轮重置。

**实测**（release，`a_step1_event_latency_benchmark`，16 视图 × 100 次写入）：

| 版本 | median | p95 | max |
|---|---:|---:|---:|
| 固定 75 ms 窗口（基线） | 75,437 µs | 75,924 µs | 76,271 µs |
| **自适应窗口（本次）** | **16,367 µs** | **16,896 µs** | **17,186 µs** |

中位延迟 −78.3%（约 4.6× 降低）；突发合并与多订阅者事件测试保持通过。

### 10.3 实测后未接入与按条件未动的项

- **`statmount` / `listmount`（未接入）**：在当前内核 `7.3.9-2-cachyos`（38 个
  挂载点）上实现并验证了字段映射（临时 parity 测试与 `/proc/self/mountinfo`
  逐项相等），但同一 release 构建 11 次中位：
  `/proc/self/mountinfo` 读取 + 解析 **139 µs**，`listmount` + 逐挂载点
  `statmount`（含字符串拼装）**195.6 µs**（裸 syscall 循环 151–177 µs/轮）。
  每个挂载点一次 `statmount` 的 syscall 成本高于一次 proc 读取 + 用户态解析，
  当前 0.154 ms 量级下没有收益；已回退实现，保留 `/proc/self/mountinfo` 路径。
- **`fallocate(FALLOC_FL_KEEP_SIZE)` 预分配（未接入）**：在 dense 复制路径
  强制走 `copy_file_range` 回退，256 MiB 交替 6 次中位：
  btrfs（`/home`）无预分配 **16.59 ms** vs 预分配 19.29 ms（+16%）；
  tmpfs（`/tmp`）无预分配 **102.2 ms** vs 预分配 111.7 ms（+9%）。
  预分配多一次系统调用/预留开销，内核 `copy_file_range` 已自行管理分配；
  已回退实现，不保留测试开关。
- **文件列表 QRhi 行渲染器**：维持原结论（12 万行 work p95 1.60–1.66 ms），
  没有新的高 DPR/4K profiling 证据显示节点构建超预算，本轮不动。
- **`IORING_OP_GETXATTR` 批量读取**：没有 profiling 显示可见行标签的 `getxattr`
  成本突出，且已有标签缓存与补丁路径；按“先量再动”原则本轮不动。

**验证汇总**：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::local::linux_watch -- --test-threads=1`（debug） | 9 passed / 1 ignored（含自适应窗口单测） |
| `cargo build -p dae-core --tests` / `cargo test -p dae-core --lib --release --no-run` | 通过（仅既有 `search_index.rs` warning） |
| release `a_step1_event_latency_benchmark --ignored --nocapture` | 见 §10.2，16,367 µs 中位 |
| `cargo build -p dae-qt` | 通过（C++ bridge 随 `dae-qt` 编译） |
| 独立 Qt offscreen harness（节点复用 + 像素对比） | 分配 12,000 → 0；渲染输出逐字节一致，见 §10.1 |
