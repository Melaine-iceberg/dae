# Linux 回收站列表：直读 `.trashinfo`：**已实测，已实施**

> **状态：已实施**（`crates/dae-core/src/fs/trash_view/freedesktop.rs`；其他
> freedesktop 系统仍走 `trash` crate，Windows 与 macOS 一行未改）。
> 被测量机器：Ryzen 9 7940H / Arch / `/tmp` tmpfs。
> 测量入口：
> `cargo test -p dae-core --lib -- --ignored --nocapture --test-threads=1 agrees_with_the_shell_listing_and_reports_the_cost`。

## 0. 结论先行

Linux 的回收站列表不再对每个条目调用 `trash::os_limited::metadata()`：

- 旧路径先 `trash::os_limited::list()` 解析 `.trashinfo`，再对每条：
  `try_exists` + `symlink_metadata`；若载荷是目录，还 `read_dir().count()`
  枚举全部子项，最后把计数丢弃、只留下 `is_directory = true`；
- 新路径自己读同一批 `.trashinfo`，只对 `files/<name>` 做**一次**
  `symlink_metadata`：目录 ⇒ `(true, None)`，其他 ⇒ `(false, Some(len))`，
  失败 ⇒ `(false, None)`。

合成 1,100 条（100 个各含 100 个子项的已删除目录 + 1,000 个文件）实测
（debug 构建，中位数量级）：

| 路径 | 耗时 | 额外工作 |
|---|---:|---|
| `trash::list()` + 逐条 `metadata()` | **15.39 ms** | 1,100 次重读元数据 + 100 次 `read_dir`（10,000 个子项，结果丢弃） |
| 直读 `.trashinfo` + 单次 `symlink_metadata` | **10.41 ms** | 1,100 次 `symlink_metadata`，0 次目录枚举 |

同一测试逐项比较了两条路径的 `id` / `name` / `original_parent` /
`time_deleted` / `is_directory` / `size_bytes`，全部一致。id 仍是
`.trashinfo` 的绝对路径，所以恢复、彻底删除仍由 `trash` crate 解析，
前端传回的 id 不需要改格式。

## 1. 实测

忽略测试 `agrees_with_the_shell_listing_and_reports_the_cost`：

1. 在临时 `$XDG_DATA_HOME/Trash` 下写入 100 个目录（每个 100 个子文件）和
   1,000 个普通文件，配套 1,100 个 `.trashinfo`；
2. 先各跑一遍预热页缓存；
3. 旧路径：`trash::os_limited::list()` + 逐条 `trash::os_limited::metadata()`，
   按旧 `from_item` 的规则映射成 `TrashEntry`；
4. 新路径：`freedesktop::scan()`；
5. 断言两组 `id` 集合和每个字段完全相同，再分别计时。

```text
crate list + per-entry metadata: 15.393544ms (1100 entries)
direct .trashinfo scan:         10.412542ms (1100 entries)
```

旧路径的 100 个目录共枚举 10,000 个子项；这些 `read_dir` 结果对视图没有
贡献。目录越大（例如被删除的 `node_modules`），旧路径越慢，新路径只多一次
`stat`。

## 2. 实现

### 2.1 发现回收站目录

与 freedesktop Trash 规范及 `trash` crate 一致：

- 家目录回收站：`$XDG_DATA_HOME/Trash`（变量非空时），否则
  `~/.local/share/Trash`；只在目录存在时纳入；
- 每个挂载点：`.Trash/$UID`（`.Trash` 必须是目录、非符号链接且带 sticky
  位）与 `.Trash-$UID`；
- 挂载表读 `/proc/self/mounts`，失败回退 `/etc/mtab`；字段中的
  `\040` / `\011` / `\012` / `\134` 八进制转义按字节还原。

相对 `Path=` 按“包含该回收站目录的最长挂载点前缀”解析，与 crate 的
`top_dir` 规则一致。

### 2.2 解析条目

`collect_folder()` 只接受 `info/` 下的普通文件，逐行读取（跳过首行
`[Trash Info]`）：

- `Path`：相对路径先拼 `top_dir`，再按组件做 `%XX` 字节解码
  （`+` 保持字面量，非法转义原样保留）——与 `urlencoding::decode_binary`
  语义一致；
- `DeletionDate`：`%Y-%m-%dT%H:%M:%S` 本地时间，取 `earliest()` 换算 Unix
  秒；缺失 ⇒ `-1`，存在但解析失败 ⇒ 丢弃该条（与 crate 相同）；
- 文件在 trash 内的名字取 `.trashinfo` 的 `file_stem()`，只对它做一次
  `symlink_metadata`：
  - 目录 ⇒ `is_directory = true, size_bytes = None`；
  - 其他（含符号链接）⇒ `size_bytes = metadata.len()`；
  - 缺失/无权访问 ⇒ `(false, None)`，单条损坏不影响其余条目。

id 继续使用 `.trashinfo` 的绝对路径字符串，保存时不做展示层归一化，确保
`take_trash_items()` 用 `trash::os_limited::list()` 仍能匹配。

## 3. 正确性

- `agrees_with_the_shell_listing_and_reports_the_cost` 固定了字段与 crate
  列表逐项一致，包括 URI 解码、相对路径、目录大小和删除时间；
- 恢复 / 彻底删除 / 清空仍走 `trash` crate，改动只影响列表读取；
- 缺失载荷仍列出（旧路径 `metadata()` 失败时同样列出），只是大小未知；
- 目录不可读时新实现仍报告 `is_directory = true`；旧路径会因
  `read_dir` 失败把它误报成文件；
- 其他 freedesktop 系统（BSD 等）没有改动，仍使用原 crate 列表；macOS 的
  Finder 域和 Windows 的 `$Recycle.Bin` 解析不受影响。
