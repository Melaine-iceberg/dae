# Linux 标签索引：按挂载点分片与单次 `getxattr`：**已实测，已实施**

> **状态：已实施**（`crates/dae-core/src/fs/tags.rs`、`crates/dae-core/src/fs/mounts.rs`；
> Windows 与 macOS 的分片策略不变；macOS 的 xattr 也改用栈优先读取，但保留其
> 位置/选项参数）。
> 被测量机器：Ryzen 9 7940H / Arch / btrfs 根，`/tmp` 为 tmpfs。
> 测量入口：
> `cargo test -p dae-core --lib -- --ignored --nocapture --test-threads=1 reports_xattr_read_cost`
> 与 `... reports_shard_split_and_parse_cost`。

## 0. 结论先行

Linux 上标签索引与文件流探测不再把整台机器当成一个卷：

- **分片键**改为“包含该路径的最长挂载点”。根文件系统仍返回 `"/"`，所以单分区
  用户沿用原来的分片文件；`/home`、`/tmp`、`/boot`、外接盘、FUSE 各自一个分片。
  `STREAM_SUPPORT` 缓存使用同一个键，FAT32/exFAT 的失败不再污染 ext4/btrfs 的答案。
- **升级迁移**：首次为某个配置目录构造 `TagStore` 时，旧 `"/"` 分片里的条目按
  路径重新分片；根文件系统条目留在原文件，旧文件变空后删除。写入失败保留旧分片，
  下次启动重试。
- **xattr 读取**先在 512 字节栈缓冲区里直接 `getxattr` 一次并在回调中解码；
  只有 `ERANGE` 才查询长度、堆分配并重读。常规标签载荷从 2 次系统调用降到 1 次，
  也不再有中间的 `Vec<u8>`。

实测（debug 构建）：

| 项目 | 结果 |
|---|---|
| 小型标签载荷 | 10,000 次读取 **18.18 ms**（1.8 µs/次），`strace` 计数 **10,001** 次 `getxattr` |
| 超过 512 字节的载荷 | 1,001 次读取 78.63 ms（`ERANGE` → 长度查询 → 堆读，3 次/读） |
| 同混合旧实现 | 2 次/读 ⇒ 22,004 次 `getxattr` |
| 16,000 条旧单分片 | 拆分为 4 个 4,000 条分片：**122.12 ms** |
| 每次批量读取解析 | 16,000 条分片 **38.75 ms**/次 vs 4,000 条分片 **8.85 ms**/次（各 100 次，仅 serde） |

## 1. 实测

### 1.1 xattr 系统调用

`reports_xattr_read_cost` 写入 2 个 id（约 20 字节）与 200 个 id（约 2 KB），
各预热一次后循环读取。用测试二进制直接交给 `strace`：

```text
% time     seconds  usecs/call     calls    errors syscall
------ ----------- ----------- --------- --------- ----------------
100.00    0.019498           1     13004      1001 getxattr
```

拆分：

- 小型载荷：10,001 次读取（含预热）⇒ 10,001 次 `getxattr`；
- 大型载荷：1,001 次读取 ⇒ 3,003 次调用。每次先是栈读遇到 `ERANGE`
  （计入 `errors`），再查长度，再读入堆缓冲。

旧实现无论大小都是“查长度 + 读数据”两次，同一混合为 22,004 次。常规路径
（标签 id 数量远小于 512 字节）正好减半。

### 1.2 分片解析

`reports_shard_split_and_parse_cost` 构造 16,000 条旧 `"/"` 分片，四个挂载点
各 4,000 条：

```text
split 16,000 entries: 122.124121ms
parse 16,000-entry shard x100: 3.87454599s
parse 4,000-entry shard x100: 885.200262ms
```

`tags_for` 只为涉及的卷解析分片；同一批路径落在 `/home` 时只需解析
`/home` 的 4,000 条，而不是全部 16,000 条。拆分本身是一次性写；之后每次读写
的上限由该卷的标签数量决定。

## 2. 实现

### 2.1 共享挂载表

`crates/dae-core/src/fs/mounts.rs` 从 `/proc/self/mounts`（回退 `/etc/mtab`）
读取挂载点，解码 `\040` / `\011` / `\012` / `\134`。回收站扫描与标签索引共用
这一份解析。

`TagStore` 在构造时读一次挂载表，按路径长度降序保存；`volume_key(path)` 对本地
路径取最长前缀。挂载表按“每次标签操作”刷新，而不是每条路径读一次：

- `tags_for` 的 1,000 个可见行只读一次挂载表；
- 外接盘在操作之间挂载/卸载，下一次操作自然看到新的表。

### 2.2 分片与迁移

- 根文件系统 → `"/"`（旧分片名不变）；
- 其他挂载点 → 其挂载根字符串，例如 `/home`、`/tmp`、`/mnt/usb`；
- 远程、云盘、压缩包沿用原键（host / account / `"/"`）。

迁移发生在 `TagStore::new`：

1. 读旧 `"/"` 分片；
2. 逐条按当前挂载表重算键；键仍为 `"/"` 的留在旧分片，其余分组；
3. 与目标分片按 `updated_at` 合并（新者胜）；
4. 写回非空旧分片；旧分片为空则删除。

迁移与索引写入共用 `INDEX_LOCK`，并且每次进程/配置目录只执行一次；第二个并发
构造的 `TagStore` 会等锁结束后看到已完成状态，不会读到拆到一半的索引。任一目标
写入失败时保留旧分片，下次启动重试；已写入的目标条目按 `updated_at` 合并，不会
丢失或选中较旧的一份。

### 2.3 单次 xattr 读取

`sys::read(path, name, decode)`：

1. `getxattr(..., stack[512])`；
2. 成功 ⇒ 直接把栈切片交给 `decode`（`serde_json::from_slice`），不再复制成
   `Vec<u8>` 再解析；
3. `ENODATA` ⇒ `None`；
4. `ERANGE` ⇒ `getxattr(..., null, 0)` 查长度，分配 `Vec<u8>`，读入后解码；
   若期间又增长到 `ERANGE`，回到第 1 步重试。

macOS 的 `getxattr` 仍使用它自己的位置/选项参数，只是也走同一条栈优先路径；
Windows 的 ADS 读取不变。

## 3. 正确性

- 单分区用户的分片键仍是 `"/"`，升级后不需要迁移，分片文件与以前同名。
- 迁移用例 `splits_the_legacy_root_shard_by_mount_point` 与
  `an_emptied_legacy_shard_is_removed` 覆盖根条目保留、跨卷条目移动、空旧分片
  删除；`local_volume_keys_use_the_longest_mount_prefix` 固定 `/mnt/disk2` 不会
  命中 `/mnt/disk`、`/mnted` 不会命中 `/mnt`。
- `a_stream_larger_than_the_stack_buffer_round_trips` 覆盖 `ERANGE` 路径。
- 恢复、重命名、重建索引都通过同一个 `volume_key` 方法计算源/目标分片；
  `repair_index` 仍能把旧分片或错误分片的条目搬回正确位置。
- 远程路径的外部重命名限制不变；macOS/Windows 的分片策略不变。

## 4. 仍然存在的边界

- 路径通过指向挂载点的符号链接进入时，挂载表里没有该别名，`volume_key` 回退到
  `"/"`；标签仍正确，只是不享受该卷的分片与探测隔离。
- 挂载点本身的路径变化（例如外接盘换挂载目录）会让新操作写入新分片；旧分片
  条目在“重建索引”时按当前路径迁走。与旧版单分片相比，这只影响该挂载点。
- 大型 xattr 载荷走 3 次调用（比旧实现的 2 次多 1 次），但只有超过 512 字节的
  标签数组会触发，且省掉了常规路径的第二次调用与中间缓冲。
