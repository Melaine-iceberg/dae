# 前端 QML 性能优化与 Qt 6.12 现代特性机会清单

> **日期：2026-12-02 · 基线：`b0156e4` · Qt 版本：Qt 6.12.1 · 状态：P0（Step 1–2）已实施并构建验证，P1–P3（Step 3–6）待推进**
> 本文基于当前 `main`（`b0156e4`，Qt 6.12 + Qt Quick 壳 + `crates/dae-qt`）前端源码走查，梳理在已有 AOT 预编译、按需 `LazySurface` 与首轮列表减负之后，**前端 QML 层仍存在的结构性性能机会，以及可引入的 Qt 6.x / Qt 6.12 新特性**。
>
> 与 [`../qml-aot.md`](../qml-aot.md)、[`listing-shell-costs.md`](listing-shell-costs.md)、[`engine-qt-quick.md`](engine-qt-quick.md)、[`file-glyph-raster-cache.md`](file-glyph-raster-cache.md) 及 [`ui-glyph-raster-cache.md`](ui-glyph-raster-cache.md) 互补：已经落地或实测否决的方向不再重复建议；每一项均明确「现状根因 / 优化方案 / 实测与验收门槛」，后续按步骤分批实施并逐批验收。

---

## 0. 结论先行

### 0.1 已落地与已否决的基线

- **已落地（不重复建议）**：
  - **核心浏览视图对象复用**：[`FileList.qml`](../../qml/FileList.qml#L2055)（`reuseItems: true`, `cacheBuffer: 800`）、[`FileGrid.qml`](../../qml/FileGrid.qml#L329-L330)（`reuseItems: true`, `cacheBuffer: 1200`）、[`ColumnView.qml`](../../qml/ColumnView.qml#L625-L626)（`reuseItems: true`, `cacheBuffer: 1200`）、[`TrashView.qml`](../../qml/TrashView.qml#L447-L448)（`reuseItems: true`, `cacheBuffer: 1600`）、[`ContentResults.qml`](../../qml/ContentResults.qml#L87-L88)（`reuseItems: true`, `cacheBuffer: 1200`）与 [`Inspector.qml`](../../qml/Inspector.qml#L1060)（`markdownList`、`archiveList` 的 `reuseItems: true`）；grid/column 模式下主列表置 `model: null` 停靠视口。
  - **按需延迟加载**：[`LazySurface.qml`](../../qml/LazySurface.qml) 延迟实例化 14+ 个对话框、副面板、`FileGrid`、`ColumnView`、`SplitPane`、`TerminalPanel`、`QuickPreview`、`Menu` 与 `ToolTip`。
  - **图标与自定义 RHI 渲染**：[`Glyph.qml`](../../qml/Glyph.qml) / [`FileIcon.qml`](../../qml/FileIcon.qml) 用 C++ `QQuickImageProvider` 栅格缓存替换逐行 `Canvas`；[`crates/dae-qt/cpp/m3_items.h`](../../crates/dae-qt/cpp/m3_items.h) 用 `QSGGeometryNode` 实现单 draw call RHI 控件（`ProgressIndicator`、`LoadingIndicator`、`ChromeTabShape`、`InkRippleEffect`、`ChromeSpinner`）。
  - **部分现代 Qt 6 API 已接入**：[`Glass.qml`](../../qml/Glass.qml) 使用 Qt 6.5+ `MultiEffect`；[`FileList.qml`](../../qml/FileList.qml#L2342-L2345) 使用 Qt 6.7+ `Rectangle` 独立圆角；[`MediaPreview.qml`](../../qml/MediaPreview.qml#L153) 使用 Qt 6.8+ `Image.retainWhileLoading`；大部分业务 QML 已启用 `pragma ComponentBehavior: Bound`。
  - **构建与校验链路**：[`apps/dae/build.rs`](../../apps/dae/build.rs) 已接入 `qmlcachegen` AOT 预编译、`qmllint` 零警告门禁及 `qmltc` 编译期类型校验；[`crates/dae-qt/cpp/qml_debug.cpp`](../../crates/dae-qt/cpp/qml_debug.cpp) 已为 Debug / `DAE_QML_PROFILE=1` 接入 `QQmlDebuggingEnabler`。
- **已实测否决或受约束（不重复建议）**：
  - 将 `qmltc` 编译生成代码接入运行时替换 `engine.load`（[`../qml-aot.md`](../qml-aot.md) §10：依赖私有 API、单 TU 限制与平台导出问题，仅保留构建期校验）；
  - 为主列表 `DirectoryListModel` 引入 `QSortFilterProxyModel`（[`listing-shell-costs.md`](listing-shell-costs.md) §8：主目录排序/过滤已在 Rust 模型内完成，代理只会增加索引映射）；
  - 为 `MenuList` / 上下文菜单做复杂按需拆分（[`../qml-aot.md`](../qml-aot.md) §7：已包在 `Menu.qml` `everOpened` `Loader` 内，外层 19 处 `menu.*` 引用风险高于收益）；
  - 靠同目录 `dae` 模块补丁强推 AOT 覆盖率而期望显著压低冷启动（[`../qml-aot.md`](../qml-aot.md) §13：实测冷启动大头在 Windows 首次 CJK 字体匹配与 D3D11 设备创建，不在组件编译）。

### 0.2 分步优化总览（P0–P3）

| 优先级 / 步骤 | 主题 | 主要涉及文件 | 现状瓶颈 / 隐患 | 优化方向 | 实测 / 验收门槛 / 状态 |
|---:|---|---|---|---|---|
| **P0 · Step 1** | 补齐列表复用与 `onPooled`/`onReused` 生命周期防护 | `Sidebar.qml`、`GitPanel.qml`、`CommandPalette.qml`、`MoveToDialog.qml`、`OpenWithDialog.qml`、`BulkRenameDialog.qml`、`StatusCenter.qml`、`LocksmithDialog.qml`、`DialogButton.qml`、`SettingsPanel.qml`、`FileList.qml`、`FileGrid.qml`、`ColumnView.qml`、`ListRow.qml` | 11 处 `ListView` 缺 `reuseItems: true`；全仓库 0 处 `onPooled`/`onReused`，导致复用时误触发 `Behavior` 动画、残留拖拽/编辑焦点与 `tileToolTip` | 补齐安全 `ListView` 的 `reuseItems: true`；在复用 delegate 内增加 `reusing` 保护与 `onPooled`/`onReused` 状态清理，补全 `FileGrid` 滚动收起 tooltip | **已实施（`bf209c1`）**：`DAE_QML_TYPEC=1` / `DAE_QML_AOT=1` 编译通过，修改文件 `qmllint` 0 警告，`dae-qt` 272 passed（3 ignored）；交互窗口滚动回归待手测 |
| **P0 · Step 2** | `Glass.qml` 按需加载与消除传输 tick 全表重绑定 | `Glass.qml`、`Menu.qml`、`ToolTip.qml`、`Locator.qml`、`FileList.qml`、`TopBar.qml`、`TransferChip.qml`、`ShellWindow.qml`、`crates/dae-qt/src/workspace.rs` | `Glass` 在已打开过的弹窗及 `Locator`（`blurActive` 恒 `false`）中常驻 `2×ShaderEffectSource + 2×MultiEffect`；传输期间每次进度 tick 触发多处 `JSON.parse(Workspace.transfersJson)` 及 `FileList` 约 165 行全量重算 | `Loader { active: root.blurActive }` 下沉到 `Glass.qml` 并去除 `maskGrab` 常开 `live`；拆分 `activeTransferTargets`（仅目标集合变化触发）并下沉标量汇总属性 | **已实施**：`DAE_QML_TYPEC=1` / `DAE_QML_AOT=1` 编译通过，修改文件 `qmllint` 0 警告，`dae-qt` 273 passed（3 ignored）；交互传输 `qmlprofiler` 实测待跑 |
| **P1 · Step 3** | 热路径 Delegate 瘦身与文本管线优化 | `crates/dae-qt/cpp/window.h`、`crates/dae-qt/src/shell.rs`、`FileList.qml`、`FileGrid.qml`、`ListRow.qml`、`ColumnView.qml`、`Glyph.qml`、`FileIcon.qml`、`TrashView.qml`、`Sidebar.qml`、`SidebarTree.qml`、`OverviewView.qml`、`MoveToDialog.qml`、`OpenWithDialog.qml`、`MenuList.qml`、`Locator.qml`、`ContentResults.qml`、`CommandPalette.qml`、`BulkRenameDialog.qml`、`ShellWindow.qml` | `FileList` 每行自建 2 个 `TextMetrics`（~330 个 `QTextLayout`）、1 套常驻 `renameWell`（`TextInput`）、3 个互斥图标项、4 个背景 `Rectangle`，`autoFitColumn` 用 `Qt.createQmlObject`；多处纯文本缺 `Text.PlainText` 且全树 0 处 `preferShaping: false`；每行重复读取 `Screen.devicePixelRatio` | `TextMetrics` 抽成无状态共享测量（或 C++ `QFontMetricsF`），去掉 `Qt.createQmlObject`；`renameWell`/`flash` 进 `Loader` 或外置共享浮层；补 `Text.PlainText` 与纯数字/ASCII 列 `font.preferShaping: false`；`dpr` 下传并评估 Pointer Handlers | **已实施**：`Shell.measureAdvance` 缓存测量 + 短文件名快路径、`renameOverlay` 共享浮层与互斥背景/图标收敛、`Text.PlainText` 与非 `tnum` 文本 `preferShaping: false`、`dpr` 下传（`TapHandler` 经测试未在双击序列发射 `doubleTapped` 且单行对象 1→4、Windows OLE `DoDragDrop` 阻塞，保留 `MouseArea` 并上提拖拽状态）；`DAE_QML_TYPEC=1` / `DAE_QML_AOT=1` 通过、修改文件 `qmllint` 0 新警告、`dae-qt` 274 passed（3 ignored）、`qmltestrunner` 冒烟 4 passed；12 万行 `qmlprofiler` 对比待手测 |
| **P1 · Step 4** | Qt 6 现代视图/模型：`DelegateChooser`、`TreeView`、`SortFilterProxyModel` | `Inspector.qml`、`ContentResults.qml`、`OpenWithDialog.qml`、`MoveToDialog.qml`、`SettingsPanel.qml`、`SidebarTree.qml`、`Sidebar.qml` | 异构列表靠单一重型 delegate + `visible` 互斥；`SidebarTree` 与快捷键列表用全量 `Repeater`；`MoveToDialog` 靠 `height: 0` 假隐藏所有非目录行 | 用 `DelegateChooser`（`QtQml.Models`）按行类型分池复用；用 Qt 6 原生 `TreeView`（或虚拟 `ListView`）替代 `SidebarTree` / `shortcutRows` `Repeater`；`MoveToDialog` 接入 Qt 6.10+ `SortFilterProxyModel` + `ValueFilter` | **已实施**：`Inspector` `markdownList`、`ContentResults`、`OpenWithDialog` 与 `SettingsPanel` `shortcutRows` 接入 `DelegateChooser` + `ListView` 分池复用；`SidebarTree` 迁至 `ListView`（`reuseItems: true` + `maxTreeHeight` 限高虚表，非溢出时透传滚轮、`reusing` 防重入闪烁）；`MoveToDialog` 接入 `SortFilterProxyModel` + `ValueFilter` 过滤目录；`DAE_QML_LINT=1`/`DAE_QML_TYPEC=1`/`DAE_QML_AOT=1` 编译全绿、修改文件 `qmllint` 0 警告、`a11y:audit` 0 问题、`dae-qt` 274 passed（3 ignored）；交互万级目录/长 Markdown 与大树手测待跑 |
| **P2 · Step 5** | 残余 `Canvas` 升级与 `QRangeModel` / `Synchronizer` 探索 | `FileList.qml`、`MediaPreview.qml`、`GitPanel.qml`、`OverviewView.qml`、`CommandPalette.qml`、`StatusCenter.qml`、`SettingsPanel.qml`、`ShellWindow.qml`、`crates/dae-qt/src/git_branch_model.rs`、`crates/dae-qt/src/operation_model.rs`、`crates/dae-qt/src/overview_model.rs`、`crates/dae-qt/src/workspace.rs` | 仍有 3 处 `Canvas` 及未开 `CurveRenderer` 的 `Shape`；`GitPanel`/`OverviewView`/`StatusCenter` 依赖 JSON 拼接或逐行 FFI 组装 JS 数组；`CommandPalette` 每击键 `clear()+append()`；`ShellWindow` 工具栏 `Loader` 用 `Qt.callLater` | `measuringRing` 开 `Shape.CurveRenderer` 或复用 `ChromeSpinner`，3 处 `Canvas` 迁至 `glyph://` / `Shape.CurveRenderer` / Qt 6.12 `QtCanvas2D`；评估用 Qt 6.10+/6.12 `QRangeModel`、`Synchronizer` 与增量搜索模型替换纯 JS 重建 | **已实施**：`measuringRing` 复用 `dae.m3` `ChromeSpinner`，`SortCaret` 与 `MediaPreview` 双播放三角迁至 `Shape { preferredRendererType: Shape.CurveRenderer }`（`qml/` 零残余 `Canvas`）；评估 `QRangeModel` 后采用 Rust `qtbridge` 原生 `GitBranchModel`（配合 `GitPanel` `DelegateChooser`）与 `OperationModel`（替换 `operationsJson` 序列化与 `JSON.parse`），`OverviewView` 改由 `SortFilterProxyModel` 直接绑定角色、`OverviewModel.rowsJson()` 供 `CommandPalette` 一次读取并缓存、`CommandPalette` 改用原位 `set`/尾插/尾删差量同步与 `Qt.labs.synchronizer`（`SettingsPanel` 自定义动作输入同步接入）；`ShellWindow` 工具栏组件前置并声明式绑定 `sourceComponent` 移除 `Qt.callLater`；`DAE_QML_LINT=1`/`DAE_QML_TYPEC=1`/`DAE_QML_AOT=1` 编译通过、`dae-qt` 280 passed（3 ignored）、`qmltestrunner` 7 passed、静态无障碍检查 0 问题；GUI 运行时交互待手测 |
| **P3 · Step 6** | 提高 `qmlcachegen` AOT 编译率与 Qt 6.12 热重载流 | `apps/dae/build.rs`、`qml/*.qml`（24 个缺 `Bound` 文件、196 处 `property var`、28 处 `QtQuick.Window`） | `build.rs` 合成 `plugin.qmltypes` 时所有 Rust 槽/信号参数与返回值均为 `"var"`；24 个基础组件缺 `pragma ComponentBehavior: Bound`；高频 JS 函数缺类型注解导致 ~1800 条 `[compiler]` 回退 | 补齐 `Bound` 与删冗余导入；为热路径属性与 JS 函数补 Qt 6 类型注解；升级 `build.rs` 导出精确 `qmltypes` 签名；配置 Qt 6.12 QML Hot Reloading 工作流 | `qmlcachegen --dump-aot-stats` 统计回退条数明显下降；`DAE_QML_AOT=1` 与 `DAE_QML_TYPEC=1` 全绿 |

---

## 1. [P0 · Step 1] 补齐列表复用 `reuseItems` 覆盖与 `onPooled` / `onReused` 生命周期防护

### 现状与根因

1. **部分列表视图仍未开启 `reuseItems: true`**：
   - [`Sidebar.qml`](../../qml/Sidebar.qml#L348-L359)：文件顶部注释（[:21](../../qml/Sidebar.qml#L21)）已经按“ListView 会回收 delegate”编写，但主列表 `list`（:348）与下方的 `serverList`（[:977](../../qml/Sidebar.qml#L977)）、`savedList`（[:1101](../../qml/Sidebar.qml#L1101)）、`tagList`（[:1253](../../qml/Sidebar.qml#L1253)）实际上都未设置 `reuseItems: true`。
   - [`GitPanel.qml`](../../qml/GitPanel.qml#L498-L505)：注释（[:65](../../qml/GitPanel.qml#L65)）明确面向“上千分支”的仓库，但 `branchList` 未开 `reuseItems: true`。
   - [`CommandPalette.qml`](../../qml/CommandPalette.qml#L841-L856)：结果列表 `list` 未开 `reuseItems: true`，且每个 delegate 内都嵌有带双动画的 `InkRipple`（[:931](../../qml/CommandPalette.qml#L931)）和 `Behavior on color`（[:926](../../qml/CommandPalette.qml#L926)）。
   - [`MoveToDialog.qml`](../../qml/MoveToDialog.qml#L345-L353)：`folderList` 直接绑定 `DirectoryListModel`，大目录下滚动会频繁建毁行。
   - 其他列表：[`BulkRenameDialog.qml`](../../qml/BulkRenameDialog.qml#L572)（`previewList`）、[`OpenWithDialog.qml`](../../qml/OpenWithDialog.qml#L252)（`appList`）、[`StatusCenter.qml`](../../qml/StatusCenter.qml#L186)（`list`）、[`LocksmithDialog.qml`](../../qml/LocksmithDialog.qml#L199)（`holderList`）、[`SettingsPanel.qml`](../../qml/SettingsPanel.qml#L2484)（tags `ListView`）。

2. **已开启 `reuseItems: true` 的核心视图缺少 `onPooled` / `onReused` 钩子**：
   - 全仓库目前 **0 处** `ListView.onPooled` / `ListView.onReused` / `GridView.onPooled` / `GridView.onReused`。
   - **复用时误触发 `Behavior` 动画**：[`FileList.qml`](../../qml/FileList.qml#L2350-L2374)（`rowMask` 的 `Behavior on color`、`flash` 的 `Behavior on opacity`）、[`ListRow.qml`](../../qml/ListRow.qml#L113-L141)（被 `ColumnView` 和 `TrashView` 复用）以及 [`Sidebar.qml`](../../qml/Sidebar.qml#L631)（`plate` 的 `Behavior on color`）。当旧 delegate 处于选中/悬停/高亮态入池、再绑定给新行时，`Behavior` 会播放 120–180 ms 渐变动画，既造成视觉闪烁，又在快速滚动或翻页后持续唤醒渲染帧。
   - **内部瞬态与焦点状态残留**：
     - [`FileList.qml`](../../qml/FileList.qml#L3061-L3064) 的 `renameInput` 在 `onActiveFocusChanged` 失焦时自动触发 `root.commitRename()`；若行内重命名时滚动列表使该行被移入复用池，可能引发意外失焦提交或状态污染。
     - [`ColumnView.qml`](../../qml/ColumnView.qml#L772-L776) 的 `dragArmed` / `dragStarted` / `dragPaths`、[`ListRow.qml`](../../qml/ListRow.qml#L31) 的 `clickSuppressed`、[`FileGrid.qml`](../../qml/FileGrid.qml#L561-L566) 的拖拽状态机均存在 delegate 内部，未被池化钩子重置。
     - [`FileGrid.qml`](../../qml/FileGrid.qml#L555-L559) 的 `tileToolTip` 只在 `MouseArea.onExited` 时隐藏，未像 `FileList`（[:2120](../../qml/FileList.qml#L2120)）那样在 `grid.onContentYChanged` 与 `GridView.onPooled` 时收起，滚轮滑动时可能留下滞后提示框。
   - **池中活跃动画未暂停**：[`FileList.qml`](../../qml/FileList.qml#L2534-L2568) 的 `measuringRing`（`loops: Animation.Infinite`）等应随入池立即停表/卸载。

### 优化方案

1. 为 `serverList`、`savedList`、`tagList`、`GitPanel.branchList`、`CommandPalette.list`、`MoveToDialog.folderList`、`BulkRenameDialog.previewList`、`OpenWithDialog.appList`、`StatusCenter.list`、`LocksmithDialog.holderList` 与 `SettingsPanel` 标签列表补上 `reuseItems: true`（视数据上限配合适当 `cacheBuffer`）；对于 `Sidebar.qml` 主列表，确认 `treeLoader` 状态和每行内部状态外移/在 `onPooled` 安全隔离后再启用 `reuseItems: true`（或等 Step 4 改造树视图）。
2. 为所有带 `reuseItems: true` 的 delegate 接入 `onPooled` / `onReused`：
   - 在 delegate 声明 `property bool reusing: false`，并在 `Behavior` 的 `enabled:` 中加上 `&& !row.reusing`；在 `ListView.onReused` 置 `reusing = true`、在 `Qt.callLater` 恢复为 `false`（或在 `onPooled` 时把瞬态布尔/状态重置）。
   - 在 `onPooled` 中统一清理 `dragArmed`、`dragStarted`、`dragPaths`、`clickSuppressed`、`suppressClick`，隐藏共享 `ToolTip`，并对处于 `renameInput.activeFocus` 的池化行先清理焦点再退出/避免误触发 `commitRename()`。
   - 为 [`FileGrid.qml`](../../qml/FileGrid.qml#L311) 补齐 `onContentYChanged: tileToolTip.hide()`。

### 实测与验收门槛

- `DAE_QML_LINT=1` 与 `DAE_QML_TYPEC=1` 构建零警告通过。
- 在大目录（列表与网格模式）执行：选中前几行后快速滚出再滚回视口、行内重命名时滚动、拖动取消、网格悬停后立即滚轮滚动——验证无背景残影动画、无误提交重命名、无残留 tooltip。

---

## 2. [P0 · Step 2] `Glass.qml` 全局按需加载与 `transfersJson` 高频解析消除

### 现状与根因

1. **`Glass.qml` 在大量隐藏场景或递归场景中常驻离屏材质子树**：
   - [`Glass.qml`](../../qml/Glass.qml#L100-L191) 每个实例都会创建 `2 × ShaderEffectSource`（`grab`、`maskGrab`）与 `2 × MultiEffect`（`blurred`、圆角遮罩）。
   - 目前只有 [`Menu.qml`](../../qml/Menu.qml#L318-L322) 和 [`ToolTip.qml`](../../qml/ToolTip.qml#L147-L151) 用 `Loader` 包裹 `Glass`。而 [`Dialog.qml`](../../qml/Dialog.qml#L120)、[`CommandPalette.qml`](../../qml/CommandPalette.qml#L679)、[`StatusCenter.qml`](../../qml/StatusCenter.qml#L100)、[`TransferQueue.qml`](../../qml/TransferQueue.qml#L158)、[`GitPanel.qml`](../../qml/GitPanel.qml#L234)、[`MoveToDialog.qml`](../../qml/MoveToDialog.qml#L197)、[`OpenWithDialog.qml`](../../qml/OpenWithDialog.qml#L162) 一旦打开过一次就会被 `LazySurface` 长期保活，关闭后仍长期持有 `ShaderEffectSource` / `MultiEffect` 节点。
   - 更直接的浪费在 [`Locator.qml`](../../qml/Locator.qml#L887)：其 `completionPopup` 位于 `daeGlassScene` 内部，[`Glass.qml`](../../qml/Glass.qml#L70-L83) 判定 `recursive === true` 后 `blurActive` 恒为 `false`，但主窗与分屏上的两个 `Locator` 依然各自完整创建了 4 个效果/源节点。
   - 此外，[`Glass.qml`](../../qml/Glass.qml#L137-L147) 的 `maskGrab` 把 `live` 绑在 `root.blurActive` 上，而 `maskShape` 只随尺寸/圆角/`dpr` 变化。

2. **传输进度 tick 引发全列表与顶栏重复 `JSON.parse` 与全行重绑定**：
   - [`crates/dae-qt/src/workspace.rs`](../../crates/dae-qt/src/workspace.rs#L1782) 每次传输进度更新都会刷新 `Workspace.transfersJson`。
   - [`FileList.qml`](../../qml/FileList.qml#L550-L564) 的 `transferSet`、[`TopBar.qml`](../../qml/TopBar.qml#L33) 的 `transferRows`、[`TransferChip.qml`](../../qml/TransferChip.qml#L36) 与 [`ShellWindow.qml`](../../qml/ShellWindow.qml#L705) 各自独立执行 `JSON.parse(Workspace.transfersJson)`。
   - 在 `FileList` 中，`transferSet` 更新会触发当前所有可见及缓冲行（~165 个 delegate）重新计算 `row.transferring`、`row.cloudPath`、`row.statusMark` 与状态角标 `Loader`——尽管传输进度百分比变化根本不会改变“哪些目标路径正在被写入”。

### 优化方案

1. **把 `Loader { active: root.blurActive }` 下沉到 `Glass.qml` 内部**：
   - 将 `offscreen` 与 `backdrop` 放进单个 `Loader { active: root.blurActive }`；当浮层不可见、用户关闭磨砂（`Theme.glassEnabled === false`）或处于 `Locator` 递归场景时，**零** `ShaderEffectSource` / `MultiEffect` 实例，**零**离屏 FBO 纹理占用。
   - 顺手移除 `Menu.qml` 和 `ToolTip.qml` 中外层重复包裹的 `Glass` `Loader`。
   - 将 `maskGrab` 设为 `live: false`，仅在 `onLoaded` 以及 `root.width`/`height`/`radius`/`dpr` 变化时调用 `scheduleUpdate()`。
2. **拆分“活跃传输目标路径”信号与汇总属性，避免全表跟跳**：
   - 在 `crates/dae-qt/src/workspace.rs` 新增 `activeTransferTargets: Vec<String>`（`QStringList` 属性），**仅在传输任务列表/目标路径集合增删时变更与通知**，进度 bytes/速度 tick 不再触发它。
   - [`FileList.qml`](../../qml/FileList.qml#L550-L564) 的 `transferSet` 改为读取 `Workspace.activeTransferTargets` + `Workspace.queuedTransferPaths`，彻底与进度 tick 解耦，不再调用 `JSON.parse`。
   - [`TopBar.qml`](../../qml/TopBar.qml#L33) 同样基于 `activeTransferTargets` 判断标签芯片是否显示传输态；`ShellWindow` / `TransferChip` 合并共用一份解析后的汇总（或在 Rust 侧直接暴露聚合进度/状态，避免多处重复 `JSON.parse`）。

### 实测与验收门槛

- `DAE_QML_LINT=1` 与 `DAE_QML_TYPEC=1` 通过；开启/关闭磨砂玻璃与打开弹窗/地址栏补全弹窗视觉与功能无变化。
- 在大目录（如 10,000+ 文件）开着列表复制大文件时，对比改动前后 GUI 线程唤醒频次与 `FileList` delegate 绑定求值次数（`qmlprofiler` `Binding` 统计显著下降）。

---

## 3. [P1 · Step 3] 热路径 Delegate 瘦身与文本管线优化

### 现状与根因

[`FileList.qml`](../../qml/FileList.qml#L2168-L3115) 当前每个行 delegate 约实例化 35–45 个 QML 对象，是全应用创建与绑定最重的热路径：
1. **每行 2 个 `TextMetrics` + `autoFitColumn` 动态编译**：
   - 每行声明了 `stemMetrics` 和 `extensionMetrics`（[:2303-2316](../../qml/FileList.qml#L2303-L2316)），165 个缓冲行即常驻约 330 个 `QTextLayout` 对象；同时每行还执行 3 次 `.split()` 分配（[:2258-2263](../../qml/FileList.qml#L2258-L2263)）以及在 `modifiedCell`/`createdCell` 中提前构造 `new Date()` 与 `fullTimestamp()` 供无障碍描述读取（[:2803-2825](../../qml/FileList.qml#L2803-L2825)）。
   - [`FileList.qml`](../../qml/FileList.qml#L193-L197) 的 `autoFitColumn` 使用 `Qt.createQmlObject("import QtQuick; Text { ... }", root)` 在运行时解析 QML 字符串，既慢又绕过静态/AOT 校验。
2. **低频/互斥节点在每行常驻**：
   - **`renameWell`（[:3015-3115](../../qml/FileList.qml#L3015-L3115)）**：全窗同一时刻至多 1 行在行内重命名，却为全部 ~165 行常驻创建了 `Rectangle + TextInput + Text`。
   - **3 套图标容器 + 4 个背景 `Rectangle`**：每行同时挂着 `rowIcon`（`Image`）、缩略图 `Image` 和 `FileIcon`（内部含 `Image` + `Loader`）（[:2410-L2461](../../qml/FileList.qml#L2410-L2461)），以及 `rowMask`、`flash`、`dropTarget`、`focusedCursor` 4 个全行 `Rectangle`（`FileGrid` 也有类似的 2 个背景框 + `thumbImage` + `FileIcon`）。
3. **缺少 `textFormat: Text.PlainText` 与 `font.preferShaping: false`**：
   - [`ListRow.qml`](../../qml/ListRow.qml#L214-L279) 全部 5 个 `Text`、[`FileGrid.qml`](../../qml/FileGrid.qml#L535)、[`MoveToDialog.qml`](../../qml/MoveToDialog.qml#L376)、[`OpenWithDialog.qml`](../../qml/OpenWithDialog.qml#L344)、[`MenuList.qml`](../../qml/MenuList.qml#L457)、[`Sidebar.qml`](../../qml/Sidebar.qml#L727) 与 [`Locator.qml`](../../qml/Locator.qml#L540) 多处仍使用默认 `Text.AutoText`，对任意文件名都先走 HTML 标记探测，甚至存在把含 `<...>` 的真实文件名按富文本渲染的风险。
   - 全仓库目前 **0 处**使用 `font.preferShaping: false`：对于纯 ASCII/数字字段（如文件大小、Git 单字母徽标 `A/M/?`、`+N` 标签计数、行号），Qt 仍默认执行完整的 HarfBuzz 复杂字形整形。
4. **重复附加属性与重量级 `MouseArea`**：
   - [`FileGrid.qml`](../../qml/FileGrid.qml#L437-L438)、[`ColumnView.qml`](../../qml/ColumnView.qml#L754-L755) 与 [`Glyph.qml`](../../qml/Glyph.qml#L56) 在每个子项内各自查询 `Screen.devicePixelRatio`。
   - `FileList` / `FileGrid` / `ListRow` / `ColumnView` 仍使用 `MouseArea` 配合 JS 手写拖拽距离阈值状态机。

### 优化方案

1. **去掉每行 `TextMetrics` 与 `Qt.createQmlObject`**：
   - 在 C++ 侧提供无状态、基于缓存 `QFontMetricsF` 的 `measureAdvance(text, pixelSize, weight, family)` 槽函数（或仅在 `separateExtension` 且文件名较长接近预算时再测宽，短文件名直接走快速路径免测量），移除每行 `stemMetrics`/`extensionMetrics`。
   - 将 `autoFitColumn` 中的 `Qt.createQmlObject` 改为单个复用的隐藏 `TextMetrics`（参照 [`MenuList.qml`](../../qml/MenuList.qml#L101-L112)）。
2. **抽离 `renameWell` 与低频行内元素**：
   - 将 `renameWell` + `renameErrorText` 放进 `Loader { active: row.editing }`（或提升为 `ListView` 内部跟着 `currentItem` 的单个共享浮层）；将 `flash` 动画层纳入 `Loader { active: row.flash }`；合并互斥的 `dropTarget` 与 `focusedCursor` 边框矩形；在 `FileList` / `FileGrid` 中按是否 `showThumbnail` 用单一 `Image` 或按需 `Loader` 替代双 `Image` 叠放。
3. **文本管线精细化**：
   - 为 `ListRow.qml` 及上述列表/菜单/弹窗内所有非富文本 `Text` 补全 `textFormat: Text.PlainText`。
   - 对纯数字/ASCII 列（`sizeCell`、`gitLetter`、`"+N"` 计数、`ContentResults` 行号、`FileGrid` 大小标签等）显式设置 `font.preferShaping: false`（保留文件名与本地化文本的默认 shaping）。
   - 优化时间列提示：避免在每行复用时无条件构建 `Accessible.description` 的完整时间戳与重复 `new Date()`，改为在 `updateCellTooltip` 悬停时再按需格式化，或直接合并 `relativeTime` 复用同一 `Date` 计算；非无障碍会话或可通过轻量方式延迟/共享格式化。
4. **`dpr` 下传与 Pointer Handlers**：
   - 将 `dpr` 从顶层视图统一传入 `FileGrid` 缩略图、`ColumnView` 与 `Glyph`（如从 `ShellWindow` / 视图容器向下传递），减少数百个 `QQuickScreenAttached`；对行级拖拽/点击/悬停逐步评估迁移到更轻量的 `TapHandler` + `DragHandler` + `HoverHandler`。

### 实测与验收门槛

- **实测调研记录**：
  - `GoogleSansFlex.ttf` 实测：`font.features: { "tnum": 1 }` 下 `"111.1 KiB"` 与 `"888.8 KiB"` 均测得 `58px`，而叠加 `font.preferShaping: false` 会绕过 HarfBuzz 导致变回 `39` vs `51`；因此仅对非等宽表格数字/单字 ASCII 文本（`gitLetter`、`"+N"`、`FileGrid` `sizeText`、`ContentResults` `lineNumber`、`MenuList` 快捷键/`chordMeasure`、`OpenWithDialog` 首字母、`Sidebar` `protocolText`、`OverviewView` 磁盘容量、`BulkRenameDialog` 箭头）启用 `preferShaping: false`，列表日期/大小等对齐列保留 `tnum`。
  - Qt 6.12 `qmltestrunner` 实测：行内 `TapHandler` 在 `mouseDoubleClickSequence` 下未触发 `doubleTapped`（`tapCount` 仍为 `1`），将单行 1 个 `MouseArea` 拆为 4 个 handler 反而增加 QML 对象数，且 Windows 拖出 `Workspace.startDragOut` 为阻塞式原生 OLE `DoDragDrop()`；因此保留 `MouseArea` 交互，并将 `FileGrid` 与 `ColumnView` 卡片/行内的重复拖拽状态与辅助函数上提至视图/分栏容器。
- **已验证检查**：`DAE_QML_TYPEC=1` 与 `DAE_QML_AOT=1` 全量构建通过；修改的 17 个 QML 文件 `qmllint` 0 警告（`ShellWindow.qml` 仅余既有的行 958 `Activation.takePendingNewWindows` 提示）；`node scripts/a11y-audit.mjs --baseline` 对 Step 3 修改的 18 个 QML 文件 0 问题（全仓仅余未改动的 `Inspector.qml:1608` 既有问题，来自 `6cbdd7d`）；`cargo test --package dae-qt --lib` 274 passed（3 ignored，含新增 `measure_advance_handles_empty_and_invalid_sizes`）；`qmltestrunner` 冒烟验证 `Text.PlainText` 保留字面 `<tag>` 与 `relativeTime` 分支/缓存（4 passed）。
- **待手测**：启动 GUI 后用 `qmlprofiler` 对比 120,000 行目录下 reset 重建（`Creating`、`Binding`、`HandlingSignal` 总耗时）与快速滚轮滑动单帧耗时，并交互验证含 `<tag>` 特殊字符文件名在 `ColumnView` / `TrashView` / `MoveToDialog` 中的显示与中英文截断、行内重命名、拖拽及列宽自适应行为。

---

## 4. [P1 · Step 4] Qt 6 现代视图/模型特性：`DelegateChooser`、`TreeView`、`SortFilterProxyModel`

### 现状与根因

1. **异构列表把多套分支塞在同一个 Delegate 里靠 `visible` 互斥**：
   - [`Inspector.qml`](../../qml/Inspector.qml#L1064-L1260) 的 `markdownList`：同一 delegate 内同时创建了段落 `RichText`、引用块 `RichText`、列表项 `RichText`、分割线、图片框以及 2 个 `Loader`；哪怕只是一个普通分割线，也要实例化整套 `RichText` 节点。
   - [`ContentResults.qml`](../../qml/ContentResults.qml#L102-L251)：文件分组头（带 `revealButton`）与普通匹配行共享同一个混合 delegate。
   - [`OpenWithDialog.qml`](../../qml/OpenWithDialog.qml#L272-L384) 与 [`GitPanel.qml`](../../qml/GitPanel.qml#L507-L580)：`header` / `empty` / 普通项共用一个混合 delegate。
2. **全量 `Repeater` 渲染可增长列表**：
   - [`SidebarTree.qml`](../../qml/SidebarTree.qml#L89-L232) 使用 `Column + Repeater` 展开 `SidebarTreeModel`。一旦展开包含上千子目录的目录树（如 `node_modules`、`Windows` 或大型代码库），会同步实例化整棵树所有节点（每行包含 `InkRipple`、2 个 `Glyph`、2 个 `MouseArea`）。
   - [`SettingsPanel.qml`](../../qml/SettingsPanel.qml#L1610) 使用 `Flickable + Column + Repeater` 全量实例化所有 `shortcutRows`。
3. **非目录行用 `height: 0` 假隐藏**：
   - [`MoveToDialog.qml`](../../qml/MoveToDialog.qml#L345-L365) 把完整目录模型 `DirectoryListModel` 绑定给 `folderList`，然后在 delegate 内通过 `height: folderRow.isDir ? 26 : 0; visible: folderRow.isDir` 折叠普通文件。当目标目录下有上万个文件、仅少量文件夹时，`ListView` 仍需为大量 `0` 高度行创建与跳过布局。

### 优化方案

1. **引入 `DelegateChooser` + `DelegateChoice`（`import QtQml.Models`）**：
   - 优先改造基于 `QAbstractItemModel` 且已开启 `reuseItems: true` 的 [`Inspector.qml`](../../qml/Inspector.qml#L1048)（`markdownList`，按 `role: "kind"` 拆出 `paragraph/heading`、`quote`、`listItem`、`rule`、`image`、`code`、`table`）与 [`ContentResults.qml`](../../qml/ContentResults.qml#L80)（按 `role: "isHeader"` 拆为 Header 与 MatchRow），以及 [`OpenWithDialog.qml`](../../qml/OpenWithDialog.qml#L252)（按 `role: "kind"`）。每种行类型独立入池复用，零隐藏子树。
   - 注意：`DelegateChooser` 在非 `QAbstractItemModel`（如普通 JS 数组）上不会动态重选类型；`GitPanel` 若需接入 `DelegateChooser`，需配合下一步的 `ListModel` 或 `QRangeModel`。
2. **虚拟化 `SidebarTree` 与快捷键列表**：
   - 评估两种落地方案之一（结合当前扁平模型 `SidebarTreeModel` 成本最小）：
     - **方案 A**：保留 `SidebarTreeModel`（或转为真实树节点暴露 `parent()`），将 `SidebarTree.qml` 的 `Column + Repeater` 替换为虚拟化 `ListView`（`reuseItems: true`，若内嵌在 `Sidebar` 滚动列表中注意固定/联动视口高度或将各卷节点扁平合并进 `Sidebar` 单一 `ListView` / Qt 6 原生 **`TreeView`**）；
     - **方案 B**：采用 Qt 6 原生 **`TreeView`**（继承自 `TableView`，自带 `reuseItems: true` 与树形缩进/展开折叠）。
   - 将 `SettingsPanel.qml` 的 `shortcutRows` 从 `Flickable + Repeater` 迁移到 `ListView`（`reuseItems: true`）。
3. **Qt 6.10+ / 6.12 原生 `SortFilterProxyModel` 接入 `MoveToDialog`**：
   - 使用 `import QtQml.Models` 中的声明式 **`SortFilterProxyModel`** + **`ValueFilter { roleName: "isDir"; value: true }`** 包裹 `browser` 模型（注：仅用于 `MoveToDialog` 这类只看子目录的轻量选择器；主目录 `FileList` 继续遵循 [`listing-shell-costs.md`](listing-shell-costs.md) §8 保持 Rust 侧过滤）。

### 实测与验收门槛

- **实测与实现说明**：
  - Qt 6.12 `qmltestrunner` + `qmllint` + `qmltc` + `qmlcachegen` 实测确认：`DelegateChooser` 支持 C++ 布尔角色（`isHeader`）与静态 JS 对象键（`SettingsPanel.shortcutRows` `header`）并配合 `ListView { reuseItems: true }` 分池复用；`Inspector` `markdownList` 直接在 `"code"`/`"table"` choice 内实例化代码块与表格视图（消除 `codeLoader`/`tableLoader` 与动态 `Qt.binding`）；`GitPanel.qml` 因仍使用动态 JS 数组拼装留待 Step 5 模型改造时同步接入。
  - `SidebarTree.qml` 由 `Column + Repeater` 迁移为虚拟化 `ListView`（`reuseItems: true` + `reusing` 动画/水波纹保护），由 `Sidebar.qml` 传入 `maxTreeHeight: Math.max(192, Math.floor(list.height * 0.55))`；Qt 6.12 `qmltestrunner` 实测在子列表未溢出（`interactive: contentHeight > height + 1` 为 `false`）时滚轮自然透传外层 `Sidebar` 列表，仅千级目录溢出时才启用内部虚表滚动与 `ScrollBar`（`SidebarTreeModel` 保持既有扁平模型与增量 diff，不拆为 Qt `TreeView` 以保留零闪烁行为与既有单元测试）。
  - `MoveToDialog.qml` 接入 `SortFilterProxyModel` + `ValueFilter { roleName: "isDir"; value: true }`，`qmltestrunner` 验证 `append`/`clear` 后自动更新过滤行。
- **已验证检查**：`DAE_QML_LINT=1`、`DAE_QML_TYPEC=1` 与 `DAE_QML_AOT=1` 全量构建通过；修改的 7 个 QML 文件 `qmllint` 0 警告；`node scripts/a11y-audit.mjs --baseline` 全仓 0 问题；`cargo test --package dae-qt --lib` 274 passed（3 ignored）。
- **待手测**：在含 10,000+ 文件、少量文件夹的目录交互测试 `MoveToDialog` 打开与滚动流畅度；在侧栏展开上千子目录测试内存与展开耗时；长 Markdown、大内容搜索结果与“打开方式”弹窗的 `qmlprofiler` `Creating` 对比。

---

## 5. [P2 · Step 5] 残余 `Canvas` 升级与 Qt 6.10–6.12 `QRangeModel` / `Synchronizer` 应用

### 现状与根因

1. **残余 `Canvas` 与默认三角剖分 `Shape`**：
   - [`FileList.qml`](../../qml/FileList.qml#L2544) 的 `measuringRing` 使用默认 `Shape`（三角剖分渲染，在 12×12 dp 小尺寸无 MSAA 时锯齿较明显）。
   - [`FileList.qml`](../../qml/FileList.qml#L1801) 的 `SortCaret` 与 [`MediaPreview.qml`](../../qml/MediaPreview.qml#L187)（[:187](../../qml/MediaPreview.qml#L187)、[:315](../../qml/MediaPreview.qml#L315)）仍使用传统 `Canvas` 2D。
2. **JS 拼装数组 / 每次全表清空重建**：
   - [`CommandPalette.qml`](../../qml/CommandPalette.qml#L524-L537) 每次按键调用 `results.clear()` 并循环 `results.append(...)`，触发整表 reset 与重排。
   - [`OverviewView.qml`](../../qml/OverviewView.qml#L40-L97) 通过循环调用 10 个 `Q_INVOKABLE` 跨 FFI 抓取全部字段拼 JS 数组再喂给嵌套 `Repeater`。
   - [`GitPanel.qml`](../../qml/GitPanel.qml#L67-L102) 与 [`StatusCenter.qml`](../../qml/StatusCenter.qml#L37-L45) 每次读取都用 JS 数组重建列表。
3. **工具栏 `Qt.callLater` 二次帧加载与双向表单绑定**：
   - [`ShellWindow.qml`](../../qml/ShellWindow.qml#L4539) 与 [:4668](../../qml/ShellWindow.qml#L4668) 通过 `Component.onCompleted: Qt.callLater(...)` 异步给工具栏 `Loader` 赋 `sourceComponent`，把工具栏图标拖到了后续事件循环轮次才创建。

### 优化方案

1. **淘汰残余 `Canvas` 与升级 `Shape`**：
   - `measuringRing` 直接复用 `dae.m3` 里已有的单 draw call RHI [`ChromeSpinner`](../../crates/dae-qt/cpp/m3_items.h#L244)，或显式开启 Qt 6.6+ **`preferredRendererType: Shape.CurveRenderer`**。
   - 把 `SortCaret` 与 `MediaPreview` 的播放三角迁到 `glyph://` 光栅缓存或 `Shape.CurveRenderer`（若未来需要复杂动态 2D 绘制，优先使用 **Qt 6.12 正式稳定的 `Qt Canvas Painter` / `QtCanvas2D`** 替代老旧 `Canvas`）。
2. **引入 Qt 6.10+/6.12 `QRangeModel` / 增量模型**：
   - 评估在 C++ 桥接层用 **`QRangeModel`**（Qt 6.12 支持更完善的拖拽与排序）或专用 `QAbstractListModel` 承载分支列表、历史操作记录等中等规模列表，替代 JSON 字符串序列化 + `JSON.parse` + JS 重构数组；`OverviewView` 直接把 `OverviewModel` 的 role 绑定到视图或合并单个结构化返回，去掉 10×N 次跨 FFI 调用；`CommandPalette` 优化为保留可见窗口内差量更新或后端匹配。
3. **简化工具栏初始化与 `Synchronizer`**：
   - 调整 `ShellWindow.qml` 中 `toolbarComponent` 的声明位置（使其在 `Repeater` 创建时已可见），直接声明式绑定 `sourceComponent: pathBar.toolbarComponent(modelData)`，移除 `Qt.callLater` 延迟跳变。
   - 在设置页/筛选栏等“输入控件与配置双向同步”场景可试点 Qt 6.10+ **`Synchronizer`**（`import Qt.labs.synchronizer`），用声明式双向同步替代易破坏绑定的 `onTextChanged` + `Connections` 手工补丁。

### 实测与验收门槛

- **实测与实现说明**：
  - **淘汰 `Canvas` 与升级 `Shape`**：[`FileList.qml`](../../qml/FileList.qml) 的 `measuringRing` 复用 `dae.m3` [`ChromeSpinner`](../../crates/dae-qt/cpp/m3_items.h#L244)（单 draw call RHI 羽化描边并响应 `Theme.motion`）；`SortCaret` 与 [`MediaPreview.qml`](../../qml/MediaPreview.qml) 的两个播放三角迁至 `Shape { preferredRendererType: Shape.CurveRenderer }`（`MediaPreview` 抽为公共内联组件 `PlayTriangle`）。全仓 `rg -n "Canvas\s*\{|:\s*Canvas\b" qml/` 归零。
  - **`QRangeModel` 评估与专用 Rust 模型**：由于操作记录（`Workspace`）与 Git 分支（`DirectoryListModel`）的源数据均常驻 Rust，经评估 C++ `QRangeModel` 需额外跨 `cxx` 拷贝结构并手写 `.qmltypes`/moc 胶水，直接采用 `qtbridge` 原生 `QAbstractItemModel` 更简洁且自动接入 `build.rs` 类型生成：新增 [`GitBranchModel`](../../crates/dae-qt/src/git_branch_model.rs)（配合 [`GitPanel.qml`](../../qml/GitPanel.qml) `DelegateChooser` 分池复用与 `preferredHeight` O(1) 高度）与 [`OperationModel`](../../crates/dae-qt/src/operation_model.rs)（支持头部增量 `beginInsertRows`/环形队列尾删头插，[`Workspace`](../../crates/dae-qt/src/workspace.rs) 改用 `operationCount` + `operationsRevision` 消除每次操作完成时的全表 `operationsJson` 序列化与 `JSON.parse`）。
  - **`OverviewView` 与 `CommandPalette` 增量更新**：[`OverviewView.qml`](../../qml/OverviewView.qml) 改用 `SortFilterProxyModel` + `ValueFilter` 按 `section` 直接绑定 [`OverviewModel`](../../crates/dae-qt/src/overview_model.rs) 角色，移除 `rebuild()` 的 10×N 次跨 FFI 调用；`OverviewModel` 新增单次快照槽函数 `rowsJson()`，[`CommandPalette.qml`](../../qml/CommandPalette.qml) 缓存命令表与概览候选并用原位 `set()` / 尾 `append()` / 单次尾 `remove()` 替换 `results.clear()`，避免键入时触发 `modelReset`。
  - **工具栏初始化与 `Synchronizer`**：[`ShellWindow.qml`](../../qml/ShellWindow.qml) 将 8 个工具栏 `Component` 与 `toolbarComponent()` 移至 `leadingToolbar` 之前并直接声明式绑定 `sourceComponent: pathBar.toolbarComponent(modelData)`，移除两处 `Qt.callLater`；[`CommandPalette.qml`](../../qml/CommandPalette.qml) 搜索框与 [`SettingsPanel.qml`](../../qml/SettingsPanel.qml) 自定义动作表单（含新建保存后 `newActionName`/`newActionArgs` 重置）接入 `Qt.labs.synchronizer` `Synchronizer on text`。
- **已验证检查**：`DAE_QML_LINT=1`、`DAE_QML_TYPEC=1` 与 `DAE_QML_AOT=1` 下 `cargo build --package dae-app` 编译全绿；`cargo test --package dae-qt --lib` 280 passed（3 ignored，含新增 `git_branch_model`、`operation_model` 与 `overview_model::rows_json_serializes_palette_fields` 测试）；`qmltestrunner -platform offscreen` 7 passed（验证 `Shape.CurveRenderer`、`Synchronizer` 双向同步与重置、声明式工具栏 `Loader`、`SortFilterProxyModel` 过滤、`ListModel` 原位差量更新无 `modelReset`）；按 `scripts/a11y-audit.mjs` 规则静态检查全量 `qml/` 0 问题（当前环境无 `node` 二进制，改用等价 Python 检查脚本核验）。
- **待手测**：启动 GUI 后验证命令面板连续快速键入与键盘导航、Git 分支面板展开切换与创建分支、状态中心操作记录新增/重试/清空、设置页自定义动作新增后输入框清空，以及媒体预览与列表列头排序箭头/测算旋转动画视觉效果。

---

## 6. [P3 · Step 6] 提高 `qmlcachegen` AOT 编译率与 Qt 6.12 热重载工作流

### 现状与根因

[`../qml-aot.md`](../qml-aot.md) §12–13 指出，尽管全树 50+ 个文件已跑通 `qmlcachegen`，但在开启完整模块环境时仍存在约 **1,800 条 `[compiler]` 回退提示**（大量绑定无法直编为 C++ `aotBuiltFunctions`，在运行时退化为字节码或动态查找）。核心阻碍如下：
1. **仍有 24 个 `.qml` 文件缺少 `pragma ComponentBehavior: Bound`**：包括基础热点组件 [`ListRow.qml`](../../qml/ListRow.qml)、[`Glass.qml`](../../qml/Glass.qml)、[`Glyph.qml`](../../qml/Glyph.qml)、[`ScrollBar.qml`](../../qml/ScrollBar.qml)、[`Shadow.qml`](../../qml/Shadow.qml)、[`LazySurface.qml`](../../qml/LazySurface.qml)、[`EmptyState.qml`](../../qml/EmptyState.qml)、[`MediaPreview.qml`](../../qml/MediaPreview.qml) 等。
2. **大量未定型属性与无类型注解 JS 函数**：全仓库存在 **196 处 `property var`**（尤其 [`FileList.qml`](../../qml/FileList.qml#L16-L32) 中 `tab`、`searchModel`、`model` 均为 `var`），且高频辅助函数（如 `relativeTime`、`displayName`、`middleElide`、`highlighted`、`groupLabelText`）未加参数与返回值类型注解。
3. **`build.rs` 合成 `plugin.qmltypes` 把 Rust 槽函数与信号全部标为 `"var"`**：[`apps/dae/build.rs`](../../apps/dae/build.rs#L732-L764) 从 Rust 源码解析 `#[qslot]`/`#[qsignal]` 生成占位元数据时，返回值与所有参数都写死了 `type: "var"`，导致 `qmlcachegen` 在静态编译调用 Rust 方法的绑定时全部受阻。
4. **遗留 Qt 5 导入形式与 `qmltc` 豁免项**：28 个文件仍保留冗余的 `import QtQuick.Window`（Qt 6 已并入 `QtQuick`）；[`MediaPreview.qml`](../../qml/MediaPreview.qml) 因 Qt 6.12 `QtMultimedia` 的 `QAudioBufferOutput` 在官方 `qmltypes` 中标记为 `isTypeOpaque: true` 仍需观察 Qt 补丁版本。

### 优化方案

1. **补齐严格作用域与清理导入**：为剩余 24 个 `.qml` 文件补齐 `pragma ComponentBehavior: Bound`；清除 28 处冗余 `import QtQuick.Window`。
2. **渐进强类型化热点文件**：
   - 优先从 [`FileList.qml`](../../qml/FileList.qml)、[`FileGrid.qml`](../../qml/FileGrid.qml)、[`ColumnView.qml`](../../qml/ColumnView.qml)、[`ListRow.qml`](../../qml/ListRow.qml) 入手，将 `model`、`tab` 等 `property var` 改为具体类型（如 `DirectoryListModel`、`QAbstractItemModel` 等）；
   - 为高频 JS 辅助函数补充 Qt 6 类型注解（例如 `function displayName(name: string, extension: string): string`；注意 Qt 6.7+ 起运行时会强制按签名做类型检查与转换，需配合测试确认所有调用端类型契合）。
3. **升级 `apps/dae/build.rs` 的 `qmltypes` 签名推导**：
   - 复用 `build.rs` 已有的 `qml_type()` 映射表解析 `#[qslot]`/`#[qsignal]` 的 Rust 参数与返回类型，生成真实的 `QString`/`bool`/`int`/`QStringList` 等类型签名，让 `qmlcachegen` 对 `dae` 模块的绑定真正走通 C++ 直编。
4. **开发期接入 Qt 6.12 QML Hot Reloading**：
   - 基于 Qt 6.12 新增的 QML Hot Reloading 能力与已有的 `QT_QML_DEBUG` 开关，梳理 Debug 环境下热改 `qml/` 保留界面状态快速预览的脚本/用法（避免每次微调样式都等 Rust + C++ 重链接）。

### 实测与验收门槛

- `DAE_QML_LINT=1`、`DAE_QML_TYPEC=1` 与 `DAE_QML_AOT=1` 全绿；`qmlcachegen --dump-aot-stats` 下 `FileList.qml` 等核心文件的 fallback 占比进一步下降。
- 若进一步打开 `QV4_FAIL_ON_INVALID_AOT=1` 做抽检，核心浏览路径不触发失效中止。

---

## 7. 分步实施路线

后续严格按以下 6 步小步快跑，每一步单独提交、单独跑通 `DAE_QML_LINT=1` / `DAE_QML_TYPEC=1`（或本地构建/冒烟测试）后再进入下一步：

1. **Step 1（P0 · 已实施 `bf209c1`）**：补全 11 处漏配 `reuseItems: true` 的 `ListView`（`Sidebar` 主列表因 `treeLoader` 保留至 Step 4）+ 为现有复用视图补齐 `onPooled`/`onReused`、`Behavior` 防闪和 `FileGrid` 滚动隐藏 tooltip（已过 `qmltc`/`qmlcachegen`、`qmllint` 改文件 0 警告、`dae-qt` 272 单元测试）。
2. **Step 2（P0 · 已实施 `2c89964`）**：`Glass.qml` 补齐 `pragma ComponentBehavior: Bound` 并下沉按需 `glassLoader`（`maskGrab.live: false`）+ 拆出 `Workspace.activeTransferTargets` 与标量汇总属性解除 `FileList`/`TransferChip`/`ShellWindow` 与空闲 `TopBar` 的 `JSON.parse`（已过 `qmltc`/`qmlcachegen`、`qmllint` 改文件 0 警告、`dae-qt` 273 单元测试）。
3. **Step 3（P1 · 已实施 `53f378b`）**：`FileList`/`FileGrid`/`ListRow` 等热路径 Delegate 瘦身（C++ 缓存 `Shell.measureAdvance` + 快路径替换每行 2 个 `TextMetrics`，共享 `TextMetrics` 替代 `Qt.createQmlObject`，`renameOverlay` 共享浮层与互斥背景/图标收敛，优化 `relativeTime` 与移除预计算 `fullTimestamp()`，补齐 `Text.PlainText`、非 `tnum` 文本 `font.preferShaping: false` 与 `dpr` 下传；保留 `MouseArea` 并上提 `FileGrid`/`ColumnView` 拖拽状态）；已过 `qmltc`/`qmlcachegen`、`qmllint` 修改文件 0 新警告、`dae-qt` 274 passed（3 ignored）、`qmltestrunner` 冒烟 4 passed；12 万行 `qmlprofiler` 对比与交互回归待手测。
4. **Step 4（P1 · 已实施）**：`Inspector` `markdownList`、`ContentResults`、`OpenWithDialog` 与 `SettingsPanel` `shortcutRows` 接入 `DelegateChooser` + `ListView` 分池复用（`GitPanel` 留待 Step 5 模型改造）；`SidebarTree` 迁至 `maxTreeHeight` 限高虚拟化 `ListView`（`reuseItems: true`）；`MoveToDialog` 接入 `SortFilterProxyModel` + `ValueFilter` 过滤目录。已过 `DAE_QML_LINT=1`/`DAE_QML_TYPEC=1`/`DAE_QML_AOT=1` 编译、`qmllint` 0 警告、`a11y:audit` 0 问题与 `dae-qt` 274 passed（3 ignored）；交互万级目录/大树/长文档采样待手测。
5. **Step 5（P2 · 已实施）**：`FileList` `measuringRing` 复用 `dae.m3` `ChromeSpinner`，`SortCaret` 与 `MediaPreview` 双播放三角迁至 `Shape { preferredRendererType: Shape.CurveRenderer }`（`qml/` 零残余 `Canvas`）；评估 `QRangeModel` 后新增 Rust `GitBranchModel`（配合 `GitPanel` `DelegateChooser`）与 `OperationModel`（替换 `operationsJson` 与 `JSON.parse`），`OverviewView` 接入 `SortFilterProxyModel` 直接绑定角色，`CommandPalette` 缓存候选并改用原位差量更新 + `Synchronizer`，`SettingsPanel` 自定义动作接入 `Synchronizer`，`ShellWindow` 工具栏前置组件并声明式绑定 `sourceComponent` 移除 `Qt.callLater`（已过 `DAE_QML_LINT=1`/`DAE_QML_TYPEC=1`/`DAE_QML_AOT=1` 全量构建、`dae-qt` 280 passed / 3 ignored、`qmltestrunner` 7 passed 与等价静态 a11y 检查 0 问题；GUI 交互回归待手测）。
6. **Step 6（P3）**：全树补齐 `pragma ComponentBehavior: Bound`、去冗余 `QtQuick.Window`、热点属性/函数强类型化、升级 `build.rs` 槽函数 `qmltypes` 推导，并记录 Qt 6.12 Hot Reloading 调试用法。
