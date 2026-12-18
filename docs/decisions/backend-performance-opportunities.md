# 后端性能机会清单（dae-core 与 Qt 桥接层）

> **日期：2026-12-16 · 基线：`8e39e74` · 状态：§1–§5 已实施并验证（§1 见 §9，§2 于 2026-12-17 见 §10，§3 于 2026-12-17 见 §11，真实 C: release 提权 USN 首扫与 K: ReFS journal 已通过，真实 ReFS 并行 crawl 已补测；§4 于 2026-12-17 见 §12；§5 于 2026-12-17 见 §13）；§6 已实测与收口（2026-12-17 见 §14）**
>
> 范围：`crates/dae-core`、`crates/dae-qt` 的模型/桥接热路径与平台后端；`qml/` 视图层不在此列（见 [`qml-performance-opportunities.md`](qml-performance-opportunities.md)）。
> 与 [`windows-optimization-opportunities.md`](windows-optimization-opportunities.md)、[`windows-performance-opportunities.md`](windows-performance-opportunities.md)、[`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md) 互补：已落地基线与已实测否决的方向不再重复；每一项先量出同机基线，再决定是否实施。

---

## 0. 结论先行

### 0.1 已落地基线（不重复改造）

- [`windows-optimization-opportunities.md`](windows-optimization-opportunities.md) 的 P0–P3 已于 2026-12-08 全部落地（`774be92`、`7b3513d`、`d85ac2c`、`7110021`）：USN 首搜回退/游标持久化/ReFS 混合索引、回收站直读 `$I`/`$R` 与批量 `IFileOperation`、Cloud Files 属性与缩略图防误下载、`IExplorerCommand::EnumSubCommands`/传统 `IContextMenu`/`Directory\Background`、异步 Share 与 `SHOpenFolderAndSelectItems`、虚拟文件 OLE 拖出、系统监听并回主窗口消息循环、WSL 注册表零进程枚举与驱动器补全、Windows Search 谓词下推与遍历批量归并、提权命名管道、MSIX 清单与 Minidump。`docs/decisions/README.md` 里该文档的状态行已同步回填。
- 目录枚举（`FIND_FIRST_EX_LARGE_FETCH` / `getdents64` + `statx`）、回收站视图扫描、复制（`CopyFile2`/ReFS 块克隆/`copy_file_range`/`FICLONE`）、标签卷能力直读、图标与缩略图直出像素、内容搜索 30 天持久缓存 + 并行 walk、目录大小/查重/空间分析 rayon 并行、预览有界读 + `spawn_blocking`、Windows 后端启动数据源 < 5 ms（[`../qml-aot.md`](../qml-aot.md) §23）。
- Linux 启动项已实测收口（[`linux-qt-startup.md`](linux-qt-startup.md)）：字体预热无收益、RHI 保持 OpenGL、PGO 覆盖完成。

### 0.2 机会总览

| # | 优先级 | 机会 | 主要文件 | 现状瓶颈 | 先量什么 / 验收 |
|---:|---|---|---|---|---|
| 1 | **P0（已实施，见 §9）** | 文件索引名字查询全表 `LIKE` + 单连接锁 | `crates/dae-core/src/fs/file_index/store.rs`、`search.rs` | `lower(name) LIKE '%…%'` 无索引逐行求值；`query()` root 不下推；单 `Mutex<Connection>` 长查询堵写 | 约 80 万行索引测常见/罕见/无命中/CJK/高级查询 p50/p95，及查询期间 USN `upsert` 等待 |
| 2 | **P1（已实施，见 §10）** | 图片缩略图无持久磁盘缓存，解码并发固定 2 | `crates/dae-core/src/fs/thumbnails/windows.rs`、`crates/dae-qt/cpp/image_provider.cpp`、`jpeg_thumbnail.cpp` | 只有视频有 `thumbnail-cache`；图片只进 256 项内存 `QCache`；2 线程按 MF 4K 视频标定 | 1,200 张图片目录的网格冷进入、重启重进、滚动 CPU 与 >16.7 ms 帧间隔 |
| 3 | **P1（已实施，见 §11）** | USN 首次/重置全盘 MFT 扫单线程且整树驻内存 | `crates/dae-core/src/fs/file_index/usn.rs` | `sweep()` 单线程 → 内存 `FrnTree` → 批量写库；ReFS `crawl_volume` 串行 BFS；1 MiB 缓冲未复测 | 复测 C: 首扫时间/峰值内存；改后可续扫、同机对比 |
| 4 | **P2（已实施，见 §12）** | FilterMenu 筛选变更触发整目录重读 | `crates/dae-qt/src/model.rs` | `set_filters` → `reload()` → 重新枚举；未过滤行不保留 | 12 万行本地与 SMB/SFTP 目录切 kind/modified/size/name 的就绪延迟 |
| 5 | **P2（已实施，见 §13）** | 传输全局槽位未按主机分组；单文件字节级续传缺后端 | `transfer-queue-slots.md`、`transfer-control.md` | 4 槽全局共享；SMB/SFTP/FTP 缺按偏移续写、部分后端 flush 不返回服务端最终错误 | 同主机 4 并发 vs 分主机并发的墙钟/吞吐；续传重复字节数 |
| 6 | **P3（已实测，见 §14）** | 存量小项（watcher 补丁规划、标签补丁已修；PTY 缓冲无收益保留 16 KiB） | `crates/dae-core/src/pty.rs`、`crates/dae-qt/src/model.rs` 等 | 见 §6 | watcher 64 新子项 315 → 5.4 ms；标签 12 万全缓存 × 18 批 608 → 50 ms；PTY 16 KiB vs 64 KiB 无差异 |

---

## 1. 文件索引名字查询：全表 `lower(name) LIKE` 扫描与单连接串行

> **状态：已实施并实测（2026-12-16），实施记录与前后数字见 §9。**

### 现状与根因

1. `crates/dae-core/src/fs/file_index/store.rs:287` 的 `query()` 与 `:329` 的 `query_advanced()` 都靠 `name_scan_sql()`（`:720`）拼出 `SELECT path FROM entries WHERE lower(name) LIKE ?1 ESCAPE '\'`。`name` 上没有索引（唯一显式索引是 `entries_frn`，`store.rs:125`；`path` 是主键），`lower(name)` 还逐行求值。
2. `query()` **没有把 root 条件下推 SQL**：扫表后在 Rust 里逐行 `is_under` 过滤并累计到 `limit`。`query_advanced()` 只在单 root 时把子树前缀放进 WHERE，名字谓词仍是 `lower(name) LIKE`，多 root 也退回 Rust 过滤。常见词能靠 `limit` 早停，**无命中或罕见词要扫完整张表**；本机 `C:` 索引规模在 [`windows-performance-opportunities.md`](windows-performance-opportunities.md) 的 `sweeps_a_real_ntfs_journal` 记录中是 788,664 节点。
3. `Store` 是单个 `Arc<Mutex<Connection>>`（`store.rs:74`），查询全程持锁（`:592` `lock()`）。WAL 只解跨连接读写，不解除进程内这把锁：一次长查询会把 USN watcher 的 `upsert` 和其他查询一起堵住。
4. 调用点是 `crates/dae-core/src/fs/search.rs:207`（`file_index::query(root, &text, INDEX_QUERY_LIMIT)`）与 `:323`（`query_advanced`）：每次搜索只要目录处于已覆盖 root 下都会走这条路径。

### 优化方向

1. 预折叠列（如 `name_folded`，写入时按现有 `fold()` 规则填充）或 FTS5 `trigram` 虚表支持子串；注意 trigram 对 < 3 字符查询需回退，先确认 `rusqlite` 内置 SQLite 版本支持。
2. `query()` 与 `query_advanced()` 统一把 root 子树条件下推 SQL，保留现有 `limit` 早停语义。
3. 解掉查询对写锁的阻塞：WAL 下用独立只读连接（或查询前后短暂持锁 + `Connection::interrupt_handle` 取消），让 USN watcher 的批量 upsert 与搜索并行。

### 实测与验收门槛

- 先在真实规模索引（约 80 万行）上测：常见词、罕见词、无命中、CJK、`query_advanced` 带 `ext:`/`size:`/`dm:` 各一组，记录 p50/p95；同时记录查询期间 USN `upsert` 的等待时间。
- 验收：无命中查询不再扫全表（以基线设具体门槛）；查询期间 upsert 不再被整段查询阻塞；索引构建/增量更新吞吐不退化；现有 `file_index` / `search` 单测全过（含多 root、case folding、`limit` 早停）。

---

## 2. 图片缩略图：没有持久磁盘缓存，解码并发被视频调成 2

> **状态：已实施并实测（2026-12-17），实施记录与实测数字见 §10。**

### 现状与根因

1. 只有**视频**首帧写了 `%LOCALAPPDATA%\<app>\thumbnail-cache`（`crates/dae-core/src/fs/thumbnails/windows.rs:11-12`，常量 `:31-33`，`cache_root()` `:62-70`）。进程内图片缩略图（EXIF 内嵌 JPEG：`crates/dae-qt/cpp/jpeg_thumbnail.cpp`；WIC PNG：`crates/dae-qt/cpp/image_provider.cpp` 的 WIC 路径；Shell 回退）只进进程内 `QCache`（`image_provider.cpp:45` 256 项，`:256-263`），重启或超过容量就重解。
2. 缩略图 `QThreadPool` 固定 2 线程（`image_provider.cpp:46-50` 的 `kThumbnailThreads`），注释写明这是按 Media Foundation H.264 1080p/4K 视频测出来的（8 并发 4K 解码比串行慢一倍，4 并发也比 2 慢），并不适合作为 3–7 ms 量级 WIC PNG / 亚毫秒 EXIF 图块的并发上限。
3. [`listing-selection-costs.md`](listing-selection-costs.md) 已把“缩略图解码”标为继续压网格进入 CPU 的最大单项，需要“缩略图磁盘缓存或并行解码管线”。此后落地的 `2a1446d`（WIC PNG）、`704a759`（EXIF JPEG）、`0184a56`（D3D11 视频）降了单张成本，但**图片持久缓存与并发拆分还没做**。

### 优化方向

1. 把现有 `DAE1` 私有缓存格式扩展到 WIC/EXIF 图片图块：键至少含 `path + source mtime + source size + 目标框`（必要时加解码器版本）；写入沿用原子替换，读命中直接返回像素。
2. 图片与视频分开限并发（或按任务类型选线程数）：MF 视频维持实测最优的 2；小图解码单独测 2/4/N 的进入与滚动 CPU/掉帧，再定上限。
3. 视频/图片持久缓存现共用 512 MiB 容量上限（§10.5）；HEVC/AV1 在 D3D11 视频设备报告对应硬解 profile 时走 MF 硬解（§10.6），超过 4096 px 或缺少硬解 profile 的视频仍回退 Shell。

### 实测与验收门槛

- 语料沿用 [`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md)、[`grid-view-prewarm.md`](grid-view-prewarm.md)：1,200 张图片目录，测首次进入网格 CPU、退出重进、重启进程后重进、网格滚动 2 s 的帧间隔（>16.7 ms 次数）与 CPU；图片集包含 1024×1024 PNG、2048×2048 EXIF JPEG 与无 EXIF 大 JPEG。
- 验收：重启后重进网格不再重复解码整屏（缓存命中路径）；图片并发调整后冷进入 CPU 下降且滚动无新增 >16.7 ms 间隔；改 mtime 后重解码，无陈旧缩略图。

---

## 3. USN 首次建库 / 日志重置仍是单线程全盘 MFT 扫

> **状态：已实施并验证（2026-12-17；2026-12-18 补测真实 ReFS 并行 crawl）；真实 C: release 首扫、K: ReFS journal 提权实测与 K: ReFS 临时子树并行 crawl 均通过；实施与实测记录见 §11。**

### 现状与根因

1. 游标持久化（`7b3513d`）只让“重启且 journal 未重置”的路径增量追平；首次运行（无游标）与 journal 回绕/重建走 `resweep`（`crates/dae-core/src/fs/file_index/usn.rs:806`）→ `populate_volume`（`:386`）→ `sweep`（`:520`）。
2. `sweep()` 单线程循环 `FSCTL_ENUM_USN_DATA`，把整卷 record 收进内存 `FrnTree`，结束后一次性 `upsert_tree` 写 SQLite（`UPSERT_BATCH = 5_000`，`:79`）；ReFS 无 MFT 枚举时退回 `crawl_volume`（`:435`）串行 BFS。
3. 旧数字 78.1 s / 788,664 节点是在 `IO_BUFFER_BYTES = 64 KiB` 时测的；现在是 1 MiB（`usn.rs:70`），**尚未复测**。非提权进程打不开卷句柄时 `usn::capable` 为假，整卷交给 `feeder` 全树并行 crawl（`file_index/mod.rs:173-179`、`feeder.rs:92-98`），代价同样高但受权限限制。

### 优化方向

1. 先复测 1 MiB 缓冲下的首扫/重置扫耗时；确认仍是大头再动。
2. 扫描可续：持久化当前 `StartFileReferenceNumber`/已处理批次，进程中断或重启后从断点继续，而不是整卷重来。
3. 降低峰值与串行段：不再整棵树驻内存（分批把节点/父子关系落临时表或分批解析路径），解析与写库流水化；ReFS crawl 复用并行 `FindEntries` 遍历。
4. 非提权路径可评估用平台索引（Windows Search）做初始种子，减少整树 crawl；不做降级保证。

### 实测与验收门槛

- `DAE_USN_SWEEP_ROOT=C:\ cargo test -p dae-core sweeps_a_real_ntfs_journal -- --ignored` 在 1 MiB 缓冲下重新记录节点数与墙钟；对照复测首次运行内存峰值。
- 改动后同机对比首扫时间/峰值内存/中断后恢复行为，并确认重启增量路径、ReFS 卷、非提权 feeder 路径不退化；现有 USN/store 单测全过。

---

## 4. 筛选条件变更触发整目录重读

> **状态：已实施并实测（2026-12-17），实施记录与实测数字见 §12。**

### 现状与根因

1. `crates/dae-qt/src/model.rs:3113` 的 `set_filters()` 更新 `RowFilter` 后直接 `self.reload()` → `load(path)` → `open_streamed_listing`，把目录从磁盘/网络重新枚举一遍。`keep_visible()`（`:3610`）只在批次插入时过滤，`instant_filter` 才是纯内存过滤；FilterMenu 的 kind/modified/size/name 不在此列。
2. 本地 120,000 行枚举约 50.71 ms（[`listing-shell-costs.md`](listing-shell-costs.md) 基线），再加 model reset 与可见 delegate 重建；SFTP/SMB/WebDAV 上每次调筛选就是一次完整网络列举。
3. 之前未做是因为“过滤在插入期丢行，内存重过滤是另一套架构”（[`listing-shell-costs.md`](listing-shell-costs.md) §11.7），主要成本是保留未过滤行的内存与 watcher/刷新/选区不变量。

### 优化方向

- 模型保留有界/仅远程的未过滤行缓存，筛选变化在 worker 上重跑 `keep_visible` 并差量更新；`show_hidden`/类型/时间/大小/名字走同一条内存路径。若内存顾虑大，先只对远程视图与中小目录启用。

### 实测与验收门槛

- 测 120,000 行本地目录与一个 SMB/SFTP 目录上依次切 kind/modified/size/name 筛选的“列表就绪”延迟；对比现状。
- 验收：筛选切换不再重新枚举（网络请求数为 0 或明显下降）、选区/滚动/监听补丁/重命名等行为不退化；大目录内存峰值有上限并有回归用例。

---

## 5. 传输：按主机/后端分组限并发与单文件字节级续传

> **状态：已实施并实测（2026-12-17），实施记录与实测数字见 §13。**

### 现状与根因

- 传输槽位全局共享（[`transfer-queue-slots.md`](transfer-queue-slots.md) §2 定为 4）；§4 明确留了“如果实测发现同盘/同主机并发互相踩踏，下一步按 `vfs` 后端/主机分组限并发”，未实施。
- 单文件字节级续传仍缺后端“按偏移续写”：`open_append` 需要 6 个后端各写一遍，并需要跨进程持久化记录（[`transfer-control.md`](transfer-control.md) §6）；WebDAV 上传缺 `finish()`（[`p1-integrations.md`](p1-integrations.md)）。受影响的是大文件中断后重传的字节数，不是成功路径吞吐。

### 优化方向与门槛

- 先做争用测量：同一 SMB/SFTP/云主机 4 并发 vs 分主机并发的大文件传输墙钟与吞吐；确认互相踩踏后再按 host/后端分组限并发（FIFO + 令牌桶不变）。
- 字节续传按 [`transfer-control.md`](transfer-control.md) 的计划执行：持久化记录 + 各后端 `open_append`/`finish` 补齐，验收看取消后续传的重复字节数与校验正确性。

---

## 6. 存量小项（已实测，2026-12-17，记录见 §14）

- **终端重输出（已测，保留 16 KiB）**：输出按帧合并后 10 万行 CPU 3.09 → 2.30 s（[`listing-shell-costs.md`](listing-shell-costs.md) §10.5），剩余在 PTY 读取与网格解析。试过读缓冲 64 KiB：真实 10 万行负载下输出唤醒仍约 100,000 次、进程 CPU 无下降（§14.2.3），保留 16 KiB，不改读循环/批读。
- **watcher 刷新路径（已量并修）**：`stat_named_children` 64 个名字在 12 万条目目录 0.60 ms、3.58 万条目 0.57 ms，对比全量重读 80.3 / 22.9 ms（§14.2.1）；同时修掉 `plan_patch` 对每个未命中名字扫全表的残留 `O(新子项 × 行数)`，64 个新子项 315 → 5.4 ms。`ReadDirectoryChangesExW` 仍保持否决（[`windows-performance-opportunities.md`](windows-performance-opportunities.md) §12.3）。
- **标签补丁（已量并修）**：`decorate_tags` 不再每批重建 `by_name`（仅标签缓存非空时）；12 万全量缓存 × 18 个流式批 608 → 50 ms（§14.2.2）。
- **`layoutChanged` 替代 reset**：单轮阻塞已 ≤22 ms，且需要 `cxx-qt` 没有的 `changePersistentIndexList`（§10.6），暂不做。
- **`data()` 逐次格式化**：量过两头都亏（§7），不要重做。
- **`NtQueryDirectoryFileEx`**：Windows 进阶候选仍标“按需评估”（[`windows-performance-opportunities.md`](windows-performance-opportunities.md) §11.1）；目录枚举已 13.7 ms / 35,803 条，优先级低。

---

## 7. 已实测否决 / 不要回头

- 通用 IO 换 IOCP/io_uring（[`completion-io.md`](completion-io.md)）；`COPY_FILE_NO_BUFFERING` 慢 30%–47%；内容搜索 `MmapChoice::auto()`；`ReadDirectoryChangesExW` 增量补丁。
- 主列表加 `QSortFilterProxyModel`（过滤/排序已在 Rust 模型内）；Linux 字体预热（无收益）与 Vulkan RHI（更慢）。
- PGO/BOLT 对启动无可测收益（[`../pgo-bolt.md`](../pgo-bolt.md)）。
- QML 视图层剩余项归 [`qml-performance-opportunities.md`](qml-performance-opportunities.md) 的 P1–P3 手测记录，不在本文范围。

---

## 8. 建议顺序

1. **先量**（都不改代码）：§1 已完成（见 §9）；§2 图片网格冷进入/重启重进 CPU；§3 1 MiB 缓冲后的 C: 首扫时间与内存。§6 的 watcher/标签补丁/PTY 缓冲已于 2026-12-17 补测（见 §14）。
2. 若确认收益：§2（图片磁盘缓存 + 并发拆分）→ §3（可续扫/流式/并行）→ §4（内存重过滤，先远程/中小目录）→ §5（有争用数据后）。
3. 每项按仓库惯例先写/补本目录中的实测记录，同机成对 A/B，无正收益或正确性退化即回退。

---

## 9. §1 实施与实测记录（2026-12-16）

### 9.1 改动

- **折叠列与迁移**（[`store.rs`](../../crates/dae-core/src/fs/file_index/store.rs)）：`entries` 新增 `name_folded` / `path_folded`，写入时由 `fold()` 生成（Windows/macOS 转小写、Linux 原样），旧库在 `migrate()` 单个事务里 `ALTER TABLE` 回填并重建索引；使用 `ON CONFLICT(path) DO UPDATE`（不再是 `INSERT OR REPLACE`）保留 rowid。
- **FTS5 trigram 索引**：`entries_name_fts(name_folded, content='entries', content_rowid='rowid', detail='none', tokenize='trigram case_sensitive 1')`。`detail=none` 不存位置表；`query()` 用查询串的全部 trigram（`"abc" AND "bcd" ...`）作 `MATCH` 取超集，再由 `name_folded LIKE ? ESCAPE '\'` 校验字面量、转义与相邻顺序，因此 `%`/`_`/引号/CJK 不依赖 FTS5 内建 LIKE 转换的转义行为。少于 3 个 Unicode 字符时不能形成 trigram，退回 `name_folded` 顺序扫描（`NOT INDEXED`）。
- **`query_advanced()`**：同一套 FTS 收窄用于每个 DNF 分支——从分支的 `PositiveLike` 模式里提取最长的字面量连续段（>=3 字符），拼成 trigram AND 查询；只要有一个 OR 分支取不出 >=3 字符的字面量就不启用 FTS，整条退回 `name_folded` 扫描。分支的 LIKE/NOT LIKE 谓词始终保留在 SQL 里做精确判定。
- **root 条件下推**：`query()` / `query_advanced()` 都把全部 roots 转成 `path_folded` 前缀范围谓词（精确等于 root 或 `root + sep` 前缀区间，上界由前缀末字节 +1 得出），不再在 Rust 里逐行 `is_under`（也省掉每行两次 `fold` 分配）。不建 `entries_path_folded` 索引：有索引时短查询会被规划成随机回表（实测 80 万行下 `zz` 从 ~0.09 s 恶化到 ~3 s），且明显拖慢批量写入；root 谓词作为过滤条件留在 SQL。
- **读写分离**：WAL 可用时 `Store::open` 另开一个只读连接供 `query()` / `query_advanced()` / `covered_roots()` / `volume_cursor()` / `path_of_frn()` 使用，写连接只做事务；WAL 不可用或只读连接打开失败时读者复用写连接（与原行为一致）。
- **索引维护**：不用触发器；`upsert()` / `rename()` 通过写连接上的临时表 `entries_stage`（`PRAGMA temp_store=MEMORY`、`WITHOUT ROWID`）批量完成：先查旧 `(rowid, name_folded)`，只对名字变化的行发 FTS `'delete'`，再 `INSERT ... SELECT ... ON CONFLICT DO UPDATE`，最后只为新行/改名行 `INSERT INTO entries_name_fts(rowid, name_folded)`。`remove()` / `remove_path()` / `forget_root()` 在删除前按 rowid + `name_folded` 发 FTS `'delete'`。
- **基准**：`store.rs` 内 `#[ignore]` 基准 `reports_name_query_costs`（80 万条合成目录）：`cargo test -p dae-core --lib --release reports_name_query_costs -- --ignored --nocapture`。

### 9.2 实测（同机 release，800,000 行，7 次中位）

| 项目 | 实施前 | 实施后 | 变化 |
|---|---:|---:|---:|
| 建 80 万行（seed，含夹具生成） | 14.67 s | 13.48 s | 同量级，无退化 |
| `query("report")`（命中 800） | 118.31 ms | **0.35 ms** | ~338× |
| `query("needle")`（命中 80） | 120.33 ms | **0.12 ms** | ~1000× |
| `query("zzzz-no-such-name")`（0 命中） | 118.07 ms | **0.32 ms** | ~369× |
| `query("文档")`（2 字，回退扫描，limit 1000） | 73.79 ms | 53.69 ms | −27%（仍为扫描） |
| `query("im")`（早停命中 1000） | 0.54 ms | 0.30 ms | ~1.8× |
| `query("zz")`（2 字，0 命中，回退扫描） | 118.16 ms | 87.07 ms | −26%（仍为扫描） |
| `query_advanced("ext:txt report")`（800 命中） | 255.62 ms | **0.39 ms** | ~655× |
| `query_advanced("ext:png zzzz-no-such-name")`（0 命中） | 268.80 ms | **0.25 ms** | ~1075× |
| 无命中查询进行中的单行 upsert（median / max） | 118.17 / 127.11 ms | **0.19 / 12.08 ms** | 写不再被长查询阻塞 |

（中间版本曾因 `UPDATE ... FROM` 被规划成对 `entries` 的全表扫描，seed 一度升到 64 s / 32.9 s；改成相关标量子查询 + `WITHOUT ROWID` 内存 stage 后回到基线。表中只取最终版本。）

### 9.3 测试与检查

- `cargo test -p dae-core --lib fs::file_index -- --test-threads=1`：53 passed，5 ignored。
- `cargo test -p dae-core --lib fs::search:: -- --test-threads=1`：8 passed。
- 新增/改写的单测：
  - `trigram_query_matches_the_same_rows_as_a_folded_substring`（含 `%`/`_`/引号/CJK/2 字符回退，与全量 `fold` 子串对照）；
  - `advanced_queries_keep_like_semantics_with_trigram_narrowing`（`ext:` 交集、OR 分支、排除、`%` 字面量、短字面量分支整体回退）；
  - `root_filter_matches_is_under_across_roots_and_siblings`（子目录 / 兄弟前缀 / 尾分隔符 / 多 root / 大小写按平台）；
  - `replacing_a_row_keeps_its_rowid_and_updates_the_trigram_index`；
  - `migrating_old_rows_backfills_folded_columns_and_trigram_index`；
  - `reader_queries_do_not_block_the_writer`（读者停在回调里时写连接可提交）。
- `rustfmt --edition 2024 --check crates/dae-core/src/fs/file_index/store.rs` 通过。

### 9.4 边界与后续

- 少于 3 个 Unicode 字符的查询（如 2 字中文词「文档」、`zz`）无法使用 trigram，仍是 `name_folded` 全表扫描（比旧 `lower(name)` 扫描快约 26%；2026-12-18 起只读连接启用 SQLite mmap，再降约 56%–57%，见 §9.5）。
- `query_advanced()` 的某个 OR 分支没有 >=3 字符字面量时不使用 FTS；这是正确性优先的回退。
- 旧库升级首次打开需要回填 `name_folded`/`path_folded` 并 `rebuild` FTS；本次只有小样本单测验证正确性，未在真实大库计时，上线前应在本机索引上测一次首开耗时。
- root 过滤是不带索引的 SQL 谓词（`path_folded` 前缀范围），FTS 命中集和短查询扫描都在行上求值。若未来短查询或超大索引的子目录搜索成为瓶颈，再评估覆盖索引或按 root 分表，而不是恢复 `entries_path_folded` 索引。

### 9.5 短查询全表扫描：SQLite mmap（2026-12-18）

- **改动**（[`store.rs`](../../crates/dae-core/src/fs/file_index/store.rs)）：`Store::open` 的写连接与 `open_reader` 的只读连接在打开后执行 `PRAGMA mmap_size = 1 GiB`（`enable_mmap`，失败只记 debug，不阻止打开）。短于 3 字符的 `query()` 回退扫描和无长字面量的 `query_advanced()` 全表扫描改为直接读取映射页，不再经 SQLite 默认小页缓存逐页拷贝；未改 schema、索引或写入路径。数据库文件仍由 SQLite 自己的 WAL/锁管理，不涉及内容搜索对用户文件 `mmap` 的文件锁定问题。
- **实测**（同机 release，800,000 行，7 次中位；改动前为前一提交构建的 release 二进制，改动后为当前构建；`cargo test -p dae-core --lib --release reports_name_query_costs -- --ignored --nocapture`）：

| 查询 | 改动前 | 改动后 | 变化 |
|---|---:|---:|---:|
| `query("文档")`（2 字，回退扫描，limit 1000） | 69.59 ms | **30.52 ms** | −56% |
| `query("zz")`（2 字，0 命中，回退扫描） | 111.80 ms | **48.32 ms** | −57% |
| `query("im")`（早停命中 1000） | 0.39 ms | 0.39 ms | 同量级 |
| `query("report")` / `query_advanced("ext:png …")`（FTS 路径） | 0.44 / 0.33 ms | 0.50 / 0.35 ms | 噪声内 |
| 无命中查询进行中的单行 upsert（median） | 0.21 ms | 0.23 ms | 写仍不被阻塞 |

  seed 800k 行 15.90 s → 16.74 s（单次运行波动，写入路径未改，不据此宣称差异）。
- **检查**：`cargo test -p dae-core --lib fs::file_index -- --test-threads=1`：60 passed / 0 failed / 9 ignored；`cargo test -p dae-core --lib fs::search:: -- --test-threads=1`：8 passed；`rustfmt --edition 2024 --check crates/dae-core/src/fs/file_index/store.rs` 通过。

---

## 10. §2 实施与实测记录（2026-12-17）

### 10.1 改动

- **共享 DAE1 缓存层**（[`cache.rs`](../../crates/dae-core/src/fs/thumbnails/cache.rs)，经 [`thumbnails.rs`](../../crates/dae-core/src/fs/thumbnails.rs) 暴露 `load_cached_image` / `store_cached_image`）：
  - 沿用 20 字节头（`DAE1` + width/height/stride/flags）+ 原始像素。图片写入最终目标长边像素，命中后直接返回图，不再解码或缩放。
  - `flags` 位 0 表示预乘 alpha，位 1 表示 BGRA 字节序，其余位视为损坏；视频条目仍写 `flags=0` 的 RGBA，视频缓存键保持不变（旧视频缓存继续有效）。
  - 图片键为 `path + 目标边长 + mtime_ms + source_size + decoder_version` 的 MD5（解码/缩放输出变化时由调用方递增版本，当前 `image-v1`）。缓存根每进程只解析一次：Windows 仍是 `%LOCALAPPDATA%\com.melaine.dae\thumbnail-cache`，其他平台为 `dirs::cache_dir()/com.melaine.dae/thumbnail-cache`。
  - 写入仍是同目录临时文件 + rename 原子发布；创建/写入/重命名失败静默当 miss，不影响已解码结果。
- **Qt 桥接**（[`icons.rs`](../../crates/dae-qt/src/icons.rs)）：新增 `dae_qt_load_cached_image` / `dae_qt_store_cached_image`；`ThumbnailImage` 增加 `bgra`，命中按记录的 RGBA/BGRA 与预乘标志直接构造 `QImage`。
- **provider**（[`image_provider.cpp`](../../crates/dae-qt/cpp/image_provider.cpp)）：
  - 本地进程内解码分支（WIC PNG、EXIF JPEG、Qt `QImageReader` 回退）在内存 `QCache` miss 后先查磁盘缓存；解码/缩放完成后回写最终图。常见的 `Format_RGB32` / `Format_ARGB32` 直接按 BGRA 落盘，不做 RGBA 转换（其他格式才转换）。
  - 线程池拆分：后缀属于 `QImageReader::supportedImageFormats` 的图片请求（含远程图片）走独立 `imagePool`（6 线程）；Media Foundation 视频、Shell 等系统缩略图及无后缀/不可声明后缀留在 2 线程 `systemPool`，沿用 4K H.264 实测最优值。
- 图片与视频共用 §10.5 的 512 MiB DAE1 缓存上限；HEVC/AV1 ≤4096 px 在 D3D11 硬解 profile 可用时走 §10.6 的 MF 路径，>4096 或缺少对应硬解 profile 的编码仍走 Shell。

### 10.2 实测（同机 release，1,200 张图片）

语料：`K:/dae-listing-bench/images-mixed`，共 1,200 张 = 400×1024×1024 PNG + 400×2048×2048 EXIF JPEG（160 px 内嵌缩略图）+ 400×2048×2048 无 EXIF JPEG（硬链接复用内容；原 `images` / `jpg-only` / `png-only` 未改动）。窗口 1180×780、120 Hz；流程：列表启动 → `Ctrl+2` 进网格，用 `GetProcessTimes` 取进程 CPU、20 ms 轮询缓存文件统计可见屏 35 张的就绪时间，并用 PresentMon 采主 swapchain 帧间隔；`Ctrl+1` 离开后再进；连续 140 次滚轮滚动 2 s。基线为改动前的本机 release 二进制（图片缩略图路径自 `0184a56` 未变）。

**并发拆分（冷缓存，每组 1 次）**

| 图片 worker | 可见屏 35 张就绪 | 滚动帧数 / >16.7 ms 次数 | 滚动最大间隔 | 冷进入 CPU |
|---:|---:|---:|---:|---:|
| 2 | 122.5 ms | 243 / 0 | 9.4 ms | 0.375 s |
| 4 | 61.1 ms | 243 / 0 | 9.9 ms | 0.375 s |
| 6 | **41.0 ms** | 243 / 0 | 10.1 ms | 0.328 s |
| 8 | 41.1 ms | 243 / 0 | 11.7 ms | 0.359 s |

就绪时间在 6 线程后不再下降（8 线程反而略增滚动最大间隙），冷进入 CPU 的组间差异在运行噪声内（同量级解码 CPU 主导）；取 **6**。

**冷/重启对比（每项 3 次中位）**

| 场景 | 网格进入 CPU | 滚动 2 s CPU | 滚动帧数（>16.7 ms） | 滚动最大间隔 |
|---|---:|---:|---|---:|
| 基线（每次启动重解码） | 0.312 s | 1.156 s | 243–245（0 次） | 9.4–9.6 ms |
| 新（冷缓存） | 0.297 s | 1.297 s | 243–244（0 次） | 9.9–10.3 ms |
| 新（重启，磁盘命中） | **0.109 s**（−67% vs 基线重启 0.328 s） | **0.453 s**（−61%） | 243–244（0 次） | 10.6–11.2 ms |

- 冷进入 35 张落盘 7.28 MB（每张 228×228×4 + 20 B = 207,956 B），滚动后 140 张共 29.11 MB；重启进入后缓存文件数不增（可见屏 35 张全部命中；整轮 140/140 命中），插桩构建测得单张命中读取约 0.38 ms 中位（p95 0.57 ms）。
- 冷滚动 CPU 比基线高约 12%（滚动期间多了 105 张缓存写入，约 0.45 ms/张）；热滚动因命中降到 −61%。冷进入 CPU 与基线持平（同量级解码 CPU 决定，缓存写入仅约 0.4 ms/张），并发收益体现在就绪时间 122.5 → 41.0 ms，且滚动期间 0 次 >16.7 ms 间隔。

### 10.3 测试与检查

- `cargo test -p dae-core --lib fs::thumbnails -- --test-threads=1`：**25 passed**（cache 单测覆盖键含 path/dimension/mtime/size/version、BGRA/预乘标志往返、截断/坏 magic/未知 flags/几何不匹配拒绝、原子覆盖后无临时文件残留、video flags=0 兼容）。
- `QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib`：**291 passed / 0 failed / 3 ignored**。
- `QMAKE=... cargo build --offline --release -p dae-app` 通过。
- 端到端 mtime 冒烟（隔离 `APPDATA`/`LOCALAPPDATA`）：红色 PNG 落盘 flags=2 BGRA 像素 (255,0,0,255)；同内容同大小只改 mtime 后新增第二个缓存键；改内容为蓝色并更新 mtime 后最新缓存为 (0,0,255,255)，无陈旧缩略图。
- release 网格截图确认 PNG/JPEG 缩略图与透明通道显示正常；运行日志无 ERROR。

### 10.4 边界与后续

- 本地进程内解码的图片走 DAE1 持久缓存；远程图片（见 §10.5）在 URL revision 可拆出 `mtime-size` 时也走同一 DAE1 缓存（独立 `remote-image-v1` 版本），重启/重进无需重新拉取远程字节；缺少数值 revision 仍只走进程内 `QCache`。系统缩略图（MF 视频、Shell、Linux freedesktop 共享缓存、macOS QuickLook）保留各自缓存。
- 改动缩略图像素输出（解码器、缩放算法或方向处理）时递增 `kThumbnailCacheVersion`（远程路径为 `kRemoteThumbnailCacheVersion`）；改 mtime 后旧缓存文件可能留在目录，直到容量淘汰。当前上限 512 MiB，超过时按 mtime 淘汰到 90%（§10.5）。
- 如需进一步降冷进入 CPU，需继续优化单张解码本身（当前 1024² PNG WIC 约 7 ms、无 EXIF 2048² JPEG 约 12 ms）；并发只会缩短就绪时间，不改变总解码 CPU。2026-12-18 复核 WIC JPEG 缩放（`IWICBitmapSourceTransform::GetClosestSize(228)` 返回 256×256，`CopyPixels` 14.4–16.7 ms，24bpp/32bpp 相同、`OnDemand` 亦无改善）比 Qt DCT 缩放 11.6 ms 慢，结论是保留当前 PNG→WIC、JPEG→Qt/EXIF 路径，不切换解码器。

### 10.5 缩略图缓存容量上限与远程图片持久缓存（2026-12-18）

- **改动**：
  - [`cache.rs`](../../crates/dae-core/src/fs/thumbnails/cache.rs)：新增 512 MiB 的目录字节预算 `CACHE_MAX_BYTES`。首次写入扫描现有缓存，之后按每次写入增量维护；超过上限时删除最旧 mtime 的常规文件直到降到 90%，并保留刚写入的 key。只做一次目录扫描/淘汰，读路径不变。
  - [`image_provider.cpp`](../../crates/dae-qt/cpp/image_provider.cpp)：`remoteImage` 在调用 `dae_qt_fetch_remote_thumbnail` 前，把 listing URL 的 revision（`mtime-size`）解析为 `modifiedMs`/`sourceSize`，用独立版本 `remote-image-v1` 查 DAE1 磁盘缓存；命中直接返回并填充内存 `QCache`，解码成功后再写入磁盘；revision 缺数值时跳过磁盘层。`loadCachedThumbnail`/`storeCachedThumbnail` 增加 decoder version 参数，本地路径保持 `image-v1`。
- **验证**：
  - `cargo test --offline -p dae-core --lib fs::thumbnails -- --test-threads=1`：**26 passed**（新增 `cache_eviction_trims_oldest_files_and_keeps_the_new_write`，验证按 mtime 淘汰、保留当前写入与容量计数）。
  - `QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib -- --test-threads=1`：**300 passed / 0 failed / 7 ignored**（C++ provider 随构建编译通过）。
  - 本会话未启动 SMB/SFTP 服务，远程磁盘命中端到端墙钟未重测；实现复用既有 DAE1 键/读写的版本与尺寸校验，revision 不完整时保持原内存路径。

### 10.6 视频缩略图 HEVC/AV1 硬件解码探测（2026-12-18）

- **改动**（[`windows.rs`](../../crates/dae-core/src/fs/thumbnails/windows.rs)）：`Hardware` 创建 D3D11 设备时通过 `ID3D11VideoDevice::GetVideoDecoderProfileCount/GetVideoDecoderProfile` 收集 GPU 解码 profile；`decoder_support()` 对 `HEVC_VLD_MAIN/MAIN10` 与 `AV1_VLD_PROFILE0/1/2` 置位。`decode()` 继续无条件路由 `MFVideoFormat_H264`，仅当 `HEVC`/`HEVC_ES` 或 `AV1` 对应 profile 存在时才走 MF，仍限制双边 ≤4096 px、旋转为 0；不满足时保持 Shell 回退，避免无硬解时 MF 静默落到高 CPU 软件解码。
- **验证**：
  - 新增 `decoder_support_tracks_only_matching_gpu_profiles` 单测与 `DAE_VIDEO_FIXTURE=... cargo test -p dae-core --lib fs::thumbnails::windows::media_foundation::tests -- --ignored --nocapture`：本机（D3D11 profile 含 HEVC Main/Main10 与 AV1 Profile0）对 360p H.264、HEVC、AV1 Big Buck Bunny 10s 样本均成功解出 228 px 首帧（3 次各 1 passed）；下载样本仅用于临时验证，不进入仓库。
  - 未对 >4096 px 或非 Main/Profile 规格的 HEVC/AV1 做放量；这些仍按设计回退 Shell。

---

## 11. §3 实施与实测记录（2026-12-17）

### 11.1 改动

- **持久化扫描进度与目录暂存**（[`store.rs`](../../crates/dae-core/src/fs/file_index/store.rs)）：
  - 新增 `sweep_scans`（`root` 主键：`journal_id`、`max_usn`、`next_usn`、`phase`、`next_frn`、`root_frn`）与 `sweep_dirs`（`root + frn` 主键，`parent`/`name`，128 位 FRN 用 16 字节 BLOB，`WITHOUT ROWID`）两张表。
  - `append_sweep_dirs()` 在同一事务里写入一页目录记录并推进 `next_frn`；`advance_sweep()` 在每页文件行提交后推进游标；`sweep_scan()` / `load_sweep_dirs()` / `clear_sweep()` 负责读取与清理。
- **两遍式可续扫**（[`usn.rs`](../../crates/dae-core/src/fs/file_index/usn.rs)）：
  - Pass 1 只把目录记录按页写入 `sweep_dirs`，枚举结束后解析目录路径并 `upsert_tree` 写目录行；Pass 2 再枚举一次 MFT，按 5,000 行一批把文件行直接写入 `entries`，父路径只查已解析的目录路径表，文件节点与文件路径不再整棵驻留内存。
  - 每完成一页就持久化 `StartFileReferenceNumber` 延续值；开始扫描前的 `journal_id/max_usn/next_usn` 一并保存。重启时若 `journal_id`、`max_usn` 匹配且 `next_usn >= lowest_valid_usn`，从保存的阶段和延续值继续；否则清理暂存和部分行，从 FRN 0 重新扫描。
  - `sweep_with_pages` 返回首次开始前的 `replay_from`（原始 `NextUsn`），`cover_volume()` / `resweep()` 用它写卷游标并作为 watcher 起点，因此跨进程中断期间发生的创建/重命名/删除会由 journal 重放，不丢事件。
  - 从暂存恢复进入 Pass 2 时按暂存目录幂等重写目录行，避免中断期间 feeder 回退或 watcher 重扫把目录行的 FRN 覆盖掉。
- **ReFS 并行 crawl**：`crawl_volume` 改用 `FindEntries` + 共享 `DirQueue`（`Mutex`/`Condvar`，最多 12 个 worker）+ 5,000 行共享 upsert 批；worker 出错会清空队列并通知其余 worker 停止，保持跳过不可读目录与符号链接的语义。
- 未做：Windows Search 初始种子（§3 方向 4）经评估不实施——平台索引只覆盖已被 Windows 索引的位置（本地磁盘上的非索引目录与用户排除项不在行集里），无法提供整卷完备性，而并行 feeder 的 5,000 行批量 upsert 已经让搜索在 crawl 期间可用；非提权路径仍走既有并行 feeder（2026-12-18 在 K: ReFS 临时子树上补了 `crawl_volume` 端到端用例，见下）。

### 11.2 实测

**真实 C: 提权实测（2026-12-17，经 Windows `sudo.exe` UAC 提权）**：

在非提权终端会因 `VolumeHandle::open` 返回 `拒绝访问 (0x80070005)` 无法运行；本次通过 UAC 提权在新窗口运行 debug 测试二进制 `dae_core-ace1f388a575ea35.exe`（`PATH` 含 `target\debug\deps` 以加载 `ghostty-vt.dll`）：

```text
set DAE_USN_SWEEP_ROOT=C:\
dae_core-ace1f388a575ea35.exe sweeps_a_real_ntfs_journal --ignored --nocapture --test-threads=1
```

结果（日志 `target/profiler/usn-sweep-real.log`）：

- 测试通过，`ELEVATED_EXIT=0`：`USN sweep: covered C:\ in 71.9717782s`，`USN sweep: 1091419 rows indexed`（共 1,091,419 行），`USN warm resume: 0 ms`，整个测试耗时 72.09 s（含探针文件创建/校验/删除与断言）。
- 根 FRN、持久化卷游标、探针文件 `C:\<unique>\probe.txt` 查询、暖重启游标和 `<1s` 断言全部通过。
- 本次未采集 debug 峰值工作集；且二进制是 debug 构建、卷内容也不同于基线（基线记录为 78.1 s / 788,664 行），因此**不把 71.97 s 与 78.1 s 直接当作同口径加速比**。

**真实 C: release 提权实测（2026-12-17，同一 UAC 提权流程）**：

使用当前代码的 release 测试二进制 `target/release/build/dae-core/bf4ee17bb6e31cd6/out/dae_core-bf4ee17bb6e31cd6.exe`，由提权 PowerShell 启动测试进程，`Process.PeakWorkingSet64` 每 50 ms 采样一次，结果记录在 `target/profiler/usn-real-closure.log` 与 `usn-sweep-release.{out,err}`：

- 退出码 **0**，`1 passed / 0 failed`，测试耗时 **39.24 s**。
- `USN sweep: covered C:\ in 39.140876s`，**1,008,793 rows indexed**，`USN warm resume: 0 ms`。
- 测试进程（含 SQLite store、探针文件与全部断言）**峰值工作集 105.2 MB**（`110,297,088` 字节，609 次采样）；进程墙钟 39.282 s。
- 与 debug 运行相比：同一版代码 release 构建下 71.97 s → **39.14 s**（约 **1.84×**；debug 那次索引 1,091,419 行、本次 1,008,793 行，卷内容已变化，因此这是含构建与快照差异的参考值，不是严格同快照 A/B）。相对于旧基线 78.1 s / 788,664 行，仍因基线来自 64 KiB 缓冲、不同卷快照而不作同口径加速宣称；当前同机 release 首扫墙钟与峰值内存已有可复测数字：**39.14 s / 105.2 MB**。

**真实 K: ReFS journal 实测（2026-12-17，同一次提权脚本）**：

```text
DAE_USN_TEST_ROOT=K:\ dae_core-bf4ee17bb6e31cd6.exe watches_a_real_refs_journal_with_128_bit_ids --ignored --nocapture --test-threads=1
```

- 退出码 **0**，`1 passed / 0 failed`，测试耗时 **0.17 s**，进程墙钟 0.194 s，峰值工作集 **14.4 MB**。
- 观察到 128 位 V3 记录（例：`frn=00000000000006000000000000000513 parent=00000000000006000000000000000000`），create / rename / delete 三条增量事件均被 watcher 送达（`usn-refs-release.{out,err}`）。
- 说明：`#[ignore]` 的 `watches_a_real_refs_journal_with_128_bit_ids` 现在已通过。

**真实 K: ReFS 并行 crawl（2026-12-18，非提权）**：

真实 ReFS 卷上并行 `crawl_volume` 的端到端补测新增为非提权 `#[ignore]` 用例（`FSCTL_ENUM_USN_DATA` 在 ReFS 上不可用后走的就是这条路径；`FindFirstFileExW` 不需要卷句柄权限）：

```text
DAE_USN_TEST_ROOT=K:\ cargo test -p dae-core crawls_a_real_refs_volume_with_parallel_workers -- --ignored --nocapture
```

- 在 `K:\`（ReFS）下创建 4×4 嵌套目录树与 16 个 `file*.txt` 探针，调用 `crawl_volume` 并断言每个探针路径与 `dir0` 都能从 SQLite 索引查出。
- 结果：`1 passed / 0 failed`，`ReFS crawl: indexed 16 probe files under K:\dae-refs-crawl-17904-1797569514030961000 in 2.6151ms`（2026-12-18，本机非提权环境，test 进程 0.02 s）。
- 限制：整卷 `cover_volume` 的 ReFS 分支仍需要管理员权限打开 `\\.\K:` 读取 journal；本次在非提权下覆盖的是它调用的并行 crawl 半段。非提权整卷回退仍由 `feeder`（同一 `FindEntries` 遍历 + `notify` 递归监听）承担，单测 `fs::file_index::feeder` 覆盖 crawl/arm/watch 路径。
- 非提权 feeder 回退也在同一类真实 ReFS 临时子树上补测：`DAE_USN_TEST_ROOT=K:\ cargo test -p dae-core feeder_crawl_indexes_a_real_refs_subtree -- --ignored` → **1 passed / 0 failed**（`ReFS feeder crawl: K:\dae-feeder-refs-… in 1.96 ms`，`crawl(.., None)` 标记 root covered 且 `probe.txt` 可查）。

**合成扫描回放（无需提权，同机 debug 测试二进制）**

`reports_synthetic_sweep_cost` 用相同合成记录（10% 目录、90% 文件）对比旧形态（整棵 `FrnTree` + 全量 `resolve_tree` 路径 → `upsert_tree`）与新形态（`sweep_with_pages` 两遍分批）；两者写入相同的行数到临时 `Store`（包含 SQLite/FTS 写库），但不含真实卷 `DeviceIoControl`，耗时是 debug 构建数字，不能替代 release 真实卷复测。

| 节点数（目录 + 文件） | 形态 | 工作集增量 | 峰值工作集 | 耗时 |
|---:|---|---:|---:|---:|
| 80,000（8,000 + 72,000） | 旧整树 + 全量路径 | 28.4 MB | 51.0 MB | 2.46 s |
| 80,000（8,000 + 72,000） | 新两遍分批 | **4.4 MB** | **29.4 MB** | **2.25 s** |
| 300,000（30,000 + 270,000） | 旧整树 + 全量路径 | 102.3 MB | 138.5 MB | 15.89 s |
| 300,000（30,000 + 270,000） | 新两遍分批 | **6.5 MB** | **43.4 MB** | **9.18 s** |

300k 节点下新形态峰值工作集 **138.5 → 43.4 MB（−69%）**，工作集增量 **102.3 → 6.5 MB**，合成耗时 **15.89 → 9.18 s（−42%）**；这是结构收益（只保留目录路径 + 分批写库），真实卷上仍待补测 `DeviceIoControl` 两遍枚举的真实成本。

**中断恢复与行为单测**

- Pass 1 在第 1 页后模拟中断：状态保留 `phase=Dirs, next_frn=100`；重启从 100 继续，不重读页 1，随后完成目录解析并切换 Pass 2。
- Pass 2 在第 1 页后模拟中断：`next_frn=300` 与已提交文件保留；第三进程从 300 开始，只枚举 `300/400` 两页，最终路径 `C:\A\B\deep.txt`、`C:\root.txt`、`C:\A\B\last.txt` 正确，孤儿文件不写库。
- journal 回绕（`lowest_valid_usn > 保存的 next_usn`）：暂存目录与部分行被丢弃，从 FRN 0 重新开始，`.stale` 不残留、`.fresh` 正确索引，`next_usn` 重置为回绕后捕获值。
- 并行 `crawl_volume` 在临时嵌套目录上遍历并写入全部路径。

### 11.3 测试与检查

- `cargo test -p dae-core --lib -- --test-threads=1`：**633 passed / 0 failed / 28 ignored**（含新增的真实 ReFS 并行 crawl 与 feeder 回退两个忽略用例）。
- `QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo build --offline --release -p dae-app`：通过。
- `sweeps_a_real_ntfs_journal`（C: 提权）：debug 通过（72.09 s，1,091,419 行，warm resume 0 ms，exit 0）；release 通过（**39.24 s，1,008,793 行，warm resume 0 ms，峰值工作集 105.2 MB，exit 0**；见 11.2）。
- `watches_a_real_refs_journal_with_128_bit_ids`（K: ReFS）：提权通过 **1 passed / 0 failed**（0.17 s，128 位 V3 FRN，create/rename/delete 均送达，exit 0；见 11.2）。
- `crawls_a_real_refs_volume_with_parallel_workers`（K: ReFS，非提权）：通过 **1 passed / 0 failed**（16 个探针文件，2.04–2.62 ms，exit 0；见 11.2）。
- `feeder_crawl_indexes_a_real_refs_subtree`（K: ReFS，非提权）：通过 **1 passed / 0 failed**（1.96 ms，exit 0；见 11.2）。

### 11.4 边界与后续

- 真实 C: 已通过 UAC 提权在 debug（71.97 s / 1,091,419 行 / warm 0 ms）与 release（39.14 s 首扫 / 1,008,793 行 / warm 0 ms / 峰值工作集 105.2 MB）构建上跑通；真实 K: ReFS journal 128 位 V3 FRN 增量路径也已提权通过（0.17 s）；真实 ReFS 卷上的并行 `crawl_volume` 已于 2026-12-18 在非提权 `K:\` 临时子树上补测通过（见 11.2）。旧基线 78.1 s / 788,664 节点来自 64 KiB 缓冲和不同卷快照，仍不据此宣称同口径加速比。
- 两遍扫描会多枚举一遍 MFT。已让两遍在解码阶段按 `FILE_ATTRIBUTE_DIRECTORY` 跳过另一类记录的文件名分配（Pass 1 只要目录、Pass 2 只要文件，见 §11.5）；若真实卷上 `DeviceIoControl` 仍占主导，剩余方向是改为把节点分批落盘只枚举一遍。
- 暂存表位于主 `file-index.db`，扫描完成或失效时删除行；SQLite 释放页会留在数据库文件中复用（不主动 `VACUUM`）。中断后长期不再访问该卷时，暂存行会保留到下一次 `cover_volume` 处理。
- Windows Search 初始种子经评估不实施：本地磁盘未被索引的目录不在行集内，无法作为整卷完备种子；非提权卷仍交给既有的并行 feeder。

### 11.5 后续优化：扫描解码按记录类型跳过文件名（2026-12-18）

- **改动**（[`usn.rs`](../../crates/dae-core/src/fs/file_index/usn.rs)）：`MftEnumerator::page` / `decode_records` 增加 `DecodeScope::{All, DirectoriesOnly, FilesOnly}`。扫描 Pass 1 只取目录记录、Pass 2 只取文件记录；另一类记录仍校验长度、版本与文件名字节范围并推进 stride，但跳过 UTF-16 解码与 `String` 分配。增量 watcher 保持 `All`。`decode_name` 改为用 `char::decode_utf16` 直接写入 `String`，去掉每条记录的临时 `Vec<u16>`；单测固定了它与 `String::from_utf16_lossy` 在代理对与孤立代理项上的等价结果。
- **实测**（同机 release，合成 200,000 条记录、10% 目录 / 90% 文件、25 个约 1 MiB 页，7 轮中位；`cargo test -p dae-core --lib --release reports_the_cost_of_decoding_sweep_pages -- --ignored --nocapture`）：

| 解码形态 | 中位耗时 | 变化 |
|---|---:|---:|
| 改动前 `All × 2` | 59.02 ms | 基线 |
| 改动后 `All × 2` | 21.82 ms | −63%（`decode_name` 去掉临时 `Vec<u16>`） |
| 改动后 `DirectoriesOnly + FilesOnly` | **11.35 ms** | **−81%**（相对改动前；其中目录遍 1.51 ms、文件遍 9.87 ms） |

  这是单次扫描的纯解码 CPU，不含真实卷 `DeviceIoControl` 与 SQLite 写入。2026-12-18 又经 UAC 提权在本机 release 构建重跑 `sweeps_a_real_ntfs_journal`：`covered C:\ in 41.010s`、`1,033,501 rows indexed`、`warm resume 0 ms`、`1 passed / exit 0`，与 39.14 s 记录同量级（卷快照已变化），确认两遍扫描端到端仍通过；不把解码差值外推为端到端加速。
- **测试与检查**：`cargo test -p dae-core --lib fs::file_index -- --test-threads=1`：**60 passed / 0 failed / 9 ignored**（含新增的 3 个解码作用域/解码名等价用例）；`cargo test -p dae-core --lib fs::search:: -- --test-threads=1`：8 passed；`rustfmt --edition 2024 --check crates/dae-core/src/fs/file_index/usn.rs` 通过。

---

## 12. §4 实施与实测记录（2026-12-17）

### 12.1 改动（[`model.rs`](../../crates/dae-qt/src/model.rs)）

- **有界未过滤行缓存**：新增 `filter_cache: Option<Arc<Vec<StoredRow>>>` 与 `filter_build`（流式加载期间按批收集原始行，完成时提升为 cache）。硬上限 `FILTER_CACHE_MAX_ROWS = 150_000`、`FILTER_CACHE_MAX_BYTES = 64 MiB`；字节估算含 `StoredRow` 结构与 name/path/group/tag 字符串容量。任一超限时 `FilterCacheBuild::push_batch` 拒绝该批并丢弃整个缓存，筛选变更回退到既有 `reload()` 路径。普通未筛选视图不保留第二份行；首次切换筛选时从已排序的可见行（或 `instant_unfiltered`）建立缓存，切回默认且无 `/` 即时筛选时释放缓存；带筛选启动或刷新时直接由流式/刷新原始行建缓存并受同一上限约束。
- **worker 内存过滤**：`set_filters()` 更新 `RowFilter` 后优先走 `try_start_memory_filter()`；在 worker 上执行 `filter_rows_for_listing()`（原 `keep_visible` 语义：hidden/kind/modified/size/name，含拼音与时间阈值），清掉缓存中陈旧的 `selected`/group/tag 状态，按当前分组与标签快照重做 `assign_groups`/`decorate_tags`，并在需要时排序（若缓存已是当前元数据顺序且非 Tag 排序/分组，则跳过排序，仅保留相对顺序）。结果回到 Qt 线程后用 `apply_refreshed_rows`（`row_edit` 公共前后缀 + `beginRemoveRows`/`beginInsertRows`）差量落盘，不重置模型、不打断滚动；选区按 key 保留。
- **一致性与并发**：`FilterTicket` 绑定 generation/request/order/filter；加载、树/平铺/对比 diff-only 切换、`dispose`、失败路径都会使旧 worker 失效。筛选 worker 运行期间 watcher 变更记录 `reload_pending` 并在结果落地后再刷新；补丁路径增加 `!filtering` 守卫。`instant_filter` 与 RowFilter 叠加时由 worker 结果重新构造 `instant_unfiltered` 并应用当前即时查询。平铺/树/对比 diff-only 继续走原 reload 路径。

### 12.2 实测（同机 release，应用内真实交互，3 次中位）

测量方式：Windows 应用通过 UI Automation 驱动真实 FilterMenu 选项，状态栏 `N 项…` 文案变化即“列表就绪”；基线为改动前 release 二进制（`ctrl` 同机同 fixture）。该观测包含 Qt/无障碍状态传播的固定开销（新路径内部 worker+apply 另列），两侧口径一致。

**120,000 行本地目录**（`K:/dae-listing-bench/huge`；8 次切换含每类筛选的设置与复位）：

| 切换 | 基线 | 实施后 | 变化 | 新路径内部 worker+apply 中位 |
|---|---:|---:|---:|---:|
| kind → 仅图片 | 95.6 ms | **53.7 ms** | −44% | 10.1 ms |
| kind → 全部 | 98.7 ms | **57.1 ms** | −42% | 22.2 ms |
| modified → 今天 | 86.0 ms | **46.4 ms** | −46% | 4.6 ms |
| modified → 不限 | 102.4 ms | **60.3 ms** | −41% | 22.5 ms |
| size → 中（1–100 MB） | 82.8 ms | **46.8 ms** | −43% | 4.5 ms |
| size → 不限 | 110.5 ms | **63.5 ms** | −43% | 22.0 ms |
| name → `asset-` | 123.3 ms | **78.6 ms** | −36% | 68.1 ms |
| name → 清空 | 67.8 ms | **24.0 ms** | −65% | 21.6 ms |

名称筛选的内部 worker 时间较高（约 68 ms），因为 12 万行逐行走拼音/ASCII 匹配；仍比整目录重读 + 路径解析 + 模型更新更快（2026-12-18 已优化纯 ASCII 名称的未命中路径，见 §12.5）。

**SFTP 目录**（本机临时 asyncssh SFTP 服务器，chroot `K:/dae-listing-bench/sftp-mixed`，8,000 文件 + 80 目录；应用通过保存的 `sftp://127.0.0.1:2222` 连接真实浏览）：

| 切换 | 基线 | 实施后 | 变化 | 新路径内部 worker+apply 中位 | 动作窗口内 `scandir` 次数（基线 → 新） |
|---|---:|---:|---:|---:|---:|
| kind → 仅图片 | 3703.2 ms | **38.8 ms** | ~95× | 2.5 ms | 2 → **0** |
| kind → 全部 | 3353.5 ms | **39.2 ms** | ~86× | 2.8 ms | 1 → **0** |
| modified → 今天 | 4846.6 ms | **44.7 ms** | ~108× | 1.4 ms | 2 → **0** |
| modified → 不限 | 3350.4 ms | **36.7 ms** | ~91× | 2.9 ms | 1 → **0** |
| size → 中（1–100 MB） | 3367.5 ms | **40.0 ms** | ~84× | 0.9 ms | 1 → **0** |
| size → 不限 | 4265.6 ms | **37.7 ms** | ~113× | 2.5 ms | 2 → **0** |
| name → `asset-000` | 3310.8 ms | **9.4 ms** | ~352× | 6.2 ms | 1 → **0** |
| name → 清空 | 3294.8 ms | **5.3 ms** | ~622× | 2.6 ms | 1 → **0** |

3 次运行 × 8 个切换，基线每次动作窗口内触发 1–2 次 SFTP `scandir`；实施后全部为 **0 次**。SFTP 服务器日志同时显示连接只保留原有后台轮询（4 s 基数/退避），筛选切换本身不发起列举请求。SFTP 绝对耗时受本地 Python 测试服务器实现影响，不代表真实 NAS 的绝对值；横向对比的是同一服务器下“重读 vs 不重读”。

### 12.3 测试与检查

- `QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib -- --test-threads=1`：**295 passed / 0 failed / 3 ignored**（新增 4 个单测：行/字节预算与溢出不克隆、全部谓词与陈旧视图状态清理、presorted 保留/非 presorted 排序、分组与标签快照装饰）。
- `cargo test -p dae-core --lib -- --test-threads=1`：**628 passed / 0 failed / 26 ignored**（§3 后未改 core；保持通过）。
- `QMAKE=... cargo build --offline --release -p dae-app`：通过。
- 真实应用冒烟：选取仅图片筛选后 4 项 → 2 项；外部新建 PNG 在筛选仍激活时经 watcher 自动刷新为 3 项（153 ms）；筛选激活时外部重命名仍刷新；切回全部后外部新建/重命名文件在列表中可见。
- 大目录内存上限回归：`filter_cache_budget_has_hard_row_and_byte_limits` 同时验证行数/字节上限与溢出批次不克隆；120k 行默认缓存容量在 64 MiB 上限内；超过上限时 builder 拒绝缓存，调用方回退 reload。

### 12.4 边界与后续

- 树模式（tree mode）和对比 diff-only 视图不走内存筛选缓存，仍用既有 reload；平铺（flattened）已纳入（2026-12-18，§12.6），但以隐藏排除方式启动的平铺缓存不含隐藏目录子树，打开“显示隐藏”仍需 reload。有筛选启动时流式收集的原始行缓存在完成时若已按当前顺序排好则记录 `filter_cache_order`，否则仍需 worker 排序。
- watcher 事件在筛选激活时：缓存可用、处于当前名称顺序且事件为可规划小批量时，读取变化子项并 patch 原始缓存后在 worker 重跑筛选（2026-12-18，§12.6）；其余情况（缓存无序、分组或非 Name 排序、超 `PATCH_LIMIT`、树/diff 等）仍 reload。远程轮询 watcher 本身仍按既有 4 s→30 s 退避请求后端，不属于筛选切换请求。
- 缓存预算按行数与结构估算字节限制；大数据集超过上限会回退重读（保持有界），未实现 LRU 或按行数动态扩容。

### 12.5 名称筛选：ASCII 行不再进入拼音 DP（2026-12-18）

- **改动**（[`pinyin.rs`](../../crates/dae-core/src/pinyin.rs)、[`model.rs`](../../crates/dae-qt/src/model.rs)）：
  - `matches_query` 不再为每次调用收集 `tokens: Vec`；某个 token 的 `literal_contains` 已失败且 haystack 全 ASCII 时直接返回 `false`（没有汉字，拼音匹配不可能补出命中）。进入 DP 前先做首字符可行性检查（ASCII 比小写字节、汉字按主/多音音节首字母），不再为不可能匹配的起点分配 `visited`/stack 表。
  - `matches_prefix` 对全 ASCII 的 name/needle 用 `eq_ignore_ascii_case` 做前缀比较，失败直接返回 `false`，不构建小写字符串与 `chars` 数组。
  - `RowFilter::keeps` 抽出 `row_name_matches_needle`：全 ASCII 的 name/needle 直接按空白 token 做 `ascii_fold_contains`（先判是否含空白，避免每行构造迭代器），不再为每个未命中行进拼音 matcher；混合/非 ASCII 名称保持原 `ascii_fold_contains || pinyin::matches_query` 语义。即时筛选 `/` 与名称筛选共用 `matches_query`，一并受益。
  - 新增可复测基准 `model::tests::reports_the_cost_of_filtering_rows_by_name`（12 万行 `Bundle-…`，5 次中位）。
- **实测**：
  - 同一基准 debug 二进制（改动前/后，`QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib reports_the_cost_of_filtering_rows_by_name -- --ignored --nocapture`）：

    | 名称筛选 | 改动前 | 改动后 | 变化 |
    |---|---:|---:|---:|
    | `asset-`（0 命中） | 982.76 ms | **37.00 ms** | **−96%** |
    | `bd`（0 命中） | 997.71 ms | **42.25 ms** | **−96%** |
    | `bundle-`（全命中） | 43.38 ms | 58.34 ms | +15 ms（debug 下每行 ASCII/空白判断的未优化开销） |

  - release 当前构建（`--release` 同上）：`asset-` **2.86 ms**、`bd` **3.08 ms**、`bundle-` **19.10 ms**。§12.2 改动前应用内 release worker 基线为 **68.1 ms**（120k 行真实 fixture，名称 `asset-`）；合成基准的 `asset-` 2.86 ms 与该基线同量级，约 **24×** 下降（harness 不同，绝对值供参考）。
- **检查**：`cargo test -p dae-core --lib pinyin:: -- --test-threads=1`：5 passed；`QMAKE=... cargo test --offline -p dae-qt --lib -- --test-threads=1`：**298 passed / 0 failed / 6 ignored**；`rustfmt --edition 2024 --check crates/dae-core/src/pinyin.rs` 通过。

### 12.6 筛选缓存覆盖：平铺缓存、筛选期 watcher patch 与完成顺序（2026-12-18）

- **改动**（[`model.rs`](../../crates/dae-qt/src/model.rs)、[`flatten.rs`](../../crates/dae-core/src/fs/flatten.rs)）：
  - **平铺（flattened）纳入内存筛选缓存**：`filter_cache_eligible()` 不再排除 `flattened`；平铺启动按当前 `show_hidden` 决定是否在核心枚举隐藏子树（保持默认隐藏目录不遍历的成本），隐藏目录的子文件在 `flatten.rs` 通过 `FlattenCursor` 的祖先隐藏标志继承为 `hidden`，供模型逐行筛选和缓存切换；模型新增 `filter_cache_hidden` 标记缓存是否覆盖隐藏目录子树，排除隐藏启动后打开“显示隐藏”仍回退 reload。
  - **筛选激活时的 watcher patch**：抽出 `can_resolve_patch()`；新增 `can_patch_filtered_cache()`（本地、已完成、缓存存在且已按当前 Name 顺序排好、无分组、非平铺、小批量）与 `patch_filter_cache()` / `apply_filter_cache_patch()`。读取变化子项后对原始缓存执行 `plan_patch` + `apply_patch_to_rows()`，再调用现有筛选 worker 重新过滤/装饰并刷新 Git 状态；不重建模型、不重新枚举目录。分组、非 Name 排序、缓存未知顺序、事件过大或不满足缓存条件时保持 reload 回退。
  - **完成时缓存顺序**：流式筛选启动完成时用 `rows_are_sorted(&build.rows, &order)` 判断原始缓存是否已按当前顺序承载；是则记录 `filter_cache_order = Some(order)`，首次切换筛选由 worker 直接复用顺序，否则仍标未知。
- **实测**（同机 release，`QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib --release reports_the_cost_of_patching_the_filtered_cache -- --ignored --nocapture`，7 次中位；120k raw 行，1 条元数据修改 + 1 条删除 + 1 条新子项；不含变化子项的 `stat` 读取与端到端 Qt 应用）：

  | 阶段 | debug | release |
  |---|---:|---:|
  | `plan_patch`（解析 3 个请求名） | 65.794 ms | **6.309 ms** |
  | `apply_patch_to_rows`（120k 缓存按名序插入/删除/替换） | 1.940 ms | **2.096 ms** |
  | `filter_rows_for_listing`（worker 重新筛选，`asset-` 名称谓词，0 kept） | 41.097 ms | **4.201 ms** |

  同文档 §14 watcher 基准中 12 万行目录全量重读为 80.28 ms；这里 `plan+apply+filter` 合计约 **12.6 ms**（各阶段在不同线程，供量级参考），加 3 个子项的异步 stat 读取后仍远小于重读并重建缓存。
- **测试**：`cargo test -p dae-core --lib fs::flatten -- --test-threads=1`：**2 passed**（新增隐藏祖先对子文件 `hidden` 继承断言）；`QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib -- --test-threads=1`：**300 passed / 0 failed / 7 ignored**（新增 `applying_a_patch_to_the_raw_cache_keeps_name_order` 与忽略基准 `reports_the_cost_of_patching_the_filtered_cache`）；`QMAKE=... DAE_QML_LINT=1 cargo build --offline -p dae-app` 通过（含修改后的 `Inspector.qml` / `ShellWindow.qml` 的 QML 静态检查）。未在本次非交互环境重跑 12 万行真实目录的筛选切换端到端墙钟；交互防抖未手测 GUI，缓存 patch 回退路径与既有行为一致。

---

## 13. §5 实施与实测记录（2026-12-17）

### 13.1 改动

- **调度按远端分组限并发（[`jobs.rs`](../../crates/dae-core/src/fs/jobs.rs)）**
  - 新增 `MAX_SLOTS_PER_GROUP = 1`。每个 Job 从接受起持有全局槽位（仍为 `MAX_SLOTS = 4`）和它触及的所有远端组：源与目标路径解析为 `backend://host:port`（FTP/FTPS 归并为 `ftp://host:21`、WebDAV/WebDAVS 归并为 `webdav://host:443` 等默认端口；用户名不参与键），云盘归并为 `cloud://provider:email`（不区分大小写）。本地路径不分组，保留“慢链路占一槽、其余本地/其他主机继续跑”的四槽语义。
  - 队列保持全局 FIFO，但 `pump()` 按队头顺序扫描第一个有空闲组且全局有槽位的 Job：同一组的 Job 严格按提交顺序排队，阻塞在忙组后的本地或其他主机 Job 不会被队头堵住；Job 完成/失败释放槽位并重新推进队列。冲突检查阶段也计入组槽位，和“槽位归整个 Job”的既有语义一致。
  - 「同主机 4 并发」与「分主机并发」实测：本机启动 4 个独立 asyncssh SFTP 服务器（2231–2234），每 Job 复制 8 MiB 文件，3 轮。基线（无分组，4 槽全局）同主机 4 并发 **336–368 ms**，分主机 4 并发 **115–133 ms**（同主机约 3× 慢，确认主机侧是瓶颈）；加入分组（每组 1）后同主机 4 Job 依次运行 **323–366 ms**（总墙钟不退化，但占用 1 槽而不是 4 槽），分主机 **118–136 ms**；混合负载（4 个同主机 + 3 个分主机 Job）从基线 **472–535 ms** 降到 **382–420 ms**（中位 504 → 395 ms，约 **−22%**）。
- **远端按偏移续写（`open_write_at`）**
  - SFTP（[`sftp.rs`](../../crates/dae-core/src/fs/sftp.rs)）：打开已有文件用 `OpenFlags::WRITE`（不 CREATE/TRUNCATE），`AsyncSeekExt::seek(offset)` 后从断点写；若目标在 stat 后消失则打开失败，引擎回退整文件重写，避免写出稀疏洞。`SftpWriteAdapter::flush()` 现在 `flush + close` 并返回服务端 close 结果，不再把 close 错误留给 Drop。
  - SMB（[`smb.rs`](../../crates/dae-core/src/fs/smb.rs)）：`open_write_at` 使用 `SmbClient::create_file_writer_at(tree, path, offset)`（不截断、定位写）；`SmbWriteAdapter::flush()` 调用 `FileWriter::finish()`，把未确认 WRITE、服务端 FLUSH/CLOSE 的错误返回到传输结果。
  - FTP/FTPS（[`ftp.rs`](../../crates/dae-core/src/fs/ftp.rs)）：非零偏移使用 `append_with_stream`（`APPE`）续写到半成品末尾；服务器不支持 APPE 时打开失败，引擎按既有 `Unsupported` 回退完整 `STOR`。`FtpWriteStream::flush()` 现在关闭数据连接、读取 226 最终应答并归还/丢弃连接；错误会返回给调用方，而不是只在 Drop 里日志。
  - 本地路径沿用既有 `CopyFile2`（`COPY_FILE_RESUME_FROM_PAUSE`）与 Linux 分块续写；通用引擎（`transfer.rs`）的 stat 判定与 `open_write_at` 调用链不变。
  - WebDAV 上传的 `flush()` 已经在 `WebDavWriteAdapter::finish()` 中等待服务器最终响应；云端上传在 flush 时提交，且标准 WebDAV PUT / 当前云 provider 没有安全的按偏移续写原语，因此两者保留 `Unsupported` 整文件回退。
- **跨进程续传记录**
  - 取消后的“继续”沿用状态中心持久化的 `operations-qt.json` 重试载荷（取消的 copy 行在持久化前写入 `resume: true`）与目标半成品本身的大小/修改时间；未新增第二份偏移日志。后端补齐 `open_write_at` 后，重启应用再点“继续”也能对 SMB/SFTP/FTP 目标从半成品末尾续写。

### 13.2 实测

- **SFTP 取消后续传重复字节数**（本机 asyncssh SFTP 服务器 + 8,388,608 字节源文件 + 3,145,728 字节半成品）：经 `service::copy_entries` 以 `Merge` 续传，读取服务端 `WRITE` 日志汇总，续传阶段只写了 **5,242,880 字节，最小 offset = 3,145,728**；最终文件逐字节等于源文件，**重复发送前缀 0 字节**。
- **remote smoke 实机验证**（本地 asyncssh SFTP 2231 与 pyftpdlib FTP 2121）：`remote_smoke` 的 SFTP、FTP 流程（连接/浏览/预览/复制/改名/删除 + 新增的 1 MiB 文件 384 KiB 半成品 `open_write_at` 续写断言）均通过；FTP APPE 与 SFTP seek 写入后的内容完全一致。
- **SMB**：本机 `DevelopmentFiles` 共享拒绝 guest `SessionSetup`（`STATUS_ACCESS_DENIED`）；2026-12-18 改用本机临时 `impacket SimpleSMBServer`（SMB2，`127.0.0.1:1445`，匿名/临时 share，仅模拟用且已清理）运行 `remote_smoke smb --ignored --nocapture`：**1 passed**，连接/浏览/写入/预览/本地搜索拒绝/复制/重命名/删除以及 1 MiB 半成品 `open_write_at` 续传全部通过。临时服务器自身有两处非标准响应（CreateAction 返回 5、打开文件重命名被自身句柄占用），仅为本轮模拟副本打补丁，不进入仓库；真实 Windows SMB NTLM/ACL 服务器仍未验证，保留 remote smoke 环境补跑。
- **`dae-core` 库测试**：`cargo test --offline -p dae-core --lib -- --test-threads=1` **631 passed / 0 failed / 26 ignored**（新增 3 个调度分组单测；既有 transfer resume、backend、jobs 测试全部通过）。
- 另：真实 ReFS 并行 `crawl_volume`、SMB remote smoke 仍需在对应环境补测；WebDAV/cloud 续传按 13.1 的回退策略工作，不受影响。

### 13.3 边界

- 分组键按 URL 的 backend/主机/规范端口计算，不解析 DNS 别名（同一服务器的不同别名/不同路径会被视为不同组）；同一组的 Job 严格按提交顺序串行，一个 Job 内部仍由跨后端引擎对同一主机并发发起最多 4 个请求。
- 本地路径不分组；本地磁盘的四槽并发仍由既有 `transfer_pool` 和 OS 复制路径约束。
- 偏移续写仍依赖 `transfer.rs` 的半成品判据（非空、小于源、修改时间不早于源减 2 s 容差）；损坏/被替换但大小与时间恰好匹配的半成品无法由 stat 判定，维持 `transfer-control.md` §6 记录的残余风险。

---

## 14. §6 实测与收口（2026-12-17）

### 14.1 改动（[`model.rs`](../../crates/dae-qt/src/model.rs)、[`pty.rs`](../../crates/dae-core/src/pty.rs)）

- **watcher 补丁规划不再逐名扫行**：`plan_patch` 原先对每个未精确命中的请求名执行一次 `rows.iter().any(folded_eq)`，是 §11.3 “单遍查找”之后残留的 `O(未命中数 × 行数)`。现在把未命中名折叠一次放进 `HashSet`，行表只扫一遍：ASCII 行走字节级折叠并先按折叠字节长度跳过不可能命中的行，非 ASCII 行保留 `char::to_lowercase` 展开语义（U+0130 折叠为 `i` + U+0307，有单测）。精确命中、替换、删除的路径不变。
- **`decorate_tags` 不再每批重建 `by_name`**：缓存小于行批时仍构建一次按名索引（小缓存 + 整表路径保持零行分配）；缓存不小于行批时（如 12 万全量标签缓存遇到流式批）改为在复用一个 `String` 缓冲里拼 `base + name` 直接查 `cache`。拼写带独立 `path` 的行仍按路径查。每批成本因此与该批行数成正比，不再随整个缓存规模增长。
- **PTY 读缓冲**：读取缓冲提成 `READ_BUFFER_BYTES` 常量（仍为 16 KiB）用于 A/B 64 KiB；试完无收益后保留 16 KiB，没有生产行为变化。
- **可复测基准**（均 `#[ignore]`，`--release --ignored --nocapture`）：
  - [`model.rs`](../../crates/dae-qt/src/model.rs) 新增 `reports_the_cost_of_tag_patching`（12 万行 × 空/512/12 万缓存 × 每批/单遍）与 `reports_the_cost_of_planning_a_watcher_patch`（12 万行，替换/插入 1/8/64 名）；
  - [`terminal_smoke.rs`](../../crates/dae-core/tests/terminal_smoke.rs) 新增 `reports_the_cost_of_streaming_terminal_output`（真实 PTY 跑 10 万行 × 3 轮，输出 wall / 进程 CPU / 输出唤醒数）；
  - [`directory.rs`](../../crates/dae-core/src/fs/local/directory.rs) 既有 `reports_the_cost_of_patching_watched_children` 用于 `stat_named_children` 部分。

### 14.2 实测（同机 release，Windows）

#### 14.2.1 watcher 补丁

`stat_named_children`（`DAE_WATCH_PATCH_BENCH=<dir> cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_patching_watched_children`，7 次中位）：

| 目录 | 条目 | patch 1 | patch 8 | patch 64 | 全量重读 | patch 64 / 重读 |
|---|---:|---:|---:|---:|---:|---:|
| `K:/dae-listing-bench/huge` | 120,000 | 10.2 µs | 76.7 µs | 595.2 µs | 80.28 ms | 0.74% |
| `K:/dae-listing-bench/big` | 35,803 | 10.0 µs | 75.1 µs | 566.2 µs | 22.87 ms | 2.48% |
| `K:/code/dae/target/release/build` | 431 | 8.0 µs | 65.2 µs | 529.5 µs | 0.29 ms | 181%（小目录重读更便宜） |

大目录上补丁的 core 半段远小于重读（0.6 ms vs 80 ms），且补丁不发 reset、不重建 delegate；431 条目的真实 build 输出目录里两者都在亚毫秒级，64 次独立 `stat`（0.53 ms）甚至略贵于热目录全量重读（0.29 ms），差异不足以值得按目录大小切路径。结论仍是保留现有补丁策略，不引入自维护 `ReadDirectoryChangesExW`。

Qt 侧 `plan_patch`（12 万行，7 次中位；替换路径未改，小幅波动为运行噪声）：

| 请求 | 改动前 | 改动后 | 变化 |
|---|---:|---:|---:|
| replace 1 | 4.23 ms | 2.80 ms | 同量级 |
| replace 8 | 2.87 ms | 2.96 ms | 同量级 |
| replace 64 | 2.96 ms | 2.98 ms | 同量级 |
| insert 1 | 10.45 ms | **5.37 ms** | ~1.9× |
| insert 8 | 34.69 ms | **4.79 ms** | ~7.2× |
| insert 64 | 315.14 ms | **5.43 ms** | ~58× |

64 个新子项原本是 7.7M 次折叠比较（构建/下载批量新建时会在 Qt 线程卡住 315 ms）；现在与替换路径同为数毫秒（多次运行 5.4–7.6 ms）。加 core 的 0.6 ms 后，整次补丁规划仍远低于 12 万行重读（80 ms）加 reset/delegate 重建。

#### 14.2.2 标签补丁

12 万行、18 个流式批（512 头批 + 翻倍到 8192），`reports_the_cost_of_tag_patching` 7 次中位：

| 场景 | 改动前 | 改动后 | 变化 |
|---|---:|---:|---:|
| 空缓存，每批 | 0.190 ms | **0.000 ms**（函数内早退） | 模型本就在空缓存时跳过调用 |
| 可见 512 缓存，每批 | 5.123 ms | 4.133 ms | 同量级 |
| 全量 120k 缓存，每批 | 608.033 ms | **50.251 ms** | ~12× |
| 可见 512 缓存，单遍 | 2.874 ms | 3.365 ms | 同量级（运行噪声） |
| 全量 120k 缓存，单遍 | 70.292 ms | **45.473 ms** | ~1.6× |

全量缓存遇到 18 个批时，原先每次调用都重扫 12 万条缓存建 `by_name`（额外约 540 ms），现在每批只处理自己的行；每批与单遍的差距从 608 vs 70 ms 收敛到 50 vs 45 ms。剩余约 45 ms 是给 12 万条匹配行逐行 `set_row_tags` 克隆 `tag_ids`/`tag_sort` 的成本；全量标签读取后的过滤 worker 在后台线程做这件事，不在 Qt 线程（2026-12-18 已改为共享 `TagAssignment`，同基准 60.5 → 19.5 ms，见 §14.5）。

#### 14.2.3 PTY 读缓冲

`reports_the_cost_of_streaming_terminal_output`：真实 shell（PowerShell 7，`1..100000 | ForEach-Object`）跑 3 轮，每轮从写出命令到哨兵行出现；CPU 取当前进程 `GetProcessTimes`（含 16 ms 轮询快照），唤醒数为 `TerminalSession` 每次 PTY 读取的回调次数：

| 读缓冲 | 3 轮 CPU | 中位 CPU | wall 中位 | 输出唤醒中位 |
|---|---:|---:|---:|---:|
| 16 KiB（原值） | 250.0 / 328.1 / 187.5 ms | 250.0 ms | 6684.4 ms | 100,091 |
| 64 KiB（试） | 218.8 / 312.5 / 312.5 ms | 312.5 ms | 6601.7 ms | 100,088 |

- 两档都是约 10 万次 output 唤醒对应 10 万行（约每行一次读），说明本负载下 ConPTY/壳按行交付；增大缓冲不减少 `read` 次数，也不改变 `vt.write` 的网格解析量。wall 差 1.2% 在 PowerShell 子进程产出速度波动内，CPU 无下降。
- 决定：保留 16 KiB，不改读循环、不做批读；没有生产行为变化，输入/回显路径未改，因此没有单独的输入延迟改动需要验收。注意上表约 0.25–0.31 s 是 core 读取+解析+轮询的进程 CPU，与 [`listing-shell-costs.md`](listing-shell-costs.md) §10.5 的 app 全链路 2.30 s（含 Qt 解码/绘制/提交）不同口径，不直接比较。

### 14.3 测试与检查

- `QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test -p dae-qt --lib --release`：**298 passed / 0 failed / 5 ignored**（5 ignored 含 2 个新增基准与 3 个既有 ignored）。
- `QMAKE=... cargo test -p dae-qt --lib --release -- --ignored --nocapture reports_the_cost_of_tag_patching reports_the_cost_of_planning_a_watcher_patch`：**2 passed**；`-- decorate_tags a_patch a_batch_with_new_children a_case_folded_duplicate`：**7 passed**（含新增的 `decorate_tags` 兄弟前缀/子目录不误配、批量大小写折叠与 `İ` 折叠测试）。
- `cargo test -p dae-core --release --test terminal_smoke`：**5 passed / 0 failed / 1 ignored**。
- `DAE_WATCH_PATCH_BENCH=K:/dae-listing-bench/huge|big|K:/code/dae/target/release/build cargo test -p dae-core --lib --release -- --ignored --nocapture reports_the_cost_of_patching_watched_children`：三组均通过并输出上表数字。
- `cargo test -p dae-core --release --test terminal_smoke -- --ignored --nocapture reports_the_cost_of_streaming_terminal_output`：16 KiB 与临时 64 KiB 两次运行均通过，输出见 14.2。

### 14.4 边界与后续

- watcher 补丁规划仍为一次 `O(行数)` 精确扫描（替换/删除约 3–4 ms）+ 有未命中名时的一次 `O(行数)` 折叠确认（当前约 5–8 ms / 12 万行）；没有为行名维护常驻哈希索引，补丁频率远低于重读且已有 150 ms 防抖，先保持行数组为唯一真相。
- 标签装饰已改为共享 `TagAssignment`（2026-12-18，§14.5）：全量 120k 缓存单遍 60.5 → 19.5 ms，剩余约 19 ms 是 12 万次路径/名称哈希查找；按 `tag_ids` 相等的行已跳过重写。
- PTY：只验证了读缓冲大小（16 vs 64 KiB），未改批读/唤醒合并；本机负载按行交付，若后续换成大块 `cat`/日志流再复测。§6 其余三项（`layoutChanged`、`data()` 格式化、`NtQueryDirectoryFileEx`）维持“暂不做/再评估”的原判断。

### 14.5 标签装饰共享 `TagAssignment`（2026-12-18）

- **改动**（[`model.rs`](../../crates/dae-qt/src/model.rs)）：
  - `StoredRow.tag_ids`/`tag_sort` 合并为 `tags: TagAssignment`（`Option<Arc<[String]>>` + `Option<Arc<str>>`，空时两字段为 `None` 不分配）。`TagAssignment::new` 只在标签读取时按定义生成一次 id 列表与 definition 顺序的 sort key；`decorate_tags` 改为把缓存里的共享 assignment 克隆到行（两次引用计数），并按内容相等跳过已是同一标签集的行；`FilterDecorate` 不再克隆 `tag_definitions`。
  - `adopt_tags` 每条结果构造一次 assignment 后同时写入 `tags_cache`（按路径共享）和匹配行；`refresh_tag_definitions` 用 `with_definitions` 复用旧 id Arc 只重算 sort。UI 标签角色读 `row.tags.ids()`；`stored_row_bytes`、`SortEntry` 与分组逻辑同步改用共享结构。新增 `tag_assignment_shares_ids_and_recomputes_sort_on_definition_change` 单测固定定义顺序、id Arc 复用与空值不分配。
- **实测**（同机 release，`QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib --release reports_the_cost_of_tag_patching -- --ignored --nocapture`，7 次中位；改动前为本轮修改前构建的 release 二进制重跑同一基准）：

  | 场景 | 改动前 | 改动后 | 变化 |
  |---|---:|---:|---:|
  | 空缓存，每批 | 0.000 ms | 0.000 ms | 同 |
  | 可见 512 缓存，每批 | 6.192 ms | **3.327 ms** | −46% |
  | 全量 120k 缓存，每批 | 58.516 ms | **19.202 ms** | −67% |
  | 可见 512 缓存，单遍 | 3.236 ms | **2.838 ms** | −12% |
  | 全量 120k 缓存，单遍 | 60.517 ms | **19.546 ms** | −68% |

  全量缓存下剩余约 19 ms 主要是 12 万次路径/名称哈希查找，逐行克隆已不再按行分配字符串。
- **检查**：`QMAKE=C:/Qt/6.12.1/msvc2022_64/bin/qmake.exe cargo test --offline -p dae-qt --lib -- --test-threads=1`：**299 passed / 0 failed / 6 ignored**。
