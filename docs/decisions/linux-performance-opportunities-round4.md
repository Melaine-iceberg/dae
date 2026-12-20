# Linux 平台性能优化机会（第 4 轮）：inotify 掩码、索引事件批处理与首次搜索

> **日期：2026-12-20 · 基线：`38c3e80` · 状态：P0-1、P0-2、P0-3 与 P1-1～P1-4 均已实施并实测（全卷索引边界按数据根策略落地，见 §7）；§4 低优先级与 P1-3 后续（macOS 系统池、PDF 回退、Linux PNG 解码）见 §8**
>
> 本文基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查，只列第 1–3 轮
> （[`linux-performance-opportunities.md`](linux-performance-opportunities.md)、
> [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md)、
> [`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md)）
> 尚未覆盖的 **Linux 平台专属** 性能机会。每一项都先记录现状与根因、再列优化方案和
> 验收方法；实施后只保留有正收益的改动，记录追加在 §5 与 §6。

## 0. 结论先行

优先级按「改动大小 × 触发频率 × 可测性」排：

| 优先级 | 项目 | 主要位置 | 结论 |
|---|---|---|---|
| **P0-1** | inotify 默认掩码订阅 `IN_OPEN`/`IN_CLOSE_WRITE`，两处 watcher 都在接收并丢弃 Access 事件 | `crates/dae-core/src/fs/local/linux_watch.rs:95`、`crates/dae-core/src/fs/file_index/feeder.rs:345` | **已实施并实测**：目录 broker 改 `CORE`，索引 feeder 只订阅 `CREATE|REMOVE|MODIFY_NAME`；2,000 次 open 的 Access 事件 2,000 → 0，2,000 次写入 7,470 → 目录 2,309 / 索引 0 |
| **P0-2** | 文件索引 watcher 每条事件一次 `stat` + 一个 SQLite 事务，且内容修改也 upsert | `crates/dae-core/src/fs/file_index/feeder.rs:768-857`、`crates/dae-core/src/fs/file_index/store.rs:201-209` | **已实施并实测**：Linux 忽略 Data/Metadata Modify；burst 内 upsert/remove 各一个事务；2,000 条 Create 138.15 ms → 7.75 ms（17.8×），Remove 412.01 ms → 349.88 ms（1.18×） |
| **P0-3** | 首次搜索先启动后台全树 crawl + 逐目录 watch，再同步走一遍同一棵树；全卷 root 无索引边界 | `crates/dae-core/src/fs/search.rs:223,348`、`crates/dae-core/src/fs/file_index/feeder.rs:86-119`、`crates/dae-core/src/fs/local/ignores.rs:27-28` | **并发部分已实施并实测**：`ensure` 移到前景遍历之后，60,001 文件首次搜索中位 18.23 ms → 16.18 ms（−11.3%）；全卷索引边界已按数据根策略落地（§7：Linux 搜索/索引仅 `$HOME`+可写数据卷，`/` 不索引，`.snapshots` 排除，watch 超限显式记录并在挂载变化/重试后恢复） |
| P1-1 | Linux 名称搜索仍用通用 `ignore` walker，每访问项 3 次分配；Windows 已有 `FindEntries` 快走 | `crates/dae-core/src/fs/local/search.rs:92-170` | **已实施并实测**：Linux 纯名字搜索改 `getdents64`+`d_type`，命中才 `statx`，ASCII 名字不分配折叠；60,001 文件名字搜索 12.37 → 2.30 ms（5.4×），首次搜索中位 16.18 → 5.65 ms；默认纯名字索引查询先排序截断到 200 再补元数据 |
| P1-2 | 侧栏每个卷调用完整 `mount_info::for_path`，只为了取 `read_only/in_snapshot` | `crates/dae-qt/src/sidebar_model.rs:229-231`、`crates/dae-core/src/fs/mount_info.rs:797-823` | **已实施并实测**：侧栏一次 refresh 解析一次 `MountTable`，逐卷只问 `path_is_read_only`；8 卷 1.594 ms → 0.154 ms（10.3×） |
| P1-3 | 缩略图系统池 2 线程是 Windows Media Foundation 的结论；Linux 是外部 `.thumbnailer` 进程 | `crates/dae-qt/cpp/image_provider.cpp:46-57,389-397` | **已实施并实测**：Linux 系统缩略图池 2 → 8 线程；16×1080p MP4 + 16×QOI（256 px，32 张）2 线程 729 ms → 8 线程 230 ms（3.2×）；Windows 保持 2；macOS 按外部 `qlmanage` 进程同设 8（未在 Mac 实机复测，benchmark 入口已支持）；PDF 无 `.thumbnailer` 时回退 `pdftoppm`（§8，16 个 PDF 2→8 线程 155.9 → 29.0 ms）；Linux PNG 走 Rust `image` 解码（§8，混合 RGB/RGBA 语料 3 轮中位 −8.2%，像素与 Qt 一致） |
| P1-4 | 索引 crawl 在 Linux 仍走 `std::fs::read_dir` + 每文件 5–6 次堆分配；`fold` 在 Linux 是恒等却仍 `to_owned()` | `crates/dae-core/src/fs/file_index/feeder.rs:191-220,888-898`、`store.rs:897-900` | **已实施并实测**：Linux crawl 改 `getdents64`+`d_type`、按 parent+name 装行，store 借用恒等 folded 列；60,201 行构造 29.56–40.92 → 21.31–26.12 ms（1.4–1.6×），4,000 文件完整 crawl 中位 14.08 → 13.23 ms |
| 低 | `content_search` 每文件先拼完整路径 String；终端 `drawCellText` 每 run 重复 shaping；Linux desktop actions 每次重读输入并比较 `.desktop` | `crates/dae-core/src/fs/local/content_search.rs:192`、`crates/dae-qt/cpp/terminal_item.cpp:55-72`、`crates/dae-qt/src/linux_desktop.rs:139-200` | **已实施（§8）**：缓存查询借用路径、主等宽字形 run 直接按列宽跳过 shaping、动作输入与上次写入按文件戳/版本缓存 |

## 1. 已落地基线（不重复建议）

- 目录枚举：128 KiB `getdents64` + `statx(dirfd, ...)`、批次并行、完成排序移出 GUI
  线程（亮眼结果 35,803 条 10.40 ms / 120,000 条 50.71 ms，见第 1/2 轮与
  `bench/listing-pipeline/`）。
- 目录监听：Linux 共享 broker 每目录一个 inotify watch、75 ms 合并、溢出重扫
  （[`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md) §4）。
- 索引监听：忽略感知的逐目录非递归 watch、单次并行 crawl（
  [`linux-file-index-watch.md`](linux-file-index-watch.md)）。
- 图标、标签 xattr、缩略图共享缓存与 `pidfd`、UDisks2 事件、挂载/强调色事件化、
  PGO/BOLT 覆盖：各专项文档中已实施并实测。

## 2. P0 项

### P0-1 inotify 掩码：停止订阅 Access 事件

#### 现状与根因

仓库使用 `notify` 9.0.0。它的 `Config::default()` 是
`EventKindMask::CORE | ACCESS_OPEN | ACCESS_CLOSE`，在 inotify 后端会直接翻译成
`IN_OPEN | IN_CLOSE_WRITE` 的 watch 掩码。两处 Linux watcher 都用了默认值：

- 目录视图共享 broker：`crates/dae-core/src/fs/local/linux_watch.rs:87-96` 用
  `INotifyWatcher::new(..., Config::default())`；`handle_event`（同文件 `:197-227`）
  明确把 `EventKind::Access(_)` 直接丢弃，但回调在 `:88-93` 每次仍然
  `notify_one()` 唤醒 `directory-watch-coalescer`。
- 文件索引 feeder：`crates/dae-core/src/fs/file_index/feeder.rs:345` 使用
  `notify::recommended_watcher`（内部同样是 `Config::default()`）。索引 feeder 的
  `apply_event` 对 Access 事件走 `_ => {}`，但事件已经过内核 → notify 线程 →
  mpsc → feeder 线程的完整路径。

结果是：在被监听（或索引覆盖）的目录里打开任意文件、写入后关闭，都会产生无效的
内核事件和用户态线程唤醒；索引覆盖整个 home 时，其他程序的读写都会变成 dae 的
后台唤醒。

#### 优化方案

- 目录视图只需要目录项的新增、删除、改名和元数据/内容变化（用于刷新行），使用
  `Config::default().with_event_kinds(EventKindMask::CORE)`；
- 文件索引只存 `path/name/name_folded/parent/path_folded/is_dir/frn`，文件内容、
  chmod、utime 都改不了这些字段，Linux 下只订阅
  `EventKindMask::CREATE | EventKindMask::REMOVE | EventKindMask::MODIFY_NAME`；
- 回调只在 `handle_event` 真的记录了 pending 状态时唤醒 coalescer（避免无变化唤醒）。

非 Linux 的 feeder 后端行为不变；目录 broker 本身只在 Linux 编译。

#### 测量与验收

1. 用 `strace -e inotify_add_watch` 或直接构造 `INotifyWatcher` 的对比测试，确认
   watch mask 不再包含 `IN_OPEN` / `IN_CLOSE_WRITE`；
2. 在受监听目录内执行 N 次文件 open/read/write/close，对比改动前后回调收到的
   Access 事件数、coalescer 唤醒次数和线程 CPU；
3. 目录事件延迟（已有 `a_step1_event_latency_benchmark`）不得变差，创建/删除/改名
   仍能收到 `DirectoryChanged`。

### P0-2 文件索引 watcher：批量提交并忽略无关 Modify

#### 现状与根因

`feeder.rs` 的 `watch_loop` 虽然会在一次唤醒里 drain 最多
`COALESCE_LIMIT = 1024` 条事件（`feeder.rs:418-433`），但每条事件仍逐条落库：

- `apply_event` 的 `EventKind::Modify(_)`（`feeder.rs:806-810`）会命中 Linux 的
  `IN_MODIFY`（`Modify(Data)`）与 `IN_ATTRIB`（`Modify(Metadata)`），对每个路径调用
  `upsert_path`；`upsert_path` 做一次完整路径 `symlink_metadata`，再
  `upsert_batch(..., vec![entry])`（`feeder.rs:828-840`）；
- `Store::upsert` 每次调用自己开一个事务（`store.rs:201-209`）；
- `EventKind::Remove` 的每个路径在 `remove_paths` 里单独调用 `store.forget_root`
  （`feeder.rs:851-857`），`forget_root` 也是独立事务（`store.rs:554-567`），还会
  更新 `roots`/`volumes`。

一次构建、解压或 `rm -rf` 产生 N 条事件就是 N 个 SQLite 事务（含 FTS 维护）；而
普通文件写入对索引字段没有任何影响，这次 `stat` + 写事务是纯浪费。

#### 优化方案

1. Linux 下索引 `apply_event` 忽略 `Modify(Data)` / `Modify(Metadata)`；配合 P0-1
   的掩码，内核层面也不再产生这些事件；
2. 一个 drain 批次内按到达顺序收集 upsert/remove 操作：同类路径合并成一个
   `Store::upsert` 批次；删除走一个批量删除事务（新增 `Store::forget_paths`，在单个
   事务里循环现有的子树删除语句）；
3. 保持顺序约束：在 remove、rename 之前先 flush 已收集的 upsert（反之亦然），避免
   「延迟的 upsert 越过 remove 把已删行复活」；
4. `WatchBackend::handle` 供单测按单事件同步语义保留；生产 `watch_loop` 走批量入口。

#### 测量与验收

- 在临时索引上构造 N=1,000/5,000 条 Create、Remove、混合事件，对比逐条提交与批量
  提交的墙钟、SQLite 事务数和最终索引内容；
- 在包含该索引根的真实目录里跑一次批量建文件/删除/改名周期，验证最终查询结果与
  目录一致、卡顿不超过改动前；
- 事件顺序测试：create→remove 同一路径、remove→create 同一路径、rename 前后夹
  upsert，最终状态正确。

### P0-3 首次搜索与后台索引 crawl 拆开；系统卷索引边界

#### 现状与根因

`crates/dae-core/src/fs/search.rs:216-225` 和 `:329-350` 在 root 未被索引覆盖时，
先调用 `file_index::ensure(root)`，再同步执行 `backend.search(...)`：

- `ensure` 会 `feeder::start` 启动 crawl 线程，crawl 用
  `available_parallelism().min(12)` 个线程遍历整棵树，并在每个目录挂 inotify
  （`feeder.rs:92-119`）；
- 同一条 `search_local` 紧接着用 `ignore` walker 再走一遍同一个 root。

首次在 home 或大目录搜索等于两个全树遍历并行抢 I/O 和 CPU，用户等的前景结果被后台
crawl 拖慢。Windows 上 USN 首扫是 MFT 读取、成本形态不同；Linux 上这是两个目录树
遍历。

另外，“所有位置” 搜索在 Linux 上取 `sidebar::volume_roots()`（
`crates/dae-qt/src/search_model.rs:809`、`crates/dae-core/src/fs/sidebar.rs:125-143`），
根文件系统 `/` 是 `/dev/...` 挂载，会被交给 `ensure("/")`。索引忽略规则只有
`.git` / `node_modules` / `target`（`ignores.rs:27-28`），于是 crawl 会遍历并 watch
`/usr`、`/var`、`~/.cache` 等；目录数超过 `max_user_watches` 时 crawl 在
`MaxFilesWatch` 处放弃并 `forget_root`，`STARTED` 保持锁存（`feeder.rs:393-395`），
该进程之后不会再尝试索引这个 root，但每次搜索仍走完整前景遍历。

#### 优化方案

本轮先落地无产品行为争议的部分：

1. 把 `file_index::ensure(root)` 从 `backend.search` 之前移到前景遍历结束之后（结果
   返回前仅启动线程、不阻塞），让首次搜索不再与 crawl 同时走树；
2. 索引根范围/全卷策略涉及产品取舍（是否把系统目录纳入索引、是否只用前景遍历或
   平台索引 tracker3/baloo），先测量再决定，不在本轮静默改搜索范围。

#### 测量与验收

- 合成树（大目录/多级目录，未覆盖索引）首次名称搜索：对比改动前后墙钟与 CSV/CPU
  时间；确认首次结果集合、顺序不变；
- 根目录上的“所有位置”搜索记录 crawl 产生的 watch 数、线程数和是否触发
  `MaxFilesWatch`，作为下一步产品取舍的输入；
- 第二次搜索（索引已覆盖时）路径不受影响。

## 3. P1 项

> 以下保留原始走查记录；实施改动与实测见 §6。

### P1-1 Linux 名称搜索快走

`crates/dae-core/src/fs/local/search.rs:92-170` 对每个访问项做
`to_string_lossy().into_owned()`、`path_to_string(...)` 以及
`name.to_lowercase()`（非语法查询），单条目至少 3 次分配；Windows 已用
`FindEntries` 避免 `<DirEntry>`/全路径。后续可复用现有
`getdents64` + `d_type` + `statx(dirfd, name)` 原语，只对命中项取元数据、对 ASCII
名字用不分配的折叠匹配。索引查询本身还会对最多 `5 * MAX_RESULTS` 个候选逐个
`backend.stat`（`search.rs:203-218,495-498`），默认纯名字查询可排序截断到 200 后再补
元数据。

### P1-2 侧栏 mount_info 放大

`sidebar_model.rs:229-231` 只为 `read_only || in_snapshot` 就逐卷调用
`mount_info::for_path`（`mount_info.rs:797-823`），其中包含重新读
`/proc/self/mountinfo`、`statvfs`、snapper 探测和 `.snapshots` `read_dir`。可一次
refresh 解析一次 mount table 并批量计算。

### P1-3 缩略图系统池平台化

`image_provider.cpp:46-50` 的 2 线程基于 Windows Media Foundation H.264 的实测；
Linux 系统缩略图是外部 `.thumbnailer` 进程，worker 数应按 Linux 语料（PDF/视频/图片）
重新测。Linux 也没有 Windows 的 WIC PNG 缩放解码路径，PNG 密集目录可另行测量。

### P1-4 索引 crawl 枚举与分配

`feeder.rs:191-220` 非 Windows 仍用 `std::fs::read_dir` + `entry.path()`，
`entry_from_path`（`:888-898`）再分配 `name`/`parent`，`store.rs:897-900` Linux 的
`fold()` 恒等却仍 `to_owned()` 两份。Linux 分支改用 `d_type` 遍历、按 parent+name
构造并借用 folded 列即可减少冷 crawl 分配。

## 4. 低优先级 / 顺手项

- `content_search.rs:192`：每访问一个普通文件先 `path_to_string(entry.path())`，
  可用 `&str` 查缓存表，只在命中/写回时分配；**已实施（§8.1）**。
- `terminal_item.cpp:55-72`：`drawCellText` 先 `horizontalAdvance` 再 `drawText`，
  每帧对同一 run shaping 两次；主等宽字体 run 可直接按 `列数 * cellWidth` 跳过测量；
  **已实施（§8.2）**。
- `linux_desktop.rs:139-200`：每次导航后的 `refresh_actions` 重新读 favorites/recents
  并比较 `.desktop`，可缓存上次输入；**已实施（§8.3）**。

## 5. 实施与实测记录（2026-12-20）

环境：AMD Ryzen 9 7940H（16 线程，8 核）、Arch Linux、内核 `7.3.9-2-cachyos`、
rustc 1.100.1、`cargo test --release`（workspace release profile，`lto = "fat"`），
`/tmp` 为 tmpfs；inotify `max_user_watches = 524288`。

### 5.1 P0-1：inotify 掩码

**改动**：

- `crates/dae-core/src/fs/local/linux_watch.rs`：`INotifyWatcher::new` 改用
  `Config::default().with_event_kinds(EventKindMask::CORE)`；`handle_event` /
  `PendingChange::record` 返回是否新武装了 deadline，回调只在这种情况下调用
  `notify_one()`；
- `crates/dae-core/src/fs/file_index/feeder.rs`：Linux 的 `arm_backend` 改用
  `RecommendedWatcher::new(..., Config::default().with_event_kinds(CREATE | REMOVE | MODIFY_NAME))`；
  非 Linux 分支保持 `recommended_watcher(...)` 不变。

**事件数实测**（独立 notify 9.0.0 release harness，N=2,000，每次操作后等 80 ms
drain，统计回调收到的 `notify::Event`）：

| 操作（2,000 个文件） | `Config::default()`（CORE + OPEN + CLOSE_WRITE） | `CORE` | 索引掩码（CREATE \| REMOVE \| MODIFY_NAME） |
|---|---:|---:|---:|
| 打开并读取现有文件 2,000 次 | 2,000（全部 `Access`） | **0** | **0** |
| 覆盖写入现有文件 2,000 次 | 7,470（4,000 `Access` + 3,470 `Modify::Data`） | 2,309（仅 `Modify::Data`） | **0** |

因此目录 broker 的读路径少 2,000 次内核事件 + 回调/锁/条件变量唤醒，写路径少
4,000 次 Access 事件；索引 feeder 在这两种场景都不再产生任何无效事件。目录事件
延迟用既有 `a_step1_event_latency_benchmark` 抽查 3 次（release）：中位
75.480 / 75.497 / 75.510 ms（第 3 轮基线 75.28 ms，差在噪声内），P95 76.015–76.162 ms。

**正确性**：新增 `the_index_watcher_ignores_file_accesses_and_content_writes`（50 次读 +
20 次覆盖写后生产 watcher 通道无事件，新建文件仍收到 Create）；`linux_watch::tests`
8 passed / 1 ignored。

### 5.2 P0-2：索引事件批处理

**改动**：

- `crates/dae-core/src/fs/file_index/feeder.rs`：
  - Linux 下 `apply_event_into` 忽略 `Modify(Data)` / `Modify(Metadata)`（非 Linux 保持
    原行为）；
  - `PendingIndexChanges` 在一个 drain burst 内积累 create/upsert 与 remove：连续
    create 合并成一次 `Store::upsert`，连续 remove 合并成一次批量删除；遇到 remove /
    rename 前先 flush 已收集的 upsert，遇到 upsert 前先 flush 已收集的 remove，保持
    到达顺序；
  - `WatchBackend::handle_burst` 供 `watch_loop` 使用；原 `handle` 保留为 test-only
    单事件包装，既有单测语义不变；
  - `remove_paths` 改调 `Store::forget_paths`。
- `crates/dae-core/src/fs/file_index/store.rs`：新增 `forget_paths(&[String])`，在一个
  SQLite 事务内对每个路径执行原 `forget_root` 的子树删除 + FTS 删除语句；`forget_root`
  复用同一 `forget_subtree` 助手。

**实测**（`reports_event_batch_apply_cost`，release，N=2,000，三轮交替取中位）：

| 场景 | 逐事件路径（旧形状） | 批量路径（新形状） | 中位变化 |
|---|---:|---:|---:|
| 2,000 条 Create 事件应用（含每条一次 `stat`） | 138.150 ms（132.83 / 138.15 / 139.43） | **7.753 ms**（7.81 / 7.75 / 7.67） | **−94.4%（17.8×）** |
| 2,000 条 Remove 事件应用 | 412.008 ms（404.39 / 412.01 / 412.11） | **349.881 ms**（344.66 / 350.13 / 349.88） | **−15.1%（1.18×）** |

Remove 的剩余成本主要是每路径 FTS 删除 SQL（子树谓词 + `entries_name_fts` 的
`SELECT`/`DELETE`），事务提交本身占比小；该路径仍为正收益。Create 收益同时来自
「一次事务」与 Linux 不再处理无效的 Modify 事件。

**正确性**：新增 `a_batch_preserves_order_across_creates_removes_and_renames`，覆盖
同一 burst 内 create→remove 不复活、remove→create 最终存在、create 后紧接 rename
（From/To 配对）先 flush 再搬移子树。`fs::file_index::feeder::tests` 其余用例通过；
`cargo test -p dae-core --lib --release` 全量 **657 passed / 3 failed（均为既有的
Windows 路径断言，见下）/ 36 ignored**。

### 5.3 P0-3：首次搜索与索引 crawl 拆开

**改动**：`crates/dae-core/src/fs/search.rs` 两处覆盖分支把
`file_index::ensure(root)` 从 `backend.search(...)` 之前移到前景遍历完成且 generation
仍有效之后；`ensure` 本身只启动 feeder 线程，不阻塞结果返回。全卷索引边界（“所有
位置”下的 `/` 是否自动建索引、系统目录/缓存目录的索引 ignore 规则）涉及产品取舍，
本轮未改。

**实测**（`reports_first_search_latency`，fixture `/tmp/dae-search-bench-r4`：200 个目录 ×
300 个文件 + 1 个命中的 `needle-target.txt` = 60,001 个文件，tmpfs，每次全新进程 +
全新临时索引库，query `needle`，结果均为 1 条）：

| 版本 | 5/12 次样本（µs） | 中位 |
|---|---|---:|
| 改动前（`ensure` 在前景 walk 之前） | 20601 / 17752 / 18889 / 17855 / 18234（5 次） | **18234 µs** |
| 改动后（`ensure` 在前景 walk 之后） | 15448 / 20583 / 15013 / 16096 / 15962 / 19852 / 14933 / 18043 / 17537 / 16345 / 15783 / 16269（12 次） | **16182.5 µs** |

中位 **18.23 ms → 16.18 ms（−11.3%）**；两组均有离群值（改动后 19.85/20.58 ms），
方向与“去掉首次搜索期间并行的 12 线程 crawl + 逐目录 watch”一致。跨版本墙钟不是同一
进程交替 A/B，绝对数受页面缓存/机器状态影响，只作为本轮保留该改动的依据。

**后续（已在 §7 按数据根策略落地）**：原计划记录的全卷 `/` crawl 目录数/watch 数、
触发 `MaxFilesWatch` 后的状态与平台索引（tracker3/baloo）覆盖率；§7 改为不默认
索引 `/`，搜索范围与索引范围统一到数据根。

### 5.4 检查结果

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib --release`（全量） | 657 passed / 3 failed / 36 ignored；3 failed 为 Linux 上既有的 Windows 路径断言：`feeder::tests::parent_of_derives_the_containing_directory`、`file_index::tests::coverage_prefix_is_separator_aware`、`store::tests::upsert_then_query_round_trips` |
| `fs::file_index::feeder::tests`（含新增用例与 ignored 基准） | 新增用例通过；`reports_event_batch_apply_cost` 3 轮输出见 §5.2 |
| `fs::local::linux_watch::tests` | 8 passed / 1 ignored |
| `fs::search::tests` | 8 passed / 1 ignored（新增 `reports_first_search_latency` 为 ignored 基准） |
| `reports_first_search_latency` | 见 §5.3 |
| `git diff --check` / 改动文件 `rustfmt --check` | 通过（`search.rs` 既有未改动测试行仍有原仓库格式差异，未连带格式化） |

复现命令：

```bash
cargo test -p dae-core --lib --release --no-run
BIN=$(find target/release/build/dae-core -type f -name 'dae_core-*' -perm -111 | head -1)

DAE_SEARCH_BENCH=/tmp/dae-search-bench-r4 "$BIN" --ignored --nocapture \
  reports_first_search_latency

"$BIN" --ignored --nocapture reports_event_batch_apply_cost

"$BIN" --ignored --nocapture --test-threads=1 \
  fs::local::linux_watch::tests::a_step1_event_latency_benchmark
```

## 6. P1 实施与实测记录（2026-12-20）

环境同 §5。

### 6.1 P1-1：Linux 名称搜索快走与索引候选后置元数据

**改动**：

- `crates/dae-core/src/fs/local/linux_directory.rs`：新增流式
  `LinuxDirIter`/`LinuxDirRecord`/`LinuxDirEntry`（128 KiB `getdents64` 窗口、暴露
  `d_type`、按需 `statx(dirfd, name)`）；`kind_of_mode`/`timestamp_millis` 提为 crate 内可见。
- `crates/dae-core/src/fs/local/search.rs`：Linux 非语法查询改走 `search_walk_linux`：
  `d_type` 判定目录与深度，忽略基名（`.git`/`node_modules`/`target`）在名字层直接
  跳过，ASCII 名字与已折叠查询原地比较，命中项才 `statx` 并构造 `SearchEntry`；目录
  任务复用 Windows 的 `SearchWork` 队列。语法查询与其他平台仍走原 `ignore` walker
  （抽为 `search_walk_ignore`）。
- `crates/dae-core/src/fs/local/ignores.rs`：新增 `is_always_ignored_name`，供按名字
  匹配的遍历与 `Override` 保持同一答案。
- `crates/dae-core/src/fs/search.rs`、`file_index/{mod,store}.rs`：`SearchFilters::is_name_only`
  的默认纯名字查询用 `query_with_kind` 返回 `(path, is_dir)`，索引候选无元数据参与
  排序并先截断到 200，再对留下的行 `backend.stat` 补齐 kind/size/modified；带
  `kind`/`size`/`dm`/深度过滤或语法查询保持原逐候选 `stat` 路径。

**实测**（release，fixture `/tmp/dae-p1-tree`：200 目录 × 300 文件 +
`needle-target.txt` = 60,001 文件，tmpfs）：

- `reports_the_cost_of_a_name_search`（query `explorer`，0 命中，7 次中位）：改动前
  **12.37 ms**（11.73 / 13.29）→ 改动后 **2.30 ms**（2.12 / 2.61），**−81.4%（5.4×）**。
- `reports_first_search_latency`（query `needle`，每次全新进程 + 全新临时索引库，5 次）：
  `5465 / 5396 / 5717 / 5650 / 5860 µs`，中位 **5.65 ms**；§5.3 第 4 轮 P0-3 同形
  fixture 基线 16.18 ms，**−65.1%**，结果仍为 1 条。

**正确性**：`fs::local::search::tests` 8 passed / 1 ignored（大小写、深度、忽略目录、
从忽略目录内搜索、取消、排序截断）覆盖新 walker；`covered_root_answers_from_the_index_not_the_walk`
与 `supports_advanced_syntax_across_walk_and_sqlite_store` 通过（覆盖根默认查询走
索引快路，语法查询仍走原 walker）。

### 6.2 P1-2：侧栏 mount_info 放大

**改动**：

- `crates/dae-core/src/fs/mount_info.rs`：新增 `MountTable`——`load()` 一次读取并解析
  `/proc/self/mountinfo`（含 fallback），`path_is_read_only(&Path)` 回答
  `read_only || in_snapshot`；自由函数 `path_is_read_only` 委托它。
- `crates/dae-qt/src/sidebar_model.rs`：`refresh` 在 `spawn_blocking` 里与基础行一起加载
  一次 `MountTable`，卷循环只调用 `mount_table.path_is_read_only(...)`，去掉每卷
  `for_path` 的 `statvfs`、快照 walk 与 Snapper PATH 探测。

**实测**（`reports_sidebar_read_only_resolution_cost`，release，8 个真实挂载点
`/ /home /tmp /var /usr /etc /opt /run`，7 次中位）：

| 形状 | 中位 |
|---|---:|
| 旧：逐卷 `for_path`（只取 `read_only || in_snapshot`） | 1.594 ms |
| 新：一次 `MountTable::load` + 逐卷 `path_is_read_only` | **0.154 ms** |

**−90.3%（10.3×）**。

**正确性**：新增 `mount_table_snapshot_answers_read_only_paths`（只读挂载、快照路径、
普通 rw 挂载、bind 子挂载）；`cargo test -p dae-qt --lib` **307 passed / 9 ignored**。

### 6.3 P1-3：缩略图系统池平台化

**改动**：`crates/dae-qt/cpp/image_provider.cpp` 的 `kSystemThumbnailThreads` 按平台取值：
Windows 保持 2（Media Foundation 结论），Linux 改为 **8**（外部 `.thumbnailer` 进程），
其他平台保持 2 待测；注释记录实测依据。

**实测**（新增 `reports_system_thumbnail_pool_scaling`，release，
`XDG_CACHE_HOME=/tmp/dae-thumb-bench-cache`，语料 16×1080p H.264 MP4
（`ffmpegthumbnailer`）+ 16×1024² QOI（`glycin-thumbnailer`）= 32 张，256 px，每档
3 轮中位，两次 release 运行）：

| workers | 2 | 3 | 4 | 6 | 8 | 10 | 12 | 16 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 第一次 (ms) | 729.2 | 525.9 | 388.7 | 288.6 | **230.4** | 228.9 | 216.5 | 212.7 |
| 第二次 (ms) | 705.0 | 510.5 | 361.3 | 279.1 | **216.2** | 215.4 | 206.6 | 181.7 |

2 → 8 **−68%～−69%（3.2–3.3×）**；10 与 8 持平，继续加只在大语料上小赚并与 16
硬件线程争抢。
本机 `/usr/share/thumbnailers` 没有 PDF 处理器（`producer_for` 对 PDF 直接返回
None，不派生进程），因此并发收益来自视频与图像两种外部进程；Linux 无 WIC PNG
缩放路径的 PNG 密集目录按原计划另行测量，本轮未改。

**正确性**：`fs::thumbnails::tests` 2 passed / 1 ignored；`cargo test -p dae-qt --lib`
**307 passed / 9 ignored**（含 C++ 桥编译）。

### 6.4 P1-4：索引 crawl 枚举与分配

**改动**：

- `crates/dae-core/src/fs/file_index/feeder.rs`：Linux `for_each_child` 复用
  `LinuxDirIter`，只读 `getdents64` 的 `d_type`（`DT_UNKNOWN` 才 `statx`），忽略基名
  先于路径构造；crawl 每目录算一次 parent 文本，逐项用 `entry_from_parts`/
  `join_child_path` 构造 `path`/`name` 并复用父文本，删掉 `read_dir` +
  `entry.path()` + `entry_from_path` 路径（非 Linux 保留原路径）。
- `crates/dae-core/src/fs/file_index/store.rs`：`upsert_rows` 在 Linux（fold 恒等）直接
  借用 `entry.name`/`entry.path` 绑定 `name_folded`/`path_folded`，不再每行两次
  `to_owned`；Windows/macOS 保持 `to_lowercase` 分配。

**实测**：

- `reports_crawl_row_building_cost`（`DAE_CRAWL_BENCH=/tmp/dae-p1-tree`，60,201 行，
  5 轮交替中位，两次运行）：旧形状 `40.92 / 29.56 ms` → 新形状 `26.12 / 21.31 ms`，
  **1.6× / 1.4×**；两形状生成的 path/name/parent/is_dir 逐行相等（测试断言）。
- `reports_single_pass_crawl`（4,000 文件 + 241 目录 + 忽略树，release，7 次中位）：
  旧 14.08 ms → 新 **13.23 ms**（样本 8.65–14.02 ms）；完整 crawl 中 SQLite upsert
  占主要部分，行构造收益被稀释，方向与行构造基准一致。

**正确性**：`crawl_populates_entries_and_marks_the_root_covered`、
`the_crawl_mounts_watches_as_it_walks`、`watcher_events_upsert_remove_and_rename` 等通过。

### 6.5 检查结果

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib --release`（全量） | **658 passed / 3 failed / 39 ignored**；3 failed 仍为 Linux 上既有 Windows 路径断言（同 §5.4） |
| `cargo test -p dae-qt --lib` | **307 passed / 9 ignored** |
| `cargo check -p dae-core --tests -p dae-qt` | 通过（仅既有警告） |
| `git diff --check` / 改动文件 `rustfmt --check` | 通过（`search.rs` 既有未改动测试行保留原格式差异） |
| 基准 | 见 §6.1–§6.4 |

复现命令：

```bash
cargo test -p dae-core --lib --release --no-run
BIN=$(find target/release/build/dae-core -type f -name 'dae_core-*' -perm -111 | head -1)

# P1-1（fixture：200 目录 × 300 文件 + needle-target.txt = 60,001 文件）
DAE_SEARCH_BENCH=/tmp/dae-p1-tree "$BIN" --ignored --nocapture reports_the_cost_of_a_name_search
DAE_SEARCH_BENCH=/tmp/dae-p1-tree "$BIN" --ignored --nocapture reports_first_search_latency

# P1-2
"$BIN" --ignored --nocapture --test-threads=1 reports_sidebar_read_only_resolution_cost

# P1-3（语料：16×mp4 + 16×qoi 同内容硬链接；全新缓存目录）
XDG_CACHE_HOME=/tmp/dae-thumb-bench-cache DAE_THUMB_BENCH=/tmp/dae-thumb-corpus \
  "$BIN" --ignored --nocapture --test-threads=1 reports_system_thumbnail_pool_scaling

# P1-4
DAE_CRAWL_BENCH=/tmp/dae-p1-tree "$BIN" --ignored --nocapture --test-threads=1 reports_crawl_row_building_cost
"$BIN" --ignored --nocapture --test-threads=1 reports_single_pass_crawl
```

## 7. 全卷索引边界：数据根策略（2026-12-20）

**决定**：Linux 默认不索引 `/`，也不把系统树放进“所有位置”。搜索范围与索引范围共用
同一组数据根：`$HOME` + 挂载的可写块设备数据卷，排除 `/`、`/usr`、`/var`、`/etc`、
`/boot`、`/run`、`/proc`、`/sys`、`/dev`、`/tmp`、`/root`、整个 `/home` 挂载、
`/snap`、`/nix`、`/lib*`、`/bin`、`/sbin`、只读挂载、网络/FUSE 伪文件系统与
`.snapshots`；多个根按路径包含关系去重（父根吸收嵌套挂载）。`/run/media` 例外保留，
因为 udisks2 把可移动盘挂在那里。系统路径仍可在所在目录里显式「此文件夹/子文件夹」
搜索（前景 walk + 既有 tracker3/baloo 候选），但不会触发 crawl/watch 索引。

**改动**：

- 新增 `crates/dae-core/src/fs/search_roots.rs`：`data_roots()` 生成数据根（稳定排序、
  父根优先去重）；`index_root_for(root)` 把任意查询/浏览路径归并到包含它的数据根，
  系统路径返回 `None`。内部按组件边界比较（`/home/ada2` 不属于 `/home/ada`）。
- `crates/dae-core/src/fs/sidebar.rs`：Linux `volume_roots()`（“所有位置” scope）改用
  `search_roots::data_roots()`，不再按设备把 btrfs 的 `/` 和 `/home` 折叠成 `/`。
- `crates/dae-core/src/fs/file_index/mod.rs`：Linux `ensure()` 先过 `index_root_for`，
  非数据路径直接跳过；新增 `IndexStatus`、`IndexFailure::WatchLimit`、`index_status`、
  `retry_failed`、`note_mount_change`。打开旧索引库时 `prune_non_data_roots`
  删除旧的非数据根（如 `/`、`/home`、`/usr`），并把它覆盖的有效根标回未覆盖以便
  下次搜索重建。`crates/dae-core/src/fs/mount_info.rs` 给 `MountTable` 增加只读
  `entries()` 供策略模块读取已解析挂载表。
- `crates/dae-core/src/fs/file_index/feeder.rs`：`start` 在 `MaxFilesWatch` 放弃时
  记录 `IndexFailure::WatchLimit` 并打日志，不再只是无记录地锁存 `STARTED`。
- `crates/dae-qt/src/system_watch.rs`：挂载表签名变化时调用
  `file_index::note_mount_change()`，清掉 watch 超限失败与锁存，让下一次搜索重试一次。
- `crates/dae-core/src/fs/local/ignores.rs`：`ALWAYS_IGNORED` 增加 `!**/.snapshots`
  （名字快走同步识别 `.snapshots`），名称搜索、内容搜索、索引 crawl/watch 一起排除
  Snapper 快照树。

**行为变化**：

- Linux“所有位置”现在搜索 `$HOME` 与可写数据卷（本机 btrfs 布局为 `/home/melaine`
  与 `/srv`），不再遍历 `/`、`/usr`、`/var`、`/boot`；btrfs 多子卷不再折成 `/`。
- 浏览或搜索 `/usr`、`/var` 等系统路径仍可用前景 walk；有 tracker3/baloo 时其候选
  仍按根过滤后合并，但不会创建索引根或 inotify watch。
- 旧索引库里已覆盖的 `/` 等非数据根会在下次打开时被删除；被其覆盖的其它有效根
  标记为未覆盖，下次搜索重抓。
- watch 超限不再只是进程内永久锁存：`index_status(root)` 可返回
  `Failed(WatchLimit)`；挂载变化或显式 `retry_failed(root)` 后下一次 `ensure` 允许
  重试一次。

**正确性**：

- `fs::search_roots::tests` 2 passed：btrfs `/`+`/home`+`/usr`+`/boot`+`/mnt/data`+
  `/media`+`/run/media`+只读+`proc`+嵌套挂载+`.snapshots` 组合；路径归属
  `$HOME`/数据卷、系统路径拒绝与组件边界（`/home/ada2` 不匹配 `/home/ada`）。
- `fs::file_index::tests` 新增 `prunes_old_non_data_index_roots` 与
  `watch_limit_failure_clears_on_mount_change_and_retry` 通过；
  `fs::local::search::tests::skips_dependency_and_vcs_directories` 增加 `.snapshots`
  覆盖通过。
- `cargo test -p dae-core --lib --release`：**662 passed / 3 failed / 39 ignored**
  （3 failed 仍为既有 Windows 路径断言）；`cargo test -p dae-qt --lib`：
  **307 passed / 9 ignored**。
- `cargo check -p dae-core --tests -p dae-qt` 通过；`git diff --check` 通过。

**未做**：没有新增独立的「系统文件」UI scope——系统路径搜索仍从所在目录发起（并合并
既有的 tracker3/baloo 候选）；用户显式选择的额外索引根也尚未加 UI。

## 8. §4 低优先级与 P1-3 后续（2026-12-20）

环境同 §5。以下三项为 §4 的收尾，三项为 P1-3 的后续。

### 8.1 `content_search`：缓存查询不再逐文件拼路径

`content_search.rs` 原先每访问一个普通文件就先 `path_to_string(entry.path())` 拼完整
`String`，再查 `Lookup::matches`。现在：

- 新增 `display_path` 返回 `Cow<'_, str>`：Unix 直接借用 `Path` 的 `to_str()`，只有
  非 UTF-8 或 Windows 去 `\\?\` 前缀时才 `to_string_lossy`/裁剪分配。
- 缓存查询改成先得到 `Cow<str>`，以 `&str` 查表；命中时直接使用 `ContentSearchMatch`
  里的已有路径，不复制路径。
- 只有真正要写回 `pending` 缓存行、或者命中需要组装结果时，才分配拥有所有权的路径；
  缓存命中且无匹配时每个文件为零路径分配。

验证：`cargo test -p dae-core --lib --release fs::local::content_search::tests`：**7 passed
/ 2 ignored**（忽略的是基准）。没有改动搜索语义或缓存格式。

### 8.2 终端 `drawCellText`：主等宽 run 不再重复 shaping

`terminal_item.cpp` 原先每帧对每个 run 先 `QPainter::horizontalAdvance(text)` 测量，
再 `drawText(rect, ...)` 绘制，同一 run shaping 两次。现在：

- `TerminalItem` 在 `measureCells()` 时用 `QFontInfo(m_font).fixedPitch()` 判断主字体
  是否等宽，并维护主字体 `QRawFont` 及“该码点是否由主字体拥有”的缓存；
  `primaryGlyph(QChar)` 走 `QRawFont::supportsCharacter`（fallback 字体拥有的图标
  不会误判为主字体）。
- `drawCellText(..., primaryRun)`：主字体 run 的自然宽度直接取 `rect.width()`（即
  `列数 * m_cellWidth`），不再调用 `horizontalAdvance`；只有 fallback 字体 run 才
  测量并按 cell 宽度压缩。字体/字号/行高变化时在 `measureCells()` 里清空两个缓存。
- 绘制与文本布局参数保持不变。

验证：C++ bridge 随 debug/Release `dae-qt` 编译通过；app 启动无错误。没有独立的
帧时间基准，收益是结构性减少每帧每个主等宽 run 的一次 shaping。

### 8.3 Linux quick actions：缓存输入与上次写入

`crates/dae-qt/src/linux_desktop.rs` 的 `refresh_actions` 原先每次导航都：

- 读 favorites 文件并解析、读 hidden places、枚举系统 places、处理 recents、取
  `current_exe`；再比较生成的 `.desktop` 与磁盘内容。

现在 `DesktopCache` 缓存：

- 最近写入的 favorites/hidden places 的 `(mtime, len)` 戳与解析结果，以及最近一次
  `recents::revision()`；输入未变时零文件重读。
- 系统 places（依赖挂载/目录，刷新在同一进程里不重复探测）和 `current_exe`。
- 上次生成的 `.desktop` 期望内容与写入戳：期望内容相同且文件戳未变时，跳过
  `.desktop` 读取/写入；文件被外部改动时才重新比较并修复。
- `SidebarPaths`/`RecentsState` 暴露 `favorites_path`/`hidden_places_path`/
  `system_places`/`revision` 供缓存判断，不改变侧栏数据语义。

验证：release 测试通过；隔离 `XDG_*` 启动 debug app 无错误，桌面 entry 与动作刷新
路径已实际执行。

### 8.4 P1-3 后续：macOS 系统池

`image_provider.cpp` 原来仅 Linux 用 8 线程（外部 `.thumbnailer` 进程），macOS 仍
沿用 Windows Media Foundation 的 2 线程。macOS 的系统缩略图同样是外部 `qlmanage`
进程，因此 `Q_OS_MACOS`/`Q_OS_DARWIN` 也设 `kSystemThumbnailThreads = 8`；Windows
保持 2（Media Foundation 内部多线程，8 并发更慢）。`reports_system_thumbnail_pool_scaling`
的编译门控从仅 Linux 扩到 Linux/macOS，Mac 上可直接用同一语料复测。

**限制**：本机是 Linux，没有 macOS 构建/真机环境，未做 Mac 实测；线程数按与 Linux
相同的外部进程模型设定，验收入口已准备好。

### 8.5 P1-3 后续：Linux PNG 解码

Windows 的 WIC `ScaledSize` 路径只覆盖 Windows；Linux 的 Qt PNG 插件仍会解码完整
位图再缩放。现在：

- `crates/dae-core/src/fs/thumbnails.rs` 新增 `decode_png_rgba`，用已有 `image` crate
  的 PNG 解码器读取 8-bit truecolor RGB/RGBA 文件（`decode_png_rgba` 返回原始 RGBA
  字节、尺寸与 stride）；灰度、调色板与 16-bit 格式交给 Qt 原路径。
- `crates/dae-qt/src/icons.rs` 暴露 `dae_qt_decode_png_rgba` bridge；
  `image_provider.cpp` 的 `decodePngNative` 在 Linux 调用 `decodePngWithRust`，
  Windows 继续 `decodePngWithWic`，其余平台回退 Qt。
- 传入 `QImage` 为 `Format_RGBA8888`，后续缓存、`QImage::scaled` 与像素输出路径不变。
  先试过直接接系统 libpng 做缩放解码，与 Qt 自带 libpng 持平（+0.6%），已舍弃。

**测量**（`DAE_PNG_THUMB_BENCH=/tmp/dae-png-bench/corpus ... reports_png_thumbnail_decode_cost`；
release，256 px，每轮 16 个文件，共 5 轮，Qt 路径与 Rust 路径交替；语料为
14×1024² 渐变 RGBA + `testsrc` RGB + 一个高噪声 RGBA）：

| 语料 | Qt 中位 | Rust 中位 | 变化 | 像素 |
|---|---:|---:|---:|---:|
| 混合 16 文件（3 轮） | 77.99–80.54 ms | 70.77–73.90 ms | **−8.1% / −8.2% / −8.7%** | 0 差异 |
| 高噪声 RGBA | — | — | −27.2% | 0 差异 |
| `testsrc` RGB | — | — | −15.1% | 0 差异 |
| 渐变 RGBA | — | — | +1.8%（基本持平） | 0 差异 |

另用 5 格式语料（灰度、灰度+alpha、带 tRNS 调色板、8-bit RGB、16-bit RGBA）验证：
`pixel_mismatches=0`，特殊格式走 Qt 回退路径。结论：RGB/RGBA 8-bit 的常见彩色图片
有稳定正收益，渐变/高压缩图收益很小或噪声；不是所有 PNG 都能省解码时间，格式回退
保证输出与 Qt 逐字节一致。

### 8.6 P1-3 后续：无 PDF thumbnailer 时的 `pdftoppm` 回退

本机 `/usr/share/thumbnailers` 没有任何 PDF 处理器，`producer_for` 原先对 PDF 返回
`None`，并发池的实测只有 MP4/QOI 外部进程。现在 `crates/dae-core/src/fs/thumbnails/linux.rs`
增加：

- `Producer::Pdftoppm` 与 `pdf_fallback_program()`（`PDFTOPPM` 覆盖或 PATH 查找
  `pdftoppm`）；仅当没有已安装的 `.thumbnailer` 处理 `application/pdf` 时使用，
  已配置的系统 thumbnailer 仍优先。
- `pdf_command` 调 `pdftoppm -f 1 -l 1 -singlefile -scale-to <edge> -png <input> <staged_prefix>`，
  只渲染第一页，按缩略图边缘像素缩放，输出 PNG 到暂存路径，沿用现有临时文件
  改名/失败清理逻辑；命令 argv 通过 `Command` 传递，不拼 shell。
- 单测 `renders_only_the_first_pdf_page_to_the_staged_prefix` 验证多页 PDF 只出第一页
  且目录无残留；`reports_system_thumbnail_pool_scaling` 继续断言每个文件返回缩略图。

**测量**（同一 release 二进制，全新 `XDG_CACHE_HOME`；`DAE_THUMB_BENCH` 为本机
`/usr/share/doc/graphviz/Agraph.pdf` 的 16 份拷贝，256 px；该 PDF 无系统
`.thumbnailer`，实际走 `pdftoppm`）：

| workers | 2 | 3 | 4 | 6 | 8 | 10 | 12 | 16 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 16 个 PDF 中位 | 155.9 | 89.1 | 52.9 | 40.0 | 29.0 | 28.2 | 27.8 | 22.7 ms |

2 → 8 线程为 **155.9 → 29.0 ms（−81.4%，5.4×）**，证明 PDF 路径本身现在确实吃到
并发收益，不再只是视频/图像的并发结论。旧语料 16×MP4 + 16×QOI 同时在最终二进制
复测：2 线程 725.1 ms → 8 线程 233.2 ms（3.1×），16 线程 178.5 ms。

### 8.7 检查结果

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-qt --lib --release` | **309 passed / 0 failed / 10 ignored** |
| `cargo test -p dae-core --lib --release fs::local::content_search::tests` | **7 passed / 0 failed / 2 ignored** |
| `cargo test -p dae-core --lib --release fs::thumbnails::` | **30 passed / 0 failed / 3 ignored** |
| `cargo test -p dae-core --lib --release fs::recents::tests` | **3 passed / 0 failed** |
| `cargo test -p dae-core --lib --release fs::sidebar::` | **9 passed / 0 failed** |
| `reports_png_thumbnail_decode_cost` | 见 §8.5，3 轮混合语料与 5 格式像素验证 |
| `reports_system_thumbnail_pool_scaling` | 见 §8.6，PDF 16 文件与 MP4/QOI 32 文件 |
| `git -c core.whitespace=cr-at-eol diff --check` | 通过 |
| debug app（隔离 XDG）启动 | 无 QML/C++ 错误（`reorder`/sort/缩略图相关冒烟） |
