# JPEG 缩略图：优先读取 EXIF 内嵌缩略图

> **日期：2026-12-15 · 基线：`2a1446d` · 状态：已实施并验证（Windows 本机）**
> 相机 JPEG 在 EXIF 里自带一张小缩略图；`QImageReader` 即使按 DCT 缩放解码主图，2048×2048 JPEG 仍要 ~11.6 ms，而读头部 + 解内嵌缩略图只要 ~0.3 ms。本地 JPEG 缩略图现在优先走这条路径，Orientation 与 Qt `autoTransform` 逐像素一致；没有、损坏或过小的缩略图仍回退原 `QImageReader` 路径。

---

## 1. 现状与测量

`crates/dae-qt/cpp/image_provider.cpp` 对 Qt 图片插件声明的格式走 `QImageReader`；JPEG 插件支持 `ScaledSize`（DCT 1/8 缩放），所以主图路径已经是缩放解码，但 2048×2048 仍约 11.6 ms。EXIF 内嵌缩略图通常只有 160×120 或 320×240、JPEG 只有 3–6 KB。

现有 `K:/dae-listing-bench/jpg-only/pic-0000.jpg`（2048×2048、1.5 MB）没有 EXIF，在内存里给它注入真实结构的 APP1/Exif（IFD0 Orientation + IFD1 缩略图）后，热页缓存、每轮交替 100 次的中位数（四舍五入）：

| 内嵌缩略图 | 请求边长 | Qt `QImageReader` | EXIF 缩略图 | 加速 | 与主图平均 RGB 差 |
|---|---:|---:|---:|---:|---:|
| 160×160（2.9 KB） | 101 px | 11.62 ms | **0.27 ms** | 43.6× | 1.51 / 255 |
| 160×160（2.9 KB） | 228 px | 11.72 ms | **0.33 ms** | 35.8× | 1.90 / 255 |
| 320×320（6.3 KB） | 101 px | 11.65 ms | **0.60 ms** | 19.5× | 0.81 / 255 |
| 320×320（6.3 KB） | 228 px | 11.68 ms | **0.63 ms** | 18.6× | 1.00 / 255 |

- 228 px 是本机高 DPI 缩略图实际请求的 `dimension`（76×101 dp 的 portrait 网格 × 显示比例）；160 px 相机缩略图允许 1.5× 内放大后仍比完整解码快一个数量级。
- 没有 EXIF、或 EXIF 没有缩略图时，头部扫描只需 **0.014 ms/次**（跳过 C2PA 等大 APP 段用 `seek`，不进熵编码数据），相对 11–12 ms 的主图解码可忽略。
- 纯解码对比见 §4；网格里内嵌缩略图与主图缩放结果的差主要来自 JPEG 压缩和分辨率，肉眼在 76 dp 格子里不可辨。

## 2. 实现

- 新增 `crates/dae-qt/cpp/jpeg_thumbnail.h/.cpp`，`decodeJpegExifThumbnail(path, dimension)`：
  - 顺序扫描 JPEG 头部标记，找 APP1 `Exif\0\0`（多个 APP1 时跳过 XMP 等继续找）；只读头部和小缩略图，不读主图熵编码数据。
  - 解析 TIFF 头（`II`/`MM` 两种字节序）、IFD0 的 Orientation（0x0112）和下一个 IFD 指针、IFD1 的 `JPEGInterchangeFormat`（0x0201）/`JPEGInterchangeFormatLength`（0x0202）；所有偏移/长度都做边界检查，缩略图必须 ≤ 1 MiB 且以 `FF D8` 开头。
  - 用 `QImageReader`（关闭 `autoTransform`）解码缩略图；解码前检查头部尺寸，单边 ≤ 16384 且 ≤ 64 M 像素，避免畸形头部触发巨量分配。
  - 按 IFD0 Orientation 应用与 Qt `autoTransform` 完全相同的变换（1 无、2 水平镜像、3 180°、4 垂直镜像、5 旋转 90° 后水平镜像、6 旋转 90°、7 水平镜像后旋转 90°、8 旋转 270°；验证了 1–8 两种字节序逐像素一致）。
  - 缩略图最长边小于请求边长的 2/3（需要超过 1.5× 放大）时返回空图回退；否则用 `SmoothTransformation` 缩放到请求边长，再交给现有 `QCache`/`size` 路径。
- `crates/dae-qt/cpp/image_provider.cpp` 本地解码分支：`.jpg`/`.jpeg`/`.jpe`（大小写不敏感）先试 `decodeJpegExifThumbnail`，返回空图再走原 `QImageReader`；PNG 的 WIC 分支与非本地/云占位符/系统缩略图逻辑不变。
- `crates/dae-qt/build.rs` 编译并跟踪新源文件；实现只依赖 Qt，Windows/Linux/macOS 通用。

## 3. 应用内 A/B

release 构建，隔离 `APPDATA`/`LOCALAPPDATA`，窗口 1180×780；600 个硬链接的 2048×2048 JPEG（同一内容 + 160×160 EXIF 缩略图）语料，从列表 `Ctrl+2` 切网格后等 4.2 s，向下/向上各 120 个滚轮刻度，`QueryProcessCycleTime` 统计进程 CPU cycles（3 轮交替采样中位数）：

| 语料 | 滚动方向 | 基线 `2a1446d` | EXIF 缩略图 | 变化 |
|---|---|---:|---:|---:|
| 600 JPEG（160 px 缩略图） | 向下（新图解码） | 5.4837e9 cycles | **1.2989e9 cycles** | **-76.3%** |
| 同上 | 向上（无新图解码） | 1.0489e9 cycles | 1.0535e9 cycles | 噪声内（+0.4%） |

向下滚动 3 轮里新路径组全部低于基线组，且剩余 1.30e9 已接近不触发新解码的向上滚动，说明主图解码成本基本消失。

## 4. 验证

- C++ 独立测试（直接编译 `jpeg_thumbnail.cpp`，临时 harness，已删除）：8 种 Orientation × `II`/`MM` 与 Qt `autoTransform` 逐像素一致（全尺寸与缩放后）、XMP APP1 在前仍能找到 Exif、无 EXIF/无 IFD1/偏移越界/长度越界/长度 0/非 JPEG 缩略图/缩略图过小/畸形 APP1 长度/非法 Orientation 全部按预期回退或视为未旋转；基准即 §1 表中数据。
- `QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib`：**291 passed / 0 failed / 3 ignored**。
- `QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo build --offline --release -p dae-app`（Qt 6.12.1）通过。
- release 冒烟：9 个混合 Orientation/无 EXIF 的 JPEG 目录进网格截图确认缩略图显示、日志无 error；600 文件 A/B 滚动无新增日志。

## 5. 何时重新考虑

- 某些编辑器只改主图不更新 EXIF 缩略图，缩略图会显示旧内容；若出现用户可见的陈旧缩略图，需按文件时间/编辑软件特征收紧，或改回只对相机目录（文件名/EXIF Make/Model）启用。
- 1.5× 放大阈值的观感若在高 DPI 大格子上不可接受，把 `qint64(longEdge) * 3 < qint64(dimension) * 2` 收紧到 1.25× 或 1×（高 DPI 下 160 px 相机缩略图会回退主图解码）。
- 若 Qt 未来提供读取 EXIF 缩略图的 API，优先用它替换手写 TIFF 解析；当前解析只读头部的 0.014 ms 成本已低于 Qt 插件打开开销。
