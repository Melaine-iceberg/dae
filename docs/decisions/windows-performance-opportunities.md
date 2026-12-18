# Windows 平台专属性能优化与 NTFS / ReFS 适配机会清单

> **日期：2026-12-02 · 基线：`af49438` · 状态：P0（§1、§2）、P1（§3、§4、§5）已实施；P2（§6、§7）已按真机实测定案；P3（§8）已实测并接入 clang-cl C++ profile**
> 本文基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查，结合 Windows 上同时存在 **NTFS** 与 **ReFS / Dev Drive** 的环境（例如本机 `C:\` 为 NTFS、`K:\` 为 ReFS），梳理 Windows 端：
> 1. **已落地与已否决的基线**；
> 2. **ReFS 适配短板**（128 位 File ID 截断、USN 日志默认状态与根目录识别）；
> 3. 对照 [`linux-performance-opportunities.md`](linux-performance-opportunities.md) 与 [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md) 两轮改造后，**Windows / NTFS / ReFS 仍存在的结构性性能优化机会**。
>
> 与 [`completion-io.md`](completion-io.md)、[`windows-directory-enumeration.md`](windows-directory-enumeration.md)、[`file-tags-storage.md`](file-tags-storage.md)、[`tag-index-integrity.md`](tag-index-integrity.md)、[`search-index.md`](search-index.md)、[`transfer-control.md`](transfer-control.md)、[`permission-failures.md`](permission-failures.md) 及 [`../pgo-bolt.md`](../pgo-bolt.md) 互补：所有已落地或已实测否决的方向不再重复建议；以下各项均给出「现状根因 / 优化方案 / 实测与验收门槛」，按惯例先做 A/B 实测再逐项实施。

## 0. 结论先行

### 0.1 已落地与已否决的基线

- **已落地（主路径优化与平台集成）**：
  - **目录枚举主路径**：`crates/dae-core/src/fs/local/windows_directory.rs` 绕过 `std::fs::read_dir`，直接以 verbatim（`\\?\`）路径调用 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)` + `FindNextFileW`，直接从 `WIN32_FIND_DATAW` 原地构造 `ListingRow`（跳过 `DirEntry` 592B 拷贝、`Arc<PathBuf>` 克隆与 `OsString` 中转），且在 `local/directory.rs` 将 `PARALLEL_ENTRY_THRESHOLD` 设为 `None`（不做冗余逐条 `stat`）。ReFS 卷实测 35,803 条目 `24.17 ms → 13.75 / 14.87 ms`（−38% ~ −43%），120,000 条目 `89.35 ms → 51.84 / 54.04 ms`（−40% ~ −42%），见 [`windows-directory-enumeration.md`](windows-directory-enumeration.md)；
  - **常规路径与分配器**：`crates/dae-core/src/types.rs` 的 `canonical_path` 以 `dunce::simplified` 剥离常规 `\\?\` 前缀以命中 `PathBuf::push` 快路径，配合零分配 `name_order` 比较器；`apps/dae/src/main.rs` 安装全局 `mimalloc`（曾测得 35,821 条目枚举 `48.3 ms → 32.6 ms`，见 [`completion-io.md`](completion-io.md) §3）；
  - **USN Journal / MFT 全盘文件名索引**：`crates/dae-core/src/fs/file_index/usn.rs` 在具备卷设备权限时打开 `\\.\X:`，经 `FSCTL_QUERY_USN_JOURNAL` + `FSCTL_ENUM_USN_DATA`（`MFT_ENUM_DATA_V1`，64 KiB 缓冲）扫入 SQLite WAL（`store.rs`），再以阻塞式 `FSCTL_READ_USN_JOURNAL`（`BytesToWaitFor: 1`）零轮询维护增量变更；不可用时退回 `feeder.rs` 并行爬树 + `notify`（`ReadDirectoryChangesW`），未覆盖根由 `search_index.rs` 走 OLE DB（`ISearchQueryHelper` + `Search.CollatorDSO`）查询 Windows Search；
  - **大文件复制保留 `CopyFileExW`**：`crates/dae-core/src/fs/local/operations.rs` 在无速限时走 `std::fs::copy`（Windows 上底层调 `CopyFileExW`，较新 Windows 11 上同卷 ReFS 可由内核触发 Block Cloning，且自动复制 ADS）；
  - **标签双层存储（ADS + 文件身份）**：`crates/dae-core/src/fs/tags.rs` 将标签写入同名备用数据流 `path:dae.tags` 并写入分片 JSON 索引，使用 `FILE_FLAG_BACKUP_SEMANTICS` + `GetFileInformationByHandle` 记录卷序列号与文件索引以支持外部改名找回（[`file-tags-storage.md`](file-tags-storage.md)、[`tag-index-integrity.md`](tag-index-integrity.md)）；
  - **直读 `$Recycle.Bin`**：`crates/dae-core/src/fs/trash_view/recycle_bin.rs` 绕过 Shell 枚举直接解析各本地卷 `$Recycle.Bin\<SID>\$I<id>` 二进制头与 `$R<id>` 配对（17,945 条实测 `~32 s → 0.84 s`）；
  - **占用排查与单次提权**：`crates/dae-core/src/fs/occupancy.rs` 使用 Restart Manager（`rstrtmgr.dll`，~1 ms）；`crates/dae-core/src/fs/elevated.rs` 通过 `ShellExecuteExW("runas")` 拉起一次性 `--elevated-job` 子进程；
  - **事件监听与外壳/启动优化**：`crates/dae-qt/src/system_watch.rs` 以 `RegNotifyChangeKeyValue` 与隐藏窗口 `WM_DEVICECHANGE` 监听强调色/主题/卷插拔；`apps/dae/src/main.rs` 与 `crates/dae-qt/src/` 固定 `QSG_RHI_BACKEND=d3d11`、后台预热 `QFontDatabase`（`warm_font_database`）、`shellFirst` 无文本占位窗（首像素 `955 → 302 ms`）、DWM Mica/Acrylic + 原生 `WM_NCHITTEST`、任务栏 `ITaskbarList3` / Jump List、`CF_HDROP` 剪贴板、`SHGetFileInfoW(SHGFI_USEFILEATTRIBUTES)` 按扩展名共享图标以及 `IExplorerCommand` 现代右键菜单。
- **已实测否决（不重复建议）**：
  - 将常规文件 I/O 整体迁移至 IOCP（`compio`）：[`completion-io.md`](completion-io.md) 在本机 **K:（ReFS on NVMe）** 实测确认目录枚举无异步 Win32 API、小文件因 `compio-fs` `open`/`metadata` 回退阻塞池而慢 12.6 倍（`3614 vs 286 MiB/s`）、且拷贝吞吐远输 `CopyFileExW`（`4255 vs 1449 MiB/s`）。

### 0.2 待修复与待优化项总览

| 优先级 | 适用范围 | 模块 / 路径 | 现状瓶颈 / 隐患 | 优化方向 | 实测与验收门槛 |
|---:|---|---|---|---|---|
| **P0** | **ReFS（兼顾 NTFS）** | `crates/dae-core/src/fs/file_index/usn.rs`、`crates/dae-core/src/fs/tags.rs` | `usn.rs` 将 `USN_RECORD_V3` 的 128 位 `FILE_ID_128` 截断为低 64 位 `u64` 且硬编码 NTFS 根 `5`；`tags.rs::file_identity` 用旧 `GetFileInformationByHandle`（64 位），在 ReFS 上存在碰撞风险 | `usn.rs` 升为 `u128` 并通过根目录句柄取真实 128 位 `FileId`；`tags.rs` 改用 `GetFileInformationByHandleEx(..., FileIdInfo, ...)` 取 `FILE_ID_INFO` | 在 `C:`（NTFS）与 `K:`（ReFS，开启 USN 与未开 USN 两种状态）通过单元及集成验证，无碰撞/孤儿节点 |
| **P0** | **ReFS + NTFS + 通用** | `crates/dae-core/src/fs/local/operations.rs` | 大文件无速限复制仍先 `File::create` 再起 50 ms `metadata` 轮询线程配合 `std::fs::copy`；未显式利用 ReFS `FSCTL_DUPLICATE_EXTENTS_TO_FILE` / `FILE_SUPPORTS_BLOCK_REFCOUNTING`；大文件拷贝中途无法暂停，且跨盘/限速未设缓存提示 | 接入 `CopyFile2`（或 `CopyFileExW`）原生进度回调消除 50 ms 轮询线程并支持回调内即时 `TransferControl::gate()` 暂停/取消；同卷 ReFS 显式支持/探测块克隆；限速读端加 `FILE_FLAG_SEQUENTIAL_SCAN`，跨盘大文件评估 `COPY_FILE_NO_BUFFERING` | 对比 `C:`（NTFS）与 `K:`（ReFS）同盘大/中文件及跨盘大文件拷贝耗时、轮询线程归零、中途暂停延迟与 Standby List 挤占 |
| **P1** | **Windows 通用（NTFS & ReFS）** | `file_index/feeder.rs`、`operations.rs`、`local/properties.rs`、`directory_size.rs`、`local/search.rs`、`occupancy.rs` | 仅主列表用上 `FIND_FIRST_EX_LARGE_FETCH`，其余建库、递归删除/计数、递归改属性、目录大小与搜索回退仍走 `std::fs::read_dir` / `ignore`；`apply_properties_recursive` 双遍遍历且每条再 `symlink_metadata` | 抽取共享 `FindFirstFileExW(LARGE_FETCH)` 遍历原语；`properties.rs` 单遍直读 `dwFileAttributes` 按需写；删除路径 A/B 评估 `SetFileInformationByHandle(FileDispositionInfoEx, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS)` | 万级深/宽目录（如构建产物树）的爬树建库、递归改属性、删树与算大小耗时对比 |
| **P1** | **NTFS + ReFS 区分能力** | `crates/dae-core/src/fs/tags.rs` | `stream_supported()` 通过在目录内创建/读写/删除 `.dae-tag-probe-*` 临时文件探测 ADS 支持，只读目录会误判并污染整盘缓存 | 改为 `GetVolumePathNameW` + `GetVolumeInformationW` 检查 `FILE_NAMED_STREAMS` 标志位按卷缓存，去除临时文件 I/O 探针 | 只读 NTFS/ReFS 目录正确识别为支持流（写失败按权限报错而非污染卷缓存），exFAT 零写盘立即返回 `false` |
| **P1** | **Windows 通用** | `crates/dae-core/src/fs/windows_image.rs`、`icons/windows.rs`、`crates/dae-qt/src/icons.rs` | `windows_image::bitmap_to_png` 从 `GetDIBits` 拿到原始 32bpp 像素后，仍用 `image` crate 编码 PNG，过桥后再由 `QImage::fromData` 解码；普通无自定义图标目录与特殊目录同挤 128 槽 `Path` LRU | 对 Qt `extract_decoded` / `extract_type_decoded` / 缩略图直出 `BitmapLayout` 原始 RGBA8，跳过 PNG 编解码往返；评估按 `READONLY \| SYSTEM` 属性区分普通文件夹进 512 槽共享缓存 | 图标与缩略图提取微基准（CPU 与单次提取延迟），千级子目录滚动 `CacheClass::Path` 命中率 |
| **P2** | **NTFS + ReFS** | `crates/dae-core/src/fs/hashing.rs`、`local/content_search.rs` | `hashing::hash_file` 在 Windows 未对大文件设 `FILE_FLAG_SEQUENTIAL_SCAN`；`content_search.rs` 在非 Linux 强制 `MmapChoice::never()` | `hash_file` 对大文件启用 `FILE_FLAG_SEQUENTIAL_SCAN`；基准实测 `content_search` 在 Windows 下 `MmapChoice::auto()` 收益并权衡文件映射锁语义 | GB 级文件哈希耗时与系统缓存变化；源码树内容搜索鲜读 A/B |
| **P2** | **NTFS 专属（ReFS 回退）** | `crates/dae-core/src/fs/watch.rs`、`local/directory.rs` | 目录变更走 `ReadDirectoryChangesW` 只得文件名，`stat_named_children` 必须按路径补 `symlink_metadata` | 按卷文件系统分流：仅在 **NTFS** 卷评估启用 `ReadDirectoryChangesExW(ReadDirectoryNotifyExtendedInformation)` 从事件直接拿属性/大小/时间；**ReFS 不支持该 API**，必须保留 `ReadDirectoryChangesW` 回退 | 高频变更目录（编译/解包）补丁阶段 `symlink_metadata` 系统调用数与端到端延迟 |
| **P3** | **Windows 工具链** | `scripts/opt/{lib,pgo}.mjs`、`docs/pgo-bolt.md` | `profiledCxxEnv()` 仅支持 Linux，Windows 侧 C++ 桥（MSVC）与 QML AOT 未进入 PGO profile；且 Windows A/B 数据仍停留在旧固定名语料 | 评估 `clang-cl` + `lld-link` 纳入 C++ 桥或用新自然负载语料在 Windows（NTFS + ReFS）重跑 `pgo.mjs` A/B 基线 | `scripts/opt/pgo.mjs` 实测 A/B 对比（确认消除旧语料 −3.5% 重排负优化后再开启） |

---

## 1. ReFS 128 位 File ID 与 USN Journal 索引兼容（`usn.rs`、`tags.rs`）

### 现状

1. **`usn.rs` 假设所有 USN 卷都是 64 位 MFT 寻址的 NTFS**：
   - [`crates/dae-core/src/fs/file_index/usn.rs`](../../crates/dae-core/src/fs/file_index/usn.rs) 将 `FrnTree` 定义为 `HashMap<u64, Node>`，并在 `decode_v3`（:873–904）中显式注释 *"128-bit FRNs of which NTFS fills the low 64 bits"*，仅截取 `FileReferenceNumber.Identifier[..8]` 与 `ParentFileReferenceNumber.Identifier[..8]`，直接丢弃高 64 位（`[8..16]`）；
   - `find_root_frn`（:373–389）的自父节点检测之外，回退逻辑硬编码了 NTFS 的 `ROOT_RECORD_INDEX = 5`（`$MFT` 5 号记录）；
   - 在 **ReFS**（含 Windows 11 Dev Drive）上：首先 ReFS **默认不自动开启 USN 日志**（`FSCTL_QUERY_USN_JOURNAL` 返回未激活错误后，该卷整体退化为 `feeder.rs` 的目录爬树 + `ReadDirectoryChangesW`）；其次，一旦 ReFS 启用了 USN 日志，ReFS 返回 `USN_RECORD_V3`，其 128 位 `FILE_ID_128` 完整使用全部 16 字节（例如根目录对象 ID 为 `0x600`，且目录/文件 ID 高 64 位非零），此时丢弃 `[8..16]` 会导致不同目录或文件的 FRN 在 `HashMap<u64, Node>` 中碰撞，或因找不到父链而整棵子树变成孤儿被忽略。
2. **`tags.rs` 的文件身份同样使用 64 位接口**：
   - `crates/dae-core/src/fs/tags.rs` 的 `file_identity`（:1314–1347）调用 `GetFileInformationByHandle` 读取 `BY_HANDLE_FILE_INFORMATION`（64 位 `nFileIndexHigh/Low`）。微软文档明确指出：64 位文件索引在 ReFS 128 位标识符体系下**不保证唯一性**，跨大量文件或目录外部改名找回时存在身份碰撞隐患。

### 优化与修复方案

1. **统一 128 位 File ID 表示**：
   - 将 `usn.rs` 中的 `Record.frn`、`Record.parent`、`FrnTree` 键及 `root_frn` 全部改为 `u128`（`u128::from_le_bytes(record.FileReferenceNumber.Identifier)`），`decode_v2` 将 64 位 MFT FRN 零扩展为 `u128`；
   - `find_root_frn` 改用或优先使用**真实根句柄查询**：打开卷根目录（如 `C:\` / `K:\`）并调用 `GetFileInformationByHandleEx(..., FileIdInfo, ...)` 直接获取 `FILE_ID_128` 作为 `root_frn`，彻底不再依赖猜测 `5`（NTFS）或 `0x600`（ReFS）；
   - 通过 `GetVolumeInformationByHandleW` 读取卷文件系统名与标志，仅在确认需要时记录 `NTFS` / `ReFS` 差异（注意 `MFT_ENUM_DATA_V1.StartFileReferenceNumber` 分页游标仍按 `DeviceIoControl` 输出首 8 字节 `u64` 回填）。
2. **`tags.rs::file_identity` 迁移到 `FILE_ID_INFO`**：
   - 使用 `GetFileInformationByHandleEx(handle, FileIdInfo, ...)` 读取 `FILE_ID_INFO`（`VolumeSerialNumber: u64` + `FileId: FILE_ID_128`），格式化为 `<vol_serial>:<32位hex>`；由于新旧格式共存时可能命中旧缓存，仅在升级后按新格式回写或做一次性迁移/兼容回退（`FileIdInfo` 失败再回退 `GetFileInformationByHandle`）。

### 实测与验收门槛

- 在本机 `C:`（NTFS）与 `K:`（ReFS，分别测试未开 USN 退化路径，以及用 `fsutil usn createjournal` 开启 USN 后的 `USN_RECORD_V3` 路径）验证：全盘枚举无孤儿丢失、外部改名与 `tags::file_identity` 跨 128 位 ID 找回正确；记录 `u64 → u128` 对千万级节点的内存占用变化。

---

## 2. 大文件拷贝：ReFS Block Cloning、`CopyFile2` 原生回调与缓存控制（`operations.rs`）

### 现状

Linux 侧在 [`linux-reflink-page-cache.md`](linux-reflink-page-cache.md) 与 Round 2 中已经落地了「单对 fd：`FICLONE`（带 `(src_dev, dst_dev)` 否定缓存）→ `copy_file_range(2)` 内核分块推进进度 → `POSIX_FADV_SEQUENTIAL/DONTNEED`」。对照之下，Windows 侧在 `crates/dae-core/src/fs/local/operations.rs`（:801–810、:866–907、:916–987）仍有三处明显差距：

1. **无速限大文件拷贝（≥16 MiB）的 50 ms 轮询线程与冗余 `File::create`**：
   - `copy_file_with_progress()` 先调用 `fs::File::create(destination)?` 截断目标并关闭句柄，再专门起一个 `poller` 线程每 50 ms `fs::metadata(destination)` 读长度汇报进度，同时主工作线程调 `std::fs::copy`（内部调 `CopyFileExW(src, dst, NULL, ...)`）。
   - 因为进度不是从内核回调里拿的，[`transfer-control.md`](transfer-control.md) §3 也不得不将本地大文件暂停粒度限制为「条目边界」（一个 20 GB 文件在复制中途点暂停或取消要等到拷完才生效）。
2. **ReFS Block Cloning（CoW）未显式接入与分流**：
   - 较新的 Windows 11（如 Moment 5 / 24H2+）中 `CopyFileExW` / `CopyFile2` 在同卷 ReFS 上会自动尝试块克隆，但本代码仍会在 ≥16 MiB 文件上先执行一次 `File::create` + 创建 `poller` 线程；而在更早的 Windows 10/11/Server 构建，或需要确保同卷 ReFS（含 `<16 MiB` 中小文件）稳定走元数据克隆、或希望记录「卷对不支持克隆」缓存避免无谓开销时，目前缺少像 Linux `FICLONE` 那样显式的 `FILE_SUPPORTS_BLOCK_REFCOUNTING` 探测与 `FSCTL_DUPLICATE_EXTENTS_TO_FILE` 路径。
3. **跨盘大拷贝与限速拷贝没有缓存保护提示**：
   - `copy_file_throttled()`（:916–987）打开源句柄时是普通 `fs::File::open(source)`，没有传 `FILE_FLAG_SEQUENTIAL_SCAN`；跨卷拷贝数 GB 镜像/视频时，Windows Cache Manager 会把大量只读一次的页塞入 Standby List，挤占浏览器的热目录和缩略图缓存；`COPY_FILE_NO_BUFFERING` 也尚未在大文件跨卷复制上评估。

### 优化方案

1. **用 Win32 `CopyFile2`（或 `CopyFileExW`）原生进度回调替换 `poller` 线程**：
   - 去掉 `copy_file_with_progress` 里前置的 `fs::File::create` 与 50 ms `poller` 线程，直接调用 `CopyFile2`（配合 `COPYFILE2_EXTENDED_PARAMETERS`，或 `CopyFileExW`）并传入 `pProgressRoutine`：
     - 当 `COPYFILE2_CALLBACK_CHUNK_FINISHED` 触发时按 `ullTotalBytesTransferred` 增量汇报 `progress.advance_by(...)`；
     - 在回调中检查 `TransferControl::is_paused()` / `is_cancelled()`：暂停时在回调线程调用 `control.gate()` 阻塞、取消时返回 `COPYFILE2_PROGRESS_CANCEL`（或 `PROGRESS_CANCEL`），使**本地未限速大文件拷贝也能毫秒级响应暂停与取消**（注意需结合 [`transfer-control.md`](transfer-control.md) §4 的半成品保留与续传逻辑确认取消后目标文件的截断/保留行为）。
2. **显式探测与利用 ReFS Block Cloning**：
   - 通过 `GetVolumeInformationW` 探测卷的 `FILE_SUPPORTS_BLOCK_REFCOUNTING` 标志位并按卷缓存（NTFS 通常无此标志，ReFS 有）；
   - 当源与目标位于同一支持块引用计数的 ReFS 卷、且未设置限速时：实测对比「直接调 `CopyFile2` 让内核自动完成块克隆（无轮询线程）」与「显式打开双句柄调用 `FSCTL_DUPLICATE_EXTENTS_TO_FILE`（按卷簇大小向上对齐并复制基础文件/流属性/时间戳）」两者的延迟与兼容性（若走后者，注意保留与 `CopyFileExW` 一致的 ADS 流、稀疏标志与时间戳复制语义）。
3. **为限速与跨盘大拷贝加上缓存提示**：
   - `copy_file_throttled`（Windows 分支）使用 `OpenOptions::custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)` 打开源文件；
   - 对确认无法块克隆的跨卷超大文件（例如 ≥64 MiB）A/B 实测 `CopyFile2` / `CopyFileExW` 传入 `COPY_FILE_NO_BUFFERING` 与默认缓冲模式的吞吐、CPU 占用与宿主内存 Standby List 变化。

### 实测与验收门槛

- 在 `K:\`（ReFS 同卷：1 GiB 单文件、1,000 × 4 MiB 文件）和 `C:\ ↔ K:\`（NTFS ↔ ReFS 跨卷大文件）对比：
  - 轮询线程创建数与多余 `CreateFile`/`stat` 归零；
  - 大文件复制到一半点击暂停/取消的响应延迟（从秒级/文件尾降到单块回调周期）；
  - ReFS 同卷克隆耗时与实际磁盘写入字节数，以及跨盘复制期间系统可用内存/目录重读耗时。

---

## 3. 非主列表遍历复用 `FIND_FIRST_EX_LARGE_FETCH`、单遍改属性与现代删除（`feeder.rs`、`operations.rs`、`properties.rs`、`directory_size.rs`、`local/search.rs`）

### 现状

主目录视图已经在 `windows_directory.rs` 用上 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)`（实测 −40%~−43%），但其余重度遍历路径仍全面停留在 `std::fs::read_dir` / `ignore::WalkBuilder`（不传 `LARGE_FETCH`，且每条目多 `DirEntry` 分配与全路径拼接）：

1. **`file_index/feeder.rs::crawl()`**（:125）：在非管理员运行（无法读 `\\.\C:` USN）或 ReFS 未开启 USN 日志时，全盘索引初始化完全依靠 `crawl()`，当前使用 `fs::read_dir(&directory)` 串行读每个目录项再拼 `entry.path()`；
2. **`local/operations.rs`** 的 `count_transfer_units()`、`count_entry_units()`、`read_child_paths()`（:680–752）与 `delete_entry()`（:1129–1158）：Linux 侧 Round 2 已下沉到 `getdents64` + `unlinkat`，Windows 侧仍每层构建 `Vec<(PathBuf, OsString)>`；且删除每个文件走传统 `fs::remove_file`；
3. **`local/properties.rs`** 的 `apply_properties_recursive()` + `count_walkable_entries()`（:112–155、:252–285）：先用 `fs::read_dir` 走完整棵树数总数，再走第二遍树并保存所有目录 `PathBuf`，对每个条目在 `PropertyPlan::apply()`（:412–422）中**再调一次 `fs::symlink_metadata(path)`** 读当前 DOS 属性，最后才调 `SetFileAttributesW`；
4. **`directory_size.rs`**（:158–195）、**`local/search.rs`**（:63–71）、**`occupancy.rs::collect_files`**（:125–155）、**`trash_view/recycle_bin.rs`**（:65、:91、:241）：同样均使用 `std::fs::read_dir` 或 `ignore::WalkBuilder`（`ignore` 内部调用 `std::fs::read_dir`）。

### 优化方案

1. **抽离轻量 Windows 枚举原语**：
   - 将 `windows_directory.rs` 内部的 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)` + `FindNextFileW` + verbatim `\\?\` 构造抽为内部迭代函数，直接产出 `(name_utf8_or_os, dwFileAttributes, file_size, reparse_tag)`，供 `feeder::crawl()`、`operations`（`count_*`、`delete_entry`）、`properties.rs`、`directory_size.rs` 与 `occupancy::collect_files` 复用；
   - 在已有大批量 `FindFirstFileExW` 的 `WIN32_FIND_DATAW` 后，**不需要再对每个条目调用 `fs::symlink_metadata`**（`dwFileAttributes`、`nFileSizeHigh/Low` 与 `dwReserved0` 已经全在缓冲里）。
2. **消除 `properties.rs` 的双遍遍历与冗余 `stat`**：
   - 对齐 Linux Round 2 的 `apply_properties_linux` 思路：Windows 修改 DOS 属性没有 POSIX "先子后父否则失去 `+x` 遍历权" 的约束，且 `FindFirstFileExW` 已带出 `dwFileAttributes`；单遍遍历即可同时完成过滤符号链接/目录、比较 `(attributes & !clear) | set != attributes` 并按需调用 `SetFileAttributesW`，将系统调用与目录遍历减半以上。
3. **现代 Windows 删除语义（NTFS & ReFS 均支持）A/B 评估**：
   - 批量删除（`delete_entry`）在 Windows 10 1709+ 上可用 `CreateFileW(DELETE | SYNCHRONIZE)` + `SetFileInformationByHandle(..., FileDispositionInfoEx, FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE)`：
     - 立即从目录命名空间解除可见性（即便其他进程握有只读句柄也不留占位状态，减少内核删除路径争用），且支持忽略只读位；
     - 在大量碎文件删除基准中与 `std::fs::remove_file`（内部 `SetFileInformationByHandle(FileDispositionInfo)`）做 A/B 实测，确认无退步再采用。
4. **深层进阶候选（按需）：`NtQueryDirectoryFileEx`**：
   - 若未来测量表明 `FindFirstFileExW(LARGE_FETCH)`（内部固定约 64 KiB 内核缓冲并逐条拷贝 592B `WIN32_FIND_DATAW`）仍是建库/算大小的瓶颈，可为只读遍历路径评估直接打开目录句柄调 `NtQueryDirectoryFileEx`（`FileDirectoryInformation` / `FileIdBothDirectoryInformation`，自定义 128–256 KiB 用户缓冲），进一步压低 `FindNextFileW` 的往返与内存拷贝。

### 实测与验收门槛

- 在 `C:`（NTFS）与 `K:`（ReFS）上用含 3 万–10 万小文件的目录树（如 `node_modules` / `target`）对比 `feeder::crawl`、`directory_size`、`apply_properties_recursive` 和 `delete_entries_with_progress` 的墙钟耗时与 `SetFileAttributesW` / `QueryDirectory` 调用次数。

---

## 4. 标签卷能力探测改用 `GetVolumeInformationW(FILE_NAMED_STREAMS)`（`tags.rs`）

### 现状

`crates/dae-core/src/fs/tags.rs` 的 `stream_supported()`（:1378–1398）在每次首次检查一个新盘符时，都会在当前目录创建真实文件 `.dae-tag-probe-<pid>`、写一个测试字节、再写 `:dae.tags` ADS 流、读回验证、删流并删文件：
1. 每次进程首次访问某盘标签，即便是在只读权限的目录下（如 `C:\Program Files`、受保护文件夹或只读媒体），写临时文件失败会被 `STREAM_SUPPORT` 缓存成 `false`，**误把整块 NTFS/ReFS 卷判成不支持 ADS**；
2. 对本身不支持流的 exFAT / FAT32 U 盘也会平白触发一次写盘+删除操作。

### 优化方案

1. 在 `#[cfg(windows)]` 下，先调用 `GetVolumePathNameW` 将目录解析到挂载根（兼容盘符根目录和挂到文件夹上的 NTFS/ReFS 卷），再调用 `GetVolumeInformationW` 检查返回的 `lpFileSystemFlags` 是否包含 **`FILE_NAMED_STREAMS`**（NTFS 与 ReFS 均置位，FAT32/exFAT 不置位），结果按规范化的卷根缓存（`volume_key` 在挂到子目录的卷上也应同步对齐，避免和 Linux 曾经遇到的挂载点串扰问题类似）；
2. 彻底移除 `.dae-tag-probe-*` 临时文件探测；
3. 若卷本身支持 `FILE_NAMED_STREAMS` 但在具体文件上因**权限拒绝（`PermissionDenied`）或只读属性**写流失败，不要调用 `mark_stream_unsupported` 污染整个卷的缓存——只在文件系统明确返回不支持流（如 `ERROR_INVALID_PARAMETER` / `ERROR_NOT_SUPPORTED`）时才标记卷不支持。

### 实测与验收门槛

- 单测与真机验证：对只读目录内的文件或只读挂载卷调用 `stream_supported` 零磁盘写 I/O；NTFS（`C:`）、ReFS（`K:`）返回 `true`，FAT32/exFAT 返回 `false`；卷根缓存不被单文件权限错误误污染。

---

## 5. Windows 图标与系统缩略图去除 PNG 编解码往返，优化文件夹缓存路由（`windows_image.rs`、`crates/dae-qt/src/icons.rs`）

### 现状

Linux 在 [`linux-icon-pipeline.md`](linux-icon-pipeline.md) 中已经把 SVG 图标从「光栅化 → 编码 PNG → 跨 FFI → `QImage::fromData` 解码 PNG」改成直接返回原始 RGBA8 `BitmapLayout`（单次命中耗时 `1.940 ms → 0.864 ms`）。但 Windows 侧两条链路仍然带着为已退役 WebView 壳设计的 PNG 封装开销：

1. **每次提取图标/缩略图做无谓的 PNG 编解码**：
   - `crates/dae-core/src/fs/windows_image.rs`（:67–134）通过 `GetDIBits` 已经拿到了 top-down 32bpp 内存位图（BGRA），随后做 B↔R 交换、再交给 `image::DynamicImage::ImageRgba8(...).write_to(..., ImageFormat::Png)` 进行 zlib 压缩成 PNG；
   - `crates/dae-qt/src/icons.rs`（:227–242）和 `crates/dae-qt/cpp/image_provider.cpp` 收到后再调 `QImage::fromData` 解码回内存像素。注意 `icons::FileIcon`（`bitmap: Option<BitmapLayout>`）与 `icon_image.h`（`icon.raw` / `icon.premultiplied`）**基础设施早已就绪**，Windows 侧尚未接上。
2. **所有普通文件夹全进 128 槽 per-path LRU**：
   - `crates/dae-qt/src/icons.rs`（:177–199）仅对 `cfg!(target_os = "linux")` 把目录分流到 512 槽共享 `CacheClass::Shared`，Windows 上**所有目录**都生成 `image://fileicon/path/...`，挤进仅 `PATH_CACHE_ENTRIES = 128` 槽的 `CacheClass::Path` LRU，导致在含数百上千个普通子文件夹的目录下滚动时缓存不断被淘汰，反复触发 `SHCreateItemFromParsingName` + `IShellItemImageFactory::GetImage`。

### 优化方案

1. **新增原始像素提取通道**：
   - 在 `windows_image.rs` 保留 `shell_image_png` 给仍需编码字节（如 `data:` URL 或右键菜单命令图标）的路径，同时新增 `shell_image_bitmap` / `icon_to_bitmap`，直接将 `GetDIBits` 的像素作为 `BitmapLayout`（直接输出 RGBA8 或预乘 BGRA/RGBA8，`icon_image.h` 原生支持 `Format_RGBA8888` / `Format_RGBA8888_Premultiplied`）返回给 `icons::extract_decoded` 与 `icons::extract_type_decoded`，系统缩略图也同理直传像素，彻底省掉 `image` crate 的 PNG 压缩与 Qt 的 PNG 解码（同时 Windows 侧对 `image` crate `png` 编码的依赖压力大幅下降）。
2. **文件夹图标按实际自定义能力分流（需先验证 Explorer 规则一致性）**：
   - Windows Explorer 仅在目录带有 `FILE_ATTRIBUTE_READONLY` 或 `FILE_ATTRIBUTE_SYSTEM`（或特定重解析点/已知系统文件夹）时才解析 `desktop.ini` 自定义图标；不带这两位且非特殊目录的普通文件夹图标完全一致；
   - 若验证通过，可在 `ListingRow` 或路径属性中低成本保留判定（注意避免在列表热路径发额外 `stat`，利用枚举阶段 `WIN32_FIND_DATAW.dwFileAttributes` 已拿到的属性位即可零成本判断），将普通文件夹路由到 512 槽共享缓存。

### 实测与验收门槛

- 对 `extract_decoded` / `extract_type_decoded`（36×36）与系统缩略图（96×96）做微基准对比（耗时与分配次数），并对比含 1,000 个普通子目录的视图连续滚动时 `CacheClass::Path` miss 次数及 `SHCreateItemFromParsingName` 调用数。

---

## 6. 大文件哈希缓存提示与内容搜索 `mmap` 评估（`hashing.rs`、`content_search.rs`）

### 现状

1. **`hashing.rs`**：Linux Round 2 P2 已对 `≥ HASH_ADVICE_MIN_BYTES`（16 MiB）的文件加了 `POSIX_FADV_SEQUENTIAL` 与完成后/取消时 `POSIX_FADV_DONTNEED`（`crates/dae-core/src/fs/hashing.rs:192–241`）；Windows 侧仍是裸 `File::open(path)`，既没有告诉 Cache Manager 这是单次顺序流，也没有防止 GB 级 ISO/压缩包校验冲掉宿主页缓存。
2. **`content_search.rs`**：`build_searcher()`（`crates/dae-core/src/fs/local/content_search.rs:44–61`）在 `#[cfg(not(target_os = "linux"))]` 显式设为 `MmapChoice::never()`，Windows 上一律走 `read()` 缓冲拷贝。

### 优化方案

1. **哈希读句柄加 `FILE_FLAG_SEQUENTIAL_SCAN`**：
   - 当 `total_bytes >= HASH_ADVICE_MIN_BYTES`（或打开前先查长度 / 始终对只读流式校验打开）时，Windows 使用 `OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)` 打开文件，引导缓存管理器加大顺序预读并在读过之后优先回收页面。
   - **ReFS 留意事项**：若 ReFS 卷上对特定大文件启用了完整性流（Integrity Streams），每次读块还会触发 ReFS 内核层的校验和验证，此时保证大顺序缓冲（现有 1 MiB）与 `FILE_FLAG_SEQUENTIAL_SCAN` 尤为重要，测试时需同时在 NTFS 与 ReFS 上各自跑对照。
2. **谨慎评估 Windows 内容搜索 `MmapChoice`**：
   - 在 Windows 上，`CreateFileMapping` + `MapViewOfFile` 存在与 POSIX 不同的重要副作用：**文件被内存映射期间，其他进程无法删除或截断该文件（返回共享/访问冲突）**，即使我们有 `MAX_FILE_BYTES = 16 MiB` 上限，短时映射也可能导致正在进行构建/Git 操作的仓库偶发文件锁定。
   - 因此仅建议做一次吞吐 A/B 基准对比，若收益有限或锁冲突风险高，则**保留 `MmapChoice::never()` 并把判断写进决策记录**（反过来也可测给 `grep_searcher` 打开文件的读方式或仅对只读静态路径开）。

### 实测与验收门槛

- 在 NTFS 与 ReFS 上实测 4–16 GiB 文件计算 MD5/SHA1/SHA256 耗时及计算后目录缓存重读延迟；记录 Windows `content_search` 下 `MmapChoice::auto()` vs `never()` 的鲜读延迟及并发构建删除冲突表现。

---

## 7. 目录监听按文件系统分流：`ReadDirectoryChangesExW`（仅 NTFS）vs `ReadDirectoryChangesW`（ReFS）（`watch.rs`、`local/directory.rs`）

### 现状

`crates/dae-core/src/fs/watch.rs` 与 `crates/dae-core/src/fs/local/directory.rs` 使用 `notify::recommended_watcher`（Windows 底层为 `ReadDirectoryChangesW`）。`ReadDirectoryChangesW` 的 `FILE_NOTIFY_INFORMATION` 只携带动作类型和文件名，因此当目录内文件发生批量创建/修改（如解包、编译输出）时，UI 收到 `DirectoryChanged { names }` 后必须通过 `stat_named_children()`（`local/directory.rs:396–433`）再对每个变化的名字拼全路径调用 `fs::symlink_metadata`。

### 优化方案与 NTFS / ReFS 分流边界

1. Windows 10 v1709+ 引入了 **`ReadDirectoryChangesExW`** 配合 **`ReadDirectoryNotifyExtendedInformation`**（返回 `FILE_NOTIFY_EXTENDED_INFORMATION`）：一次事件通知缓冲里直接自带 `CreationTime`、`LastModificationTime`、`FileSize`、`FileAttributes`、`ReparsePointTag` 与 `FileId`，理论上可省掉后续整批 `symlink_metadata` 并避免文件在通知到达与 `stat` 之间被删改的竞态。
2. **关键限制（必须分流）**：微软官方文档明确标注 **`ReadDirectoryChangesExW` 仅支持 NTFS，不支持 ReFS**（在 ReFS 上调用会失败）。并且若将监听到的扩展信息直接用于生成 `DirectoryEntry` 补丁，还需修改 `notify` 或自建 Win32 目录监听封装与 `UiEvent::DirectoryChanged` 负载（不再仅传 `Vec<String>`）。
3. 因此本项列为 **P2 备选**：先用真机基准确认「`stat_named_children` 补丁成本在真实构建负载下确实值得自维护 Win32 watcher」；一旦实施，必须在安装监听时探测卷文件系统，**NTFS 卷走 `ReadDirectoryChangesExW`，ReFS / SMB / 其他卷回退 `ReadDirectoryChangesW`**。

### 实测与验收门槛

- 先测量千级文件同时写入/修改时 `stat_named_children` 在整个刷新耗时中的占比；若占比较高再对比自建 `ReadDirectoryChangesExW`（NTFS）与 `ReadDirectoryChangesW`（ReFS）回退的端到端刷新时间与事件丢失率。

---

## 8. Windows 工具链与 PGO 实测基线补齐（`scripts/opt/`、`docs/pgo-bolt.md`）

### 现状

- [`../pgo-bolt.md`](../pgo-bolt.md) 记录的 Windows 侧 A/B 数据（`K: ReFS` 测量）仍停留在 2026-11-18 的旧固定名语料：因语料未触发 `WORKER_SORT_MIN_ROWS` 完成重排，PGO 反而让 119,990 行 `sort` 慢了 **+3.5%**（`78.3 ms → 81.1 ms`），启动三项也在 ±40 ms 噪声内；
- `scripts/opt/lib.mjs` 中的 `profiledCxxEnv()`（:511–512）与 `lldLinker()`（:406–407）目前仅在 `IS_LINUX` 启用，Windows 侧由 MSVC 编译 `crates/dae-qt/cpp/` 与 QML AOT C++ 单元，不参与 `-Cprofile-generate` 的 LLVM profile（BOLT 本身也仅支持 ELF/Linux）。

### 优化方案

1. 在 Windows 本机（使用已更新的 2,600 行自然序 + 交互滚动/搜索/切换视图训练负载）重新执行 `bun run perf:pgo:qt:*` A/B 实测，确认是否消除了原 `-3.5%` 重排退化、以及是否值得在 release 流水线保留 Windows PGO；
2. 评估在 Windows 上当本机存在与 `rustc` 同 LLVM 主版本的 `clang-cl` / `lld-link` 时，是否也把 C++ 桥接与 QML AOT 纳入同一份 `.profdata`（注意 Qt 预编译 DLL 与 MSVC ABI 兼容性需先验证）。

### 实测与验收门槛

- 按 [`../pgo-bolt.md`](../pgo-bolt.md) 规则，必须以 7 轮交替采样证明 `DAE_STARTUP_PERF=1` 启动阶段与 `WORKER_SORT_MIN_ROWS` 重排中位数均无退步且有正收益，否则保持明确记录不夸大收益。

---

## 9. 实施顺序建议

1. **第一批（P0 正确性与核心体验修复）**：先解决 §1（ReFS 128 位 File ID 截断与 `tags.rs`/`usn.rs` 兼容性）与 §2（`operations.rs` 接 `CopyFile2` 原生进度/暂停回调 + ReFS Block Cloning + 缓存提示）；
2. **第二批（P1 消除冗余系统调用与编解码）**：再做 §3（共享 `FIND_FIRST_EX_LARGE_FETCH` 遍历与 `properties.rs` 单遍化）、§4（`GetVolumeInformationW(FILE_NAMED_STREAMS)` 替换临时文件探针）和 §5（Windows 图标/缩略图直出原始像素 + 文件夹共享缓存评估）；
3. **第三批（P2/P3 已实测）**：§6 已按实测落地（哈希顺序提示 + Windows 保留 `MmapChoice::never()`），§7 已按实测判定不引入 `ReadDirectoryChangesExW`；§8 已用 2,600 行自然序语料重跑 Windows PGO A/B（旧 −3.5% 排序退化消失，120,000 行 `sort` −17.7%），并接入同 LLVM 主版本的 clang-cl C++ profile，见 §13。

---

## 10. P0 实施记录（2026-12-02）

### 10.1 ReFS 128 位 File ID 与标签身份（§1，已落地）

- `usn.rs` 的 `FrnTree`、`Record`、`root_frn` 全部改为 `u128`；`decode_v3` 读取完整 16 字节 `FILE_ID_128`，`decode_v2` 把 64 位 MFT FRN 零扩展。`cover_volume` 先打开根目录（`FILE_FLAG_BACKUP_SEMANTICS`）并用 `GetFileInformationByHandleEx(FileIdInfo)` 取真实 `FILE_ID_128`，只有该 ID 出现在扫描树中时才采用；失败或对不上时回退自父节点扫描，MFT 5 回退只接受高 64 位为零的 NTFS ID，ReFS 的低位巧合不再被误认。
- `tags.rs::file_identity` 优先使用 `FILE_ID_INFO`，格式为 `<vol_serial:016x>:<file_id:032x>`；接口不可用时回退旧 `BY_HANDLE_FILE_INFORMATION` 16 位十六进制格式。升级后旧索引条目第一次读取会看到身份格式变化，但文件流与索引恢复路径仍能找回；不回写旧格式。
- 代价：每个 FRN 键从 64 位变为 128 位，单节点至少 +8 B（千万级索引约 +80 MB）。
- 验证：
  - `cargo test -p dae-core fs::file_index::usn::tests::`：25 passed、2 ignored（真机用），新增用例覆盖 V3 高 64 位不截断、ReFS 128 位根路径、低 64 位以 `5` 结尾的 ReFS ID 不被当成 MFT 根，以及“ENUM 省略根记录但子记录仍指向根”的接受规则。
  - 真机根 `FileId`：`C:\` = `0000000000000000_0005000000000005`（低 64 位即 NTFS FRN），`K:\` = `0000000000000600_0000000000000000`（高 64 位 `0x600`，与 ReFS 根对象约定一致）。
  - `cargo test -p dae-core fs::tags::tests::`：`C:` 17 passed；`TMP`/`TEMP` 指向 `K:` 时 17 passed，含外部改名身份找回与“同路径重建不继承旧标签”。
  - 提权真机验证（Windows `sudo`，高完整性）：
    - **NTFS 全量扫描**：`DAE_USN_SWEEP_ROOT=C:\ cargo test -p dae-core sweeps_a_real_ntfs_journal -- --ignored` 在本机 `C:` 完成 `788,664` 个节点、耗时 `78.1 s`，嵌套探针文件被索引命中。验证中发现本机 NTFS 的 `FSCTL_ENUM_USN_DATA` **不返回根目录记录本身**，而子记录的 parent 仍指向根；原 `find_root_frn` 只认自父节点/MFT 5，会导致 `cover_volume` 以 “no root directory record” 失败。已改为让 `FileIdInfo` 的根 ID 在“树包含它、任一子节点以它为 parent、或树为空”时都成立（`tree_names_root`），这也是本机 USN 索引此前无法工作的根因。
    - `K:` 已存在 USN 日志（`fsutil usn queryjournal K:`：ID `0x01dd81728ae9b66f`，min/max record version 2/3），`FSCTL_QUERY_USN_JOURNAL` 与 `FSCTL_READ_USN_JOURNAL` 可用。
    - 真实 `USN_RECORD_V3`：新建文件记录 `frn=0000000000000600_0000000000000005`、`parent=0000000000000600_0000000000000000`，高 64 位非零且 parent 等于根 `FileId`；增量监听经 create → rename → delete，索引行同步正确（提权后：`DAE_USN_TEST_ROOT=K:\ cargo test -p dae-core watches_a_real_refs_journal_with_128_bit_ids -- --ignored`）。
    - **平台限制**：本机 ReFS 上 `FSCTL_ENUM_USN_DATA` 返回 `ERROR_INVALID_FUNCTION`（0x80070001），全盘 MFT 枚举无法在这块 ReFS 上做端到端验证；`cover_volume` 按现有设计记录警告并省略该卷，由 feeder 爬树兜底。该限制与 128 位代码无关：V3 增量路径已由上述真机记录覆盖，枚举可用的 NTFS/ReFS 构建仍走同一 `u128` 代码。

### 10.2 大文件复制：CopyFile2、取消续传与 ReFS 块克隆（§2，已落地）

- Windows 的 `copy_file_with_progress` 改为 `CopyFile2` + `pProgressRoutine`：删除前置 `File::create` 与 50 ms `metadata` 轮询线程；回调按 `uliTotalBytesTransferred` 汇报增量，返回后补足总大小。回调在每个消息点执行 `TransferControl::gate()`，暂停/取消从“条目边界”降到单块回调。
- 取消语义：回调返回 `COPYFILE2_PROGRESS_PAUSE` 而不是 CANCEL/STOP（后两者会删除半成品），并给可取消的调用加 `COPY_FILE_RESUME_FROM_PAUSE`。取消后重启头与已写片段留在磁盘，Merge 再次进入同一对路径时由 CopyFile2 从断点续传；测试验证了“取消 → 目标存在 → 再次复制 → 内容完整”。
- ReFS 块克隆：`clone_volume` 经 `GetVolumePathNameW` + `GetVolumeInformationW` 按卷缓存 `FILE_SUPPORTS_BLOCK_REFCOUNTING` 和簇大小；同卷 ReFS、源无 ADS 且无 sparse/compressed/encrypted/integrity/offline/reparse 属性时，`try_block_clone_file` 用 `FSCTL_DUPLICATE_EXTENTS_TO_FILE` 克隆簇对齐前缀、字节复制尾部、再复制时间戳与 DOS 属性。带 `dae.tags` ADS 的文件自动跳过显式克隆，走 CopyFile2，标签不丢。
- 限速读端：Windows 的 `copy_file_throttled` 以 `FILE_FLAG_SEQUENTIAL_SCAN` 打开源文件。
- `COPY_FILE_NO_BUFFERING` 未启用：本机 256 MiB `K:`(ReFS) → `C:`(NTFS) 实测 CopyFile2 默认缓冲 `67.9 / 72.3 ms`，`NO_BUFFERING` `100.9 / 95.5 ms`（慢约 30–47%），保持缓冲模式。
- 验证：
  - `cargo test -p dae-core fs::local::operations::tests::`：`C:`（NTFS）18 passed；`TMP`/`TEMP` 指向 `K:`（ReFS）18 passed。
  - ReFS 克隆测试在 `K:` 实际返回 `cloned: true`，校验 2 MiB + 12,345 B 内容的尾簇、只读属性与源写入时间；`K:` 同卷 256 MiB 显式克隆约 `2.2 ms`（热），同卷 `fs::copy` 第二次约 `1.0 ms`（本机 Win11 24H2 内核已自动块克隆）；跨卷 256 MiB 默认缓冲约 `68–72 ms`。
  - 取消/续传测试在 `C:` 覆盖半成品保留与重启头续传；`K:` 上 32 MiB 复制会先被内核整文件克隆完成，测试接受“取消到达前已完成”的结果。

## 11. P1 实施记录（2026-12-02）

### 11.1 共享 `FindFirstFileExW` 遍历、单遍属性、现代删除与搜索（§3）

- 新增 `crates/dae-core/src/fs/local/windows_find.rs`：把 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)` + `FindNextFileW` 抽成 `FindEntries` / `FindEntry`，直接借用 `WIN32_FIND_DATAW`（名字、`dwFileAttributes`、大小、reparse tag、时间戳），跳过 `.`/`..`，沿用 `std` 的 verbatim `\\?\` 映射。`windows_directory.rs` 改为使用该原语；`fs::local::directory` 的 11 个用例（含与 `std` walk 逐行一致的 parity 用例）通过。
- `file_index/feeder.rs::crawl`、`occupancy.rs::collect_files`、`local/operations.rs` 的 `count_transfer_units` / `count_entry_units` / `read_child_paths` / `delete_entry`、`local/properties.rs`、`directory_size.rs` 全部改走该原语。`local/search.rs` 的 Windows 名字搜索不再用 `ignore::WalkBuilder`，而是并行目录队列 + 同一 `ignores::default_overrides` 规则，命中项的 kind/size/mtime/属性直接取自 find 数据（不再 `entry.metadata()`）。
- `properties.rs` 增加 `apply_properties_windows`：单遍遍历，属性来自 find 数据，按需 `SetFileAttributesW`；去掉了预先 `count_walkable_entries` 的第二遍和每条的 `symlink_metadata`。进度分母在结束时 `start(updated + failed)` 发布，和 Linux 的既有做法一致。
- 删除：文件改走 `CreateFileW(DELETE)` + `SetFileInformationByHandle(FileDispositionInfoEx, FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS)`；未设置 `IGNORE_READONLY_ATTRIBUTE`，只读文件的失败语义与 `remove_file` 一致。目录子项先由一次枚举收集 `(path, kind)` 再删除，避免边枚举边改目录，并省掉每条的 `symlink_metadata`。
- 实测（本机，`K:` ReFS on NVMe，debug 测试构建；绝对值仅作同机对比）：
  - 目录大小：`K:/dae-bench/deep`（16,656 条目）find walk `4.2 ms` vs `ignore` walker `13.4 ms`（约 −69%）；`K:/dae-bench/wide`（35,803 条目）`14.7 ms` vs `67.7 ms`（约 −78%）。增量主要来自不再对每个文件 `metadata()`。
  - 递归改属性：1,169 条目 单遍 `24.1 ms` vs 旧双遍 + 每条 `stat` `46.0 ms`（约 −48%）。
  - 只读文件删除失败语义新增用例固定（`deleting_a_read_only_file_still_fails`），POSIX 语义没有引入静默删除只读文件的行为。
  - 删树：128 目录 / 1,024 文件 `45.0 ms` vs `fs::remove_dir_all` `129.3 ms`（含进度计数遍）；单目录 20,000 文件纯 unlink `1.66 s` vs `DeleteFileW` `1.77 s`（约 −6%，无退步，故采用 POSIX 语义）。
  - 子项枚举（crawl/搜索/占用共用的 `for_each_child`，两边都为每条构建路径）：深层 16,656 条目 `20.3 ms` vs `read_dir` `19.8 ms`（持平）；单个 35,803 条目目录 `23.9 ms` vs `31.8 ms`（约 −25%）。端到端 crawl 到临时 SQLite：16,656 条目 `103 ms`，35,803 条目 `289 ms`（建库写入占主导）。
- 同一组遍历/删除/属性用例在 `TMP`/`TEMP` 指向 `K:`（ReFS）时全部通过：`fs::local::operations` 19、`fs::local::properties` 2、`fs::directory_size` 3、`fs::file_index::feeder` 6、`fs::local::search` 7、`fs::occupancy` 6、`fs::local::directory` 11。
- 复现入口（均为 `#[ignore]` 的测量测试）：
  - `reports_the_ignore_walk_cost`（`DAE_DIRECTORY_SIZE_BENCH`）
  - `reports_recursive_property_cost_windows`
  - `reports_the_cost_of_deleting_a_tree`
  - `reports_the_cost_of_unlinking_files`
  - `reports_the_cost_of_enumerating_children`、`reports_the_cost_of_crawling_a_tree`（`DAE_CRAWL_BENCH`）
- 未做：`NtQueryDirectoryFileEx` 进阶候选仍按需评估；`local/search.rs` 的 Windows 队列与 feeder 的队列是两段同构代码，若后续再出现第三个调用点再抽公共调度器。

### 11.2 标签卷能力改用 `FILE_NAMED_STREAMS`（§4，已落地）

- `tags.rs::volume_stream_support`（Windows）改为 `GetVolumePathNameW` → `GetVolumeInformationW` 读取 `FILE_NAMED_STREAMS`，结果按 `GetVolumePathNameW` 返回的卷根（而非盘符）缓存——挂载在目录上的卷因此不会与宿主卷共用缓存项；不再创建/写入/删除 `.dae-tag-probe-*`。Unix 保留 xattr 探针（没有等价的卷级标志）。
- `mark_stream_unsupported` 在 Windows 不再因单文件写失败污染整卷缓存：只读文件、受保护目录的失败按单文件结果汇报并回退索引；卷是否支持流由卷标志权威回答。
- 验证：`cargo test -p dae-core --lib fs::tags` 18 passed（`C:` NTFS 与 `TMP`/`TEMP` 指向 `K:` ReFS 两种环境）；`GetVolumePathNameW`/`FILE_NAMED_STREAMS` 在 `C:`（NTFS）与 `K:`（ReFS）均返回支持；新增用例把目录标记 READONLY 后调用 `stream_supported`，断言返回 true 且目录中不产生任何文件。本机没有 exFAT 卷，`FILE_NAMED_STREAMS` 对 exFAT 清零按 API 契约处理，未做真机写入验证。

### 11.3 图标/缩略图直出原始像素与普通文件夹共享缓存（§5，已落地）

- `windows_image.rs` 新增 `shell_image_bitmap` / `bitmap_to_rgba`（`GetDIBits` 后 BGRA→RGBA，返回 `ShellBitmap`），`shell_image_png`/`bitmap_to_png` 变成同一像素路径上的编码步骤。Windows 的 `icons::extract_decoded`、`extract_type_decoded` 与 `thumbnails::extract` 走原始 RGBA，不再 `image` crate 编码 PNG + Qt `QImage::fromData` 解码；`extract`（`data:` URL/菜单命令图标）仍保留 PNG。
- `ThumbnailImage` FFI 增加 `width/height/stride/raw/premultiplied`；`icon_image.h` 抽出 `raw_image`，图标与缩略图共用同一份 QImage 采纳逻辑。
- 文件夹共享缓存：Windows 新增 `folder_decoded`（`SHGetFileInfoW(SHGFI_USEFILEATTRIBUTES, FILE_ATTRIBUTE_DIRECTORY)` 的通用文件夹图标）。`source_for_entry` 增加 `plain_folder` 参数，由 Qt 模型按 `!read_only` 传入；普通目录返回 `image://fileicon/folder?size=...`，不进入 `CacheClass::Path` 的 128 槽 LRU；READONLY 的目录（自定义 `desktop.ini` 与用户已知文件夹）保持 per-path。
- 规则验证（本机，Win11 26340，`IShellItemImageFactory` 36 px，与临时普通目录逐像素比较）：`C:\Windows`、`System32`、`Users`、`ProgramData`、`Program Files` 均为通用文件夹图标；`Desktop`、`Downloads`、`Documents`、`Pictures` 不同，且这四者都带 DOS READONLY 位。该属性由枚举阶段直接给出，判定零额外 `stat`。
- 验证：`cargo test -p dae-core --lib fs::windows_image` 4 passed（新增原始位图用例）；`fs::icons` 20 passed；`fs::thumbnails` 17 passed；`cargo test -p dae-qt --lib` 272 passed（含新增的“plain folder 不物化路径”用例）；`cargo build -p dae-qt --lib` 通过（C++ 桥与 `icon_image.h` 一起编译）。
- 未做：含 1,000 个普通子目录的连续滚动 miss 数需要在 GUI 会话里用统计计数器采集；本次只固定了 URL 与缓存类的契约。
- 2026-12-18 补：类型图标与通用文件夹图标在请求超过 32 设备像素（150%–200%+ DPI）时，不再放大 `SHGetFileInfoW` 的 32 px 大图标——同一 `SHGFI_SYSICONINDEX` 改走 `SHGetImageList(SHIL_EXTRALARGE=48 / SHIL_JUMBO=256)` 拿原生帧（`icons/windows.rs::image_list_icon`，`Win32_UI_Controls` feature），16/32 px 及 image list 不可用时保持原回退。验证：`cargo test -p dae-core --lib windows_tests` 2 passed（新增 36/64 px 源帧尺寸与像素非空断言）。

## 12. P2 实施记录（2026-12-02）

### 12.1 大文件哈希的 Windows 顺序扫描提示（§6，已落地）

- `crates/dae-core/src/fs/hashing.rs::hash_file` 在 Windows 改用 `OpenOptions::read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)` 打开文件，告诉 Cache Manager 这是一次从头到尾的顺序流；不设大小门槛——文件长度只有打开后才知道，而该标志只是提示，小文件不产生额外代价。Linux 的 `POSIX_FADV_SEQUENTIAL` / `POSIX_FADV_DONTNEED` 路径不变。
- 为让“同一摘要循环、不同打开方式”可以 A/B，把原函数拆成 `hash_file`（打开）与 `hash_open_file`（摘要与进度）。
- 实测（本机，release，1 GiB、单遍 MD5 + SHA-1 + SHA-256、1 MiB 读缓冲、交替 7 轮中位数）：

| 卷 | plain `File::open` | `FILE_FLAG_SEQUENTIAL_SCAN` | 差值 |
|---|---|---|---|
| `K:` ReFS | 2,939.8 ms（348 MiB/s） | 2,936.5 ms（349 MiB/s） | −0.11% |
| `C:` NTFS | 2,950.9 ms（347 MiB/s） | 2,955.4 ms（346 MiB/s） | +0.15% |

- 两轮都在页缓存热态，差值在噪声内：该规模下墙钟由三个摘要的计算主导，标志改变的是冷读预读与缓存管理器策略，不是热读吞吐。验收中的“系统缓存变化”本机没有 RAMMap/缓存计数器，未做直接观测，因此不据此宣称吞吐收益；保留该标志是因为它把访问模式告诉内核、且无可测代价。
- 复现：`DAE_HASH_BENCH=<file> cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_hashing_a_large_file`。

### 12.2 内容搜索 `MmapChoice`（§6，结论：Windows 保留 `never()`）

- `local/content_search.rs::build_searcher` 在非 Linux 仍用 `MmapChoice::never()`；新增 `build_searcher_with_mmap`，让测量用例用完全相同的 searcher 配置做 A/B。
- 实测（本机 release，`auto` 与 `never` 交替 7 轮中位数，遍历同一批文件并统计匹配行）：
  - `K:/code/dae/crates`：272 个文件、15.6 MB；`never` 5.77 ms，`auto` 11.81 ms（**+104.7%**）；
  - `K:/code/dae`：19,183 个文件、5.1 GB；`never` 286.75 ms，`auto` 418.07 ms（**+45.8%**）。
- 收益为负之外，Windows 上文件被映射期间不能被其他进程删除或截断；源码树里的后台搜索会和构建/Git 操作抢锁。两条理由都指向保留 `never()`，判断已写进 `build_searcher` 的注释。
- 复现：`DAE_CONTENT_SEARCH_MMAP_BENCH=<dir> cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_mmap_content_search`。

### 12.3 目录监听：不引入 `ReadDirectoryChangesExW`（§7，结论：保留 `ReadDirectoryChangesW`）

- 按 §7 的门槛先测补丁成本：20,000 条目目录，`stat_named_children` 分别取 1 / 8 / 64 个名字，与同目录全量读取对比（release，7 轮中位数）：

| 卷 | patch 1 | patch 8 | patch 64 | 全量重读 | patch 64 / 重读 |
|---|---:|---:|---:|---:|---:|
| `K:` ReFS | 10.0 µs | 66.1 µs | 591.9 µs | 15,446.4 µs | 3.83% |
| `C:` NTFS | 35.8 µs | 167.8 µs | 1,455.2 µs | 15,202.3 µs | 9.57% |

- 补丁路径每次事件最多 64 个名字（`crates/dae-qt/src/model.rs:4180` 的 `PATCH_LIMIT`），超过即全量重读；事件还要经过 150 ms 防抖（同文件 `CHANGE_DEBOUNCE`）才进入补丁。因此 `ReadDirectoryChangesExW` 能省掉的上限就是“≤64 次 `symlink_metadata`”，即上表 0.6 ms（ReFS）/ 1.5 ms（NTFS）；而代价是自维护 Win32 监听线程、解析 `FILE_NOTIFY_EXTENDED_INFORMATION`、扩展 `UiEvent::DirectoryChanged` 负载并改造 Qt 补丁路径。
- 该 API 仅 NTFS 支持，ReFS 必须保留 `ReadDirectoryChangesW` 回退；本机 `C:` 与 `K:` 都在使用，意味着两套监听路径都要维护。
- 结论：收益相对 15 ms 重读与 150 ms 防抖 <10%，不抵复杂度，两个卷都继续走 notify 的 `ReadDirectoryChangesW`；决策写进 `create_directory_watcher` 的文档注释，避免重复评估。未改动监听生产代码。
- 复现：`DAE_WATCH_PATCH_BENCH=<dir> cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_patching_watched_children`。

### 12.4 验证

- `cargo test -p dae-core --lib fs::hashing`：3 passed、1 ignored（新增测量用例）。
- `cargo test -p dae-core --lib fs::local::content_search`：7 passed、2 ignored（新增测量用例）。
- `cargo test -p dae-core --lib fs::local::directory`：11 passed、2 ignored（新增测量用例）。
- 同一组用例在 `TMP`/`TEMP` 指向 `K:`（ReFS）时数量与结果相同，全部通过。
- 三个测量用例都是 `#[ignore]`，需要显式环境变量与 `--release` 复跑；本轮基准数据来自本机 `C:`（NTFS）与 `K:`（ReFS）。
- 未做：冷缓存 / Standby List 的直接计量（本机无 RAMMap 等工具），哈希一节只记录热缓存墙钟；`ReadDirectoryChangesExW` 未实施（见 12.3）。

## 13. P3 实施记录（2026-12-02）

### 13.1 Windows PGO A/B（§8）

- 本机 Ryzen 9 7940H / 39.2 GB / Windows 11 26340，rustc 1.100.1（LLVM 23.1.5），Qt 6.12.1 msvc2022_64，K: ReFS。训练负载为 `pgo.mjs train --seconds 90 --qt` 打开的 2,600 行自然序目录（滚动/搜索/切换视图）；profile 49,001 functions / 18,863,328 counts / 13.6 MiB。
- 启动（`DAE_STARTUP_PERF=1`，7 轮交替）：2,600 行 PGO 慢 4–9 ms（`first-frame` 配对中位 +5.34 ms，6/7 轮更慢）；120,000 行符号翻转、无一致方向。**启动无可测收益**。
- 完成重排（120,000 行自然序，7 轮交替）：`sort` **55.8 ms → 45.9 ms（−17.7%）**，基线 51.6–61.0、PGO 43.7–48.7，两组不重叠；`permute` 6.7 → 7.0 ms（噪声）；`reset` 40.3 → 37.7 ms（分布重叠）。旧 119,990 行 +3.5% 退化**已消失**，因为新语料覆盖了 `DirectoryListModel::start_worker_sort`。
- 2,600 行目录的 `sort` 只有 0.9 → 0.7 ms（亚毫秒），不能作为收益口径；收益来自 120,000 行的完成重排。

### 13.2 clang-cl C++ profile（§8）

- 官方 LLVM 23.1.7 的 `clang-cl` / `lld-link` 与 rustc 同为 LLVM 23；clang-cl 目标 `x86_64-pc-windows-msvc`，与 Qt 6.12.1 的 MSVC 预编译 DLL 使用同一 ABI 与导入库。cxx-qt 桥、`cpp/` 桥接与 QML AOT 单元编译、训练、merge、`-Cprofile-use` 构建和应用启动全部通过。
- 代码：`scripts/opt/lib.mjs::profiledCxxEnv` 在 Windows 按 PATH → `C:\Program Files\LLVM\bin` → `DAE_LLVM_DIR` 查找同 LLVM 主版本的 `clang-cl`；`crates/dae-qt/build.rs` 与 `apps/dae/build.rs` 接受 `is_like_clang_cl()`；`pgo.mjs status` 在 Windows 也打印 C++ profile 选择。
- CI：`release.yml` 的 Windows Qt 腿在 PGO 训练前下载官方 LLVM 23.1.7 的 `clang+llvm-…tar.xz`，解压到 `%RUNNER_TEMP%\llvm-23.1.7` 并把 `bin` 加入 `GITHUB_PATH`；安装失败只发 warning，训练回退 MSVC，不阻塞发布。
- 合并：clang 23 的 C++ 插桩写压缩 profraw，rustup 的 `llvm-profdata`（未带 zlib）拒绝读取；`pgo.mjs merge` 现在检测该错误并回退到 PATH 上同 LLVM 主版本的 `llvm-profdata`。
- 实测：C++ 半进 profile 后 `Total functions` **49,001 → 85,908**，profdata 13.6 → 23.1 MiB，`--covered` 中有 3,859 个 MSVC 修饰名（含 `dae_qt` 桥与 QML AOT）；迁移后二进制 120,000 行 `sort` 43.0 → 34.8 ms（−19.1%，两组不重叠），启动仍平线。
- 已知无害告警：生成的 QML cache loader 在 profile-use 时报 `function control flow change detected (hash mismatch) [-Wbackend-plugin]`，因训练与正式构建的 QML 单元不同，计数被丢弃。

### 13.3 验证

- `bun scripts/opt/pgo.mjs status --qt`：无 clang-cl 时打印 `no matching clang`；PATH 含 LLVM 23.1.7 时打印 `C++ profile K:\llvm-23.1.7\bin\clang-cl.exe`。
- `cargo build -p dae-qt` 以 clang-cl 编译通过（37 个 clang-cl 调用、无 profile 警告），生成对象的 `llvm-nm` 可见 `__llvm_profile_runtime_user`。
- `pgo.mjs train --seconds 45 --qt` + `pgo.mjs merge`（zlib 回退生效）+ `pgo.mjs build --qt` 全链路通过；产物启动到 `qml-first-list` 并完成 2,600 行重排。
- 详细数据、复现命令与本机 PATH/vcruntime 陷阱见 [`../pgo-bolt.md`](../pgo-bolt.md) §10。

