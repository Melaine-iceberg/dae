# 设备像素审计（100 / 125 / 150 / 175 %）

真机截图检查三项容易在 macOS 设计稿上看不见的问题：结构线在非整数 DPR 下
是否仍是 1 个设备像素、18 dp 图标是否被 22.5 px 拉伸、连续选中行之间是否
出现半像素接缝。与 `docs/ui-redesign/proposal.md` §13.4 的设备像素验收项
对应（2026-12-21，Qt 6.12.1 / Windows 11 / D3D11，release 构建）。

## 怎么跑

需要一台能显示窗口的机器（脚本用 Win32 `PrintWindow`，不改系统缩放）：

```powershell
# 默认 QML 行底（rowMask）
pwsh bench/pixel-audit/audit.ps1 -Exe K:\code\dae\target\release\dae.exe
bun  bench/pixel-audit/check.mjs bench/pixel-audit/out

# 可选 GPU 行底（RowSelectionLayer）
pwsh bench/pixel-audit/audit.ps1 -Exe K:\code\dae\target\release\dae.exe `
  -GpuRowLayer -OutDir bench\pixel-audit\out-gpu
bun  bench/pixel-audit/check.mjs bench/pixel-audit/out-gpu
```

`audit.ps1` 为每次运行建一个隔离 profile（`out/profile`）和 15 项夹具目录
（3 个文件夹 + 12 个文件，含中英文长名），强制暗色、关闭模糊，把窗口放到
`1540×900` 物理像素，然后点击第 0 行再 Shift+点击第 5 行，得到 6 行连续
选中块（不使用 Ctrl+A：键盘按键会打开键盘光标环，2 dp 主色边框会盖住要
审计的接缝）。`QT_ENABLE_HIGHDPI_SCALING=0` + `QT_SCALE_FACTOR` 固定 DPR，
与 `bench/text-render-check` 同一做法。

`check.mjs` 不依赖 npm，解码 PNG 后检查：

1. 内容区中两条 1 px 结构线（工具栏下缘、列表头下缘）和页脚上缘各只占
   1 行，且相邻行不同色（没有抗锯齿灰边）；
2. 侧栏右边线在 `floor(240 × DPR) - 1` 只占 1 列；
3. 选中块内部纵向整列与选中色一致（接缝容差 1/255），左内缩在
   `240 + 6 dp` 附近。

## 审计发现与修复

### 1. 结构线与侧栏分隔线：已达标

| DPR | 工具栏/表头规则 y | 表头规则 y | 侧栏分隔线 x |
|---:|---:|---:|---:|
| 100 % | 85 / 117 | 117 | 239 |
| 125 % | 106 / 146 | 146 | 299 |
| 150 % | 128 / 176 | 176 | 359 |
| 175 % | 150 / 206 | 206 | 419 |

四档全部是单设备像素实线；页脚上缘也是 1 px。现有 `Theme.ruleWidth(dpr)`
的写法不用改。`check.mjs` 的 PASS 输出会打印每次捕获的 `rules y=` 与
`divider x=`，方便复核。

### 2. 连续选中块接缝：已修

修复前的 125 / 150 / 175 % 捕获在连续选中块内部能扫到 1 行混色接缝
（例如 125 % 的 `y=267` 为 `36,45,59`，而选中色是 `41,58,87`）。原因是
32 dp 行在 125 / 175 % 下是 40 / 56 设备像素，但列表起点落在半像素上，
相邻两行的 `Rectangle` 各自吸附后留下 0.5 px 缝。

`qml/FileList.qml` 的 `rowMask` 现在对相邻选中行使用
`selectionBleed = 1 / dpr`（一个设备像素）的负上下边距，让两个不透明
圆角块互相压住 1 px；首尾行仍保留 1 dp 外边距与圆角。修复后四档捕获的
选中块内部列全部是连续的 `41,58,87`（容差 1），`check.mjs` 全 PASS。
`ListRow.qml` 不参与相邻合并（保持原来的独立行块）。

### 3. 图标栅格：按 ceil 覆盖并画在整数设备像素盒

`Glyph.qml` / `FileIcon.qml` / `FileList.qml` 直接 glyph / `FileGrid.qml`
的 18 dp 图标在 125 % 下是 22.5 px，原来用 `Math.round` 后仍把 23 px 栅格
拉伸进 22.5 px。现在：

- `pixelEdge` 改为 `Math.ceil(size × dpr)`（9 dp @125 % 11→12 px 等小尺寸
  也补齐）；
- `Image` 的 dp 宽高改成 `pixelEdge / dpr`（恰好 `pixelEdge` 个设备像素），
  不再把纹理压进半像素盒；
- `FileList` 状态角标改为跟随 `glyphIcon` 的实际几何，而不是写死
  `+ 18`；
- 文件图标 provider 的缓存键包含 `pixelEdge`，现有栅格缓存直接复用。

## 可选 GPU 行底：视觉与成本 A/B

`ExplorerPrefs.gpuRowLayer`（`explorer-qt.ini` 的 `gpuRowLayer=true`，默认
`false`）启用 `crates/dae-qt/cpp/m3_items.{h,cpp}` 的
`RowSelectionLayerItem`：挂在 `list.contentItem` 的 `z=-1`，用
`QSGGeometryNode` + `QSGVertexColorMaterial` 一次画完所有可见选中行合并后
的圆角跑（外圈 1 设备像素 alpha 0、内圈实心，圆角 8 段）；文字、图标、
悬停、拖拽、焦点环、flash 和行内重命名都留在 QML delegate。开启后
`FileList.rowMask` 对普通选中行设 `visible: false`，QML 仍是无 GPU 路径的
回退。

**像素对比**（125 %，6 行选中块，QML vs GPU）：选中色区域 IoU **0.9899**，
差异只在圆角边缘的 1 px 抗锯齿带（>30 色差 691 像素）；`audit.ps1
-GpuRowLayer` 四档全部 PASS。GPU 路径不复制 `rowMask` 的 120 ms 选中色淡入
（直接显色）。

**12 万行滚动 A/B**（release，120,000 条目，`QSG_RENDER_TIMING=1`，
1540×900，DPR 1.25，每轮 4 s 连续滚轮，DPI 感知鼠标事件间隔 16 ms）：

| 场景 | 轮次 | GPU off：帧总 work / CPU ms | GPU on：帧总 work / CPU ms |
|---|---:|---|---|
| 无选中滚动 | 各 3 轮 | 348 / 313 / 233 · 1297 / 1453 / 1594 | 328 / 321 / 307 · 1547 / 1375 / 1609 |
| 全选后滚动 | 各 3 轮 | 311 / 223 / 248 · 1500 / 1391 / 1578 | 261 / 210 / 222 · 1250 / 1563 / 1719 |

- 无选中时两者都在 p95 1 ms，无差别；说明透明 `Rectangle` 在场景图里本身
  几乎不花钱，真正变化只发生在选中行。
- 全选时 GPU 的帧总 work 中位数 **248 → 222 ms**（约 −10%，p95 均 1 ms），
  但进程 CPU **没有一致收益**（1500 → 1563 ms），且增幅不足以证明 120,000
  行预算（p95 ≤ 6 ms）已接近上限。
- 因此默认保持 **关闭**，作为 `gpuRowLayer=true` 的可选路径与基线对照；
  不把实验路径塞进默认渲染。

## 未覆盖

- Linux（Wayland/X11）与 macOS 没有运行该 Win32 截图脚本，四档结论仅限
  Windows 11 / D3D11。
- 图标只审计了 8–28 dp 的常见尺寸与 18 dp 列表图标；没有把每个界面
  `Glyph` 的每个 dp 尺寸逐一积分。
- 缩放动画中的文字不属于 `NativeTextRendering` 的适用范围（proposal
  §12.4 已说明动效只动透明度）。
