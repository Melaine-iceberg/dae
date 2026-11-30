# Linux 图标查找与 SVG 光栅化：**已实测，已实施**

> **状态：已实施**（`fs/icons/linux.rs`、`fs/icons.rs`、`dae-qt/src/icons.rs`、
> `dae-qt/cpp/icon_image.h`；Windows/macOS 的 `FileIcon` 构造只补了 `bitmap: None`）。
> 被测机器：Ryzen 9 7940H（8C/16T）、Arch、默认 Adwaita（继承 hicolor）。
> 测量入口：`cargo test -p dae-core --lib --release -- --ignored --nocapture reports_icon_lookup_and_rasterization_costs`。
> 数字来自 `cargo test --lib` 的二进制（系统堆，不是出货的 mimalloc），每行 15 次取中位。

## 0. 结论先行

三处改动，收益都落在图标线程的关键路径上：

1. **主题目录内存索引**：一个主题里不存在的名字不再逐路径 `open`，每个目录只 `read_dir`
   一次。一次完整 miss 的搜索 **0.675 ms → 0.040 ms（−94%）**。
2. **SVG 直接交原始 RGBA**：不再 gdk-pixbuf 编码 PNG、Qt 再解码 PNG。后端单次命中
   **1.940 ms → 1.129 ms（−42%）**；同一张 SVG 走原始像素比走 PNG 再快 **0.864 vs
   1.129 ms（−23%）**，Qt 侧还省掉一次 PNG 解码。
3. **缓存改为分类 LRU**：`type/` 与 `name/` 共享 512 条预算，`path/` 独立 128 条；命中会
   刷新热度。刷新目录时流过的自定义文件夹图标再也挤不掉热门扩展名。

**代价写清楚：** 第一次请求如果第一个名字就 miss 到底，索引要为沿途每个目录做一次
`read_dir`。本机 `pdf` 的首次调用 39.1 ms → 47.7 ms（+8.6 ms；索引扫描是新增的，
loader 冷启动两边都有）。索引是按目录懒加载的，所以常见的「第一个名字就命中」的请求只扫
它真正走到的目录；这个最坏情况没有进一步优化。

## 1. 实测

| 行 | 改动前 | 改动后 |
|---|---:|---:|
| 首次 `pdf` 调用（主题链/索引 + loader 初始化） | 39.116 ms | 47.707 ms |
| miss 搜索（一个主题里不存在的名字，走完主题/根/目录） | 0.675 ms | **0.040 ms** |
| `pdf` 命中（两个名字，SVG 光栅 + 编码输出） | 1.940 ms | **1.129 ms** |
| `pdf` 命中（原始像素输出） | — | 0.864 ms |
| `rs` 命中（一个浪费的名字，通用 SVG） | 2.258 ms | **1.258 ms** |

`pdf`/`rs` 的「改动后」数字包含索引查找；「改动前」没有索引，是逐路径探测。
`pdf` 的第一次名字 `application-pdf` 在本机 Adwaita 里不存在，要走到
`application-x-generic`，所以它的首次调用是索引的最坏情况。

## 2. 实现

### 2.1 主题目录索引

`IconIndex` 持有 XDG data roots 与一张 `Mutex<HashMap<PathBuf, DirectoryFiles>>`：

- 一个目录第一次被查询时 `read_dir` 一次，文件名进 `HashSet<Box<str>>`；
- `Missing`（`NotFound`）表示目录不存在，所有候选直接判否；
- `Unreadable`（其他 I/O 错误）不缓存否定答案，调用方仍按旧路径直接探测，避免 EMFILE
  或权限问题把存在的图标永久变成 miss；
- 主题根目录先做一次 `directory_exists`，一个主题只在一个 root 里安装时，不会为另一个
  root 的每个子目录都探测。

一次扫描的清单在进程生命周期内有效，和 `theme_chain()` 的既有假设一致：主题安装/切换
需要重启生效。

### 2.2 SVG 原始 RGBA

- `FileIcon` 新增 `bitmap: Option<BitmapLayout>`；`Some` 表示 `bytes` 是 R,G,B,A 连续
  行，`stride` 为字节行宽，alpha 为直通（非预乘）。
- Linux 的 `rasterize_svg` 按 `IconOutput` 分支：`Encoded` 仍然输出 PNG（`data:` URL
  需要自包含字节），`Decoded` 直接 `read_pixel_bytes()`，无 alpha 的 pixbuf 先
  `add_alpha`。
- Qt 桥的返回类型从 `Vec<u8>` 换成 `IconImage { bytes, width, height, stride, raw }`；
  `cpp/icon_image.h` 用 `QImage::Format_RGBA8888` 接管并 `copy()`（桥的 buffer 在调用
  结束时释放）。`image_provider.cpp` 与 `drag.cpp` 共用这个解码入口。

### 2.3 分类 LRU

`Lru` 的命中把 key 移到队尾；两个 `Lru` 实例分别持有共享答案（`type`/`name`，512）与
按路径的答案（`path`，128）。miss 仍然被记住。`cached` 仍在锁外生产，二次检查保持
单次写入。

## 3. 正确性

- `the_directory_index_answers_from_one_scan`：存在/不存在/扫描后新增的文件；后者必须
  仍然查不到，证明答案来自清单而不是一次 `stat`。
- `an_svg_is_available_as_raw_rgba_or_png`：同一张 SVG 两种输出；原始像素的尺寸、行宽与
  缓冲长度一致。
- `the_two_linux_walks...` 等既有图标测试继续通过；`a_hit_keeps_an_entry_from_being_the_eviction_victim`
  与 `path_churn_does_not_evict_shared_icons` 固定 LRU 与预算隔离。
- 验证（2026-11-30，本机）：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::icons` | 20 passed / 1 ignored |
| `cargo test -p dae-core --lib` | 474 passed / 9 ignored；3 failed 均在 `fs::file_index`，是 Windows 路径断言在 Linux 上的既有失败 |
| `cargo test -p dae-qt --lib` | 248 passed / 3 ignored |
| `cargo check -p dae-qt --all-targets` | 通过（含 C++ 桥与 `icon_image.h`） |
