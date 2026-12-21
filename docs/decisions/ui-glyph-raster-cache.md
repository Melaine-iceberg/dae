# 界面字形改走 C++ 栅格缓存

> 日期：2026-11-15 · 状态：已实施（Windows 本机验证，DPR 1；macOS/Linux 未跑）；2026-12-21 补记 PathSvg 圆弧与 Shape 路线四项核对
> 相关：`qml/Glyph.qml`、`qml/material-marks.json`、`crates/dae-qt/cpp/material_marks.cpp`
> （2026-12-21 起；2026-11-15 初版为 `solar-marks.json` / `solar_marks.cpp`）、
> `crates/dae-qt/cpp/image_provider.cpp`、`crates/dae-qt/src/icons.rs`、
> `docs/ui-redesign/proposal.md` §6.3.1、§12.3、§12.7

## 问题

`Glyph.qml` 每个标记一个 `Canvas.Immediate`：屏幕上每个侧栏目的地、菜单项、工具栏按钮、
标签页都是独立的一张栅格缓冲；分栏视图的 delegate 里每行还有一个 chevron 的 `Canvas`。
悬停或选中改 `tint` 会 `requestPaint`，`onPaint` 里再用正则把路径数据重新分词一遍。

两处都与 `proposal.md` 冲突：

- §12.3 第 3 条：**禁止在 delegate 里创建 `Canvas`**——分栏的 chevron 正是这种；
- §12.7：图标首次渲染「每个 (kind, size, DPR) 只栅格一次」，而 `Canvas` 是每次
  tint/尺寸变化都重绘。

`file-glyph-raster-cache.md` 已经把**文件**字形搬到了 `image://fileglyph`，
界面字形是同一套问题的最后一处。

## 决定

**界面字形也由 C++ 的 `QQuickImageProvider` 一次栅格化，`Glyph.qml` 只剩一个 `Image`。**

- provider 名 `glyph`，URL 形如
  `image://glyph/<kind>?size=<像素边>&dp=<边长>&ink=<aarrggbb>&wash=<0..1>`。
- 路径数据从 `qml/SolarMarks.js`（`pragma library`）搬到 `qml/solar-marks.json`：
  65 个 `kind` → `[{ d, w, f?, s? }]`，外加 `_source`（来源、上游映射表）与
  `_licence`（MIT 全文）两个元数据键。数据一字未改，只有包装从 JS 对象字面量变成 JSON，
  因为 provider 在 C++ 侧读它。
- SVG 语法解析与绘制在 `crates/dae-qt/cpp/solar_marks.cpp`：`QPainterPath` 直接构造，
  `A` 圆弧按端点→圆心转换后切成 ≤90° 三次贝塞尔（沿用旧 `trace()`/`arc()` 的算法），
  栅格用 `QPainter`，不引入 SVG 模块与第三方栅格库。
- 缓存是 `QCache<QString, QImage>`，键为 `kind|edge|dp|ink|wash`，`maxCost = 128`；
  `QMutex` 保护，因为 provider 可能被渲染线程调用。请求边夹在 8–128 像素。
- `qml/Glyph.qml` 只是薄壳：`pixelEdge = max(8, round(width × Screen.devicePixelRatio))`，
  `dp` 传 item 的边长，`sourceSize` 设成同一个像素边，`fillMode: Stretch`
  （`Pad` 会把 27 px 的栅格按 27 dp 画进 16 dp 盒）。`kind` 为空时 `source` 也为空——
  命令面板里没有标记的行不该换一个透明栅格的缓存条目。
- 颜色仍在 QML：`ink` 是 8 位 ARGB 十六进制（去掉 `#`，否则 URL 会在那里断成 fragment），
  所以顶栏 45 % 的三色灯仍是半透明；`wash` 是剪影填充比例。换主题只是换键。

## 渲染规则没有变

| 规则 | 实现 |
|---|---|
| 描边不随尺寸缩放 | `lineWidth = w × max(1, dp/16) × 24 / dp`（网格单位；`dp` 由 QML 传入，因为像素边是取整后的，除回去会漂） |
| 剪影 = 淡填充 + 描边 | `s` 标记先以 `tint × wash`（默认 0.3）填充再描边 |
| 单色 | 填充色与描边色都是 `tint`，数据里没有颜色 |
| 24 网格 | 同一份几何按 `edge / 24` 缩放，8 dp 与 28 dp 共用一张表 |

## 为什么不选别的

- **`Shape` + `PathSvg`**：`A` 圆弧与其余四项可行性已于 2026-12-21 实测（见下）；
  它在 8–28 dp 下与栅格并非逐像素一致，且每行一个 `Shape` 的实例内存 / CPU 成本更高，
  而这里要的只是「二十行共用一张纹理」。仍保留为少量缩放 / 变色 / 动画图标的备选。
- **`VectorImage`（6.8+）**：没有官方染色 API，官方文档也建议固定尺寸图标走栅格化。
- **QtSvg 模块**：要把 65 份路径包成 SVG 文档，并给构建链（本机 + 三个 CI 工作流）加一个
  Qt 模块；收益只是「可以用工具看单个图标」。
- **继续每图标一个 Canvas**：正是 §12.3 要清掉的东西，且悬停换色会重绘。

## 2026-12-21 补充：PathSvg 的 A 圆弧已实测

`bench/pathsvg-arc-check` 在 Qt 6.12.1 / Windows D3D11 上用同一份几何分别跑
`Shape.CurveRenderer` 与 `Shape.GeometryRenderer`，覆盖绝对 `A`、相对 `a`、不同
`rx/ry`、圆角矩形，以及 Solar 线性 user 路径的 24 网格肩部。100% 与 150% 两轮
均 `PASS`：面积误差 < 1%，包围盒与 17 个内外/描边采样点全部命中。proposal §13.4
的「PathSvg 圆弧」一项据此关闭。

这只解除 `PathSvg` 不支持圆弧的风险。其余四项（自交填充规则、1.2 dp 描边补偿、
8–28 dp 光学尺寸 / 抗锯齿、每行一个 `Shape` 的实例成本）随后在同日实测，见下一节；
结论仍是栅格缓存不变，`Shape` 路线只保留为备选。

## 2026-12-21 补充：Shape 路线四项可行性（仍不采用）

当前标记表已换成 Material Symbols：`qml/material-marks.json` 的 87 个标记（81 个
960 网格 + 6 个 24 网格 legacy）由 `material_marks.cpp` 栅格化。`bench/shape-glyph-check`
在 Qt 6.12.1 / Windows 11 / D3D11、100% / 125% / 150% DPR 上实测了 proposal §12.3
剩下的四个问题：

- **填充规则**：`ShapePath` 默认 `OddEvenFill`，必须显式设 `WindingFill`。合成用例中
  两种规则在反向洞上一致，但在同向洞（Winding 40,000 / OddEven 33,600 单位²）、同向
  重叠（45,200 / 39,200）和双绕方块（25,600 / 0）上按定义分叉；全表 87 个标记在
  `GeometryRenderer` 下 0/87 不同，在 `CurveRenderer` 下只有 `drive` 不同（Winding 与
  当前栅格 IoU 1.000，OddEven 0.931）。`CurveRenderer` 在 Winding 下还会丢失完全重合
  的双绕轮廓（0 像素）。当前路径数据按 Winding 设计，实际使用必须写 WindingFill。
- **描边补偿**：目标 `1.2 × max(1, dp/16) × dpr` 设备像素；`Shape` 用 `Item.scale = dp/grid`
  时设 `strokeWidth = w × max(1, dp/16) × grid / dp`，或 Qt 6.11+ 的
  `cosmeticStroke: true` + `strokeWidth = w × max(1, dp/16)`，两者逐像素一致。
  `CurveRenderer` 在 8–28 dp / 3 个 DPR 下与当前栅格目标差 ≤ 0.084 px（约 5.6%）；
  `GeometryRenderer` 把 1.2/1.8/3.15 px 量化成整数像素（8–16 dp 直接变 2 px，100%/150%），
  不能用于小图标描边；未补偿的网格单位描边会塌到 0.008–0.047 px。
- **8/12/16/28 dp 光学尺寸与抗锯齿**：87 标记 × 4 尺寸 × 3 DPR 对照参栅格。`CurveRenderer`
  平均 IoU 0.927 / 0.952 / 0.968（100% / 125% / 150%），平均覆盖率 +5.2% / +3.5% / +1.4%；
  12–28 dp 包围盒平均差 0.06–0.32 px，但 8 dp 在 100% 下覆盖率多 12.5%，各 DPR 均有
  `IoU < 0.8` 的小尺寸 / 细描边格（28 / 12 / 6 个 / 348）。`GeometryRenderer` 平均 IoU
  只有 0.606 / 0.616 / 0.738，8 dp 的 `plus` / `minus` / `more` 等在 100% / 125% 下
  直接不出现。不是现有栅格的逐像素等价物。
- **大量实例成本**：120,000 行模型、120 Hz、5 s 滚动（列表 78 个委托 / 网格 133 个委托，
  各 3 次）。网格 folder：栅格 image 的滚动 CPU 中位 563 ms、工作集 79.2 MB；
  Shape + Geometry 1406 ms、96.9 MB（+17.7 MB）；Shape + Curve 1031 ms、104.6 MB
  （+25.4 MB，folder 剪影含填充 + 描边两份 ShapePath）。列表 file 的差异较小
  （Shape Curve 工作集 +4.6 MB，CPU 中位与 image 接近；Geometry 中位 +62%）。
  两种 Shape 的 GPU dedicated 计数反而低约 16 MB（43.4 → 27.5 MB），shared 在 Curve
  folder 高约 7 MB；帧 p95 大多仍贴 120 Hz 的 8.47–8.55 ms，未在这个规模上稳定掉帧，
  但 CPU / 工作集随委托数线性增长。把 `cacheBuffer` 放到 2600（647 个网格委托）时
  folder Shape 工作集 136–142 MB（image 91.8 MB），CPU 也显著更高。

因此决定不变：**文件列表和大网格继续走共享栅格纹理；`Shape` 路线只保留给少量、需要
连续缩放或频繁变色 / 动画的图标。** 真要迁移，先拿 `folder`、`chevron`、`file` 做真实
`FileList` / `FileGrid` delegate 的 image vs Shape A/B 原型，并在 120,000 行目录上测
滚动帧工作、PSS / 工作集和首帧，再决定是否扩大。完整命令、表格与边界见
`bench/shape-glyph-check/README.md`。

## 边界

- `_source` / `_licence` 不是标记：provider 按 `kind` 取数组，取不到就是空。
- 缓存按 `tint` 分键：悬停、选中、禁用各是一种颜色，颜色集合来自 `Theme`，是有限集；
  128 项在实测中只用到 17 项（一次冷启动的界面）。
- 仓库里还剩两个 `Canvas`：`FileList.qml` 的列头排序箭头与 `MediaPreview.qml` 的播放三角。
  两者都只有一个实例、都不在 delegate 里，§12.3 不覆盖，未动。

## 验证

- `cargo build -p dae-app` 通过（C++ 桥与 QML 资源）。
- **A/B 对比**：把 `HEAD` 的 `Glyph.qml`（Canvas）与新的 provider 栅格放进同一个
  10 kind × 4 尺寸（8/12/16/28 dp）网格，同色同背景抓图比较覆盖率：
  40 格里 36 格**逐像素相同**（IoU 1.000），`search` 的细圆环 0.78–0.87，但包围盒与
  着色像素数完全一致（差的只是 1 px 圆环上抗锯齿的边界判据，不是几何）。
- 应用内 `DAE_GLYPH_PERF=1` 跑真实界面：17 个标记各栅格一次，单次 0.05–0.55 ms，
  无重复栅格（缓存命中不打印）。
- 未测：macOS/Linux 渲染；12 万行滚动的帧时间（本次只改图标路径，列表 delegate 的
  `Canvas` 在 file-glyph 那一步就已经清掉）。
