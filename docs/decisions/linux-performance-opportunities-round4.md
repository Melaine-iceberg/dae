# Linux 平台性能优化机会（第 4 轮）：inotify 掩码、索引事件批处理与首次搜索

> **日期：2026-12-20 · 基线：`38c3e80` · 状态：P0-1、P0-2、P0-3（去并发部分）已实施并实测；P0-3 的全卷索引边界留待产品取舍；P1 未动**
>
> 本文基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查，只列第 1–3 轮
> （[`linux-performance-opportunities.md`](linux-performance-opportunities.md)、
> [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md)、
> [`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md)）
> 尚未覆盖的 **Linux 平台专属** 性能机会。每一项都先记录现状与根因、再列优化方案和
> 验收方法；实施后只保留有正收益的改动，记录追加在 §5。

## 0. 结论先行

优先级按「改动大小 × 触发频率 × 可测性」排：

| 优先级 | 项目 | 主要位置 | 结论 |
|---|---|---|---|
| **P0-1** | inotify 默认掩码订阅 `IN_OPEN`/`IN_CLOSE_WRITE`，两处 watcher 都在接收并丢弃 Access 事件 | `crates/dae-core/src/fs/local/linux_watch.rs:95`、`crates/dae-core/src/fs/file_index/feeder.rs:345` | **已实施并实测**：目录 broker 改 `CORE`，索引 feeder 只订阅 `CREATE|REMOVE|MODIFY_NAME`；2,000 次 open 的 Access 事件 2,000 → 0，2,000 次写入 7,470 → 目录 2,309 / 索引 0 |
| **P0-2** | 文件索引 watcher 每条事件一次 `stat` + 一个 SQLite 事务，且内容修改也 upsert | `crates/dae-core/src/fs/file_index/feeder.rs:768-857`、`crates/dae-core/src/fs/file_index/store.rs:201-209` | **已实施并实测**：Linux 忽略 Data/Metadata Modify；burst 内 upsert/remove 各一个事务；2,000 条 Create 138.15 ms → 7.75 ms（17.8×），Remove 412.01 ms → 349.88 ms（1.18×） |
| **P0-3** | 首次搜索先启动后台全树 crawl + 逐目录 watch，再同步走一遍同一棵树；全卷 root 无索引边界 | `crates/dae-core/src/fs/search.rs:223,348`、`crates/dae-core/src/fs/file_index/feeder.rs:86-119`、`crates/dae-core/src/fs/local/ignores.rs:27-28` | **并发部分已实施并实测**：`ensure` 移到前景遍历之后，60,001 文件首次搜索中位 18.23 ms → 16.18 ms（−11.3%）；全卷索引边界未改（产品取舍） |
| P1-1 | Linux 名称搜索仍用通用 `ignore` walker，每访问项 3 次分配；Windows 已有 `FindEntries` 快走 | `crates/dae-core/src/fs/local/search.rs:92-170` | 后续 |
| P1-2 | 侧栏每个卷调用完整 `mount_info::for_path`，只为了取 `read_only/in_snapshot` | `crates/dae-qt/src/sidebar_model.rs:229-231`、`crates/dae-core/src/fs/mount_info.rs:797-823` | 后续 |
| P1-3 | 缩略图系统池 2 线程是 Windows Media Foundation 的结论；Linux 是外部 `.thumbnailer` 进程 | `crates/dae-qt/cpp/image_provider.cpp:46-57,389-397` | 后续，先按平台测 worker 数 |
| P1-4 | 索引 crawl 在 Linux 仍走 `std::fs::read_dir` + 每文件 5–6 次堆分配；`fold` 在 Linux 是恒等却仍 `to_owned()` | `crates/dae-core/src/fs/file_index/feeder.rs:191-220,888-898`、`store.rs:897-900` | 后续 |
| 低 | `content_search` 每文件先拼完整路径 String；终端 `drawCellText` 每 run 重复 shaping | `crates/dae-core/src/fs/local/content_search.rs:192`、`crates/dae-qt/cpp/terminal_item.cpp:55-72` | 后续 |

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

## 3. P1 项（本轮只记录）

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
  可用 `&str` 查缓存表，只在命中/写回时分配；
- `terminal_item.cpp:55-72`：`drawCellText` 先 `horizontalAdvance` 再 `drawText`，
  每帧对同一 run shaping 两次；主等宽字体 run 可直接按 `列数 * cellWidth` 跳过测量；
- `linux_desktop.rs:139-200`：每次导航后的 `refresh_actions` 重新读 favorites/recents
  并比较 `.desktop`，可缓存上次输入。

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

**后续测量（未改产品行为，留待取舍）**：全卷 `/` 的 crawl 目录数/watch 数、触发
`MaxFilesWatch` 后的 `STARTED` 锁存行为与平台索引（tracker3/baloo）覆盖率；若决定
自动索引只覆盖 home/可写数据卷，需要单独评审搜索范围与索引覆盖率契约。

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
