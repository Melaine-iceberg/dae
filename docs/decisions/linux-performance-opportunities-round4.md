# Linux 平台性能优化机会（第 4 轮）：inotify 掩码、索引事件批处理与首次搜索

> **日期：2026-12-20 · 基线：`38c3e80` · 状态：立项；P0 实施与实测记录见 §5**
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
| **P0-1** | inotify 默认掩码订阅 `IN_OPEN`/`IN_CLOSE_WRITE`，两处 watcher 都在接收并丢弃 Access 事件 | `crates/dae-core/src/fs/local/linux_watch.rs:95`、`crates/dae-core/src/fs/file_index/feeder.rs:345` | 待测；预期去掉内核事件与无意义线程唤醒 |
| **P0-2** | 文件索引 watcher 每条事件一次 `stat` + 一个 SQLite 事务，且内容修改也 upsert | `crates/dae-core/src/fs/file_index/feeder.rs:768-857`、`crates/dae-core/src/fs/file_index/store.rs:201-209` | 待测；预期批量提交后事件风暴成本大幅下降 |
| **P0-3** | 首次搜索先启动后台全树 crawl + 逐目录 watch，再同步走一遍同一棵树；全卷 root 无索引边界 | `crates/dae-core/src/fs/search.rs:223,348`、`crates/dae-core/src/fs/file_index/feeder.rs:86-119`、`crates/dae-core/src/fs/local/ignores.rs:27-28` | 待测；先拆开首次搜索与 crawl 的并发 |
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

## 5. 实施与实测记录

（P0 实施后在此追加修改前/后数字、命令与正确性检查；负收益项在此标记并回退。）
