# Linux 目录枚举改用 `getdents64` + `statx(dirfd, ...)`：**已实测，已实施**

> **状态：已实施**（只动 Linux 本地后端；Windows 的 `FindFirstFileExW` 路径与其余 Unix 的
> `std::fs::read_dir` 路径未改）。实现：`crates/dae-core/src/fs/local/linux_directory.rs`；
> 字段一致性测试：`directory.rs::the_two_linux_walks_build_the_same_rows`。
> 被测机器：Ryzen 9 7940H（8C/16T）、`/home` 为 btrfs、目录缓存已预热。
> 数据集：35,923 条（35,803 个文件 + 120 个目录）。
> 测量入口：`DAE_LISTING_BENCH=<dir> cargo test -p dae-core --lib --release -- --ignored --nocapture reports_where_a_large_listing_spends_its_time`。

## 0. 结论先行

**实现是正确的，但收益远低于立项时的预期：出货的流式路径 10.60 ms → 10.40 ms（−1.9%，
在 7 次中位的噪声范围内）。** 原因不是实现没生效，而是
[`linux-performance-opportunities.md`](linux-performance-opportunities.md) §1 对现状的一个前提
不成立：

- `std::fs::DirEntry::metadata()` 在 Linux/glibc 上**并不是**按完整路径重新 `statx`。
  `library/std/src/sys/fs/unix.rs` 里它取 `dirfd(self.dir.dirp)`，然后调
  `statx(fd, name, AT_SYMLINK_NOFOLLOW | AT_STATX_SYNC_AS_STAT,
  STATX_BASIC_STATS | STATX_BTIME)` —— 和本实现发出的请求逐位相同。因此没有「省去全路径
  VFS 解析」这一项可省。
- 现有流式流水线本来就对 ≥128 条的批次用 rayon 并行读元数据（`PARALLEL_ENTRY_THRESHOLD`），
  所以 `statx` 的延迟已经被并行掩盖。

真正被去掉的是 `std` 每条目做的**分配**：一次 `Arc<InnerReadDir>` 克隆、一份名字的
`CString` 拷贝，以及 glibc `readdir` 的 32 KiB 缓冲（本实现一次读 128 KiB，系统调用次数
约降到 1/4，但 35,923 条目只差约 20 次 `getdents64`，本来就不是瓶颈）。这解释了为什么
wall time 几乎不动。

## 1. 实测

同一次运行、同一份数据、同一台机器，7 次取中位：

| 行 | 时间 | 口径 |
|---|---:|---|
| `std walk` | 3.56 ms | 只 `fs::read_dir`，不建行 |
| `std rows` | 37.91 ms | **串行** `DirEntry::metadata()` + 名字 + 行 |
| `linux rows` | 9.37 ms | 本实现：`getdents64` + `statx(dirfd)`，批次 ≥128 时并行 |
| `std streamed` | 10.60 ms | 改动前的出货形状（`fs::read_dir` + 每批并行建行 + 每批排序） |
| `streamed` | **10.40 ms** | 改动后的出货形状（同一游标循环，只换了枚举器） |
| `listing` | 19.74 ms | `read_directory_sync`，一次性读完并给每行建路径 |

`std rows` 与 `linux rows` 不是同口径：前者是测试里的串行循环，后者在批次内并行。拿它们
相除得到「4 倍」会高估收益；对应的出货形状是 `std streamed` 与 `streamed`，相差 1.9%。

同一测试在本改动上还跑过两次（当时尚未加 `std streamed` 行）：`std rows` 38.22 / 39.58 ms、
`streamed` 10.58 / 10.73 ms；`linux rows` 9.19 / 9.21 ms。各行的相对关系稳定，绝对值随
预热状态浮动。

## 2. 实现要点

- 以 `O_RDONLY | O_DIRECTORY | O_CLOEXEC` 打开目录（`OpenOptions` + `O_DIRECTORY`，
  `std` 自带 `O_CLOEXEC`），用 128 KiB 用户态缓冲循环 `getdents64`；
- 跳过内核返回的 `.` / `..`（`std::fs::read_dir` 同样过滤）；
- 每条目以 `statx(dirfd, d_name, AT_SYMLINK_NOFOLLOW | AT_STATX_SYNC_AS_STAT,
  STATX_BASIC_STATS | STATX_BTIME)` 取元数据；`STATX_BTIME` 缺失时按 `ctime` 回退并
  置 `created_fallback`，与 `created_at_millis` 的规则一致；
- 名字直接从内核缓冲解码为 `String`，不再经过 `OsString`；读元数据失败就跳过该条，与
  `entry.metadata().ok()?` 一致；
- 批次 ≥ `PARALLEL_ENTRY_THRESHOLD`（128）时把 `statx` 分到 rayon：描述符和名字相对
  dirfd 定位，可以并发共享；
- 符号链接的断链判断复用同一 dirfd，以跟随链接的 `statx` 一次完成，结果放进
  `ListingRow::broken_link`（`Option<bool>`），Qt 模型不再为这类行重新拼路径再
  `fs::metadata`。`None` 表示该 walk 没有给出答案，模型保留原有检查。

## 3. 正确性

`the_two_linux_walks_build_the_same_rows` 在包含 309 条目的真实目录上逐行比较本实现与
`std` walk 的全部字段：名字、kind、size、`modified_at`、`created_at`、
`created_fallback`、hidden、read-only 与顺序；另断言三种符号链接（指向文件、指向目录、
悬空）的 `broken_link` 分别为 `Some(false)` / `Some(false)` / `Some(true)`，非符号链接
保持 `None`。`created_at` 能逐位相等，正是因为两边发的是同一个 `statx` 请求。

既有测试覆盖空目录、读只读/隐藏标记、并行宽批次、路径补丁等路径。验证（2026-11-30，本机）：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::local::directory::tests` | 11 passed / 1 ignored（含新增的两条 Linux walk 用例） |
| `cargo test -p dae-core --lib` | 471 passed / 8 ignored；3 failed 均在 `fs::file_index`，是 Windows 路径断言在 Linux 上的既有失败，与本改动无关 |
| `cargo test -p dae-qt --lib` | 245 passed / 3 ignored |
| 上表的 `reports_where_a_large_listing_spends_its_time` | 通过，打印 §1 的数字 |
