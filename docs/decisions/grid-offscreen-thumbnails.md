# 网格视图只为视口附近的 Tile 解码缩略图

> **日期：2026-12-15 · 基线：`eb94000` · 状态：已实施并实测（Windows 本机）**
> 用 PresentMon + 进程 CPU 时间复核网格视图加载时发现：`FileGrid` 为了让 `reuseItems` 平滑复用保留了 1200 px 的 `cacheBuffer`，但缓冲里的离屏 `Image` 也会立刻向 `thumbnail://` provider 请求解码，导致进入图片目录时把视口外几屏的图片全部解码。改成只让视口上下各一行预取范围内的 tile 激活缩略图 `Loader` 后，进入网格的 CPU 时间减半、加载期间的掉帧明显减少。

---

## 1. 现象

语料 `K:/dae-listing-bench/images`（1,200 个文件：400 个 1.5 MB JPG + 800 个 1024×1024 PNG），release 构建，窗口 1180×780（主屏）。流程：从列表启动，点击列表区域后 `Ctrl+2` 切到网格，等 1.2 s，再连续滚轮滚动 2 s，最后切回列表。

阶段 CPU 用 `GetProcessTimes` 在阶段首尾取差（进程全部线程总和），帧用 PresentMon `--process_id` 采集：

| 指标 | 修复前 | 修复后 |
|---|---:|---:|
| `grid-enter` 阶段 CPU（切网格 + 1.2 s 等待） | 0.984 s | **0.484 s（−51%）** |
| `grid-enter` 期间 >16.7 ms 的帧间隔（不含按键前空闲间隔） | 9 次（含 1 次 39.5 ms） | **3 次（16.8–17.0 ms，无 >33 ms）** |
| 切网格瞬间的帧间隔（建 delegate） | 38.0 ms | 37.9 ms（不变，见 §5） |
| 进入网格 + 连续滚过全部图片的总 CPU | 2.28 s | 2.23 s（基本不变：被看过的图片仍要各解一次） |
| 滚动阶段（2 s 内穿过全部 1,200 张）帧间隔 >16.7 ms | 0 | 0 |

PNG-only 语料（600 个 1024×1024 PNG）复核：`grid-enter` CPU **0.969 s → 0.609 s（−37%）**，进入阶段 >16.7 ms 帧间隔由 10 次（含 37.0 / 27.0 ms）降到 3 次（16.8 / 17.1 / 16.8 ms）。无缩略图的纯目录语料（1,200 个文件夹）进入 CPU 0.156 s → 0.109 s，滚动 CPU 0.156 s → 0.156 s，无退步。

`qmlprofiler`（debug，PNG-only）在修复后的 grid 入口只记录了 **70 个** 缩略图 `Image` 的创建（154 个缓存 delegate 中，只有视口加一行预取的 tile 被激活 `Loader`）；修复前只要 `thumbnailSource !== ""`，每个缓存 delegate 都会创建 `Image` 并触发一次 provider 解码。实际截图确认可见 tile 正常显示鹅图缩略图，滚动 12 格后新进入视口的 tile 也正常加载。

## 2. 根因

[`qml/FileGrid.qml`](../../qml/FileGrid.qml) 的 `GridView` 有 `reuseItems: true` + `cacheBuffer: 1200`。缓存区带来池化复用，但 Qt 仍会为缓冲区的离屏 tile 创建 delegate，而 delegate 内：

```qml
Loader {
    active: cell.hasThumbnail
    sourceComponent: ... Image { source: cell.hasThumbnail ? cell.thumbnailSource : "" }
}
```

只要 tile 是图片文件，`hasThumbnail` 就为真，`Image.asynchronous: true` 仍会在 delegate 创建时立刻把缩略图请求排进 Qt 图像读取线程（单个后台线程顺序解码）。于是首次切到网格时，视口外约一半以上的缓存 tile 在用户根本没滚动之前就被全尺寸解码、缩放——1024² PNG 的单次 `QImageReader` 解码约数毫秒，累计 ~0.5 s CPU，占满图像线程并让主线程在加载完成回调里连续掉帧。

## 3. 修复

给 `FileGrid` 增加以行为单位的缩略图活跃窗口：

- `thumbPrefetchRows: 1`，由 `updateThumbWindow()` 根据 `grid.contentY / grid.height / grid.cellHeight / flowColumns` 计算 `[thumbFirstIndex, thumbLastIndex]`；
- 在 `GridView` 的 `onContentYChanged`、`onWidthChanged`、`onHeightChanged`、`onContentHeightChanged`、`Component.onCompleted` 中更新窗口，只在跨越行边界时改属性，避免每帧重算每个 tile 的绑定；
- delegate 增加 `thumbWanted = hasThumbnail && index ∈ [thumbFirstIndex, thumbLastIndex]`，`thumbLoader.active` 与 `Image.source` 都绑定到它，离屏缓冲区 tile 不再实例化/请求缩略图；`cacheBuffer: 1200` 保留，滚动时池化复用与布局平滑度不变。

可见 tile 仍从 `FileIcon` 的占位 glyph 开始，缩略图异步就绪后切到图片；滚出窗口超过预取范围的 tile 释放 `Image` 并把 `thumbReady` 置回 false，滚回来重新加载。

## 4. 验证

- release（AOT）构建通过；`qmllint` 对 `FileGrid.qml` 0 警告；`node scripts/a11y-audit.mjs --baseline` 返回 `0 known`。
- 实测数据见 §1；截图确认可见缩略图与滚动后的新行缩略图均正常显示，无 QML provider 错误。
- 复现方式：切到网格后用 PresentMon `--process_id <pid> --timed N --terminate_after_timed --output_file <csv>` 采帧，并用 `GetProcessTimes` 的阶段差值统计 CPU；`qmlprofiler -o trace.qtd -- target/debug/dae.exe <图片目录>` 观察进入网格时 `FileGrid.qml` 的 `QtQuick/Image` Creating 数量。

## 5. 何时重新考虑

- 预取行数（`thumbPrefetchRows`）只保留 1 行：更大的值会重新把多行离屏图片拉进解码，当前在 120 Hz 下已观察到掉帧；若要增加，需按 §1 的方法重新测 `grid-enter` 与滚动阶段帧间隔。
- 切网格瞬间的 delegate 创建停顿已在 [`grid-view-prewarm.md`](grid-view-prewarm.md) 处理：复核确认旧记录里的 38–44 ms 混入了脚本按键间隔，且 `cacheBuffer` 的 delegate 由 Qt 异步创建；真正的同步成本是视口内约 31 个可见 delegate。最终把 `cacheBuffer` 缩到 1 行、瘦身 delegate，并在列表空闲时预热隐藏网格，切网格首帧延迟中位数降到 12–14 ms（folders/png/images）。
