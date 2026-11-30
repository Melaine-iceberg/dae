# Linux 占用进程探测与桌面索引调用：**已实测，已实施**

> **状态：已实施**（`crates/dae-core/src/fs/occupancy.rs`、
> `crates/dae-core/src/fs/search.rs`、`crates/dae-core/src/fs/search_index.rs`）。
> 被测量机器：Ryzen 9 7940H / Arch / 当前登录会话。
> 测量入口：
> `cargo test -p dae-core --lib reports_proc_scan_cost -- --ignored --nocapture --test-threads=1`。

## 0. 结论先行

- **占用进程探测（Linux）**不再串行 `read_dir("/proc/<pid>/fd")` + 逐条
  `read_link`：
  - 一个 `/proc` 目录 fd，每个进程 `openat` 打开 `<pid>/fd`；其他用户/已退出
    进程在一次失败的 `openat` 后跳过，不再构造目录迭代器；
  - `getdents64` 读目录、`readlinkat` 读链接，描述符路径不再分配 `PathBuf`；
  - 目标路径放进 `HashSet`，深查询（最多 4,096 个文件）不再是
    “目标数 × 描述符数”的线性扫描；
  - 进程之间用 rayon 并发，结果仍按 pid 排序。
- **桌面搜索索引**：当 dae 自己的 `file_index` 覆盖了请求的**所有**根目录时，
  不再启动 `tracker3` / `baloosearch`（Windows 也不再进入 Search provider）。
  任一未覆盖的根仍保留原来的“索引补足”行为。

实测（debug 构建，中位数）：

| 场景 | 旧串行实现 | 新实现 |
|---|---:|---:|
| 1 个目标，持有者为子进程 | 4.95 ms | **1.30 ms** |
| 256 个目标（深查询） | 60.87 ms | **3.17 ms** |

256 个目标的场景里旧实现的比较次数随“目标 × 描述符”增长，新实现只做哈希查找；
两者都包含对 256 个路径的 `canonicalize`。

## 1. 实测

`reports_proc_scan_cost` 用 `sleep` 子进程持有目标文件（stdin 指向该文件），
确认两条路径都能找到它后，交替计时 10 次单目标查询和 3 次 256 目标查询：

```text
single holder: serial legacy 4.947019ms, parallel raw 1.301259ms (median)
256 targets:   serial legacy 60.869728ms, parallel raw 3.168121ms (median)
```

旧路径就是本测试里的 `legacy_holders`：`read_dir("/proc")` 后逐进程
`read_dir("<pid>/fd")`、逐描述符 `read_link`，再用 `targets.iter().any` 比较。
新路径是生产代码 `platform::holders`。

## 2. 实现

### 2.1 `/proc` 扫描

1. 目标参数先 `canonicalize`（`/proc/<pid>/fd` 指向真实路径），放进
   `HashSet<PathBuf>`；空集合直接返回。
2. `read_dir("/proc")` 只用来拿 pid 列表，跳过自身 pid。
3. 打开一次 `/proc` 目录 fd；每个 pid 在线程池里
   `openat(procfd, "<pid>/fd", O_DIRECTORY|O_CLOEXEC)`。其他用户的进程在这里
   返回 `EACCES`，代价是一次失败的 `openat`，没有目录读取。
4. 成功打开的目录用 `getdents64` 读取（16 KiB 缓冲），只解析
   `d_reclen`/`d_name`；对每个非 `.`/`..` 项调用
   `readlinkat`（4 KiB 栈缓冲），去掉 `" (deleted)"` 后缀后做哈希成员检查。
5. 命中的 pid 读一次 `/proc/<pid>/comm` 作为显示名，最后按 pid 排序。

`OwnedFd` 保证每个 `open`/`openat` 在提前返回时也关闭；`EINTR` 重试
`getdents64`，其余错误按“此进程不可见”处理。

### 2.2 搜索索引

`search_local` 在遍历根目录时记录 `all_roots_covered`：

- 每个根先 `file_index::covered(root)`；
- 覆盖的根继续直接用 dae 索引回答；
- 未覆盖的根继续走原来的目录遍历 + `file_index::ensure`；
- 平台索引合并块只在 `!all_roots_covered && text.len() >= 2` 时执行。

覆盖判定是“dae 的索引已经完整爬完该根”；此时它包含根下全部文件名，
而平台索引的结果同样要经过文件名包含测试和 `request.roots` 过滤，因此不可能
补出 dae 索引没有的条目。较短的查询（1 个字符）保持原来的跳过规则。

## 3. 正确性

- 新增 `finds_another_process_holding_an_open_file`：由 `sleep` 子进程继承文件
  描述符，断言并行扫描能找到它的 pid 与命令名。旧测试只覆盖“自身持有”，
  而 Linux 实现故意跳过自身。
- 保留 `strip_deleted` 语义：已删除但仍被打开的文件以 `" (deleted)"` 结尾，
  仍能与原路径匹配。
- 目标集合去重；结果按 pid 排序，与旧 `BTreeMap` 的输出顺序一致；同一进程
  持有多条目标只出现一次。
- 路径不是 UTF-8 时按字节比较，不经过 `String`。
- 搜索索引的跳过条件要求**所有**根都被覆盖；任意未覆盖的根仍会调用平台索引，
  保持“索引补足”的原有语义。`covered_root_answers_from_the_index_not_the_walk`
  现在用两字符查询并断言平台索引的调用计数不变，覆盖该条件。

## 4. 仍然存在的边界

- `/proc` 扫描仍要遍历当前用户每个进程的全部描述符；这是回答“谁打开着它”的
  必要成本。并发只把墙钟时间摊到多个核上，不减少总系统调用。
- `readlinkat` 使用 4 KiB 缓冲；Linux 的 proc fd 目标由 `d_path` 生成，不超过
  `PATH_MAX`，因此不会出现需要增长缓冲的常规情况。
- 平台索引的直接 D-Bus/SQLite 查询没有实装：tracker 与 Baloo 的接口各自绑定
  桌面版本和权限模型，而在 dae 索引已覆盖的稳定状态下，本轮的跳过已经把
  `fork+exec` 从每次搜索中移除；未覆盖的根仍然只在冷启动阶段拉起一次。
- dae 的文件索引和目录遍历使用同一组 `ALWAYS_IGNORED` 规则，因此覆盖后跳过平台
  索引，也会去掉平台索引此前可能补出的 `.git` / `node_modules` / `target` 内命中；
  这些目录本来就不在搜索的遍历范围内，去掉的是与遍历不一致的噪声。
- Windows 与 macOS 的占用进程探测实现未改。
