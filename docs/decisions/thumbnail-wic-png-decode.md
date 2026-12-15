# Windows 缩略图：PNG 改走 WIC 解码

> **日期：2026-12-15 · 基线：`49f9ce1` · 状态：已实施并验证（Windows 本机）**
> Qt 6.12.1 内置的 PNG 图像插件不实现 `QImageReader::ScaledSize`，所以网格里每张 PNG 缩略图都要先按原尺寸完整解码，再由 `QImage::scaled(..., SmoothTransformation)` 缩小。Windows Imaging Component (WIC) 的 PNG 编解码器在同一批语料上完整解码快 35–55%；PNG 是 Windows 照片目录里最重的解码项，本轮只把 PNG 分流到 WIC，其余格式（尤其依赖 Qt `autoTransform` 的 JPEG）保持原路径。

---

## 1. 现状与测量

`crates/dae-qt/cpp/image_provider.cpp` 的本地缩略图路径对 Qt 插件声明的格式统一走 `QImageReader`：

- `QImageReader::setScaledSize(target)` 对 JPEG 生效（Qt 的 qjpeg 插件按 DCT 1/8 缩放），对 PNG 无效：`QImageReader::supportsOption(QImageIOHandler::ScaledSize)` 返回 false。
- 本机 `K:/dae-listing-bench/` 语料（窗口 76 px 缩略图，含后续 `SmoothTransformation`）：

| 文件 | Qt `QImageReader` | WIC 解码 + Qt 平滑缩放 |
|---|---:|---:|
| 1024×1024 PNG（884 KB） | 9.7 ms | **6.9 ms（-29%）** |
| 1240×600 PNG（343 KB） | 6.2 ms | **3.3 ms（-47%）** |
| 2048×2048 JPEG（1.5 MB） | 11.6 ms（缩放解码） | 18.0 ms（完整解码） |
| 1240×600 PNG 仅 WIC 完整解码 | 5.6–6.4 ms | 2.6–2.9 ms（不含缩放） |

C++ 侧独立基准（每轮新建 decoder，文件在页缓存热态，100 次均值；含 WIC 每请求 `CoInitializeEx` + 工厂创建 + `Release`）：

- 每请求 COM 初始化/工厂开销约 **0.05 ms**（`wicPerCall=6.18 ms` vs 复用工厂 `wic=6.15 ms`），可以忽略。
- 完整解码像素逐字节对比 Qt（转换为 `Format_ARGB32` 后）：语料 JPEG/PNG 全部 `diff = 0`；合成 RGBA、灰度、调色板（含透明）、带 `eXIf` orientation=6 的 PNG 全部 `diff = 0`。
- 16-bit 灰度 PNG 的 WIC 8 位转换与 Qt 有 552 像素舍入差异，因此所有 >8-bit 的 PNG 源格式（16bppGray/48bppRGB/64bpp 等）显式回退 Qt。

## 2. 实现

- `crates/dae-qt/cpp/image_provider.cpp` 新增 `decodePngWithWic(path)`（`#ifdef Q_OS_WIN`，其他平台返回空图直接走原 `QImageReader` 路径）：
  - 本地文件、非 Cloud Files 占位符、`.png` 后缀（大小写不敏感）才进入 WIC；
  - 每请求 `CoInitializeEx(COINIT_MULTITHREADED)`（若线程已以其他模式初始化则沿用，不调用不配对的 `CoUninitialize`）并创建 WIC 工厂；
  - 先检查源像素格式，深色（>8 bit/通道）直接返回空图回退 Qt；
  - `IWICBitmapSourceTransform::CopyPixels` 直接输出 BGRA/RGBA（8-bit RGB/RGBA 源）；灰度/调色板走 `IWICFormatConverter` 到 `32bppBGRA`；
  - 限制单帧 ≤ 32768 px 边、≤ 256 MiB RGBA 缓冲，超过或任何 COM 失败均回退 Qt；
  - 解码结果交给现有的 `QImage::scaled(..., SmoothTransformation)` 与 `QCache`，缓存键、`size` 输出与兜底系统缩略图路径不变。
- `crates/dae-qt/build.rs` 在 `#[cfg(windows)]` 下链接 `ole32` 与 `windowscodecs`。

## 3. 应用内 A/B

release 构建，隔离 `APPDATA`，同一窗口 1180×780、1200/600 条目网格；脚本从列表切到网格后等待 4.2 s，再向下/向上各滚动 120 个滚轮刻度，`QueryProcessCycleTime` 统计进程 CPU cycles（3 轮交替采样中位数）：

| 语料 | 滚动方向 | 基线 `49f9ce1` | WIC PNG | 变化 |
|---|---|---:|---:|---:|
| `png-only` 600 PNG | 向下（新图解码） | 4.780e9 cycles | **3.878e9** | **-18.9%** |
| `images` 1200 图 | 向下（新图解码） | 4.665e9 cycles | **3.756e9** | **-19.5%** |
| `png-only` | 向上（无新图解码） | 1.107e9 cycles | 1.080e9 | 噪声内 |
| `images` | 向上 | 1.015e9 cycles | 1.046e9 | 噪声内 |

向上滚动不触发新解码时两边一致，说明收益来自 PNG 解码路径本身；向下滚动 3 轮里 WIC 组全部低于基线组。

## 4. 验证

- `cargo test -p dae-qt --lib`：**291 passed / 3 ignored**。
- `cargo build --release -p dae-app`（Qt 6.12.1）通过。
- release 冒烟：`png-only` / `images` 网格进入并滚动、截图确认 JPG 与 PNG 缩略图画面与基线一致，无新增 provider / QML 报错。
- 未改动 JPEG：WIC 完整 JPEG 解码 18.0 ms，比 Qt 的 DCT 缩放解码 11.6 ms 慢；JPEG 继续走 Qt 的缩放解码，内嵌 EXIF 缩略图仍未利用（后续若要继续降 JPEG 成本，应在读取 EXIF 方向后使用相机内嵌缩略图）。

## 5. 何时重新考虑

- 若 Qt 的 PNG 插件未来支持 `ScaledSize`，或 WIC 的 PNG 解码不再快于 bundled libpng，删除这条分流。
- 若需要支持 16-bit 缩略图精确缩放，可让 WIC 输出 16-bit 源格式并交给 `QImage` 64-bit 缩放，而不是先转 8-bit。
- JPEG 的下一档优化是 EXIF 内嵌缩略图（需同时处理 Orientation），属于独立一步。
