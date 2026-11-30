# Linux 平台专属性能优化机会清单

> **日期：2026-11-30 · 状态：审计完成，未实施（待立项与实测）**
> 本文是基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查整理的 **Linux 平台专属**性能优化机会清单。
> 与 [`completion-io.md`](completion-io.md)、[`windows-directory-enumeration.md`](windows-directory-enumeration.md)、[`listing-shell-costs.md`](listing-shell-costs.md) 及 [`pgo-bolt.md`](../pgo-bolt.md) 互补：所有「已落地」或「已实测否决」的项不再重复建议，以下每一项均为**结构性识别**（待在 Linux 真机上按各节门槛补 A/B 实测后再逐项实施）。

## 0. 结论先行

### 0.1 已落地与已否决的基线

- **已落地**：
  - 全局分配器 `mimalloc`（`apps/dae/src/main.rs`）；
  - 流式分批列举（首批 512、倍增至 8192）与 Worker 线程排序/补丁（`crates/dae-core/src/fs/listing.rs`、`crates/dae-qt/src/model.rs`）；
  - QML AOT 预编译（`apps/dae/build.rs`）；
  - 本地无速限拷贝走 `std::fs::copy`（Linux 上 Rust std 已调用 `copy_file_range`）；
  - Linux PGO + LLVM BOLT 构建管线（`scripts/opt/`、`docs/pgo-bolt.md`）。
- **已实测否决**：
  - 将普通文件 I/O 机制整体替换为 `io_uring`（见 `completion-io.md`：在资源管理器的短队列/小文件/枚举主路径上，派发机制本身不是瓶颈，关键在于**减少系统调用次数、消除子进程启动和跨边界重复编解码**）。

### 0.2 Linux 专属待优化项总览

| 优先级 | 模块 / 路径 | 现状瓶颈 | 优化方向 |
|---:|---|---|---|
| 1 | `fs/local/directory.rs` | `std::fs::read_dir` + 逐条按完整路径 `metadata()` | `getdents64` 大缓冲 + `statx(dirfd, ...)` / `fstatat` |
| 2 | `fs/icons/linux.rs`、`dae-qt/src/icons.rs` | 每次 miss 数十次路径 `stat`/`open`；SVG 先编码 PNG 再给 `QImage` 解码；512 项 FIFO 缓存 | 主题图标内存索引 / `icon-theme.cache`；直接传像素或 Qt 侧渲染；LRU 缓存 |
| 3 | `fs/file_index/feeder.rs` | 索引监听直接 `RecursiveMode::Recursive`（Linux 为每子目录建 `inotify` watch，且未过滤 `ALWAYS_IGNORED`） | 监听树跳过忽略目录；条件允许时用 `fanotify` 整文件系统监听 |
| 4 | `fs/thumbnails/linux.rs` | 每次未命中 `.thumbnailer` 都 `which("ffmpeg")` 扫 `$PATH`；缓存命中仍全量 `fs::read` 跨 FFI；20 ms sleep 轮询子进程 | `OnceLock` 缓存路径；缓存命中交由 `QImageReader` 直读；`pidfd_open` + `poll` |
| 5 | `dae-qt/src/system_watch.rs`、`platform.rs`、`fs/sidebar.rs` | 非 Windows 每 2 s 全量扫 `/proc/mounts` + `/dev/disk/by-label`，每 2 s 新建 D-Bus 连接读强调色 | `poll(/proc/self/mountinfo)` 或 netlink uevent；`zbus` 订阅 `SettingChanged` 信号 |
| 6 | `fs/trash_view.rs` | 逐条目调 `trash::os_limited::metadata(item)`，对目录项结果直接丢弃为 `None` | 参照 `recycle_bin.rs` 直读 `.trashinfo` + 单次 `symlink_metadata` |
| 7 | `fs/tags.rs` | Linux `volume_key` 硬编码 `"/"` 导致全系统共用单分片与 xattr 探测缓存；`getxattr` 每次发 2 次 syscall | 按 `st_dev` / 挂载点分片；`sys::get` 用栈缓冲单次 `getxattr` |
| 8 | `fs/occupancy.rs`、`fs/search_index.rs` | 占用探测串行全扫 `/proc/<pid>/fd`；系统索引每次 spawn `tracker3` / `baloosearch` 子进程 | `/proc/<pid>` 先按 UID 过滤并发扫 + `getdents64`/`readlinkat`；直连 D-Bus/SQLite 或优先本地索引 |
| 9 | `fs/local/operations.rs` | 大文件固定起 50 ms 轮询线程走 `fs::copy`；跨设备/限速大拷贝可能污染 page cache | 优先 `ioctl(FICLONE)`；大拷贝配合 `posix_fadvise` |
| 10 | `dae-qt/cpp/window.h`、`apps/dae/src/main.rs`、`docs/pgo-bolt.md` | 无条件 `setDefaultAlphaBuffer(true)`；Linux 未做字体预热；PGO 训练未覆盖自然序且默认 GCC 跳过 C++ 桥接 | 按需开 Alpha；评估 Fontconfig/RHI 启动；`CXX=clang++` 联合 PGO + 真实训练负载 |

---

## 1. 目录列举：`getdents64` + `statx(dirfd, ...)`

### 现状

Windows 端通过 `crates/dae-core/src/fs/local/windows_directory.rs` 直接调用 `FindFirstFileExW(..., FIND_FIRST_EX_LARGE_FETCH)`，从 `WIN32_FIND_DATAW` 原地构造 `ListingRow`，每条目零额外系统调用（实测使 3.5 万–12 万条目枚举提速约 40%）。

Unix/Linux 端（`crates/dae-core/src/fs/local/directory.rs`）仍使用 `std::fs::read_dir(&path)` 与逐条 `entry.metadata()`（`PARALLEL_ENTRY_THRESHOLD = Some(128)` 时摊到全局 rayon 池）：

- `std::fs::DirEntry` 每条目会 `Arc::clone` 一次父目录 `PathBuf` 并构造 `OsString`；
- `entry.metadata()` 内部通过完整路径走 `statx`/`lstat`，内核每次都需要重新遍历父目录路径分量和 dentry 锁；
- `crates/dae-qt/src/model.rs` 的 `StoredRow::from_listing` 对每个 `EntryKind::Symlink` 会再次拼完整路径调 `std::fs::metadata(path)`（`link_is_broken`）判断断链；
- `crates/dae-core/src/fs/directory_size.rs` 与 `fs/local/operations.rs` 的 `count_entry_units` 在已知只需要条目类型时也要走完整的 `ignore` / `read_dir` 包装。

### 优化方案

1. 打开目标目录拿到 `dirfd`（`O_RDONLY | O_DIRECTORY | O_CLOEXEC`），用大块用户态缓冲区（例如 64–128 KiB，glibc `readdir` 默认 32 KiB）循环调用 `libc::SYS_getdents64` 批量取出 `(d_name, d_type)`，减少切核与中间 `DirEntry` 分配；
2. 对每个非 `.` / `..` 条目直接以 `dirfd` 发起 `statx(dirfd, c_name, AT_SYMLINK_NOFOLLOW | AT_STATX_SYNC_AS_STAT, mask, &mut stx)`：
   - 省去全路径 VFS 解析与字符串拼接；
   - 若当前视图未开启创建时间列或不需要 `btime`，可用更轻量的字段掩码 `STATX_BASIC_STATS`；
   - `EntryKind::Symlink` 断链检测复用同一 `dirfd` 调 `fstatat(dirfd, c_name, 0)`；
3. 与 Windows `windows_directory.rs` 保持同等测试约束（增加等价于 `the_two_walks_build_the_same_rows` 的字段一致性校验）。

---

## 2. freedesktop 图标查找与 SVG 光栅化

### 现状

- **高频 miss 放大系统调用**：`crates/dae-core/src/fs/icons/linux.rs` 的 `lookup()` 按 `names × theme_chain × data_roots × theme.directories_for(...) × ["svg", "png"]` 拼接路径并逐一尝试读取。遇到主题未覆盖的 MIME 类型（如 `.rs`、`mime_guess` 猜出的小众类型），每次都会触发数十至上百次失败的 `stat`/`open`；
- **SVG 双重编解码**：`rasterize_svg()`（`icons/linux.rs`）用 `gdk-pixbuf` 把 SVG 光栅化后**编码成 PNG 字节流**（zlib 压缩），经 `crates/dae-qt/src/icons.rs` 返回给 `FileIconImageProvider`（`crates/dae-qt/cpp/image_provider.cpp`），C++ 侧随即再调用 `QImage::fromData` **解码一次 PNG**。`icons/linux.rs` 注释说明该 PNG 封装是为已退役的 WebKitGTK 壳准备的；
- **缓存策略**：`crates/dae-qt/src/icons.rs` 的内存缓存容量为 `CACHE_ENTRIES = 512` 且使用 `VecDeque` 做 FIFO 淘汰，面对扩展名多样的目录时热门图标容易被淘汰。

### 优化方案

1. **主题文件索引 / `icon-theme.cache`**：在 `build_theme_chain()` 初始化时，读取主题目录下现成的 GTK `icon-theme.cache`，或对各有效 `(root, theme, dir)` 做一次轻量文件名扫描并建立内存哈希索引，将所有不存在的路径查重在用户态 O(1) 拦截；
2. **去除 SVG → PNG → QImage 编解码往返**：在 Qt Quick 壳下改由 `QImage` 直接接收原始 RGBA 缓冲，或直接在 C++ `FileIconImageProvider` 中用 `QtSvg` 渲染（同时摆脱 `icons/linux.rs` 对被上游锁死在 0.18 的 `gdk-pixbuf` 链路的依赖，见 [`gtk-stack-pinned-by-upstream.md`](gtk-stack-pinned-by-upstream.md)）；
3. **缓存改为 LRU / Clock**：至少区分高频的 `type/` 与偶发的 `path/` 缓存，避免目录条目刷新把常用扩展名图标挤出缓存。

---

## 3. 全盘文件索引的 `inotify` 递归监听开销

### 现状

`crates/dae-core/src/fs/file_index/` 在 Windows 上通过 `usn.rs` 读取 MFT/USN 日志；在 Linux 上回退到 `feeder.rs`：

- `crawl()` 阶段正确应用了 `ALWAYS_IGNORED`（跳过 `node_modules`、`.git`、`target` 等依赖/构建目录）；
- 但 `watch()` 阶段直接调用 `watcher.watch(&root_path, RecursiveMode::Recursive)`（`crates/dae-core/src/fs/file_index/feeder.rs`）。在 Linux 上 `notify` 底层基于 `inotify`，`RecursiveMode::Recursive` 会为根目录下的**每一个子目录（包括被 `crawl` 跳过的 `.git`、`node_modules`、`target`）**单独注册一个 `inotify_add_watch`：
  - 注册整棵 `/home` 树时极易撞破 `/proc/sys/fs/inotify/max_user_watches` 上限并挤占用户 IDE 的 watch 配额；
  - 触发内核大量 `inotify_inode_mark` 内存占用，且编译/git 操作期间事件风暴仍会不断唤醒索引线程。

### 优化方案

1. **监听侧对齐忽略规则**：在 Linux 上改为手写递归挂载 `RecursiveMode::NonRecursive`，与 `crawl_overrides` 共享 `ALWAYS_IGNORED` 过滤列表（并在收到新目录创建事件时按同样规则增量挂载），避免为构建/VCS 目录创建成千上万个 `inotify` watch；
2. **探测并支持 `fanotify`**：在具备 `CAP_SYS_ADMIN` 或满足 Linux 5.9+ 非特权文件系统事件条件（`FAN_REPORT_DFID_NAME` + `FAN_MARK_FILESYSTEM` / mount mark）的环境下，以单个文件系统级监听替换成千上万个 `inotify` watch。

---

## 4. Linux 缩略图管线（`.thumbnailer` / `ffmpeg`）

### 现状

`crates/dae-core/src/fs/thumbnails/linux.rs` 存在三处纯 Linux 侧可消减开销：

1. **重复扫描 `$PATH`**：`producer_for()` 对每个视频/HEIC/AVIF/JXL 文件若未匹配 `.thumbnailer`，每次都调 `which("ffmpeg")` 遍历 `$PATH`；`expand_exec()` 对每次执行都重新 `resolve_program()`；
2. **20 ms 轮询子进程退出**：`wait_within()` 用 `child.try_wait()` + `std::thread::sleep(Duration::from_millis(20))` 等待外部 thumbnailer 完成，平均给每张缩略图平白增加 0–20 ms 尾延迟；
3. **缓存命中与落盘后的二次读取**：无论是已缓存命中的 PNG，还是刚写入 `staged` 并 `rename` 到 `$XDG_CACHE_HOME/thumbnails/` 的 PNG，都要在 Rust 侧 `std::fs::read` 全量读入 `Vec<u8>`、拷贝过 `cxx` 边界再由 `image_provider.cpp` 的 `QImage::fromData` 解码。

### 优化方案

1. `OnceLock` 一次性解析并缓存 `ffmpeg` 路径以及每个 `Thumbnailer` 的绝对可执行路径；
2. 用 Linux 5.3+ `pidfd_open` + `poll`（含超时参数）替代 20 ms sleep 轮询，子进程退出立即唤醒；
3. 若缓存路径已落盘且有效，直接把缓存文件路径传回 C++ 侧交给 `QImageReader(cached_path)`，省去 Rust 侧文件读取与跨 FFI 内存拷贝；同时可考虑对外部缩略图子进程做并发度上限（如信号量限制），防止快速滚动视频目录时瞬间大量 `fork+exec` 抢占界面线程 CPU。

---

## 5. 替换系统状态与挂载卷的 2 秒轮询

### 现状

`crates/dae-qt/src/system_watch.rs` 在非 Windows 平台启动了两条 2 秒常驻轮询线程：

1. **`start_volume_poll`**：每 2 秒调用一次 `dae_core::fs::sidebar::disk_signature()`（`crates/dae-core/src/fs/sidebar.rs`），内部执行：
   - `sysinfo::Disks::new_with_refreshed_list()`（读取 `/proc/mounts` 并对每个可见挂载点 `statvfs`）；
   - `udev_volume_labels()` 枚举整个 `/dev/disk/by-label` 目录，对每个链接调用 `fs::canonicalize` 并检查 `/sys/class/block/<dev>/slaves`。
2. **`start_accent_poll`**：每 2 秒调用一次 `crate::platform::accent()`（`crates/dae-qt/src/platform.rs`），每次**新建一条 `zbus::blocking::Connection::session()`**，完成 D-Bus 认证握手后发起一次 `org.freedesktop.portal.Settings.Read`。

### 优化方案

1. **挂载变更事件驱动**：Linux 内核直接支持对 `/proc/self/mountinfo`（或 `/proc/mounts`）使用 `poll()`/`epoll()` 监听 `POLLERR | POLLPRI`（挂载表发生变更时立刻可读/异常唤醒，空闲时 0% CPU 与 0 次 syscall）；也可使用 `NETLINK_KOBJECT_UEVENT` 监听块设备热插拔；
2. **强调色事件驱动**：复用到 `zbus` 的长连接，匹配并订阅 `org.freedesktop.portal.Settings::SettingChanged` 信号（`namespace == "org.freedesktop.appearance" && key == "accent-color"`），彻底消除每 2 秒一次的 D-Bus 建连与轮询。

---

## 6. 回收站列表直读

### 现状

Windows 端在 `crates/dae-core/src/fs/trash_view/recycle_bin.rs` 绕过外壳直接解析 `$Recycle.Bin` 的 `$I` 头，将 17,945 条回收站扫描从 32 s 降到 0.84 s。

而 Linux 端在 `crates/dae-core/src/fs/trash_view.rs` 仍通过 `trash::os_limited::list()` 枚举，并在 `TrashEntry::from_item` 中**逐条目调用 `trash::os_limited::metadata(item)`**。当返回 `TrashItemSize::Entries(_)`（即已删除对象是目录）时，代码直接将其丢弃并设 `size_bytes = None`。这意味着为了一项并不会展示的结果，可能触发对已删除大目录（如 `node_modules` 或构建目录）的额外遍历或多余 `stat`。

### 优化方案

参照 Windows `recycle_bin.rs` 的思路，按 freedesktop Trash 规范直接扫描 `$XDG_DATA_HOME/Trash/info/*.trashinfo` 及各挂载点顶层 `.Trash-$UID/info/*.trashinfo`：解析 `Path=` 与 `DeletionDate=` 后，仅对 `files/<name>` 执行一次 `symlink_metadata` 区分目录与文件大小（只对普通文件取 `len()`），完全避免对已删除目录做任何递归计数；恢复/彻底删除仍沿用 `trash` crate。

---

## 7. 标签索引分片与 xattr 系统调用

### 现状

`crates/dae-core/src/fs/tags.rs` 在 Linux 下存在两处性能与语义偏差：

1. **全系统单分片与探测缓存串扰**：`volume_key()` 在非 Windows 平台固定返回 `"/"`。这导致：
   - 本机所有分区（`/`、`/home`、外接移动硬盘、FUSE 挂载）的全部标签条目混写进**同一个 JSON 分片文件**，每次读写需整文件解析/序列化；
   - `STREAM_SUPPORT` 缓存以 `volume_key` 为键；若 `/` 支持 `user.dae.tags`，则外接 FAT32/exFAT 卷也会命中 `/` 的 `true` 缓存直至写入失败；一旦某个外接卷写入失败触发 `mark_stream_unsupported`，又会反过来把整个 `"/"`（包含支持 xattr 的 ext4/btrfs 分区）标记成不支持。
2. **`getxattr` 每次读取发 2 次系统调用**：`sys::get()` 先以 `null` 指针调用 `libc::getxattr` 查长度，分配 `Vec<u8>` 后再调第二次 `getxattr` 读数据。而标签载荷 `user.dae.tags` 通常仅为数十至数百字节的 JSON ID 数组。

### 优化方案

1. Linux 上按 `MetadataExt::dev()`（或挂载根路径）生成 `volume_key` 与 `STREAM_SUPPORT` 键，既保持分片文件体积可控，又隔离不同文件系统的 xattr 能力；
2. `sys::get()` 优先在栈上分配固定小缓冲区（如 `[u8; 512]`）直接调用一次 `getxattr` 读出；仅在返回 `ERANGE` 时才按需查询真实大小并堆分配，将 xattr 读取系统调用减半并消除常规路径堆分配。

---

## 8. 占用进程探测（`/proc`）与桌面搜索索引

### 现状

- **占用进程探测**（`crates/dae-core/src/fs/occupancy.rs`）：删除遇 `PermissionDenied` 或用户查看占用时，单线程串行遍历 `/proc` 下所有数字 PID 的 `/proc/<pid>/fd/*`，逐个 `readlink`。在多进程/重型浏览器与 IDE 共存的 Linux 桌面上，容易在大量无权限访问的系统/其他用户进程上产生大量无效 `EACCES` 系统调用；
- **系统搜索索引**（`crates/dae-core/src/fs/search_index.rs`）：探测到 `tracker3` 或 `baloosearch` 后，每次搜索都 `Command::new(...).output()` 启动完整 CLI 子进程并解析 stdout。

### 优化方案

1. `occupancy.rs` 先读取进程自身的 UID（或用 `stat` 跳过非当前用户的 `/proc/<pid>`），提前过滤掉必定 `EACCES` 的目录；对符合条件的进程采用并发（rayon）+ `openat`/`getdents64`/`readlinkat` 扫描；
2. `search_index.rs` 若检测到 `dae` 自建的 `file_index` 已覆盖搜索根，可评估是否跳过外部 CLI 子进程拉起；若保留 `tracker3`/Baloo 支持，可改为 D-Bus 接口调用或复用连接，避免每次搜索都付出 `fork+exec` 开销。

---

## 9. 大文件传输与页缓存行为

### 现状

`crates/dae-core/src/fs/local/operations.rs` 在无速限时走 `std::fs::copy`（在 Linux 上调用 `copy_file_range`），对 ≥16 MiB 文件统一用 `copy_file_with_progress` 起一个 50 ms 轮询线程监控目标大小；有限速或跨设备场景则走 256 KiB 用户态读写循环。

### 优化方案

1. **CoW 文件系统瞬时克隆路径**：在 Btrfs / XFS（reflink）等文件系统上，先尝试 `ioctl(dst_fd, FICLONE, src_fd)`，成功后无需创建轮询线程直接报告完成；
2. **`posix_fadvise` 保护桌面缓存**：大文件复制（尤其是有限速的 `copy_file_throttled` 或跨盘大文件移动）容易把数 GB 数据塞满内核 page cache，将资源管理器自身的目录项 dentry/inode 缓存挤出内存。对大文件源句柄设置 `POSIX_FADV_SEQUENTIAL`，复制完毕后对源/目标句柄调用 `POSIX_FADV_DONTNEED` 可避免缓存颠簸。

---

## 10. Qt Quick 显示层与 PGO / BOLT 工具链

### 现状

1. **全局开启 Alpha 缓冲**：`crates/dae-qt/cpp/window.h` 的 `dae_qt_enable_alpha()` 在所有平台上无条件调用 `QQuickWindow::setDefaultAlphaBuffer(true)`。但 Linux X11 本身无背景模糊（`dae_qt_blur_supported()` 为 `false`），Wayland 在关闭模糊或合成器不支持 `ext-background-effect-v1` 时也使用实色背景；强制 ARGB 表面会增加部分 X11/Wayland 合成器与驱动的透明混合及带宽成本；
2. **Linux 侧未做字体冷启动测量与预热**：`apps/dae/src/main.rs` 的 `warm_font_database` 与 `window.h` 的 CJK fallback 预热全放在 `#[cfg(windows)]` 下，Linux 下 Fontconfig + `Noto Sans CJK SC` 首次匹配与 Qt RHI（OpenGL vs Vulkan）初始化耗时尚未独立拆解测量；
3. **PGO + BOLT 覆盖面不完整**（`docs/pgo-bolt.md`）：
   - 当前 CI 训练脚本只加载固定语料目录，未覆盖自然序重排（`huge-natural`）、滚动、搜索与标签路径，导致 PGO 在重排路径上产生负优化（Windows 实测慢 3.5%）；
   - Linux 构建默认由 GCC 编译 `crates/dae-qt/cpp/` 与 QML AOT 生成的 C++ 单元，导致 C++ 侧未进入 LLVM PGO profile，仅有 Rust 侧参与 PGO。

### 优化方案

1. 仅在配置文件启用了模糊且运行环境支持 Wayland `ext-background-effect-v1` 时才开启 `setDefaultAlphaBuffer(true)`；
2. 在 Linux 真机用 `DAE_STARTUP_PERF=1` 拆解 `qgui-application` → `qml-loaded` → `first-frame`（对比 `QSG_RHI_BACKEND=opengl` 与 `vulkan`，以及 Fontconfig CJK 首次排版开销）；
3. Linux 发布构建尝试使用与 `rustc` 同 LLVM 主版本的 `CXX=clang++` 让 C++ 桥接与 QML AOT 代码共同进入 PGO + BOLT，并补全包含自然序重排、滚动与搜索的训练语料（见 `docs/pgo-bolt.md` §8）。
