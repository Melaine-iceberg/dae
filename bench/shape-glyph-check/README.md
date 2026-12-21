# Material 字形的 Shape 路线核对（proposal §12.3 备选）

`bench/pathsvg-arc-check` 证明了 `PathSvg` 能画 `A/a` 圆弧。这个目录补的是同一道
备选路线剩下的四个问题，全部在 Qt 6.12.1 / Windows 11 / D3D11 / 120 Hz 上实测
（2026-12-21，屏幕 150%，DPR 分别用环境强制到 100% / 125% / 150%）：

1. 自交路径的 `WindingFill` / `OddEvenFill` 在带洞、重叠轮廓和真实 Material 路径上是否正确；
2. 8–16 dp 下 1.2 设备像素描边怎样在 `ShapePath.strokeWidth` 与缩放的组合里保持；
3. 列表 / 网格每行一个 `Shape` 相对当前共享 `image://glyph` 栅格纹理，布局节点、内存、
   显存、CPU 与帧时间怎样变化；
4. 8 / 12 / 16 / 28 dp 下与现有 `renderMaterialMark` 栅格的光学尺寸、抗锯齿和覆盖率是否一致。

结论不变：**界面字形继续走栅格缓存；Shape 路线只作为少量、需要连续缩放或频繁换色 /
动画的图标备选。** 真要做迁移，先拿 `folder`、`chevron`、`file` 做真实 delegate 的
A/B 原型，并在 120,000 行目录上测滚动，再决定是否扩大。本目录是可行性与成本探针，
**不是**那一道真实 delegate / 12 万行门槛。

## 怎么跑

在 `bench\shape-glyph-check` 下，PowerShell（Qt 在 `K:\Qt\6.12.1\msvc2022_64`；
`VCVARS` / `QT` 可覆写；MSVC 路径默认指向本机的 VS 18 Insiders）：

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
.\build-raster-probe.bat
.\build-cost-probe.bat
$env:QT_ENABLE_HIGHDPI_SCALING = "0"
$env:QML_XHR_ALLOW_FILE_READ = "1"
```

`raster_probe.exe` 直接调用产品自己的 `renderMaterialMark`，输出原始 RGB（白底、
8 字节宽高头）作为参照；QML 探针只负责 `Shape` 与成本路径。

### 填充规则

```powershell
$env:QT_SCALE_FACTOR = "1.5"
.\out\raster_probe.exe --out out\raster-fill --marks gear,info,file,search `
  --sizes 200 --dprs 1.5 --ink 202020 --wash 0.30
qml.exe qml\fill-probe.qml -- --out out\fill
bun check-fill.mjs out\fill out\raster-fill

# 全部 87 个标记在 64 dp、DPR 1 下扫 Winding vs OddEven
$marks = (jq -r 'keys[]|select(startswith("_")|not)' ..\..\qml\material-marks.json) -join ","
.\out\raster_probe.exe --out out\raster-fill-scan --marks $marks `
  --sizes 64 --dprs 1 --ink 202020 --wash 0.30
qml.exe qml\fill-scan-probe.qml -- --out out\fill-scan
bun check-fill-scan.mjs out\fill-scan out\raster-fill-scan
```

`check-fill.mjs` 和 `check-fill-scan.mjs` 会对记录的已知差异返回非零：`check-fill`
的 `curve-winding` 栽在「同一方块画两遍」；`check-fill-scan` 的 `curve` 栽在 `drive`。
两条都是下文记录的 Qt `Shape.CurveRenderer` 行为，不是探针坏了。

### 描边补偿

```powershell
foreach ($d in @("100", "125", "150")) {
  $scale = if ($d -eq "100") { $null } elseif ($d -eq "125") { "1.25" } else { "1.5" }
  if ($scale) { $env:QT_SCALE_FACTOR = $scale } else { Remove-Item Env:QT_SCALE_FACTOR -ErrorAction SilentlyContinue }
  New-Item -ItemType Directory -Force "out\stroke-$d" | Out-Null
  qml.exe qml\stroke-probe.qml -- --out "out\stroke-$d"
  bun check-stroke.mjs "out\stroke-$d"
}
```

`check-stroke.mjs` 的 `geometry-*` 失败是预期结果：`GeometryRenderer` 把 1.2/1.8/3.15
设备像素的描边量化成整像素；`curve-manual` 与 `curve-cosmetic` 在三个 DPR 下都通过
±0.12 px 的目标。

### 8/12/16/28 dp 栅格对照

```powershell
.\out\raster_probe.exe --out out\raster --marks $marks --sizes 8,12,16,28 `
  --dprs 1,1.25,1.5 --ink 202020 --wash 0.30
# 每个 DPR 单独起一次 qml.exe（100 / 125 / 150 的环境见上）
qml.exe qml\parity-probe.qml -- --out out\parity-150
bun check-parity.mjs out\parity-150 out\raster
```

### 实例成本

`run-cost.ps1` 起 `cost_probe.exe`（内部注册与产品同规则的 `glyph` provider），在滚动
阶段采样进程 CPU、工作集和 Windows `GPU Process Memory` 的 dedicated / shared 计数器。
QML 委托是 120,000 行整数模型的简化行 / 卡片：列表 32 dp 行、18 dp 图标、
`cacheBuffer: 800`（78 个委托）；网格 96 dp 单元、36 dp 图标、`cacheBuffer: 130`
（133 个委托）。默认 DPR 1.5、5 s、每帧列表滚 3 行 / 网格滚 1 行。

```powershell
powershell -File run-cost.ps1 -Out out/cost-grid-folder-curve.json `
  -Mode shape -View grid -Mark folder -Renderer curve -Cache 130 `
  -Seconds 5 -Settle 1200 -SampleMs 3000
```

## 实测

### 1. 填充规则

80×80 内孔 / 200×200 外框、两块 160×160 同向重叠方块（重叠 60×100）、同一方块重复
两次，均为 DPR 1.5 的 200 dp 合成用例，理论面积乘以 `dpr²`；四个 200 dp 的真实标记
与 `renderMaterialMark` 参照比 IoU / 覆盖率。

| 用例 | Winding 理论 | OddEven 理论 | Curve Winding | Curve OddEven | Geometry Winding | Geometry OddEven |
|---|---:|---:|---|---|---|---|
| 反向绕序的洞（外 200，内 80） | 33,600 | 33,600 | 通过 | 通过 | 通过 | 通过 |
| 同向绕序的洞 | 40,000 | 33,600 | 通过 | 通过 | 通过 | 通过 |
| 同向重叠方块 | 45,200 | 39,200 | 通过 | 通过 | 通过 | 通过 |
| 同一方块重复两次 | 25,600 | 0 | **0（丢失）** | 通过 | 通过 | 通过 |
| gear / info / file / search（200 dp） | — | — | IoU 0.994–1.000 | IoU 0.994–1.000 | IoU 0.961–0.995 | IoU 0.961–0.995 |

- 87 个标记 × 64 dp、DPR 1 的 `Winding` vs `OddEven` 扫描：`GeometryRenderer` 0/87 不同；
  `CurveRenderer` 只有 `drive` 不同（117 像素，最大覆盖差 1.0）。`drive` 的 Winding 与
  当前栅格 IoU 1.000，OddEven 只有 0.931，所以**必须显式写 `fillRule: ShapePath.WindingFill`**
  （`ShapePath` 默认是 `OddEvenFill`）。其余 86 个标记两种规则在当前 Shape 渲染器下
  完全相同；`renderMaterialMark` 的 256 px QPainter 填色扫描则 0/87 不同。
- 结论：语义上选 Winding（SVG 默认、当前栅格同规则）；`CurveRenderer` 对 `OddEven`
  在 `drive` 上不一致，且对完全重合的双重轮廓在 Winding 下会丢整块；`GeometryRenderer`
  的规则行为干净，但其它方面（下面）不能用。

### 2. 1.2 dp 描边补偿与缩放

`dp` 是图标的逻辑边长，`grid` 是路径网格（Material 960 / legacy 24），
`boost = max(1, dp/16)`。当前 `renderMaterialMark` 的设备像素目标是
`1.2 * boost * edge / dp`，在本文的 4 的倍数 dp 与 DPR 下 `edge = dp * dpr`，即
`1.2 * boost * dpr`。两种等效的 Shape 写法：

- 手动：`Shape` 宽高 24/960 网格，`scale = dp/grid`，`strokeWidth = w * boost * grid / dp`；
- `cosmeticStroke: true`（Qt 6.11+）：`strokeWidth = w * boost`，不随 `scale` 变。

18 dp / 28 dp 等任意尺寸的 `Shape` 要用 `Item.scale`（配 `TopLeft`）或外层包装把
24/960 网格缩到 `dp`；`Shape.fillMode: Stretch` 会把路径的 bounding rect 拉到目标框，
丢掉 960/24 网格的留白，光学尺寸会变，不能用。

黑色水平线的白色底覆盖积分（单位：设备像素；`dp8/12/16` 在前，`dp28` 单独列）：

| DPR | 目标 dp8/12/16 | Curve 手动 | Curve cosmetic | Geometry 手动/cosmetic | 目标 dp28 | Curve 手动/cosmetic | Geometry |
|---|---:|---|---|---|---:|---|---|
| 100% | 1.200 | 1.263 | 1.263 | **2.000** | 2.100 | 2.086 | **2.000** |
| 125% | 1.500 | 1.416 / 1.584 / 1.416 | 同左 | **1.000 / 2.000 / 1.000** | 2.625 | 2.541 | **2.000** |
| 150% | 1.800 | 1.835 | 1.835 | **2.000** | 3.150 | 3.200 | **4.000** |

- `CurveRenderer` 的手动与 `cosmeticStroke` 结果逐像素一致，和当前栅格的目标差最多
  0.084 设备像素（约 5.6%，主要来自边缘抗锯齿的 1/255 覆盖量化）；不补偿（`strokeWidth=1.2`
  网格单位）会塌到 0.008–0.047 px。
- **`GeometryRenderer` 不保留亚像素描边宽度**：1.2 / 1.8 / 3.15 px 一律量化成整数
  像素，8–16 dp 直接胖到 2 px（100%/150%）或 1–2 px 跳动（125%），比目标高 67%。
  Shape 路线若走描边必须指定 `preferredRendererType: Shape.CurveRenderer`。
- 8–16 dp 是这组检查的最敏感区间；28 dp 以上两种渲染器的宽度才接近。

### 3. 8/12/16/28 dp 光学尺寸与抗锯齿

87 个标记 × 4 个尺寸 = 348 格 / 每个渲染器 / 每个 DPR；参照是同一 `(mark, dp, edge)`
的产品 `renderMaterialMark` 栅格。IoU 按覆盖 > 0.05 统计，覆盖率是总覆盖之比；
bbox 是四边绝对差之和（像素）。

| DPR | 渲染器 | 平均 IoU | 平均覆盖率 | 平均 bbox 差 (8/12/16/28) | IoU < 0.8 | 覆盖率偏 > 10% |
|---|---|---:|---:|---|---:|---:|
| 100% | Curve | 0.927 | 1.052 | 0.51 / 0.16 / 0.32 / 0.16 | 28/348 | 76/348 |
| 100% | Geometry | 0.606 | 0.994 | 2.91 / 1.39 / 1.46 / 2.10 | 299/348 | 125/348 |
| 125% | Curve | 0.952 | 1.035 | 0.28 / 0.21 / 0.14 / 0.32 | 12/348 | 53/348 |
| 125% | Geometry | 0.616 | 0.976 | 3.44 / 2.06 / 2.20 / 1.97 | 294/348 | 159/348 |
| 150% | Curve | 0.968 | 1.014 | 0.06 / 0.13 / 0.09 / 0.09 | 6/348 | 26/348 |
| 150% | Geometry | 0.738 | 1.013 | 1.23 / 1.44 / 0.28 / 1.52 | 203/348 | 99/348 |

- **光学尺寸**：Curve 在 12–28 dp 和现有栅格的包围盒基本重合（平均差 0.06–0.32 px），
  8 dp 和 100%/125% 下偶有 1–6 px 偏差；Geometry 的 bbox 平均差到 1–3 px。
- **抗锯齿 / 覆盖率不一致**：Curve 在 8 dp 的覆盖率在 100% 下多 12.5%、125% 多 7.0%，
  150% 降到 +1.4%；12–28 dp 的覆盖率在 100% 多在 +2–5%。最差例子：`more@16` 100% IoU 0.333，
  `windowClose@12` 100% IoU 0.526（覆盖率 1.336），`windowMax@12` 150% IoU 0.667，
  `drive@8` 150% IoU 0.735。不是逐像素相同的栅格。
- **Geometry 还丢细线/小图形**：100%/125% 下 8 dp 的 `plus`、`minus`、`more` 等格
  直接 0 像素；8 dp 平均 IoU 只有 0.46–0.62。默认 Shape 渲染器不能用在这条路线。
- 所以「8/12/16/28 dp 光学尺寸和抗锯齿与现有栅格一致」的答案是：**Curve 在 12–28 dp
  光学尺寸接近，但 8 dp 和全部小尺寸的抗锯齿/覆盖率有可见差异；Geometry 不一致且有
  丢形状风险。**

### 4. 大量实例成本

环境同上（DPR 1.5、120 Hz、5 s 滚动 ≈ 595 帧，3 次运行取中位数 [最小–最大]）。
`cpuScroll` 是滚动阶段的进程 CPU 增量（不是纯 GUI 线程）；`GPU ded/shared` 来自
Windows GPU Process Memory 计数器。委托数对 image / shape 相同。

| 配置 | 模式 / 渲染器 | CPU scroll ms | 帧 p95 ms | 工作集 MB | 私有 MB | GPU dedicated MB | GPU shared MB |
|---|---|---:|---:|---:|---:|---:|---:|
| 列表 file，78 委托 | image | 609 [547–1156] | 8.47–8.50 | 76.1 | 102.4 | 43.2 | 1.6 |
| 列表 file，78 委托 | shape / Geometry | 984 [578–1453] | 8.48（一轮 12.16） | 77.0 | 86.2 | 27.3 | 1.6 |
| 列表 file，78 委托 | shape / Curve | 578 [406–1203] | 8.48（一轮 12.19） | 80.7 | 90.4 | 27.8 | 2.8 |
| 网格 folder，133 委托 | image | 563 [234–984] | 8.48–8.49 | 79.2 | 106.8 | 43.4 | 2.8 |
| 网格 folder，133 委托 | shape / Geometry | 1406 [875–1609] | 8.51（一轮 12.16） | 96.9 | 109.1 | 27.5 | 7.4 |
| 网格 folder，133 委托 | shape / Curve | 1031 [844–1344] | 8.49–8.55 | 104.6 | 115.4 | 27.7 | 9.7 |

- **布局 / 委托数**：同一模型和 `cacheBuffer` 下两边创建同样的 78 / 133 个委托；没有
  多出布局项。成本在每个 Shape 实例自己的场景图节点、三角化几何和路径解析。
- **内存**：Shape 的进程工作集明显更大；133 个网格委托（相较列表 78 个）把差从 +0.9～+4.6 MB
  放大到 +17.7 MB（Geometry）/ +25.4 MB（Curve，folder 剪影 + 描边 + 两份 ShapePath）。
  把 `cacheBuffer` 放到 2600（28 dp 图标的早先一轮，647 个委托）时，folder Shape 的
  工作集 136–142 MB（image 91.8 MB，约 +43～+50 MB），CPU 也更高（Geometry 1844 ms /
  Curve 875 ms vs image 516 ms，单轮 5 s）。
- **显存**：dedicated 计数在本探针里 Shape 反而低约 16 MB（43.4 → 27.5 MB），因为
  Image 路径在 Qt/D3D 侧保有纹理上传资源；Shape 的代价转到工作集和 CPU。shared 对
  Curve folder 多约 4.7–6.9 MB。**没有观察到 dedicated 显存退化，但进程内存和 CPU 退化。**
- **帧时间**：78 / 133 个委托、120 Hz 下，绝大多数运行的中位帧间隔贴 8.33 ms、p95
  8.47–8.55 ms；只有少数 Shape 轮次出现 p50 6.3 ms / p95 12.2 ms 的显示器节奏切换
  （不是持续掉帧）。这个规模还不足以断言真实窗口 / 12 万行滚动下的帧时间；真实门槛
  是下面那句。
- **结论**：每行一个 Shape 在 Android/Material 图标这种 18–36 dp、上百实例的静态列表里
  不省资源；共享栅格纹理仍是默认。只有少量、需要连续缩放或频繁换色/动画的图标，才
  值得付 Shape 的节点 / 解析 / 三角化成本。

## 不变的决定与迁移门槛

- 文件列表和大网格：**继续用栅格缓存**（`image://glyph/`、`image://fileglyph/`）。
- Shape 路线：**保留为备选**，限定在少量、需要连续缩放或频繁变色 / 动画的图标。
- 真要迁：先在真实 `FileList` / `FileGrid` delegate 上拿 `folder`、`chevron`、`file`
  做 image vs Shape 的 A/B 原型，再在 120,000 行目录上测滚动帧工作、PSS / 工作集与
  首帧；本目录只做了 `qt-list-spike` 之外的合成负载，**不替代**那一步。

## 目录

| 文件 | 作用 |
|---|---|
| `raster_probe.cpp` | 调产品 `renderMaterialMark` 出参照 RGB；`--scan-fill` 还可对全部标记做 256 px QPainter 填充规则扫描 |
| `cost_probe.cpp` | 注册与产品一致的 `glyph` provider，起 `cost-probe.qml`，在滚动阶段记录进程 CPU / 内存并读回 QML 报告 |
| `qml/fill-probe.qml` + `check-fill.mjs` | 合成洞 / 重叠 / 双绕用例 + 4 个 200 dp 标记，两种渲染器 × 两种填充规则 |
| `qml/fill-scan-probe.qml` + `check-fill-scan.mjs` | 87 个标记 × 64 dp 的 Winding vs OddEven 全表扫描，并与参照比 IoU |
| `qml/stroke-probe.qml` + `check-stroke.mjs` | 8/12/16/28 dp 的水平线覆盖积分；手动、cosmetic、未补偿三种策略 × 两渲染器 × 3 DPR |
| `qml/parity-probe.qml` + `check-parity.mjs` | 87 个标记 × 8/12/16/28 dp 的 Shape vs `renderMaterialMark` 像素对照 |
| `qml/cost-probe.qml` + `run-cost.ps1` | 120,000 行列表 / 网格的 image vs Shape 滚动；PowerShell 侧采样 GPU desktop/shared 计数器 |
| `build-*.bat` | 用本机 Qt 6.12.1 + MSVC 编两个 C++ 探针；`VCVARS` / `QT` 可覆写 |

## 边界

- 本目录只测 Qt 6.12.1 / Windows 11 / D3D11；macOS / Linux 的 Qt Quick 后端未测。
- `cost-probe.qml` 是简化委托（图标 + 一行文字），不是 `FileList.qml` / `FileGrid.qml`
  的真实 delegate；列表 18 dp、网格 36 dp 是取产品几何后的近似，真实网格图标会随
  `iconSize` 在 32–56 dp 变化。
- 计时包含 `FrameAnimation` 的显示器节拍；`frameP95` 的少量 12 ms 异常来自整轮的
  cadence 变化，不是逐事件因果，真实门槛见上。
- `fill-scan` 与 `parity` 的参照用 `ink=#202020` / `wash=0.30`；换主题色只改颜色键，
  不改变几何结论。
- `check-fill` / `check-fill-scan` / `check-stroke` / `check-parity` 的 FAIL 是记录在
  上文的结果（Geometry 量化描边、Curve 双绕异常 / `drive` OddEven 差异、8 dp AA 偏差），
  不是环境构建失败。
