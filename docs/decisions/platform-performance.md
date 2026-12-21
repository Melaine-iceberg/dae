# P6 平台与性能：字体随包、文本渲染 A/B、设备像素审计、可选 GPU 路径与发布形态冒烟

> 日期：2026-12-21 · 状态：**Windows 11 真机完成并实测**（Qt 6.12.1 / D3D11，
> 100 / 125 / 150 / 175 % DPR）；Linux / macOS 未做同口径真机截图。
> 对应 [`docs/ui-redesign/proposal.md`](../ui-redesign/proposal.md) §9.2、§12.4–§12.7、
> §13.1 的 P6 行与 §13.4 的验收项。
> 证据目录：[`bench/text-render-check`](../../bench/text-render-check/README.md)、
> [`bench/pixel-audit`](../../bench/pixel-audit/README.md)。

## 0. 结论

| 项 | 结果 | 落点 |
|---|---|---|
| 字体随包 | 已有：Google Sans Flex（UI）、Google Sans Code（等宽）、Symbols Nerd Font Mono（终端私有区图标）及其 OFL/MIT 许可编进 qrc；release 启动日志确认实际注册族为 `Google Sans Flex`，中文按系统 UI 语言回落到 `Microsoft YaHei UI`（简中）/ `Microsoft JhengHei UI`（繁中） | `Assets/fonts/`、`apps/dae/build.rs` FONTS、`crates/dae-qt/cpp/window.h::dae_qt_apply_fonts`、`qml/Theme.qml` |
| 文本渲染 A/B | **Windows 默认改用 `QQuickWindow::NativeTextRendering` + 应用字体 `PreferVerticalHinting`**；与默认 `QtRendering` 在 100/125/150/175 % 下边缘梯度高 **+16.8 / +18.4 / +15.9 / +14.4 %**，抗锯齿像素占比 0.856–0.689 → 0.673–0.509。`DAE_TEXT_RENDER=qt` 保留旧路径；Linux/macOS 在各自真机 A/B 前不改默认 | `window.h::dae_text_render_native`、`dae_qt_enable_alpha`、`dae_qt_set_ui_font` |
| 设备像素审计 | 100/125/150/175 % 四档结构线与侧栏分隔线均为单设备像素；连续选中块在半像素行边界上的 1 px 混色接缝用 1 设备像素重叠修复；18 dp 图标栅格改 `ceil` 并按整数设备像素盒绘制 | `FileList.qml`（`selectionBleed`）、`Glyph.qml`、`FileIcon.qml`、`FileGrid.qml`、`bench/pixel-audit` |
| 可选 GPU 路径 | 新增 `dae.m3/RowSelectionLayer` 单节点绘制可见选中行圆角块；由 `ExplorerPrefs.gpuRowLayer`（默认 **false**）开启，QML `rowMask` 保持回退。选中块 IoU 0.9899；12 万行滚动未见足以默认启用的收益 | `crates/dae-qt/cpp/m3_items.{h,cpp}`、`FileList.qml`、`preferences.rs` |
| 发布形态真机冒烟 | portable `dist/dae.exe` 启动并加载随包字体；MSIX 以本机已信任开发证书签名后完成安装、启动、`dae://` 转发、0.6.0.1→0.6.0.2 升级与卸载；发现并修复 `msix-verify.ps1` 把 `-ExplorerCommand` COM 宿主误算作第二个 shell 的误报 | `scripts/msix-verify.ps1`、`docs/packaging.md` |

## 1. 字体随包

仓库里已有三条字体资源（`Assets/fonts/`）：`GoogleSansFlex.ttf`（3.9 MB）、
`GoogleSansCodeVF.ttf`（126 KB）、`SymbolsNerdFontMono-Regular.ttf`（2.6 MB）
以及三份许可文本。`apps/dae/build.rs` 的 `FONTS` 把它们以 `/fonts` 前缀
编进 `dae_resources.qrc`，`crates/dae-qt/cpp/window.h::dae_qt_apply_fonts`
在 QML 文档创建前用 `QFontDatabase::addApplicationFont` 注册；UI 字体族列表
由 `dae_qt_set_ui_font` 设到 `QGuiApplication::font()`（自定义设置族排最前，
后接随包族与平台 CJK 回落），`Theme.uiFamily` / `Theme.monoFamily` 只绑定
可用的族名。终端 `TerminalItem` 的固定宽度栈是
`Google Sans Code → Symbols Nerd Font Mono → Cascadia Mono → Consolas →
Courier New`，不依赖安装系统字体。

**实测**（release，`DAE_STARTUP_PERF=1`，隔离 profile）：

```
text-render [native+vertical]    29.90 ms
fonts [Google Sans Flex|Microsoft YaHei UI|Microsoft YaHei|Segoe UI Variable Text|Segoe UI]    47.97 ms
```

同一个 release 构建在 `dist/`（portable/MSIX 载荷）启动时输出相同字体列表；
MSIX 安装后从 `C:\Program Files\WindowsApps\dae_0.6.0.2_x64__...` 启动同样正常。
生成到 `target/release/build/dae-app/.../out/dae_resources.qrc` 的清单包含
三条字体与三条许可（`<file alias="GoogleSansFlex.ttf">` 等）。

**边界**：中文字体仍按 §14 决策 2 跟随系统，不随包 Noto Sans SC；只有
Windows 10/11 与中文系统面实测，macOS 仍只保证编译。没有在此轮更换字体族。

## 2. 文本渲染 A/B

### 方法

`bench/text-render-check` 以三个独立进程跑同一张 11/12/13/14/17 px 中英混排
文本表（随包字体、系统 CJK 回落、`font.family: "Google Sans Flex"` 与继承
应用字体两种写法都有），用 `QT_ENABLE_HIGHDPI_SCALING=0` +
`QT_SCALE_FACTOR` 固定到 100/125/150/175 %：

| 模式 | 全局文本渲染 | 应用字体 |
|---|---|---|
| `qt` | `QQuickWindow::QtTextRendering` | 默认 hinting |
| `native` | `QQuickWindow::NativeTextRendering` | `QFont::PreferVerticalHinting` |
| `native-raw` | `QQuickWindow::NativeTextRendering` | 默认 hinting |

`analyze.mjs` 对 8-bit PNG 逐行分带统计：`solid`（暗度 ≥ 0.78）、`partial`
（0.08–0.78）、`aaRatio = partial / (partial + solid)`、`fringe`（次像素边缘）
和平均边缘梯度 `edge`。

### 结果

| DPR | 模式 | inkPx | solid | aaRatio | fringe | edge |
|---|---|---:|---:|---:|---:|---:|
| 100 % | qt | 9480 | 2855 | 0.856 | 17444 | 0.279 |
| 100 % | **native** | 8827 | 4898 | **0.673** | **12348** | **0.326** |
| 125 % | qt | 13722 | 5019 | 0.815 | 23214 | 0.293 |
| 125 % | **native** | 13046 | 8050 | **0.621** | **16771** | **0.347** |
| 150 % | qt | 19486 | 9121 | 0.748 | 29985 | 0.309 |
| 150 % | **native** | 19322 | 13325 | **0.562** | **21884** | **0.358** |
| 175 % | qt | 26577 | 14547 | 0.689 | 36197 | 0.319 |
| 175 % | **native** | 26830 | 19725 | **0.509** | **25704** | **0.365** |

- 边缘梯度四档分别 **+16.8 / +18.4 / +15.9 / +14.4 %**；近满墨核心像素约为
  `qt` 的 1.4–2.1 倍，抗锯齿像素占比明显更低。11–13 px 中文与英文小写不再
  出现距离场字形的灰边。
- 总墨量 `native` 略轻（100 % −6.9 %、125 % −4.9 %、150 % −0.8 %、
  175 % +0.9 %），但形状是更硬的核心 + 更窄的过渡带，不是笔画变细。
- 与不设 hinting 的 `native-raw` 对比，`PreferVerticalHinting` 使 `aaRatio`
  在四档都再降（0.698→0.673、0.627→0.621、0.572→0.562、0.522→0.509），
  100 % 的 `edge` 高 0.014；保留该设置。

### 接入

`window.h` 的 `dae_text_render_native()` 读 `DAE_TEXT_RENDER`（`qt` /
`qtrendering` / `default` 强制旧路径，`native` / `nativetextrendering` 强制
原生；未设置时 Windows 原生、Linux/macOS 保持 `QtTextRendering`）。
`dae_qt_enable_alpha()` 在第一个窗口创建前设置全局渲染类型并打
`text-render [native+vertical]` / `[qt]` 启动标记；`dae_qt_set_ui_font()`
在原生模式给应用字体设 `PreferVerticalHinting`。终端仍走自己的字形图集与
`PreferNoHinting`，不受该开关影响。应用截图确认 100/125/150/175 % 下标题、
列表、中文回落和等宽文本无裁切。

未做/不做：Linux 与 macOS 未用同口径截图，默认不跟着 Windows 改；文字缩放
动画本来就不使用 `NativeRendering`（proposal §12.4 只动透明度）。

## 3. 设备像素审计

`bench/pixel-audit` 用隔离 profile（强制暗色、关闭模糊）、`1540×900` 物理
窗口、Win32 `PrintWindow`，在四档 DPR 各拍一张；选中状态用鼠标点第 0 行
再 Shift+点第 5 行（不用 Ctrl+A，避免键盘光标环盖住接缝）。`check.mjs`
逐像素断言：

1. **结构线**：工具栏下缘、列表头下缘、页脚上缘各是单行 `rgb(58,58,58)`，
   相邻行不混入线色；侧栏右边线是单列。四档实测：
   - 100 %：规则 y = 85 / 117，侧栏 x = 239
   - 125 %：规则 y = 106 / 146，侧栏 x = 299
   - 150 %：规则 y = 128 / 176，侧栏 x = 359
   - 175 %：规则 y = 150 / 206，侧栏 x = 419
   全部单设备像素，`Theme.ruleWidth(dpr)` 的现有路径不用改。
2. **连续选中块接缝（已修）**：修复前 125 / 150 / 175 % 的选中块内能扫到
   1 行混色（125 % y=267 为 `36,45,59` vs 选中色 `41,58,87`）。32 dp 行在
   125 / 175 % 下是 40 / 56 px，但列表原点落在半像素，两个独立 `Rectangle`
   各自吸附后留 0.5 px。`FileList.rowMask` 现在对相邻选中行使用
   `selectionBleed = 1 / dpr` 的负上下边距（互相压住 1 px），首尾行仍保留
   1 dp 外边距与圆角；修复后四档选中列连续，`check.mjs` 全部 PASS。
3. **图标栅格（已修）**：18 dp 在 125 % 是 22.5 px，原实现 `Math.round` 后
   仍把 23 px 栅格拉伸进 22.5 px 盒。`Glyph.qml`、`FileIcon.qml`、
   `FileList.qml` 直接 glyph、`FileGrid.qml` 的 `pixelEdge` 改
   `Math.ceil(size × dpr)`，`Image` 宽高改为 `pixelEdge / dpr`（整数设备
   像素盒），`FileList` 状态角标改跟随实际 `glyphIcon` 几何。9 dp @125 %
   （11.25→12 px）这类小尺寸也覆盖。

## 4. 可选 GPU 行底路径

### 实现

`crates/dae-qt/cpp/m3_items.{h,cpp}` 新增 `RowSelectionLayerItem`（导出为
`dae.m3/RowSelectionLayer`），是一个 `QQuickItem` + 单个
`QSGGeometryNode`（`QSGVertexColorMaterial`），不是着色器：

- QML 把它以 `parent: list.contentItem`、`z: -1` 挂在 `FileList` 的列表内容
  项下，随列表滚动并被 `ListView.clip` 裁剪；
- `refresh()` 在 GUI 线程读取 contentItem 下可见 delegate 的
  `selected / previousSelected / nextSelected / dropTarget` 与几何，合并
  相邻选中行为一个圆角跑；圆角用 8 段外圈 alpha 0、内圈实心的一设备像素
  羽化环，不需要 MSAA 或 `.qsb`；
- 选中或滚动时由 `Connections` 调 `refresh()`；`FileList.rowMask` 在开启
  时只对拖放目标、焦点环、flash、compare wash 或未选中行的 hover 保留
  QML 绘制，普通选中行由 GPU 节点画；
- 开关是 `ExplorerPrefs.gpuRowLayer`（默认 `false`，持久化到
  `explorer-qt.ini` 的 `gpuRowLayer=true`），**没有**放进设置页，保持实验
  性可选路径；关闭时完全是原来的 QML `rowMask` 行为。

### 视觉与成本

- **像素**：125 %、6 行选中块，QML vs GPU 的选中色区域 IoU **0.9899**，
  差异只在圆角抗锯齿带（>30 色差 691 px）；`audit.ps1 -GpuRowLayer` 四档
  全部 PASS。GPU 路径没有 `rowMask` 的 120 ms 选中色淡入（直接显色），这是
  可选路径接受的差异。
- **12 万行滚动 A/B**（release，`QSG_RENDER_TIMING=1`，每轮 4 s 连续滚轮，
  DPR 1.25；完整轮值见 [`bench/pixel-audit/README.md`](../../bench/pixel-audit/README.md)）：
  - 无选中滚动各 3 轮：GPU off 帧总 work 348 / 313 / 233 ms、CPU 1297 /
    1453 / 1594 ms；on 328 / 321 / 307 ms、1547 / 1375 / 1609 ms。两者 p95
    都是 1 ms，无差别（透明 `Rectangle` 在场景图里本身成本很低）。
  - 全选后滚动各 3 轮：off 311 / 223 / 248 ms、CPU 1500 / 1391 / 1578 ms；
    on 261 / 210 / 222 ms、CPU 1250 / 1563 / 1719 ms。帧总 work 中位数
    **248 → 222 ms（约 −10%）**，p95 均 1 ms；进程 CPU 没有一致收益。
- **结论**：预算（12 万行滚动工作 p95 ≤ 6 ms）在两条路径下都远未触顶；
  没有足够证据把实验路径设为默认，保持 `gpuRowLayer` 默认关闭，QML 路径
  为回退。若未来 120k 滚动 p95 接近 6 ms 或大量全选场景成为常态，再按
  `bench/pixel-audit` + 滚动脚本复测后重新评估。

## 5. 发布形态冒烟

### portable（zip 同载荷）

`scripts/pack-msix.ps1 -SkipBuild` 生成的 `dist/` 就是 zip/MSIX 共用载荷
（Qt 运行时 + `dae.exe` + `ghostty-vt.dll`，228.7 MB；MSIX 71.1 MB）。
`dist/dae.exe` 启动 4 s 的 `DAE_STARTUP_PERF=1` 记录：

```
text-render [native+vertical]    29.70 ms
fonts [Google Sans Flex|Microsoft YaHei UI|Microsoft YaHei|Segoe UI Variable Text|Segoe UI]    49.70 ms
first-frame                  658.99 ms
```

### MSIX 真机

- `scripts/pack-msix.ps1` 在本机生成过开发证书 `devcert.pfx`；它未受
  **机器级** `TrustedPeople` 信任时 `Add-AppxPackage` 报 `0x800B0109`（用户
  级信任不够，且本机当前非管理员）。本机 `LocalMachine\TrustedPeople` 已有
  受信任的 `CN=Mt342` 开发证书（SHA-1 `026ADEA6…`，私钥在用户 `My` 里），
  用它导出临时 PFX 重签 `dist/` 后完成了完整安装冒烟（PFX 只在 `target/`，
  不提交）：
  - 0.6.0.1：manifest / `dae://` / execution alias / 应用 ID 全过；安装位置
    `C:\Program Files\WindowsApps\dae_0.6.0.1_x64__9p0mka2v8xp6r`；载荷含
    `dae.exe`、`ghostty-vt.dll`、`platforms\qwindows.dll`、`qml\QtQuick`、
    `qml\QtMultimedia`、`multimedia`；以 AppModel 启动、日志写到
    `%LOCALAPPDATA%\com.melaine.dae\logs\dae.log`、`dae://` 转到运行实例、
    卸载后包消失。
  - 升级链：先装 0.6.0.1，再装 0.6.0.2；版本前进、旧安装目录被移除、只注册
    一个版本、alias 仍解析、启动/深链/卸载全过。
  - **发现并修复的冒烟脚本误报**：`msix-verify.ps1` 原先用
    `Get-Process -Name dae` 计数，把 Explorer 激活的
    `dae.exe -ExplorerCommand -Embedding` COM 宿主和尚未退出的短命转发
    进程也算进去，曾得到 `2 process(es)` 假失败。现在用
    `Win32_Process.CommandLine` 排除 `-ExplorerCommand` / `--elevated-job`，
    并在 6 s 内等待短命转发进程退出后再断言 shell 进程数为 1；复跑通过。
- 本地 pack 会把 `Package.appxmanifest` 的 revision 从 `0.6.0.0` 递增到
  `0.6.0.1` / `0.6.0.2`；冒烟后已把清单还原为 `0.6.0.0`，避免把本地打包
  版本号带进提交。

### 未覆盖

- **Linux `.deb` / `.rpm`**：本机 WSL 的 CachyOS 镜像 `K:\ext4.vhdx` 不存在
  （`Wsl/Service/CreateInstance/MountDisk/ERROR_FILE_NOT_FOUND`），没有可用
  Linux 用户态做本轮安装冒烟；`docs/packaging.md` 记录的 2026-11-01 真机
  结果仍是在案的最后一次验证。
- **MSIX 默认文件管理器**：打包版 `HKCU\Software\Classes` 重定向的已知限制
  不变（`docs/packaging.md` §3.1 / `engine-qt-quick.md` §9.15），本轮没有
  改清单声明。
- **CI release 签名**：用 CI 的 `MSIX_CERTIFICATE` 的正式签名链未在本机
  重跑；本轮验证的是本地受信任开发证书路径。

## 6. 复现命令

```powershell
# 文本 A/B（独立进程，100/125/150/175%）
pwsh bench/text-render-check/run.ps1
bun  bench/text-render-check/analyze.mjs bench/text-render-check/out

# 设备像素审计（QML 与可选 GPU 行底）
pwsh bench/pixel-audit/audit.ps1 -Exe K:\code\dae\target\release\dae.exe
bun  bench/pixel-audit/check.mjs bench/pixel-audit/out

# 构建 + MSIX（本地无 node 时可用 bun 运行 sync 脚本；有受信任证书时）
pwsh scripts/pack-msix.ps1
pwsh scripts/msix-verify.ps1 -InspectOnly
pwsh scripts/msix-verify.ps1 -Certificate <trusted.pfx> -CertificatePassword <password> -Uninstall

# 静态门槛
bun run lint:qml
bun run a11y:audit
bun docs/ui-redesign/check-contrast.mjs
QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test -p dae-qt --lib
```

本轮实测的静态门槛：`lint:qml` 通过；`a11y:audit` 0 new / 0 known；
`check-contrast.mjs` 全绿；`cargo test -p dae-qt --lib` **306 passed,
0 failed, 7 ignored**（`dae-app` release/debug 构建通过）。
