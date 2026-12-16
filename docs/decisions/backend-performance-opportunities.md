# 后端性能机会清单（dae-core 与 Qt 桥接层）

> **日期：2026-12-16 · 基线：`8e39e74` · 状态：§1 已实施并实测（见 §9）；§2–§6 待办**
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
| 2 | **P1** | 图片缩略图无持久磁盘缓存，解码并发固定 2 | `crates/dae-core/src/fs/thumbnails/windows.rs`、`crates/dae-qt/cpp/image_provider.cpp`、`jpeg_thumbnail.cpp` | 只有视频有 `thumbnail-cache`；图片只进 256 项内存 `QCache`；2 线程按 MF 4K 视频标定 | 1,200 张图片目录的网格冷进入、重启重进、滚动 CPU 与 >16.7 ms 帧间隔 |
| 3 | **P1** | USN 首次/重置全盘 MFT 扫单线程且整树驻内存 | `crates/dae-core/src/fs/file_index/usn.rs` | `sweep()` 单线程 → 内存 `FrnTree` → 批量写库；ReFS `crawl_volume` 串行 BFS；1 MiB 缓冲未复测 | 复测 C: 首扫时间/峰值内存；改后可续扫、同机对比 |
| 4 | **P2** | FilterMenu 筛选变更触发整目录重读 | `crates/dae-qt/src/model.rs` | `set_filters` → `reload()` → 重新枚举；未过滤行不保留 | 12 万行本地与 SMB/SFTP 目录切 kind/modified/size/name 的就绪延迟 |
| 5 | **P2** | 传输全局槽位未按主机分组；单文件字节级续传缺后端 | `transfer-queue-slots.md`、`transfer-control.md` | 4 槽全局共享；`open_append` 六后端未齐、WebDAV 缺 `finish()` | 同主机 4 并发 vs 分主机并发的墙钟/吞吐；续传重复字节数 |
| 6 | **P3** | 存量小项（终端 PTY 读缓冲、watcher 刷新计时、标签 `by_name` 等） | `crates/dae-core/src/pty.rs` 等 | 见 §6 | 按各项说明先测后动 |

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

### 现状与根因

1. 只有**视频**首帧写了 `%LOCALAPPDATA%\<app>\thumbnail-cache`（`crates/dae-core/src/fs/thumbnails/windows.rs:11-12`，常量 `:31-33`，`cache_root()` `:62-70`）。进程内图片缩略图（EXIF 内嵌 JPEG：`crates/dae-qt/cpp/jpeg_thumbnail.cpp`；WIC PNG：`crates/dae-qt/cpp/image_provider.cpp` 的 WIC 路径；Shell 回退）只进进程内 `QCache`（`image_provider.cpp:45` 256 项，`:256-263`），重启或超过容量就重解。
2. 缩略图 `QThreadPool` 固定 2 线程（`image_provider.cpp:46-50` 的 `kThumbnailThreads`），注释写明这是按 Media Foundation H.264 1080p/4K 视频测出来的（8 并发 4K 解码比串行慢一倍，4 并发也比 2 慢），并不适合作为 3–7 ms 量级 WIC PNG / 亚毫秒 EXIF 图块的并发上限。
3. [`listing-selection-costs.md`](listing-selection-costs.md) 已把“缩略图解码”标为继续压网格进入 CPU 的最大单项，需要“缩略图磁盘缓存或并行解码管线”。此后落地的 `2a1446d`（WIC PNG）、`704a759`（EXIF JPEG）、`0184a56`（D3D11 视频）降了单张成本，但**图片持久缓存与并发拆分还没做**。

### 优化方向

1. 把现有 `DAE1` 私有缓存格式扩展到 WIC/EXIF 图片图块：键至少含 `path + source mtime + source size + 目标框`（必要时加解码器版本）；写入沿用原子替换，读命中直接返回像素。
2. 图片与视频分开限并发（或按任务类型选线程数）：MF 视频维持实测最优的 2；小图解码单独测 2/4/N 的进入与滚动 CPU/掉帧，再定上限。
3. 可选：视频缓存目前无容量上限（[`thumbnail-video-windows.md`](thumbnail-video-windows.md) 末尾），加 LRU/上限属于磁盘卫生，顺带纳入缓存层；HEVC/AV1/>4096 视频仍走 Shell（同文档），需先探测 GPU 解码器能力再放开。

### 实测与验收门槛

- 语料沿用 [`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md)、[`grid-view-prewarm.md`](grid-view-prewarm.md)：1,200 张图片目录，测首次进入网格 CPU、退出重进、重启进程后重进、网格滚动 2 s 的帧间隔（>16.7 ms 次数）与 CPU；图片集包含 1024×1024 PNG、2048×2048 EXIF JPEG 与无 EXIF 大 JPEG。
- 验收：重启后重进网格不再重复解码整屏（缓存命中路径）；图片并发调整后冷进入 CPU 下降且滚动无新增 >16.7 ms 间隔；改 mtime 后重解码，无陈旧缩略图。

---

## 3. USN 首次建库 / 日志重置仍是单线程全盘 MFT 扫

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

### 现状与根因

- 传输槽位全局共享（[`transfer-queue-slots.md`](transfer-queue-slots.md) §2 定为 4）；§4 明确留了“如果实测发现同盘/同主机并发互相踩踏，下一步按 `vfs` 后端/主机分组限并发”，未实施。
- 单文件字节级续传仍缺后端“按偏移续写”：`open_append` 需要 6 个后端各写一遍，并需要跨进程持久化记录（[`transfer-control.md`](transfer-control.md) §6）；WebDAV 上传缺 `finish()`（[`p1-integrations.md`](p1-integrations.md)）。受影响的是大文件中断后重传的字节数，不是成功路径吞吐。

### 优化方向与门槛

- 先做争用测量：同一 SMB/SFTP/云主机 4 并发 vs 分主机并发的大文件传输墙钟与吞吐；确认互相踩踏后再按 host/后端分组限并发（FIFO + 令牌桶不变）。
- 字节续传按 [`transfer-control.md`](transfer-control.md) 的计划执行：持久化记录 + 各后端 `open_append`/`finish` 补齐，验收看取消后续传的重复字节数与校验正确性。

---

## 6. 存量小项（按需，收益未定）

- **终端重输出**：输出按帧合并后 10 万行 CPU 3.09 → 2.30 s（[`listing-shell-costs.md`](listing-shell-costs.md) §10.5），剩余在 PTY 读取与网格解析；`crates/dae-core/src/pty.rs:406` 读缓冲 16 KiB，可试更大缓冲/批读并测 CPU 与输入延迟。收益最低，别先动。
- **watcher 刷新路径**：整段仍未计时（[`listing-shell-costs.md`](listing-shell-costs.md) §4.3、§9.1）；先用真实构建负载量 `stat_named_children` 补丁成本，再决定是否值得。`ReadDirectoryChangesExW` 已实测否决（[`windows-performance-opportunities.md`](windows-performance-opportunities.md) §12.3）。
- **标签补丁**：`decorate_tags` 每批重建 `by_name`（仅标签缓存非空时，[`listing-shell-costs.md`](listing-shell-costs.md) §11.7）。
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

1. **先量**（都不改代码）：§1 已完成（见 §9）；§2 图片网格冷进入/重启重进 CPU；§3 1 MiB 缓冲后的 C: 首扫时间与内存。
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

- 少于 3 个 Unicode 字符的查询（如 2 字中文词「文档」、`zz`）无法使用 trigram，仍是 `name_folded` 全表扫描（比旧 `lower(name)` 扫描快约 26%）。
- `query_advanced()` 的某个 OR 分支没有 >=3 字符字面量时不使用 FTS；这是正确性优先的回退。
- 旧库升级首次打开需要回填 `name_folded`/`path_folded` 并 `rebuild` FTS；本次只有小样本单测验证正确性，未在真实大库计时，上线前应在本机索引上测一次首开耗时。
- root 过滤是不带索引的 SQL 谓词（`path_folded` 前缀范围），FTS 命中集和短查询扫描都在行上求值。若未来短查询或超大索引的子目录搜索成为瓶颈，再评估覆盖索引或按 root 分表，而不是恢复 `entries_path_folded` 索引。
