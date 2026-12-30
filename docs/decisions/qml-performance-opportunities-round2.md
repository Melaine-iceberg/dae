# 前端 QML 性能优化机会清单（第二轮）

> **日期：2026-12-30 · 基线：`77d089b5` · Qt 版本：Qt 6.12.1 · 状态：待分步实施**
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
| **P0 · Step 1** | `FileGrid` 缩略图圆角去除双离屏 FBO 与 `MultiEffect` 遮罩 | `FileGrid.qml`、`Glass.qml`、`crates/dae-qt/cpp/m3_items.h` | `thumbMask` 与 `thumbImage` 同时开启 `layer.enabled: true` 并叠加 `MultiEffect` 遮罩；40 个可见缩略图即常驻 ~80 张离屏纹理 + 40 次独立 pass，完全打断合批 | 改用圆角 SDF fragment shader，优先在 `m3_items.h` 提供带 `--batchable` shader 的轻量 C++ `RoundedImage` / `QSGMaterial` | 0 额外 FBO、缩略图可合批；`QSG_VISUALIZE=batches` 批次显著下降，1,200 图网格滚动帧时间与显存降低，过 `QV4_FAIL_ON_INVALID_AOT=1` |
| **P0 · Step 2** | 补齐 `FileGrid` 复用动画守卫、消除 `onReused` 匿名闭包与内联 `Component` | `FileGrid.qml`、`FileListRowDelegate.qml`、`ListRow.qml`、`ColumnView.qml` | `FileGrid` delegate 缺 `reusing` 守卫，`Behavior on color` 在滚动复用时误触动画；`FileListRowDelegate`/`ListRow` 在 `onReused` 分配匿名闭包；`ColumnView` 在 delegate 内联 `Component { DashedFrame }` | 为 `FileGrid` 补 `reusing` 与具名 `finishReuse()`；将 `FileListRowDelegate`/`ListRow` 改为具名 `finishReuse()`；把 `ColumnView` 的 `DashedFrame` `Component` 外提复用 | 消除滚动误触发 `ColorAnimation` 与复用期闭包分配；AOT 回退减少，过 `DAE_QML_LINT=1`/`DAE_QML_TYPEC=1`/`DAE_QML_AOT=1` 及 `QV4_FAIL_ON_INVALID_AOT=1` |
| **P1 · Step 3** | `FileListRowDelegate` 热路径瘦身：测字边界、冷态子树按需加载与去 JS/正则/JSON 回退 | `FileListRowDelegate.qml`、`FileList.qml`、`crates/dae-qt/cpp/window.h` | `measureAdvance` 虽有 C++ 16 项缓存，但每次仍经 `qtbridge`→Rust UTF-8→`cxx`→`QString` 往返、加锁并查 `QGuiApplication::font().family()`，且快跳过阈值偏保守（`typeRow * 2`）；每行常驻 `treeDisclosure`/`rowTrailing`/`tagsCell` 冷态子树；存在 `new Date()`、正则与绑定内 `JSON.parse` | 将 `measureAdvance` 直露为 C++ QML 单例并按字体变更信号失效缓存、收紧 ASCII 快跳过估算；冷态子树迁入 `Loader`；正则改 `startsWith` 或模型 role，`relativeTime` 下沉 Rust，无自定义列时跳过 `JSON.parse` | 降低大目录 delegate 创建耗时、内存与绑定求值；`FileListRowDelegate.qml`/`FileList.qml` AOT 覆盖率提升，`dae-qt` 单测与 `QV4_FAIL_ON_INVALID_AOT=1` 通过 |
| **P1 · Step 4** | `Glass.qml` 强模糊离屏纹理降采样与固态回退取消 `clip: true` | `Glass.qml` | 根节点无条件 `clip: true`，关闭磨砂或 `Locator` 递归纯色回退时仍打断合批；默认 SDF 路径同时持有 `grab` 与 `blurredTextureLoader` 两个全 DPR `live: true` `ShaderEffectSource` | 改为 `clip: root.blurActive`；评估对 `blurredTextureLoader` 与 `grab` 降采样至 `0.5 * dpr`；评估模态弹窗静态背景 `live: false` + `scheduleUpdate()` | 关闭磨砂/递归回退零裁剪开销；2x HiDPI 下 FBO 显存与填充率最高降约 75%；经 `bench/glass-pixel-compare` 像素比对与 `QSG_VISUALIZE=batches` 验收 |
| **P2 · Step 5** | 启用 Qt 6.10–6.12 `final property` 与 C++ `Q_PROPERTY(... FINAL)` 收割剩余 AOT 覆盖率 | `Tab.qml`、`Theme.qml`、`FileList.qml`、`crates/dae-qt/cpp/*.h`、`qml/dae/*/*.qmltypes`、`apps/dae/build.rs` | 全库 0 处 QML `final`/`virtual`/`override` 与 0 处 C++ `FINAL`/`isFinal: true`；`shadowable base type`（含 `Tab::listing`，35 处）仍导致 AOT 回退 | 给高频不可覆写属性加 `final property`（确需覆写时用 `virtual`/`override`）；C++ 属性加 `FINAL` 并同步手写 `.qmltypes`；**注意 Rust `qtbridge` 未设置 `setFinal(true)` 前不可在合成 `.qmltypes` 单边标 `isFinal: true`** | `qmlcachegen --dump-aot-stats` 中 `shadowable` 回退下降；全构建零警告且 `QV4_FAIL_ON_INVALID_AOT=1` 通过 |
| **P2 · Step 6** | 收敛 `ShellWindow` 顶层预创建的 8 个菜单外壳（16 个常驻 `QQuickWindow`） | `ShellWindow.qml`、`Menu.qml` | 尽管内容已在 `everOpened` `Loader` 内，但每个 `Menu` 仍预建 2 个 `Window`（`popupWindow` 与 `submenuWindow`）、测量 `Text` 与定时器；每个 `ShellWindow` 声明 8 个菜单实例即预建 **16 个隐藏 `QQuickWindow`** 且首次打开后常驻 | 将 6 个同质 `Menu` 合并为按需 `LazySurface` 共享菜单宿主（按类型分发动作）；评估对 `DisplayMenu`/`FilterMenu` 同样按需创建，或将 `popupWindow`/`submenuWindow` 放入 `everOpened` 懒加载 | 压低冷启动与新开/撕出窗口的 `qml-root-completed` 耗时、对象数与常驻窗口句柄；覆盖 Wayland `xdg_popup`/X11/Windows 与子菜单/键盘导航手测 |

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

### 实测与验收门槛

- 使用 `QSG_VISUALIZE=batches` 对比图片目录的合批数量，确认缩略图不再逐项断批。
- 在 1,200 张图片目录执行网格滚动，记录显存与 GPU 帧时间变化，确保视觉圆角边缘平滑、无抗锯齿退化。
- `DAE_QML_LINT=1 DAE_QML_TYPEC=1 DAE_QML_AOT=1 cargo build --package dae-app` 通过，且 `QV4_FAIL_ON_INVALID_AOT=1` 启动无校验失败。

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

### 实测与验收门槛

- `qmlcachegen --dump-aot-stats` 确认闭包相关 AOT 回退数量下降。
- 在 `FileGrid` 选中多行后快速滚动并反复上下回拉，确认无误触发的 `ColorAnimation` 闪烁；`qmlprofiler` 中复用期间动画计数无异常尖峰。
- `DAE_QML_LINT=1 DAE_QML_TYPEC=1 DAE_QML_AOT=1` 构建通过且 `QV4_FAIL_ON_INVALID_AOT=1` 校验通过。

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

### 实测与验收门槛

- 在 10,000+ 文件目录下用 `qmlprofiler` 对比 delegate 创建耗时与 `Binding` 求值次数，确认对象数与同步测字次数显著下降。
- `qmlcachegen --dump-aot-stats` 确认 `FileListRowDelegate.qml` 与 `FileList.qml` 覆盖率进一步提高。
- `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib` 与 `QV4_FAIL_ON_INVALID_AOT=1` 启动校验通过。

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

### 实测与验收门槛

- 使用 `bench/glass-pixel-compare` 进行像素差异比对，确保无明显块状伪影、漏边或色带恶化。
- 开启 `QSG_VISUALIZE=batches` 验证关闭毛玻璃与 `Locator` 补全弹窗时不再产生多余裁剪节点。
- 在 2x HiDPI 屏幕上对比打开浮层时的显存占用与 GPU 帧时间。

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

### 实测与验收门槛

- `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app` 零警告通过。
- `qmlcachegen --dump-aot-stats` 验证 `shadowable` 相关回退下降且全树 AOT 覆盖率较 `89.61%` 继续提升。
- `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1` 正常到达 `first-frame`，无签名/元数据校验失败。

---

## 6. [P2 · Step 6] 收敛 `ShellWindow` 顶层预创建的 8 个菜单外壳（16 个常驻 `QQuickWindow`）

### 现状与根因

- 位置：[`qml/ShellWindow.qml`](../../qml/ShellWindow.qml#L3909-L4060)、[`qml/Menu.qml`](../../qml/Menu.qml#L46)（`everOpened`）、[`qml/Menu.qml`](../../qml/Menu.qml#L899-L906)（`popupWindow`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1080-L1086)（`popupContentLoader`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1570-L1578)（`submenuWindow`）、[`qml/Menu.qml`](../../qml/Menu.qml#L1699-L1705)（`submenuContentLoader`）。
- 虽然 `Menu.qml` 已经把重型的 `popupContentLoader` 与 `submenuContentLoader` 放在 `everOpened` `Loader` 后面，但每个 `Menu` 实例在创建时仍会**急切实例化 2 个 `Window` 对象**（`popupWindow` 与 `submenuWindow`），外加隐藏测量 `Text`、定时器与信号连接。
- `ShellWindow.qml` 顶层直接声明了 8 个菜单实例（`DisplayMenu`、`FilterMenu`，以及 6 个同质 `Menu`：`moreMenu`、`tagsMenu`、`searchHistoryMenu`、`newMenu`、`searchTypeMenu`、`menu`）。因此每次冷启动以及每次撕出标签页/新开窗口，都会预创建 **16 个隐藏的 `QQuickWindow` 实例**，且各菜单一旦打开一次后内容便永久驻留。

### 优化方案

1. 同一时刻最多只会弹出一个菜单：先将 6 个同质 `Menu` 合并为一个由 `LazySurface` 按需创建的**共享菜单宿主**，记录当前激活的菜单类型（`more` / `tags` / `searchHistory` / `new` / `searchType` / `context`）并统一分发 `onActionTriggered` 与实时刷新回调。
2. 进一步评估对 `DisplayMenu`、`FilterMenu` 也接入按需挂载，或在 `Menu.qml` 内部评估将 `popupWindow` / `submenuWindow` 也包装到 `everOpened` 门控之后（需仔细核对 Wayland `xdg_popup` attach 时机、瞬态父窗关系与焦点恢复）。

### 实测与验收门槛

- 通过 `DAE_STARTUP_PERF=1` 对比冷启动及第二次实例化 `ShellWindow` 的 `qml-root-completed` 耗时；通过 `qmlprofiler` 统计首启对象创建数与隐藏窗口数量下降。
- 在 Wayland（`xdg_popup`）、X11 与 Windows 上完整回归测试全部 8 个菜单（含子菜单、键盘导航、失焦关闭与外部异步项到达后的原位刷新）。

---

## 7. 推荐实施顺序

按 **「收益 / 改动风险」** 建议分批推进并逐批验收：

1. **Step 1（`FileGrid` 去双 FBO + `MultiEffect` 圆角遮罩）** 与 **Step 2（`FileGrid` 补 `reusing` + `onReused` 具名函数 + `ColumnView` 外提 `Component`）** —— 图片目录滚动与复用体验提升最直观，改动边界清晰。
2. **Step 3（`FileListRowDelegate` 热路径瘦身与 C++ `measureAdvance` 单例）** 与 **Step 4（`Glass.qml` 条件 `clip` 与强模糊降采样）** —— 覆盖大目录列表滚动与全应用浮层毛玻璃开销。
3. **Step 5（Qt 6.12 `final property` / `Q_PROPERTY FINAL`）** —— 依赖现有 `DAE_QML_AOT=1` + `QV4_FAIL_ON_INVALID_AOT=1` 门禁安全推进，注意 `qtbridge` 单边标注限制。
4. **Step 6（收敛 `ShellWindow` 8 个菜单外壳 / 16 个 `QQuickWindow`）** —— 涉及多平台弹窗行为与异步菜单刷新，放在最后并留足交互手测覆盖。
