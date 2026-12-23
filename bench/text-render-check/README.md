# 文本渲染 A/B：NativeTextRendering + PreferVerticalHinting 对比 QtRendering

`docs/ui-redesign/proposal.md` §12.4 / §13.4 要求用真机截图对比
`NativeRendering` + `PreferVerticalHinting` 与默认 `QtRendering` 在 11–13 px
中文上的清晰度，而不是只看 200%。这个目录是那次对比的 harness 与原始数据
（2026-12-21，Qt 6.12.1，Windows 11，D3D11，屏幕 100/125/150/175%）。
结果与取舍记录在
[`docs/decisions/platform-performance.md`](../../docs/decisions/platform-performance.md)：
Windows 默认启用 `native` + `PreferVerticalHinting`，`DAE_TEXT_RENDER=qt`
可回退；Linux/macOS 未做同口径对比、暂不改默认。

## 怎么跑

```powershell
pwsh bench/text-render-check/run.ps1
bun bench/text-render-check/analyze.mjs bench/text-render-check/out
```

`run.ps1` 对每个 DPR 用独立进程各跑一次（`QQuickWindow::setTextRenderType`
是进程级静态量，不能在同一个窗口里切换）：

| 模式 | 全局文本渲染 | 应用字体 |
|---|---|---|
| `qt` | `QQuickWindow::QtTextRendering` | 默认 hinting |
| `curve` | `QQuickWindow::CurveTextRendering`（Qt 6.7+） | 默认 hinting |
| `native` | `QQuickWindow::NativeTextRendering` | `QFont::PreferVerticalHinting` |
| `native-raw` | `QQuickWindow::NativeTextRendering` | 默认 hinting（只用于隔离 hinting 的贡献） |

额外参数：`-Alpha on|off`（默认 `on`，同时设置 `setDefaultAlphaBuffer(true)`、`color: "transparent"` 与 `FramelessWindowHint` 以匹配主窗口 `WS_EX_LAYERED` 表面，并在 stderr 打印实测 `exstyle`/`layered`）、`-Theme light|dark`、`-OutDir <dir>`；并同步调用 `QFontDatabase::setApplicationFallbackFontFamilies` 注册 CJK 无衬线回退族。路线 A（`curve`）的实测结论见 [`docs/decisions/windows-backdrop-and-text-aa.md`](../../docs/decisions/windows-backdrop-and-text-aa.md)。

字体与产品一致：从 `Assets/fonts/` 载入 Google Sans Flex / Google Sans Code /
Symbols Nerd Font Mono，应用字体族列表按 Windows 当前 UI 语言追加
Microsoft YaHei UI（简中）或 Microsoft JhengHei UI（繁中）。DPR 通过
`QT_ENABLE_HIGHDPI_SCALING=0` + `QT_SCALE_FACTOR=1/1.25/1.5/1.75` 固定，
与 `bench/shape-glyph-check` 同一做法。

`qml/main.qml` 是一张固定的文本表：11/12/13/14/17 px，中文 + 英文 + 数字 +
等宽路径，覆盖 `Theme` 的 `typeMicro/Caption/Row/Body` 四档与 400/450/500/600
四个字重。

## 指标口径

`analyze.mjs` 不依赖 npm，按 PNG 解出像素后：

- `inkPx`：所有像素的亮度暗度之和（满墨等效像素数），反映整体字重/黑度；
- `solid`：暗度 ≥ 0.78 的近满墨像素（墨色 `#1c1e23` 在白底上的上限是 0.881）；
- `partial`：0.08 ≤ 暗度 < 0.78 的抗锯齿像素；
- `aaRatio`：`partial / (partial + solid)`，越低说明边缘越硬；
- `fringe`：暗度 > 0.05 且 RGB 极差 > 12 的像素数（DirectWrite 的 ClearType
  次像素边缘）；
- `edge`：所有文本行中梯度幅值 > 0.08 的像素的平均梯度（0–1），越大越锐利。

指标只是形状统计，不替代肉眼；截图在 `out/` 下（未入库）可直接打开对照。

## 实测结果

同一台 Windows 11 / D3D11 机器，表内为原始计数与指标（`native-raw` 与
`native` 的差别见下）：

| DPR | 模式 | inkPx | solid | aaRatio | fringe | edge |
|---|---|---:|---:|---:|---:|---:|
| 100% | qt | 9480 | 2855 | 0.856 | 17444 | 0.279 |
| 100% | **native** | 8827 | 4898 | **0.673** | **12348** | **0.326** |
| 125% | qt | 13722 | 5019 | 0.815 | 23214 | 0.293 |
| 125% | **native** | 13046 | 8050 | **0.621** | **16771** | **0.347** |
| 150% | qt | 19486 | 9121 | 0.748 | 29985 | 0.309 |
| 150% | **native** | 19322 | 13325 | **0.562** | **21884** | **0.358** |
| 175% | qt | 26577 | 14547 | 0.689 | 36197 | 0.319 |
| 175% | **native** | 26830 | 19725 | **0.509** | **25704** | **0.365** |

- **清晰度**：`native` 的边缘梯度在四个 DPR 上分别高 **+16.8% / +18.4% /
  +15.9% / +14.4%**；抗锯齿像素占比从 0.856–0.689 降到 0.673–0.509，
  近满墨核心像素约为 `qt` 的 1.4–2.1 倍。截图上 11–13 px 的中文笔画和英文
  小写字母明显更实，不再有距离场字形的灰边。
- **字重**：`native` 的总墨量略轻（100% 为 −6.9%，125% −4.9%，150% −0.8%，
  175% +0.9%），但满墨像素更多、半透明边缘更少，因此观感更接近系统
  DirectWrite 文本而不是“变细”。
- **ClearType 边缘**：两种路径在 Windows 上都启用了次像素边缘；`native`
  的带色边缘像素更少（100% 17444 → 12348，−29%）。
- **PreferVerticalHinting 的单独贡献**：与不设 hinting 的 `native-raw` 比，
  `aaRatio` 在四个 DPR 上进一步下降（0.698→0.673、0.627→0.621、
  0.572→0.562、0.522→0.509），`edge` 在 100% 高 0.014、其余持平到略高；
  因此应用字体保留 `PreferVerticalHinting`。

## 产品接入

`crates/dae-qt/cpp/window.h`：

- `dae_text_render_native()` 读 `DAE_TEXT_RENDER`：`qt` / `qtrendering` /
  `default` 强制旧距离场路径，`native` / `nativetextrendering` 强制原生路径；
  未设置时 Windows 默认原生，Linux/macOS 暂保持 `QtTextRendering`（尚未在
  那些平台做同口径真机截图，不把 Windows 结论外推）。
- `dae_qt_enable_alpha()` 在第一个窗口创建前调用
  `QQuickWindow::setTextRenderType(...)`，并在 `DAE_STARTUP_PERF=1` 的时间线
  打一条 `text-render [native+vertical]` / `[qt]`。
- `dae_qt_set_ui_font()` 在原生模式下给应用字体设
  `QFont::PreferVerticalHinting`；旧路径设回默认 hinting。
- 终端不走 QML 文本管线：`TerminalItem` 继续用自己的字形图集与
  `PreferNoHinting`（`terminal_item.cpp`），不受这个开关影响。

`DAE_TEXT_RENDER=qt` 保留为启动期 A/B 与回退入口；应用内截图已确认
100/125/150/175% 下原生模式的中文回退、标题、列表和等宽文本均无裁切。
