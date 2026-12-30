# 前端 QML 性能优化机会清单（第二轮）

> **日期：2026-12-30 · 基线：`77d089b5` · Qt 版本：Qt 6.12.1 · 状态：P0–P2（Step 1–6）已全部完成/收口（Step 4 复核不适用；Step 3、5、6 已实施并无头校验通过，Step 6 跨平台桌面菜单交互回归待手测）**
> 本文基于当前 `main`（`77d089b5`，Qt 6.12.1 + Qt Quick 壳 + `crates/dae-qt`）前端源码走查，在首轮优化（[`qml-performance-opportunities.md`](qml-performance-opportunities.md)，P0–P3 Step 1–6 已实施）及后续 AOT 集成与专项实测之后，梳理**仍具高收益的 QML 渲染、复用、热路径与 Qt 6.10–6.12 现代特性机会**。
>
> 与 [`qml-performance-opportunities.md`](qml-performance-opportunities.md)、[`../qml-aot.md`](../qml-aot.md)（§24–§25 `module dae.qml` 与热路径类型收紧，全树 AOT 覆盖率 **89.61%**，`16,936 / 18,900`，通过 `QV4_FAIL_ON_INVALID_AOT=1`）、[`idle-shimmer-animation.md`](idle-shimmer-animation.md)、[`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md) 及 [`grid-view-prewarm.md`](grid-view-prewarm.md) 互补：已落地基线不再重复建议，每一项均标明精确源码位置、根因、优化方案与验证门槛。

---

## 0. 结论先行

### 0.1 已落地基线（不重复建议）

- **AOT 与静态编译管线**：[`../qml-aot.md`](../qml-aot.md) §24–§25 已将 `dae.qml` 声明为独立 QML 模块并在 `apps/dae/build.rs` 完成 staging 编译，结合热路径属性/函数类型收紧与跨文件复合信号转发，AOT 覆盖率达到 **89.61%**（`16,936 / 18,900`，回退 `1,964`），`IsSignal::Yes` 归零，并通过 `QV4_FAIL_ON_INVALID_AOT=1` 运行时校验；全树 QML 文件已启用 `pragma ComponentBehavior: Bound`。
- **渲染与素材基础**：全仓库 **0 处 `Canvas`**；图标走 C++ `QQuickImageProvider` 栅格缓存（[`file-glyph-raster-cache.md`](file-glyph-raster-cache.md)、[`ui-glyph-raster-cache.md`](ui-glyph-raster-cache.md)）；阴影使用九宫格 `BorderImage`（[`Shadow.qml`](../../qml/Shadow.qml)）；`Glass.qml` 已默认采用 SDF shader 路径（`Theme.glassShader`）；`FileList` 具备可选 C++ `RowSelectionLayer` 与 `reuseItems: true`。
- **网格与空闲动画专项**：骨架屏 `Shimmer.running` 已绑定可见性（[`idle-shimmer-animation.md`](idle-shimmer-animation.md)）；`FileGrid` 缩略图按视口上下各 1 行激活（[`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md)），`cacheBuffer` 收敛为 1 行并支持空闲预热（[`grid-view-prewarm.md`](grid-view-prewarm.md)）。
- **弹窗与测字基础**：[`LazySurface.qml`](../../qml/LazySurface.qml) 延迟挂载对话框与副面板；[`Menu.qml`](../../qml/Menu.qml#L46) 已通过 `everOpened` 延迟挂载 `popupContentLoader` 与 `submenuContentLoader`；[`crates/dae-qt/cpp/window.h`](../../crates/dae-qt/cpp/window.h#L2498-L2582) 的 `dae_qt_measure_advance` 已在 GUI 线程维护 16 项 `QFontMetricsF` 缓存。

### 0.2 分步优化总览（P0–P2）

| 优先级 / 步骤 | 主题 | 主要涉及文件 | 现状瓶颈 / 隐患 | 优化方向 | 预期收益与验收门槛 |
|---:|---|---|---|---|---|
| **P0 · Step 1** | `FileGrid` 缩略图圆角去除双离屏 FBO 与 `MultiEffect` 遮罩 | `FileGrid.qml`、`crates/dae-qt/cpp/m3_items.{h,cpp}`、`crates/dae-qt/cpp/shaders/rounded_image.{vert,frag}`、`crates/dae-qt/build.rs`、`qml/dae/m3/m3.qmltypes` | `thumbMask` 与 `thumbImage` 同时开启 `layer.enabled: true` 并叠加 `MultiEffect` 遮罩；40 个可见缩略图即常驻 ~80 张离屏纹理 + 40 次独立 pass，完全打断合批 | 新增 `--batchable` 圆角 SDF C++ 控件 `dae.m3/RoundedImage 1.0`（含软件后端 `QPainter` 缓存回退）替换双 FBO 与 `MultiEffect` | **已实施并验证**：Software 与真实 GPU RHI（OpenGL ES 3.2）17/17 像素与异步取消断言全过；`DAE_QML_LINT=1`/`TYPEC=1`/`AOT=1` release 通过，`dae-core` 729 passed / `dae-qt` 322 passed，`a11y:audit` 0 问题，`QV4_FAIL_ON_INVALID_AOT=1` 通过（release `first-frame` `175.66 ms`）；真实大目录 `QSG_VISUALIZE=batches` 与 1,200 图滚动帧时间仍可按需补充基准 |
| **P0 · Step 2** | 补齐 `FileGrid` 复用动画守卫、消除 `onReused` 匿名闭包与内联 `Component` | `FileGrid.qml`、`FileListRowDelegate.qml`、`ListRow.qml`、`ColumnView.qml` | `FileGrid` delegate 缺 `reusing` 守卫，`Behavior on color` 在滚动复用时误触动画；`FileListRowDelegate`/`ListRow` 在 `onReused` 分配匿名闭包；`ColumnView` 在 delegate 内联 `Component { DashedFrame }` | 为 `FileGrid` 补 `reusing` 与具名 `finishReuse()`；将 `FileListRowDelegate`/`ListRow` 改为具名 `finishReuse()`；把 `ColumnView` 的 `DashedFrame` `Component` 外提复用 | **已实施并验证**：`qmltestrunner` 实测 `ListRow` 滚动复用 3/3 通过（`activeChecked=4 pooledChecked=1 reusedAny=true`）；`LoadClosure` 已消除、`finishReuse()` 与 `onPooled` 全部 `codegenResult=0`；全静态门禁与 release `QV4_FAIL_ON_INVALID_AOT=1` 通过 |
| **P1 · Step 3** | `FileListRowDelegate` 热路径瘦身：测字边界、冷态子树按需加载与去 JS/正则/JSON 回退 | `crates/dae-qt/cpp/m3_items.{h,cpp}`、`crates/dae-qt/cpp/window.h`、`qml/dae/m3/m3.qmltypes`、`FileListRowDelegate.qml`、`FileList.qml` | `measureAdvance` 虽有 C++ 16 项缓存，但每次仍经 `qtbridge`→Rust UTF-8→`cxx`→`QString` 往返、加锁并查 `QGuiApplication::font().family()`，且快跳过阈值偏保守（`typeRow * 2`）；每行常驻 `treeDisclosure`/`rowTrailing`/`tagsCell` 冷态子树；存在 `new Date()`、正则与绑定内 `JSON.parse` | 新增 C++ QML 单例 `dae.m3/TextHelper 1.0`（缓存 `QFontMetricsF` + 字体变更失效、ASCII `1.0×` 保守快跳过、按天缓存本地相对时间、前缀远程协议判定及 JSON 对象解析）；冷态子树迁入 `Loader`；`parsedCustomValues` 在无自定义列时跳过解析 | **已实施并无头验证**：`TextHelper` 36/36 断言全过；`FileListRowDelegate.qml` AOT 升至 `354/369`（`95.9%`，回退 `17→15`），`parsedCustomValues`/`cloudPath`/`truncated` 全 `codegenResult=0`；`FileList.qml` 升至 `381/498`（`76.5%`），`relativeTime`/`fullTimestamp` 全 `codegenResult=0`；全静态门禁、`dae-qt` 322 passed、`a11y:audit` 0 问题及 `QV4_FAIL_ON_INVALID_AOT=1` 通过（大目录 `qmlprofiler` 对比可按需补测） |
| **P1 · Step 4** | `Glass.qml` 强模糊离屏纹理降采样与固态回退取消 `clip: true` | `Glass.qml` | 根节点无条件 `clip: true`，关闭磨砂或 `Locator` 递归纯色回退时仍打断合批；默认 SDF 路径同时持有 `grab` 与 `blurredTextureLoader` 两个全 DPR `live: true` `ShaderEffectSource` | **复核不适用**：与 [`linux-performance-opportunities-round5.md`](linux-performance-opportunities-round5.md) §9.2 一致，全仓 0 处 `Glass { ... }` 实例，所有浮层均已迁移至顶层窗口原生背景模糊（`BackdropWindow.qml` / `Menu.qml`） | **复核不适用（N/A）**：未修改 `Glass.qml` 或 `apps/dae/build.rs`；`Glass.qml`/`glass.frag` 仅作为历史备用组件保留在打包列表中 |
| **P2 · Step 5** | 启用 Qt 6.10–6.12 `final property` 与 C++ `Q_PROPERTY(... FINAL)` 收割剩余 AOT 覆盖率 | `Tab.qml`、`Theme.qml`、`FileList.qml`、`Inspector.qml`、`ShellWindow.qml`、`ColumnView.qml`、`OverviewView.qml`、`ShellToolbar.qml`、`crates/dae-qt/cpp/{m3_items,preview_host,terminal_item}.h`、`qml/dae/{m3,terminal}/*.qmltypes` | 全库 0 处 QML `final`/`virtual`/`override` 与 0 处 C++ `FINAL`/`isFinal: true`；QML 与 C++/Rust 侧共 122 处 `shadowable base type`（含 `Tab::listing` 35 处）导致 AOT 回退 | 给高频不可覆写 QML 属性加 `final`（`ShellToolbar.locator` 由 alias 改为 `final readonly property Locator locator: omniboxLocator`）；53 个 C++ `Q_PROPERTY` 加 `FINAL` 并同步手写 `.qmltypes`；未改动 `apps/dae/build.rs`（`qtbridge 0.4.1` 无 `setFinal(true)`） | **已实施并无头验证**：全树 AOT `16,947/18,911`（`89.61%`）→ **`17,007/18,912`（`89.93%`）**（回退 `1,964→1,905`）；`shadowable` **`122→51`**（QML 属性归零）；`DAE_QML_LINT=1`/`TYPEC=1`/`AOT=1`、`IsSignal::Yes=0`、`dae-qt` 322 passed、`a11y:audit` 0 问题及 `QV4_FAIL_ON_INVALID_AOT=1`（`first-frame` `305.25 ms`）全过 |
| **P2 · Step 6** | 收敛 `ShellWindow` 顶层预创建的 8 个菜单外壳（16 个常驻 `QQuickWindow`） | `ShellWindow.qml`、`ShellTabController.qml`、`ShellSearchController.qml`、`ShellActionRouter.qml` | 尽管内容已在 `everOpened` `Loader` 内，但每个 `Menu` 仍预建 2 个 `Window`（`popupWindow` 与 `submenuWindow`）；每个 `ShellWindow` 声明 8 个菜单实例即预建 **16 个隐藏 `QQuickWindow`** 且首次打开后常驻 | 将 6 个同质 `Menu` 合并为一个 `LazySurface` 共享菜单宿主（`sharedMenuSurface`），`DisplayMenu`/`FilterMenu` 也接入 `LazySurface` 按需创建（未改动 `Menu.qml` 内部弹窗逻辑） | **已实施并无头验证**：每窗预建菜单 `QQuickWindow` **`16 → 0`**、最坏常驻 **`16 → 6`**；debug `DAE_QML_LINT=1`/`TYPEC=1`/`AOT=1`、release `DAE_QML_AOT=1`、`IsSignal::Yes=0`、QML 自有 `shadowable=0`、`dae-qt` 322 passed、`a11y:audit` 0 问题及 debug/release `QV4_FAIL_ON_INVALID_AOT=1`（release `first-frame` `178.56 ms`）全过；跨平台桌面菜单交互回归待手测 |

---

## 1. [P0 · Step 1] `FileGrid` 缩略图圆角去除双离屏 FBO 与 `MultiEffect` 遮罩

### 现状与根因

- 位置：[`qml/FileGrid.qml`](../../qml/FileGrid.qml#L349-L386)（对照 [`qml/Glass.qml`](../../qml/Glass.qml#L298-L335)、[`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h)）。
- `thumbCardComponent` 为了给缩略图裁出圆角，在 `root.cardInsetRadius > 0 && thumbImage.status === Image.Ready` 时，同时对 `thumbMask`（`#L354`）和 `thumbImage`（`#L376`）开启了 `layer.enabled: true`，并在 `thumbImage` 上挂了 `layer.effect: MultiEffect`（`#L378-L385`）。
- 在图片/视频目录中，按同屏 ~40 个可见缩略图估算，这会额外分配 **~80 张离屏 FBO 纹理**并触发 **40 次独立 `MultiEffect` 渲染 pass**，彻底打断 Scene Graph 合批，在快速滚动与高分屏下显著抬高显存占用与 GPU 帧时间。

### 优化方案

1. 沿用 [`Glass.qml`](../../qml/Glass.qml#L298-L335) 已验证的圆角 SDF 思路，移除 `thumbMask`、`thumbImage.layer.enabled` 与 `MultiEffect` 遮罩。
2. 优先方案：在 [`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h) 中实现一个轻量的 C++ `RoundedImage` / 自定义 `QSGMaterial` 节点，配合 `--batchable` 烘焙的圆角 SDF fragment shader（支持 `PreserveAspectCrop` 与异步解码纹理输入），做到 **0 额外离屏 FBO、0 `MultiEffect`、同屏缩略图可合批绘制**。
3. 备选方案：若需先快速验证视觉效果，可先在 QML 侧使用单个圆角 SDF shader 替换双层 `layer.enabled` + `MultiEffect`，再视合批收益决定是否下沉到 C++。

### 实测与验收门槛（已实施，无头校验通过）

- **已实施改动**：
  - 新增 [`crates/dae-qt/cpp/shaders/rounded_image.vert`](../../crates/dae-qt/cpp/shaders/rounded_image.vert)、[`rounded_image.frag`](../../crates/dae-qt/cpp/shaders/rounded_image.frag) 及预烘焙 `.qsb`（`qsb --qt6 --batchable`，UBO 偏移 `0/64/68/72/76/80`，总长 `84` 字节）；
  - 在 [`crates/dae-qt/build.rs`](../../crates/dae-qt/build.rs) 抽象 `bake_shader_resource` 并新增 `bake_m3_shaders`（prefix `/dae-m3`，`dae_m3_shaders`）；
  - 在 [`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h) / [`m3_items.cpp`](../../crates/dae-qt/cpp/m3_items.cpp) 实现并注册 `dae.m3/RoundedImage 1.0`（`RoundedImageItem`，含安全异步 `QQuickImageResponse` 生命周期、`PreserveAspectCrop` UV 映射、预乘 Alpha 归一化及软件后端 `QPainter` 缓存回退），同步更新 [`qml/dae/m3/m3.qmltypes`](../../qml/dae/m3/m3.qmltypes)；
  - [`qml/FileGrid.qml`](../../qml/FileGrid.qml) 移除 `import QtQuick.Effects`、`thumbMask` 与 `MultiEffect`，改为 `dae.m3 1.0` 的 `RoundedImage`。
- **已验证**：
  - **`RoundedImage` 像素与异步生命周期验证（独立 Qt 6 测试 harness，Software + 真实 GPU RHI OpenGL）**：
    - Software 后端（`QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software`）：17/17 断言通过；
    - 真实 GPU RHI 后端（`QT_QPA_PLATFORM=wayland QT_QUICK_BACKEND=rhi QSG_RHI_BACKEND=opengl`，NVIDIA GeForce RTX 4060 Laptop GPU，OpenGL ES 3.2，threaded render loop，`isApiRhiBased=1`）：17/17 断言通过——平移位置 `(73, 59)` 下 4 个圆角精确裁切为背景蓝 `rgb(0,0,255)`、中心与四边中点为绿 `rgb(0,255,0)`（16:9 宽图左右红边被 `PreserveAspectCrop` 完整裁除），第二兄弟节点 `(210, 100)` 正常渲染，未预乘 50% 白图叠加蓝背景合成 `rgb(128,128,255)`，切换/清空 `source` 时 `ready` 同步归 `false` 并恢复背景色，飞行中销毁对象无崩溃/UAF（`cancelled=1 finished=1`）；
  - `DAE_QML_LINT=1 DAE_QML_TYPEC=1 DAE_QML_AOT=1 cargo build --package dae-app`：通过（`2m32s`，零 `qmllint` 警告与 `qmltc`/`qmlcachegen`/C++ 错误）；
  - `DAE_QML_LINT=1 DAE_QML_TYPEC=1 DAE_QML_AOT=1 cargo build --release --package dae-app`：通过（`4m38s`，`target/release/dae` `153M`）；
  - `cargo test --package dae-core --lib`：`729 passed; 0 failed; 38 ignored`（`2.36s`）；
  - `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：`322 passed; 0 failed; 11 ignored`（`3.16s`）；
  - `node scripts/a11y-audit.mjs --baseline`：`0` 新增/已知无障碍问题；
  - `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 timeout 8 ./target/debug/dae`：到达 `first-frame`（`281.47 ms`；`qml-root-completed` `246.65 ms`、`qml-loaded` `254.83 ms`、`qml-first-model` `272.58 ms`、`qml-first-list` `281.66 ms`），零 `AOT lookup signatures validation failed`，`EXIT=124`；
  - `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 timeout 8 ./target/release/dae`：到达 `first-frame`（`175.66 ms`；`qml-root-completed` `148.93 ms`、`qml-loaded` `158.75 ms`、`qml-first-model` `169.75 ms`、`qml-first-list` `175.72 ms`），零 `AOT lookup signatures validation failed`，`EXIT=124`；
  - `IsSignal::Yes` 在生成 `qmlcache/*.cpp` 中为 `0`；`FileGrid.qml` 的 `sourceEdge` / `pixelRatio` 均为 `codegenResult=0`。
- **可选后续基准**：
  - 在 1,200 张图片真实目录下采集 `QSG_VISUALIZE=batches` 合批对比与滚动帧时间数据。

---

## 2. [P0 · Step 2] 补齐 `FileGrid` 复用动画守卫、消除 `onReused` 匿名闭包与内联 `Component`

### 现状与根因

1. **`FileGrid` 复用时缺少 `reusing` 守卫**：[`qml/FileGrid.qml`](../../qml/FileGrid.qml#L828-L866) 的 delegate 虽然实现了 `GridView.onPooled` / `GridView.onReused`（`#L828-L836`），但未维护 `reusing` 状态；其背景底板 `Behavior on color`（`#L863-L866`）仅判断 `enabled: Theme.motion`。当带选中态或悬停态的格子被回收并绑定给新条目时，会误触发 `ColorAnimation`，在快速滚动中制造闪烁与额外帧唤醒。
2. **`onReused` 每次复用都分配匿名闭包**：[`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L94-L109)（`#L106`）与 [`qml/ListRow.qml`](../../qml/ListRow.qml#L38-L50)（`#L45`）在 `ListView.onReused` 内调用 `Qt.callLater(function () { ... })`，列表滚动时每复用一行都会分配一个新的 JS 闭包，同时导致相应处理器从 AOT 回退到解释执行。
3. **`ColumnView` 在 delegate 内联声明 `Component`**：[`qml/ColumnView.qml`](../../qml/ColumnView.qml#L964-L976) 在每行 `ListRow` 的 `Loader` 上直接内联 `sourceComponent: Component { DashedFrame { ... } }`，而不是像 `FileGrid.qml` 那样在外层共享同一个 `Component` 定义。

### 优化方案

1. 在 [`qml/FileGrid.qml`](../../qml/FileGrid.qml#L828-L866) delegate 上补充 `property bool reusing: false` 与具名方法 `function finishReuse(): void { cell.reusing = false }`，`onPooled` 置 `reusing = true`，`onReused` 置 `reusing = true` 并调用 `Qt.callLater(cell.finishReuse)`；将 `Behavior on color` 的 `enabled` 改为 `Theme.motion && !cell.reusing`。
2. 在 [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L106) 与 [`qml/ListRow.qml`](../../qml/ListRow.qml#L45) 中将 `Qt.callLater(function () { ... })` 替换为具名 `finishReuse(): void` 方法调用（如 `Qt.callLater(row.finishReuse)`）。
3. 将 [`qml/ColumnView.qml`](../../qml/ColumnView.qml#L964-L976) 中的 `Component { DashedFrame { ... } }` 提取到视图外层并由各行 `Loader` 共享引用。

### 实测与验收门槛（已实施，无头校验通过）

- **已实施改动**：
  - [`qml/FileGrid.qml`](../../qml/FileGrid.qml)：delegate 新增 `reusing` 与具名 `finishReuse(): void`，`onPooled`/`onReused` 维护状态并调用 `Qt.callLater(cell.finishReuse)`，背景 `Behavior on color` 门控改为 `Theme.motion && !cell.reusing`；
  - [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml) 与 [`qml/ListRow.qml`](../../qml/ListRow.qml)：新增具名 `finishReuse(): void`，`ListView.onReused` 改调 `Qt.callLater(row.finishReuse)` 消除匿名闭包分配；
  - [`qml/ColumnView.qml`](../../qml/ColumnView.qml)：将 `DashedFrame` 的内联 `Component` 外提到 `root` 的 `dropBlockedFrameComponent` 共享复用。
- **行为与 `.aotstats` 验证（Qt 6.12.1）**：
  - `qmltestrunner`（`ListRow.qml` + `ListView { reuseItems: true }`）：`3 passed; 0 failed`（`activeChecked=4 pooledChecked=1 reusedAny=true`），确认 `onReused` 期间 `reusing=true`、`finishReuse()` 后恢复 `false`，池中行保持 `reusing=true`；
  - `FileGrid.qml`：`299 / 326`（`91.7%`，回退 `27`；相比 §25 `304 / 328` 移除了 `thumbMask` + `MultiEffect` 绑定，新增 `finishReuse`）；`finishReuse`/`onPooled` 为 `codegenResult=0`；
  - `FileListRowDelegate.qml`：`344 / 361`（`95.3%`，回退 `17`；相比 §25 `343 / 360`）；`finishReuse`/`onPooled` 为 `codegenResult=0`；
  - `ListRow.qml`：`121 / 122`（`99.2%`，回退 `1`；相比 §25 编译数 `120`）；`finishReuse`/`onPooled` 为 `codegenResult=0`；
  - `ColumnView.qml`：`259 / 291`（`89.0%`，回退 `32`；相比 §25 `258 / 290`）；`onPooled`/`onReused` 均为 `codegenResult=0`；
  - 全树 `qml_*.qml.cpp` AOT 编译入口数：`16,936` → `16,934`（`FileGrid` 净减 5，其余 3 个文件各 `+1`）；3 个修改文件的 `LoadClosure` 均已消除（`onReused` 中剩余的 `codegenResult=2` 仅来自 `Qt.callLater(fn)` 对函数属性的查找限制）。

---

## 3. [P1 · Step 3] `FileListRowDelegate` 热路径瘦身：测字边界、冷态子树按需加载与去 JS/正则/JSON 回退

### 现状与根因

1. **`Shell.measureAdvance` 跨语言边界与保守快跳过阈值**：
   - [`crates/dae-qt/cpp/window.h`](../../crates/dae-qt/cpp/window.h#L2498-L2582) 的 `dae_qt_measure_advance` **已经在 GUI 线程实现了 16 项 `QFontMetricsF` 缓存**，但从 [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L171) 每次调用仍需走完 QML → `qtbridge`（`QString` 转 Rust `String` UTF-8）→ `cxx`（`rust::Str`）→ `QString::fromUtf8` 的完整往返，进入 `QMutexLocker`，并每次查询 `QGuiApplication::font().family()`。
   - 同时 [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L169) 的快跳过判断 `stemText.length * (Theme.typeRow * 2) <= stemBudget` 按约 2 倍字号（~26 px/字符）估算，导致普通 ASCII 文件名超过约 12 个字符就会在滚动时同步调用 `measureAdvance`。
2. **冷态子树仍在每个复用行内常驻**：在 `cacheBuffer: 800` 下同时驻留数十～上百行，但即使未开启树形展开、文件夹对比或标签列，每行仍会提前实例化：
   - `treeDisclosure`（[`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L252-L294)，含 `Glyph` + `MouseArea`）；
   - `rowTrailing`（[`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L475-L525)，含 `rowCompareBadge` 与 2 个 `Text`）；
   - `tagsCell`（[`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L744-L833)，两套嵌套 `Rectangle + Row + Text` 标签胶囊）。
3. **热路径中仍残留阻止 AOT 与触发 JS 分配的写法**：
   - [`qml/FileList.qml`](../../qml/FileList.qml#L506-L552) 的 `relativeTime(milliseconds)` 在每行绑定/复用时都会构造 `new Date()`，且受 JS 日期对象限制无法完全 AOT。
   - [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L133-L135) 的 `cloudPath` 使用正则 `/^(cloud|webdav|webdavs|sftp|ftp|smb):\/\//i.test(row.filePath)`。
   - [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml#L48-L56) 的 `parsedCustomValues` 在属性绑定中直接执行 `try { JSON.parse(row.customValues) }`（即使未显示自定义列，只要 `customValues` 非空仍会解析，且 `try/catch` + `JSON.parse` 都会回退）。

### 优化方案

1. **收短测字调用链并收紧快跳过估算**：
   - 将 `measureAdvance` 直接作为 C++ QML 单例方法暴露（避开 Rust UTF-8 往返），通过监听应用字体变更信号清空缓存，消除每次探测的 `QGuiApplication::font().family()` 调用与不必要的锁开销。
   - 对纯 ASCII 与含非 ASCII 字符分别采用更合理的保守字符宽估算，减少常规英文文件名命中 `measureAdvance` 的比例。
2. **冷态子树改用 `Loader` 按需挂载**：
   - `treeDisclosure` 由 `row.fileList !== null && row.fileList.treeActive && row.isDir` 门控；
   - `rowTrailing` / `rowCompareBadge` 由 `row.compareLabel !== "" || row.warningText !== ""` 门控；
   - `tagsCell` 内部胶囊内容由 `row.fileList !== null && row.fileList.showTagsCol && row.tagNamesList.length > 0` 门控。
3. **消除热路径正则、JS `Date` 与无谓 `JSON.parse`**：
   - `cloudPath` 改为基于前缀 `startsWith` 判断，或直接下沉为模型布尔 role。
   - 将 `relativeTime` 格式化（或按天分桶缓存字符串）下沉到 Rust 模型/辅助接口。
   - `parsedCustomValues` 在 `row.fileList === null || row.fileList.shownCustomColumns.length === 0` 时直接返回 `null`；后续可评估由模型按列直接暴露自定义列值以彻底移除逐行 `JSON.parse`。

### 实测与验收门槛（已实施，无头校验通过）

- **已实施改动**：
  - 在 [`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h) / [`m3_items.cpp`](../../crates/dae-qt/cpp/m3_items.cpp) 新增并注册 C++ QML 单例 `dae.m3/TextHelper 1.0`（同步更新 [`qml/dae/m3/m3.qmltypes`](../../qml/dae/m3/m3.qmltypes)），提供 `measureAdvance`（GUI 线程无锁 16 项 `QFontMetricsF` 缓存，配合 `QEvent::ApplicationFontChange` 与 [`crates/dae-qt/cpp/window.h`](../../crates/dae-qt/cpp/window.h) 的 `dae_qt_notify_app_font_changed()` 失效）、`textExceedsBudget`（纯 ASCII `1.0× pixelSize` 保守快跳过）、`formatRelativeTime` / `formatFullTimestamp`（缓存日界、按 locale 缓存周几与长日期标签，并防护 `0`/负/`NaN`/超大值）、`isRemoteUri`（大小写不敏感前缀匹配）与 `parseJsonObject`（保留 `Shell.measureAdvance` 供 Rust 单测兼容）；
  - [`qml/FileList.qml`](../../qml/FileList.qml)：`remote` 与 `extensionAdvance`/`relativeTime`/`fullTimestamp` 改调 `TextHelper`，新增 `hasCustomColumns`、`absoluteTimestamps`、`localeTag`、`yesterdayTemplate`；
  - [`qml/FileListRowDelegate.qml`](../../qml/FileListRowDelegate.qml)：`parsedCustomValues` 在无自定义列时直接返回 `null` 并走 `TextHelper.parseJsonObject`，`cloudPath` 与 `truncated` 改调 `TextHelper.isRemoteUri`/`textExceedsBudget`，`modifiedCell`/`createdCell` 与 tooltip 改调 `TextHelper`，冷态子树 `treeDisclosure`、`rowTrailing` 与 `tagsCell` 内部胶囊内容全部迁入 `Loader`。
- **已验证**：
  - 独立 C++ `TextHelper` 单测（36 项断言）：全过（测字/快跳过/字体变更失效/相对时间 `zh-CN` & `en` 与边界值/`isRemoteUri`/`parseJsonObject`）；
  - `.aotstats` 对比（Qt 6.12.1）：
    - `FileListRowDelegate.qml`：`344 / 361`（`95.3%`，回退 `17`）→ **`354 / 369`（`95.9%`，回退 `15`）**；`parsedCustomValues`/`cloudPath`/`truncated` 全部 `codegenResult=0`；
    - `FileList.qml`：`378 / 496`（`76.2%`，回退 `118`）→ **`381 / 498`（`76.5%`，回退 `117`）**；`relativeTime`/`fullTimestamp` 全部 `codegenResult=0`（`remote` 仍受 `Tab::listing` 的 `shadowable base type` 限制，属 P2 · Step 5）；
  - `IsSignal::Yes` 在生成 `qmlcache/*.cpp` 中为 `0`；
  - `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app`：通过（`2m35s`，零 `qmllint` 警告与 `qmltc`/`qmlcachegen`/C++ 错误）；
  - `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：`322 passed; 0 failed; 11 ignored`（`3.19s`）；
  - `node scripts/a11y-audit.mjs --baseline`：`0` 新增/已知无障碍问题；
  - `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 timeout 8 ./target/debug/dae`：到达 `first-frame`（`323.28 ms`；`qml-root-completed` `278.62 ms`、`qml-loaded` `291.60 ms`、`qml-first-model` `293.21 ms`、`qml-first-list` `304.40 ms`），零 `AOT lookup signatures validation failed`，`EXIT=124`。
- **可选后续基准**：
  - 在 10,000+ 文件真实目录下采集 `qmlprofiler` 的 delegate 创建耗时与 `Binding` 求值对比。

---

## 4. [P1 · Step 4] `Glass.qml` 强模糊离屏纹理降采样与固态回退取消 `clip: true`

### 现状与根因

- 位置：[`qml/Glass.qml`](../../qml/Glass.qml#L53)、[`qml/Glass.qml`](../../qml/Glass.qml#L153-L206)。
1. 根节点无条件声明 `clip: true`（`#L53`）。即使 `root.blurActive === false`（用户关闭毛玻璃，或 `Locator` 等位于 `daeGlassScene` 内触发递归回退为纯色底板），该 `Item` 依然开启裁剪并打断 Scene Graph 合批。
2. 在默认 `Theme.glassShader` 路径中，先由 `grab`（全 DPR `ShaderEffectSource`，`live: true`）抓取场景，经 `MultiEffect`（`blurMax: 64`）强模糊后，再由 `blurredTextureLoader`（第二个全 DPR `ShaderEffectSource`，`live: true`）离屏抓拍一次供 `frost`（`ShaderEffect`）采样。`blurMax: 64` 的强模糊本身已抹除高频细节，两张 FBO 都维持全 DPR 与每帧 `live: true` 明显浪费显存与片元填充率。

### 优化方案

1. 将 [`qml/Glass.qml`](../../qml/Glass.qml#L53) 的 `clip: true` 改为 `clip: root.blurActive`。
2. 对 `blurredTextureLoader`（并评估对 `grab`）将 `textureSize` 降采样到 `0.5 * dpr`，理论显存与填充率可降约 **75%**；改动前需通过 `bench/glass-pixel-compare` 核验圆角边缘与色带（dither）效果。
3. 针对模态弹窗等背后画面静止的浮层，评估提供静态背景模式（`live: false`，仅在显示或几何/场景变化时调用 `scheduleUpdate()`），避免无关动画触发每帧背景重抓。

### 复核结论（2026-12-30：不适用，未改动代码）

与 [`linux-performance-opportunities-round5.md`](linux-performance-opportunities-round5.md) §9.2 及 [`../ui-redesign/m3-2026.md`](../ui-redesign/m3-2026.md#L298) 的结论一致，[`qml/Glass.qml`](../../qml/Glass.qml) 在当前主干中**没有任何运行时实例**（`rg "Glass\s*\{"` 0 命中）：

- 所有浮层已迁移至 OS 顶层窗口原生背景模糊：[`qml/BackdropWindow.qml`](../../qml/BackdropWindow.qml)（`Locator`、`ModalOverlay`/`Dialog`、`ToolTip`、`Toast`、`TransferQueue`、`StatusCenter`、`GitPanel`）与 [`qml/Menu.qml`](../../qml/Menu.qml#L893-L895)（`Shell.applyPopupBackdrop`），由合成器 `ext-background-effect-v1` / Windows DWM Acrylic / macOS `NSVisualEffectView` 直接完成模糊。
- [`qml/Glass.qml`](../../qml/Glass.qml) 与 [`qml/shaders/glass.frag`](../../qml/shaders/glass.frag) 仅作为历史备用组件保留在 [`apps/dae/build.rs`](../../apps/dae/build.rs#L144) 与 [`apps/dae/build.rs`](../../apps/dae/build.rs#L1052) 中参与打包编译；按原方案修改 `Glass.qml` 不会带来运行时收益，本步标记为**复核不适用（N/A）**，未改动 `qml/Glass.qml` 或 `apps/dae/build.rs`。

---

## 5. [P2 · Step 5] 启用 Qt 6.10–6.12 `final property` 与 C++ `Q_PROPERTY(... FINAL)` 收割剩余 AOT 覆盖率

### 现状与根因

- 涉及文件：[`qml/Tab.qml`](../../qml/Tab.qml#L33-L35)、[`qml/Theme.qml`](../../qml/Theme.qml)、[`qml/FileList.qml`](../../qml/FileList.qml)、[`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h#L43-L313)、[`crates/dae-qt/cpp/preview_host.h`](../../crates/dae-qt/cpp/preview_host.h#L37-L45)、[`crates/dae-qt/cpp/terminal_item.h`](../../crates/dae-qt/cpp/terminal_item.h)、[`crates/dae-qt/cpp/activation.h`](../../crates/dae-qt/cpp/activation.h)、[`qml/dae/m3/m3.qmltypes`](../../qml/dae/m3/m3.qmltypes)、[`qml/dae/terminal/terminal.qmltypes`](../../qml/dae/terminal/terminal.qmltypes)、[`qml/dae/activation/activation.qmltypes`](../../qml/dae/activation/activation.qmltypes)、[`apps/dae/build.rs`](../../apps/dae/build.rs#L949-L961)。
- 目前全仓库 **0 处**使用 QML `final` / `virtual` / `override` 关键字，也 **0 处**使用 C++ `Q_PROPERTY(... FINAL)` 或 `.qmltypes` 中的 `isFinal: true`。
- 正如 [`../qml-aot.md`](../qml-aot.md) §25 统计，`shadowable base type`（含 `Tab::listing` 在内的 35 处）仍是剩余回退项之一：引擎无法在编译期确认属性不会被派生类型遮蔽，因此只能回退字节码或生成动态查表检查。

### 优化方案

1. 在 `Tab.qml`、`Theme.qml`、`FileList.qml` 等明确不会被子组件遮蔽的高频属性上启用 Qt 6.10+ `final property`（确需被子类型覆写的少数属性显式使用 Qt 6.11+ `virtual` / `override`）。
2. 为 C++ 自绘控件与宿主类型（`m3_items.h`、`preview_host.h`、`terminal_item.h`、`activation.h`）的 `Q_PROPERTY` 声明补充 `FINAL`，并同步在手写的 `qml/dae/{m3,terminal,activation}/*.qmltypes` 中标出 `isFinal: true`。
3. **关键约束（Rust `qtbridge`）**：在 [`apps/dae/build.rs`](../../apps/dae/build.rs#L949-L961) 合成的 `plugin.qmltypes` 中，**切勿在运行时元对象未同步调用 `setFinal(true)` 前单边输出 `isFinal: true`**；否则 `QV4_FAIL_ON_INVALID_AOT=1` 会因静态元数据与运行时 `QMetaProperty::isFinal()` 不一致而中止启动。若要对 Rust 桥接属性启用 `isFinal`，需先确认/扩展 `qtbridge` 运行时支持。

### 实测与验收门槛（已实施，无头校验通过）

- **已实施改动**：
  - **C++ `Q_PROPERTY(... FINAL)` 与手写 `.qmltypes` 1:1 同步**（共 53 个属性）：
    - [`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h)：36 个属性（`M3ProgressItem` 8、`M3LoaderItem` 4、`ChromeTabShape` 6、`InkRippleItem` 3、`ChromeSpinnerItem` 4、`RowSelectionLayerItem` 6、`RoundedImageItem` 5；`TextHelper` 无 `Q_PROPERTY`）；
    - [`crates/dae-qt/cpp/preview_host.h`](../../crates/dae-qt/cpp/preview_host.h)：`NativePreviewHost` 9 个属性；
    - [`crates/dae-qt/cpp/terminal_item.h`](../../crates/dae-qt/cpp/terminal_item.h)：`TerminalItem` 8 个属性（保持 CRLF）；
    - [`qml/dae/m3/m3.qmltypes`](../../qml/dae/m3/m3.qmltypes)（45 处）与 [`qml/dae/terminal/terminal.qmltypes`](../../qml/dae/terminal/terminal.qmltypes)（8 处）同步添加 `isFinal: true`；`activation.h` 无 `Q_PROPERTY`，未改动；
    - **未改动 [`apps/dae/build.rs`](../../apps/dae/build.rs)**：`qtbridge 0.4.1` 无 `setFinal(true)` 支持，不能在合成 `plugin.qmltypes` 单边标记 `isFinal: true`。
  - **QML `final property` / `final readonly property`**（共 453 个声明）：
    - [`qml/Tab.qml`](../../qml/Tab.qml)：全部 19 个根属性（含 `listing`、`nameSearch`、`contentSearch`，保持 CRLF）；
    - [`qml/Theme.qml`](../../qml/Theme.qml)：全部 196 个根属性（`pragma Singleton`）；
    - [`qml/FileList.qml`](../../qml/FileList.qml)：全部 111 个非 alias 根属性（保留 13 个 `property alias`）；
    - [`qml/Inspector.qml`](../../qml/Inspector.qml)：全部 93 个根属性；
    - [`qml/ShellWindow.qml`](../../qml/ShellWindow.qml)：31 个高频/可遮蔽根属性（`tabs`、`closedTabs`、`splitTabs`、`splitTab`、`archivePendingTab`、`searchQuery`、`confirmTrashIds`、`activeTab`、`activePath`、`gitListing`、`trashActive`、`overviewActive`、`settingsActive`、`folderActive`、`remoteLocation`、`searchActive`、`flattenActive`、`actionList`、`actionCount`、`contextTab`、`searchBusy`、`canGoBack`、`canGoForward`、`modalOpen`、`splitList`、`splitLocator`、`contextList`、`splitActive`、`splitFocused`、`dark`、`narrowWindow`）；
    - [`qml/ColumnView.qml`](../../qml/ColumnView.qml)：`ColumnPane.listing`；
    - [`qml/OverviewView.qml`](../../qml/OverviewView.qml)：`OverviewSection.firstEntry`；
    - [`qml/ShellToolbar.qml`](../../qml/ShellToolbar.qml)：`locator` alias 改为 `final readonly property Locator locator: omniboxLocator`（子 `Locator` 同步改名 `id: omniboxLocator`）。
- **`.aotstats` 对比（Qt 6.12.1，130 个 staging `.qml` 文件）**：
  - 全树 AOT 覆盖率：`16,947 / 18,911`（`89.61%`，回退 `1,964`）→ **`17,007 / 18,912`（`89.93%`，回退 `1,905`，`+60` 编译 / `−59` 回退）**；
  - `shadowable base type` 总数：**`122` → `51`（`−71`）**，QML 自有属性 `shadowable` **归零（`0`）**；
  - 剩余 `51` 处来源拆解：方法返回值 `28`（`shortcutSelection` 11、`mapToItem` 4、`selectedPathList` 4、`currentSelection` 3、`selectedPaths`/`paneForPath`/`allPaths`/`takePending`/`itemAt`/`localDropPaths` 各 1）、Rust `qtbridge` 属性 `20`（`Workspace::queuedTransfers` 4、`queuedTransferPaths` 2、`DirectoryListModel::gitRemotes` 2、`breadcrumbNames` 2、`path` 2、`ExplorerPrefs::hiddenHomeSections` 2、`foldedSidebarSections` 1、`Workspace::progressLabel`/`terminalLineHeight`/`clipboardPaths`/`activeTransferTargets` 各 1、`TrashModel::filterText` 1）、Qt 内置属性 `3`（`QVideoSink::videoSize` 2、`QQuickWindow::contentItem` 1）；
  - 重点文件覆盖率：`ShellWindow.qml` `970/1103`（`87.9%`）、`FileList.qml` `384/498`（`77.1%`）、`FileListRowDelegate.qml` `356/369`（`96.5%`）、`ColumnView.qml` `264/291`（`90.7%`）、`OverviewView.qml` `140/154`（`90.9%`）、`ShellToolbar.qml` `365/375`（`97.3%`）、`InspectorNativeStage.qml` `80/83`（`96.4%`）、`InspectorDetailsSection.qml` `142/162`（`87.7%`）、`ShellSplitPane.qml` `179/183`（`97.8%`）、`ShellSearchController.qml` `7/18`（`38.9%`）、`Tab.qml` `16/25`（`64.0%`，`shadow=0`）、`Theme.qml` `103/134`（`76.9%`，`shadow=0`）。
- **已验证**：
  - `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app`：通过（`2m42s`，零 `qmllint` 警告与 `qmltc`/`qmlcachegen`/C++ 错误）；
  - `IsSignal::Yes` 在生成 `qmlcache/*.cpp` 中为 `0`；
  - `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：`322 passed; 0 failed; 11 ignored`（`3.22s`）；
  - `node scripts/a11y-audit.mjs --baseline`：`0` 新增/已知无障碍问题；
  - `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 QT_LOGGING_RULES="qt.qml.typeresolution.cycle=true" timeout 8 ./target/debug/dae`：到达 `first-frame`（`305.25 ms`；`qml-root-completed` `268.93 ms`、`qml-loaded` `280.05 ms`、`qml-first-model` `301.79 ms`、`qml-first-list` `305.39 ms`），零 `AOT lookup signatures validation failed` 与 `typeresolution.cycle` 告警，`EXIT=124`。

---

## 6. [P2 · Step 6] 收敛 `ShellWindow` 顶层预创建的 8 个菜单外壳（16 个常驻 `QQuickWindow`）

### 现状与根因

- 位置：[`qml/ShellWindow.qml`](../../qml/ShellWindow.qml#L3909-L4060)、[`qml/Menu.qml`](../../qml/Menu.qml#L46)（`everOpened`）、[`qml/Menu.qml`](../../qml/Menu.qml#L899-L906)（`popupWindow`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1080-L1086)（`popupContentLoader`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1570-L1578)（`submenuWindow`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1699-L1705)（`submenuContentLoader`）。
- 虽然 `Menu.qml` 已经把重型的 `popupContentLoader` 与 `submenuContentLoader` 放在 `everOpened` `Loader` 后面，但每个 `Menu` 实例在创建时仍会**急切实例化 2 个 `Window` 对象**（`popupWindow` 与 `submenuWindow`），外加隐藏测量 `Text`、定时器与信号连接。
- `ShellWindow.qml` 顶层直接声明了 8 个菜单实例（`DisplayMenu`、`FilterMenu`，以及 6 个同质 `Menu`：`moreMenu`、`tagsMenu`、`searchHistoryMenu`、`newMenu`、`searchTypeMenu`、`menu`）。因此每次冷启动以及每次撕出标签页/新开窗口，都会预创建 **16 个隐藏的 `QQuickWindow` 实例**，且各菜单一旦打开一次后内容便永久驻留。

### 优化方案

1. 同一时刻最多只会弹出一个菜单：先将 6 个同质 `Menu` 合并为一个由 `LazySurface` 按需创建的**共享菜单宿主**，记录当前激活的菜单类型（`more` / `tags` / `searchHistory` / `new` / `searchType` / `context`）并统一分发 `onActionTriggered` 与实时刷新回调。
2. 进一步评估对 `DisplayMenu`、`FilterMenu` 也接入按需挂载，或在 `Menu.qml` 内部评估将 `popupWindow` / `submenuWindow` 也包装到 `everOpened` 门控之后（需仔细核对 Wayland `xdg_popup` attach 时机、瞬态父窗关系与焦点恢复）。

### 实测与验收门槛（已实施，无头校验通过；桌面交互待手测）

- **已实施改动**（未改动 [`qml/Menu.qml`](../../qml/Menu.qml) 内部 `popupWindow`/`submenuWindow`、Wayland `xdg_popup`、DWM Acrylic、焦点恢复与安全三角逻辑）：
  - [`qml/ShellWindow.qml`](../../qml/ShellWindow.qml)：将原本急切创建的 8 个顶层菜单（16 个 `QQuickWindow`）替换为 3 个 `LazySurface` 宿主：`sharedMenuSurface`（复用承载 `context`/`more`/`tags`/`searchHistory`/`new`/`searchType` 6 个同质 `Menu` 角色）、`displayMenuSurface`（`DisplayMenu`）与 `filterMenuSurface`（`FilterMenu`）。新增 `final` 状态/派生属性（`activeMenuKind`、`sharedMenu`、`sharedMenuShown`、`contextMenuShown`、`displayMenu`、`displayMenuShown`、`filterMenu`、`filterMenuShown`、`filterActive`）——统一读取 `Menu.shown`（而非 `LazySurface.shown`），并避免在 `onShownChanged` 清空 `activeMenuKind`（`Menu.qml` 先 `close()` 再发 `actionTriggered`）；新增 `ensureSharedMenu`、`openSharedMenuAt`、`openSharedMenuAtRect`、`openSharedMenuAbove`、`reopenContextMenu`、`dispatchSharedMenuAction` 与 `openFilterMenuAbove`；异步 `onShellCommandRevisionChanged` 与 `openWithApps` 刷新改为检查 `root.contextMenuShown` 并调 `root.sharedMenu.replaceActions(...)`。
  - [`qml/ShellTabController.qml`](../../qml/ShellTabController.qml)：移除 `menu` 属性，3 处 `openAt` 改调 `tabController.shell.openSharedMenuAt("context", ...)`。
  - [`qml/ShellSearchController.qml`](../../qml/ShellSearchController.qml)：移除 `tagsMenu` 属性，改调 `searchController.shell.openSharedMenuAbove("tags", ...)`。
  - [`qml/ShellActionRouter.qml`](../../qml/ShellActionRouter.qml)：移除 `menu`/`newMenu` 属性，12 处右键/侧栏/面包屑/回收站菜单与 `openNewMenu` 改调 `openSharedMenuAt(...)`（显式 6 参保留 `compact`），`moreMenu`/`menuBack` 翻页改调 `reopenContextMenu(...)`。
- **窗口实例数与启动基准对比（Linux offscreen debug，`DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1`，5 轮中位）**：
  - 每窗口启动/撕出预建菜单 `QQuickWindow`：**`16 → 0`**；最坏情况常驻菜单 `QQuickWindow`：**`16 → 6`**（3 个 `LazySurface` 各含主菜单与子菜单窗口）。
  - `qml-root-completed`：`206.41 ms`（范围 `202.78–215.80`）→ `208.17 ms`（范围 `204.00–267.17`，稳态 2–5 轮 `204.00–209.98 ms`，`+1.76 ms`）；
  - `qml-loaded`：`215.07 ms`（范围 `211.70–224.84`）→ `218.91 ms`（范围 `212.26–278.45`，`+3.84 ms`）；
  - `first-frame`：`237.51 ms`（范围 `233.72–247.27`）→ `244.90 ms`（范围 `234.87–305.98`，`+7.39 ms`）。无头离屏下启动时间仍主要受字体初始化与引擎加载噪声主导，主要收益在于减少对象创建与隐藏窗口句柄占用（每新开/撕出窗口省 16 个常驻窗口）。
- **`.aotstats` 与静态/运行门禁**：
  - `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app`：通过（`2m33s`，零 `qmllint` 警告与 `qmltc`/`qmlcachegen`/C++ 错误）；
  - `IsSignal::Yes` 在生成 `qmlcache/*.cpp` 中为 `0`；
  - 全树 `.aotstats`（130 个 staging `.qml` 文件）：`16,997 / 18,906`（`89.90%`，回退 `1,909`；相对 Step 5 `17,007 / 18,912` 减少 6 个冗余菜单绑定入口，新增 5 个共享菜单分发辅助函数）；QML 自有属性 `shadowable` 保持 **`0`**（总计 `54`，新增 3 处均为既有的 `mapToItem` / `subdirectories` / `selectedPathList` 方法返回值查找）；修改文件：`ShellWindow.qml` `960/1097`（`87.5%`）、`ShellTabController.qml` `7/50`（`14.0%`）、`ShellSearchController.qml` `7/18`（`38.9%`）、`ShellActionRouter.qml` `21/62`（`33.9%`）；
  - `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：`322 passed; 0 failed; 11 ignored`（`3.16s`）；
  - `node scripts/a11y-audit.mjs --baseline`：`0` 新增/已知无障碍问题；
  - debug 5 轮 `QV4_FAIL_ON_INVALID_AOT=1` + `qt.qml.typeresolution.cycle=true`：零签名或循环依赖告警；
  - `DAE_QML_AOT=1 cargo build --release --package dae-app`：通过（`4m31s`）；
  - `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 timeout 8 ./target/release/dae`：到达 `first-frame`（`178.56 ms`；`qml-root-completed` `152.89 ms`、`qml-loaded` `160.53 ms`、`qml-first-model` `171.92 ms`、`qml-first-list` `178.62 ms`），零 `AOT lookup signatures validation failed`，`EXIT=124`。
- **待人工回归项（桌面环境）**：
  - 在 Wayland（`xdg_popup`）、X11 与 Windows 上完整回归全部 8 个菜单角色（含子菜单、键盘导航、失焦关闭、同点点击防重开、`moreMenu`/`menuBack` 翻页及 `shellCommands`/`openWithApps` 异步到达原位刷新）。

---

## 7. 推荐实施顺序

按 **「收益 / 改动风险」** 建议分批推进并逐批验收：

1. **Step 1（`FileGrid` 去双 FBO + `MultiEffect` 圆角遮罩）** 与 **Step 2（`FileGrid` 补 `reusing` + `onReused` 具名函数 + `ColumnView` 外提 `Component`）** —— 图片目录滚动与复用体验提升最直观，改动边界清晰。
2. **Step 3（`FileListRowDelegate` 热路径瘦身与 C++ `measureAdvance` 单例）** 与 **Step 4（`Glass.qml` 条件 `clip` 与强模糊降采样）** —— 覆盖大目录列表滚动与全应用浮层毛玻璃开销。
3. **Step 5（Qt 6.12 `final property` / `Q_PROPERTY FINAL`）** —— 依赖现有 `DAE_QML_AOT=1` + `QV4_FAIL_ON_INVALID_AOT=1` 门禁安全推进，注意 `qtbridge` 单边标注限制。
4. **Step 6（收敛 `ShellWindow` 8 个菜单外壳 / 16 个 `QQuickWindow`）** —— 涉及多平台弹窗行为与异步菜单刷新，放在最后并留足交互手测覆盖。
