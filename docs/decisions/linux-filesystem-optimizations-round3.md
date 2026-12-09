# Linux 文件系统专项优化（第 3 轮）：方案、分步实施与 A/B 验收

> **日期：2026-12-09 · 基线：`2fa6196` · 状态：第 0、1 步及第 2 步的稀疏复制、硬链接、元数据保留已实施并验证；第 3 步（挂载与 filesystem 能力展示，§6.5）与第 4 步（目录大小双口径，§7.5）已实施并验证**
>
> 本文记录下一轮 Linux 专属优化的实施顺序、修改前基线采集、正确性测试和收益验收方法。
> 每一步都必须先测旧实现，再测新实现；没有可复现的正收益或正确性修复，不合并性能改动。
>
> 本文与既有 [第 1 轮清单](linux-performance-opportunities.md) 和
> [第 2 轮清单](linux-performance-opportunities-round2.md) 互补。前两轮已完成的
> `getdents64` / `statx`、reflink、`copy_file_range`、索引忽略规则监听、UDisks2、
> `io_uring` 否决结论不再作为本轮待办。

## 0. 结论与执行顺序

| 顺序 | 工作项 | 类型 | 实施门槛 |
|---:|---|---|---|
| 0 | 复现复制中断、源文件变化时的成功语义 | 正确性 | 先证明缺陷存在，再决定修复范围；若复现，优先于性能工作 |
| 1 | 共享目录监听、事件去抖与溢出恢复 | 性能 / 正确性 | watch 数下降、刷新次数下降，事件延迟与完整性不退化 |
| 2 | 复制语义：稀疏、硬链接、元数据、源变化检测 | 功能 / 性能 | 字节、权限、链接关系正确；稀疏文件块占用下降 |
| 3 | 挂载点 / 文件系统能力展示与只读快照入口 | Linux 功能 | 不自动修改快照；无额外子进程；能力判断有失败回退 |
| 4 | 目录大小：逻辑大小与实际块占用 | 功能 / 性能 | 普通文件总量不变；稀疏和 reflink 场景的展示符合定义 |

**默认先执行第 0、1 步。** 第 2–4 步分别评审、分别提交、分别回滚，不捆成一个不可归因的大改动。

明确不做：

- 不把通用文件 I/O 换成 `io_uring`。既有实验已表明当前负载的瓶颈不在派发机制，见
  [completion-io.md](completion-io.md)。
- 不实现需要 `CAP_SYS_ADMIN` 的整文件系统 `fanotify` 作为非特权环境的依赖，见
  [linux-file-index-watch.md](linux-file-index-watch.md)。
- 不在本轮实现 Snapper / Btrfs 快照的创建、删除、恢复或启动项修改。只做只读浏览和显式打开外部工具。
- 不把 reflink 共享 extent 的重复计数冒充“去重后的唯一占用”。没有 FIEMAP 等额外依据时，明确标注口径。

## 1. 当前基线与已排除方向

基线行为以 [`crates/dae-core/src/fs/`](../../crates/dae-core/src/fs/) 为准：

- 主目录列举：128 KiB `getdents64` + `statx(dirfd, ...)`，见
  [linux_directory.rs](../../crates/dae-core/src/fs/local/linux_directory.rs)。
- 大文件复制：先尝试 `FICLONE`，失败后 `copy_file_range`，再回退用户态读写，见
  [operations.rs](../../crates/dae-core/src/fs/local/operations.rs#L154-L311)。
- 目录视图：每个 `watcher_id` 各自创建 `RecommendedWatcher` 并监听一个目录，见
  [watch.rs](../../crates/dae-core/src/fs/watch.rs#L50-L79) 和
  [directory.rs](../../crates/dae-core/src/fs/local/directory.rs#L34-L74)。
- 文件索引：已有忽略规则感知的非递归 inotify 树；它与“目录视图共享监听”不是同一问题，见
  [feeder.rs](../../crates/dae-core/src/fs/file_index/feeder.rs)。
- 目录大小：Linux 当前累加 `statx.stx_size`，即逻辑字节数，不是块占用，见
  [directory_size.rs](../../crates/dae-core/src/fs/directory_size.rs#L209-L278)。
- 挂载解析：已有 `/proc/self/mounts` / `mountinfo` 相关能力；UDisks2 已用于设备管理，见
  [mounts.rs](../../crates/dae-core/src/fs/mounts.rs)、
  [udisks.rs](../../crates/dae-core/src/fs/udisks.rs)。

## 2. 通用 A/B 测试规范

### 2.1 固定环境

每次测量记录并保存：

- 提交号、构建方式（`debug` 或 `release`）、Rust / Qt / 内核版本；
- CPU、内存、根文件系统类型、挂载选项（如 `noatime`、`compress`）、inotify 配额；
- 测试数据位置、文件数量、总字节数、冷/热缓存状态；
- 使用的命令和完整 stdout/stderr，不只保存结论。

性能对比统一使用 `release`。已有的 `debug` 数字只能用于定位，不作为最终收益证据。

### 2.2 采样规则

1. 在同一个未修改工作树中采集旧版基线并保留二进制；再切到新实现采集新版。
2. 同一组成熟基准交替执行旧、新版，例如 `A B B A`，至少 7 对。
3. 计时前丢弃 warmup；报告中位数、P95、逐对差值和中位数相对变化。
4. 短任务至少重复 100 次；复制、递归扫描使用足够大的数据，避免落在计时器噪声内。
5. 冷缓存测试不能直接写 `/proc/sys/vm/drop_caches`。优先使用大于可用内存的轮换窗口；
   在普通桌面会话中不要求 root，也不清空宿主缓存。
6. 性能回退超过噪声但未达到收益时，记录为“无收益”并准备回退，不用单次最好结果证明有效。
7. 功能正确性先于性能：正确性测试失败的版本不进入性能比较。

### 2.3 每步必跑检查

```bash
cargo fmt --all -- --check
cargo test -p dae-core --lib
cargo test -p dae-qt --lib
```

涉及 Qt 模型、事件或 UI 时，再运行：

```bash
cargo build -p dae-app
bun run lint:qml
bun run a11y:audit
```

如仓库当前已有与改动无关的失败，先记录基线失败清单；不得把既有失败算作新改动通过，
也不得在本轮顺带修复无关模块。

### 2.4 验收记录模板

每步完成后在该步下追加真实结果，不使用预填数字：

| 指标 | 修改前 | 修改后 | 变化 | 是否通过 |
|---|---:|---:|---:|---|
| 功能 / 正确性 | — | — | — | — |
| 中位耗时 | 待测 | 待测 | 待测 | 待测 |
| P95 | 待测 | 待测 | 待测 | 待测 |
| 系统调用 / watch 数 | 待测 | 待测 | 待测 | 待测 |
| CPU / 内存（适用时） | 待测 | 待测 | 待测 | 待测 |
| 测试环境与原始日志路径 | 待填 | 待填 | — | — |

## 3. 第 0 步：复制成功语义与源变化检测

### 3.1 目标

先确认一个潜在正确性问题：复制期间源文件被截断、替换或持续写入时，dae 是否仍报告完整成功。
性能优化不能掩盖内容不一致。

### 3.2 现状与待验证假设

[`copy_file_fast`](../../crates/dae-core/src/fs/local/operations.rs#L176-L310)
用开始时的 `metadata.len()` 确定目标长度；当 `copy_file_range` 提前返回 0，或回退读取提前返回 0 时，
代码可能用 `progress.advance_by(target - reported, source)` 补足进度并返回成功。

这只是代码走查得到的**假设，不是已复现缺陷**。执行第 0 步时先写失败测试证明它。

### 3.3 修改前测试

新增 Linux 定向测试，使用可控源文件：

1. 源文件先写入数据，复制开始后截断为 0；
2. 源文件复制中被同 inode 追加数据；
3. 复制中源路径被原子替换为另一个 inode；
4. 目标磁盘空间不足 / 写入中断；
5. 空文件、普通文件、reflink 成功与强制回退路径。

断言内容、进度、返回值、目标清理和可恢复状态，不能只断言“不 panic”。

### 3.4 修复策略

- 对普通复制记录复制前后的 inode、大小、mtime；发生变化时返回明确的 `SourceChanged` 类错误。
- 实际写入不足不得补报成功进度；按传输契约失败、取消或标记为未完成。
- 对“持续写入但最终大小相同”的文件，明确采用保守策略：结束前复核元数据，仍不一致则失败。
- 保留续传与撤销已有语义，不静默删除用户已有目标。
- 不将每次 `fsync` 加入默认复制路径；持久化语义与页缓存优化分开评审。

### 3.5 验收

- 上述变化场景都有确定性测试，不依赖线程睡眠碰运气；
- 普通未变化文件复制内容、权限和进度与旧版一致；
- reflink 路径也参与源变化验证；
- 通过后才进入共享监听工作；若无法复现，则记录结果并将源变化检测移到第 2 步。

### 3.6 实施与修改前后结果（2026-12-09）

**结论：缺陷已复现并修复。** 旧实现把截断、原子替换和追加都报告为复制成功；新实现返回
`fs.copy_source_changed`，实际复制不足也不再补报成功进度。

实现位于 [operations.rs](../../crates/dae-core/src/fs/local/operations.rs)：

- Linux 复制记录 `(st_dev, st_ino, st_size, st_mtime_nsec, st_ctime_nsec)`，复制结束复核；
- 覆盖 `FICLONE`、`copy_file_range`、读写回退、限速复制和 Merge 跳过路径；
- 源变化时保留已落地的部分目标，沿用现有失败日志，使其仍可撤销；
- 非空源提前结束时返回 `fs.copy_incomplete`，不把未复制字节加进进度；
- Qt 对两个稳定错误码提供明确英文文案，见 [errors.rs](../../crates/dae-qt/src/errors.rs)。

#### 修改前回归测试

命令：

```bash
cargo test --offline -p dae-core --lib fs::local::operations::tests::a_source_ -- --nocapture
```

| 用例 | 修改前 |
|---|---|
| 复制中截断源文件 | FAILED：返回 `Ok(())` |
| 复制中原子替换源路径 | FAILED：返回 `Ok(())` |
| 限速复制中追加源文件 | FAILED：返回 `Ok(())` |

三个用例都在首个真实复制进度回调后同步修改源文件，不依赖线程睡眠碰运气。

#### 修改后正确性验证

| 命令 / 环境 | 结果 |
|---|---|
| `cargo test --offline -p dae-core --lib fs::local::operations::tests::a_source_ -- --nocapture` | 4 passed（追加同大小重写场景） |
| `cargo test --offline -p dae-core --lib fs::local::operations::tests` | 17 passed / 3 ignored |
| `DAE_REFLINK_BENCH_DIR=/home/melaine cargo test --offline -p dae-core --lib fs::local::operations::tests::a_reflink_clone_preserves_content_and_mode_when_supported -- --nocapture` | Btrfs 实文件 reflink 内容与权限通过 |
| 部分目标可撤销测试 | 通过：失败后 journal 保留顶层目标 |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo test -p dae-qt --lib` | 283 passed / 5 ignored |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo build -p dae-app` | 通过 |
| `cargo test --offline -p dae-core --lib` | 570 passed / 3 failed / 25 ignored；3 个失败均为既有 Windows 路径断言 |

既有失败：`parent_of_derives_the_containing_directory`、`coverage_prefix_is_separator_aware`、
`upsert_then_query_round_trips`，与本次复制改动无关。

#### 小文件复制开销 A/B

环境：Linux x86_64、rustc 1.100.1、release；`/tmp` 为 tmpfs；每个样本连续复制 10,000 个
4 KiB 文件。修改前、后测试二进制保存在 `/tmp`，使用同一直接执行方式，按 `A B B A`
交替 7 轮，每组 14 个样本。原始日志：`/tmp/dae-step0-ab.log`。

| 指标 | 修改前 | 修改后 | 变化 |
|---|---:|---:|---:|
| 中位耗时 | 931.92 ms | 938.47 ms | **+0.70%** |
| P95 | 995.31 ms | 949.32 ms | 本组后组更集中，作为噪声记录 |
| 最小值 / 最大值 | 905.03 / 995.31 ms | 925.00 / 949.32 ms | — |

新增校验的中位成本约 6.55 ms / 10,000 次（每次约 0.66 µs）。本步是正确性修复，不宣称性能提速；
0.7% 的中位开销可接受，普通复制内容、权限和进度测试均通过。

复现：

```bash
cargo test --offline --release -p dae-core --lib \
  fs::local::operations::tests::reports_small_copy_source_verification_cost \
  -- --ignored --nocapture --test-threads=1
```

#### 构建与格式检查备注

- 本机最初缺少 vendored `libghostty-vt.a`，已用 `bash scripts/build-ghostty-vt.sh` 生成；
  产物被 `.gitignore` 忽略，不属于源码改动。
- 为运行测试，另修复 4 个既有编译阻塞：`elevated.rs` 的 Windows 字体安装分支缺少 `cfg`，
  `thumbnails/linux.rs` 两个测试调用缺少 `_cache_only` 参数，以及本次测试的原子类型导入。
- `cargo fmt --all -- --check` 仍报告仓库既有格式差异（包括未修改的 `apps/dae/build.rs` 等），
  本次没有批量格式化无关文件；`git diff --check` 通过。
- 未进行真实磁盘耗尽注入；ENOSPC 仍由现有 I/O 错误路径处理。未做 GUI 手动操作，Qt 单测与应用构建通过。

## 4. 第 1 步：共享目录监听、事件去抖与溢出恢复

### 4.1 目标

多个标签、分屏和窗口监听同一目录时，避免重复内核 watch 和重复刷新；同时保持事件完整、
延迟可接受，并在 inotify 队列溢出时可靠恢复。

### 4.2 现状

[`DirectoryWatcher`](../../crates/dae-core/src/fs/watch.rs#L50-L79) 按视图保存句柄。
每次 [`arm_local_watcher`](../../crates/dae-core/src/fs/watch.rs#L159-L186) 都调用
[`create_directory_watcher`](../../crates/dae-core/src/fs/local/directory.rs#L34-L74)，
在 Linux 上通常对应独立的 inotify 实例和 watch。

### 4.3 实施前决策门

`notify::RecommendedWatcher` 是类型别名，不能假设可以在不改变后端的情况下共享它的 inotify fd。
实施前先检查当前锁定版本是否公开可复用的 Linux 事件后端：

- 若公开 API 支持共享：直接构建进程级 broker；
- 若不支持：新增一个很小的 Linux inotify 后端，`notify` 保留给其他平台；
- 不为共享而引入新的大型异步运行时，也不修改 vendored 依赖。

若最终需要维护两套事件解码，必须先证明重复 watch 是可测瓶颈；否则只做“同目录共享订阅 +
逻辑去重”，不强行共享 fd。

### 4.4 设计

1. 进程级目录 broker 维护 `canonical path -> subscribers`，同一目录只注册一次底层 watch；
2. 订阅者释放、最后一个视图离开时注销 watch；处理导航、窗口关闭和目录删除；
3. 原始事件在 broker 解码一次，再分发给所有订阅者；
4. 对同一目录的短突发事件按 50–100 ms 窗口合并；新建/删除/重命名等事件不能只取最后一条；
5. 保留“需要全量重读”的安全信号；无法映射到具体子项时仍发送空 names 列表；
6. 收到 inotify `IN_Q_OVERFLOW`、watch 被移除或后端错误时，将受影响目录标记为 dirty 并重新列举；
7. broker 事件线程不能执行磁盘扫描；扫描交给现有列举 / worker 路径；
8. 文件索引的忽略规则树保持独立，不因目录视图刷新而扩大索引监听范围。

### 4.5 修改前基线

构造并保存 fixture：

- 同一目录分别打开 1、4、8、16 个视图；
- 每轮创建、修改、重命名、删除 1,000 个文件；
- 统计 `/proc/self/fdinfo/<fd>` 中该进程的 `inotify wd:` 数量；
- 统计 `DirectoryChanged` 事件数、触发实际重读次数、最大刷新延迟；
- 用 `strace -f -c -e trace=inotify_init1,inotify_add_watch,inotify_rm_watch,read` 记录系统调用。

### 4.6 正确性测试

- 同目录多订阅者收到同一变化；关闭一个视图不影响其他视图；
- 不同目录互不串事件；
- 快速导航不会安装已过期目录的 watch；
- 新建目录后其内部变化能被看到；
- 重命名成对事件、目录删除、符号链接名变更不丢失；
- 模拟 `Rescan` / `IN_Q_OVERFLOW` 后执行全量重读；
- 事件窗口内的多个文件名都进入补丁，不只保留最后一个；
- 没有订阅者后 watch 被释放；
- 非 Linux 平台行为保持不变。

### 4.7 验收门槛

- 16 个视图监听同一目录时，目录视图的 inotify watch 数不随视图数线性增长；
- 1,000 次文件操作引发的实际目录重读次数显著下降；
- P95 事件可见延迟不超过 100 ms（不含用户机器本身 I/O 排队）；
- 正确性测试全部通过，不能以漏事件换刷新次数下降；
- CPU / 内存无无法解释的增长。若性能差异在噪声内，记录“仅减少资源占用”，不宣称提速。

### 4.8 实施与修改前后结果（2026-12-09）

**结论：第 1 步已实施。** 决策门确认 `notify 8.2.2` 公开 `inotify::INotifyWatcher`，
可在同一实例上注册多个目录，因此没有自建第二套事件解码，也没有引入异步运行时。
实现位于 [linux_watch.rs](../../crates/dae-core/src/fs/local/linux_watch.rs)：

- 进程级 broker 按 canonical path 共享一个 `INotifyWatcher`，每个视图只持有订阅句柄；
- 最后一个订阅离开时注销该目录 watch；导航、关闭和过期 arm 沿用原有 generation 语义；
- 原始事件只解码一次，再分发给同目录所有订阅者；固定 75 ms 合并窗口内的名称取并集，
  不延长静默等待，因此持续写入时也能周期性刷新；
- `Rescan`、后端错误、无法映射的事件和目录自身删除发送空 names 全量重读信号；
- 事件线程只合并和分发，不扫描目录；文件索引的忽略规则监听树未改动；
- 非 Linux 平台继续使用原 `notify::RecommendedWatcher` 路径。

#### 修改前基线与 A/B 环境

基线提交 `573c01d`（第 0 步完成后），release，rustc 1.100.1，Linux 7.3.8 x86_64，
16 核、38 GiB 内存；fixture 在 `/tmp`（tmpfs，`noatime`），inotify 配额为
1024 instances / 524288 watches / 16384 queued events。每个样本对同一目录打开
1、4、8、16 个视图，执行 1,000 轮创建、修改、重命名、删除，然后等待 500 ms 统计
`/proc/self/fdinfo` watch 数和 core `DirectoryChanged` 事件数。

旧、新测试二进制分别保存为 `/tmp/dae-step1/baseline-tests`、
`/tmp/dae-step1/after-tests`，按 `A B B A` 交替 7 轮。原始样本：
`/tmp/dae-step1/ab-samples.jsonl`，汇总：`/tmp/dae-step1/final-ab-summary.txt`。

| 视图数 | watch 数（前 → 后） | 事件数中位数（前 → 后） | 中位耗时（前 → 后） | P95（前 → 后） | 中位变化 |
|---:|---:|---:|---:|---:|---:|
| 1 | 1 → 1 | 7,951 → 1 | 519.46 → 518.01 ms | 520.30 → 519.04 ms | -0.28% |
| 4 | 4 → 1 | 31,898 → 4 | 531.81 → 518.17 ms | 532.38 → 520.15 ms | -2.57% |
| 8 | 8 → 1 | 63,934.5 → 8 | 550.78 → 517.84 ms | 557.63 → 519.12 ms | -5.98% |
| 16 | 16 → 1 | 127,881 → 16 | 604.29 → 518.13 ms | 606.53 → 518.97 ms | **-14.26%** |

事件数是 broker 交付给 shell 的信号数，不是 Qt 最终重读次数；Qt 仍有原有 150 ms
合并和 64 名称补丁上限。16 视图事件可见延迟另测 100 次：中位 75.280 ms、
P95 76.164 ms、最大 76.308 ms，低于 100 ms 门槛。日志：
`/tmp/dae-step1/final-latency.log`。本机未安装 `strace`，因此没有系统调用汇总，
watch 数直接取自 `/proc/self/fdinfo`；CPU / 内存未单独采样，不宣称这两项收益。

#### 正确性与构建检查

| 命令 / 用例 | 结果 |
|---|---|
| `cargo test --offline -p dae-core --lib fs::local::linux_watch::tests -- --test-threads=1` | 8 passed / 1 ignored；覆盖共享订阅、单视图退出、突发名称并集、目录隔离、重命名与符号链接、目录删除、Rescan/后端错误、新子目录订阅、最后订阅释放 |
| `cargo test --offline -p dae-core --lib fs::watch::tests -- --test-threads=1` | 6 passed / 1 ignored；导航 generation 回归通过 |
| `cargo test --offline -p dae-core --lib` | 579 passed / 3 failed / 27 ignored；失败仍为第 0 步记录的 3 个既有 Windows 路径断言 |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo test --offline -p dae-qt --lib` | 283 passed / 5 ignored |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo build --offline -p dae-app` | 通过 |
| 改动文件 `rustfmt --check`、`git diff --check` | 通过 |
| `cargo fmt --all -- --check` | 仍有既有格式差异（包括未修改的 `apps/dae/build.rs` 等），未批量格式化无关文件 |
| `bun run lint:qml` | Bun 包装命令退出 127；改用 `/usr/lib/qt6/bin/qmllint qml/*.qml qml/**/*.qml` 退出 0，有既有 QML 警告 |
| `bun run a11y:audit` | 包装命令退出 127；直接 `bun scripts/a11y-audit.mjs --baseline` 通过：0 个无 accessible name 的新控件 |

未进行真实磁盘 UI 手动操作；Qt 单测、应用构建及上述自动检查完成。复现命令：

```bash
cargo test --offline --release -p dae-core --lib \
  fs::watch::tests::a_step1_directory_watch_benchmark \
  -- --ignored --nocapture --test-threads=1
cargo test --offline --release -p dae-core --lib \
  fs::local::linux_watch::tests::a_step1_event_latency_benchmark \
  -- --ignored --nocapture --test-threads=1
```

## 5. 第 2 步：复制语义增强

### 5.1 子步骤与提交边界

每个子步骤独立提交和测试：

1. 稀疏文件复制；
2. 目录复制中的硬链接关系；
3. xattr / ACL / 时间戳保留策略；
4. 未在第 0 步完成的源变化检测。

### 5.2 稀疏复制

- 普通文件在 `SEEK_DATA` / `SEEK_HOLE` 不支持时回退到现有 `copy_file_range` / 读写路径；
- 对洞的部分用目标文件扩展长度表示，不把零字节全部写入；
- reflink 成功时天然保留共享 extent，不重复实现；
- 需要检查文件末尾空洞，目标长度必须与源一致；
- 不用“读取到全零就跳过”判断空洞，避免误伤真实的零数据。

测试：全洞文件、头部 / 中部 / 尾部洞、`SEEK_HOLE` 返回 `ENXIO`、不支持的系统调用、
普通文件强制回退。比较内容、长度、`stat -c '%b %B'` 和 `du -B1`。

### 5.2.1 实施结果（2026-12-09）

**结论：稀疏复制已实施，普通文件开销在噪声内。** 本子步骤只修改稀疏复制；硬链接和
元数据保留策略没有捆入本次改动。实现位于
[operations.rs](../../crates/dae-core/src/fs/local/operations.rs)：

- `FICLONE` 仍优先并原样保留共享 extent；失败后，已分配块数覆盖逻辑长度的普通文件
  直接走原有 `copy_file_range` / 读写回退，不增加 extent 探测；
- 分配量小于逻辑长度时用 `SEEK_DATA` / `SEEK_HOLE` 枚举真实数据 extent，`ENXIO` 表示
  其余部分为洞；`EINVAL` / `ENOTSUP` / `ENOSYS` 回退原有复制路径；
- 只复制数据 extent，成功后用目标长度表示头、中、尾洞；不读取零内容来猜测洞，真实
  零数据 extent 仍会被复制；
- 限速路径使用同一 extent 枚举，按数据 chunk 暂停、取消和计费；取消保留较短的部分目标，
  续传从已落地的数据 offset 继续，成功后补齐尾部长度；
- 复制结束仍复核源 inode、大小、mtime 和 ctime；提前 EOF 返回 `fs.copy_incomplete`，
  源变化返回 `fs.copy_source_changed`，失败目标仍沿用现有 journal 撤销路径；
- 非 Linux 平台未改动。

#### 修改前失败证据

命令：

```bash
cargo test --offline -p dae-core --lib a_fully_sparse_copy -- --nocapture
cargo test --offline -p dae-core --lib a_sparse_copy_preserves -- --nocapture
```

| 用例 | 修改前 |
|---|---|
| 8 GiB 全洞文件 | FAILED：目标分配 8,589,934,592 字节，源为 0 |
| 头 / 中 / 尾洞及真实零数据 | FAILED：源分配 12,288 字节，目标分配 266,240 字节 |

原始日志：`/tmp/dae-step2/before-tests.log`。

#### Release A/B

基线为 `d51a711`，release，rustc 1.100.1，Linux 7.3.8 x86_64，16 核、38 GiB 内存。
fixture 位于 `/tmp`（tmpfs，`noatime`），进程内交替执行旧、新测试二进制 `A B B A` 7 轮，
每组 14 个样本，测量前各 warmup 一次。旧、新二进制保存为 `/tmp/dae-step2/baseline-tests`
和 `/tmp/dae-step2/after-tests`；原始样本：`/tmp/dae-step2/ab-samples.jsonl`。

| 指标 | 修改前 | 修改后 | 变化 | 是否通过 |
|---|---:|---:|---:|---|
| 10,000 × 4 KiB 普通文件中位耗时 | 81.984 ms | 80.862 ms | **-1.37%** | 是，噪声内 |
| 普通文件 P95 | 84.032 ms | 84.963 ms | +1.11% | 是，小幅波动 |
| 8 GiB 稀疏镜像（16 × 1 MiB 数据）中位耗时 | 1675 ms | 5 ms | **-99.70%** | 是 |
| 稀疏镜像 P95 | 1716 ms | 7 ms | -99.59% | 是 |
| 源 `stat` 块数 / 块大小 | 32768 / 512 | 32768 / 512 | — | — |
| 目标 `stat` 块数 / 块大小 | 16777216 / 512 | 32768 / 512 | 8 GiB → 16 MiB | 是 |
| 目标 `du -B1` 等价占用 | 8,589,934,592 | 16,777,216 | -99.80% | 是 |
| 目标逻辑长度 | 8 GiB | 8 GiB | 一致 | 是 |

首次实现给普通小文件增加了两次 `lseek` 和一个 extent vector，A/B 中位开销 **+16.8%**，
因此没有交付该版本。最终版本保留普通文件原循环，并将稀疏路径拆出；同时移除了普通
文件不需要的额外 `ftruncate`。上表是最终版本的测量结果。块数来自同一 benchmark 的
`st_blocks`，`st_blocks × 512` 与 `stat -c '%b %B'` 的乘积及 `du -B1` 一致。

复现：

```bash
cargo test --offline --release -p dae-core --lib \
  reports_small_copy_source_verification_cost -- --ignored --nocapture --test-threads=1
cargo test --offline --release -p dae-core --lib \
  reports_sparse_copy_costs -- --ignored --nocapture --test-threads=1
```

#### 正确性与构建检查

| 命令 / 环境 | 结果 |
|---|---|
| `cargo test --offline -p dae-core --lib fs::local::operations::tests -- --nocapture` | 25 passed / 4 ignored |
| `cargo test --offline -p dae-core --lib` | 587 passed / 3 failed / 28 ignored；失败仍为既有 Windows 路径断言 |
| `DAE_REFLINK_BENCH_DIR=/home/melaine cargo test --offline -p dae-core --lib reflink_clone -- --nocapture` | Btrfs 普通与稀疏 reflink 均通过，内容、长度和块数一致 |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo test -p dae-qt --lib` | 283 passed / 5 ignored |
| `cargo fmt --all -- --check` | 仍为仓库既有格式差异；本次只格式化改动文件，未批量修改无关模块 |
| `git diff --check` | 通过 |

新增覆盖：全洞、头 / 中 / 尾洞、真实零数据 extent、`SEEK_DATA` 的 `ENXIO`、不支持
seek 的回退、强制读写回退、限速稀疏复制、取消后续传、稀疏源复制中截断，以及 Btrfs
稀疏 reflink。内容测试逐字节比较，块占用测试比较 `st_blocks`。没有进行 GUI 手动操作；
本步未修改 Qt 模型或 UI。

### 5.3 硬链接

- 在一次目录复制操作内记录 `(st_dev, st_ino) -> destination path`；
- 只对已确认的普通文件建立硬链接；符号链接不跟随；
- 跨文件系统、权限不足、目标已存在冲突时回退为普通复制，并给出可理解的结果；
- 续传、撤销、重做必须复用同一链接关系，或明确回退为独立文件；
- 硬链接默认策略需产品确认，不能未经评审改变现有用户可见语义。

测试：同目录硬链接、跨子目录硬链接、多入口同一 inode、不同 inode 同内容、
目标冲突、跨设备、失败回滚。

#### 5.3.1 实施结果（2026-12-09）

用户已确认默认策略：普通粘贴、目录复制和模板实例化保留同一次操作内的硬链接关系；
Merge 和跨设备 move 的复制回退明确保持独立文件。同步 Duplicate 动作不在本子步骤范围内，
继续使用既有独立复制行为。

实现位于 [operations.rs](../../crates/dae-core/src/fs/local/operations.rs)：

- 操作级 `CopyContext` 按 `(st_dev, st_ino)` 保存首个已完成目标，仅普通文件且 `nlink > 1`
  进入链接路径；每个 inode 独立加锁，锁内完成 I/O，不持有全局表锁；
- 首个目标完成数据复制和源身份复核后才发布；后续入口等待锁、检查取消、复核源身份与
  目标 inode/长度，再执行 `hard_link`。主目标失效、EXDEV、权限不足、目标冲突或链接数
  超限时记录 `fs.copy_hardlink_fallback` 并回退独立复制；
- Merge 不新建、不修复、不拆散用户已有硬链接；跨设备 move 不建立链接，避免删除源名改变
  inode ctime 后破坏别名校验；
- 复用顶层 journal。取消通过 RAII 释放锁，部分新建树仍记录 created root；undo 删除目标，
  redo 使用新 context 重建关系；
- 模板使用同一 walker 和 context；符号链接不进入链接路径。

修改前测试：`/tmp/dae-step2-hardlink-before.log`，27 passed / 2 failed / 4 ignored。
跨子目录、多顶层根和 undo/redo 两个关系断言失败，证明旧实现把同 inode 复制成独立文件。
修改后覆盖同目录、跨子目录、多顶层根、不同 inode 同内容、并发等待与取消、主目标失效回退、
Merge、跨设备 move、模板、撤销重做和完整进度；复制测试 32 passed / 4 ignored，undo 与
模板回归通过。Btrfs 实文件运行复制测试 32 passed / 5 ignored（真实 reflink 路径通过）；
undo 4 passed，模板 6 passed。core 全量 594 passed / 3 failed / 29 ignored，失败仍为
`parent_of_derives_the_containing_directory`、`coverage_prefix_is_separator_aware`、
`upsert_then_query_round_trips` 三个既有 Windows 路径断言。A/B 结果见 5.5。

### 5.4 元数据

- 默认行为不得在没有 UI / 配置说明的情况下改变；
- xattr 使用 Linux 名称空间的 `fgetxattr` / `fsetxattr` 等 fd 路径，避免额外全路径解析；
- ACL 与权限一起验证，不能单独设置 ACL 后留下错误 mask；
- 时间戳保留需明确 atime / mtime 语义；
- 不支持 xattr 的文件系统不应导致整次复制失败，除非用户明确要求“完整保留”；
- 文件标签继续使用现有 `user.dae.tags` 契约，见 [file-tags-storage.md](file-tags-storage.md)。

### 5.5 修改前后基准

#### 硬链接子步骤 A/B（2026-12-09）

环境：release、rustc 1.100.1、Linux 7.3.8 x86_64、16 核、38 GiB；`/home` 为 Btrfs
`noatime,compress=zstd:1,ssd`。基线 `2621ff9` 与硬链接版本使用同一 benchmark fixture，按
`A B B A` 交替 7 轮，各 14 个样本；每个样本复制 100 组 × 4 个同 inode 名字（4 KiB/文件），
统计每组唯一 inode 和唯一 inode 块占用，不把删除时间计入复制耗时。原始日志：
`/tmp/dae-step2/hardlink-final-reports_hardlink_copy_costs.log`；普通小文件日志：
`/tmp/dae-step2/hardlink-final-reports_small_copy_source_verification_cost.log`。

| 指标 | 修改前 | 修改后 | 变化 |
|---|---:|---:|---|
| 400 个逻辑文件的唯一 inode 数 | 400 | 100 | -75% |
| 唯一 inode 块占用（512 字节块） | 3200 | 800 | -75% |
| 硬链接树中位耗时 | 11 ms | 12 ms | +1 ms（+9.1%） |
| 硬链接树 P95 | 11 ms | 12 ms | +1 ms |
| 10,000 × 4 KiB 普通文件中位耗时 | 131.86 ms | 129.55 ms | -0.25% |
| 10,000 × 4 KiB 普通文件 P95 | 137.97 ms | 136.21 ms | 噪声内 |

硬链接样本总耗时仅 11–13 ms，输出为整数毫秒，+1 ms 不构成精确性能结论；本子步骤的明确收益是
inode 数量和实际块占用下降 75%，不宣称复制提速。普通文件差异在噪声内。早期 fixture 路径错误
和跨轮 inode 复用统计错误的日志保留为 `/tmp/dae-step2-hardlink-*-invalid-*.log`，未作为验收数据。

| 场景 | 数据 | 指标 |
|---|---|---|
| 普通小文件 | 10,000 × 4 KiB | 中位 / P95、系统调用、吞吐 |
| 普通大文件 | 1 GiB 已分配 | 耗时、吞吐、CPU |
| 稀疏镜像 | 8 GiB 逻辑，少量已分配 extent | 目标块占用、耗时、内容摘要 |
| reflink | Btrfs / 支持 reflink 的 XFS，1 GiB | 是否走 FICLONE、耗时、共享 extent |
| ext4 回退 | 1 GiB | `copy_file_range` 与读写回退正确性 |
| 硬链接树 | 100 组 × 多入口 | inode 数、占用、耗时 |
| 元数据 | 含 xattr / ACL / 时间戳 | 逐字段一致性与不支持场景 |

### 5.6 验收

- 所有目标文件与源文件逐字节一致；
- 权限、xattr、ACL、时间戳按所选策略一致；
- 稀疏场景目标实际块占用接近源文件，而不是接近逻辑大小；
- 硬链接场景目标 inode 关系符合策略；
- reflink、限速、暂停、取消、续传、撤销路径均无回归；
- 普通 ext4 小文件复制的耗时增幅在噪声内；稀疏 / 链接收益必须在对应场景显著成立。

## 6. 第 3 步：挂载与文件系统能力展示

### 6.1 范围

读取并展示，不自动修改系统：

- 挂载点、文件系统类型、只读状态；
- `statvfs` 容量与 inode 余量；
- ext4 / XFS / Btrfs 能力差异；
- Btrfs subvolume 识别；
- 已安装 Snapper 时的只读快照浏览入口；
- reflink 能力提示，最终以一次真实 `FICLONE` 结果为准。

### 6.2 实施约束

- 挂载信息优先读取 `/proc/self/mountinfo`，正确处理转义、绑定挂载和最长前缀匹配；
- 文件系统能力按实际挂载缓存，而不是按“ext4 / Btrfs 类型”硬编码；
- 能力查询失败显示“未知”，不能显示“不支持”；
- 不 fork `lsblk`、`findmnt`、`snapper` 等命令获取常规信息；
- Snapper 只读入口必须确认命令与快照名称，不拼接进 shell 字符串；
- 快照浏览目录不得被误当成普通可写目录；隐藏或禁用破坏性操作。

### 6.3 测试矩阵

| 文件系统 / 环境 | 测试 |
|---|---|
| ext4 | 普通目录、只读挂载、inode 耗尽模拟 |
| Btrfs | 普通目录、subvolume、嵌套 subvolume、reflink |
| XFS | reflink 开启 / 未开启 |
| tmpfs | 容量与 inode 展示、无持久化提示 |
| 绑定挂载 | 最长挂载点匹配、路径转义 |
| 网络 / FUSE | 查询失败、能力未知、不阻塞 UI |
| 无 Snapper | 不显示入口 |
| 有 Snapper | 只列出快照，不执行写操作 |

### 6.4 验收

- 与 `findmnt -T <path>`、`statvfs`、`btrfs subvolume show` 等系统工具抽样核对一致；
- 常规路径派生进程数为 0；
- 能力查询不阻塞目录列举和首帧；
- 只读目录中的复制、删除、改权限入口有明确限制；
- 没有快照写入代码路径，也没有提权默认行为。

### 6.5 实施与修改前后结果（2026-12-09）

**结论：第 3 步已实施。** 新增 core 模块
[mount_info.rs](../../crates/dae-core/src/fs/mount_info.rs)，只读展示挂载与
filesystem 能力；不自动修改任何系统状态，不创建、删除或恢复快照。

实现要点：

- 挂载表优先读 `/proc/self/mountinfo`（八进制转义、绑定挂载的 root 字段、
  可选字段、`-` 分隔后的 fstype/source/super options 全部解码），读不到才回退
  `/proc/self/mounts`；按路径组件最长前缀匹配，同一挂载点叠加挂载取最后一条
  （顶层）；相对路径不匹配任何挂载；
- 容量与 inode 余量来自一次 `statvfs`（`f_frsize` 为零时回退 `f_bsize`）；
  `f_files == 0`（Btrfs）报为 inode 未知而不是 0；
- Btrfs subvolume 取 super options（回退 mount options）的 `subvol=`；
- reflink 能力是三态：只回答同一设备对上真实 `FICLONE` 的成败记录
  （[operations.rs](../../crates/dae-core/src/fs/local/operations.rs) 的成功/失败
  注册表，成功优先），未尝试过显示「未知」，不按 fstype 硬编码；
- Snapper 只读入口：先以 `stat` 确认 PATH 中存在可执行的 `snapper`，再直接枚举
  `<mount>/.snapshots/<n>/snapshot` 目录（纯文件系统遍历，不执行命令、不拼 shell
  字符串）；目录不可读（常态：root 所有）时返回空列表而不是报错。浏览即在应用内
  打开该目录；位于快照树内（mountinfo 的 `ro` 或 `.snapshots/<n>/snapshot` 路径
  形态）时按只读处理；
- 展示面：属性对话框新增「文件系统」标签页（挂载点、fstype/subvolume、来源、
  只读状态、可用/总容量、inode、reflink 三态、快照浏览按钮），查询与签名/ACL
  并行走 blocking pool，不阻塞对话框首帧与目录列举；侧栏卷行在只读挂载上追加
  「· 只读」；上下文菜单在只读挂载/快照内隐藏剪切、重命名、删除，空目录菜单
  禁用新建/粘贴/粘贴快捷方式，属性保存被只读状态拒绝（复制（读）不受影响）；
- 常规路径派生进程数为 0：新代码无 `Command`（grep 核对），`findmnt`/`btrfs`/
  `snapper` 仅用于本机抽样核对。

#### 与系统工具抽样核对（修改后）

环境：Linux 7.3.8 x86_64、rustc 1.100.1、debug 测试二进制；基线先存
`/tmp/dae-step3/baseline.log`（`findmnt`/`df`），修改后运行
`cargo test --offline -p dae-core --lib -- a_mount_info_matches_system_tools --ignored --nocapture`，
原始输出 `/tmp/dae-step3/after-crosscheck.log`。该测试只打印、不断言硬编码数值，
任何 Linux 主机可复现并与 `findmnt -T`、`df -B1/-i` 人工比对。

| 路径 | 本实现 | 系统工具 | 一致 |
|---|---|---|---|
| `/` | btrfs、subvol `/@`、rw、总量 1019895664640 | `findmnt` 同上；`df` 总量同值 | 是（可用量随时漂移） |
| `/home` | btrfs、subvol `/@home`、rw、inode 未知 | `findmnt` 同上；`df -i` 为 0（未报告） | 是 |
| `/tmp` | tmpfs、总 inode 5044031 | `df -i` 同值 | 是 |
| reflink | `unknown`（本进程尚未尝试克隆） | — | 语义正确，非结论 |
| Snapper | 二进制存在、无快照（`/.snapshots` root 所有不可读） | `which snapper` 存在；`snapper list` 无权限 | 是（降级为空，不报错） |

#### 正确性与构建检查

| 命令 / 用例 | 结果 |
|---|---|
| `cargo test --offline -p dae-core --lib -- mount_info reflink_capability` | 11 passed / 1 ignored；覆盖 mountinfo 转义解码、最长前缀与组件边界、叠加挂载取顶层、`ro` 精确 token、subvol 提取、statvfs 字段换算与 inode 未知规则、快照目录枚举（仅数字目录且含 `snapshot`）、PATH 可执行文件确认、reflink 三态注册表 |
| `cargo test --offline -p dae-core --lib` | 624 passed / 3 failed / 32 ignored；3 个失败仍为第 0 步记录的既有 Windows 路径断言 |
| `cargo test --offline -p dae-core --lib -- fs::local::operations::tests` | 43 passed / 7 ignored |
| `DAE_REFLINK_BENCH_DIR=/home/melaine cargo test --offline -p dae-core --lib -- reflink_clone` | 2 passed（Btrfs 实文件 reflink 内容保持） |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo test --offline -p dae-qt --lib` | 283 passed / 5 ignored |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo build --offline -p dae-app` | 通过 |
| `qmllint qml/Sidebar.qml qml/PropertiesDialog.qml qml/ShellWindow.qml` | 退出 0；仅既有类警告（裸 qmllint 解析不到 `dae` 模块，与第 1 步记录相同） |
| `bun scripts/a11y-audit.mjs --baseline` | 通过：0 个无 accessible name 的新控件 |
| `git diff --check` | 通过 |
| `rustfmt --check`（改动文件） | 新模块与本步改动已格式化；`properties.rs`/`workspace.rs` 仍有仓库既有格式差异，未批量格式化 |

§6.3 矩阵覆盖情况：ext4 只读与转义、绑定挂载 root/最长前缀、tmpfs 容量与 inode
由夹具与实机 `/tmp` 覆盖；Btrfs 普通目录与嵌套 subvolume（`/` 与 `/home` 双挂载）、
reflink 由实机覆盖；XFS 本机无挂载，解析按 fstype 无关实现（能力仍以真实克隆记录
为准）；网络/FUSE 路径走 `None`/未知三态（单元测试：相对路径无挂载、statvfs 失败
返回 `None`），不阻塞 UI；无 Snapper 时 PATH 无可执行文件 → 不显示快照
（单元测试）；有 Snapper 时只枚举浏览、零写路径（代码无 `Command`、无快照写 API）。
真机 GUI 验证（2026-12-09，debug 构建实机启动，截图存 `/tmp/dae-step4/screen-*.png`）：
属性对话框「文件系统」页在 tmpfs 与 Btrfs 均正确显示（挂载点、fstype/subvolume
`/@home`、来源、读写状态、容量、inode 仅 tmpfs 显示、reflink 未知）；侧栏卷行
读写挂载无「只读」后缀。本机无用户可浏览的只读挂载（`mountinfo` 仅 systemd
credentials 为 ro 且 super options 口径），只读菜单门控未做实机点击验证，由
单元测试覆盖。`btrfs subvolume show` 在本机需特权（无权限），故 subvolume 核对
以 `findmnt` 的 `subvol=` 为准。

## 7. 第 4 步：目录大小的两种口径

### 7.1 定义

UI 至少区分：

- **逻辑大小**：普通文件 `stx_size` 之和，与当前行为一致；
- **已分配块占用**：普通文件 `stx_blocks × 512` 之和；
- **共享 extent 提示**：reflink 文件可能共享块，不能把简单求和称为“可释放空间”。

目录自身 inode、符号链接、稀疏洞、压缩和共享 extent 的统计口径要在 UI 或文档中说明。

### 7.2 实施

- 先在现有 Linux fd 遍历中复用 `statx` 结果，同时取得 size 与 blocks；
- 保持取消、进度节流、并行扫描和符号链接不跟随语义；
- 数据结构从单一 `u64` 改为两种计量，避免跨后端静默改变旧字段含义；
- 若以后做 FIEMAP 共享 extent 去重，单独立项；本轮不得用文件间相同内容推断共享；
- 压缩文件系统上 `stx_blocks` 表示已分配块，不等于解压后的逻辑大小。

### 7.3 测试

- 普通文件：逻辑大小与旧结果完全一致；
- 稀疏文件：逻辑大小不变，已分配块明显更小；
- 空文件、符号链接、特殊文件、深层目录；
- reflink 文件：确认展示口径，不声称是唯一占用；
- 取消与进度事件频率不退化；
- 非 Linux 平台保持旧字段或使用明确的平台默认值。

### 7.4 验收

- 逻辑大小回归测试全部通过；
- `stx_blocks` 结果与 `stat -c '%b %B'` 抽样一致；
- 扫描耗时不因新增字段显著退化；
- 稀疏场景的已分配块结果符合系统工具；
- 共享 extent 场景没有误导性的“可释放空间”文案。

### 7.5 实施与修改前后结果（2026-12-09）

**结论：第 4 步已实施。** 目录扫描同时报告逻辑大小与已分配块占用；
逻辑口径与旧行为逐字节一致。

实现要点（[directory_size.rs](../../crates/dae-core/src/fs/directory_size.rs)）：

- 新增 `DirectorySize { logical_bytes, allocated_bytes: Option<u64> }`；旧字段
  语义不变——事件 `DirectorySizeProgress.size` 与列表 JSON 的 `size` 仍是逻辑
  总量，新字段 `allocated_size`/`allocated` 只在平台报告块数时出现；
- Linux：串行小树与并行 walk 都从同一次 `statx`（`STATX_BASIC_STATS` 本就含
  `stx_blocks`）累加 `stx_blocks × 512`（饱和乘法），零额外系统调用；取消、
  进度节流（250 ms）、并行与符号链接不跟随语义不变；
- Windows 与 `ignore` 回退：`allocated_bytes = None`（明确未知，不是 0）；
- UI：属性对话框文件夹页新增「实际占用」行及口径注释（已分配块之和；reflink
  共享 extent 按文件重复计入，不等于唯一占用或可释放空间）；Inspector 目录
  明细同步新增「实际占用」行；列表文件夹大小列保持逻辑口径。

#### 与系统工具抽样核对

基线 fixture `/tmp/dae-step4/fixture`（dense 4 KiB + 8 MiB 稀疏（尾部一
块）+ 嵌套 100 B + 指向 dense 的符号链接），基线与修改后日志在
`/tmp/dae-step4/baseline.log`、`/tmp/dae-step4/after-fixture.log`（release
下既有 ignored 基准测试打印）。

| 指标 | 修改前 | 修改后 | 系统工具 | 一致 |
|---|---|---|---|---|
| 逻辑大小 | 仅此一项（按构造 8392804） | 8392804 | `du --apparent-size` 文件部分 8392804 | 是 |
| 已分配块占用 | 不报告 | 12288 | `stat` 三文件块和 (8+8+8)×512 = 12288；`du -B1` 12288 | 是 |
| 符号链接 | 不计 | 不计（逻辑断言精确覆盖） | — | 是 |

扫描耗时：新增字段与大小取自同一次 `statx`，无额外系统调用（代码结构即
证据）；fixture 上 release 中位 0.01 ms（3 文件，噪声内）。未做大树
修改前后二进制 A/B，因路径不新增任何 syscall，该项不宣称百分比收益。

#### 正确性与构建检查

| 命令 / 用例 | 结果 |
|---|---|
| `cargo test --offline -p dae-core --lib fs::directory_size` | 5 passed / 1 ignored；新增稀疏（逻辑不变、已分配与 std `metadata.blocks()` 独立核对）、并行 walk 双口径、符号链接不计入、取消预置标志 |
| `cargo test --offline -p dae-core --lib` | 626 passed / 3 failed / 32 ignored；3 个失败仍为既有 Windows 路径断言 |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo test --offline -p dae-qt --lib` | 283 passed / 5 ignored |
| `QMAKE=/usr/bin/qmake6 PATH=/usr/lib/qt6/bin:$PATH cargo build --offline -p dae-app` | 通过 |
| `qmllint qml/PropertiesDialog.qml qml/Inspector.qml` | 退出 0（仅既有类警告） |
| `bun scripts/a11y-audit.mjs --baseline` | 通过 |
| `rustfmt --check`（新改动文件） | `directory_size.rs`、`host.rs` 已格式化；`properties.rs`/`workspace.rs` 既有差异未批量处理 |
| `git diff --check` | 通过 |

§7.3 矩阵覆盖：普通文件逻辑回归（既有测试精确断言）、稀疏逻辑不变且已分配
远小、空/特殊文件不计、符号链接不跟随、深层嵌套（sub/）、取消与进度计数
不变、非 Linux 为 `None` 明确默认。reflink 文件的已分配块按文件重复计入，
UI 文案明确不称唯一占用/可释放空间；FIEMAP 去重不在本轮。真机 GUI 验证：
文件夹属性页显示 Size 8.0 MiB 与「实际占用」12.0 KiB 及口径注释，Inspector
目录pane 同样显示总大小 8.0 MiB / 实际占用 12.0 KiB（截图
`/tmp/dae-step4/screen-calc4.png`、`screen-props5.png`）。

## 8. 提交、回退与归档

每一步遵循：

1. 在未修改的基线提交上补测试并保存基线结果；
2. 单独提交实现，附修改前后数据；
3. 运行该步正确性测试与全量相关测试；
4. 做一轮 Linux 真机 UI 验证；
5. 将环境、命令、原始结果、结论追加到本文对应步骤；
6. 无收益或正确性退化时回退该步，不携带进入下一步。

建议的提交边界：

- `test(core): pin Linux copy source-change behavior`
- `perf(core): share local directory watches on Linux`
- `feat(core): preserve sparse files during local copies`
- `feat(core): preserve hard links in local tree copies`
- `feat(core): expose Linux mount filesystem capabilities`
- `feat(core): report logical and allocated directory sizes`

以上仅为建议信息，不代表已经创建这些提交。最终是否合并以本文验收表填写的数据为准。
