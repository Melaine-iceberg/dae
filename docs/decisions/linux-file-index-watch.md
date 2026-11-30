# Linux 文件索引监听：忽略感知的 inotify 树：**已实测，已实施**

> **状态：已实施**（Linux 的 `fs/file_index/feeder.rs`；Windows/macOS 仍走
> `RecursiveMode::Recursive`，一行未改）。被测量机器：Ryzen 9 7940H / Arch /
> `/proc/sys/fs/inotify/max_user_watches` = 524288。
> 测量入口：`cargo test -p dae-core --lib --release -- --ignored --nocapture --test-threads=1 reports_watch_counts`。

## 0. 结论先行

`feeder::watch()` 不再调用 `watcher.watch(root, RecursiveMode::Recursive)`。Linux 上它改为
自己走一遍与 crawl 相同的忽略规则，对每个**未被忽略**的目录单独
`watch(path, RecursiveMode::NonRecursive)`，并在运行期维护这棵树：

- 合成 fixture（121 个 crawl 会访问的目录 + 805 个 `.git` / `node_modules` / `target`
  内目录）：
  - `RecursiveMode::Recursive`：**926** 个 inotify watch；
  - 新实现：**121** 个；
  - 少 **805** 个（87%）。
- 本仓库树（`find` 计数）：15,130 个目录，其中 **14,994** 个位于 `.git` /
  `node_modules` / `target` 下；新实现只挂 **136** 个 watch，递归模式要挂 15,130 个
  （少 99.1%）。在 `max_user_watches` 仍是 8192 的发行版上，单这一个仓库就会撞线。

**fanotify 没有实装。** `fanotify_mark(2)` 明确要求 `FAN_MARK_MOUNT` /
`FAN_MARK_FILESYSTEM` 的调用者持有 `CAP_SYS_ADMIN`；非特权的 `fanotify_init` 只能覆盖
inode 级别，无法替代整棵挂载的监听。本应用以普通用户运行，加一个只在 root 下才生效的
后端没有可维护的收益；上面这条树已经把「不相关目录的 watch」消掉了。

## 1. 实测

### 1.1 合成 fixture

`reports_watch_counts_with_and_without_the_ignore_tree` 建一棵 checkout 形状的树：

- `src-00..19/sub-0..4`：121 个（含根）crawl 会访问的目录；
- `.git`、`node_modules`、`target` 下共 805 个目录；
- 分别创建两个 `notify` watcher，一个 `Recursive`，一个用本模块的
  `LinuxWatchTree::mount`，从 `/proc/self/fdinfo/<inotify fd>` 的 `inotify wd:` 行计数。

```
inotify watches for 121 visited and 805 ignored directories
  recursive mode    926
  ignore-aware      121
  saved             805
```

### 1.2 本仓库

```
find . -type d | wc -l                                        # 15130
find . -type d \( -name .git -o -name node_modules -o -name target \) \
  -prune -o -type d -print | wc -l                            # 136
```

每个目录一个 inotify watch（本模块的测试也断言了 1:1）。忽略树内的 14,994 个目录不再
占用 watch 配额，也不再产生编译/git 操作期间的事件唤醒。

## 2. 实现

`WatchBackend` 持有一个 `notify::RecommendedWatcher`；Linux 分支额外持有
`LinuxWatchTree { watched: HashSet<PathBuf>, overrides: Option<Override> }`。

- **初始挂载**：crawl 完成后，`directories_to_watch(root, overrides)` 用
  `WalkBuilder` 走一遍。`overrides` 就是 `crawl_overrides()` 里的
  [`ALWAYS_IGNORED`](../../crates/dae-core/src/fs/local/ignores.rs) 规则，所以
  `.git` / `node_modules` / `target` 子树不进入清单。根目录始终在清单里。
- **运行期维护**（`follow`，在事件进入 store 之前执行）：
  - `Create(Folder)`、`RenameMode::To`、`RenameMode::Both` 的到达路径：如果是目录且不被
    忽略，递归挂载它（包含它已经带来的子目录）；
  - `Remove(_)`、`RenameMode::From`：从集合里删掉该路径及其后代（`Path::starts_with`
    是分量级比较，`/root/a` 不会误删 `/root/ab`）；
  - `RenameMode::Any/Other`：按当前 stat 结果同步；
  - notify 在 `MOVED_FROM` 时会自行移除被移动子树的 watch，所以重命名后由我们在新路径
    重新挂载；`watched` 集合也阻止 `To` 与随后的 `Both` 重复走一遍。
- **失败处理**：某个目录 watch 失败只记录并继续；遇到
  `notify::ErrorKind::MaxFilesWatch` 时停止本次挂载并回报一次错误（继续尝试只会得到同样的
  错误）。这和模块既有的「索引是加速器，不向用户报错」一致。
- 非 Linux 平台仍调用 `watch(root, RecursiveMode::Recursive)`，行为不变。

## 3. 正确性

新增用例：

| 用例 | 验证点 |
|---|---|
| `the_watch_tree_skips_the_crawl_ignores` | 清单恰好是根 + 2 个正常目录；`.git`/`node_modules`/`target` 及其后代不在内 |
| `forgetting_a_removed_subtree_keeps_its_siblings` | `/root/a` 删除不带走 `/root/ab` |
| `the_watch_tree_mounts_a_new_directory_and_its_events` | 真实 watcher：新建目录后挂载；在其中的文件写入能到达 store；目录重命名后重新挂载，rename 后的文件写入也能到达 |
| `reports_watch_counts_with_and_without_the_ignore_tree` | 926 vs 121 的实测（ignored） |

验证（2026-11-30，本机）：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::file_index::feeder` | 6 passed / 1 ignored；1 个既有失败（`parent_of` 的 Windows 路径断言在 Linux 上） |
| `cargo test -p dae-core --lib` | 477 passed / 10 ignored；3 failed 均为 `fs::file_index` 的 Windows 路径断言在 Linux 上的既有失败 |
| `cargo test -p dae-core --lib --release -- --ignored --nocapture --test-threads=1 reports_watch_counts` | 通过，打印上面的计数 |

已知边界：一个目录在 watch 挂上之前被写入的子项不会产生事件，和原来的递归模式一样要等
下一次 crawl 补齐；索引模块的整体契约仍然是「watcher 的遗漏只造成陈旧，不造成错误」。
