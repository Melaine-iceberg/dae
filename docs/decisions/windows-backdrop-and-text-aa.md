# Windows 窗口材质（`WS_EX_LAYERED`）、双层标题栏按钮与文本抗锯齿权衡

> 日期：2026-12-23 · 状态：**调研与方案备选**（当前基线修复已合入 `16daeca9`；以下「两全」路线待实机 A/B 评估后再定）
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

1. **先测路线 A**：在 `crates/dae-qt/cpp/window.h` 加入 `DAE_TEXT_RENDER=curve` 分支，更新 [`bench/text-render-check`](../../bench/text-render-check/README.md) 探针使其使用与主窗口一致的 `setDefaultAlphaBuffer(true)` + `color: "transparent"`（或直接用真实 `dae.exe` 截屏对比），在 100/125/150/175% DPR 下肉眼与指标并排比较 `qt` / `curve` / `native`，并跑一轮 120k 行滚动帧耗时 A/B。
2. **若需要同时修复 Mica / Mica Alt 或追求 100% 缩放 ClearType**：再在独立分支验证路线 B（去掉 `WS_EX_LAYERED` + 屏蔽原生按钮绘制 + 分区 `renderType`），确认无闪白/黑框/双层按钮、且 `Alt+Space` 与 Snap Layouts 正常后再评估合入。
