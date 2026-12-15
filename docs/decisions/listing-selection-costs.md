# 列表选区摘要与标签补丁：不再为一次选择扫描整张行表

> **日期：2026-12-15 · 基线：`dd22ec7` · 状态：已实施并验证（Windows 本机）**
> 这一轮复查列表 shell 的剩余开销时，把「选区变了要重新汇总」与「滚动停下要补读可见行标签」两条路径重新钉到 `Selection` 已经维护好的索引上。列表枚举、排序与 QML delegate 的数量没有变化，但 120,000 行目录里一次方向键、一次框选或一次滚动停顿不再触碰整张行表。

---

## 1. 现状

`DirectoryListModel` 的选区标志保存在各行上，`Selection` 另外维护了一份有序的 `indices: Option<Vec<usize>>`；任何选区写入（点选、Shift 范围、框选、全选）都会更新这份索引，只有行表被重排/增删（`invalidate()`）才需要从标志重建。但读取侧没有用它：

1. **选区摘要**：`publish_selection_count()` 每次选区变化都调用 `selected_size_text(&rows)` 全表扫描；`selected_paths()`、`selection_breakdown()`、`selected_keys()` 以及 `SearchModel` / `TrashModel` 的同类方法同样逐行过滤 `row.selected`。普通箭头移动选区、带检查器打开时取 `selectedPathList()`、`Shift+↓` 的按族统计，都会在 120,000 行上重复这一遍。
2. **可见行标签补读**：列表完成或滚动停下 60 ms 后，`FileList.updateVisibleTags()` 调 `model.request_tags(first, last)` 只请求视口约 30 行；但结果回来后的 `adopt_tags()` 会遍历整张行表，并且对每个不在结果里的行执行 `row.full_path(&base)` 分配一个完整路径字符串再查 `by_path` / `tags_cache`。120,000 行就要分配约 119,970 个临时字符串、扫描一遍大结构体数组。

`row_for_path` 虽然已经避免了逐行分配，但仍在循环内对每一行重复执行 `path.strip_prefix(base)`；可以把 base 前缀比较提到循环外一次。

## 2. 改动

- `Selection` 新增 `ensure_indices(&mut self, rows)`：索引仍有效时直接返回；被行编辑丢弃过时从行标志重建一次并缓存。`selected_size_text` / `selected_paths` / `selection_breakdown` / `selected_keys` 改为遍历这份索引（仅选中行）。`SearchModel::publish_selection_count`、`selected_paths` 与 `TrashModel::selected_ids` 同样处理。
- `request_tags` 在收集可见行路径时同时记录对应的行下标，随 `start_tag_load` 传给 `adopt_tags`。`adopt_tags` 在 `full == false` 且长度一致时逐条验证 `row_matches_path`（行重排或换目录后验证失败）再直接更新这些行；验证失败、全量标签读取（按标签排序/分组）、标签编辑刷新和树展开子项仍走原来的全表匹配路径，语义不变。
- `row_for_path` 把 `path.strip_prefix(base)` 提到循环外，只比较一次 base 前缀。

## 3. 微基准

120,000 行 `StoredRow`、单行选中、30 条可见行标签补丁，**debug 测试构建**（`cargo test -p dae-qt --lib` 的临时基准，100 次平均；绝对值只用于同构建前后对比）：

| 操作 | 之前 | 之后 |
|---|---:|---:|
| 选中总大小汇总（单行选中） | 0.598 ms | 0.0006 ms |
| `row_for_path` 查表尾一行 | 2.021 ms | 1.064 ms |
| 30 条可见行标签 `adopt_tags` | 36.78 ms | 0.048 ms |

算法从每次操作 O(行数) 降为 O(选中行数) / O(可见行数)；`Selection` 的索引本来就在维护，缓存不需要额外常驻内存。行重排后的首次摘要仍会按原样重建一次索引，但此后恢复 O(k)。

## 4. 验证

- `cargo test -p dae-qt --lib`：**291 passed / 3 ignored**，新增断言覆盖 `invalidate()` 后 `selected_keys` 从行标志重建索引。
- `cargo build --release -p dae-app`（Qt 6.12.1，`QMAKE` 指向本机 kit）通过。
- release 冒烟：`K:/dae-listing-bench/huge`（120,000 条）列表选中/检查器打开下连续方向键、`folders` 网格滚动与 `Ctrl+1/2` 往返均正常，无新增 QML 报错（日志仅剩既有的 `Inspector.qml` 绑定循环等旧告警）。

## 5. 顺带测过、未改动的方向

- **网格 `cacheBuffer` 调成 2 行**：debug/release 下 PageDown/滚轮表现与 1 行无差异，已回退（保持 `grid-view-prewarm.md` 的内存取舍）。PresentMon 显示 PageDown 每键约 5–7 ms 出首帧，键与键之间 25–33 ms 的「间隔」是按需渲染时两簇帧之间的空闲时间，不是掉帧。
- **缩略图解码**：Qt 6.12.1 的 PNG 图像插件不支持 `QImageReader::ScaledSize`（`supportsOption` 返回 false，1024×1024 PNG 仍全尺寸解码约 8.7 ms/张；2048×2048 JPEG 缩放解码约 11.7 ms/张）。这是后续若要继续压网格进入 CPU 的最大单项，但需要缩略图磁盘缓存或并行解码管线，本轮未动。

## 6. 何时重新考虑

- 如果以后把标签补丁也改成全量异步导入（`full == true`），或引入会改写 `StoredRow::path/name` 的批量操作，需要同步更新 `row_matches_path` 的验证与回退路径。
- 如果某个调用点重新变成逐行 `indexOfPath` 热路径，可以像 `Selection` 一样加惰性索引；本轮实测一次性建 120k 行哈希表（debug 约 51 ms）比线性扫描单次 2 ms 更贵，所以没有常驻路径索引。
