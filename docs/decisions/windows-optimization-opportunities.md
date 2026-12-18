# Windows 平台专项优化机会清单（性能、文件系统与 Shell 生态）

> **日期：2026-12-07 · 基线：`17e650c`（`apps/dae` + `crates/dae-core` + `crates/dae-qt` + `qml/` + `Package.appxmanifest`） · 状态：P0–P3 已实施（2026-12-08，`774be92`/`7b3513d`/`d85ac2c`/`7110021`）；功能/安全项复核见 §6（2026-12-18）**
> 本文延续 [`windows-performance-opportunities.md`](windows-performance-opportunities.md)（2026-12-02，`af49438` 基线）的调研成果，基于当前 `main` 代码走查，梳理 Windows 端在**索引与回收站性能短板、Cloud Files 按需文件安全边界、Windows Shell / Win11 生态集成、系统监听与工程分发**方面仍可开展的专项优化机会。
>
> 与 [`windows-performance-opportunities.md`](windows-performance-opportunities.md)、[`completion-io.md`](completion-io.md)、[`windows-directory-enumeration.md`](windows-directory-enumeration.md)、[`search-index.md`](search-index.md)、[`permission-failures.md`](permission-failures.md)、[`../product-audit-and-roadmap.md`](../product-audit-and-roadmap.md) 保持分工一致：已落地基线和已实测否决项不再重复投入，下文每一项均列明当前代码位置、具体根因、改造思路与验收标准。

---

## 0. 基线对齐与规划总览

### 0.1 已落地的 Windows 基线（不重复改造）

- **启动、内存分配与渲染**：
  - `apps/dae/src/main.rs` 安装全局 `mimalloc::MiMalloc` 分配器，固定 `QSG_RHI_BACKEND=d3d11`，并在启动期通过 `warm_font_database` 后台线程预热字体库；
  - `crates/dae-qt/src/material.rs` 与 `crates/dae-qt/cpp/window.h` 根据系统 Build 号与透明设置启用 DWM `Mica` / `Acrylic` / `MicaAlt`、Win11 圆角（`DWMWA_WINDOW_CORNER_PREFERENCE`），并在 `WM_NCHITTEST` 处理 `HTCAPTION` / `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE` 以支持 Win11 Snap Layouts；
  - `crates/dae-qt/src/window.rs` 通过 COM `ITaskbarList3` 向任务栏图标同步传输进度。
- **文件系统与底层 I/O**：
  - 目录枚举主力路径（`crates/dae-core/src/fs/local/windows_directory.rs`、`windows_find.rs`）已直接采用 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)`；
  - `crates/dae-core/src/fs/local/operations.rs` 已接入 `CopyFile2` + `COPY_FILE_RESUME_FROM_PAUSE`、ReFS `FSCTL_DUPLICATE_EXTENTS_TO_FILE` 块克隆及 `SetFileInformationByHandle(FileDispositionInfoEx)` POSIX 语义删除；
  - `crates/dae-core/src/fs/local/properties.rs` 已合单遍属性读写；`crates/dae-core/src/fs/hashing.rs` 已对哈希读取启用 `FILE_FLAG_SEQUENTIAL_SCAN`；
  - `crates/dae-core/src/fs/tags.rs` 已支持 128 位 ReFS `FILE_ID_INFO` 与无写盘的 `FILE_NAMED_STREAMS` 卷能力探测；
  - `crates/dae-core/src/fs/occupancy.rs` 使用 Restart Manager + `NtQueryInformationFile(FileProcessIdsUsingFileInformation)` 做占用排查；
  - 图标与缩略图链路（`crates/dae-core/src/fs/windows_image.rs`、`crates/dae-qt/cpp/image_provider.cpp`）已改用裸 RGBA8 传递与普通文件夹共享缓存；构建链路已接通 `clang-cl` PGO。

### 0.2 已实测否决的方向（勿再回头）

根据 [`completion-io.md`](completion-io.md) 与 [`windows-performance-opportunities.md`](windows-performance-opportunities.md) 中的真机实测结果，以下方向**不再建议**：

| 已否决方案 | 否决依据 |
|---|---|
| 常规文件 I/O 迁移到 IOCP（`compio`） | Win32 目录枚举无异步形态，小文件 `open`/`metadata` 回退阻塞池反而慢 12.6 倍，复制吞吐输给 `CopyFileExW` |
| 大文件复制开启 `COPY_FILE_NO_BUFFERING` | 256 MiB 跨盘（`K:` ReFS → `C:` NTFS）实测比默认缓冲慢约 30%–47% |
| Windows 内容搜索开启 `MmapChoice::auto()` | 实测比 `MmapChoice::never()` 慢 +45.8% / +104.7% |
| 用 `ReadDirectoryChangesExW` 做目录局部增量补丁 | 触发全量重载仅 ~15 ms，增量补丁收益低，且 ReFS 不支持该接口 |

### 0.3 专项优化总览表

| 优先级 | 优化项 | 主要涉及模块 | 现状痛点 / 缺陷 | 核心优化方向 | 验收门槛 |
|---:|---|---|---|---|---|
| **P0** | USN 非提权首搜回退修复、Cursor 持久化与 ReFS 混合索引 | `crates/dae-core/src/fs/file_index/{mod.rs,usn.rs}` | 非管理员首搜不启动 feeder；`journal_id`/`start_usn` 仅在内存，重启重扫整盘（`C:` 实测 78.1 s）；ReFS 整卷退回全盘递归监视 | 修补 `ensure_windows` 回退缺口；持久化 USN Cursor 实现启动增量追平；ReFS 采用 `FindEntries` 初扫 + `FSCTL_READ_USN_JOURNAL` 增量监听 | 非提权首搜即可建索引；热重启秒级增量追平；ReFS 增量更新零全盘监听开销 |
| **P0** | 回收站还原 / 清除 / 撤销脱离慢速 COM 枚举并批量送删 | `crates/dae-core/src/fs/trash_view.rs`、`trash_view/recycle_bin.rs`、`undo.rs`、`service.rs` | 视图扫描已直读 `$I`/`$R`（0.84 s），但清空/还原/永久删除与 `Ctrl+Z` 撤销仍调 `trash::os_limited::list()`（17,900 项耗时 ~32 s）；批量删除逐个调用 `trash::delete` | 操作直接基于 `$I`/`$R` 元信息或定点 Shell Item 恢复/删除；`recycle_bin.rs` 换用 `FindEntries`；移入回收站合并为单次 `IFileOperation` 事务 | 万级回收站中执行单条/批量还原、清空或 `Ctrl+Z` 撤销响应降至百毫秒级 |
| **P0** | Cloud Files 按需文件防误下载与完整 Win32 属性识别 | `crates/dae-core/src/fs/local/windows_directory.rs`、`crates/dae-qt/cpp/image_provider.cpp`、`crates/dae-core/src/fs/windows_image.rs`、`crates/dae-qt/src/model.rs` | `QImageReader(path)` 直接打开文件读像素，浏览 OneDrive 占位符图片会触发后台自动下载；目录枚举仅取 4 个基础属性；Symlink 同步 `stat` 拖慢插行 | 枚举透传 `OFFLINE`/`RECALL_*`/`PINNED`/`UNPINNED`/`SYSTEM`/`SPARSE`/`COMPRESSED`；脱机占位符禁直读原文件、缩略图传 `SIIGBF_INCACHEONLY`；`broken_link` 异步化 | 滚动浏览大量纯联机 OneDrive 图片时网络下载量为 0；云状态徽标与系统文件夹图标准确 |
| **P1** | 右键外部菜单补齐多级子菜单与传统扩展 | `crates/dae-core/src/fs/shell_commands/windows.rs` | 主动丢弃 `ECF_HASSUBCOMMANDS` / `ECF_ISDROPDOWN`；忽略传统 `IContextMenu` 与文件夹空白处菜单；`install_roots` 静态缓存且 manifest 不兼容 UTF-16LE | 实现 `IExplorerCommand::EnumSubCommands()` 递归展开；补充可隔离执行的 `IContextMenu` 桥接与 `Directory\Background`；兼容 UTF-16LE manifest | NanaZip/WinRAR/Git 等 Win11 多级菜单可完整展开点击；经典右键工具可按需显示 |
| **P1** | 原生分享异步化与目录支持、`SHOpenFolderAndSelectItems` 定位 | `crates/dae-qt/src/share.rs`、`platform.rs`、`crates/dae-core/src/fs/drives.rs` | Share 用 `spawn().join()` 同步阻塞且只支持文件；`reveal_path` 每次起新 `explorer.exe` 不支持多选复用；“以前的版本”依赖 `rundll32` | Share 改为异步并按目录走 `StorageFolder::GetFolderFromPathAsync`；`reveal_path` 改调用 `SHOpenFolderAndSelectItems` | UI 无阻塞可分享文件夹；多选在资源管理器中定位时复用到同一窗口并全部高亮 |
| **P1** | OLE 拖放增强（虚拟文件延迟渲染与原生拖拽预览） | `crates/dae-qt/cpp/drag.cpp`、`crates/dae-core/src/fs/clipboard.rs` | 拖出仅靠 `QMimeData::setUrls`（`CF_HDROP`），无法把压缩包内/SFTP/WebDAV 文件拖给桌面或第三方软件 | 补齐 `CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` 虚拟文件流式提取与 `IDragSourceHelper` | 可从压缩包或远程目录直接拖出文件到桌面/Explorer/编辑器 |
| **P2** | 合并 3 个常驻系统监听线程至主窗口 Win32 消息循环 | `crates/dae-qt/src/system_watch.rs`、`crates/dae-qt/cpp/window.h` | 为强调色、主题和卷插拔常驻 3 条 OS 线程（含 1 个隐藏 `HWND` 与独立 `GetMessageW` 泵） | 将 `WM_DEVICECHANGE`、`WM_SETTINGCHANGE`、`WM_DWMCOLORIZATIONCOLORCHANGED` 收编进 `window.h` 现有 `NativeFilter` | 减少 3 个常驻线程与 1 个隐藏窗口，主题/盘符切换实时响应无退化 |
| **P2** | 零进程 WSL 注册表枚举与驱动器/Dev Drive 完整识别 | `crates/dae-core/src/fs/sidebar.rs` | 每次刷新通过 `wsl.exe --list --quiet` 起子进程且路径用旧前缀 `\\wsl$\`；`sysinfo::Disks` 过滤 `total_space() > 0` 掩盖断连映射盘与锁定 BitLocker | 读取 `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 枚举 WSL 并切至 `\\wsl.localhost\`；补全 `DRIVE_REMOTE`、`SUBST`、锁定 BitLocker、Dev Drive 与目录挂载卷标识 | 展开侧栏 WSL 零子进程开销；断连盘符、锁定盘与 Dev Drive 均有明确条目与状态提示 |
| **P2** | Windows Search 索引能力下推与并行遍历降锁 | `crates/dae-core/src/fs/search_index.rs`、`search_query.rs`、`local/search.rs` | 仅取 `System.ItemUrl` 后回到业务层筛选，未下推结构化谓词与内容全文检索；`search_walk_windows` 命中时逐条争抢全局结果锁 | 已索引目录将时间/大小/扩展名与内容条件并入 `ISearchQueryHelper`，多取 `System.Size`/`DateModified`；遍历命中改线程本地缓冲汇总 | 已索引大目录的语法与内容搜索耗时显著下降，高命中词搜索 CPU 锁竞争降低 |
| **P3** | 内置终端一键集成、UAC 命名管道化、MSIX 清单与崩溃转储 | `crates/dae-core/src/pty.rs`、`fs/elevated.rs`、`Package.appxmanifest`、`scripts/pack-msix.ps1` | PowerShell `powershell.ps1` 需手改 `$PROFILE`；UAC 提权每 100 ms 轮询磁盘 `.progress.json`；MSIX 缺右键/关联清单且缺本地 Crash Dump | 设置项提供 `$PROFILE` 一键接入与 Git Bash/WSL Profile；提权通讯改 ACL 命名管道；补全 MSIX `FileExplorerContextMenus` 与 WER/Minidump 排障支持 | 提权零磁盘轮询、无临时文件泄露；MSIX 在 Explorer 右键可控打开；崩溃可留存 `.dmp` |

---

## 1. P0：确定性缺陷与明显性能短板

### 1.1 USN 全局索引：非提权首次搜索失效、Cursor 持久化与 ReFS 混合索引

- **代码现状**：
  1. **首次搜索回退逻辑漏洞**：`crates/dae-core/src/fs/file_index/mod.rs` 的 `ensure_windows` 在首次运行通过 `USN_CLAIMED.swap(true, ...)` 占锁后，若 `!usn::capable(store)`（绝大多数普通非管理员用户权限下打开卷句柄无权限，都会返回 `false`）便直接 `return;`，**跳过了 `spawn_feeder_if_uncovered(store, root)`**。这导致非管理员进程启动后的首次全局搜索无法触发 `feeder` 建库。
  2. **冷启动全量重扫**：`crates/dae-core/src/fs/file_index/usn.rs` 注释已写明，USN 的 `journal_id` 与 `start_usn` **仅保存于内存**，每次程序重启都必须重新对整块磁盘执行 `FSCTL_ENUM_USN_DATA`（[`windows-performance-opportunities.md`](windows-performance-opportunities.md) 记录本机 `C:` 788,664 个节点全扫耗时 **78.1 s**）。
  3. **ReFS 卷的错误处理过于粗糙**：实测在 ReFS 卷（如 `K:`）上 `FSCTL_ENUM_USN_DATA` 会返回 `ERROR_INVALID_FUNCTION`（`0x80070001`），但 `FSCTL_READ_USN_JOURNAL` 配合 V3 128 位记录可正常读取；当前 `usn.rs` 在枚举报错后直接放弃该卷并全权交由 `feeder.rs`（依赖 `notify` / `ReadDirectoryChangesW` 递归目录树监听，对大代码库/大卷开销极高）。
  4. **单次读取缓冲较小**：`usn.rs` 常量 `IO_BUFFER_BYTES` 为 `64 * 1024`（64 KiB），大卷初始建库阶段有不小的用户态/内核态往返次数。
- **优化方案**：
  1. 修复 `ensure_windows` 在 `!usn::capable(store)` 时立刻回落调用 `spawn_feeder_if_uncovered(store, root)`；
  2. 在索引库 `store.rs` 增加每卷元数据表，持久化 `(volume_serial_or_guid, journal_id, next_usn, indexed_at)`。启动时先用 `FSCTL_QUERY_USN_JOURNAL` 核对 `UsnJournalID` 是否一致且 `next_usn >= LowestValidUsn`：命中则直接从 `next_usn` 起调用 `FSCTL_READ_USN_JOURNAL` 增量追平重启期间变更，仅在日志重置或溢出时重扫；
  3. 对遇到 `ERROR_INVALID_FUNCTION` 的 ReFS 卷实行**混合策略**：首次采用共享并行的 `windows_find::FindEntries` 扫目录写入 SQLite（记录 128-bit `FileId`），之后依然挂接 `FSCTL_READ_USN_JOURNAL`（V3 记录）接收增量更新，避免整盘退回到脆弱的递归目录监听；
  4. 将全盘扫盘阶段缓冲区扩大至 512 KiB–1 MiB，并长远评估拆出轻量 Windows 计划任务 / 服务托管 USN 监听，让普通非提权主窗口直接查询本地索引。

### 1.2 回收站操作脱离慢速 `trash::os_limited::list()`，并合并批量删除事务

- **代码现状**：
  - `crates/dae-core/src/fs/trash_view/recycle_bin.rs` 已经证明：`trash::os_limited::list()` 走 Shell 属性逐项枚举 17,900 条记录实测耗时 **32 s**，而直接读取 `$Recycle.Bin\<SID>\$I*` / `$R*` 只需 **0.84 s**（17,945 项）。
  - 但该文件在写注释时权衡保留了还原与清除走 `trash` crate（理由是操作由用户触发）。然而实际调用链中：
    1. `crates/dae-core/src/fs/trash_view.rs` 的 `empty_trash`、`take_trash_items`（支撑 `restore_trash_entries` 和 `delete_trash_entries`）依然调用了 `trash::os_limited::list()`；
    2. `crates/dae-core/src/fs/undo.rs` 的 `undo_trash` 每次用户按 `Ctrl+Z` 撤销删除时，也都要先调用 `trash::os_limited::list()` 全量扫一遍回收站，再调 `trash::os_limited::restore_all`；
    3. `recycle_bin.rs` 自身扫描 `$Recycle.Bin` 目录用的仍是标准库 `fs::read_dir`，而非仓库已有的 `windows_find::FindEntries`；
    4. `crates/dae-core/src/fs/service.rs` 移入回收站时在 `for path in &paths` 循环中逐个调用 `trash::delete(path)`，大批量删除无法合并成单个 Shell 事务，每条都要支付一次初始化与操作开销；
    5. `undo.rs` 的 `same_trash_location` 在 Windows 上仅比较 `to_lowercase()`，缺少末尾反斜杠与 `\\?\` 前缀归一化；`trash_view.rs` 的 `restore_item` 在 Windows 上未处理原始父目录已不存在时的修复/回退策略。
- **优化方案**：
  - 彻底绕开 `trash::os_limited::list()`：回收站视图已知每个条目的 `$I<id>` / `$R<id>` 物理路径、原路径及删除时间，**还原**直接执行重命名移回（必要时递归 `create_dir_all` 重建缺失父目录，并提供重名冲突检测），**永久删除选中项 / 清空**直接用 `FileDispositionInfoEx` POSIX 删除成对 `$R` 与 `$I` 文件（带进度条回调）；
  - `undo_trash` 改为直扫或只按目标路径匹配的 `$I*` 文件（使用 `FindEntries` 读取），并统一规范化卷符、斜杠与 `\\?\` 前缀后再做路径比对；
  - `recycle_bin.rs` 内层枚举替换为 `windows_find::FindEntries`；
  - `service.rs` 的批量“移入回收站”在 Windows 上改用单次 COM `IFileOperation`（`FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE` + `DeleteItems` 传 `IShellItemArray`）一次性提交，兼顾撤销栈与批量吞吐。

### 1.3 Cloud Files (CfApi) 占位符防误下载与 Win32 文件属性 / Symlink 补全

- **代码现状**：
  1. **缩略图可能强行触发 OneDrive 在线下载（Hydration）**：`crates/dae-qt/cpp/image_provider.cpp` 在生成本地缩略图时，只要满足 `info.size() <= kMaxSourceBytes && qtImageReaderClaims(info)`，就会直接用 `QImageReader(path)` 打开文件读取原图字节再缩放。对于 Windows Cloud Files（OneDrive / iCloud Drive）的**“仅联机（Files On-Demand）”占位符**，目录项上报告的仍是云端原始文件大小，一旦用 `QImageReader` 打开读取，Windows 过滤驱动 `cldflt` 会立即阻断读操作并从云端拉取整文件到磁盘。此外，`crates/dae-core/src/fs/windows_image.rs` 在走 `IShellItemImageFactory` 提取缩略图时默认只传 `SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT`，未针对脱机占位符加 `SIIGBF_INCACHEONLY`。
  2. **Win32 文件属性大量留空**：`crates/dae-core/src/fs/local/windows_directory.rs` 从 `WIN32_FIND_DATAW` 中仅解析了 `FILE_ATTRIBUTE_DIRECTORY`、`FILE_ATTRIBUTE_REPARSE_POINT`（校验 `IO_REPARSE_TAG_NAME_SURROGATE`）、`FILE_ATTRIBUTE_HIDDEN`、`FILE_ATTRIBUTE_READONLY`，丢弃了系统在同一次内核调用中**免费返回**的以下属性：
     - 云占位与固定状态：`FILE_ATTRIBUTE_OFFLINE`、`FILE_ATTRIBUTE_RECALL_ON_OPEN`、`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`、`FILE_ATTRIBUTE_PINNED`、`FILE_ATTRIBUTE_UNPINNED`；
     - 系统与存储属性：`FILE_ATTRIBUTE_SYSTEM`、`FILE_ATTRIBUTE_SPARSE_FILE`、`FILE_ATTRIBUTE_COMPRESSED`。
  3. **自定义系统文件夹图标误命中通用缓存**：`crates/dae-qt/src/model.rs` 对 `!self.remote && is_dir && !row.read_only` 直接路由到共享通用文件夹图标缓存（`image://fileicon/folder`）。但 Windows 上不少依靠 `desktop.ini` 显示自定义图标的系统目录仅标记了 `FILE_ATTRIBUTE_SYSTEM` 而未设 `READONLY`，导致自定义图标失效。
  4. **Symlink/Junction 插行期同步 `stat`**：`crates/dae-qt/src/model.rs` 的 `from_listing` 对每个 `EntryKind::Symlink`（在 Windows 上包含 NTFS Junction 与目录符号链接等 name surrogate）同步调用 `link_is_broken`（即 `std::fs::metadata(path)`）。当目录包含大量链接或失效网络挂载点时，会在列表数据构建阶段触发多次额外的 `CreateFileW` 同步 I/O。
- **优化方案**：
  - 在 `ListingRow` / `DirectoryEntry` 中扩展轻量的 Windows 属性位掩码，零额外系统调用即可识别云同步状态（仅联机 / 本地可用 / 始终保留）、压缩与稀疏状态，并在 UI/检查器中呈现对应状态徽标；
  - 缩略图加载链路前移属性判断：凡携带 `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` 或 `FILE_ATTRIBUTE_OFFLINE` 的云占位文件，**跳过 `QImageReader` 直读原文件**，改由 `IShellItemImageFactory` 携带 `SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY`（或先读本机已缓存缩略图，无缓存则回退文件类型图标，不擅自唤醒云端下载）；
  - 目录共享图标快路径条件收紧为 `!row.read_only && !row.system`；
  - `broken_link` 改为先以 `false` 快速进模型，对可见区或本目录内的 `EntryKind::Symlink` 在后台异步批量核验后通过局部 `dataChanged` 刷新断链样式。

---

## 2. P1：Windows Shell 与 Win11 生态高频体验集成

### 2.1 右键外部菜单补齐二级子菜单、传统 `IContextMenu` 与空白处菜单

- **代码现状**：
  `crates/dae-core/src/fs/shell_commands/windows.rs` 当前通过读取 `HKLM\SOFTWARE\Classes\PackagedCom\Package` + 解析 `AppxManifest.xml` 加载 Win11 Packaged `IExplorerCommand`，再补充无扩展逻辑的静态 `HKCR\...\shell` 命令。存在以下明显缺口：
  - **主动丢弃子菜单**：对 `ECF_HASSUBCOMMANDS` 与 `ECF_ISDROPDOWN` 标志直接跳过，未调用 `IExplorerCommand::EnumSubCommands()`；静态命令扫描也排除了 `SubCommands`、`CommandStateHandler`、`ExplorerCommandHandler`、`AppliesTo` 与 `DelegateExecute`（导致 Win11 版 NanaZip、7-Zip、WinRAR、Git 等的核心折叠子菜单全无显示）；
  - **不支持传统 `IContextMenu` 处理程序**：`HKCR\*\shellex\ContextMenuHandlers` 等经典 COM 扩展被整体忽略（大量桌面端老工具尚未迁移至 Packaged `IExplorerCommand`）；
  - **不支持文件夹空白处菜单**：未枚举 `Directory\Background` 上下文；
  - **工程小坑**：`install_roots()` 使用 `LazyLock` 缓存启动时的 `sysinfo::Disks`（运行期新挂载的盘或移动介质上安装的包不会被发现）；`read_manifest()` 仅使用 `std::fs::read_to_string` 读取清单，未像 `crates/dae-core/src/fs/open_with.rs` 那样处理 UTF-16LE BOM 编码的 XML。
- **优化方案**：
  - 优先为 Packaged `IExplorerCommand` 接入 `EnumSubCommands()` 递归构建层级子菜单，并支持静态动词中的 `SubCommands` 键值引用；
  - 增加**可选启用 / STA 独立线程 + 异常防御**的 `IContextMenu` (`QueryContextMenu` + `InvokeCommand`) 桥接与 `Directory\Background` 支持，允许用户兼容传统桌面右键插件；
  - 统一复用 UTF-16LE BOM 兼容的 manifest 读取器，并随盘符变化刷新 `install_roots()` 缓存。

### 2.2 原生分享（Share UI）、在资源管理器中显示与卷“以前的版本”

- **代码现状**：
  - `crates/dae-qt/src/share.rs`：调用线程里通过 `std::thread::spawn(move || resolve_items(&paths)...).join()` **同步等待 WinRT 异步结果**，容易短暂卡死界面；且仅使用 `StorageFile::GetFileFromPathAsync`，当选中项中包含**文件夹**时直接解析失败；
  - `crates/dae-qt/src/platform.rs`：`reveal_path` 每次拉起新进程 `explorer.exe /select,<path>`，无法在一个资源管理器窗口中同时高亮多个选中文件，且容易重复弹出多个 Explorer 窗口；
  - `crates/dae-core/src/fs/drives.rs`：`previous_versions_native` 采用 `rundll32 shell32.dll,Control_RunDLL <mount_point>` 触发。
- **优化方案**：
  - Share 改为完全异步回调（WinRT STA 完成后再通知 Qt `ShowShareUIForWindow`），路径解析按 `is_dir()` 分流为 `StorageFolder::GetFolderFromPathAsync` 与 `StorageFile::GetFileFromPathAsync`；
  - `reveal_path`（含多选在 Explorer 中定位）改用原生 Shell API `SHOpenFolderAndSelectItems`（先将父目录与各选中子项转为 PIDL 列表再传入），直接复用已打开的 Explorer 窗口并一次多选高亮；
  - “以前的版本”评估直接通过 `ShellExecuteExW`（`lpVerb = "properties"` 配合页签参数或 `SHObjectProperties`）替代 `rundll32` 方式。

### 2.3 OLE 拖放增强（虚拟文件流式拖出与系统级拖拽预览）

- **代码现状**：
  - `crates/dae-qt/cpp/drag.cpp` 拖出时仅调用 Qt `QMimeData::setUrls(urls)` 导出 `CF_HDROP`。这意味着只能拖出本地已有真实路径的文件：在 dae 内打开 `.zip`/`.7z` 归档浏览、或浏览 SFTP/WebDAV 远程目录及未落地的文件时，用户无法将条目直接拖到桌面、Explorer、微信或编辑器中；
  - 剪贴板 `crates/dae-core/src/fs/clipboard.rs` 已支持本地 `CF_HDROP` 与 `Preferred DropEffect`，同样未承接外部应用（如 Outlook、压缩软件）提供的 `CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` 虚拟文件数据对象。
- **优化方案**：
  - 在 Windows 端按需构造原生 COM `IDataObject`，针对非本地文件系统路径暴露 `CFSTR_FILEDESCRIPTORW` 与按需拉取的 `IStream` / `CFSTR_FILECONTENTS`，在目标窗口真正松手读取时再从归档/VFS 解压或流式传输；同时接入 `IDragSourceHelper` 提供标准 Windows Shell 拖拽透明缩略图外观。

---

## 3. P2：系统监听瘦身、驱动器/WSL 完整度与 Windows Search 融合

### 3.1 合并 3 个常驻系统监听线程进主窗口 Win32 消息循环

- **代码现状**：
  `crates/dae-qt/src/system_watch.rs` 为了监听强调色变更、浅色/深色模式切换以及磁盘插拔，长期保活了 **3 条永久 OS 线程**：
  - `dae-accent-watch` 与 `dae-theme-watch`（阻塞在 `RegNotifyChangeKeyValue`）；
  - `dae-volume-watch`（专门创建一个隐藏顶层 `HWND` 并维持独立的 `GetMessageW` 循环以接收 `WM_DEVICECHANGE`）。
  与此同时，`crates/dae-qt/cpp/window.h` 已经在主窗口上安装并运行了 `NativeFilter`。
- **优化方案**：
  Windows 会向所有顶层窗口直接投递 `WM_DEVICECHANGE`（含 `DBT_DEVTYP_VOLUME`）、`WM_SETTINGCHANGE`（`"ImmersiveColorSet"`）以及 `WM_DWMCOLORIZATIONCOLORCHANGED`。将这三类事件直接并入 `window.h` 现有的 `NativeFilter`（仅在无窗口 headless 场景下回退旧模式），即可直接省去这 3 个常驻后台线程与多余的隐藏窗口资源。

### 3.2 WSL 零进程枚举与 `list_disks_sync` 驱动器类型补全

- **代码现状**：
  - **WSL 查询**：`crates/dae-core/src/fs/sidebar.rs` 的 `list_wsl_distros_windows` 每次执行都调用 `Command::new("wsl.exe").args(["--list", "--quiet"])` 起子进程（`crates/dae-core/src/fs/prefetch.rs` 为此专门注释解释不敢在启动预取 WSL，避免拖慢冷启动），这不仅带来可观的进程拉起延迟与 `WslService` 唤醒副作用，而且硬编码映射路径为旧风格 `\\wsl$\{name}`；
  - **驱动器探测**：`list_disks_sync` 基于 `sysinfo::Disks` 并过滤 `disk.total_space() > 0 && is_visible_file_system`，导致：
    1. 已配置但暂时断连的网络映射盘符（`DRIVE_REMOTE` 在未重连前容量为 0）与**未解锁的 BitLocker 卷**直接从侧栏“消失”；
    2. 缺少对 `SUBST` 虚拟盘（`QueryDosDeviceW` 可区分物理盘与 `\??\` 目录映射）、Windows 11 **Dev Drive**（ReFS 标识）、以及仅挂载到文件夹、没有盘符的卷（`FindFirstVolumeW` + `GetVolumePathNamesForVolumeNameW`）的精细识别与图标/角标标注。
- **优化方案**：
  - 改由直接读取注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 枚举全部已安装 WSL 发行版（零子进程、微秒级），优先生成 `\\wsl.localhost\{name}` 路径（兼容旧版回退 `\\wsl$\`）；
  - 在 `sysinfo::Disks` 之外结合 Win32 `GetLogicalDrives` / `GetDriveTypeW` / `QueryDosDeviceW` / `WNetGetConnectionW` 补全断连网络盘与未解锁加密卷的占位入口（点击时引导解锁或重连），并标注 Dev Drive / `SUBST` 属性。

### 3.3 Windows Search (`Search.CollatorDSO`) 下推与并行遍历降锁

- **代码现状**：
  - `crates/dae-core/src/fs/search_index.rs` 目前对已纳入 Windows Search 的位置主要通过 `ISearchQueryHelper` 取回 `System.ItemUrl` 候选列表，未充分利用 `crates/dae-core/src/fs/search_query.rs` 已解析出的结构化 AST（`ext:`、`size:`、`dm:`、`-`、引号短语等），也没有调用系统索引的全文内容搜索能力；
  - `crates/dae-core/src/fs/local/search.rs` 的 `search_walk_windows` 自建了基于 `Mutex` + `Condvar` 的多线程并行队列，但在每命中一个条目（上限 `MAX_SEARCH_CANDIDATES = 1000`）时都会直接抢占全局 `shared.entries` 互斥锁。
- **优化方案**：
  - 若请求目录处于 Windows Search 索引作用域内，在 `Search.CollatorDSO` 查询中下推扩展名、大小区间、修改时间过滤，并同步取回 `System.Size`、`System.DateModified` 等列，减少二次 `stat`；同时提供在当前目录一键使用 Windows Search 内容索引（`FREETEXT`/`CONTAINS`）检索文档正文的入口；
  - `search_walk_windows` 让工作线程先在线程本地 `Vec` 收集轻量分批，达小阈值或退出分支时再一次性归并进 `shared.entries`。

---

## 4. P3：终端生态、UAC 提权管道化、MSIX 清单与分发排障

### 4.1 内置终端：PowerShell Integration 一键接入与多 Profile 探测缓存

- **代码现状**：
  `crates/dae-core/src/pty.rs` 每次创建会话都用 `is_in_path` 逐目录读取硬盘探测 `pwsh.exe` / `powershell.exe` / `cmd.exe`，设置了 `DAE_TERM=1`；但依据 `Assets/terminal-integration/README.md`，`Assets/terminal-integration/powershell.ps1` 需要用户自行手改 `$PROFILE` 加载，普通 Windows 用户很少发现或完成配置，导致内置终端切换目录后主界面不会自动跟随（`pwd_changed`）。
- **优化方案**：
  - 在「设置 → 终端」提供“检测 / 一键安装 Shell 集成到 `$PROFILE`”（写入前备份并做幂等标记注释）；
  - 缓存首次探测出的可用 Shell 与 Git Bash / 已安装 WSL 发行版列表，直接提供内置终端一键新建下拉 Profile，避免每次开标签重扫 `PATH`。

### 4.2 UAC 提权（`--elevated-job`）通讯脱离 100 ms 磁盘文件轮询

- **代码现状**：
  `crates/dae-core/src/fs/elevated.rs` 通过 `ShellExecuteExW("runas")` 启动带 `--elevated-job "<job_path>"` 的自身进程，父子进程完全靠磁盘文件同步：父进程在 `poll_child` 里每 **100 ms** 轮询读取 `.progress.json`、检查/写入 `.cancel` 与 `.pause` 标志文件以及调用 `try_wait()`；启动参数里 `job_path` 直接拼接在双引号中未做参数转义，且 `nShow` 传入了 `SW_SHOWNORMAL.0`。
- **优化方案**：
  改为基于唯一随机名称 + ACL 仅允许当前用户 SID 与 Administrators 访问的**命名管道（Named Pipe）**承载进度流、暂停/取消指令，并结合等待进程句柄或 `RegisterWaitForSingleObject`，消除 100 ms 轮询延迟、临时目录文件竞态与作业明细落盘风险（`nShow` 设为 `SW_HIDE` 或确保提权子进程早期分支完全不触及窗口显示）。

### 4.3 MSIX 清单能力补齐与 Windows 崩溃转储 / 分发包体控制

- **代码现状**：
  - `crates/dae-qt/src/default_manager.rs` 与 `README.md` 已注明 MSIX 沙盒会隔离 `HKCU\Software\Classes` 写入，使便携版可行的“右键用 dae 打开 / 设为默认文件管理器”在 MSIX 安装下对 Explorer 不可见；而当前 `Package.appxmanifest` 仅包含基础协议与能力声明；
  - `scripts/pack-msix.ps1` 直接搬运 `windeployqt` 产物与 `ghostty-vt.dll` 打入安装包，未见保留归档匹配的 PDB 符号、未在运行时挂载 Windows 崩溃转储（`SetUnhandledExceptionFilter` + `MiniDumpWriteDump` 或引导写入 WER `LocalDumps` 键值），缺少线下闪退现场采集能力。
- **优化方案**：
  - 若维持 MSIX 渠道，在 `Package.appxmanifest` 增补 `desktop4:FileExplorerContextMenus`（直接向 Win10/11 资源管理器暴露原生“用 dae 打开”右键菜单，不受注册表虚拟化阻断）以及 `.zip`/`.7z` 等归档格式的 `windows.fileTypeAssociation`；
  - 为 Release 构建生成独立归档 PDB 符号并在 `apps/dae/src/main.rs` 接入轻量异常 Minidump（写至应用数据诊断目录，配合现有「设置 → 日志/诊断」页一键打开/附带提交）；审计并裁剪 `windeployqt` 输出中实际未使用的图片解码或平台插件以压缩安装包体。

---

## 5. 推荐落地顺序与验收纪律

1. **第一批（低风险高确定性）**：
   - 修复 `file_index/mod.rs` 的 `ensure_windows` 首次搜索回退逻辑；
   - 让 `trash_view.rs` / `undo.rs` 脱离 `trash::os_limited::list()`，并让 `recycle_bin.rs` 换用 `FindEntries`；
   - `windows_directory.rs` 透传云状态与系统位、`image_provider.cpp` 避免触发 `RECALL_ON_DATA_ACCESS` 误下载、`model.rs` 异步化 `broken_link`。
2. **第二批（高频体验感知）**：
   - `shell_commands/windows.rs` 接入 `IExplorerCommand::EnumSubCommands()` 与 UTF-16LE manifest；
   - `platform.rs` 换用 `SHOpenFolderAndSelectItems`、`share.rs` 异步化并支持目录；
   - 合并 `system_watch.rs` 线程至 `window.h`；`sidebar.rs` 零进程枚举 WSL 与补全断连盘/Dev Drive。
3. **第三批（重型架构演进）**：
   - USN Cursor 持久化与 ReFS 混合索引；
   - OLE 虚拟文件拖放（`CFSTR_FILEDESCRIPTORW` / `CFSTR_FILECONTENTS`）与传统 `IContextMenu`；
   - UAC 命名管道改造、MSIX 清单增强与 Minidump / PDB 诊断闭环。

> 每项性能改造前均建议按 `bench/` 既有规范补设微基准与真机 A/B 对照（覆盖 NTFS 与 ReFS / OneDrive 场景），避免引入类似 [`completion-io.md`](completion-io.md) 或 `COPY_FILE_NO_BUFFERING` 的负优化。

---

## 6. 功能与安全项落地复核（2026-12-18）

§2–§4 的 P1–P3 已在 2026-12-08 的四个提交中落地，不再作为待拆项；复核时补齐的缺口与验证边界如下。

### 6.1 Shell 扩展与 MSIX 右键菜单

- `crates/dae-core/src/fs/shell_commands/windows.rs`：Packaged `IExplorerCommand` 的 `EnumSubCommands()` 递归展开、静态 `SubCommands` / `ExtendedSubCommandsKey`、传统 `IContextMenu`（`HKCR\...\shellex\ContextMenuHandlers`，专属 STA 线程 + `catch_unwind`）、`Directory\Background`、UTF-16LE manifest 解码、`install_roots()` 每次扫描刷新；单元测试覆盖 manifest 解析、item type 匹配与嵌套结构。
- 打包侧 `crates/dae-qt/src/explorer_command.rs` + `Package.appxmanifest` 提供 `-ExplorerCommand` ExeServer；本次复核补齐 `desktop10:ItemType` 的 `Directory\Background`、`Drive`、`DesktopBackground`（Win11 22H2+，其余系统忽略该命名空间），与 `*` / `Directory` 共用同一个 `OpenWithDae` CLSID。
- 边界：传统 `IContextMenu` 与 Explorer 契约一致，在 dae 进程内加载第三方 DLL；Rust panic 由 `catch_unwind` 隔离，原生崩溃会结束进程并留下 §6.3 的 minidump。未提供单独关闭传统扩展的设置开关。

### 6.2 UAC 提权命名管道

- `crates/dae-core/src/fs/elevated.rs` 的 `pipe` 模块：由提权子进程创建命名管道（DACL 仅 SYSTEM / Administrators / 当前用户 SID，`PIPE_REJECT_REMOTE_CLIENTS`）；作业结果文件保留为崩溃安全答案，启动改 `SW_HIDE`，`cleanup()` 覆盖 `.json` / `.result.json` / `.progress.json` / `.cancel` / `.pause`。
- 本次复核补齐：管道名改为 `BCryptGenRandom` 随机后缀（不再使用可预测的 pid + 时间戳）；`CreateNamedPipeW` 增加 `FILE_FLAG_FIRST_PIPE_INSTANCE` 防同名抢占；启动参数对 job 路径与管道名按 `CommandLineToArgvW` 规则转义，并补单测。
- 边界：Windows 正常路径不再读写磁盘进度/控制文件，但管道读取仍为 25 ms 轮询；管道创建/连接失败时回退原有文件通道。`--elevated-job` 的 job 文件仍写在用户配置目录，沿用 [`permission-failures.md`](permission-failures.md) 的「一次操作」提权边界。

### 6.3 内置终端、MSIX 清单与崩溃转储

- 终端：`crates/dae-core/src/pty.rs` 缓存首次探测的 PowerShell / Windows PowerShell / cmd / Git Bash / WSL 发行版 Profile；`install_shell_integration()` 将内嵌 `powershell.ps1` 幂等写入 `$PROFILE`（带标记块、UTF-8 BOM 与原文件备份），设置页提供入口。
- 崩溃转储：`crates/dae-qt/src/crash.rs` 通过 `SetUnhandledExceptionFilter` + `MiniDumpWriteDump`（`MiniDumpNormal | MiniDumpWithUnloadedModules`）写入 `%LOCALAPPDATA%\dae\logs\crashes`，`logging` 的 panic hook 在 `panic = "abort"` 前也写一份；`apps/dae/src/main.rs` 在 Qt 初始化前调用 `crash::install()`，设置页可显示并打开目录；已有单测实际生成本进程 dump。
- 打包：`scripts/pack-msix.ps1` 与 `.github/workflows/release.yml` 归档 `dae.pdb` 符号；`pack-msix.ps1` 裁掉 `qpdf` / `qwbmp` / `qicns` 三个未使用的图片插件；MSIX 同时声明 `.zip` / `.7z` 文件关联。
