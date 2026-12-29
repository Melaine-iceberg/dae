# 架构短板分析与演进优化路线图

> 日期：2026-12-29 · 状态：阶段一至阶段四已完成
> 基线：`da55967c`（`apps/dae` + `crates/dae-core` + `crates/dae-qt` + `qml/`）
> 关联文档：[`docs/architecture.md`](architecture.md)、[`docs/roadmap-next.md`](roadmap-next.md)、[`docs/decisions/README.md`](decisions/README.md)

本文汇总当前 `dae` 文件管理器的架构优势与结构性短板，结合同类开源项目的成熟设计给出分阶段演进路线。原则是**保持 Qt Quick + Rust 技术栈不变、实测驱动、渐进拆解**：**阶段一（拆分三大巨型模块）**、**阶段二（VFS 演进）**、**阶段三（统一异步任务调度器与共享目录缓存）**与**阶段四（WLX/WDX 扩展边界、统一命令注册中心与次级大文件拆分）**均已落地。

---

## §1 现状与架构优势

`dae` 当前采用**四层结构**（早期的 Tauri + React 壳已于 2026-11-01 退役）：

1. **`apps/dae/`** — 宿主入口。负责 `mimalloc` 全局分配器、单实例激活、`--elevated-job` 提权子进程分支、`shellFirst` 占位窗抢首帧、QML AOT（`qmlcachegen`）与可选 LLVM PGO / Linux BOLT 构建优化。
2. **`crates/dae-core/`** — 零 Qt / 零 UI 依赖的领域核心层。包含统一 VFS（`local` / `smb` / `sftp` / `ftp` / `webdav` / `s3` / `cloud` / `rclone` / `archive_view`）、传输引擎与调度器、平台原生目录枚举（`NtQueryDirectoryFileEx` / `getdents64`+`statx`）、SQLite FTS5 trigram 文件索引、Git、标签（ADS/xattr + 分片索引）、`portable-pty` + `libghostty-vt` 终端与各类文件工具。
3. **`crates/dae-qt/`** — 唯一允许依赖 Qt 的桥接与平台层。Rust 侧通过官方 `qtbridge 0.4.1` 暴露 `QAbstractItemModel` 与单例控制器，并拆分双 Tokio 运行时（交互 I/O `dae-io` 与投机预加载 `dae-preload`）；C++ 侧通过纯 `#[cxx::bridge]` 承担 QRhi 终端渲染、DAE1 `mmap` 零拷贝缩略图与光栅图标提供器、M3 RHI 控件、无边框/Mica/Wayland 背景模糊、IME `CPS_CANCEL` 防护以及 Win32 `IPreviewHandler` / OLE 虚拟拖放。
4. **`qml/`** — QML 视图层（`Theme.qml` 为设计 Token 真相源，支持 9 语种 `.ts` 国际化与自定义 `.frag` Shader）。

核心优势：
- **引擎隔离边界严格**：`dae-core` 不依赖任何 UI 框架，只通过穷举单向同步 `Host::emit(Event)` 与流式 `BatchTarget` 向外壳汇报。
- **面向大目录的模型下沉**：10 万+ 行目录的排序、筛选、分组、选区、树形展开均下沉到 Rust 侧 `DirectoryListModel`，耗时操作放 worker 线程执行，配合 QML delegate 复用与差量通知避免主线程阻塞。
- **实测驱动的性能工程**：`docs/decisions/` 沉淀了大量基于 `bench/` 的 A/B 实测决策，在开源文件管理器中属于第一梯队。

---

## §2 核心架构短板诊断

### 2.1 三大核心模块出现“上帝文件”膨胀（当前最高优先级）

尽管 `docs/roadmap-next.md` §4 已完成一轮 QML 拆分，但按行数与函数数统计（基线 `da55967c`），三个中枢模块依然高度臃肿：

| 文件 | 行数 | 函数数 | 职责混杂情况 |
| --- | ---: | ---: | --- |
| `crates/dae-qt/src/model.rs` | 8,702 | 381 | 同时承载行数据结构、分类/图标/缩略图键、自然排序与 worker 排序、分组、筛选与有界未过滤缓存、树形展开、双窗格对比、Git 状态与分支操作、标签异步补全、流式列举与 watcher 差量补丁、选区/框选/快照，以及约 2,111 行单元测试 |
| `qml/ShellWindow.qml` | 6,934 | 244 | 同时承担窗口生命周期与会话恢复、多标签创建/撕出/拖拽、双栏同步与目录对比、搜索与保存搜索、命令行/菜单/动作栏分发、压缩/删除/模板弹窗流转、焦点路由与主视图布局 |
| `crates/dae-qt/src/workspace.rs` | 6,136 | 339 | 同时承担 Tokio 异步派发、操作历史与状态中心持久化、传输队列/冲突队列/暂停恢复/限速、系统剪贴板镜像与载荷粘贴、驱动器与自定义动作、模板与配置包、回收站、网络连接/SSH 配置/rclone/云账号、收藏夹与默认文件管理器集成 |

此外，次级大文件还包括 `qml/FileList.qml`（4,290 行）与 `qml/Inspector.qml`（3,973 行），可在后续阶段继续治理。

### 2.2 VFS 抽象偏“同步、薄原语、进程内”

`crates/dae-core/src/fs/vfs.rs` 中的 `FileSystemBackend` 存在以下限制：
- 全部方法为阻塞同步接口，外层依赖 `tokio::task::spawn_blocking` 兜底；远程后端无法流式输出目录条目，只能一次性返回。
- 缺少显式的 `Capabilities` 能力声明，上层与传输引擎需分散调用 `is_local_path` 或依赖 `Unsupported` 错误回退。
- 缺少统一的 `CancellationToken`、批量 `stat` 与服务端拷贝原语。
- 限速、重试、超时、错误标注等横切逻辑侵入具体协议实现或 `transfer.rs`。
- 所有网络协议与解析器均在主进程内运行，遇到卡死的挂载点或异常协议实现缺少进程外隔离。

### 2.3 后台异步调度分散且缺少跨标签共享目录缓存

- 缩略图、预览、Git 状态、目录大小、标签加载、文件索引更新分别在 `model.rs`、`workspace.rs`、`preview.rs` 与 `runtime.rs` 中管理并发额度与取消逻辑，缺少统一的优先级车道与目录切换批量取消机制。
- 多标签或双窗格同时打开同一目录时，各自维护独立行集与观察者，元数据与 watcher 复用度有限。

### 2.4 缺少正式的插件与扩展边界

当前仅支持基于外部 `argv` 的自定义动作，没有正式的预览器、VFS、自定义元数据列或版本控制扩展契约。

### 2.5 四层跨语言胶水与构建工具链约束

`dae-core` → `dae-qt`（`qtbridge` beta）→ `cxx` / C++ → QML 链路较长；`apps/dae/build.rs` 中的 `ported_qml_elements()` 仅扫描 `crates/dae-qt/src/*.rs` 顶层文件来合成 `qmltypes` 供 `qmllint`/AOT 使用。这要求重构时保持顶层入口文件与 `impl QmlElement` / `#[qobject]` 声明的位置不变。

---

## §3 开源项目架构对标与取舍

不需要推倒重来或更换 UI 框架；更有价值的是按子系统借鉴各领域标杆项目：

| 借鉴项目 | 技术栈 | 最值得借鉴的架构设计 | 对应解决的短板 |
| --- | --- | --- | --- |
| **[Yazi](https://github.com/sxyazi/yazi)** | Rust + Tokio + Lua | 统一异步任务调度器（`yazi-scheduler`）、DDS 轻量发布/订阅总线、Fetcher/Preloader/Previewer 三段式扩展管线 | 后台调度分散、中枢状态耦合、预览/元数据扩展 |
| **[KDE Dolphin](https://invent.kde.org/system/dolphin) + [KIO](https://invent.kde.org/frameworks/kio)** | C++ / Qt | 模型与角色异步补全器分离（`KFileItemModelRolesUpdater`）；KIO Worker 进程外 VFS 隔离（可复用现有 `--elevated-job` 同二进制多模式机制） | `model.rs` 膨胀、远程/压缩包/缩略图进程内风险 |
| **[Apache OpenDAL](https://github.com/apache/opendal)** | Rust | `Capability` 能力协商、`Accessor` 抽象与可组合 `Layer` 中间件（限速/重试/超时/缓存/指标）；评估直接复用其 S3/WebDAV 等远端适配 | `vfs.rs` 抽象偏薄、横切逻辑分散 |
| **[Files](https://github.com/files-community/Files)** | C# / WinUI 3 | 统一 `CommandManager` / `IRichCommand` 命令注册中心，由快捷键、命令面板、工具栏、右键菜单共享 | `ShellWindow.qml` 与 `workspace.rs` 动作/状态分发重复 |
| **[GNOME Nautilus](https://gitlab.gnome.org/GNOME/nautilus) + GVfs** | C / GTK4 | `NautilusDirectory` / `NautilusFile` 共享目录模型缓存与按需异步属性加载 | 多标签/双窗格重复 stat 与 watcher、懒元数据编排 |
| **[Double Commander](https://github.com/doublecmd/doublecmd)** | Object Pascal | WCX（压缩包）/ WFX（文件系统）/ WLX（预览）/ WDX（元数据列）四象限插件模型 | 克制的扩展边界规划 |
| **[Spacedrive](https://github.com/spacedriveapp/spacedrive)** | Rust + TypeScript | VDFS（虚拟分布式文件系统）与内容寻址索引思路 | 跨盘/跨云标签、去重与离线资产检索参考 |
| **[COSMIC Files](https://github.com/pop-os/cosmic-files)** | Rust + `iced` | 纯 Rust MVU（`Message` + `Task`）单向数据流思路 | 仅参考状态流拆解，**不建议因此替换 Qt Quick** |

---

## §4 分阶段演进路线

### 阶段一（当前立即实施）：拆分三大巨型模块

目标：**零行为变更**地把 `model.rs`、`workspace.rs`、`ShellWindow.qml` 拆解为职责单一、可读可测的子模块，同时严格遵守 `qtbridge`、`apps/dae/build.rs` 与 9 语种 i18n 上下文约束。

#### 1.1 硬约束
- **`apps/dae/build.rs` 扫描限制**：`ported_qml_elements()` 仅扫描 `crates/dae-qt/src/*.rs`（非递归）。因此保留 `crates/dae-qt/src/model.rs` 与 `crates/dae-qt/src/workspace.rs` 作为顶层入口（采用 Rust 2018+ `foo.rs` + `foo/*.rs` 布局，不改为 `foo/mod.rs`）。
- **`qtbridge` 元对象与 `qmltypes` 兼容**：`impl QmlElement`、`#[qobject]` 模块、`struct` 中被 `qproperty!(..., Member = ...)` 引用的字段、`#[qsignal]` 与 `#[qslot]` 签名保留在顶层 `model.rs` / `workspace.rs` 中；重逻辑下沉至同级子模块的函数、结构体或 `impl` 块，顶层 `#[qslot]` 退化为薄转发层。
- **外部路径兼容**：保持 `crate::model::{DirectoryListModel, category_of, extension_of, icon_version_of, thumbnail_for, type_label, natural_cmp}` 与 `crate::workspace::{Workspace, ffi}` 不变。
- **QML 注册与 i18n 兼容**：所有新建 `qml/Shell*.qml` 必须加入 `apps/dae/build.rs` 的 `QML_FILES`；新文件内**禁止使用 `qsTr(...)`**，统一使用 **`qsTranslate("ShellWindow", ...)`** 以无损复用 9 份 `qml/i18n/dae_*.ts` 既有词条；既有对外调用的函数在 `ShellWindow.qml` 保留薄转发函数（沿用 `menuBuilder` 既有模式）。

#### 1.2 目标拆分布局
- **`crates/dae-qt/src/model.rs` + `crates/dae-qt/src/model/`**：
  - `row.rs`：行结构体 `StoredRow`、标签挂载、分类/扩展名/类型标签/图标版本/缩略图 URL、摘要与折叠名称工具。
  - `sorting.rs`：`SortKey`、`FolderOrder`、`ViewOrder`、自然排序、树层级保持排序、worker 排序置换与校验。
  - `grouping.rs`：`GroupKey`、`GroupDate`、`Grouping` 与日期/分组计算。
  - `filtering.rs`：`RowFilter`、过滤缓存预算与构建票据、通配符/即时过滤与前缀定位。
  - `patch.rs`：`Change`、`RefreshStage`、`RefreshSort`、`RowPatch`、元数据合并与 watcher 差量补丁规划。
  - `stream.rs`：`ListingHost`、`QtBatchTarget`、流/观察者 ID、标签加载路径与 Git 徽章辅助。
  - `git.rs` / `tags.rs` / `tree_compare.rs` / `selection_ops.rs` / `listing_ops.rs`：若 `qtbridge` 允许同级固有 `impl`，直接下沉非宏方法体；否则抽离纯函数与子状态辅助。
  - `tests.rs`：独立承载单元测试。
- **`crates/dae-qt/src/workspace.rs` + `crates/dae-qt/src/workspace/`**：
  - `transfers.rs`：传输行/摘要/冲突队列、速率/ETA 格式化及传输队列控制逻辑。
  - `operations.rs`：`QtHost`、异步派发、操作记录持久化、重试与 `Event` 应用逻辑。
  - `clipboard.rs`：系统剪贴板镜像、载荷落盘与剪贴板读写逻辑。
  - `connections.rs`：连接/SSH/rclone/云账号参数解析与侧栏收藏/位置辅助。
  - `actions.rs`：归档格式、驱动器能力、自定义动作、快捷键 JSON、模板/工具/路径展开辅助。
  - `tests.rs`：独立承载单元测试。
- **`qml/ShellWindow.qml` + 新建控制器**：
  - `qml/ShellTabController.qml`：标签增删改查、跨窗口拖拽/撕出、会话与命名工作区持久化、双栏同步与目录对比。
  - `qml/ShellSearchController.qml`：搜索生命周期、模式/类型/历史/保存搜索、标签搜索与内容搜索。
  - `qml/ShellActionRouter.qml`：命令面板、工具栏溢出、动作栏、右键菜单分发，以及回收站/删除/压缩/模板/选择弹窗流转。
  - （按耦合度可选）`qml/ShellMenus.qml`：弹出菜单实例与打开入口。

### 阶段二（已完成）：VFS 演进

借鉴 Apache OpenDAL 与 KIO：
- 在 `dae-core/src/fs/vfs.rs` 引入 `Capabilities` 能力表、流式 `list_stream`、`CancellationToken` 与 `server_side_copy` 原语。
- 将限速、重试、超时、错误包装抽离为可组合中间件 `Layer`。
- 评估将易卡死或高风险的远端协议/压缩包/外部解析器迁入同二进制 worker 子进程（复用 `--elevated-job` 启动机制）。

### 阶段三（已完成）：统一异步任务调度器与共享目录缓存

借鉴 Yazi `yazi-scheduler` 与 Nautilus `NautilusDirectory`：
- 统一托管缩略图、预览、Git、目录大小、标签与索引更新的并发额度、优先级车道与目录切换批量取消。
- 评估多标签/双窗格打开同一目录时的共享目录快照与 watcher 复用。

### 阶段四（已完成）：扩展边界与次级大文件拆分

- 优先规划低耦合的 **预览器（WLX）** 与 **自定义列/元数据（WDX）** 扩展接口，并输出外部 VFS（WFX）评估结论与复用 `--vfs-worker` 的演进蓝图（见 [`docs/decisions/extensions-contract.md`](decisions/extensions-contract.md)）。
- 引入统一命令注册中心（借鉴 Files v4 `CommandManager`），并拆分 `qml/FileList.qml`（4,290 行）与 `qml/Inspector.qml`（3,973 行）。

---

## §5 阶段一验收门槛

每个模块拆分提交前均须通过：
1. `cargo test -p dae-qt --lib` — 全部单元测试通过。
2. `cargo check -p dae-app` — 应用二进制与 AOT 资源正常编译，无新增编译器警告。
3. `node scripts/lint-qml.mjs` — `qmllint` 零错误、无新增警告。
4. `node scripts/a11y-audit.mjs --baseline` — 保持 0 已知负债。
5. 新增 QML 文件检查 `qsTr(` 为 0 命中（全部使用 `qsTranslate("ShellWindow", ...)`）。

---

## §6 阶段一落地记录

已于 2026-12-29 零行为变更地完成三大巨型模块拆分（文档提交 `72a19304` 已推送至 `origin/main`）：

| 原文件 | 拆分前 | 拆分后主入口 | 降幅 | 子模块构成 | 提交 |
| --- | ---: | ---: | ---: | --- | --- |
| `crates/dae-qt/src/model.rs` | 8,702 行 | 1,159 行 | −86.7% | `crates/dae-qt/src/model/`：`row.rs` (574)、`sorting.rs` (631)、`grouping.rs` (212)、`filtering.rs` (507)、`patch.rs` (323)、`stream.rs` (313)、`git_ops.rs` (316)、`tags.rs` (272)、`tree_compare.rs` (283)、`selection_ops.rs` (360)、`listing_ops.rs` (1,996)、`tests.rs` (2,114) | `dbf2b071` |
| `crates/dae-qt/src/workspace.rs` | 6,136 行 | 1,661 行 | −72.9% | `crates/dae-qt/src/workspace/`：`operations.rs` (779)、`transfers.rs` (1,072)、`clipboard.rs` (432)、`connections.rs` (510)、`actions.rs` (2,074)、`tests.rs` (524) | `17156a48` |
| `qml/ShellWindow.qml` | 6,934 行 | 4,331 行 | −37.5% | `qml/ShellTabController.qml` (1,005)、`qml/ShellSearchController.qml` (282)、`qml/ShellActionRouter.qml` (1,689)；均使用 `qsTranslate("ShellWindow", ...)` 并注册至 `apps/dae/build.rs` `QML_FILES` | 本提交 |

配套修复：
- `apps/dae/build.rs` 的 `struct_field_types()` 改为剥离字段可见性前缀（如 `pub(super)`），确保 `qtbridge` 字段拆分后合成的 `qmltypes` 属性类型保持精确，不会退化为 `var`。

验证结果：
- `cargo test -p dae-qt --lib`：319 passed / 0 failed / 11 ignored（`dae-qt` 零编译警告；`dae-core` 保留既有 10 条警告）。
- `cargo check -p dae-app`：通过。
- `node scripts/lint-qml.mjs`：exit 0，零 `qmllint` 错误与警告。
- `node scripts/a11y-audit.mjs --baseline`：0 known，无新增无障碍负债。
- 新增 3 个 QML 控制器文件 `qsTr(` 扫描：0 命中。

后续说明：`ShellWindow.qml` 剩余 4,331 行主要为声明式主窗口布局（`Column`）、`Connections`、`Menu` 定义与窗口级激活/Portal 胶水函数，可结合阶段四的命令注册中心（`CommandManager`）或 `FileList.qml` / `Inspector.qml` 治理一并继续瘦身；`listing_ops.rs`（1,996 行）与 `actions.rs`（2,074 行）后续也可按需再细分。

---

## §7 阶段二落地记录

已于 2026-12-29 完成 VFS 核心原语升级、可组合中间件 `Layer`、全后端能力接入与同二进制 `--vfs-worker` 进程外隔离基础设施，保持既有公共 API、`Arc::ptr_eq` 会话复用语义与 `fs.*` 国际化错误键不变。

### 7.1 模块结构（`crates/dae-core/src/fs/vfs.rs` + `vfs/`）

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/fs/vfs.rs` | 295 | 顶层入口；定义 `FileSystemBackend`（新增 `capabilities`、`list_stream`、`stat_batch`、`server_side_copy` 默认实现），提供 `resolve_raw`、`resolve`、`decorate_remote`、`capabilities_for_path` |
| `crates/dae-core/src/fs/vfs/capabilities.rs` | 144 | `Capabilities` 显式能力表与静态 `for_scheme` / `local` / `remote_default` / `archive` 构造器 |
| `crates/dae-core/src/fs/vfs/cancellation.rs` | 73 | 无锁层级式 `CancellationToken`（支持 `from_flag`、`child`、`check` 与 `as_is_current`） |
| `crates/dae-core/src/fs/vfs/stream.rs` | 68 | `ListStreamHeader`、`ListStreamSink` 与 `VecListSink` |
| `crates/dae-core/src/fs/vfs/layer.rs` | 1,271 | `Layer` / `BackendStack` 与 `ErrorContextLayer`、`RetryLayer`、`TimeoutLayer`、`RateLimitLayer`（完整转发全部 trait 方法） |
| `crates/dae-core/src/fs/vfs/worker.rs` | 1,240 | `--vfs-worker` NDJSON stdio RPC 服务端、`WorkerBackend` 客户端、隔离策略解析（`DAE_VFS_WORKER_SCHEMES`）与超时/取消强制击杀重建 |
| `crates/dae-core/src/fs/vfs/tests.rs` | 942 | 覆盖能力表、取消传播、流式列举、批量 `stat`、服务端拷贝、四类中间件与 worker RPC/子进程击杀恢复的单元测试 |

前置与跨层联动：
- `crates/dae-core/src/error.rs`：`FileSystemError` 增加 `Deserialize`，支持跨进程类型化错误往返。
- `crates/dae-core/src/types.rs`：`EntryStat` 增加 `PartialEq, Eq, Serialize, Deserialize`。
- `crates/dae-core/src/fs/transfer_control.rs`：新增共享原子取消标志与 `TransferControl::cancellation_token()`。
- `crates/dae-core/src/fs/listing.rs`：新增 `open_backend_streamed_listing`，统一驱动非本地后端增量列举与轮询观察者挂载。
- `crates/dae-core/src/fs/transfer.rs`：同后端且 `capabilities().server_side_copy` 时直走服务端拷贝（遇 `Unsupported` 回退流式传输）；仅在 `resumable_write` 为真时尝试 `open_write_at`；仅在 `rename` 为真时尝试原生 `rename_to`。
- `crates/dae-core/src/fs/service.rs` 与 `crates/dae-qt/src/model/listing_ops.rs`：以 `capabilities()` / `capabilities_for_path()` 替代分散的本地路径判断，并接入 `open_backend_streamed_listing`。
- `crates/dae-qt/src/lib.rs` 与 `apps/dae/src/main.rs`：复用 `--elevated-job` 早期退出模式暴露 `dae_qt::vfs_worker::run_from_args()`（`--vfs-worker`）。

### 7.2 后端能力矩阵

| 后端 | `is_local` | `write`/`rename`/`delete` | `resumable_write` | `server_side_copy` | `stream_list` | `native_watch` | `edit_properties` | `trash` | `batch_stat` |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `LocalBackend` | ✓ | ✓ | ✓ | ✓（单文件） | ✓ | ✓ | ✓（含递归） | ✓ | ✓ |
| `S3Backend` | — | ✓ | — | ✓（`CopyObject`） | ✓（分页） | — | — | — | — |
| `WebDavBackend` | — | ✓ | — | ✓（`COPY`，405/501 回退） | — | — | — | — | — |
| `SmbBackend` | — | ✓ | ✓ | — | — | — | — | — | — |
| `SftpBackend` | — | ✓ | ✓ | — | — | — | ✓ | — | — |
| `FtpBackend`（含 FTPS） | — | ✓ | ✓ | — | — | — | — | — | — |
| `CloudBackend` | — | ✓ | — | — | — | — | — | — | — |
| `ArchiveBackend` | — | 仅 ZIP | — | — | ✓（512/批） | — | — | — | — |

远端会话在存入会话缓存前统一经 `vfs::decorate_remote` 叠加 `RetryLayer(remote_default)`（仅重试瞬态 `FileSystemError::Io`，`list_stream` 在发出首批后绝不重试）与 `ErrorContextLayer`（保留 `fs.*` 国际化错误键及错误变体，幂等加标签）。`RateLimitLayer` 作为独立可组合中间件暴露，默认不叠加在 `decorate_remote` 上以避免与 `transfer.rs::copy_stream` 的全局限速桶重复计费。

### 7.3 进程外隔离（`--vfs-worker`）评估矩阵与灰度状态

`apps/dae` 已于 2026-12-29 **默认启用 `archive` 进程外 worker 灰度**（在 `main.rs` 中严格位于 `--vfs-worker` 早期退出分支之后调用 `dae_qt::vfs_worker::enable_default_archive_canary()`）。可通过环境变量即时控制或回滚：
- 回滚 / 关闭：`DAE_VFS_WORKER_SCHEMES=none`（同时兼容 `off` / `0` / 空串）。
- 自定义灰度：`DAE_VFS_WORKER_SCHEMES=archive,smb` 或 `all`。
- `dae-core` 单元测试默认不开启进程外隔离，确保测试进程不会递归拉起自身。

为支撑 `archive:` 真实使用，已补齐三项跨进程闭环：
- **加密压缩包密码同步**：新增 `SetArchivePassword` RPC，在 `WorkerProcess` 首次访问加密包、密码变更/清除或 worker 崩溃重建后自动同步会话密码。
- **包内搜索**：新增 `Search` RPC 与 `WorkerBackend::search`，支持 `is_current()` 取消时强制终止 worker 并返回空结果。
- **写入/改密缓存失效**：`archive_view::invalidate_cache` 通过 `notify_archive_mutated`（`IN_WORKER_PROCESS` 防重入）向活跃的隔离 worker 发送 `InvalidateArchiveCache`。
- **灰度日志**：在 `dae::vfs_worker` target 下记录启用状态、worker 启动、超时/取消/异常击杀与重建日志。

基于崩溃/挂死风险、凭据共享约束与延迟权衡，其余协议评估如下：

| 协议 / 解析器 | 挂死 / 崩溃风险 | 凭据 / 会话共享约束 | 延迟影响 | 建议启用顺序 |
| --- | --- | --- | --- | --- |
| `archive`（ZIP/TAR/7Z/RAR/ISO） | 高（损坏包、恶意嵌套、外部 `7z`/`unrar`/`bsdtar` 解析） | 无网络凭据；密码已通过 `SetArchivePassword` 同步 | 低（索引缓存 + 512/批流式） | **已默认灰度** |
| `smb` | 高（NAS 失联、共享挂载阻塞、协议状态机异常） | 依赖已保存凭据或密钥环（仅内存临时密码需后续 IPC 传递） | 中（连接池驻留 worker，单次 RPC 微秒级） | **第 2 批** |
| `ftp` / `ftps` | 中–高（被动数据端口被防火墙挂起） | 同上 | 中 | **第 2 批** |
| `webdav` / `webdavs` | 中（服务端慢响应、XML 解析异常） | 同上 | 低–中 | **第 3 批** |
| `s3` | 低–中（HTTP 超时已受控，大桶分页内存波动） | 同上（Access/Secret Key） | 低 | **第 3 批** |
| `cloud`（OAuth） | 低–中（令牌刷新并发一致性要求高） | OAuth 令牌刷新回写需避免多进程竞态 | 中 | **第 4 批（需单进程令牌协调）** |
| `sftp` | 低–中（SSH 会话长连接、私钥代理交互） | 依赖 `SSH_AUTH_SOCK` 与 `known_hosts` 交互 | 中 | **第 4 批** |
| 文档 / 媒体 / 缩略图外部解析器 | 高（第三方编解码器崩溃/内存泄漏） | 无网络凭据 | 低（按任务隔离） | **后续独立评估（可复用同套 stdio worker 框架）** |

后续演进注记：若将 `smb`/`ftp`/`webdav`/`s3` 从灰度切为默认隔离，需补充父进程向 `--vfs-worker` 传递会话级内存凭据（不记住密码场景）的受控通道（如匿名管道/环境变量禁用命令行参数），避免 worker 进程读不到仅存于父进程 `memory_passwords` 的密码。

### 7.4 验证结果

- 阶段二主提交（`6817c775`）：`dae-core` 703 passed、`dae-qt` 319 passed、`cargo check -p dae-app`、`lint-qml.mjs` 与 `a11y-audit.mjs --baseline` 全部通过。
- `archive` worker 灰度加固后：
  - `target/debug/dae --vfs-worker` 实机端到端验证通过：`ping`/`pong` 绕过 Qt 与单实例锁，`big.zip`（601 项）`capabilities` / `list_stream`（`batches=[512, 89]`）/ `stat` / `search` / `read_file`，可写 ZIP `create_entry` / `write_file_*` / `invalidate_archive_cache` / `read_file` / `rename_entry` / `remove` / `not_found`，`shutdown` exit `0`。
  - `cargo test -p dae-core --lib`：704 passed / 0 failed / 38 ignored（含加密 AES-256 ZIP 密码同步/错误/清除与包内搜索 RPC 单测；保留 `search_index.rs:129` 既有 1 条测试警告）。
  - `cargo test -p dae-qt --lib`：319 passed / 0 failed / 11 ignored（`dae-qt` 零编译警告；`dae-core` 保留既有 10 条警告）。
  - `cargo check -p dae-app`：通过。
  - `node scripts/lint-qml.mjs`：exit 0，零 `qmllint` 错误与警告。
  - `node scripts/a11y-audit.mjs --baseline`：exit 0，`0 known`，无新增无障碍负债。

---

## §9 阶段四落地记录

已于 2026-12-29 完成 WLX/WDX 扩展契约与 WFX 评估、统一命令注册中心，以及 `FileList.qml` / `Inspector.qml` 次级大文件拆解，全部门禁零回归通过。

### 9.1 扩展边界（WLX 预览器 / WDX 自定义列 + WFX 评估）

完整契约与 WFX 评估见 [`docs/decisions/extensions-contract.md`](decisions/extensions-contract.md)：

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/extensions.rs` | 30 | 顶层入口；重导出清单、WLX/WDX 契约与全局注册表 |
| `crates/dae-core/src/extensions/manifest.rs` | 476 | `extension.toml`（`apiVersion = 1`）解析、slug/命令路径防逃逸校验、平台过滤与发现 |
| `crates/dae-core/src/extensions/wlx.rs` | 479 | `PreviewExtension`、`ExternalPreviewer`（禁 shell、超时/取消立即 kill 并防孙进程管道挂起）、`sanitize_preview_html` |
| `crates/dae-core/src/extensions/wdx.rs` | 372 | `MetadataColumnExtension`、`ExternalColumnProvider`（`batch_json` / `per_file_stdout`）、`ColumnValueCache`（8,192 上限） |
| `crates/dae-core/src/extensions/registry.rs` | 334 | `ExtensionRegistry`（覆盖/兜底两级优先级调度、按修订号缓存查表与失效） |
| `crates/dae-core/src/extensions/tests.rs` | 396 | 清单校验、优先级调度、HTML 清洗、子进程截断/取消/超时及 WDX 批量/单文件/缓存单元测试 |
| `crates/dae-qt/src/extensions.rs` | 95 | `Extensions` QML 单例（`extensionsJson`、`columnsJson`、`revision`、`reload`、`extensionsDir`） |
| `crates/dae-qt/src/model/extensions_ops.rs` | 150 | `DirectoryListModel` 可见范围异步 WDX 列加载（`TaskLane::Extension`、`ROLE_CUSTOM_VALUES = 0x0120`） |

配套联动：
- `crates/dae-core/src/scheduler/limiter.rs`：新增 `TaskLane::Extension = 10`（`TaskLane::COUNT = 11`，默认并发上限 `2`）。
- `crates/dae-core/src/settings.rs`：`sanitize_columns` 在保留 5 个内置列规范顺序后支持追加最多 16 个合法 `ext:<ext_id>.<col_id>` 自定义列 ID；`sanitize_column_widths` 保持仅管理内置 5 列以兼容旧配置。
- `crates/dae-qt/src/preview.rs`：将 `open_scope` / `preload_scope` 的 `CancellationToken` 透传至 `snapshot_cached` → `snapshot_body` → `run_wlx_preview`，新增 `extensionPreviewKind` / `extensionPreviewText` / `extensionPreviewProvider` / `extensionPreviewTruncated` 属性与信号。
- `crates/dae-qt/src/search_model.rs`：新增空值角色 `SEARCH_CUSTOM_VALUES = 0x021F`，与 `FileListRowDelegate.qml` 共享统一契约。
- `WFX`（外部 VFS）结论：**暂缓运行时加载**；后续如满足重开条件，直接复用阶段二 `--vfs-worker` NDJSON stdio RPC 与 `ext+<id>://` 命名空间。

### 9.2 统一命令注册中心

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/commands.rs` | 312 | `CommandDescriptor` 权威目录，覆盖全部 69 个可配置快捷键与 `CommandPalette` / 工具栏溢出别名及作用域声明 |
| `crates/dae-qt/src/command_registry.rs` | 124 | `CommandRegistry` QML 单例（`allCommandsJson`、`paletteCommandsJson`、`resolveId`、`shortcutIdFor`） |
| `qml/ShellCommandManager.qml` | 517 | 统一命令执行与作用域校验中心（使用 `qsTranslate("ShellWindow", ...)`，0 `qsTr(`） |

接入减重：
- `qml/CommandPalette.qml`：移除硬编码的 `navigationCommands()` / `fileCommands()` / `viewCommands()`，改为消费 `CommandRegistry.paletteCommandsJson(...)`（1,302 → **1,154 行**，−11.4%）。
- `qml/ShellActionRouter.qml`：`runPaletteCommand` 与 `runMoreAction` 常规分支收口至 `commandManager.execute(id)`（1,689 → **1,487 行**，−12.0%）。
- `qml/ShellShortcuts.qml`：全部已注册命令的 `onActivated` 统一转发至 `shortcuts.run("<canonical-id>")`（399 → **380 行**）。
- `qml/ShellWindow.qml`：实例化 `ShellCommandManager` 并注入 `ShellActionRouter` 与 `ShellShortcuts`。

### 9.3 次级大文件拆分结果

所有新建 QML 组件均启用 `pragma ComponentBehavior: Bound`、注册至 `apps/dae/build.rs` `QML_FILES`，并严格保持 `0 qsTr(`（沿用原上下文 `qsTranslate("FileList", ...)` / `qsTranslate("Inspector", ...)` / `qsTranslate("ShellWindow", ...)`）：

| 原文件 | 拆分前 | 拆分后主入口 | 降幅 | 子模块构成 |
| --- | ---: | ---: | ---: | --- |
| `qml/FileList.qml` | 4,290 行 | 2,722 行 | −36.6% | `FileListRowDelegate.qml` (957，含 WDX 动态自定义列单元格)、`FileListDragController.qml` (336)、`FileListMarquee.qml` (164)、`FileListInstantFilter.qml` (151)；联动更新 `FileListHeader.qml` 与 `DisplayMenu.qml` 暴露 WDX 列 |
| `qml/Inspector.qml` | 3,973 行 | 1,469 行 | −63.0% | `InspectorMetaRow.qml` (97)、`InspectorTagFlow.qml` (78)、`InspectorImageWell.qml` (236)、`InspectorOfficeWell.qml` (196)、`InspectorStructuredWell.qml` (560)、`InspectorTextWell.qml` (637，含 WLX 预览面板与 Markdown 提供方角标)、`InspectorContainerWell.qml` (346)、`InspectorDetailsSection.qml` (445)、`InspectorNativeStage.qml` (231) |

### 9.4 验证结果

- `cargo test -p dae-core --lib`：**729 passed / 0 failed / 38 ignored**（耗时 2.35s；含新增 `extensions` 7 项、`commands` 4 项、`settings` 1 项与 `scheduler` 8 项；仅保留 `search_index.rs:129` 既有 1 条测试警告）。
- `cargo test -p dae-qt --lib`：**322 passed / 0 failed / 11 ignored**（耗时 3.13s；含新增 `extensions`、`command_registry` 与 `model::tests::custom_values_json_defaults_empty_and_encodes_populated_cells`；`dae-qt` 零编译警告，`dae-core` 保留既有 10 条警告）。
- `cargo check -p dae-app`：exit 0，编译通过（耗时 4.70s）。
- `node scripts/lint-qml.mjs`：exit 0，零 `qmllint` 错误与警告。
- `node scripts/a11y-audit.mjs --baseline`：exit 0，`0 known`，无新增无障碍负债。
- 新增 14 个 QML 文件 `qsTr(` 扫描：**0 命中**。

---

## §8 阶段三落地记录

已于 2026-12-29 完成统一异步任务调度器（`dae_core::scheduler`）、基于观察者纪元（`watch_epoch`）的共享目录快照缓存（`dae_core::fs::directory_cache`）与跨平台/远端共享观察者复用，并同步接入 `dae-qt` 与 C++ 缩略图/文档线程池。

### 8.1 模块清单

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/scheduler.rs` | 133 | 顶层入口；暴露 `TaskScheduler`、全局单例 `scheduler::global()`、异步/阻塞许可获取、外部线程池指标钩子与目录缩略图取消入口 |
| `crates/dae-core/src/scheduler/limiter.rs` | 483 | `Priority`（`High` / `Normal` / `Low` / `Background`）、`TaskLane`（10 车道）、`SchedulerConfig` 与支持异步/阻塞双等待者、严格许可守恒与精确取消计数的 `PriorityLimiter` |
| `crates/dae-core/src/scheduler/scope.rs` | 90 | 层级化取消作用域 `TaskScope`（`reset` / `reset_under` / `cancel` / `Drop` 自动取消并唤醒阻塞等待者） |
| `crates/dae-core/src/scheduler/thumbnails.rs` | 187 | `ThumbnailCancelRegistry`；无锁快路径纪元比对、64 项环形淘汰，支持本地、递归平铺、`smb://` 与 `archive:` URL 目录取消 |
| `crates/dae-core/src/scheduler/tests.rs` | 335 | 覆盖车道并发上限、优先级出队、异步/阻塞取消跳过与精确计数、`TaskScope` 级联与 Drop、丢弃 Future 许可守恒、缩略图取消与外部线程池指标的单元测试 |
| `crates/dae-core/src/fs/directory_cache.rs` | 617 | `DirectoryCache` 与 RAII `WatchGuard`；以 `watch_epoch` 与活跃观察者引用计数保证一致性，内置 LRU 容量控制与本地/远端/压缩包路径归一化及前缀失效 |
| `crates/dae-core/src/fs/entry_codec.rs` | 264 | 新增 `ListingRow::from_entry_with_base` 与 `ListingRow::apply_metadata`，供快照缓存构建与懒元数据合入复用 |
| `crates/dae-core/src/fs/watch.rs` | 1,041 | 新增远端共享轮询代理 `SharedPollBroker`（`Condvar::wait_timeout` 支持末位退出即刻停止）与非 Linux `SharedNotifyBroker`，`DirectoryWatcher` 绑定 RAII `WatchGuard` 且所有句柄/守卫均在锁外释放 |
| `crates/dae-core/src/fs/local/linux_watch.rs` | 630 | 回调刷盘前调用 `directory_cache::global().note_change(&path)`；顺带修复 `LocalWatchSubscription::drop` 与 `DirectoryBroker::subscribe` 持有 `self.state` 调用 `notify` 的 AB-BA 死锁 |
| `crates/dae-core/src/fs/listing.rs` | 1,668 | 新增 `ListingCachePolicy`（`ReuseIfFresh` / `BypassAndRefresh`）、`deliver_cached_snapshot`、`CachingBatchTarget` 与 `open_*_with_policy`，本地/远端流式列表均接入共享缓存 |
| `crates/dae-qt/src/runtime.rs` | 86 | 新增 `spawn_in_lane`，统一经 `scheduler::global().acquire` 获取许可并将 `PreviewPreload` 隔离至独立 `dae-preload` 运行时 |

其余跨层联动：
- `crates/dae-core/src/fs/tags.rs`：新增 `tags_for_cancellable`（每 64 项检查 `CancellationToken`）。
- `crates/dae-core/src/fs/directory_size.rs`：`start_directory_size_calculation` 接入 `DirectorySize` 车道并在取消时调用 `notify_cancellation()`；新增 `measure_directory_cancellable`。
- `crates/dae-core/src/fs/file_index/feeder.rs`：`crawl()` 获取 `FileIndex` 后台许可，进入常驻 `watch_loop` 前释放。
- `crates/dae-core/src/fs/archive_view.rs` 与 `crates/dae-core/src/fs/service.rs`：压缩包 `invalidate_cache` 调用 `invalidate_prefix("archive:<path>!")`；非本地 `create_entry`、`rename_entry`、`rename_entries_batch`、`copy_entries`、`move_entries`、`delete_entries`、`duplicate_entries`、`update_file_properties` 成功后立即失效对应目录缓存。
- `crates/dae-qt/src/model.rs` 与 `model/{listing_ops,git_ops,tags}.rs`：引入 `nav_scope` / `tag_scope`（切目录重置 `nav_scope` 并级联取消 Git、Tags、LinkCheck 与无其他观察者的旧目录缩略图；标签编辑仅重置 `tag_scope`）；常规刷新使用 `BypassAndRefresh`，导航/多标签使用 `ReuseIfFresh`。
- `crates/dae-qt/src/preview.rs`：以 `open_scope` / `preload_scope` / `doc_scope` 替代裸 `AtomicU64` 纪元，接入 `Preview`（交互 `High` / 文档转换 `Normal`）与 `PreviewPreload`（`Low`）。
- `crates/dae-qt/src/workspace.rs` 与 `workspace/actions.rs`：以 `size_scope` + `size_scan_generation` + `size_scanning` 替代裸 `Option<Arc<AtomicBool>>`，接入 `DirectorySize` 车道并杜绝取消后误覆盖状态栏。
- `crates/dae-qt/src/icons.rs` 与 `crates/dae-qt/cpp/image_provider.cpp`：通过 6 个 `#[cxx::bridge]` 函数动态读取车道配额、提交缩略图纪元、跳过已切走目录的排队缩略图（全尺寸 `preview=1` 优先级 `10` 且不随目录取消），并以配对的 `record_external_start` / `record_external_cancelled` / `record_external_finish` 精确统计活跃/完成/取消指标。

### 8.2 统一调度车道矩阵（`SchedulerConfig::default()`）

| 车道（`TaskLane`） | 默认并发上限 | 典型优先级 | 执行载体 | 取消机制 |
| --- | ---: | --- | --- | --- |
| `ThumbnailImage` (0) | `6` | 普通 `0` / 预览 `10` | C++ `QThreadPool` | `ThumbnailCancelRegistry` 纪元快检 |
| `ThumbnailSystem` (1) | Windows `2` / Linux & macOS `8` | 普通 `0` / 预览 `10` | C++ `QThreadPool` | `ThumbnailCancelRegistry` 纪元快检 |
| `Document` (2) | `4` | — | C++ `QThreadPool` | `QQuickImageResponse::cancel` |
| `Preview` (3) | `2` | `High`（打开）/ `Normal`（转换） | `dae-io` | `open_scope` / `doc_scope` |
| `PreviewPreload` (4) | `1` | `Low` | `dae-preload` 隔离池 | `preload_scope` |
| `Git` (5) | `cpus.clamp(2, 4)` | `Normal` | `dae-io` | `nav_scope` 子令牌 |
| `Tags` (6) | `2` | `Normal`（可见）/ `Low`（全量） | `dae-io` + `spawn_blocking` | `tag_scope`（挂于 `nav_scope`） |
| `DirectorySize` (7) | `2` | `Low` | `dae-io` / 独立线程 | `size_scope` / 操作表取消并唤醒 |
| `FileIndex` (8) | `1` | `Background` | 后台爬虫线程 | 爬虫完成即释放许可 |
| `LinkCheck` (9) | `2` | `Low` | `dae-io` + `spawn_blocking` | `nav_scope` 子令牌 |

### 8.3 共享目录缓存不变量与观察者复用

- **一致性协议**：仅当目录存在活跃 `WatchGuard`（`active_watchers > 0`）且读前记录的 `watch_epoch` 未被修改时才允许写入或命中缓存；任一 OS 通知、远端轮询变更、压缩包/远端写操作失效或最后一个观察者释放都会立即丢弃快照并推进纪元。
- **内存上限**：最多 `32` 个目录、单目录上限 `50,000` 条、全局总行数上限 `150,000` 条；超限按 LRU 清理快照（保留仍在被观察目录的元信息与纪元）。
- **观察者复用**：Linux 沿用 `DirectoryBroker`（已修复 `unwatch`/`watch` 持有 `state` 锁导致的 AB-BA 死锁）；Windows/macOS 由 `SharedNotifyBroker` 共享单目录 `RecommendedWatcher`；远端/压缩包由 `SharedPollBroker` 共享单个轮询线程，末位观察者退出即经 `Condvar` 立即终止。
- **死锁回归验证**：针对 `watched_local_listing_reuses_cache_bypass_refreshes_and_invalidates_on_change` 连续 5 次重复压测及 `linux_watch::tests`（9/9）均稳定通过。

### 8.4 验证结果

- `cargo test -p dae-core --lib`：719 passed / 0 failed / 38 ignored（耗时 2.34s；新增调度器、共享目录缓存、共享轮询代理、本地/远端缓存复用及外部线程池指标单测；仅保留 `search_index.rs:129` 既有 1 条测试警告）。
- `cargo test -p dae-qt --lib`：319 passed / 0 failed / 11 ignored（耗时 3.15s；`dae-qt` 零编译警告，`dae-core` 保留既有 10 条警告）。
- `cargo check -p dae-app`：通过（含 C++ `cxx` 桥接与 QML AOT）。
- `node scripts/lint-qml.mjs`：exit 0，零 `qmllint` 错误与警告。
- `node scripts/a11y-audit.mjs --baseline`：exit 0，`0 known`，无新增无障碍负债。

---

## §9 阶段四落地记录

已于 2026-12-29 完成 WLX/WDX 扩展契约与 WFX 评估、统一命令注册中心，以及 `FileList.qml` / `Inspector.qml` 次级大文件拆解，全部门禁零回归通过。

### 9.1 扩展边界（WLX 预览器 / WDX 自定义列 + WFX 评估）

完整契约与 WFX 评估见 [`docs/decisions/extensions-contract.md`](decisions/extensions-contract.md)：

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/extensions.rs` | 30 | 顶层入口；重导出清单、WLX/WDX 契约与全局注册表 |
| `crates/dae-core/src/extensions/manifest.rs` | 476 | `extension.toml`（`apiVersion = 1`）解析、slug/命令路径防逃逸校验、平台过滤与发现 |
| `crates/dae-core/src/extensions/wlx.rs` | 479 | `PreviewExtension`、`ExternalPreviewer`（禁 shell、超时/取消立即 kill 并防孙进程管道挂起）、`sanitize_preview_html` |
| `crates/dae-core/src/extensions/wdx.rs` | 372 | `MetadataColumnExtension`、`ExternalColumnProvider`（`batch_json` / `per_file_stdout`）、`ColumnValueCache`（8,192 上限） |
| `crates/dae-core/src/extensions/registry.rs` | 334 | `ExtensionRegistry`（覆盖/兜底两级优先级调度、按修订号缓存查表与失效） |
| `crates/dae-core/src/extensions/tests.rs` | 396 | 清单校验、优先级调度、HTML 清洗、子进程截断/取消/超时及 WDX 批量/单文件/缓存单元测试 |
| `crates/dae-qt/src/extensions.rs` | 95 | `Extensions` QML 单例（`extensionsJson`、`columnsJson`、`revision`、`reload`、`extensionsDir`） |
| `crates/dae-qt/src/model/extensions_ops.rs` | 150 | `DirectoryListModel` 可见范围异步 WDX 列加载（`TaskLane::Extension`、`ROLE_CUSTOM_VALUES = 0x0120`） |

配套联动：
- `crates/dae-core/src/scheduler/limiter.rs`：新增 `TaskLane::Extension = 10`（`TaskLane::COUNT = 11`，默认并发上限 `2`）。
- `crates/dae-core/src/settings.rs`：`sanitize_columns` 在保留 5 个内置列规范顺序后支持追加最多 16 个合法 `ext:<ext_id>.<col_id>` 自定义列 ID；`sanitize_column_widths` 保持仅管理内置 5 列以兼容旧配置。
- `crates/dae-qt/src/preview.rs`：将 `open_scope` / `preload_scope` 的 `CancellationToken` 透传至 `snapshot_cached` → `snapshot_body` → `run_wlx_preview`，新增 `extensionPreviewKind` / `extensionPreviewText` / `extensionPreviewProvider` / `extensionPreviewTruncated` 属性与信号。
- `crates/dae-qt/src/search_model.rs`：新增空值角色 `SEARCH_CUSTOM_VALUES = 0x021F`，与 `FileListRowDelegate.qml` 共享统一契约。
- `WFX`（外部 VFS）结论：**暂缓运行时加载**；后续如满足重开条件，直接复用阶段二 `--vfs-worker` NDJSON stdio RPC 与 `ext+<id>://` 命名空间。

### 9.2 统一命令注册中心

| 文件 | 行数 | 职责 |
| --- | ---: | --- |
| `crates/dae-core/src/commands.rs` | 312 | `CommandDescriptor` 权威目录，覆盖全部 69 个可配置快捷键与 `CommandPalette` / 工具栏溢出别名及作用域声明 |
| `crates/dae-qt/src/command_registry.rs` | 124 | `CommandRegistry` QML 单例（`allCommandsJson`、`paletteCommandsJson`、`resolveId`、`shortcutIdFor`） |
| `qml/ShellCommandManager.qml` | 517 | 统一命令执行与作用域校验中心（使用 `qsTranslate("ShellWindow", ...)`，0 `qsTr(`） |

接入减重：
- `qml/CommandPalette.qml`：移除硬编码的 `navigationCommands()` / `fileCommands()` / `viewCommands()`，改为消费 `CommandRegistry.paletteCommandsJson(...)`（1,302 → **1,154 行**，−11.4%）。
- `qml/ShellActionRouter.qml`：`runPaletteCommand` 与 `runMoreAction` 常规分支收口至 `commandManager.execute(id)`（1,689 → **1,487 行**，−12.0%）。
- `qml/ShellShortcuts.qml`：全部已注册命令的 `onActivated` 统一转发至 `shortcuts.run("<canonical-id>")`（399 → **380 行**）。
- `qml/ShellWindow.qml`：实例化 `ShellCommandManager` 并注入 `ShellActionRouter` 与 `ShellShortcuts`。

### 9.3 次级大文件拆分结果

所有新建 QML 组件均启用 `pragma ComponentBehavior: Bound`、注册至 `apps/dae/build.rs` `QML_FILES`，并严格保持 `0 qsTr(`（沿用原上下文 `qsTranslate("FileList", ...)` / `qsTranslate("Inspector", ...)` / `qsTranslate("ShellWindow", ...)`）：

| 原文件 | 拆分前 | 拆分后主入口 | 降幅 | 子模块构成 |
| --- | ---: | ---: | ---: | --- |
| `qml/FileList.qml` | 4,290 行 | 2,722 行 | −36.6% | `FileListRowDelegate.qml` (957，含 WDX 动态自定义列单元格)、`FileListDragController.qml` (336)、`FileListMarquee.qml` (164)、`FileListInstantFilter.qml` (151)；联动更新 `FileListHeader.qml` 与 `DisplayMenu.qml` 暴露 WDX 列 |
| `qml/Inspector.qml` | 3,973 行 | 1,469 行 | −63.0% | `InspectorMetaRow.qml` (97)、`InspectorTagFlow.qml` (78)、`InspectorImageWell.qml` (236)、`InspectorOfficeWell.qml` (196)、`InspectorStructuredWell.qml` (560)、`InspectorTextWell.qml` (637，含 WLX 预览面板与 Markdown 提供方角标)、`InspectorContainerWell.qml` (346)、`InspectorDetailsSection.qml` (445)、`InspectorNativeStage.qml` (231) |

### 9.4 验证结果

- `cargo test -p dae-core --lib`：**729 passed / 0 failed / 38 ignored**（耗时 2.35s；含新增 `extensions` 7 项、`commands` 4 项、`settings` 1 项与 `scheduler` 8 项；仅保留 `search_index.rs:129` 既有 1 条测试警告）。
- `cargo test -p dae-qt --lib`：**322 passed / 0 failed / 11 ignored**（耗时 3.13s；含新增 `extensions`、`command_registry` 与 `model::tests::custom_values_json_defaults_empty_and_encodes_populated_cells`；`dae-qt` 零编译警告，`dae-core` 保留既有 10 条警告）。
- `cargo check -p dae-app`：exit 0，编译通过（耗时 4.70s）。
- `node scripts/lint-qml.mjs`：exit 0，零 `qmllint` 错误与警告。
- `node scripts/a11y-audit.mjs --baseline`：exit 0，`0 known`，无新增无障碍负债。
- 新增 14 个 QML 文件 `qsTr(` 扫描：**0 命中**。
