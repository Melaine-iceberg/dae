# Linux 缩略图管线：缓存产物路径、pidfd 等待与程序缓存：**已实测，已实施**

> **状态：已实施**（`crates/dae-core/src/fs/thumbnails/linux.rs`、
> `crates/dae-core/src/fs/thumbnails.rs`、`crates/dae-qt/src/icons.rs`、
> `crates/dae-qt/cpp/image_provider.cpp`）。Windows/macOS 的 `Thumbnail` 构造只补了
> `path: None`。
> 被测机器：Ryzen 9 7940H / Arch；测量入口：
> `cargo test -p dae-core --lib --release -- --ignored --nocapture reports_thumbnail_pipeline_costs`。

## 0. 结论先行

三处改动，全部落在缩略图请求的关键路径上：

1. **程序解析只做一次**：`.thumbnailer` 的 `Exec=` 首词在读取列表时解析并保存；`ffmpeg`
   的 `PATH` 查找用 `LazyLock<Option<PathBuf>>` 缓存。请求路径上的 `producer_for` +
   `build_command` 从一次 `PATH` 扫描（**9.7 µs**）降到 **0.6 µs**。
2. **`pidfd_open` + `poll` 替代 20 ms 轮询**：子进程退出即唤醒。一个睡 5 ms 的测试子进程，
   等待从 **20.15 ms** 降到 **6.52 ms**；旧实现的平均等待是 0–20 ms，新实现约为子进程
   实际运行时间。
3. **缓存命中与发布后的缩略图以文件路径穿过 FFI**：Rust 不再 `fs::read` 整个 PNG，
   C++ 直接 `QImageReader(cached_path)`。一次 32 KiB 缓存命中的 Rust 侧读取（**4.5 µs**）
   降为一次 stat（**0.8 µs**）；跨桥拷贝与 Qt 的 `QImage::fromData` 解码也一并消失。
   对于刚发布到共享缓存的文件，Rust 只读 8 字节 PNG 签名做校验，随后交接路径。

没有额外加子进程信号量：按模块现有契约，调用方是渲染池的三个线程，`fork+exec` 的并发度
已经由该池限制，再加一层只会重复约束。

## 1. 实测

| 指标 | 改动前 | 改动后 |
|---|---:|---:|
| 解析一个 `.thumbnailer` 程序（旧请求路径） | 9.7 µs | — |
| `producer_for` + `build_command`（程序已缓存） | — | 0.6 µs |
| 5 ms 子进程的等待（20 ms 轮询） | 20.15 ms | — |
| 5 ms 子进程的等待（pidfd + poll） | — | 6.52 ms |
| 32 KiB 缓存命中：读取 + 拷贝 | 4.5 µs | — |
| 32 KiB 缓存命中：stat 后交路径 | — | 0.8 µs |

表中是 15 次中位。`pidfd` 行约等于子进程的 `sleep 0.005` 加调度；旧行的 20 ms 是轮询
周期的量化。32 KiB 的读取只是 Rust 侧；路径交接同时省掉了该 buffer 过 cxx 边界与
Qt 的内存 PNG 解码。

## 2. 实现

- **程序缓存**：`Thumbnailer { exec, program, mime_types }`，`program` 在读
  `thumbnailers()` 时由 `resolve_program` 填充；`Producer<'static>` 借用这些缓存项，
  不再每条请求 `clone` 字符串或扫 `PATH`。`ffmpeg_program()` 用 `LazyLock` 缓存。
- **pidfd**：`wait_within` 先尝试 `pidfd_open(child.id(), 0)`；成功就对 pidfd
  `poll(POLLIN, 剩余超时)`，可读后 `try_wait` 回收状态。`ENOSYS` / `EPERM`（seccomp）/
  其他失败回退到原来的 20 ms `try_wait` 循环；`ESRCH`（子进程已退出）直接 `try_wait`。
  `EINTR` 重试，`POLLERR` / `POLLNVAL` 退回轮询。`OwnedFd` 关闭 pidfd。
- **路径交接**：`Thumbnail` 增加 `path: Option<PathBuf>`（与 `bytes` 二选一）。Linux 的
  `fresh_path` 只做 `stat` + 新鲜度比较，不读内容；发布时 `rename` 成功后直接返回目标
  路径。只有缓存目录不可写（rename 失败）时才回读文件，退回旧的字节形式。
  PNG 校验改为只读 8 字节签名；零字节缓存文件仍在 `fresh_path` 被拒绝。
- **Qt**：`dae_qt_render_system_thumbnail` 返回 `ThumbnailImage { bytes, path }`；
  `image_provider.cpp` 对路径用 `QImageReader`（带 `setScaledSize`），对字节保留
  `QImage::fromData` 回退。非 UTF-8 的缓存路径回读字节，避免 lossy path。
- **顺带修掉一个真实 miss**：`decodedPath` 原先剥掉 id 的**所有**前导 `/`，
  于是 `image://thumbnail//home/...` 在 provider 里变成相对路径
  `home/...`，本地文件的缩略图请求全部落空。现在保留绝对路径的前导斜杠；
  offscreen 启动实测中，视频目录的共享缓存条目被生成，QML 不再报
  `Failed to get image from provider`。

## 3. 正确性

| 用例 | 验证点 |
|---|---|
| `reads_a_declared_thumbnailer` | `Exec=` 首词在读取时解析为 `program` |
| `a_producer_frame_is_staged_then_renamed_into_the_cache` | 发布返回缓存路径、`bytes` 为空、staged 文件被 rename 掉、下一次命中是路径 |
| `a_thumbnail_outlives_its_source_only_if_it_is_newer` | 新鲜度不变；零字节缓存仍判 miss |
| `a_finished_child_is_reaped_through_its_pidfd_when_available` | pidfd 路径回收退出码；无 pidfd 时回退并回收 |
| `an_end_to_end_video_thumbnail_is_a_cache_path`（ignored） | ffmpeg 生成视频 → 宿主的 video thumbnailer → 第一次返回缓存路径，第二次命中路径 |
| `a_producer_that_ignored_the_png_extension_is_a_miss` | 只读签名也能拒绝 JPEG/空文件 |

验证（2026-11-30，本机）：

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::thumbnails` | 22 passed / 2 ignored |
| `cargo test -p dae-core --lib -- --ignored an_end_to_end_video_thumbnail_is_a_cache_path` | 通过（宿主有 ffmpeg + ffmpegthumbnailer） |
| `cargo check -p dae-qt --all-targets` | 通过（C++ 读取缓存路径） |
| `cargo build -p dae-app` | 通过 |
