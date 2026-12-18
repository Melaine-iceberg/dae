# Windows 视频缩略图：D3D11 硬解 + 本地缓存 + 异步双线程

> **日期：2026-12-15 · 基线：`704a759` · 状态：已实施并验证（Windows 本机）；2026-12-18 补 HEVC/AV1 硬解 profile 探测（§2/§5）**
> Windows 视频缩略图之前全部走 Shell `IShellItemImageFactory`：首次生成 1080p 约 82 ms、4K 约 155 ms，且由 Qt 单个图像线程串行执行；进入视频目录要等 30 张缩略图约 4.6 s。现在 H.264/AVC（≤4096 px、无旋转）以及 D3D11 硬解 profile 可用的 HEVC/AV1（≤4096 px、无旋转）走进程内 D3D11 硬解 `IMFSourceReader`，结果落到 `%LOCALAPPDATA%\com.melaine.dae\thumbnail-cache`，provider 改成 2 线程异步 worker；30 个 4K 视频冷生成 **1704 ms（CPU 1203 ms）**，1080p **569 ms（CPU 766 ms）**，缓存命中 **0.05–0.14 ms**。其余编码/分辨率/旋转视频、无硬解机器仍回退 Shell 原路径。

---

## 1. 基线

Windows 的 `crates/dae-core/src/fs/thumbnails.rs` 的 Windows backend 调 `shell_image_bitmap(ShellImage::Thumbnail)`，即 `IShellItemImageFactory::GetImage(SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT)`。`image_provider.cpp` 的 `qtImageReaderClaims()` 已跳过视频的 `QImageReader` 探测，但 provider 仍运行在单个 Qt 图像读取线程上，所以冷视频串行。

本机实测（`IMFSourceReader`/Shell 独立基准，页缓存热态）：

| 输入 | Shell 冷生成 | Shell 进程外 CPU | 备注 |
|---|---:|---:|---|
| 1080p 3 s H.264（合成） | 82–90 ms | 172–297 ms | 15 张可见缩略图约 1.2–1.4 s |
| 4K 3 s H.264（合成） | 152–160 ms | 234–359 ms | 30 张约 4.6 s |
| 4500×3000 4 s H.264（Windows OOBE） | 293–430 ms | — | 超出硬解 4096 上限 |

同一路径第二次请求走 Shell 缓存：进程内约 0.76 ms，跨进程 4–5 ms。

另外实测过两条**否决**路线：

- 直接用软件 Media Foundation（不设 `MF_SOURCE_READER_D3D_MANAGER`）：单张 4K 首帧约 80–100 ms wall，但 CPU 约 **500–600 ms**（解码器内部多线程），30 张 4K 的 app 冷生成烧掉 **49–50 s CPU**；4500×3000 更是 1.5 s CPU/张。1800 行代码的“省 shell”换来的只是把 CPU 从 shell 进程搬进进程内，不提交。
- Shell 多线程并行：4 个 4K 冷生成并发只从 620 ms 降到 541 ms（~1.15×），shell 缩略图代理内部基本串行，单靠异步化收益很小。

## 2. 实现

- `crates/dae-core/src/fs/thumbnails/windows.rs`（替换 `thumbnails.rs` 里的内联 Windows backend）：
  - 顺序：私有磁盘缓存 → `SIIGBF_INCACHEONLY` 查 Shell 已有缓存（Explorer 已生成过就直接用，miss 0.1–1 ms）→ 视频走硬解 MF → 其余/失败回退 Shell `GetImage`。
  - 硬解：每 worker 线程 lazily 创建 `ID3D11Device`（`D3D11_CREATE_DEVICE_VIDEO_SUPPORT` + `SetMultithreadProtected`）和 `IMFDXGIDeviceManager`，通过 `MF_SOURCE_READER_D3D_MANAGER` + `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` 交给 `IMFSourceReader`；输出 `MFVideoFormat_RGB32` 直接按目标框缩放（保持宽高比，向上取整），BGRA→RGBA 并把 X 字节写成 255（硬解输出来的是 0，不写则 `QImage::Format_RGBA8888` 全透明）。
  - 路由 `MFVideoFormat_H264`（双边 ≤ 4096 px、`MF_MT_VIDEO_ROTATION == 0`）；HEVC（`MFVideoFormat_HEVC`/`HEVC_ES`）与 AV1 仅当 D3D11 `ID3D11VideoDevice` 报告对应硬解 profile（HEVC Main/Main10、AV1 Profile0/1/2）且双边 ≤ 4096 px 时进入 MF，旋转视频、超 4K、VP9 或无对应硬解 profile 的编码回退 Shell，避免 MF 静默落到高 CPU 的软件解码。
  - 磁盘缓存：`%LOCALAPPDATA%\com.melaine.dae\thumbnail-cache\<md5(path|size|mtime)>.rgba`，20 字节头（`DAE1` + width/height/stride/flags）+ 原始 RGBA；先写同目录临时文件再 rename；读取时校验头和长度，损坏/截断/宽度异常直接当 miss。缓存键使用调用方已经拿到的 mtime，不新增 stat。
  - `crates/dae-core/Cargo.toml` 增加 `Win32_Graphics_Direct3D` / `Direct3D11` / `Dxgi` / `Dxgi_Common` / `Win32_Media_MediaFoundation` features。
- `crates/dae-qt/cpp/image_provider.cpp/.h`：
  - `ThumbnailImageProvider` 从 `QQuickImageProvider` 改为 `QQuickAsyncImageProvider`；缓存与 `QThreadPool` 放进 `ThumbnailStore`（shared_ptr，响应也持有，provider 析构不影响在途任务）。
  - worker 数 **2**：硬解 MF 在 1/2/4 线程下 1080p 为 30.3/23.6/30.3 ms per video、4K 为 68.7/59.0/57.9 ms；软件解码时 8 并发会慢一倍。2 线程有收益且不把 GPU/CPU 打满。
  - `cancel()` 置原子标记，排队中的过期请求直接跳过解码后 `emit finished()`；`requestImageResponse` 立即返回、解码在 worker 完成，QML 网格填入不再被单线程卡住。
  - 返回空图时 `errorString()` 非空、`textureFactory()` 返回 `nullptr`，QML 仍显示类型 glyph（坏视频/不支持格式路径有冒烟验证）。

## 3. 实测

机器：Ryzen 9 7940H / 16 线程 / Windows 11 / NVIDIA 独显；合成 1080p/4K 3 s H.264 来自 Media Foundation SinkWriter。

硬解 vs Shell（热页缓存，重复调用/首帧）：

| 输入 | Shell 冷 | 硬解 MF 稳态 | 硬解 CPU |
|---|---:|---:|---:|
| 1080p | 82–90 ms | **~10 ms** | 15–47 ms |
| 4K | 152–160 ms | **15–19 ms** | 31–47 ms |
| 4500×3000 | 293–430 ms | 不路由（回退 Shell） | — |

应用内冷生成（release，隔离 APPDATA/LOCALAPPDATA，1180×780 网格，30 个独立路径视频，切网格到 30 个缓存文件全部落盘）：

| 语料 | 全部缩略图就绪 | 应用进程 CPU | 剔除软件 MF 对照 |
|---|---:|---:|---:|
| 30 × 1080p | **569 ms** | 766 ms | — |
| 30 × 4K | **1704 ms** | 1203 ms | 旧软件 MF：4.7 s / 49–50 s CPU（否决） |
| Shell 基线（推算/调试日志） | 30 × 4K ≈ 4.6 s；12 × 4K 实测串行 2018 ms | shell 代理在进程外，系统 CPU 234–359 ms/张 | — |

缓存命中（同路径再次请求）：**0.05–0.14 ms**（磁盘读 117 KB RGBA + 头校验），对比 Shell 缓存 0.76 ms（进程内）/4–5 ms（跨进程）。

## 4. 验证

- `cargo test -p dae-core --lib fs::thumbnails`：**21 passed / 0 failed**（新增 Windows 缓存往返/失效/损坏、尺寸与扩展名分类测试）。
- 独立硬解验证（临时 harness，已删除）：color.mp4 四象限输出 RGBA 精确 (254,0,1,255)/(0,255,1,255)/(0,0,253,255)/(255,254,255,255)；`quad_rot90.mp4` 回退 Shell 得 128×228；4500×3000 不进硬解；30 个独立 4K 路径缓存文件全部生成。
- `cargo test -p dae-qt --lib`：**291 passed / 0 failed / 3 ignored**。
- `cargo build --release -p dae-app` 通过；release 网格截图：视频目录四象限缩略图正常显示、`broken.mp4` 显示 glyph 不崩溃、`jpg-only` 图片网格缩略图正常；日志无新增 error（仅既有 DirectWrite 字体告警）。
- 测试中 `LazyLock` 用于 `MFStartup` 一次性初始化；COM 按线程 `CoInitializeEx(MULTITHREADED)`（遇到既有 STA 时改由 MF/Shell 各自兼容）。

## 5. 何时重新考虑

- HEVC/AV1 已在 2026-12-18 通过 D3D11 `ID3D11VideoDevice` profile 探测放开（≤4096 px、无旋转）；本机 360p H.264/HEVC/AV1 样本均可解出首帧。>4096 px 仍未放开（OOBE 4500×3000 实测表明不支持的尺寸会被 MF 静默降级到 1.5 s CPU/张软件解码）；若要支持需按 profile/分辨率做更细的 GPU 能力探测。
- 图片与视频缓存已共用 512 MiB DAE1 容量上限并按 mtime 淘汰到 90%（见 `backend-performance-opportunities.md` §10.5）。

### 2026-12-18 补充：HEVC/AV1 硬解探测

- `crates/dae-core/src/fs/thumbnails/windows.rs` 在创建 D3D11 设备时查询 `ID3D11VideoDevice` 解码 profile，缓存 `HardwareDecoders { hevc, av1 }`；`decode()` 对 `MFVideoFormat_HEVC`/`HEVC_ES` 与 `MFVideoFormat_AV1` 仅在 profile 可用时放行，H.264 行为不变。
- 验证：`DAE_VIDEO_FIXTURE=<360p 样本>` 的忽略测试对本机 H.264/HEVC/AV1 三个 10s 1 MB Big Buck Bunny 样本均解出 228 px 首帧；下载样本只用于验证后删除。
- 若硬解设备创建失败（无 GPU 的远程会话/虚拟机），会回退 Shell，行为与基线一致；若要支持这种环境需要另行评估软件 MF 的 CPU 成本。
