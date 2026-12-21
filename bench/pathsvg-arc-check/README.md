# PathSvg 圆弧探针（proposal §12.3 备选路线）

proposal §13.4 要求先证明 `PathSvg` 对路径里的 `A` 圆弧命令有效，才能考虑
`Shape + PathSvg + CurveRenderer` 图标路线。这个目录就是那次验证的可复现版本。

只用 Qt 的 `qml.exe` 和一个无依赖的像素检查脚本；不依赖 Rust 构建或 GPU 之外的
服务。

## 怎么跑

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
cd bench\pathsvg-arc-check
qml.exe probe.qml -- --out out
bun check.mjs out
```

Unix 下对应 `qml probe.qml -- --out out; bun check.mjs out`。探针按当前显示
DPR 生成 640×360 dp 的 BMP，检查脚本从 BMP 尺寸自动推导 DPR，所以 100% / 125% /
150% 结果都能直接校验。`out/` 已忽略。

## 覆盖

`probe.qml` 用同一份几何分别跑 `Shape.CurveRenderer` 和 `Shape.GeometryRenderer`：
圆角填充里的圆与圆角矩形、椭圆（不同 `rx/ry`）、以及 Solar 线性图标的真实 24 网格
路径（`@solar-icons/static@2.5.0` 的 user 路径肩部；其 `<circle>` 以两条 `A` 圆弧
表示）。逐项断言：

- 绝对 `A` 与相对 `a` 半径 40 圆面积约 `π·40²·DPR²`，误差 ≤ 3%；
- 120×80、r20 圆角矩形面积约 `(120×80 − (4−π)·20²)·DPR²`；
- rx 50 / ry 25 椭圆面积约 `π·50·25·DPR²`；
- 紫色控制矩形面积精确等于 `80×60·DPR²`；
- 5 个填充色的包围盒、17 个内外/描边采样点，以及 Solar 图标的环与肩部描边都命中。

## 实测（2026-12-21，Windows 11 / Qt 6.12.1 / D3D11 / DPR 150%）

| 几何 | 理论像素（960×540） | CurveRenderer | GeometryRenderer |
|---|---:|---:|---:|
| 半径 40 圆（`A` / 绝对） | 11,310 | 11,280 | 11,232 |
| 半径 40 圆（`a` / 相对） | 11,310 | 11,280 | 11,232 |
| 圆角矩形 120×80，r20 | 20,827 | 20,796 | 20,820 |
| 椭圆 rx50 / ry25 | 8,836 | 8,764 | 8,780 |
| 紫色控制矩形 80×60 | 10,800 | 10,800 | 10,800 |

100% 与 150% 两轮均两渲染器 `PASS`；面积误差均 < 1%，包围盒和 17 个采样点全部
命中。`GeometryRenderer` 的同项数字略有差异，来自边缘抗锯齿分类，不是几何差异。

## 边界

本探针只回答「`PathSvg` 的 `A` 圆弧是否被支持」。它**不**证明：

- 自交路径在 `Winding` / `OddEven` 两种填充规则下的表现；
- `ShapePath.strokeWidth` 在 8–16 dp 下怎样保持 1.1–1.2 设备像素；
- 每个图标一个 `Shape` 节点相对当前 `image://glyph` 栅格缓存的显存、解析和帧时间成本。

后三项以及 8/12/16/28 dp 的光学 / 抗锯齿对照已于 2026-12-21 在
[`bench/shape-glyph-check`](../shape-glyph-check/README.md) 中实测（87 个 Material 标记、
3 个 DPR、两套 Shape 渲染器、合成 120,000 行列表 / 网格成本）：结论仍是当前图标走栅格缓存
（见 `docs/decisions/ui-glyph-raster-cache.md`）；Shape 只保留为少量缩放 / 变色 / 动画图标的
备选，真迁移前需要真实 delegate A/B 与 12 万行滚动测量。
