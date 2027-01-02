# QML 预编译：把 53 个文件的首启编译挪到构建期

> **状态：已接入。release 默认开启，debug 默认跳过；首启收益已实测，热启收益未测。**
> 接法在 `apps/dae/build.rs` 的 `mod aot`，改动只有那一个文件加两个 workflow 的
> 环境变量。测出来的数字只有一组（Windows，`dist\dae.exe`），换平台前别当成结论。

## 1. 为什么

`rcc` 只把 `.qml` 源码装进二进制。于是每次「冷」启动——装完第一次、升级后第一次、
或者用户清过缓存——`QQmlApplicationEngine` 都要把整棵树解析、编译一遍，再写 53 个
`.qmlc`（2.0 MB）进 `%LOCALAPPDATA%\dae\cache\qmlcache`。

5 轮交替测量，进程 spawn → 首个窗口句柄：

| 状态 | 各轮 ms | 中位 |
|---|---|---|
| 改造前 · 缓存热 | 863, 874, 851, 849, 851 | 851 |
| 改造前 · 缓存冷 | 1137, 1120, 1118, 1122, 1115 | 1120 |
| 改造后 · 缓存热 | 828, 856, 845, 877, 831 | 845 |
| 改造后 · 缓存冷 | 848, 860, 863, 822, 873 | 860 |

**冷的那 265 ms（首启的 23%）就是解析 + 编译 + 写缓存**，预编译之后不再发生：冷启动
1120 → 860 ms，且与热启动持平（845，差异在噪声里）；启动后
`%LOCALAPPDATA%\dae\cache\qmlcache` **一个 `.qmlc` 都不会再写**。热启动没有可宣称的收益。

## 2. 是怎么接的

CMake 的 `qt_add_qml_module` 会自动做两件事，cxx-qt-build 没有对应实现，所以这里手工复刻：

1. **每个文件一个编译单元**：
   `qmlcachegen --resource-path /qt/qml/dae/qml/<f>.qml -I <qml_modules> -i <qmldir> -I qml -o <out>.cpp <f>`
2. **一个 loader**：`qmlcachegen --resource-name dae_qmlcache -o …/dae_qmlcache_loader.cpp <各文件的资源路径…>`
   —— 输出文件名必须以 `qmlcache_loader.cpp` 结尾、并给 `--resource-name`，
   `qmlcachegen` 才进 loader 模式（见 Qt 的 `tools/qmlcachegen/qmlcachegen.cpp`：
   `outputFileName.endsWith("qmlcache_loader.cpp")`）。

loader 生成的是一个 `QQmlPrivate::RegisterQmlUnitCacheHook`，把
`qrc:` 路径映射到各单元导出的 `qmlData` / `aotBuiltFunctions`。引擎
`load("qrc:/qt/qml/dae/qml/Main.qml")` 时先查这张表，命中就用 native unit。

`.qml` 仍然留在 qrc 里：单元是**缓存**，不是替代品。查表按 URL 命中；某个单元的
lookup 签名对不上（Rust 侧属性变了而单元没重编）时，引擎回退到编译源码，不会失败。

### 2.1 `cpp/qml_cache_init.cpp` 是必须的，不是样板

`cxx-qt-build` 把所有 C++ 编进**一个静态归档**，而静态归档只在有符号被引用时才交出
对应的 object。loader 靠 CRT 构造函数自注册，没有任何外部引用它——于是链接器把它
（以及它引用的每一个单元的 `qmlData`）全丢掉，引擎照旧在运行时编译 QML。

这个坑是实测出来的，不是推演：只生成单元、不加 anchor 的构建**启动照旧、日志照旧**，
唯一的信号是 `%LOCALAPPDATA%\dae\cache\qmlcache` 又被写进了 53 个 `.qmlc`。

所以 `main.rs` 里那次 `dae_qml_cache_init()` 调用只有一个作用：制造那条引用链
（Rust → anchor object → loader → 各单元）。它由 `DAE_QML_AOT` 宏守着，
没有生成单元的构建里它是个空函数。

**Rust 类型要可见，否则编译成果会打折。** `crates/dae-qt` 的 build script 已经把
`qmldir` 与 `plugin.qmltypes` 导出到 `target/cxxqt/qml_modules/dae/`，这里通过
`-I <qml_modules> -i <qmldir>` 交给 `qmlcachegen`，`import dae 1.0` 的
`#[qobject]` 类型才解析得到。实测 `qml/FileList.qml` 编译出 **210 个 AOT 函数、
0 个 fallback**（`aotBuiltFunctions[]` 里只有结尾的 `{0,0,nullptr,nullptr}`）。

## 3. 开关

| `DAE_QML_AOT` | 行为 |
|---|---|
| 未设置 | `PROFILE=release` 时开，失败降级为警告；debug 跳过 |
| `1` | 任何 profile 都开，**失败即构建失败**（CI 用这个） |
| `0` | 关 |

定位工具：`DAE_QMLCACHEGEN` → `QMAKE -query QT_INSTALL_BINS`（与
`crates/dae-qt/build.rs` 用的是同一个 Qt）→ `PATH`。找不到就降级，不拦构建。

`qt-check.yml` 与 `release.yml` 的 Qt 腿都设了 `DAE_QML_AOT=1`：前者保证
Linux / macOS 在合入前就看到预编译的错误（这个 job 存在的理由就是不让 release
标签成为那两个平台的第一个编译器），后者保证发出去的包真的带单元。

## 4. 成本

- 生成 C++ 约 **18 MB / 51 个单元**，`qmlcachegen` 自身约 5.5 s。
- 这些 `.cpp` 要跟着编一遍：debug 下有单元时 `cargo build -p dae-app` 实测 26–29 s；
  release 只重编 `dae-app` 并做 fat LTO 链接时 2m02s（链接本来就要这么久）。
- QML 改动会让 build script 重跑；只要它重跑，cxx-qt 那整个 C++ 归档都会重编
  （cc-rs 的陈旧判断在这一层不是按文件生效的），debug 下实测 +25 s。所以编辑 QML 的
  迭代成本在 debug 上是正常的，在 `DAE_QML_AOT=1` 的检查/发布构建上是 +25 s 起。
- debug 因此默认跳过——那不划算。

## 5. 怎么确认它真的生效

**缓存目录不是信号。** 旧版这一节让人删掉
`%LOCALAPPDATA%\dae\cache\qmlcache` 再启动，看有没有重新写进 53 个 `.qmlc`。在 Qt
6.12 上这个检查**证明不了任何事**：qrc 里的 QML 无论是否 AOT 都不写这个目录——
用 `DAE_QML_AOT=0` 编的二进制连跑几次，目录同样不存在。

现在的检查是**计时**：同一份代码编两次（`DAE_QML_AOT=0` 与 `=1`），交替跑，比
`qml-loaded`：

| 构建 | `qml-loaded` 中位（8 组交替） |
|---|---:|
| `DAE_QML_AOT=0`（运行时编译） | 921.6 ms |
| `DAE_QML_AOT=1`（预编译单元） | 905.6 ms |

差值只有 **~16 ms**。AOT 仍然让构建失败可见（`DAE_QML_AOT=1` 是 fatal），但别再引用
§1 的 265 ms——那是另一个指标（spawn → 窗口句柄）、非交替测量，而且包含冷缓存下写
2 MB `.qmlc` 的磁盘成本，不是编译本身。

`qmlcachegen --dump-aot-stats` 仍可用来确认某个文件确实编成了 C++（`aotBuiltFunctions[]`
里的 `nullptr` 项是回退到字节码的函数）。

## 6. 首启 `engine.load` 的 924 ms 拆开了（2026-10-31）

**前提是 AOT 真的生效。** 按 §5 的交替计时确认（差值 16 ms 量级，不是缓存目录）。
同一批运行里 `qml-loaded` 中位 954.6 ms，与 §1 改造后的冷启动 860 ms 同一量级，
和改造前的 1115–1137 ms 已经分开。

`DAE_STARTUP_PERF=1` 现在多三个点。它们由 QML 与模型各自标记
（`crates/dae-qt/src/startup.rs`），同名阶段只打印第一次：

| 点 | 位置 | 含义 |
|---|---|---|
| `qml-root-completed` | `ShellWindow.qml` 的 `Component.onCompleted` 第一条 | 对象树建完 |
| `qml-first-model` | `model.rs` / `overview_model.rs` 发布行之前 | 首屏数据 |
| `qml-first-list` | 列表的 `ListView` 与概览看板的 `Flickable` 的 `onContentHeightChanged` | 首屏布局 |

`qml-first-model` 标在模型里、不是 QML 里：QML 的 `onModelReset` / `onCountChanged`
在视图自己的连接**之后**才跑，会把布局算成数据。第一版就是 QML 标记，实测
`qml-first-list` 比 `qml-first-model` 早 5–6 ms，顺序倒挂。

7 次 release + AOT（Windows，`target\release\dae.exe`，中位）：

| 分段 | 中位 | 占 `engine.load` |
|---|---:|---:|
| `qml-engine` → `qml-root-completed`（实例化） | **745.4 ms** | **80.6%** |
| `qml-root-completed` → `qml-first-model`（建 tab + 概览扫描 + 模型） | 161.7 ms | 17.5% |
| `qml-first-model` → `qml-loaded`（`onCompleted` 余下 + load 返回） | 17.2 ms | 1.9% |
| `qml-loaded` → `qml-first-list`（列表布局） | 3.8 ms | 0.4% |
| **`qml-engine` → `qml-loaded`** | **924.2 ms** | 100% |
| `qml-loaded` → `first-frame`（首次绘制） | 278.0 ms | — |

**结论：AOT 之后 `engine.load` 的大头是实例化，不是编译，也不是数据。** 977 ms 里
745 ms 花在把 `ShellWindow` 那棵树的对象建出来（`Component.onCompleted` 之前的
`engine.load` 内部），首屏数据 162 ms，列表布局只有 4 ms。首批行到达时 `engine.load`
还没返回，布局发生在它返回之后、下一轮事件循环里；随后到首帧的 278 ms 才是绘制。

**数字的稳定性。** 同一二进制、同一天，不同批次之间绝对值会漂 ±10–15%
（实例化在 622–827 ms 之间出现过，批次内很稳，批次之间不稳），所以表里只承诺比例：
实例化约 80%、数据约 17%、布局 <1%。换机器或换 Qt 版本要重测，别引用绝对值。

**下一步该看哪里。** 实例化 745 ms 是新的最大项，但它不是「编译 QML」——§7 用探针
把对象数量、绑定、单元加载、Rust 对象和大组件逐个排除掉之后，指向的是每个组件文件
第一次被实例化时的引擎侧准备成本。首帧前的 278 ms 是第二项，和首屏数据同量级，
比布局本身大两个数量级。

## 7. 首启实例化的 ~700 ms 排除了什么（2026-10-31）

§6 把 `engine.load` 拆成「实例化 745 ms / 数据 162 ms / 布局 4 ms」之后，下一步是找出
那 745 ms 花在哪。结论先说：**它不是对象数量、绑定、单元加载、Rust 对象或某一个大组件，
而是每个组件文件第一次被实例化时的引擎侧准备成本。**

用 `DAE_STARTUP_PERF=1` 与几个临时探针（均已移除）量到的边界：

| 假设 | 测法 | 结果 |
|---|---|---|
| 单元加载（AOT 反序列化） | `QQmlComponent` 只加载不创建 | 45 ms（Main.qml）；再预载 10 个文件各 <0.1 ms |
| 对象数量 | `Component { Item {} }` 创建 1000 个 | **0–3 ms** |
| 绑定求值 | 1000 个带 anchors + `Theme.*` 绑定的 Rectangle | **8–11 ms** |
| Rust 对象构造 | 单独 `createObject` AppConfig / TrashModel / OverviewModel / ShellCommandModel | 每个 **0 ms** |
| Canvas（542 个 Glyph） | 把 Glyph 的 Canvas 换成 Rectangle 做交替 A/B | 无差异 |
| 终端项（profiler 报 638 ms） | 在 `TerminalItem` 构造函数两端加标记 | ~~2 ms~~ **535 ms**，§14 复核推翻了这一行 |
| 子组件 `onCompleted` | Sidebar 的 `Spaces.refresh` + `sidebarModel.refresh` 两端加标记 | 各 **0.2 ms**，且都在根 `onCompleted` **之后**才跑 |
| 同一棵树第二次实例化 | 运行时再建一个 `ShellWindow` | **~206 ms**（含它自己的启动工作），说明类型热了以后树本身很便宜 |
| 未在首启路径上的组件类型 | 首次 vs 第二次 `createObject`（SettingsPanel / CommandPalette / OpenWithDialog / BulkRenameDialog） | 首次 0–21 ms，第二次 0–13 ms |

把树拆开量之后，剩下的解释只有「每个组件文件第一次被用到时，引擎要为它建类型、准备
绑定表、准备单元数据」，按每个文件 5–15 ms、首启路径约 50 个文件算，正好是 700 ms
的量级。第二次 `ShellWindow` 只花 ~50 ms 创建，因为所有类型都已经热了。

**所以 AOT 之后能砍的不是「编译」，而是「首启路径上碰到的组件类型数量」。** 已经
LazySurface 掉的 14 个面板不再计入。菜单（DisplayMenu / FilterMenu / ContextMenu /
MenuList）也量过：profiler 的计数里 `MenuList.qml` 一共创建了 **1152 个对象**
（全树 6113 的 19%），按每对象 ~8 µs 算约 **10 ms**；把它们改成按需创建要先动 19 处
`menu.*` 引用，收益远小于风险，不做。

**工具注意事项。** `qmlprofiler` 能连上，但代价很大：要 `QT_QML_DEBUG`
（`DAE_QML_PROFILE=1` 可给 release 打开，见 `crates/dae-qt/build.rs`），而 QML 调试
服务会**绕过 AOT 单元**，并且每个事件都有开销。一般**不要用 profiler 的绝对时间做结论**，
只用它的事件计数（哪些组件被创建了多少个）。但 `TerminalItem` 那个 638 ms 是个例外：
§14 用 C++ 标记复核它确实阻塞了 535 ms，错的是本节当时的「2 ms」。

**§14 复核（2026-10-31）推翻了本节的主要归因。** 745 ms 实例化里约有 **535 ms 是
一次性字体/Windows 平台成本**，由首启路径上**第一个同步文本控件**承担；换掉那个控件，
成本原样转移，剩下才是「组件类型首次准备」的 ~200 ms。所以「组件类型数量 × 5–15 ms」
只解释小头，首启真正该动的是字体初始化，不是组件清单。

## 8. 首帧前的 ~290 ms 是 GPU 初始化，不是 QML（2026-10-31）

§6 的 `qml-loaded` → `first-frame` 这一段（中位 278 ms）一直没拆开。换渲染后端就
能看出来：同一二进制、同一棵树，只改环境变量：

| 后端 | `qml-loaded` | `qml-first-list` | `first-frame` | load → frame |
|---|---:|---:|---:|---:|
| D3D11（默认） | 958.2 ms | 974.7 ms | 1247.0 ms | **289 ms** |
| `QT_QUICK_BACKEND=software` | 987.1 ms | 991.0 ms | 1044.9 ms | **58 ms** |

QML 侧的布局只有 ~4 ms，软件后端画完整棵树到第一帧也只要 ~58 ms；换成 D3D11 多出来的
**~230 ms 是设备/交换链创建和第一帧上传**，不是布局、不是文本整形、也不是 Canvas
（§7 已把 Canvas 排除）。

**提前显示窗口不能把它重叠掉。** 把 `ShellWindow` 的 `visible: false` 改成 `true`，
让窗口在 `engine.load` 期间就暴露、让渲染线程先建设备，交替 A/B 反而更差：

| | `qml-first-list` 中位 | `first-frame` 中位 |
|---|---:|---:|
| 加载完成后才显示（现状） | 991.6 ms | 1206.6 ms |
| 一开始就显示 | 1228.4 ms | 1243.1 ms |

渲染线程和 GUI 线程抢 CPU，布局被推迟 230 ms，首帧没有提前。已回退。

**结论**：这一段要么接受（D3D11 初始化是平台成本），要么走 Qt 内部（提前建 RHI
设备、或换成 `QQuickRenderControl` 预热），都不是 QML 侧能改的。真正还能动的是
§7 的组件类型数量——那需要 `qmltc` 级别的改造；这类改造只保留为构建期校验，见 §10。

## 9. 还没做

- **qmlsc 的严格面。** `qmllint` 已接（§12），但 `qmlcachegen --warnings-are-errors`
  没有接：一份能解析同目录组件的模块环境里仍有约 1800 条 `[compiler]` 提示（未标注
  类型的 JS 函数/调用、数组写入非序列类型等），它们是「这段绑定编不成 C++、运行时
  回退」的性能提示，不是错误。清零是另一个量级的改造。
- **AOT 对同目录组件的解析（已试，收益为零）。** `qmlcachegen` 不做隐式目录导入，
  `Glyph`、`DialogHeader` 这类同目录类型在单元里未知，实例化回退到运行时查找。
  补模块 qmldir 并显式 `import dae 1.0` 能把回退从 2464 降到 1010，但热启动不变，
  已回退，见 §13。
- **`.js` 单个文件的收益**：三个 `.js` 单元的 `aotBuiltFunctions[]` 都是 0 项
  （JS 只预编成字节码，没有 AOT 函数），所以不存在「AOT 函数」层面的收益；单独再量
  它们省下的解析时间会低于启动抖动，不做。

## 10. `qmltc` 只做构建期校验（2026-10-31）

`apps/dae/build.rs` 的 `mod typec` 在 `DAE_QML_TYPEC=1` 时对每个 `.qml` 文档跑一次
`qmltc`，失败即构建失败（`qt-check.yml` 的 Qt 腿开这个开关）。**它不产出任何运行时
代码**：49 个文档里只有 `qml/MediaPreview.qml` 被跳过——Qt 6.12 QtMultimedia 自带的
qmltypes 把 `QAudioBufferOutput` 标成 `isTypeOpaque: true`，qmltc 拒绝为 opaque 属性
生成 setter；错误在 Qt 的元数据，不在本树，类型导出后删掉 `SKIPPED` 条目即可。

要让 qmltc 跑通，下面几件事缺一不可：

- **`--resource` 映射。** qmltc 拒绝不在 qrc 里的文件（"No resource paths for file"）。
  build.rs 按 `QML_FILES` 生成 `files.qrc`，与 rcc 的资源别名同源，避免「按一个路径
  编译、按另一个路径挂载」。
- **剥掉 cxx-qt 的 opaque 占位。** 生成的 `plugin.qmltypes` 把只在属性里出现的
  `QString`/`bool`/`double` 等内建类型写成 `isTypeOpaque: true` 的 `Component`
  占位；qmllint 接受，qmltc 报每个 `dae` 类型的每个属性 "Type of property 'x' is
  unknown"。校验前复制一份并删掉这些块，生成文件本身不动。
- **`depends QtQuick`。** 列表模型的 prototype 是 `QAbstractListModel`，cxx-qt 不会
  从 prototype 名字推断依赖，所以在 `crates/dae-qt/build.rs` 里显式
  `QmlModule::new("dae").depend("QtQuick")`；校验用的 qmldir 副本也带这一行。
- **`Shortcut.js` 的导入别名。** `import "Shortcut.js" as Shortcut` 会遮蔽 QML 的
  `Shortcut` 类型，qmltc 报 "Shortcut was not found. Did you mean Shortcut?"。四个
  文件统一改成 `as ShortcutJS`。
- **两个手写模块的元数据。** `qml/dae/terminal/` 与 `qml/dae/activation/` 补了
  `qmldir` + `qmltypes`，描述运行时注册的 `TerminalItem` 与 `Activation` 单例。
  它们只给工具链（qmltc/qmllint）看，不进 qrc。

### 运行时接线的尝试与回退

运行时路径（生成的构造函数替换 `engine.load`）试过，**已放弃**，原因不只是「省不到
100 ms」：

- qmltc 把生成的类放在匿名命名空间里。`Main.qml` 继承 `ShellWindow`，基类定义和它
  的 `staticMetaObject` 必须与子类在同一个 TU，所以只能用「全部 49 个单元 + 各自的
  moc + 入口」拼一个大 TU；还要给生成头补 `qqmlintegration.h`、补直接依赖头，并把
  同一头里的基类定义排到子类前（`PropertiesDialog.qml` 先声明 `PermissionRow`，后
  声明它内联继承的 `Toggle`）。
- 这个 TU 依赖私有 API（`private/qqmltcobjectcreationhelper_p.h` 等）与
  `QtQmlModels`/`QtQmlMeta`；在 Windows 上还卡在 `QQuickCanvasItem` 没有
  `Q_QUICK_EXPORT`（`Glyph.qml` 的 Canvas 用到），链接直接失败。
- 勉强链上之后，窗口在 25 s 内**没有完成构造**：`ExplorerPrefs is not defined`、
  `Binding loop detected for property "tabs"`、`QQuickColorValueType` 构造错误等。
  同一份构建的 AOT 基线是 `qml-loaded` 809.56 ms、`first-frame` 1102.47 ms，qmltc
  侧拿不到可比的数字。

§11 实测热启动下 AOT 只省 ~50 ms，运行时 qmltc 即便成功也基本没有空间，
却要背上私有 API、单 TU 与平台导出限制。所以最终形态是本节开头的「只做校验」。


## 11. 热启动的 A/B（2026-10-31）

§5 的 16 ms 是在更早的一组交替测量里得到的。热启动这一条一直没测：同一份 release
代码编两次（`DAE_QML_AOT=0` / `=1`），Windows，`DAE_STARTUP_PERF=1`，每次
`timeout 5` 启动，8 组交替（奇偶轮换先后顺序），取中位：

| 构建 | `qml-loaded` 中位 | `first-frame` 中位 |
|---|---:|---:|
| `DAE_QML_AOT=0` | 877.7 ms | 1090.8 ms |
| `DAE_QML_AOT=1` | 823.7 ms | 1038.4 ms |
| 差值 | **54.0 ms** | **52.4 ms** |

第一次启动（DLL、字体缓存都冷）那一对是 1429.5 → 968.4 ms，差距更大，但只有一对，
不能当结论；其余七对都在 ±60 ms 内。

Qt 6.12 的 qrc QML 不写 `.qmlc` 目录（§5），所以这里省下的不是磁盘缓存，而是每次
启动都要做的源码解析与字节码编译。热启动下 AOT 仍然值 ~50 ms，但量级不大——这和
§6 的结论一致：AOT 之后的大头是实例化，不是编译。

## 12. `qmllint` 接入与 `qmlsc` 的严格面（2026-10-31）

`apps/dae/build.rs` 的 `mod lint` 在 `DAE_QML_LINT=1` 时对每个文档跑 `qmllint`
（同 `mod typec` 的 `-I target/cxxqt/qml_modules -I qml -i qml/qmldir`），输出里出现
任何 `Warning:`/`Error:` 行即构建失败；`qt-check.yml` 已开这个开关。它补的是
qmlcachegen 不报的那一层：绑定不再解析时，AOT 单元只会退化成运行时查找，构建照样
成功。

接入前清了 149 条告警，全树现在为零：

| 类别 | 数量 | 处理 |
|---|---:|---|
| `unqualified` | 125 | 两个文件补 `pragma ComponentBehavior: Bound`；嵌套组件里对 delegate/父级属性的访问改成 `id.属性` |
| `missing-property` | 19 | `Loader.item` 用 `as MediaPreview` / `as SidebarTree` 转换；真正动态的 4 处和 `QStringList.length`（qmllint 类型模型没有这个成员）用 `// qmllint disable missing-property` 精确豁免 |
| `id-shadows-member` | 4 | `header`、`overviewModel` 两个 id 与属性同名，改名 |
| `import` | 1 | `qmllint` 显式 `-i qml/qmldir`，否则 `Theme` 的单例声明看不到 |

**`--max-warnings 0` 在 Qt 6.12 上不能用。** 对 `ShellWindow.qml` 它会让 qmllint 以
127 退出且不打印任何东西（`1`–`10000` 都正常）。所以 `mod lint` 不依赖该选项，改为
解析报告里的 `Warning:` / `Error:` 行。升级 Qt 后可以再试。

**`qmlcachegen --warnings-are-errors` 没有接。** 在给全树补上显式 `import dae 1.0`
并生成完整模块 qmldir 的原型环境里，仍剩约 1800 条 `[compiler]` 提示：409 条未类型化
的 JS 调用、272 条未标注类型的函数、117 条数组写入非序列类型，以及 `QJSValue` 查找、
`QtObject::platform.os` 遮蔽等。它们是 qmlsc「编不成 C++、运行时回退」的提示，不是
错误，清零等于重写大部分 JS 绑定，暂不接入。

**顺带发现的 AOT 盲点。** `qmlcachegen` 不做隐式目录导入：`qml/Toast.qml` 引用同目录
的 `Glyph` 时，AOT 单元里 `Glyph` 是未知类型（`Toast.qml` 仍有 93 个 AOT 函数，但
每次实例化 `Glyph` 都回退到运行时查找）。补模块 qmldir 并显式 `import dae 1.0` 后，
同一文件的告警从 33 条降到 1 条。覆盖率确实提高了，但启动没有收益，见 §13。

## 13. AOT 同目录组件：覆盖率上去了，启动没变（2026-10-31）

§12 末尾那条盲点做完了，结论是**不值得**，改动已全部回退。全树 AOT 回退从 2464 条
降到 1010 条（编译成功 4037 → 5491，总条目都是 6501），但热启动与实例化都在噪声内
不动。

### 怎么做的

构建期生成一个 `dae` 模块 `qmldir`：`typeinfo`（cxx-qt 的 `plugin.qmltypes`）+
全部组件条目；编译时把 `.qml`/`.js` 复制到同目录，`qmlcachegen -I <模块根>` 编译
副本。模块随树挂到私有根 `qrc:/qt/qml/dae_aot/dae/`，24 个缺省的文件补
`import dae 1.0`。编译产物里同目录类型因此从“未知、运行时查找”变成限定的
`dae/<Type>`。

### 三个实现上的硬约束

1. **`qmlcachegen` 不读隐式目录。** 它用 `--resource-path`（qrc URL）而不是本地源
   文件路径去算隐式导入目录；没有 `--resource` 映射时这个目录读不出来。把文件复制
   到临时目录并在旁边放一个无 `module` 行的 qmldir 不会让兄弟类型可见。只有模块
   qmldir 能把它们变成 `dae/<Type>`。
2. **运行时签名校验不认 `prefer`。** Qt 的 `Validator::getTypeFromModule`
   （`qqml.cpp`）先用 `urlsForModule(uri)` 取第一个 qrc 模块目录，再直接拼
   `<目录>/<qmldir 里的文件名>`；它不解析 `prefer`。所以“编译期模块 + prefer 指回
   `:/qt/qml/dae/qml/`”的单元会在运行时被整体拒绝（`QV4_FAIL_ON_INVALID_AOT=1`
   会直接退出）。要过校验，qmldir 必须和 QML 文件同目录——这也是最终把挂载点移到
   私有根 `qrc:/qt/qml/dae_aot/dae/` 的原因。
3. **手写 qmltypes 的 `name` 必须是 C++ 全名。** 非复合类型校验走
   `QMetaType::fromName(name + "*")`；`TerminalItem` 注册成 `dae_qt::TerminalItem`，
   而 `terminal.qmltypes` 原来写的是不带命名空间的 `TerminalItem`，`TerminalPanel.qml`
   的单元一直校验失败。改成 `dae_qt::TerminalItem` 后全部 50 个文档通过严格校验。
   这条与布局无关，将来若单独修，只需改那一行。

### 测量

Windows，release，`DAE_STARTUP_PERF=1`，每组 8 轮交替（奇偶轮换先后），取中位；
实例化 = `qml-root-completed` − `qml-engine`：

| 构建 | 实例化 | `qml-loaded` | `first-frame` |
|---|---:|---:|---:|
| 旧 AOT（基线） | 613.3 ms | 778.3 ms | 988.8 ms |
| 新 AOT（同目录模块） | 616.6 ms | 783.5 ms | 990.4 ms |
| 新 AOT | 614.9 ms | 778.4 ms | 981.6 ms |
| 新构建 · `DAE_QML_AOT=0` | 621.3 ms | 788.0 ms | 992.8 ms |

旧/新 AOT 的差在噪声内；新树里 AOT 相对无 AOT 只剩 **~10 ms**（§11 量到的是 ~54 ms，
但那次的无 AOT 基线是 877.7 ms，机器状态不可直接比）。**实例化没有变化**：AOT 之后
的大头不在绑定/函数能不能编成 C++。§7 把这一大头归因到「每个组件文件的首次准备」，
§14 复核后其中约 535 ms 其实是一次性字体/Windows 平台成本。覆盖率从 62% 提到 84%
也没有动这一项。

所以止损在这一步：不保留模块目录、全树导入和私有挂载点，`docs` 只留这条负结果。
再往上就不是 QML 侧能改的了。

## 14. 首帧前创建了什么，以及那 535 ms 不是「组件太多」（2026-10-31）

§7 把首启实例化归因到「首启路径上的组件类型数量」。用 `qmlprofiler` 把首启对象抓下来、
再用进程内标记复核那几笔大时间之后，这个归因只对了一小半：实例化里有一笔 **~535 ms
的一次性字体/Windows 平台成本**，由首启路径上**第一个同步文本控件**承担。换掉那个控件，
钱就跟着换；组件数量本身不是杠杆。

### 测量方法

`DAE_QML_PROFILE=1` 的 release，`qmlprofiler --include creating,javascript,binding`
（QML 调试服务绕过 AOT，所以只用**事件计数**；时间用 `DAE_STARTUP_PERF` 与临时 C++ 标记
交叉验证，标记已移除）。trace 在 `target/profiler/traces/`：
`qmlprofiler-trace-dae-2026-10-31-222427.qtd`、`...-full-2026-10-31.qtd`。

### 首帧前创建了什么

首个 SceneGraph range 之前：**5069 次创建、81 种类型**——32 种 Qt 内建（4731 次）、
37 种自定义 QML 类型（325 次）、12 种 Rust 类型（13 次）。§7 估的「约 50 个文件」偏高，
实际自定义类型只有 37 个。实例数前列：`Text` 852、`Item` 798、`Rectangle` 600、
`Connections` 508、`Canvas` 474、`MouseArea` 346、`Glyph` 229、`Row` 206、`Image` 170、
`Accessible` 147。按「在哪个文件里创建」：`Glyph.qml` 1374、`MenuList.qml` 1152、
`OverviewView.qml` 877、`ShellWindow.qml` 317、`FileList.qml` 190、`PreviewPanel.qml`
176。首帧之后另有 1044 次（侧栏行 714 + Glyph 252 + 概览 78），那属于首帧布局，
不在 `engine.load` 里。

### 那 535 ms 在哪里

终端面板还随窗口创建时，profiler 把 **517.9 ms** 记在第一个 `TerminalItem` 上。
C++ 标记复核（Windows，release + AOT）：

```
term-ctor-begin       66.71 ms
term-measure-begin    66.75 ms
font-db warm end     189.75 ms
term-measure-end     601.51 ms   ← measureCells 里第一次 QFontMetricsF
qml-root-completed   637.41 ms
qml-loaded           774.14 ms
```

把 `TerminalPanel` 改成首次点击才创建后，`TerminalItem` 从启动路径上消失了，但这
535 ms **原样转移**到 `PreviewPanel` 的富文本 `TextEdit`（profiler 538.3 ms）；再把那块
`TextEdit` 临时删掉，它又转移到下一个文本控件，`qml-root-completed` 仍停在 600–700 ms。
所以它不是某个组件的属性，而是**进程里第一次同步字体/文本度量**的一次性成本。

排除法（同一构建，只改环境或开关）：

| 变量 | 结果 |
|---|---|
| `QT_QPA_PLATFORM=offscreen` / `minimal` | `qml-loaded` **~830 → ~100 ms**，块消失 |
| `QT_QUICK_BACKEND=software` | 仍在（实例化 ~700 ms），不是 D3D11 |
| `QSG_RENDER_LOOP=basic` | 仍在 |
| 关掉字体预热线程 | 仍在（~600–735 ms） |
| 应用字体改成单一 `Segoe UI` | 仍在 |
| `QT_IM_MODULE=none`、`fontengine=freetype` | 仍在 |

`QT_LOGGING_RULES=qt.qpa.*,qt.text.font.*` 的日志显示：主线程在第一次同步文本度量时
先等到字体库预热结束（~190–270 ms），随后是成片的 `Family name match pass`
（`Segoe UI` → `Tahoma` → `SimSun` → `Arial` ……，即中日韩字形回退），直到 ~600 ms。
所以这笔钱是 **Windows 字体库构建 + 首次 CJK 回退匹配/字体引擎创建**；`offscreen` /
`minimal` 用另一套字体后端，整棵树 80 ms 就建完了。

### 结论与改动

- **组件数量不是首启的杠杆。** 37 个自定义类型、5069 个对象本身很便宜（§7 的
  「1000 个 Item 0–3 ms」仍成立）；继续砍面板或菜单只能影响剩余 ~200 ms。
- **`TerminalPanel` 改成首次打开时创建**（`ShellWindow.qml` 的 `terminalLoaded` +
  `Loader`/`Component`）。这不是启动收益——上面已说明钱会转移——而是让隐藏面板不再
  常驻：`TerminalItem`、它的绘制区与焦点环只在用户真的开终端时存在。实测启动时不再
  构造 `TerminalItem`，按一次 Ctrl+` 拉起 `pwsh.exe`，行为正常。

### 下一步：QML 侧停在这里（2026-10-31）

本机 release 的账（同一批运行，绝对值有 ±10–15% 漂移）：

| 分段 | 量级 | 性质 |
|---|---:|---|
| 字体库 + 首次 CJK 匹配 | **~535 ms** | Windows 平台一次性成本，落在首个同步文本控件上 |
| 建树（37 个自定义类型、5069 个对象） | ~100 ms | QML 侧，已没有可砍的项 |
| 数据/模型（`qml-root-completed` → `qml-first-model`） | ~120–160 ms | 一半是首屏扫描，未拆 |
| `qml-loaded` → `first-frame` | ~260 ms | D3D11 设备/交换链（§8），非 QML |

据此停在三件事上：

1. **不再推迟组件。** 继续砍面板或菜单只能影响 ~100 ms 的建树，还会牺牲首帧完整度；
   §13 也已经证明 AOT 覆盖率不动实例化。
2. **535 ms 只能从平台层确认——已经确认，见 §15。** WPA/ETW 的原生采样栈把它坐实成
   「字体库构建 + 首次 CJK 引擎创建」两块，都是一次性的。预热线程不是解法——主线程
   60 ms 就要字体，没有 ≥500 ms 的非文本工作可以垫。（§16 的占位窗改变了这个前提：
   首次同步文本度量被推到 ~330 ms 起，§18 据此把预热的启动位置移到了字体注册之后；
   CJK 建 face 的成本本身仍未挪走。）
3. **~260 ms 首帧**要动只能用 Qt 内部（预建 RHI 设备或 `QQuickRenderControl` 预热），
   风险高于收益，不做。

要再往下走，起点是原生侧的采样，不是 QML。

## 15. 原生采样：535 ms 就是「字体库构建 + 首次 CJK 引擎」（2026-11-01）

§14 停手的前提是「这笔钱只能用平台层确认」。用 Windows Performance Recorder 抓了一次
冷启动的内核采样栈之后，答案是**是这两块，而且都是一次性的**——所以按 §14 的约定接受它，
QML 侧不再动。

### 抓法

`.perf/etw/record-startup.ps1`：管理员下 `wpr -start CPU -filemode` → 拉起
`DAE_STARTUP_PERF=1` 的 release → 6 s 后 `wpr -stop`。`wpr` 需要
"profile system performance" 策略，非管理员直接失败（`0xc5585011`）；分析全部走命令行
（`xperf -a profile -detail -range`、`-a stack -butterfly`、`-a cswitch -thread`），
不用开 WPA 界面。产物在 `.perf/etw/`：`startup.etl`（222 MB）、`profile-pre.txt`、
`profile-post.txt`、`profile-steady.txt`、`cswitch-thread.txt`、`butterfly-*.html`。

这次运行的打点（同一台机器，release + AOT，这块比 §14 记的大 25% 左右）：

| 标记 | ms |
|---|---:|
| `qgui-application` | 25.0 |
| `font-db warm begin` | 25.3 |
| `qml-engine` | 36.0 |
| `font-db warm end` | 219.5 |
| `qml-root-completed` | 704.8 |
| `qml-loaded` | 879.7 |
| `first-frame` | 1094.6 |

`qml-engine → qml-root-completed` = **669 ms**，即 §14 记的那块。

### 主线程在那 669 ms 里在等什么

`-a cswitch -thread -range`（窗口对齐到 `dae.exe` 进程起始 545 348 µs）：主线程 CPU
**476.7 ms**，字体预热线程 **189.5 ms**——而它的寿命只有 194 ms，也就是跑满。主线程
669 − 477 ≈ **192 ms 是空转**，正好卡在预热结束（219.5）之前，和 §14 的「第一次同步
文本度量时先等字体库预热」一致。

再按窗口切自耗时（`-a profile -detail`，按模块聚合）：

| 窗口 | 该窗口 CPU | 主因 | DWrite |
|---|---:|---|---:|
| 预热中 545→765 ms | 252 ms | 加载器/缺页/堆（`LdrpSnapModule`、`KiPageFault`、`RtlpLowFragHeapAllocFromContext`） | 43 ms (17%) |
| 预热后 765→1250 ms（主线程独占） | 400 ms | **DirectWrite 字体表解析** | **196 ms (49%)** |

预热后那 196 ms 的自耗时明细，形状就是「把一份 CJK 字体读进 DWrite 的 face 缓存」：

```
DWrite.dll!ReadGlyphCoverage                              19.9 ms
DWrite.dll!CmapRegionBuilder<CompactCmapRegion>::Insert    15.0 ms
DWrite.dll!CmapRegionBuilder<CmapRegion>::Insert           14.0 ms
DWrite.dll!OpenTypeFontFaceBuilder::GetHorizontalAdvance   13.1 ms
DWrite.dll!CoverageChainingSubtableHelper::ReadLookupCoverage 11.0 ms
DWrite.dll!OpenTypeCharacterMap::Read                      10.0 ms
```

`CompactCmapRegion`/`ReadGlyphCoverage` 是「把大字符集的 cmap 和覆盖表压成区间」，代价随
字形数走——这正是 CJK 字体（数万字形）的形状，拉丁字体不会在这上面花钱。

### 钱在 Qt 的哪条路径上

Qt 6.12 不带 PDB，xperf 只能给到 `Qt6Gui.dll!***unknown***`。trace 里带着 RVA，回查
DLL 导出表（`?name@Class@@…` 那张）就能定位到函数：整条链在全 trace 里的带内命中为

```
?layoutFinished@QTextDocumentLayout   3207
?layout_helper@QTextLine              3207
?setBoundary@QTextEngine              3207
?engineForScript@QFontPrivate         3201
?findFont@QFontDatabasePrivate        3201
?load@QFontDatabasePrivate            3201
```

即：富文本控件第一次同步排版 → `QTextEngine` 取该 script 的字体引擎 →
`QFontDatabasePrivate::load/findFont` → DWrite 造 face。DWrite 那侧的父帧是
`OpenTypeFontFaceBuilder::ReadCharacterMap`/`AddNameDictionary`/`WriteSimpleGlyphBits`、
`FontFaceRegionBuilder::WriteRegionInternal`、`FontDifferentiator`——都是「从字体文件
造 face 放进缓存」，不是排版整形本身：`Qt6Gui` 自身（含内联的 HarfBuzz）在这个窗口只占
3 ms。

### 一次性

首帧之后取 1.5→2.0 s 的窗口（`profile-steady.txt`）：`dae.exe` 196 ms CPU 里
**DWrite 是 0 ms**，剩下是 D3D11 驱动（`nvwgf2umx`）和采样器自己的符号回走
（`imagehlp`）。之后每次重绘只走缓存过的 face 和 `findFont` 查表。

### 结论

669 ms 的账（wall 668.8 ms，其中主线程 CPU 476.7 ms、等预热 ~192 ms，采样漏掉约 10%）：

- **字体库构建 + 首次 CJK 引擎** = 等预热 ~192 ms + 主线程 DWrite ~200–240 ms
  ≈ **400–430 ms，占这块的 ~60%**。
- 剩下 ~240 ms 是冷加载/缺页/堆（`LdrpSnapModule`、`KiPageFault`、
  `RtlpLowFragHeapAllocFromContext`）加上 §14 估的 ~100 ms 建树。

所以 §14 的定性判断成立、定量偏高（那次机器更慢，绝对值不可直接比）：这块确实是
**字体库构建 + 首次 CJK 引擎创建**，不是组件数量，也不是 QML 侧能改的东西。

- **一次性**：首帧后 DWrite 归零，进程内只付一次。
- **因此接受它，不再动 QML。** 要把这笔钱挪走只能预建字体缓存，而它必须在主线程第一次
  同步文本度量（60 ms）之前就绪——没有 ≥500 ms 的非文本工作可以垫。（§16/§18 之后这条
  路径变了：占位窗把首次同步度量推到 ~330 ms，预热也移到了字体注册之后；这里说的
  CJK 建 face 成本仍在首次排版时付。）

方法学说明：采样器的栈回溯本身很贵，`-a stack -butterfly` 的独占命中里
`ntkrnlmp.exe!EtwpTraceStackWalk` + `KeExpandKernelStackAndCalloutInternal` 占了 88%；
所以上面只引用 `-a profile -detail` 的自耗时（它不含这些帧），窗口里另有约 25 ms
（`RtlpLookupFunctionEntryForStackWalks` + `RtlpUnwindPrologue`）属于回走开销，不是被
测进程的工作。


## 16. 先画壳：首像素 −648 ms，而且真窗口也快了 80 ms（2026-11-01）

§15 已经坐实「第一次同步 CJK 排版」这笔钱挪不走。但「等它」和「等它但先给用户一个窗口」
是两件事：把 QML 树推迟到事件循环里加载，先show 一个**没有文本**的窗口——它不会问
字体库任何问题——首像素就不用排在字体后面。

§14 的「不再推迟组件」仍然成立：那里推迟的是单个面板，钱会原样转移到下一个文本控件；
这里推迟的是整棵树，换来的是一块可见的纯色窗口，代价明码标价。

这个开关现在是设置项 **`设置 → 外观与语言 → 启动`**（`settings.toml` 的
`shellFirst`，**默认开**；`DAE_SHELL_FIRST=0/1` 仍然覆盖它，A/B 测量用）。开启时：

- `main` 在 `qt-init` 后建一个裸 `QQuickWindow`（无 content item、圆角、深/浅色按系统
  配色），先 show；此时 D3D11 设备归它所有。
- 真的 `engine.load()` 不在 `main` 里同步跑，而是挂在这个壳窗口的 `frameSwapped` 上；
  壳没上屏就不开始建树。
- 真窗口的第一个 `frameSwapped` 里把壳关掉并 mark `first-frame`；壳自己的第一帧 mark 成
  `shell-frame`。

### 数字

`.perf/shell-first-ab.ps1`（同一个 release，6 轮交错执行，base / shell 轮流跑，避免
缓存只暖到一种模式）：

| | base | shell | 差 |
|---|---:|---:|---:|
| 首像素（壳的第一帧） | 955.1 ms | **301.6 ms** | **−653.5 ms（−68%）** |
| 真窗口第一帧 | 955.1 ms | **846.3 ms** | **−108.8 ms（−11%）** |

三轮独立测量一致（另两轮 base/shell 真窗口：973/**901**、951/**872**；壳首帧一直在
291–383 ms）。

**真窗口也变快了**是意外的部分：`qml-loaded → first-frame` 在 base 里 ~190 ms（D3D11
设备 + 交换链冷建），shell 模式下只 ~68 ms——壳已经把设备建好了，真窗口只补自己的交换链
与首帧上传。也就是这一百多毫秒不是「换个地方花」，是设备创建被挪出了关键路径。

### 两个实现里的坑

1. **`frameSwapped` 每帧都发。** 直接把它接到 `engine.load()` 上会每帧多建一个根对象——
   实测 3 秒内冒出 3 个窗口、`qml-loaded` 打三次。必须单发（`std::shared_ptr<bool>` 哨兵）。
2. **`Qt::WindowDoesNotAcceptFocus` 让壳待在别人后面。** 第一版加了它，结果是 480 ms 的
   截图上只有原本在前的窗口——壳上了屏但在 z 序下面，等于没做。壳必须像普通应用一样拿
   前台，代价是真窗口出现时会再切一次前台。

### 代价

- 视觉：~600 ms 的一块纯色（浅色 `#f7f7f7` / 深色 `#1d1d1d`，按系统配色）。真窗口用
  Mica，所以壳是近似不是相等；应用自己的主题是 `system` 之外的固定值时会对不上。
- 任务栏/Alt-Tab 会短暂看到第二个窗口，且壳抢了前台。
- 真窗口的字体钱一分没少，§15 的结论不变。

### 验证（这个设置项本身）

- 默认：`settings.toml` 里没有 `shellFirst` 时按开处理（`AppSettings::default` 是
  `true`，`partial_file_fills_defaults_drops_unknown_ids` 和 `round_trips_through_toml`
  两个测试盯着它）；实跑打点 `shell 149 ms / shell-frame 302 ms / first-frame 857 ms`。
- 点「关闭」后 `settings.toml` 立刻出现 `shellFirst = false`，重选状态跟着变；重启后
  打点里**没有** `shell`/`shell-frame`，`first-frame` 回到 942 ms。
- 面板里这一块在「窗口材质」下面，页面本来就要滚动，所以新块按 `materialRow` 的底部定位，
  不再用那个会隐藏的 `platformNote` 当锚点（第一版就踩了：平台说明在 Windows 上为空，
  标题跟材质按钮叠在一起）。

## 17. 壳和页面之间那层「溶」是窗口先上屏、后出帧（2026-11-01）

§16 的壳上去之后，用户看到的是：纯色窗口 → 一层半透明的东西 → 内容。看起来像一段不该
有的过渡动画。逐帧抓屏之后它不是动画，是**窗口在还没有内容的时候就已经被合成上屏**。

### 证据

按 ~10 ms 抓窗口区域、算相邻帧差（`.perf/ab/*`，脚本一次性留在会话里）：

| 时刻 | 帧差 | 画面 |
|---|---:|---|
| 780–1000 ms | 持续 2–8 | 窗口框在，里面是**后面那个窗口**（抓到的帧里能直接读到编辑器文字） |
| ~1000 ms | 8.3 | 内容一次性出现 |
| 之后 | <1 | 只剩数据在补（侧栏、状态栏） |

因为窗口是 `color: "transparent"` + `dae_qt_enable_alpha()`（Mica 需要 alpha），空帧就把
桌面合成进来了。`root.visible = true` 在 `Component.onCompleted` 末尾执行，而首帧还要等
D3D11 设备/交换链——没有壳时这段 150–200 ms，有壳时（设备已热）也有 30–50 ms。

两个先试过的、都不成立的猜测，记下来免得再试：

- **DWM 的显示淡入**。只关 `DWMWA_TRANSITIONS_FORCEDISABLED` 之后帧差图一模一样，说明这不
  是系统那层淡入。
- **Mica 合成晚了**。把 `blur=false` + `windowMaterial=none` 之后仍然是透的，说明不是背景材质。

### 修法（2026-11-18 已回退）：cloak 到首帧

~~`window.h` 里 attach 时给窗口 `DWMWA_CLOAK = TRUE`~~——已移除。cloak 的解锁钩子只挂
在 engine 自己加载的根对象上，拖标签页撕出的窗口走 `createObject` 创建，没人解锁，只能
等 2 s 兜底定时器，表现为「松手后窗口隔两秒才出现」。用户选择接受透明空窗的瞬间、直接
上屏（`dae_qt_attach` 现在不再 cloak），§17 的其余测量仍是这层取舍的依据。

### 结果

- 改动后帧差图只剩两次：`347 ms`（壳）、`846 ms`（真窗口，**首次上屏就是有内容的**）。
  没有壳时也一样：`982 ms` 一次干净的上屏。
- 打点没变：壳首帧 306 ms、真窗口 881 ms（`base` 951 ms），cloak 不拖后任何一帧。
- 剩下的是数据：首帧里侧栏为空、状态栏是「查找项目…」，随后 ~100 ms 补上。那是
  `overviewModel` 的返回值，不是动画；要连它一起去掉只能把窗口压到列表就绪之后再显示，
  代价正是 §16 挣到的那 ~650 ms 里的一两百。

## 18. 字体预热不该挡在字体注册前面：首帧 −89 ms、首像素 −213 ms（2026-11-24）

§14/§15 把「首次 CJK 排版」定成不可挪的一次性成本；这一节不翻那个案，拆的是它前面
的一笔等待：`apply_fonts` 和预热线程抢同一把 `QFontDatabase` 锁，主线程在 `alpha`
之后一直等到预热结束。

### 怎么发现的

`DAE_STARTUP_PERF=1` 的 release（HEAD `256315a`，Qt 6.12.1，7 次中位）里
`alpha` → `settings` 是 227 ms，而其余设置工作（`settings::init`、`migrate_legacy`、
`load_settings`、`set_ui_font`、`apply_process_wide_preferences`）合计不到 2 ms。
加临时标记（已移除）后：

| 标记 | ms |
|---|---:|
| `alpha` | 23.0 |
| `fonts-enter` | 23.4 |
| 第一个 `addApplicationFont` 返回 | **229.7** |
| 第二 / 第三个 face 返回 | +1.8 / +2.9 |
| `fonts-applied` → `terminal` | 235.0 → 237.3 |

即 206 ms 卡在第一个 `addApplicationFont`。同一批的 `font-db warm begin → end` 是
17.0 → 205.6，而每一轮里第一个 face 都在 `warm end` 之后 24–28 ms 才返回（7/7）。

原因：`main` 在 `QGuiApplication` 之后就 spawn `warm_font_database`，紧接着
`dae_qt::init` 里的 `apply_fonts` 调 `addApplicationFont`——两者是同一把锁，预热在这里
不是并行，而是让主线程替它排队。

### 改动

`apps/dae/src/main.rs`：`warm_font_database` 的 spawn 从 `qgui-application` 之后移到
`dae_qt::init()`（`apply_fonts` 已完成）之后。之后到首帧仍有约 900 ms 的非文本工作
（占位窗 + 实例化）可以让预热重叠。

### 数字（同机同日，各 7 次中位）

| | 改前 | 改后 |
|---|---:|---:|
| `alpha → settings` | 226.8 | **34.6** |
| 第一像素（`shell-frame`） | 543.8 | **330.7** |
| `qml-root-completed` | 1078.4 | **960.5** |
| `qml-first-model` | 1211.1 | 1119.5 |
| **`first-frame`** | **1282.6** | **1193.8（−6.9%）** |

排除每批第 1 次冷启动：改前 1251.9–1307.0，改后 1152.7–1270.9（6 次里 5 次 <1240）。
实例化的绝对终点提前 118 ms，端到端拿到 89 ms；差的约 30 ms 落在预热与主线程抢 CPU
之后的 `qml-first-model` 段和首屏绘制段（各 +20 ms）。

### 占位窗关闭时

`DAE_SHELL_FIRST=0`，同一份改后二进制，7 次中位：`first-frame` **1183.9**
（1141.7–1224.6），`alpha → settings` 31.3，`qml-engine` 57.2，`root` 756.6，
`first-list → first-frame` 267.4。预热（55.7 → 234.7）与 `engine.load`（57.2 起）重叠，
QML 侧没有被拖住；前段省下的时间被首帧里的 D3D11 设备初始化吃回去，端到端与开占位窗
打平，占位窗的价值仍是第一像素（331 vs 1184）。

旧位置在 `shellFirst=0` 下没有直接测（要再构建两版）。按路径推断它不会更快：旧位置是
把主线程挡到预热结束（~205 ms）再 load，新位置从 57 ms 就开始 load，最多只可能在
235 ms 前等锁，损失被并行抵消。

### 注意

- 绝对值受机器状态影响（同一二进制批次间 ±10–15%）；结论要读同批前后对比，别引用单点。
- 临时标记、测量脚本和原始 stderr 都只在会话临时目录，未入库；结论保留在
  `apps/dae/src/main.rs` 的注释里。

## 19. 把 CJK face 的创建挪到预热线程：首帧成对 −147 ms（2026-11-24）

§18 之后 `shell-frame → qml-root-completed` 仍有 ~630 ms。用 `DAE_QML_PROFILE=1` 的
release 接 qmlprofiler（`--include creating,compiling,binding,javascript,handlingsignal`）
抓了一次启动，实例化窗口（trace 345 → 946 ms，601 ms）的构成是：

| 段 | ms | 内容 |
|---|---:|---|
| 运行时编译 | 53 | `Main.qml` 53.3 + `ShellWindow.qml` 48.3（profiler 构建绕过 AOT，正式构建没有这段） |
| `ShellWindow` 构造 | 150.7 | 其中 [Inspector.qml](../qml/Inspector.qml) 的 office `TextEdit` 占 129.8（创建时 `visible=false`） |
| 零散面板 | ~35 | QuickPreview、DisplayMenu、Toast 等 |
| `TransferQueue.qml:416` 的空状态 `Text` | **231.8** | 单个 Text 创建，期间没有任何其他 Creating 事件——整段阻塞 |
| 菜单 / TopBar / StatusCenter / ActionBar | ~130 | TopBar Repeater 44.8、MenuList 的 Repeater 等 |

也就是说 ~360 ms（60%）是两笔一次性文本成本：第一套文本引擎初始化，和第一个中文字符串
触发的 DirectWrite CJK face 构建；真正的树结构约 186 ms。

### 改动

`dae_qt_warm_font_database`（`crates/dae-qt/cpp/window.h`）在 `QFontDatabase::families()`
之后，用 `QFontMetricsF` 在 worker 上量一遍中文样例，字号取首屏实际使用的两个值
（`Theme.typeMicro` 11、`Theme.typeCaption` 12）。face 建好后多量几个字号没有可测成本，
所以 11/12 之外不再加。仍然只在 Windows（`Q_OS_WIN`）下编译，和原有的字体库预热同一条件。

### 数字（交错 A/B，7 对，同一对里两个二进制轮流先跑）

| | base | cjk warm |
|---|---:|---:|
| 第一像素（`shell-frame`） | 339.8 | 353.1 |
| `qml-root-completed` | 986.8 | **864.2** |
| `qml-first-model` | 1152.2 | **1021.4** |
| **`first-frame`** | **1246.7** | **1126.5** |

成对 `first-frame` 差值中位 **−146.8 ms**，范围 −264.0 .. +69.4，7 对里 6 对为负。
注意这张表的 base 绝对值比 §18 的 1193.8 高，是机器状态漂移；只有成对差值能当结论。

### 代价与注意

- 预热线程从 ~200 ms 延长到 ~420–450 ms（`cjk-warm begin → end`），结束点落在
  `qml-root-completed` 前约 100–200 ms。它和占位窗/建树抢 CPU，第一像素晚约 13–15 ms；
  首帧净赚 ~147 ms。
- `QFontMetricsF` 在非 GUI 线程上运行，依赖与现有字体库预热相同的「Qt 6 字体函数可跨线程」
  前提；本次 14 次交替运行无崩溃、无 Qt 警告。
- 样例串覆盖首屏的中文文案。若首屏第一个中文字符串换成别的脚本（例如日文假名），face 可能
  不是同一份，收益要重测。
- 这次 profiler trace 只用于定位成分（调试服务绕过 AOT、每事件有开销），绝对时间不可与
  §18 的 632 ms 直接比较。

## 20. 两条负结果：预热字号顺序、隐藏文本延迟布局（2026-11-24）

§19 的 CJK 预热让第一个 QML 文本要等 worker 建完 face（同一把 `QFontDatabase` 锁）。
下面两条都试着缩短这段等待，**都无效，代码已还原**，记下来避免重复尝试。

### 20.1 预热字号顺序 `{12, 11}`

动机：qmlprofiler trace 里 `ShellWindow` 最先创建的文本是 [Inspector.qml](../qml/Inspector.qml)
的 office `TextEdit`，字号 `Theme.typeCaption` 12；而预热循环先建 11。怀疑按字号建 face，
把 12 排到前面就能让第一个文本提前拿到锁。

7 对交错 A/B（同一份代码，只换循环顺序）：

| | `{11, 12}` | `{12, 11}` |
|---|---:|---:|
| `qml-root-completed` | 771.3 | 782.4 |
| `qml-first-model` | 912.7 | 934.3 |
| **`first-frame`** | **984.4** | **1005.5** |

成对差值中位 **−1.2 ms**（范围 −61.3 .. +278.9），无差异。warm12 版的逐字号标记给出原因：

| 标记 | ms |
|---|---:|
| `cjk-warm begin` | 278.3 |
| 12 px 完成 | 626.6（**+348.3**） |
| 11 px 完成 | 627.5（**+0.9**） |
| `cjk-warm end` | 627.6 |

**face 是按字体族建的，不是按字号建的。** 第一个字号付全部 ~348 ms，第二个几乎免费，
所以顺序无关。预热循环保留原样 `{11, 12}`。

### 20.2 隐藏文本延迟布局

动机：office `TextEdit` 在 `officeCard.visible=false` 时仍会布局错误文案，trace 里它
占了 336 ms 并一直等到预热结束。实验把它在卡片不可见时的 `text` 置空（绑定改为
`officeCard.visible ? … : ""`），希望主线程先建完树。

7 对交错 A/B：

| | base | 置空 |
|---|---:|---:|
| `qml-root-completed` | 983.4 | 990.9 |
| `qml-first-model` | 1162.1 | 1180.5 |
| **`first-frame`** | **1289.8** | **1282.9** |

成对差值中位 **−6.9 ms**（范围 −104.4 .. +85.1），正负各半。

原因还是 §14 的转移：Inspector 更早的中文标签（441/477/757 行的 Column 内）会接手
“首个中文字符串”的角色，主线程照样等同一把锁。**只要首屏有中文，等待就无法靠推迟
单个控件绕开**；要真正消除只能让预热不持有那把锁，属于 Qt 内部行为，不做。

### 结论

- 预热本身（§19）保留：它把两笔文本成本合并成一笔，A/B 有 −147 ms。
- 预热**内部**没有可调的：顺序无关，等待会转移。
- 两次实验的 QML / C++ 改动均已撤回，产品代码只保留 §18、§19 的两处。

## 21. Debug 环境 QML 热重载工作流（Qt 6.12 `qmlpreview`）

在只修改 `qml/` 样式、布局或绑定时，无需每次等待 Rust + C++ 重链接，也无需开启
`DAE_QML_AOT=1`；利用 Qt 6.12 自带的 `qmlpreview` **Inplace Updates（原位热更新）**
即可在保留窗口与导航状态的前提下实时刷新界面：

### 21.1 底层机制（无需额外开关）

- `crates/dae-qt/build.rs` 在 `debug` profile 默认定义 `QT_QML_DEBUG`（Release
  构建除非显式设 `DAE_QML_PROFILE`，否则不会编入调试服务）；[`cpp/qml_debug.cpp`](../crates/dae-qt/cpp/qml_debug.cpp)
  包含 `<QtQml/qqmldebug.h>` 自动注册 `QQmlTriviallyDestructibleDebuggingEnabler`。
- `cxx-qt-lib` 的 `QGuiApplication::new()` 会将进程命令行（包括 `qmlpreview` 注入的
  `-qmljsdebugger=file:...,services:QmlPreview,...`）原样传给 Qt；`crates/dae-qt/src/activation.rs`
  的 `target_for_arg` 会忽略非路径/非 `dae://` 参数，不会误判为打开目录。
- `apps/dae/build.rs` 的 `compile_resources` 在每次构建都会在 `<OUT_DIR>` 生成
  `dae_resources.qrc`，将 `qrc:/qt/qml/dae/qml/*` 精确映射回工作区磁盘路径
  `qml/*.qml`。将其传给 `qmlpreview --resource` 后，Qt 6.12 会启用
  `Inplace updates` 直接把磁盘编辑推入运行中的 `QQmlApplicationEngine`。

### 21.2 推荐启动方式

仓库提供跨平台启动脚本 [`scripts/qml-preview.py`](../scripts/qml-preview.py)：

```powershell
# 构建（不启用 AOT）并挂载最新的 dae_resources.qrc 启动热重载
python scripts/qml-preview.py --verbose

# 复用已编译的 target/debug/dae，直接启动并带交互命令（restart / replay / quit）
python scripts/qml-preview.py --no-build --interactive

# 录制或回放交互事件（.qtd），跨进程重启后恢复操作现场
python scripts/qml-preview.py --no-build -o session.qtd
python scripts/qml-preview.py --no-build -r session.qtd -- D:\test-dir
```

若手动调用工具，等价命令为（请确保环境变量中设置 `QML_DISABLE_DISK_CACHE=1`，防止旧
`.qmlc` 磁盘缓存遮蔽热改文件）：

```powershell
$env:QML_DISABLE_DISK_CACHE = "1"
qmlpreview --verbose --resource target\debug\build\dae-app\<hash>\out\dae_resources.qrc target\debug\dae.exe
```

### 21.3 注意事项（实测核验）

1. **先关闭已运行的 `dae` 实例**：`dae_qt_activation_claim` 为单实例锁，若桌面已有
   `dae` 在运行，新起进程会把参数转发给旧进程后立刻退出。
2. **不要在预览构建开 `DAE_QML_AOT=1`**：`QML_DEBUG` 调试服务本就会绕过 AOT 缓存；
   `scripts/qml-preview.py` 默认剥离 `DAE_QML_AOT`/`DAE_QML_TYPEC`/`DAE_QML_LINT`
   环境变量以加快构建（可用 `DAE_PREVIEW_KEEP_AOT=1` 保留）。
3. **增删 QML 文件需重跑一次 `cargo build -p dae-app`**：修改已有 `.qml` 内容可原位热更新；
   增删文件或调整资源列表需要重新运行 `build.rs` 刷新 `dae_resources.qrc`。
4. **无头 / offscreen 探针**：默认 `shellFirst`（`DAE_SHELL_FIRST=1`）会等待桌面占位窗的
   首个 `frameSwapped`；在 `QT_QPA_PLATFORM=offscreen` 下测试时需传 `DAE_SHELL_FIRST=0`。
5. **原位替换瞬态警告**：热更新替换根组件（如 [`OverviewView.qml`](../qml/OverviewView.qml)）
   的瞬间，旧子树在被销毁前可能短暂解绑 `parent`，控制台偶发 `Cannot read property '...' of null`
   属 Qt 6.12 原位拆树期正常现象，新版组件挂载后绑定会立即恢复。

### 21.4 桌面实测记录（2026-12-03）

环境：Windows 11 build 26340 / Qt 6.12.0 / D3D11 / Node v26.14.0。

- **无障碍审计**：`node scripts/a11y-audit.mjs` 与 `--baseline` 均为 `0 known`、退出码 `0`。
- **原位热更新**：`python scripts/qml-preview.py --no-build --verbose --interactive` 连续 3 轮。
  控制台确认 `Inplace updates setting confirmed as: enabled`；把
  [`ShellWindow.qml`](../qml/ShellWindow.qml) 的 `title` 绑定临时改成常量后，轮询
  `GetWindowTextW` 读到 `dae-qmlpreview-probe - dae`，还原文件后标题回到 `dae`。
  根组件替换瞬间出现 §21.3 第 5 条的瞬态 `parent is not defined` /
  `Cannot read property ... of null`，窗口在新树挂载后恢复。
- **交互命令**：`help` 列出全部命令；`restart` 生成新 PID 并恢复窗口；`quit` 退出码 `0`。
- **多窗口回归**：主窗 + `dae.exe --new-window` 转发 + `Mod+N` 共 3 个 HWND；每个窗口
  独立读到 `DWMWA_SYSTEMBACKDROP_TYPE=3`（Acrylic）、`WS_EX_LAYERED` 与
  `WS_THICKFRAME|WS_MAXIMIZEBOX`，并各自回答 caption/min/max/close 命中带；关闭两个
  附加窗口后主窗存活，最后关闭进程退出码 `0`。连续 3 轮通过。
- **启动期转发**：已修。owner 的 Qt 本地套接字管道为零缓冲，首窗占位阶段写入后若连接先被关闭会丢 payload；
  [`activation.cpp`](../crates/dae-qt/cpp/activation.cpp) 的 `forwardToOwner` 现在在连接提前断开时重试
  （最多 8 次），每次转发带唯一消息 id，owner 按 id 去重，重试不会开第二个窗口；旧客户端不带 id 的
  payload 仍按原格式接受。修复前 6 次早期转发丢 4 次，修复后 10/10 恰好一个新窗口；普通路径转发与
  旧客户端格式均通过。附加窗口关闭时 [`TopBar.qml`](../qml/TopBar.qml) 第 297 行的 `revealTab`
  延迟回调会报一次 `TypeError`，属关闭期噪声。

## 22. 运行时 AOT 签名校验（`QV4_FAIL_ON_INVALID_AOT=1`）与 `qtbridge` 调用约束

即使 `qmlcachegen` 在构建期把绑定/函数编译成 C++，Qt 6.12 运行时在启用单元前仍会执行
`validateLookupSignatures()`；只有全部查找与运行时 `QMetaObject` 签名一致，AOT 代码才会
生效，否则静默回退到 JS 解释器（设置 `QV4_FAIL_ON_INVALID_AOT=1` 可将其转为致命中止用于验收）：

1. **`.qmltypes` 中的 `Component.name` 必须与运行时 `QMetaObject::className()` 完全一致**：
   - `qtbridge` 生成的动态元对象类名带完整 Rust 模块路径（如 `dae_qt::appearance::Appearance`、
     `dae_qt::workspace::workspace_impl::Workspace`），且不注册参数名（`QMetaMethod::parameterNames()`
     为空）；[`apps/dae/build.rs`](../apps/dae/build.rs) 的 `qobject_meta_name` 与 `push_parameters`
     按此规则输出 `Component.name` 与无名 `Parameter { type: ... }`，同时保留 `exports: ["dae/<Name> 1.0"]`。
   - [`crates/dae-qt/cpp/m3_items.h`](../crates/dae-qt/cpp/m3_items.h)、[`terminal_item.h`](../crates/dae-qt/cpp/terminal_item.h)
     与 [`activation.h`](../crates/dae-qt/cpp/activation.h) 定义在 `namespace dae_qt` 下，手写的
     `qml/dae/{m3,terminal,activation}/*.qmltypes` 同样需使用 `dae_qt::*` 类名。
2. **`qtbridge-runtime` `0.4.1` 不可丢弃非 `()` `#[qslot]` 的返回值**：
   - Qt 6.12 AOT 在 QML 丢弃调用返回值时按 Qt `metacall` 约定传入 `void *args[] = {nullptr, ...}`，
     而 `qtbridge-runtime` `0.4.1` 的 `DynamicMetaObjectData::handleMetaCallInvoke` 仅检查
     `returnType.isValid()` 而未判空 `argv[0]`，直接写入空指针导致 `0xC0000005`（`QMetaObject::invokeMethod`
     不带 `Q_RETURN_ARG` 时同理）。
   - 因此不消费返回值的 `#[qslot]` 在 Rust 侧统一返回 `()`（`window.rs`、`model.rs`、`preferences.rs`、
     `tags.rs`、`terminal.rs`），需要在部分调用点读取布尔结果的混合槽（`Shell.focusWindow`、
     `Workspace.copyText`）在 [`qml/ShellWindow.qml`](../qml/ShellWindow.qml) 中显式消费返回值。
3. **验证结论**：修复后 `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1`
   可完整通过启动与 `first-frame`（349.05 ms），全树 `qmlcachegen --dump-aot-stats` 命中率从
   `5700 / 10508`（`54.24%`，回退 `4808`）提升至 `6227 / 10510`（`59.25%`，回退 `4283`），
   `"return type var cannot be resolved"` 归零（`0`）。


## 23. 冷启动测量与 QML 侧三条尝试（2026-12-15）

> HEAD `0184a56`，release + AOT，Qt 6.12.1，D3D11，默认设置（`shellFirst=true`、
> 字体预热开启）。每次新起进程、读到 `first-frame` 后结束；同批次交错测量。绝对值跨批次
> 会漂（同机 `first-frame` 783 → 723 ms 都出现过），只引用配对结果。

一次 7 对测量里基线 A 的中位（内部时钟，ms）：

| 分段 | 起点 → 终点 | 耗时 |
|---|---|---:|
| 窗口初始化 | `qt-init` 48.6 → `shell` 193.1 | 144.5 |
| 占位窗首帧 | `shell` 193.1 → `shell-frame` 356.1 | 163.0 |
| 建树 | `shell-frame` 356.1 → `qml-root-completed` 650.0 | **293.9** |
| 收尾 | `qml-root-completed` → `qml-loaded` 669.8 | 19.8 |
| 模型 | `qml-loaded` → `qml-first-model` 743.7 | **73.9** |
| 首帧 | `qml-first-model` → `first-frame` 783.4 | 39.7 |

字体预热线程：`48.7` 启动，`font-db warm end` 208.0（159 ms），`cjk-warm end` 568.4
（**360 ms**）；`qml-root-completed` 在预热结束后 82 ms 才完成，建树和首帧仍以这条线程为
关键路径。外部 `spawn → first-frame` 822.7 ms。

三项排除性测量：

- 早期测量（`DAE_FONT_WARM=0`，7 轮）：外部 `first-frame` 995.3 → 1475.8 ms，直接多
  ~480 ms，预热不能去掉。
- overview 数据源在 release 下单独计时：`system_places` 3.35 ms，favorites / hidden /
  recents / disks / tags 全部 < 0.5 ms；Tokio multi-thread runtime 构建 0.4 ms，
  `spawn_blocking` 首跳 0.2 ms。`qml-loaded → qml-first-model` 的约 74 ms 不是数据构建，
  是 GUI 线程在服务真实窗口的 show/render。
- 软件后端（`QT_QUICK_BACKEND=software`，5 轮）：`shell-frame` 185.3 ms（−228），但
  `qml-root-completed` 814.3 与 D3D11 的 810.4 相同，最终 `first-frame` 只差 ~30 ms——
  `engine.load` 提前 228 ms 开始也被字体预热结束前的锁等待吃掉了。

### 尝试 1（已回退）：CJK face 改在 GUI 线程构建

把 `dae_qt_warm_font_database` 拆成 worker 只跑 `QFontDatabase::families()`、GUI 线程在
`load_after_shell` 连接之后同步跑 `dae_qt_warm_cjk_face()`（试图利用等 `shell-frame` 的
空档）。7 对交错 A/B，成对 `first-frame` 中位 **+212.6 ms**（0/7 变快），
`shell-frame` 356.1 → 705.0、`qml-root-completed` 650.0 → 871.9。

原因：GUI 线程在 `app.run()` 之前阻塞，占位窗的 expose/首帧同样拿不到事件循环，窗口首帧
被拖到 face 建完之后；而 worker 方案本来就把 360 ms 的 face 构建和建树并行起来了。
代码已全部还原。

### 尝试 2（未实施）：占位窗提前创建

`qt-init` 44.5 → `font-db warm begin` 44.7 → `shell` 177.8：占位窗在预热线程启动后
0.2 ms 就开始创建。它之前的 `apply_fonts`（约 18 ms）是预热线程取得字体库锁的前提，
占位窗又必须在 `enable_alpha` 之后；把占位窗挪到 `apply_fonts` 之前会把预热线程推迟
约 145 ms，`first-frame` 净亏大于首像素收益。要再压首像素需要纯 Win32 占位窗 + 隐藏
QQuickWindow 预热 D3D11 的独立改造，不属于调序。

### 尝试 3（已保留）：补回 overview 的 `qml-first-list` 标记

[`OverviewView.qml`](../qml/OverviewView.qml) 的 `Flickable` 补上 `onContentHeightChanged`
里的 `Startup.mark("qml-first-list")`，与 `FileList`/`FileGrid` 同一契约（此前只有概览
落地页没有这个标记，启动时间线缺一段）。5 对交错 A/B 外部 `first-frame` 中位差
**+0.2 ms**（无回归）；单次运行的标记顺序：

```
qml-root-completed  609.7
qml-loaded          626.5
qml-first-model     680.7
first-frame         716.0
qml-first-list      716.4
```

`qml-first-list` 落在 `first-frame` 之后 0.3 ms：布局不是首帧的前置阻塞项；尾部剩余主要
是首次真实窗口的 show/交换链管线，QML 侧没有可继续压缩的数据或布局开销。

## 24. `module dae.qml` 构建集成与 `TopBar.qml` 校验修复（2026-12-30）

§13 曾尝试把兄弟 `.qml` 组件塞进 Rust 的 `module dae`，结果受限于 `Validator::getTypeFromModule`
不解析 `prefer`，被迫引入私有挂载根与全树 `import dae 1.0`。本项目原本就把全部 `.qml` 和
`qmldir` 挂在 `qrc:/qt/qml/dae/qml/` 下，恰好位于 Qt 6 默认 import 根的标准模块路径
`module dae.qml` 上——将其正式声明为独立 QML 模块即可绕开 §13 的全部约束：

1. **构建期生成 `module dae.qml` 的 `qmldir`**：[`apps/dae/build.rs`](../apps/dae/build.rs)
   的 `qml_module_qmldir_contents()` 按 `QML_FILES` 生成 `module dae.qml` 清单
   （`singleton Theme 1.0 Theme.qml` + 全部 129 个其余 `.qml` 类型），并在
   `compile_resources` 中仅将 `alias="qml/qmldir"` 指向生成文件，其余 `.qml`/`.js` 仍指向
   工作区路径，保证 `scripts/qml-preview.py` 原位热更新不受影响；磁盘上的 `qml/qmldir` 保持
   精简（仅声明 `Theme` 单例），`qmllint -i qml/qmldir` 与 `windeployqt --qmldir qml` 无需改动。
2. **AOT 编译期 staging**：`mod aot` 在 `<OUT_DIR>/qmlcache/module/dae/qml/` 使用真实文件拷贝
   （不使用符号链接，兼容未开启开发者模式的 Windows）并清理过期文件，生成 `aot_resources.qrc`，
   向 `qmlcachegen` 传入 `--resource`、`-I <stage_root>`、`-i <staged_qmldir>`，**零 `.qml`
   import 改动**。
3. **修复既有的 `TopBar.qml` 运行时 AOT 校验失败**：Qt 6.12.1 下
   `TapHandler.onTapped(eventPoint)` 会生成 `QEventPoint::position` 查表签名，运行时
   `validateLookupSignature` 返回失败并在 `QV4_FAIL_ON_INVALID_AOT=1` 下中止整个单元。
   [`qml/TopBar.qml`](../qml/TopBar.qml) 改为读取 `stripContextTap.point.position`
   （`QQuickHandlerPoint`）后通过校验。

### 实测结果（Linux x86_64，Qt 6.12.1，release + AOT）

| 指标 | 改造前 | 改造后 | 变化 |
|---|---:|---:|---:|
| 全树 AOT 覆盖率（130 `.qml`） | `9,171 / 18,894`（`48.54%`） | **`16,179 / 18,893`（`85.63%`）** | **+37.09 个百分点** |
| 回退到字节码 | `9,723`（`51.46%`） | **`2,714`（`14.37%`）** | **−7,009（−72.1%）** |
| `target/release/dae` 体积 | `137,170,296` B（`130.82 MiB`） | `156,960,944` B（`149.69 MiB`） | `+19,790,648` B（`+18.87 MiB`，`+14.43%`） |

验证项：

- `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app`：通过（`1m56s`，
  零 `qmllint` 警告与 `qmltc`/`qmlcachegen` 错误）。
- `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：322 passed，0 failed，11 ignored。
- `DAE_QML_AOT=1 cargo build --release --package dae-app`：通过（`3m53s`）。
- `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 ./target/release/dae`：
  完整到达 `first-frame`（`165.78 ms`；`qml-root-completed` `141.98 ms`、`qml-loaded` `148.67 ms`），
  无 `AOT lookup signatures validation failed`，事件循环正常挂起（`timeout` 退出码 `124`）。
- debug 与 release 的 `dae_resources.qrc` 均已确认仅 `qml/qmldir` 指向 `OUT_DIR` 生成文件，其余 `.qml`
  保持工作区路径。

剩余 `2,714` 条回退中，大头为未标注类型的 JS 函数调用/定义（`485 + 240 = 725`）、
`Repeater` 的 `QVariant modelData`（`434`）、组件间 `property var`（`549`）以及数组写入非序列属性（`140`）。

## 25. 热路径与控制器类型收紧及跨文件信号转发（2026-12-30）

在 §24 的 `module dae.qml` 基础上，继续收紧组件属性与固定参数个数函数类型，并规避 Qt 6.12.1
的跨文件复合类型信号校验缺陷：

1. **`property var` 收紧为具体 QML / Rust / Qt 类型**：
   - `FileList` 家族（`FileListRowDelegate`、`FileListInstantFilter`、`FileListDragController`、
     `FileListMarquee`、`FileList` 的 `tab` / `gridView` / `columnView`；`model` 因联合类型保留 `var`）。
   - `Inspector` 家族（7 个 `Inspector*Well/Section/Stage.qml` 的 `inspector: Inspector` 及
     `ShellInspector.listing: DirectoryListModel`），并将 92 处指向 `Theme.*` 的冗余颜色三元表达式
     简化为直连 `Theme.*`。
   - 共享组件与壳层控制器（`ScrollBar.target: Flickable`、`ContentResults.model: ContentSearchModel`、
     `TerminalPanel` 的 `tab`/`session`、`ResizeHandles.window: Window` 并改为传 `real localX, localY`
     避免事件对象校验风险、`ShellSplitPane.splitTab`、`ShellShortcuts`、`ShellTabController`、
     `ShellSearchController`、`ShellContextMenus`、`ShellActionRouter`、`ShellCommandManager`、
     `ShellDialogs`、`ShellWindow` 的 `activeTab`/`splitTab`/`archivePendingTab`/`contextTab`/
     `contextList`/`splitList`/`splitLocator`/`actionList`/`config`/`pendingTrashRestoreIds`）。
     保留 `tabs`/`splitTabs`/`closedTabs`/`initialTabs`（依赖 `.slice()`）及带内联扩展方法的
     `LazySurface` 引用为 `var`。
2. **`LazySurface` 包装层类型化**：[`qml/LazySurface.qml`](../qml/LazySurface.qml) 的
   `content`/`instantiate()` 返回 `QtObject`；[`qml/ShellDialogs.qml`](../qml/ShellDialogs.qml) 与
   [`qml/ShellWindow.qml`](../qml/ShellWindow.qml) 全部按 `as <DialogType>` / `as <ViewType>` 显式转换，
   并补齐 [`qml/NamePrompt.qml`](../qml/NamePrompt.qml)、[`qml/CloudAccountDialog.qml`](../qml/CloudAccountDialog.qml)
   的类型签名。
3. **固定参数个数 JS 函数与信号处理器标注**：覆盖 `Theme.qml`（`_installedFamiliesCache: list<string>`、
   `readableInk(color, color): color`）、`Tab.qml`、`TerminalPanel.qml`、`MediaPreview.qml`、
   `QuickPreview.qml`、`ShellInspector.qml`、`Inspector.qml`、`ShellToolbar.qml`、`SearchFilterBar.qml`、
   `ShellSplitPane.qml`、`ScrollBar.qml`、`ResizeHandles.qml`、`GitPanel.qml`、`PropertiesDialog.qml`、
   `FilePicker.qml`、`DuplicateFinderDialog.qml`、`LocksmithDialog.qml`、`WorkspaceManagerDialog.qml`、
   `BulkRenameDialog.qml`、`OpenWithDialog.qml`、`SpaceAnalyzerDialog.qml`、`ImageToolsDialog.qml`、
   `SplitCombineDialog.qml`、`ChecksumDialog.qml`、`ContentResults.qml`、`SidebarTree.qml`、
   `SettingsPanel.qml`、`ShellSearchController.qml`、`ShellTabController.qml`、`ShellContextMenus.qml`、
   `ShellActionRouter.qml` 与 `ShellWindow.qml`（保留 `QuickPreview.show`、`showPaths`、`openSettingsTab`、
   `openGenerateChecksums`、`cycleFocus`、`Toast.show` 等可变参数函数不变）。
   同时在 `FileList.updateVisibleTags` 消除 `FileGrid`/`ListView` 联合变量以保持 `qmllint` 零警告。
4. **规避 Qt 6.12.1 跨文件复合信号 AOT 校验失败**：`QV4_FAIL_ON_INVALID_AOT=1` 实测发现
   `IsComposite::Yes` + `IsSignal::Yes`（跨文件直接调用其他 QML 文件的 `signal`）在运行时
   `validateLookupSignature` 中失败（`FileListDragController.qml` 的 `FileList::navigateRequested`），
   而同文件复合类型普通 `function`（`IsSignal::No`）全部通过。排查全树生成 `.cpp` 共 9 处
   （仅 `FileList` 与 `Inspector`），在 [`qml/FileList.qml`](../qml/FileList.qml) 与
   [`qml/Inspector.qml`](../qml/Inspector.qml) 增加一行强类型转发函数（`requestNavigate`、
   `requestContext`、`requestOpen`、`requestProperties`、`emitEscapePressed`、`emitSpacePressed`）后，
   生成 `.cpp` 中 `IsSignal::Yes` 归零（`0`）。

### 实测结果（Linux x86_64，Qt 6.12.1，release + AOT）

| 阶段 | AOT 覆盖率（130 `.qml`） | 回退到字节码 | `target/release/dae` | 生成 `qmlcache` `.cpp` |
|---|---:|---:|---:|---:|
| 基线（§24 前） | `9,171 / 18,894`（`48.54%`） | `9,723`（`51.46%`） | `137,170,296` B（`130.82 MiB`） | `47.22 MiB` |
| 第一步（`module dae.qml`） | `16,179 / 18,893`（`85.63%`） | `2,714`（`14.37%`） | `156,960,944` B（`149.69 MiB`） | `65.39 MiB` |
| **第二步（类型收紧 + 信号转发）** | **`16,936 / 18,900`（`89.61%`）** | **`1,964`（`10.39%`）** | **`159,484,080` B（`152.10 MiB`）** | **`68.71 MiB`** |

相对第一步：覆盖率 **+3.98 个百分点**（回退 `−750`，**−27.6%**），体积 **`+2,523,136` B（`+2.41 MiB`，`+1.61%`）**。
相对基线：覆盖率 **+41.07 个百分点**（回退 `−7,759`，**−79.8%**），体积 **`+22,313,784` B（`+21.28 MiB`，`+16.27%`）**。

重点文件覆盖率：`ScrollBar.qml` `100.0%`（36/36）、`ResizeHandles.qml` `99.0%`（100/101）、
`InspectorTextWell.qml` `98.5%`（264/268）、`InspectorImageWell.qml` `97.8%`（91/93）、
`FileListRowDelegate.qml` `95.3%`（343/360）、`InspectorNativeStage.qml` `95.2%`（79/83）、
`InspectorOfficeWell.qml` `95.1%`（77/81）、`ShellDialogs.qml` `94.7%`（323/341）、
`ShellShortcuts.qml` `92.9%`（143/154）、`FileGrid.qml` `92.7%`（304/328）、
`Sidebar.qml` `92.7%`（568/613）、`TerminalPanel.qml` `92.5%`（322/348）、
`TopBar.qml` `89.9%`（366/407）、`InspectorContainerWell.qml` `89.8%`（132/147）、
`InspectorStructuredWell.qml` `89.5%`（204/228）、`ColumnView.qml` `89.0%`（258/290）、
`Inspector.qml` `88.9%`（353/397）、`InspectorDetailsSection.qml` `87.0%`（141/162）、
`ShellWindow.qml` `86.2%`（951/1103）、`Theme.qml` `76.9%`（103/134）、
`FileList.qml` `76.2%`（378/496）。

验证项：

- `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app`：通过（`2m11s`，
  零 `qmllint` 警告与 `qmltc`/`qmlcachegen`/C++ 错误）。
- `QT_QPA_PLATFORM=offscreen cargo test --package dae-qt --lib`：322 passed，0 failed，11 ignored。
- `DAE_QML_AOT=1 cargo build --release --package dae-app`：通过（`4m01s`，零编译警告）。
- `grep -rn 'IsSignal::Yes' <release_out>/qmlcache/*.cpp`：`0` 命中。
- `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 QT_LOGGING_RULES="qt.qml.typeresolution.cycle=true" ./target/release/dae`：
  完整到达 `first-frame`（`169.86 ms`；`qml-root-completed` `145.99 ms`、`qml-loaded` `152.15 ms`、
  `qml-first-model` `153.27 ms`、`qml-first-list` `161.53 ms`），无 `AOT lookup signatures validation failed`
  与 `typeresolution.cycle` 告警，事件循环正常挂起（`timeout` 退出码 `124`）。

剩余 `1,964` 条回退主要集中在长尾：未标注 JS 函数调用（`219`）、数组写入非序列属性（`159`）、
`.js` 脚本导入（`76`）、函数属性回调（`67`）、闭包（`38`）、`shadowable base type`（含 `Tab::listing`
`35`）、正则（`35`）、`try/catch/unwind`（`33`）及 `Repeater` 的 `QVariant modelData`。

## 26. Windows 冷启动并行化：纯 Win32 占位窗、D3D11 预热、剪贴板快路径与启动路径瘦身 (2027-01-02)

### 根因定位

在 Windows（Qt 6.12.1 + MSVC，`QSG_RHI_BACKEND=d3d11`）上结合 `DAE_STARTUP_PERF=1`、
`QT_LOGGING_RULES="qt.qpa.fonts=true;qt.text.font.db=true"` 与独立 C++ 探针定位到五个主要开销：

1. **DirectWrite 114 字体族回退扫描（约 `484 ms`）**：单独度量 `Google Sans Flex`（拉丁，
   `17.7 ms`，`PopulateFamilyCount=0`）或 `Microsoft YaHei UI`（中英文，`18.1 ms`，
   `PopulateFamilyCount=1`）均很快；但两者组合触发中文字形回退时，
   `QWindowsDirectWriteFontDatabase::fallbacksForFamily` 会调用 `populateFamily()` 扫描全部
   114 个未填充的系统字体族。原 `dae_qt_warm_font_database()` 还多调用了一次 `QFontDatabase::families()`
   （约 `+35 ms`），且位于 39 个 `qtbridge` 类型注册之后。
2. **`QQuickWindow` 占位窗阻塞首像素（约 `539 ms`）**：旧占位窗本身需要等待 `dae_qt::init()`、
   D3D11 设备创建与 QSG 交换链就绪后才触发 `frameSwapped` 并开始加载 `Main.qml`。
3. **D3D11 驱动/设备冷初始化**：独立探针验证，若在 `QQuickWindow::show()` 前释放预热的
   `ID3D11Device`，Windows 会回收驱动上下文（`show -> frameSwapped` 仅从 `431.5 ms` 降至
   `384.6 ms`）；**持续持有 `ID3D11Device` + `ID3D11DeviceContext` 直至 `first-frame` 之后**，
   可将 `win.show()` 从 `193.5 ms` 压至 `50.6 ms`、`show -> frameSwapped` 从 `431.5 ms` 压至
   `88.2 ms`（`−343 ms`）。
4. **`dae_qt_clipboard_has_payload()` 的 OLE 重试阻塞**：启动期 `ShellWindow.qml` 触发
   `Workspace.refreshClipboard()`，而 `QMimeData::hasImage()` 会逐一探测 16+ 种图像 MIME 类型，
   Windows Qt 6 每次探测都会调用 `OleGetClipboard()`（失败时重试 3 次）。在剪贴板被占用或受限环境
   （如沙盒 `0x80070005` `E_ACCESSDENIED`）下，主线程会被冻结约 `7.2 s`。
5. **非首帧必需的同步启动工作**：急切加载 `SymbolsNerdFontMono-Regular.ttf`、重复调用
   `dae_qt_apply_app_icon()`、`claim()` 阶段注册 `dae://` URL scheme、启动期预热 Shell COM 命令、
   急切构建 `TearOffWindow.qml`、立即刷新非回收站视图下的 `trashModel`，以及 6 个非启动 DLL
   默认急切装载。

### 改动与 A/B 开关

- **后台线程纯 Win32 占位窗（[`crates/dae-qt/cpp/window.h`](../crates/dae-qt/cpp/window.h)、
  [`apps/dae/src/main.rs`](../apps/dae/src/main.rs)、
  [`crates/dae-qt/src/appearance.rs`](../crates/dae-qt/src/appearance.rs)）**：
  Windows 下在 `dae_qt::init()` 之前于独立后台线程创建并运行纯 Win32 `HWND`（`DaeStartupPlaceholder`），
  `GWLP_USERDATA` 持有画刷并在 `WM_NCDESTROY` 释放，使用原子标志与 `PostMessageW(WM_APP + 1)`
  无锁协调销毁并在 `app.run()` 返回后兜底调用 `hide_placeholder()`；主线程不再阻塞等待
  `CreateWindowExW` / DWM / `UpdateWindow`，立即进入 `dae_qt::init()`、`apply_fonts()` 与字体预热。
  占位窗线程同步 `UpdateWindow` 绘制匹配主题的纯色底（`#1f2020` / `#ffffff`）、DWM 圆角与深浅色、
  禁用窗口动画并打点 `shell-frame`；`dae_qt_load_after_shell()` 在原子标志激活时直接通过
  `Qt::QueuedConnection` 投递 `engine->load()`，不再等待占位窗 `frameSwapped`。
  设 `DAE_WIN32_PLACEHOLDER=0` 可回退至旧 `QQuickWindow` 占位窗（且严格保持在
  `dae_qt::init()` 之后创建，确保 `enable_alpha()` 顺序一致）。
- **后台持活 D3D11 预热（[`crates/dae-qt/cpp/window.h`](../crates/dae-qt/cpp/window.h)、
  [`crates/dae-qt/src/window.rs`](../crates/dae-qt/src/window.rs)、
  [`crates/dae-qt/src/activation.rs`](../crates/dae-qt/src/activation.rs)）**：
  显示占位窗后即在后台线程调用 `dae_qt_prewarm_d3d11_sync()`，持续持有
  `ID3D11Device` / `ID3D11DeviceContext`，直至 `after_first_frame()`（或进程退出）释放。
  设 `DAE_D3D11_PREWARM=0` 可关闭用于 A/B 对比。
- **字体预热提前与瘦身（[`crates/dae-qt/cpp/window.h`](../crates/dae-qt/cpp/window.h)、
  [`crates/dae-qt/src/lib.rs`](../crates/dae-qt/src/lib.rs)、
  [`crates/dae-qt/cpp/terminal_item.cpp`](../crates/dae-qt/cpp/terminal_item.cpp)）**：
  拆分幂等 `init_settings()`，将 `apply_fonts(&ui_font)` 与后台 `dae-font-warm` 提前到
  39 个 `qtbridge` 类型注册之前；移除冗余 `QFontDatabase::families()` 调用；
  移除启动期重复 `dae_qt_apply_app_icon()`；将 `SymbolsNerdFontMono-Regular.ttf` 改为在
  `TerminalItem::TerminalItem` 首次构造时懒加载。
- **Windows 剪贴板无锁快路径与防重入（[`crates/dae-qt/cpp/clipboard.cpp`](../crates/dae-qt/cpp/clipboard.cpp)、
  [`qml/ShellWindow.qml`](../qml/ShellWindow.qml)）**：
  Windows 下 `dae_qt_clipboard_has_payload()` 改用 `IsClipboardFormatAvailable`
  （`CF_HDROP` 返回 `false`，检查 `CF_DIB` / `CF_DIBV5` / `CF_BITMAP` / 注册格式 `PNG`
  以及 `CF_UNICODETEXT` / `CF_TEXT`），避免打开剪贴板或调用 `OleGetClipboard()`；
  实际粘贴时 `dae_qt_read_clipboard_payload()` 仍保持原有非空校验。
  同时将 `deferredTrashRefresh` 合并为 `deferredStartupRefresh`（250 ms 单次 `Timer`），
  移除 `Component.onCompleted` 中的同步 `Workspace.refreshClipboard()`，
  并将 `onActiveChanged` 中的刷新改为 `Qt.callLater(Workspace.refreshClipboard)`，
  防止启动期 COM/OLE（`CLIPFORMAT_UserSize64` / `OleGetClipboard`）消息泵分发 `WM_ACTIVATE`
  触发 `processFocusWindowEvent` → `invoke_slot_mut` 的 `BorrowMutError` 重入 panic。
- **其他延迟与瘦身（[`crates/dae-qt/src/activation.rs`](../crates/dae-qt/src/activation.rs)、
  [`qml/ShellWindow.qml`](../qml/ShellWindow.qml)、[`apps/dae/build.rs`](../apps/dae/build.rs)）**：
  Windows `register_url_scheme()` 与 `warm_shell_commands()` 移至 `after_first_frame()`；
  Windows 下通过 `backdropAppliedBeforeShow` 消除首次 `visible = true` 时重复调用 `applyBackdrop()`；
  `TearOffWindow.qml` 改为在 `registerWindowFactory` 中懒加载；
  MSVC 新增 `delayimp` 与 `/DELAYLOAD:` 覆盖 `ghostty-vt.dll`、`mfreadwrite.dll`、
  `mfplat.dll`、`virtdisk.dll`、`rstrtmgr.dll`、`wintrust.dll`（保留 `dbghelp.dll` 急切加载以保障崩溃转储）。

### 实测结果（Windows x86_64，release + AOT，7 组交替配对）

命令参数为目录 `K:\code\dae`，`target/release/dae.exe`（`137,504,256` B），
使用隔离配置目录并预热一次文件缓存后丢弃。`OLD` 关闭两项主特性开关
（`DAE_WIN32_PLACEHOLDER=0 DAE_D3D11_PREWARM=0`），`NEW` 为默认（后台线程 Win32 占位窗 +
持活 D3D11 预热）；两组**均包含**共享的启动路径瘦身、字体预热提前、`/DELAYLOAD` 与剪贴板无锁快路径。
全部运行均 `clip=0`（零剪贴板重试告警）、零崩溃。

| 指标（ms，中位数与区间） | `OLD` | `NEW`（默认） | 差值（`NEW − OLD`） |
|---|---:|---:|---:|
| `shell-frame`（进程内首像素） | `462.08`（`457.60..471.79`） | **`73.01`**（`71.15..78.43`） | **`−389.07`**（配对中位 **`−388.99`**，`−400.64..−384.36`） |
| `ext shell-frame`（spawn → 首像素） | `489.02`（`486.83..498.77`） | **`100.13`**（`98.96..193.30`） | **`−388.89`** |
| `font-warm begin` | `61.69`（`61.25..62.40`） | `66.20`（`63.81..68.82`） | `+4.51`（多线程化后从 `+25.19` 收窄） |
| `font-warm end` | `460.49`（`450.59..469.68`） | **`451.55`**（`434.11..468.06`） | **`−8.94`** |
| `d3d11-prewarm begin..end` | — | `42.14..275.92` | —（隐藏在初始化与字体预热内） |
| `qml-root-completed` | `725.58`（`722.14..739.67`） | **`507.99`**（`485.37..519.67`） | **`−217.59`** |
| `qml-loaded` | `747.50`（`744.16..761.95`） | **`562.87`**（`539.75..573.96`） | **`−184.63`** |
| `qml-first-model` | `816.44`（`810.71..830.66`） | **`636.26`**（`608.21..650.58`） | **`−180.18`** |
| `first-frame`（进程内主窗口首帧） | `824.77`（`818.88..840.09`） | **`644.47`**（`615.81..658.43`） | **`−180.30`**（配对中位 **`−175.96`**，`−208.96..−168.13`） |
| `ext first-frame`（spawn → 主窗口首帧） | `851.69`（`845.83..865.79`） | **`674.37`**（`642.08..764.90`） | **`−177.32`**（配对中位 **`−175.50`**，`−209.15..−95.22`） |

> 注：Pair 7 `NEW` 出现一次短时调度抖动（`ext shell-frame` `193.30 ms`，进程内 `71.15 ms`），
> 因此 `ext first-frame` 配对区间上限为 `−95.22 ms`，进程内 `first-frame` 配对区间稳定为 `−208.96..−168.13 ms`。

**D3D11 预热单项隔离（3 组交替，保持 Win32 占位窗开启）**：

| 指标（ms，中位数与区间） | `DAE_D3D11_PREWARM=0` | 默认（持活预热） | 差值 |
|---|---:|---:|---:|
| `shell-frame` | `79.90`（`75.26..84.71`） | `75.77`（`74.67..79.33`） | `−4.13` |
| `qml-loaded` | `691.67`（`669.33..699.66`） | `566.52`（`564.53..568.86`） | **`−125.15`** |
| `qml-first-model` | `925.28`（`900.18..926.33`） | `644.68`（`636.28..649.25`） | **`−280.60`** |
| `first-frame` | `933.24`（`908.06..934.12`） | **`652.31`**（`644.36..656.92`） | **`−280.93`**（配对中位 **`−280.93`**，`−289.76..−251.14`） |
| `ext first-frame` | `960.24`（`935.15..963.28`） | **`677.92`**（`670.46..682.70`） | **`−282.32`** |

**同批次 `SF1`（默认后台 Win32 占位窗）vs `SF0`（`DAE_SHELL_FIRST=0`）交替对比（7 组配对）**：

修正了先前跨时段单次测量误判的“关闭占位窗快 `~250 ms`”现象。同批次 7 组交替测量（14 次均 `clip=0`、
零 `BorrowMutError` / 零崩溃）显示两者主窗口 `first-frame` 几乎完全一致：

| 指标（ms，中位数与区间） | `SF1`（默认） | `SF0`（`DAE_SHELL_FIRST=0`） | 差值（`SF1 − SF0`） |
|---|---:|---:|---:|
| `shell-frame` | **`74.30`**（`69.66..77.34`） | — | — |
| `ext shell-frame` | **`101.42`**（`95.21..199.22`） | — | — |
| `font-warm begin..end` | `66.63..463.67` | `61.93..438.98` | `+4.70 / +24.69` |
| `d3d11-prewarm begin..end` | `42.38..274.65` | `41.60..267.20` | `+0.78 / +7.45` |
| `qml-root-completed` | `517.12`（`503.26..526.08`） | `491.29`（`479.77..522.58`） | `+25.83` |
| `qml-loaded` | `573.80`（`556.32..578.13`） | `556.64`（`546.36..590.66`） | `+17.16` |
| `qml-first-model` | `644.41`（`630.86..651.72`） | `561.69`（`551.19..595.32`） | `+82.72` |
| `first-frame` | **`652.16`**（`638.70..659.51`） | **`653.38`**（`640.19..718.43`） | **`−1.22`**（配对中位 **`+1.89`**，`−68.35..+15.78`） |
| `ext first-frame` | **`682.22`**（`664.57..781.49`） | **`679.44`**（`666.04..743.42`） | **`+2.78`**（配对中位 **`+2.78`**，`−65.46..+105.84`） |

结论：保持默认 `shellFirst=true` 可以在**不损失主窗口首帧耗时**（配对差 `+1.89 ms`，属于噪声区间）的前提下，
把用户可见首像素提前到 **`~74 ms`**（外部 `~101 ms`）。

**附加单次观测**：

- 无参数启动（总览着陆页，默认）：`shell-frame` `69.88 ms`（`ext` `100.92 ms`），
  `first-frame` `638.79 ms`（`ext` `669.84 ms`），`clip=0`。

### 验证项

- `cargo test -p dae-qt --lib`（将 `LOCALAPPDATA` 指向可写临时目录）：**327 passed，0 failed，7 ignored**。
- `DAE_QML_LINT=1 DAE_QML_TYPEC=1 DAE_QML_AOT=1 cargo build --release -p dae-app`：通过（`5m53s`，
  零 `qmllint`/`qmltc`/`qmlcachegen` 错误与新增告警，`target/release/dae.exe` `137,504,256` B）。
- `dumpbin /dependents` 与 `/imports`（在 `apps/dae/build.rs` 修改后的 release 产物上验证）：
  6 个 DLL 均已进入延迟加载表，`dbghelp.dll` 保持急切加载。
- `QT_QPA_PLATFORM=offscreen DAE_SHELL_FIRST=0 QV4_FAIL_ON_INVALID_AOT=1 DAE_STARTUP_PERF=1 target\release\dae.exe K:\code\dae`：
  完整到达 `first-frame`（`403.60 ms`），零 `AOT lookup signatures validation failed` 与剪贴板告警。
- `scripts/a11y-audit.mjs`：因沙盒内 `AppData\Local\vite-plus\bin\{node,bun}.exe` 访问受拒，未能执行（本次改动未新增或调整可访问 UI 元素）。





