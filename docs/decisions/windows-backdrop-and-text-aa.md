# Windows 窗口材质（`WS_EX_LAYERED`）、双层标题栏按钮与文本抗锯齿权衡

> 日期：2026-12-23 · 状态：**已定案（沿用 `QtTextRendering` 默认）**（基线修复见 `16daeca9`；路线 A 实测否决为全局默认，保留 `DAE_TEXT_RENDER=curve` 供 A/B；4K 实机对比确认 `native` 感知不强，继续沿用 `qt` 默认）
> 环境：Windows 11 Insider Dev Build 29728（`UBR 1002`）/ Qt 6.12.1 / D3D11 / `EnableTransparency = 1`
> 相关提交：`933222b7`（曾切换 `NativeTextRendering`）、`bf3d0ade`（`SegmentHeap` 清单）、`16daeca9`（本次修复）
> 相关代码：`crates/dae-qt/cpp/window.h`、`apps/dae/build.rs`、`qml/TopBar.qml`、`qml/ShellWindow.qml`、`qml/Theme.qml`

## 0. 背景与已落地基线（`16daeca9`）

在 Windows 11 Build 29728 上同时观察到四个外观缺陷，并在 `16daeca9` 完成了基线修复：

1. **窗口材质设为 Acrylic 不生效**：实测为纯灰，无壁纸模糊。改为 `WCA_ACCENT_POLICY`（`ACCENT_ENABLE_ACRYLICBLURBEHIND`，`accent_flags = 0`，最小非零 alpha 底色 `0x01202020` / `0x01F5F7F8`），并把 `DwmExtendFrameIntoClientArea` 保持在 `{0, 0, 0, 0}` 后恢复实时高斯模糊（按当前设计仅作用于顶部 40 dp 标签栏，下方实色不透明）。
2. **文字发虚 / 抗锯齿感差**：将 `dae_text_render_native()` 的默认渲染器从 `QQuickWindow::NativeTextRendering` + `PreferVerticalHinting` 改回 `QQuickWindow::QtTextRendering` + `PreferDefaultHinting`（保留 `DAE_TEXT_RENDER=native` 供 A/B），并在 `apps/dae/build.rs` 的 `WINDOWS_MANIFEST` 补齐 `dpiAware` 与 `PerMonitorV2,PerMonitor`。
3. **中文 UI 下部分文字显示为衬线体（英文 UI 正常）**：`Theme.uiFamily` / `Theme.monoFamily` 返回单字符串，75+ 处 QML `Text` 显式绑定 `font.family` 时触发 `QFont::setFamily()`，覆盖了 `QGuiApplication::font().families()` 里的 `Microsoft YaHei UI`，导致不含汉字的随包字体落回 Windows 默认 Han 字体（宋体）。通过 Qt 6.8+ 的 `QFontDatabase::setApplicationFallbackFontFamilies` 按脚本全局注册平台无衬线 CJK 族，并同步修正 `dae_qt_measure_advance` 保留回退列表。
4. **英文 UI 残留中文**：补齐 `qml/i18n/dae_en.ts` 缺失的 104 条翻译（含 73 条既有 QML `qsTr()`、3 条设置页预设名称与 28 条后端新映射），并将 8 个 Rust bridge 的硬编码中文提示改为中性英文经 `Localize.js` 翻译。

本文记录第 1、2 项在调研中得到的 **Win32/DWM 实测证据**，解释「为什么只改顶部 40 dp 标签栏透明也会影响全窗口文字抗锯齿」，对比其他主流应用的做法，并整理 `dae` 可选的「两全」演进路线。

## 1. Windows 11 Build 29728 DWM 实测证据

### 1.1 `WS_EX_LAYERED` 会让 `DWMWA_SYSTEMBACKDROP_TYPE` 退化为纯灰

`dae` 启动时调用 `QQuickWindow::setDefaultAlphaBuffer(true)` 且 `ShellWindow.qml` 设置 `color: "transparent"`。Qt 6.12.1 的 Windows QPA 因此给主窗口加上了 `WS_EX_LAYERED`：

```text
hwnd=0x220760 style=0x16cf0000 exstyle=0x80100 layered=True backdrop=3 hr=0x0
```

在 `DwmGetWindowAttribute(hwnd, 38)` 返回 `3`（`DWMSBT_TRANSIENTWINDOW`）且 `hr = S_OK` 的情况下，主窗口背后是鲜艳蓝天壁纸 `rgb(30, 88, 172)`，但截图里顶部标签栏实测为均匀灰 `rgb(55, 57, 56)`——反解 `TopBar` 的 `0.38` 暗色遮罩 `rgba(8, 12, 11, 0.38)` 后，底层恰好是纯平灰 `rgb(84, 85, 84)`（`#545454`），完全不含壁纸蓝色。

为排除干扰，在同一台 Windows 11 Build 29728 机器上用独立 Win32 探针（`style = 0x16cf0000`，`WM_NCCALCSIZE` 返回 `0`）覆盖在左红 `rgb(255, 0, 0)` / 右蓝 `rgb(0, 0, 255)` 的分屏背景上实测像素（窗口跨越交界线，若真模糊应出现红蓝混合色）：

| 组合 | `L`（纯红区） | `M`（偏红） | `R`（交界/偏蓝） | `DWMWA_CAPTION_BUTTON_BOUNDS` | 结论 |
| --- | --- | --- | --- | --- | --- |
| `layered` + `ext(-1)` + `dwm_acrylic(3)` | `(84, 84, 84)` | `(84, 84, 84)` | `(84, 84, 84)` | `(0, 0, 0, 0)`* | 完全退化为平灰 |
| `layered` + `blurBehind` + `dwm_acrylic(3)` | `(84, 84, 84)` | `(84, 84, 84)` | `(84, 84, 84)` | `(0, 0, 0, 0)`* | 完全退化为平灰 |
| `layered` + `ext(-1)` + `dwm_mica(2)` | `(32, 32, 32)` | — | — | `(0, 0, 0, 0)`* | Mica 同样退化为平灰 |
| `nolayer` + `ext(-1)` + `dwm_acrylic(3)` | `(234, 0, 0)` | `(152, 152, 152)` | `(84, 84, 84)` | `(69, 0, 289, 45)` | 出现原生按钮绘制区 |
| `nolayer` + `~WS_SYSMENU` + `ext(-1)` + `dwm_acrylic(3)` | `(177, 47, 47)` | — | — | `(289, 0, 289, 45)` | 去掉 `WS_SYSMENU` 后按钮宽为 0 |
| `layered` + `noext` + `wca4` (`flags=2`, `0x01202020`) | `(112, 3, 3)` | `(112, 3, 3)` | `(81, 3, 83)` | `(0, 0, 0, 0)` | 真实模糊 + 额外暗度着色 |
| `layered` + `noext` + `wca4` (`flags=0`, `0x01202020`) | `(230, 3, 3)` | `(230, 3, 3)` | `(119, 3, 122)` | `(0, 0, 0, 0)` | **纯实时高斯模糊**（交界精准混合紫） |
| `layered` + `noext` + `wca3`（`ACCENT_ENABLE_BLURBEHIND`） | `(231, 2, 2)` | `(231, 2, 2)` | `(119, 3, 122)` | `(0, 0, 0, 0)` | 纯实时模糊 |

> \* 注：在真实 `dae` HWND 上，由于返回了 `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE` 且保留 `WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX`，一旦调用 `DwmExtendFrameIntoClientArea({-1, -1, -1, -1})`，DWM 仍会在右上角 `DWMWA_CAPTION_BUTTON_BOUNDS`（实测 `1104, 0, 1324, 44`）额外绘出一层深灰原生控制按钮，叠加在 QML 自绘按钮下方形成「双层按钮」。重置为 `{0, 0, 0, 0}` 后该现象消失。

关键结论：
- 旧 spike 文档 [`bench/qt-window-spike/results/win11-gate3.json`](../../bench/qt-window-spike/results/win11-gate3.json) 的 `material:acrylic-accepted` 只检验了 `DwmGetWindowAttribute` 回读为 `3`，并未校验实际背景模糊像素。
- 在保留 Qt `WS_EX_LAYERED` 的前提下，**`Mica` / `Mica Alt`（`DWMWA_SYSTEMBACKDROP_TYPE`）目前仍会退化为纯灰**；只有切离 `WS_EX_LAYERED`（或使用 DirectComposition）才可能恢复原生 Mica / Mica Alt。
- 当前 Acrylic 使用的 `WCA_ACCENT_POLICY` 属未文档化 Win32 接口（弹窗菜单此前已在 `window.h` 中采用同一接口），在 `accent_flags = 0` 下不做双重着色，由 `TopBar.qml` 统一叠 `Theme.backdropTint("acrylic", dark, false)`。

## 2. 为什么「只有顶部和菜单有模糊」也会影响主窗口文字抗锯齿

虽然**视觉上**只有顶部 40 dp 标签栏和独立菜单窗口留出了透明区域，但在 Qt / D3D11 窗口系统层面，Alpha 缓冲是**整张窗口表面（swapchain）**的属性，不是按区域或按像素划分的：

1. `QQuickWindow::setDefaultAlphaBuffer(true)` 是进程级开关，配合根窗口 `color: "transparent"`，整个主窗口都会被建成带 Alpha 通道的 `WS_EX_LAYERED` 表面——即使下方列表区盖了不透明的 `Rectangle { color: Theme.canvas }`，底层 swapchain 仍是透明表面。
2. `QQuickWindow::setTextRenderType(...)` 是窗口/进程级全局设置，Qt Quick `NativeTextRendering`（DirectWrite）**不会**逐项检查「这行字背后是否刚好是不透明矩形」。
3. 在不透明表面上，DirectWrite ClearType 可以按 RGB 三个次像素分别混合；但在 Alpha 表面上，单个 Alpha 通道无法表达 R/G/B 三个独立的次像素透明度，ClearType 次像素混合退化/丢失。此前 `933222b7` 同时打开了 `PreferVerticalHinting`，进一步压低了灰度过渡像素占比（`aaRatio` 下降），于是下方实色列表区里的字也一起变发虚/锯齿。
4. 此前 [`bench/text-render-check`](../../bench/text-render-check/README.md) 之所以测出 `native` 边缘梯度更高，是因为探针用的是**不透明纯白窗口 + `grabToImage`**，没有覆盖真实主窗口的 `setDefaultAlphaBuffer(true)` + `color: "transparent"` + `WS_EX_LAYERED` 环境。

> [!IMPORTANT]
> **2026-12-24 实测修正**：补测带 `FramelessWindowHint` 的 `out-layered`（`exstyle=0x80000 layered=1`）以及开启 Acrylic 的真实 `dae.exe` `PrintWindow`（`exstyle=0x80100 layered=True`）后发现，**`qt` 与 `native` 实际上依然输出了 RGB 次像素边缘**（并未因 `WS_EX_LAYERED` 完全退化为无次像素 AA，详见 §6.3）。因此上述「透明缓冲导致 `NativeTextRendering` ClearType 完全丢失」的理论推测与本机实测不符，真正导致此前肉眼观感发虚/锯齿的原因需结合 `PreferVerticalHinting` 与真实屏幕缩放进一步排查。

## 3. 其他主流应用的做法

| 应用类型 | 代表 | 窗口合成方式 | 文本抗锯齿策略 |
| --- | --- | --- | --- |
| WinUI 3 / WPF / 原生 | 文件资源管理器、Windows Terminal、PowerToys | DirectComposition（无 `WS_EX_LAYERED`，常见 `WS_EX_NOREDIRECTIONBITMAP`）；`DWMWA_SYSTEMBACKDROP_TYPE` 原生工作 | Direct2D / DirectWrite 按图层不透明度自动切换：实色层用 `CLEARTYPE`，半透明层用 `GRAYSCALE` |
| Chromium / Electron | Chrome、Edge、VS Code | DirectComposition；Viz/Skia 跟踪每块合成 quad 的 `is_opaque` | 实色区域启用 LCD 次像素文本，毛玻璃/透明标签栏自动降级为灰度 AA |
| 自研 GPU UI | Zed、GPUI | DirectComposition / DXGI（不靠 `WS_EX_LAYERED`） | Shader 级高精度灰度覆盖率或双源混合（与 `dae` 终端 `terminal_item.cpp` 路线类似） |

本质区别在于两件事：**不走 `WS_EX_LAYERED`**，以及**按图层/元素区分不透明与透明区域的文本渲染模式**。

## 4. `dae` 可选的「两全」路线

以下三条路线按改动成本与风险从低到高排列：

### 路线 A（低成本）：启用并实测 Qt 6.7+ `QQuickWindow::CurveTextRendering`

Qt 6.12.1 已内置 `QQuickWindow::CurveTextRendering`，直接在 GPU 片元着色器里对字形二次贝塞尔曲线做解析抗锯齿，而不是 `QtTextRendering` 的 SDF 距离场近似。

- **优点**：
  - 改动最小（在 `window.h::dae_text_render_native` / `dae_qt_enable_alpha` 中增加 `DAE_TEXT_RENDER=curve` 选项即可 A/B）；
  - 完全不怕 Alpha 缓冲与 `WS_EX_LAYERED`，无 ClearType 彩边；
  - 在 125%–200% 分数缩放下，小字号中文转角和细笔画通常显著锐利于 SDF `QtTextRendering`。
- **权衡 / 待测**：
  - 仍是灰度 AA，不是 100% 缩放下的 RGB 次像素 ClearType；
  - 需实测 100% DPR 观感以及 120k 行中文列表滚动时的片元着色器开销与字形上传耗时（不能只测静帧）。

### 路线 B（中等成本）：去除 `WS_EX_LAYERED`，走 `DWMWA_SYSTEMBACKDROP_TYPE` + 分区 `renderType`

- **目标**：让主窗口不再带 `WS_EX_LAYERED`，从而同时：
  1. 恢复原生 Windows 11 `DWMWA_SYSTEMBACKDROP_TYPE`（**Mica / Mica Alt / Acrylic** 全量生效，不再依赖未文档化的 `WCA_ACCENT_POLICY`）；
  2. 为后续在实色区域单独开启 `NativeRendering`（ClearType）创造前提。
- **关键工程问题**：
  - 需要确认 Qt 6.12 D3D11 swapchain 在清除 `WS_EX_LAYERED`（或改为 `WS_EX_NOREDIRECTIONBITMAP`）后的 Alpha 合成、缩放和首帧闪烁表现；
  - 需解决 `DwmExtendFrameIntoClientArea` 下 DWM 在右上角绘制原生按钮的问题（探针显示去掉 `WS_SYSMENU` 可使 `DWMWA_CAPTION_BUTTON_BOUNDS` 宽度归零，但需确认 `Alt+Space` 系统菜单、Snap Layouts、Aero Snap、最大化边界、阴影与圆角是否全部完好）；
  - 文本渲染上：顶部半透明 `TopBar` / 浮层显式用 `Text.CurveRendering` 或 `Text.QtRendering`，下方实色主内容区显式用 `Text.NativeRendering`（若直接封装统一文本组件或属性，可避免散落硬编码）。
- **风险**：改动涉及 Qt Windows QPA 对窗口样式的假设，必须在 100/125/150/175% DPR 及切换明暗色/焦点态/多显示器拖动/撕出新窗口下完整复测。

### 路线 C（高成本，暂不推荐）：双 HWND 拆分

主窗口完全关闭 Alpha 缓冲以获得原生 ClearType，顶部标签栏拆为独立透明子窗口。在 Qt Quick 下会带来严重的焦点、IME、拖拽、Tab 撕出动画和 z-order 同步成本，收益远低于路线 A / B。

## 5. 建议的后续验证步骤

1. **已完成：实测路线 A**（见 §6）。结论为**不设 `CurveTextRendering` 为全局默认**，仅保留 `DAE_TEXT_RENDER=curve` 入口；若确有静态半透明标签需零彩边，再单独评估局部 `renderType: Text.CurveRendering`。
2. **若需要同时修复 Mica / Mica Alt 或继续排查 `native` 观感**：先在当前显示器缩放下用 `DAE_TEXT_RENDER=native` 对比 `qt` 确认真实肉眼差异；如需原生 `DWMWA_SYSTEMBACKDROP_TYPE` 则在独立分支验证路线 B（去掉 `WS_EX_LAYERED` + 屏蔽原生按钮绘制 + 分区 `renderType`），确认无闪白/黑框/双层按钮、且 `Alt+Space` 与 Snap Layouts 正常后再评估合入。

## 6. 路线 A 实测结论（2026-12-24）

已在 `crates/dae-qt/cpp/window.h` 加入 `DAE_TEXT_RENDER=curve` 分支（`QQuickWindow::CurveTextRendering`，带 `QT_VERSION >= 6.7.0` 保护，默认仍为 `qt`），同步更新 `bench/text-render-check` 与 `bench/qt-list-spike` 完成三组实测。

**结论：否决将 `CurveTextRendering` 设为全局默认。** 它在 120k/CJK 列表滚动中造成严重帧耗时与内存回退（直接触发 `PSS > 250 MB` 门禁失败），且 100% DPR 下小字号英文无 hinting 出现笔画粗细不均与局部断裂。

### 6.1 四档 DPR 探针（`out-layered`，`exstyle=0x80000 layered=1`，亮色）

补齐 `setApplicationFallbackFontFamilies`（避免中文回退宋体）与 `FramelessWindowHint`（确保挂上 `WS_EX_LAYERED`）；与未加该标志的 `out-alpha`（`layered=0`）数据几乎完全一致：

| DPR | 模式 | `solid` | `aaRatio` | `fringe` | `edge` | 相对 `qt` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 100% | `qt` | 2894 | 0.855 | 17535 | 0.281 | — |
| 100% | `curve` | 5167 | 0.701 | **0** | 0.315 | +12.1% |
| 100% | `native` | 4819 | 0.681 | 12700 | 0.324 | +15.3% |
| 125% | `qt` | 5108 | 0.813 | 23301 | 0.295 | — |
| 125% | `curve` | 8529 | 0.661 | **0** | 0.329 | +11.5% |
| 125% | `native` | 7929 | 0.630 | 17212 | 0.344 | +16.6% |
| 150% | `qt` | 9331 | 0.744 | 30138 | 0.311 | — |
| 150% | `curve` | 13074 | 0.616 | **0** | 0.342 | +10.0% |
| 150% | `native` | 13486 | 0.559 | 21979 | 0.360 | +15.8% |
| 175% | `qt` | 14885 | 0.684 | 36378 | 0.321 | — |
| 175% | `curve` | 18849 | 0.575 | **0** | 0.348 | +8.4% |
| 175% | `native` | 19993 | 0.506 | 25772 | 0.366 | +14.0% |

目视（含暗色主题 `out-layered-dark`）：
- `curve` 全程零彩边，150%/175% 中文明显锐利于 `qt`；但 100% 下 11–13 px 英文（如 `The quick brown fox`、`FileList.qml`、`fn main()`）因无 hinting 笔画粗细不均、局部发虚/断裂，125% 下 `t`/`F`/`4`/`7` 仍可见抖动。
- `native` 在四个 DPR 下的 `edge` 与笔画均匀度均最高。

### 6.2 120k 与 CJK 列表滚动基准（`qt-list-spike`，D3D11 / 120 Hz / 10 s / `reuseItems: true`）

| 数据集 | 模式 | FPS | work p50 | work p95 | work p99 | gui p95 | paint p95 | cadence p95 | PSS (begin→end) | Private (begin→end) | Peak WS | 门禁 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `huge` (120k) | `qt` | 118.2 | 0.84 ms | **1.35 ms** | 2.03 ms | 0.49 ms | 0.70 ms | 8.72 ms | 146→**76 MB** | 220→**239 MB** | 259 MB | PASS |
| `huge` (120k) | `curve` | 112.0 | 3.43 ms | **7.99 ms** | 12.55 ms | 4.24 ms | 3.57 ms | **12.40 ms** | 177→**410 MB** | 269→**705 MB** | 549 MB | **FAIL** |
| `huge` (120k) | `native` | 118.7 | 0.59 ms | **1.42 ms** | 5.33 ms | 0.71 ms | 0.55 ms | 8.76 ms | 53→**62 MB** | 205→**213 MB** | 183 MB | PASS |
| `cjk` (35.8k) | `qt` | 118.6 | 0.62 ms | **1.02 ms** | 1.69 ms | 0.36 ms | 0.49 ms | 8.72 ms | 123→**56 MB** | 200→**211 MB** | 216 MB | PASS |
| `cjk` (35.8k) | `curve` | 112.6 | 3.41 ms | **6.27 ms** | 14.78 ms | 2.73 ms | 3.26 ms | **12.09 ms** | 179→**297 MB** | 270→**708 MB** | 565 MB | **FAIL** |
| `cjk` (35.8k) | `native` | 118.7 | 0.81 ms | **1.26 ms** | 2.01 ms | 0.45 ms | 0.62 ms | 8.77 ms | 144→**56 MB** | 220→**226 MB** | 252 MB | PASS |

`curve` 的 `work p95` 为 `qt` 的 **5.9×–6.1×**（`huge` 仅距 8 ms 门禁 0.01 ms，p99 远超 120 Hz 的 8.33 ms 预算），且 `Private commit` 在 10 s 内从 ~270 MB 攀升至 **705–708 MB**（5 s 时约 680–689 MB，10 s 时仍在上升）。

### 6.3 真实 `dae.exe` 截屏（开启 Acrylic，暗色主题，`PrintWindow` `PW_RENDERFULLCONTENT`）

窗口实际样式为 `exstyle=0x80100 layered=True`；统计 `FileList` 中性灰字区域的次像素彩边像素（`RGB 极差 > 12`）：

| 截图 | `brightPx` | `fringe > 12` |
| --- | ---: | ---: |
| `dae-qt@100%` | 5739 | 4591 |
| `dae-curve@100%` | 4914 | **0** |
| `dae-native@100%` | 4645 | 3588 |
| `dae-qt@125%` | 7745 | 5868 |
| `dae-curve@125%` | 7118 | **0** |
| `dae-native@125%` | 6493 | 4913 |

结果表明，即便在真实 `WS_EX_LAYERED` 主窗口上，`qt` 与 `native` 仍保留了 RGB 次像素边缘，并未退化为纯灰度或丢失抗锯齿；且在这组 100%/125% 真机截屏中，`native` 的锐度与笔画均匀度高于 `qt`（偏软且彩边更多）与 `curve`（100% 小字号英文有抖动）。

### 6.4 4K 实机对照与定案

在 4K 显示器上使用 `DAE_TEXT_RENDER=native`、`DAE_ALPHA_BUFFER=0`、`DAE_WINDOW_MATERIAL=none` 实机对比（已同步修正 `crates/dae-qt/cpp/window.h`，仅在 `!QQuickWindow::hasDefaultAlphaBuffer()` 时强制不透明底色并移除 `WS_EX_LAYERED`，实测 `exstyle=0x100 layered=False backdrop=1`、顶部与正文像素均为 `a=255`）。

- 肉眼感知 `native` 与默认 `QtTextRendering` 差异不强（4K 高 PPI 下 `QtTextRendering` 自带的 RGB 次像素边缘基本不可察觉）。
- **最终定案**：继续沿用 `QQuickWindow::QtTextRendering` 作为全局默认（兼顾 `1.02–1.35 ms` 帧耗时与 `56–76 MB` PSS）；仅保留 `DAE_TEXT_RENDER=native|curve` 与 `DAE_ALPHA_BUFFER=0` 供后续排查或 A/B。
