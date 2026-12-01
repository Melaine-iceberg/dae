# Linux 平台专属性能优化机会清单（第 2 轮）

> **日期：2026-11-30 · 基线：`6cbdd7d` · 状态：P0–P3 已实施，P3 已实测归档**
> 本文基于当前 `main`（`6cbdd7d`，Qt Quick 壳 + `dae-core`）代码走查，梳理在第 1 轮清单清空与近期功能合入之后，**当前仍存在的 Linux 平台专属性能优化机会**。
> 与第 1 轮归档 [`linux-performance-opportunities.md`](linux-performance-opportunities.md)、[`linux-unmounted-volumes.md`](linux-unmounted-volumes.md)、[`completion-io.md`](completion-io.md)、[`gtk-stack-pinned-by-upstream.md`](gtk-stack-pinned-by-upstream.md) 及 [`pgo-bolt.md`](../pgo-bolt.md) 互补：所有第 1 轮已落地或已实测否决的方向不再重复建议；每一项均明确了「现状根因 / 改造方案 / 实测与验收门槛」。

## 0. 结论先行

### 0.1 已落地与已否决的基线

- **已落地（第 1 轮已清空）**：
  - 全局分配器 `mimalloc`（`apps/dae/src/main.rs`）；
  - Linux 目录列举采用 128 KiB `getdents64` + `statx(dirfd, ...)` 并在同一次 walk 判定悬空符号链接（`crates/dae-core/src/fs/local/linux_directory.rs`）；
  - freedesktop 图标索引 `IconIndex`、SVG 直接输出原始 RGBA 到 `QImage`、以及 512 共享 / 128 路径双 LRU 缓存（`crates/dae-core/src/fs/icons/linux.rs`、`crates/dae-qt/src/icons.rs`）；
  - `file_index` 监听改为忽略规则感知的非递归 `inotify` 树（`crates/dae-core/src/fs/file_index/feeder.rs`）；
  - `.thumbnailer` / `ffmpeg` 路径缓存、`pidfd_open` 等待与缓存 PNG 路径直传 `QImageReader`（`crates/dae-core/src/fs/thumbnails/linux.rs`、`crates/dae-qt/cpp/image_provider.cpp`）；
  - `poll(/proc/self/mountinfo)` 监听挂载变更、`zbus` 长连接订阅 portal 强调色信号（`crates/dae-qt/src/system_watch.rs`）；
  - 直接扫描 `.trashinfo` 列出 freedesktop 回收站（`crates/dae-core/src/fs/trash_view/freedesktop.rs`）；
  - 按最长挂载前缀对标签索引分片、512 字节栈缓冲区单次 `getxattr` 读取（`crates/dae-core/src/fs/tags.rs`）；
  - 并行 `openat`/`getdents64`/`readlinkat` 扫描 `/proc/<pid>/fd` 占用进程、在本地索引覆盖搜索根时跳过 `tracker3`/`baloosearch`（`crates/dae-core/src/fs/occupancy.rs`、`crates/dae-core/src/fs/search_index.rs`）；
  - 非限速且 ≥ 16 MiB 的大文件拷贝优先尝试 `ioctl(FICLONE)`，大文件复制补上 `POSIX_FADV_SEQUENTIAL` / `POSIX_FADV_DONTNEED`（`crates/dae-core/src/fs/local/operations.rs`）；
  - 按 Wayland `ext-background-effect-v1` 能力开启 Alpha 缓冲、QML AOT 预编译、自然序大目录 PGO 语料及 Linux Clang PGO + LLVM BOLT 管线（`crates/dae-qt/cpp/window.h`、`scripts/opt/`）。
- **已实测否决或受上游/权限约束（本轮不重复建议）**：
  - 将通用文件 I/O 整体替换为 `io_uring`（[`completion-io.md`](completion-io.md)）；
  - 在 Linux 上启用工作线程 Fontconfig / CJK 字体预热（Qt 字体缓存线程隔离，实测无收益，见 [`linux-qt-startup.md`](linux-qt-startup.md)）；
  - Linux Qt RHI 从默认 OpenGL 切换到 Vulkan（实测首帧更慢 +13.6%，见 [`linux-qt-startup.md`](linux-qt-startup.md)）；
  - 用非特权 `fanotify` 替代 `inotify` 整卷监听（`FAN_MARK_MOUNT`/`FAN_MARK_FILESYSTEM` 需要 `CAP_SYS_ADMIN`，见 [`linux-file-index-watch.md`](linux-file-index-watch.md)）；
  - 给 `git2::Repository::statuses` 传 `options.pathspec(..)`（`crates/dae-core/src/fs/git.rs` 注释记录该写法会破坏 `directory_untracked` 语义）。

### 0.2 本轮待优化项总览

| 优先级 | 模块 / 路径 | 现状瓶颈 | 优化方向 | 实测 / 验证门槛 |
|---:|---|---|---|---|
| **P0** | 启动关键路径：`apps/dae/src/main.rs`、`crates/dae-qt/src/{activation,default_manager,linux_desktop}.rs` | 首窗前在主线程同步派生多次 `xdg-mime`（shell 脚本），非打包启动每次整文件读取 3 张图标 | 延后至首帧后异步执行；改为进程内 `gio`/直读 `mimeapps.list`，图标按元数据/版本号校验 | `DAE_STARTUP_PERF=1` 下主线程首窗前 0 次外部进程派生 |
| **P0** | 卷枚举与设备监听：`crates/dae-core/src/fs/{sidebar,drives}.rs`、`crates/dae-qt/src/system_watch.rs` | 每次 `mountinfo` 唤醒调 `disk_signature()` 与 `SidebarModel::refresh()` 各派生 1 次 `lsblk`；`/dev/disk` 递归 `inotify` + 250 ms 睡眠；挂载操作扫 `PATH` 跑 `udisksctl` | `zbus` 直连 `org.freedesktop.UDisks2`（`ObjectManager` + 信号，或直读 sysfs/udev）；`volume_roots()` 脱离 `unmounted_volumes()` | 冷启动与 U 盘插拔 0 次 `lsblk`/`udisksctl` 派生，`/dev/disk` watch 归零 |
| **P0** | 桌面打开、终端与 Wayland 检测：`crates/dae-core/src/fs/service.rs`、`crates/dae-qt/src/platform.rs`、`crates/dae-qt/cpp/window.h` | `open_system_terminal()` 提前派生 `gsettings` + 最多 4 次 `kreadconfig`；`open_with_desktop_handler()` 同步等待 `gio open`；D-Bus 每次重建 `Connection::session()`；Wayland 探测 2 次同步 roundtrip | 终端探测短路求值与直读 `kdeglobals`；改用进程内 `gio::AppInfo::launch_default_for_uri`；复用单例 `zbus` session 连接 | 打开终端/文件 0 次额外探针子进程，打开/强调色路径 0 次重复 D-Bus 握手 |
| **P1** | 目录图标缓存与主题查表：`crates/dae-qt/src/icons.rs`、`crates/dae-core/src/fs/icons/linux.rs` | Linux `icon_names_for(path, true)` 忽略路径恒定返回通用文件夹名，却被路由进仅 128 槽的 `Path` LRU；`lookup()` 循环内重排 `directories_for` 并高频 `format!`/加锁；SVG 经 `gdk-pixbuf` 转非预乘拷贝 | Linux 下普通目录路由到 512 槽共享缓存；预缓存排序后的目录列表、考虑 `icon-theme.cache` 或免分配查询、直出预乘 RGBA 并减少对 `gdk-pixbuf` 依赖 | 万级子目录列表滚动时 `CacheClass::Path` miss 趋近于 0，单次 `lookup` 分配归零 |
| **P1** | 标签读取热路径：`crates/dae-core/src/fs/tags.rs`、`crates/dae-core/src/fs/security.rs` | `tags_for()` 每文件新分配 `"user.dae.tags"` `CString`；`getxattr` 未命中后每文件再多发 1 次 `file_identity` `stat` 并对分片做 O(N) 线性扫描；`security::posix::read_xattr` 仍发 2 次 `getxattr` | 属性名静态 `&CStr`、同一目录批处理或按挂载点不支持状态短路；分片建立 `file_id` 哈希索引与透传 `statx` 身份；`security.rs` 对齐 512B 栈首读 | 无标签大目录滚动时 0 次额外 `stat`/堆分配，重命名恢复复杂度降为 O(1) |
| **P1** | 缩略图失败缓存与短视频双启动：`crates/dae-core/src/fs/thumbnails/linux.rs`、`crates/dae-qt/cpp/image_provider.cpp` | `extract()` 先算 URI/MD5 并做最多 3 次 `stat`（含 2 个 `fail/`）才调 `producer_for()`；C++ 侧对 `<= 64 MiB` 非图像文件也先 `QImageReader` probe；短于 1s 视频连续派生 2 次 `ffmpeg` | 缓存路径未命中时先判定 `producer_for()` 与可解码类型；已知非 Qt 图像插件扩展直通系统缩略图；短视频避免二次冷启动 `ffmpeg` | 不支持格式 0 次 `fail/` `stat` 与 0 次 `QImageReader` 打开；短视频进程启动减半 |
| **P2** | `file_index` 初始建库双遍历：`crates/dae-core/src/fs/file_index/feeder.rs` | `watch_loop` 先用单线程 `WalkBuilder` 遍历整树挂 `inotify` watch，随后 `crawl` 用 `build_parallel()` 再全树遍历一遍 | 将 `inotify_add_watch` 合并进 `crawl` 的单次并行遍历 | 冷启动全盘/大树建库耗时与 dcache 访存次数下降 |
| **P2** | 批量遍历与递归操作未下沉 `dirfd`：`operations.rs`、`properties.rs`、`directory_size.rs`、`directory.rs`、`linux_directory.rs` | `delete_entry`、`count_entry_units`、`apply_properties_recursive`、`count_walkable_entries`、`stat_named_children` 与 `directory_size.rs` 仍构造 `PathBuf` + 全路径 `symlink_metadata`/`remove`/`chmod` | 统一复用 `openat` + `getdents64` (`d_type`) + `unlinkat` / `fstatat` / `fchmodat` / `fchownat` 与 `statx(dirfd)`；消除 `apply_properties_recursive` 双遍遍历与无谓 `btime`/同步标志 | 深层/宽目录（如构建产物目录）删除、计数、改权限与算大小吞吐基准对比 |
| **P2** | 大文件复制改 `copy_file_range(2)`：`crates/dae-core/src/fs/local/operations.rs` | `try_clone_file` 失败、`copy_file_with_progress` 与 `drop_file_cache` 最多开关同一对文件 3 次并起 50 ms `poller` 线程；`< 16 MiB` 不试 `FICLONE` | 保持单对 `src_fd`/`dst_fd`：先试 `FICLONE`（带 `(src_dev, dst_dev)` 否定缓存并适当下调阈值），回退时在同线程分块调 `copy_file_range(2)` 汇报进度，末尾直接 `posix_fadvise` | 大文件进度拷贝线程/系统调用开销对比，`poller` 线程与多余 `open`/`stat` 归零 |
| **P2** | 内容搜索 `mmap` 与哈希 `posix_fadvise`：`content_search.rs`、`hashing.rs` | `build_searcher()` 未配置 `MmapChoice`；`hash_file()` 顺序 `File::read` 未对大文件设 `POSIX_FADV_SEQUENTIAL` / `DONTNEED` | Linux 本地正则/全文搜索按安全条件启用 `MmapChoice`；大文件哈希接入 `posix_fadvise` 保护页缓存 | 全盘搜索吞吐与大 ISO/归档哈希后宿主页缓存回收实测 |
| **P3（已完成，见 §15）** | PGO/BOLT 链接器与实测闭环：`docs/pgo-bolt.md`、`scripts/opt/{lib,bolt,pgo}.mjs` | P3 前：`lto = "fat"` + `--emit-relocs` 未显式切换 `-fuse-ld=lld`；新版自然工作负载 PGO+BOLT 对比未归档 | 接入同 LLVM 版本的 `-fuse-ld=lld` 并固定 `clang++` 协同编译环境；补齐真实 A/B 数据 | 链接耗时与 `llvm-bolt -dyno-stats` / `DAE_STARTUP_PERF` A/B 实测 |

> **2026-12-01 更新：P0 三项已落地**，落地记录见文末 §12；**P1 三项同日落地**，见 §13；**P2 四项同日落地**，见 §14；**P3 同日落地并完成实测**，见 §15。

---

## 1. 启动关键路径的 `xdg-mime` 同步调用与桌面注册开销

### 现状

1. `apps/dae/src/main.rs` 在构建并显示窗口（`dae_qt::init()`、`show_placeholder()`）**之前**，直接在主线程同步调用 `dae_qt::activation::claim()`。
2. `crates/dae-qt/src/activation.rs` 的 `claim()` 同步触发两条桌面检查：
   - `crate::default_manager::refresh()`（`crates/dae-qt/src/default_manager.rs`）：检测到 `installed_entry().is_some()` 后调用 `query_default()`，同步派生 `xdg-mime query default inode/directory`，并可能继续派生 `xdg-mime default` 与 `update-desktop-database`；
   - `crate::linux_desktop::ensure_registered()`（`crates/dae-qt/src/linux_desktop.rs`）：`set_default_handler()` -> `current_handler()` **每次启动**都会同步派生 `xdg-mime query default <SCHEME>`；非打包运行路径下 `ensure_icons_installed()` 还会每次对 3 张 PNG 图标执行 `std::fs::read(&target)` 做整文件比对。
3. 在多数 Linux 发行版上，`xdg-mime` 本质上是 `/bin/sh` 脚本，内部会继续解析桌面环境并派生 `gio` / `kmimetypefinder` / `grep` / `sed` 等子进程，直接阻塞首窗绘制。

### 优化方案

1. 将“默认文件管理器自检”与“URI scheme / `.desktop` / 图标安装校对”全部延后到首帧之后异步执行（设置页状态按需刷新，URI scheme 注册与版本号/mtime 对比走后台线程）。
2. 移除常规启动路径对 `xdg-mime query` 子进程的依赖：直接用进程内已链接的 `gio` 查询（或只读解析 `~/.config/mimeapps.list` 与 `$XDG_DATA_HOME/applications/mimeinfo.cache`），将“检查是否已注册”控制在单次本地配置读取内完成。

### 实测与验收门槛

- 用 `DAE_STARTUP_PERF=1` 对比改造前后 `main` 到 `show_placeholder` / `first-frame` 耗时，确认主线程首帧前不再触发任何 `Command::new("xdg-mime")` 及整图标文件读取。

---

## 2. 侧边栏卷枚举与热插拔监控高频派生 `lsblk` 与递归监听 `/dev/disk`

### 现状

[`linux-unmounted-volumes.md`](linux-unmounted-volumes.md) 落地后，在保持“不加定时轮询”的前提下引入了重子进程与高噪音 watch 开销：

1. **每次挂载表唤醒至少派生两次 `lsblk`**：
   - `crates/dae-core/src/fs/sidebar.rs` 的 `list_disks_sync()` 在刷新 `sysinfo::Disks`、sysfs `removable` 探测与扫描 `/dev/disk/by-label` 后，都会调用 `unmounted_volumes()` 同步执行 `lsblk --json --bytes --output NAME,PATH,TYPE,FSTYPE,LABEL,SIZE,RM,MOUNTPOINT,PARTTYPE` 并反序列化 JSON；
   - `crates/dae-qt/src/system_watch.rs` 的 `start_mount_watch()` 每次被 `/proc/self/mountinfo` 唤醒时，调用 `disk_signature()` -> `list_disks_sync()`（第 1 次 `lsblk`），检测到变更再通知 UI 触发 `SidebarModel::refresh()` -> `list_disks_sync()`（第 2 次 `lsblk`）；
   - 仅需已挂载根路径的 `volume_roots()` 也直接复用了 `list_disks_sync()`，白白承担整套未挂卷与标签探测。
2. **递归监控 `/dev/disk` 与 250 ms 固定去抖**：
   - `start_device_watch()` 使用 `notify::RecursiveMode::Recursive` 递归监控 `/dev/disk` 下全部子目录（`by-id`、`by-label`、`by-partuuid`、`by-uuid` 等），并在回调中以 `!event.kind.is_access()` 过滤掉因自己读取 `/dev/disk/by-*` 引发的回环事件，随后睡眠 `250 ms`（`Duration::from_millis(250)`）合批。
3. **驱动器操作同步扫 `PATH` + `udisksctl`**：
   - `crates/dae-core/src/fs/drives.rs` 的 `mount_native()` / `unmount_native()` / `eject_native()` 每次调用都会执行 `which()` 扫描 `PATH` 并同步等待 `udisksctl` / `eject` / `gio` 退出。

### 优化方案

1. **复用进程内 `zbus` 直连系统总线 `org.freedesktop.UDisks2`**（这也正是 `linux-unmounted-volumes.md`「何时重新考虑」一节记录的最终目标形态）：
   - 通过 `ObjectManager.GetManagedObjects()` 一次拿全块设备、分区、标签、UUID、容量、可移除标记与当前挂载点，彻底消除 `lsblk` 子进程启动与 JSON 解析（同时也兼容无 `lsblk` 或沙箱环境）；
   - 通过 `udisks2` 的 `InterfacesAdded` / `InterfacesRemoved` / `PropertiesChanged` 信号替代对 `/dev/disk` 的递归 `inotify` 监听与 `250 ms` 阻塞式去抖等待（若暂保留内核事件路径，也可改用只订阅块设备事件的 netlink uevent，避免自访问回环）；
   - 将 `drives.rs` 的挂载/卸载/弹出改为直接调用 UDisks2 D-Bus 接口，消除 `which()` 扫 `PATH` 和 `udisksctl` 子进程。
2. 将 `volume_roots()` 从 `list_disks_sync()` 解耦，仅基于 `/proc/self/mounts` 或轻量系统盘列表构造挂载根路径；避免 `mountinfo` 回调与 `SidebarModel::refresh()` 在同一变化周期内重复生成整张卷表。

### 实测与验收门槛

- 验证冷启动、单次 U 盘插拔与单次手动挂载/卸载期间外部进程派生数为 0，对比刷新前后侧栏卷列表与挂载耗时变化；并确保与现有一致性单测（系统分区过滤、重复挂载合并）完全等价。

---

## 3. 打开终端、桌面打开与 Wayland 能力检测中的多余进程与同步往返

### 现状

1. **`open_system_terminal()` 无条件预扫桌面设置**（`crates/dae-core/src/fs/service.rs`）：函数一开头就把所有来源填入 `programs` 候选列表，导致即便 `$TERMINAL` 环境变量已设置或 `xdg-terminal-exec` 可直接成功启动，每次打开终端仍会预先同步执行 `gnome_default_terminal()`（派生 `gsettings`）和 `kde_default_terminal()`（遍历 `kreadconfig6` / `kreadconfig5` 与 `Terminal` / `TerminalApplication`，最多派生 **4 次**子进程）。
2. **`open_with_desktop_handler()` 同步阻塞等待 `gio open`**（`crates/dae-qt/src/platform.rs`）：通过 `Command::new("gio").args(["open", path]).output()` 等待子进程退出返回，才决定是否回退 `xdg-open`。
3. **每次临时建连 D-Bus**：`platform.rs` 的 `reveal_via_file_manager1()` 与 `platform_accent()` 每次调用都独立执行 `portal::Connection::session()`，未复用 `system_watch.rs` 的连接管理思路。
4. **Wayland 背景模糊同步双 roundtrip**（`crates/dae-qt/cpp/window.h`）：`wayland_background_effect()` 在 `alpha_buffer_needed()` 检查时顺序发出两次阻塞式 `wl_display_roundtrip_queue`（注册全局对象一次、取管理器支持状态一次）。

### 优化方案

1. 将 `open_system_terminal()` 改为按优先级**短路探测**：优先尝试 `$TERMINAL` 与 `xdg-terminal-exec`；只有在前序均未命中时再按需读取桌面配置，且 KDE 配置改由 Rust 直接轻量解析 `~/.config/kdeglobals` INI 文件替代派生 `kreadconfig6`/`kreadconfig5`。
2. `open_with_desktop_handler()` 改用已在仓库依赖图内的 `gio::AppInfo::launch_default_for_uri` 进程内派发，彻底取消 `gio open` 子进程往返。
3. 在 `dae-qt` 内提供全局共享的异步/同步 `zbus` session 连接复用。
4. Wayland `ext-background-effect-v1` 检查在未发现 `ext_background_effect_manager_v1` 全局接口时直接跳过第二次 `wl_display_roundtrip_queue`（或结合单次事件队列缓存结果）。

### 实测与验收门槛

- 在设置 `$TERMINAL` 或存在 `xdg-terminal-exec` 时触发“在此处打开终端”，外部探针进程数降为 0；打开文件路径不再同步等待 `gio open` 退出。

---

## 4. 目录图标在 Linux 上错走 128 槽每路径 LRU 与查找/光栅化残留开销

### 现状

1. **所有目录误入低容量每路径缓存**：
   - `crates/dae-qt/src/icons.rs` 的 `source_for_entry()` 在 `is_dir == true` 时跳过共享扩展名分支，回退生成 `"image://fileicon/path/{}?dir=1&size=36&v={}"`，命中只有 **`128` 槽位**的 `CacheClass::Path` LRU（设计初衷是为了兼容 Windows/macOS 支持单文件夹自定义图标，见 `crates/dae-core/src/fs/icons.rs` 注释）。
   - 然而在 Linux 后端（`crates/dae-core/src/fs/icons/linux.rs`），`icon_names_for(path, true)` **完全忽略 `path`**，恒定返回 `["folder", "inode-directory", "text-x-generic", "unknown"]`。结果是大目录下只要连续滚过百余个子文件夹，就不断把 `CacheClass::Path` 挤满失效，迫使前端对相同外观的文件夹持续发起跨 FFI 图片请求。
2. **主题查表内部仍有不必要分配与重排序**：
   - `lookup()`（`icons/linux.rs`）在 `names × theme_chain × data_roots` 循环内部每次调用 `theme.directories_for(contexts, size)`，都会重新过滤并 `sort_by_key` 一次切片；
   - 每次后缀探测都堆分配 `format!("{name}.{extension}")`，并逐目录对 `IconIndex::directories` 上互斥锁。
3. **SVG 光栅化仍有额外拷贝与 `gdk-pixbuf` 绑定**：
   - `rasterize_svg()` 仍依赖 `gdk_pixbuf::Pixbuf::from_file_at_size` 输出非预乘 `Format_RGBA8888`，经 FFI 再由 `crates/dae-qt/cpp/icon_image.h` 调用 `borrowed.copy()` 构造 `QImage`，Qt 场景图随后仍需在渲染/上传时处理非预乘转换；且项目仍为此强绑定 `gtk-stack-pinned-by-upstream.md` 所记录的老版本 GTK/GLib crate 链。

### 优化方案

1. 在 `#[cfg(target_os = "linux")]` 下，`source_for_entry()` 对普通目录直接返回共享型文件夹 URL（进入 `512` 槽 `CacheClass::Shared`，整会话所有同尺寸目录共享同一张 `QImage`）；若后续实现 freedesktop `.directory` 自定义图标解析，再按是否读到自定义 `Icon=` 决定是否回落到每路径 URL。
2. 将 `theme.directories_for(contexts, size)` 的排序结果按 `(theme, contexts, size)` 预缓存；用无堆分配文件名比对或一次性扁平哈希映射替代内部 `format!` 与逐目录加锁，必要时可叠加读取 `/usr/share/icons/<theme>/icon-theme.cache` 实现 O(1) 冷启动负缓存过滤。
3. 评估在 Qt 壳或 Rust 侧用轻量 SVG 光栅化（直接输出 `Format_RGBA8888_Premultiplied` 或直接走 `QtSvg`），视兼容性决定是否剥离 `gdk-pixbuf` 运行时依赖。

### 实测与验收门槛

- 对包含上千子目录的目录执行连续滚动，核对 `CacheClass::Path` 不再因目录项增加而淘汰；复用已有 `linux-icon-pipeline` 基准测 `lookup` 热路径延迟与分配次数变化。

---

## 5. 标签读取热路径的重复堆分配、`stat` 与 O(N) 重命名扫表

### 现状

虽然第 1 轮已将 `tags.rs` 改为挂载前缀分片和 512 字节栈首读，但滚动列表批量调用 `tags_for(&paths)`（`crates/dae-qt/src/model.rs` -> `crates/dae-core/src/fs/tags.rs`）在绝大多数文件都无标签时仍有多重额外开销：

1. **每次 `read_stream` 重复构造两个 `CString`**：`sys::name()` 每次调用都在堆上分配一个新的 `"user.dae.tags"` `CString`，且同一批次路径各自独立分配 `path_cstring`；遇到不支持扩展属性（返回 `EOPNOTSUPP`）的卷后，也未在本次或跨批读取路径上先按 `STREAM_SUPPORT` 短路拦截无效 `getxattr`。
2. **无标签文件必然多发一次 `stat` 并线性扫分片**：`read_stream(path)` 返回空或不存在后，`tags_for()` 紧接着对每个文件调用 `file_identity(path)`（额外发一次 `fs::metadata` `statx` 系统调用），随后对分片内所有已打标条目执行 `shard.entries.iter().find(...)` **O(N) 线性扫描**来排查外部改名。
3. **同类热点未同步升级**：`crates/dae-core/src/fs/security.rs` 中的 `posix::read_xattr` 目前仍沿用“先传 `null, 0` 查长度、再读正文”的双次 `libc::getxattr` 系统调用，未复用 `tags.rs` 的 512B 栈首读模式。

### 优化方案

1. 将 `"user.dae.tags\0"` 静态化为 `&'static CStr`，去掉每文件堆分配；同一批 `tags_for` 若共享父目录，可用 `openat` + 复用的栈缓冲区/相对名称通过 `fgetxattr`（或路径复用缓冲）避免重复路径解析。
2. `tags_for()` 在读取前参考已知卷的 `STREAM_SUPPORT` 状态（不支持则跳过 `getxattr`）；当整个分片没有非空条目，或已提前从 `linux_directory.rs` 拿到 `(dev, ino)` 时，免除多余 `file_identity` `stat`；分片内存表示按 `file_id -> index` 建立二级哈希索引，把外部重命名查表从 O(N) 降至 O(1)。
3. 将 `security.rs` 的 `posix::read_xattr` 同步改为 512B 栈首读方案。

### 实测与验收门槛

- 对“目录含大量无标签文件 + 分片含数千条已标记录”的场景做 microbench，对比 `tags_for(&paths)` 的系统调用计数、CPU 时间与堆分配次数。

---

## 6. 缩略图失败路径多余 `stat`、C++ 无效探测与短视频 `ffmpeg` 双次启动

### 现状

1. **`extract()` 在确认支持类型前先做 MD5 与最多 3 次 `stat`**：`crates/dae-core/src/fs/thumbnails/linux.rs` 的 `extract()` 一进入就计算 `file_uri_for(path)` + MD5 摘要，并检查共享缩略图缓存及自身和 GNOME 两个 `fail/` 路径，之后才调用 `producer_for(path)` 查询 MIME 类型和本地是否装有对应 `.thumbnailer` 或 `ffmpeg`。若机器未装对应缩略图器，前面的 URI 构造、MD5 计算与 `fail/` `stat` 全部浪费。
2. **非 Qt 原生图像格式仍先走一次 `QImageReader` probe**：`crates/dae-qt/cpp/image_provider.cpp` 的 `ThumbnailImageProvider::requestImage()` 对所有 `<= 64 MiB`（`kMaxSourceBytes`）本地文件都先用 `QImageReader(path)` 尝试打开读头，失败后才走 `dae_qt_render_system_thumbnail`。这意味着视频、PDF 等也会额外付一次 Qt 插件探测开销。
3. **短视频 `ffmpeg` 二次冷启动**：当走 `Producer::Ffmpeg` 回退路径时，`extract()` 先以 `seek = FFMPEG_SEEK_SECONDS`（1 秒）派生 `ffmpeg`；若视频不足 1 秒导致无帧输出，再以 `seek = 0` **第二次**冷启动 `ffmpeg` 进程。

### 优化方案

1. 先按共享 PNG 路径尝试命中系统已写入的桌面缓存（或把轻量路径/扩展预判断前置）；若本机无任何可用 `producer_for(path)`，在需要写失败记录前直接短路退出，跳过 `fail/` 目录查询。
2. 在 C++ `ThumbnailImageProvider` 中对明确不由 Qt 图片插件处理的类型（如常见视频、PDF 等）直接跳过 `QImageReader` 原文件打开探测，直通系统缩略图管线。
3. 对 `ffmpeg` 回退通道改进参数/方案（例如单次调用完成或优先接入内嵌/轻量缩略图库），避免 1 秒以内短视频双次 `fork+exec` 拉起 `ffmpeg`。

### 实测与验收门槛

- 对比无对应 `.thumbnailer`/未知格式文件触发缩略图检查时的 `stat` 次数与延迟，以及 `< 1s` 短视频生成首帧的总进程派生数。

---

## 7. `file_index` 在 Linux 初始化根树时执行“双次遍历”

### 现状

`crates/dae-core/src/fs/file_index/feeder.rs` 在 `watch_loop` 初始化根目录时存在明确的双重遍历：

1. 先调用 `arm(root_path)` -> `WatchBackend::arm` -> `LinuxWatchTree::mount`，通过 `directories_to_watch()` 用**单线程** `WalkBuilder::new(target).build()` 走完整棵根目录树以收集非忽略目录并逐一注册 `inotify_add_watch`；
2. 紧接着下一行调用 `crawl(store, root)` 用 `WalkBuilder::build_parallel()` **把同一棵目录树再次完整遍历一遍**填充文件名索引。

在大型代码仓库或整个用户家目录下，启动建库初期相当于把所有目录元数据走两遍，其中第一遍还是单线程串行遍历。

### 优化方案

- 将初始建库与加 `inotify` watch 合并为**单次并行遍历**：在 `crawl` 访问目录节点时（先加 watch 后读取该目录内子项以保持并发事件不遗漏，再汇总给 watch 状态机去重记录）一并完成目录收集与注册，去掉单独的单线程 `directories_to_watch()` 全树前置扫描。

### 实测与验收门槛

- 对比大根目录（如全源码/家目录）冷建索引时间，并确保并发加 watch 与目录变更增量捕获的单测无事件丢失回归。

---

## 8. 其余递归操作、目录大小计算与增量刷新未下沉 `dirfd` 系统调用

### 现状

主列举已经用上 128 KiB `getdents64` + `statx(dirfd)`，但其余重度遍历路径仍停留在 `std::fs` + `PathBuf` 字符串拼接：

1. **递归删除与单元计数**（`crates/dae-core/src/fs/local/operations.rs`）：`count_entry_units()` 与 `delete_entry()` 借助 `read_child_paths()` 为每个子项构造完整 `PathBuf`，随后逐项调 `fs::symlink_metadata` 并按全路径 `remove_file`/`remove_dir`。
2. **递归修改权限与属主**（`crates/dae-core/src/fs/local/properties.rs`）：`count_walkable_entries()` + `apply_properties_recursive()` 用 `fs::read_dir` 走完树**两遍**，每次通过完整路径调用 `symlink_metadata`、`set_permissions`、`chown`。
3. **目录大小计算**（`crates/dae-core/src/fs/directory_size.rs`）：依赖 `ignore::WalkBuilder`，按子目录拆分线程，面对包含海量文件的单层宽目录基本退化成单线程，且仍走 `DirEntry` / `PathBuf` 拼接与 `metadata()`。
4. **增量变更刷新与主列举余留细节**：
   - `crates/dae-core/src/fs/local/directory.rs` 的 `stat_named_children()` 仍使用 `directory.join(name)` + `fs::symlink_metadata` 且填 `broken_link: None`（迫使 Qt `StoredRow::from_entry` 对符号链接再按全路径调一次 `fs::metadata`）；
   - `crates/dae-core/src/fs/local/linux_directory.rs` 每次 `take_rows` 均新建 `Vec<(usize, usize)>`，且无论列举用途固定带 `AT_STATX_SYNC_AS_STAT | STATX_BTIME`。

### 优化方案

1. 为 Linux 实现基于 `openat` + `getdents64`（直接使用 `d_type`，仅在 `DT_UNKNOWN` 时回落 `statx`）的专用递归删除/计数/改权限通路：
   - 删除目录树时，`DT_REG` / `DT_LNK` 无需 `stat` 直接 `unlinkat(dirfd, name, 0)`，仅 `DT_DIR` 递归并在子项清空后 `unlinkat(dirfd, name, AT_REMOVEDIR)`；
   - 改权限/属主合并“遍历与修改”，在同一个 `dirfd` walk 内使用 `fstatat` / `fchmodat` / `fchownat`（含 `AT_SYMLINK_NOFOLLOW`）；
   - 将 `stat_named_children()` 改为与主列举一致的 `dirfd` + `statx` 批量填充。
2. 用轻量 `getdents64` + 分批多线程 `statx(dirfd)` 改善 `directory_size.rs` 在单层超宽目录上的扩展性，并复查不需要创建时间或可接受缓存同步时的 `statx` 掩码/标志。

### 实测与验收门槛

- 对含万级小文件深层树（如典型构建依赖树）和单层宽目录分别测删除、计数、改权限与算大小耗时，以及 `strace -c` 系统调用分布对比。

---

## 9. 大文件复制改用单对 fd + `copy_file_range(2)`，取消 50 ms 轮询线程与冗余开关句柄

### 现状

在 `crates/dae-core/src/fs/local/operations.rs` 中，普通无速限的大文件（`>= 16 MiB`）复制目前存在多段割裂：

1. `copy_entry()` 先调 `try_clone_file` 打开源和目标文件、试 `ioctl(FICLONE)`；在非 CoW 挂载点上失败并**关闭句柄**；
2. 紧接着 `copy_file_with_progress()` 再 `stat` 一次源、创建截断目标并关闭、**单独启动一个 50 ms 周期 `fs::metadata(destination)` 轮询线程 `poller`**，里面跑 `std::fs::copy`（再次打开双方 fd）；
3. 拷贝完成后 `drop_file_cache()` 又**第 3 次分别打开**源与目标文件发 `POSIX_FADV_DONTNEED`；
4. 此外，`< 16 MiB` 文件跳过 `FICLONE` 尝试，同卷海量中等大小文件无法受益于 reflink，且同一挂载点不支持 `FICLONE` 时没有缓存否定结果，批量大文件仍逐个发无效 `ioctl`。

### 优化方案

1. 改写为**单对持久化 `src_fd` / `dst_fd` 流水线**：
   - 先试 `FICLONE`（可对已支持判断缓存 `(src_dev, dst_dev)` 结果，未命中不支持缓存时放宽文件尺寸阈值让中小文件也可瞬间克隆）；
   - 需要实体拷贝时，保持手中打开的 `src_fd` 与 `dst_fd` 不关闭，直接在同线程以合理块大小循环调用 Linux `copy_file_range(2)`，每推进一块直接触发 `progress.advance_by(...)`——既保留内核/服务端零拷贝语义，又彻底淘汰 50 ms `poller` 线程与重复 `open`/`create`/`stat`；
   - 循环结束后直接对仍持有的大文件 fd 调用 `posix_fadvise(..., POSIX_FADV_DONTNEED)`。

### 实测与验收门槛

- 在 ext4（非 reflink）与 btrfs（reflink 与跨设备）上实测大文件及千个中文件拷贝耗时、`openat`/`statx` 调用总数与进度条刷新平滑度。

---

## 10. 内容搜索 `mmap` 与文件哈希 `posix_fadvise` 页缓存保护

### 现状

1. `crates/dae-core/src/fs/local/content_search.rs` 的 `build_searcher()` 构造 `grep_searcher::SearcherBuilder` 时未配置 `MmapChoice`，默认采用 `read()` 将文件内容逐块复制到用户态缓冲区进行正则扫描。
2. `crates/dae-core/src/fs/hashing.rs` 的 `hash_file()` 按 `HASH_CHUNK_SIZE` 顺序 `File::read` 计算 MD5 / SHA1 / SHA256，大文件检验时未设置 `POSIX_FADV_SEQUENTIAL` 与读取后的 `POSIX_FADV_DONTNEED`，会造成与修复前大文件拷贝类似的内核页缓存冲刷问题。

### 优化方案

1. 在 Linux 本地常规文件内容搜索上安全启用 `MmapChoice`（配合底层大小门槛与信号/截断边界保护）减少一次内核到用户态数据拷贝；
2. 为 `hash_file()` 超过大文件门槛的打开句柄加注 `POSIX_FADV_SEQUENTIAL` 与完成后 `POSIX_FADV_DONTNEED`。

### 实测与验收门槛

- 对比大型源码目录内容检索耗时与 GB 级镜像哈希前后宿主空闲内存 / page cache 指标变化。

---

## 11. PGO / BOLT 链接器切换 `lld` 与自然负载 A/B 实测闭环

### 现状

- 在 P3 落地前，[`pgo-bolt.md`](../pgo-bolt.md) 与 `scripts/opt/lib.mjs` 在开启 `lto = "fat"` 与 `-Wl,--emit-relocs` 时尚未显式启用 `-fuse-ld=lld`（`pgo-bolt.md` 当时备注：如果 `llvm-bolt` 报错找不到重定位目标需要改用 `lld`）；
- `crates/dae-qt/build.rs` 与 `profiledCxxEnv()` 依赖与 `rustc` 主版本一致的 `clang`/`clang++`，未匹配时 C++ 桥接与 QML AOT 代码会静默退回非插桩编译。

### 优化方案

- 在 Linux 构建/发布脚本中评估并启用与 `rustc` / `llvm-bolt` 同 LLVM 系列的 `-fuse-ld=lld`，提升 `lto = "fat"` + `--emit-relocs` 链接速度与 BOLT 重定位稳定性；按 [`pgo-bolt.md`](../pgo-bolt.md) 补齐更新训练语料后的基线 vs PGO vs PGO+BOLT 实测报告。

### 实测与验收门槛

- 记录 `--bolt` 构建链接耗时、`-dyno-stats` 指标以及 `DAE_STARTUP_PERF=1` 在同机上的 A/B 对比。

> **2026-12-01 落地：** `scripts/opt/lib.mjs` 新增 `lldLinker()` / `lldLinkFlags()`：
> `--bolt` 构建先检查 PATH 上 `ld.lld` 与 rustc 同为 LLVM 主版本，再追加
> `-C link-arg=-fuse-ld=lld`；不匹配时警告并回退。`profiledCxxEnv()` 改为按
> `clang++-<major>`、`clang++`、`/usr/lib/llvm-<major>/bin/clang++` 的顺序选择匹配编译器；
> `pgo.mjs status` 打印这两个决定，`release.yml`/`perf-check.yml` 安装 `clang` 与 `lld`。
> 实测发现 `qt-build-utils` 本来就会自动选 lld，因此这项改动实际是版本护栏与显式化，
> 而不是新的默认链接器。同机 bfd→lld 的 `--bolt` 重链接 136.6 s → 117.2 s（−14.2%）；
> BOLT 在训练负载上动态指令 −1.4%、分支 −6.6%；启动与 2,600 行重排无可测收益。
> 数据见 [`docs/pgo-bolt.md`](../pgo-bolt.md) §9 与本文 §15。

---

## 12. P0 落地记录（2026-12-01）

### 12.1 启动关键路径

- `activation::claim()` 只保留单实例判定、`dae://` 注册（Windows）与 macOS 菜单；
  `default_manager::refresh()`、`linux_desktop::ensure_registered()` 与
  `jump_list::refresh()` 移入新的 `activation::after_first_frame()`，由 C++
  首帧钩子经 `dae_qt_after_first_frame`（`crates/dae-qt/cpp/window.h` →
  `crates/dae-qt/src/window.rs` 的 `extern "C"` 符号）在后台上触发。
- `xdg-mime query default` 退出常规路径：`linux_desktop::default_handler(mime)` 按
  MIME Applications 规范直接读取 `$XDG_CONFIG_HOME/<desktop>-mimeapps.list`、
  `mimeapps.list`、`$XDG_DATA_HOME/applications/…` 与 `$XDG_DATA_DIRS/…`，取
  `[Default Applications]` 的首个 id；`default_manager::linux::query_default()` 与
  `linux_desktop::current_handler()` 共用它。
- `install_icons_in()` 用文件长度（图标随二进制发布，升级即变）代替整文件 `read`
  比较；`gtk-update-icon-cache` 只在真的写入后调用，且在首帧后的 worker 上。

验证：`QT_QPA_PLATFORM=offscreen DAE_STARTUP_PERF=1 strace -f -tt -e trace=execve,execveat`。
桌面注册已由前一次启动补全后，从进程启动到 `first-frame` 标记之间 `execve` 次数为
**0**，整个 8–12 秒跟踪窗口内也只有最初那一次 `execve("./target/debug/dae")`。
作为对照，改动前同一跟踪在首帧后出现 `update-desktop-database` 两个实例与
`xdg-mime`（其内部再派生 `dbus-send`/`xprop`/`grep`/`awk`/`mv`）——这些现在要么
不再需要，要么在首帧后的 `dae-desktop` worker 上执行。

### 12.2 卷枚举与设备监听

- 新增 `dae-core/src/fs/udisks.rs`：进程级系统总线连接，`GetManagedObjects`
  一次取回 Block / Filesystem / Partition / Drive 属性，`Mount` / `Unmount` /
  `Drive.Eject` 直接调用 UDisks2 方法。`fs::sidebar::unmounted_volumes()` 与
  `fs::drives` 的 Linux 动作改用它；`lsblk --json` 解析与 `udisksctl` 派生删除。
- `system_watch::start_device_watch()` 改为订阅 `org.freedesktop.UDisks2` 的
  `ObjectManager.InterfacesAdded/Removed`；递归 `/dev/disk` inotify watch、
  access 事件过滤与 250 ms 睡眠合批删除（信号仍做 250 ms 合批）。
- 挂载轮询改用新的 `sidebar::mount_signature()`（仅 `/proc/self/mounts` 的
  设备 / 挂载点 / 文件系统三元组）；`SidebarModel::refresh()` 仍是唯一构建整张
  卷表的地方，不再为“是否变化”多建一次。
- `volume_roots()` 不再经过 `list_disks_sync()`：Linux 直接读挂载表，只保留
  `/dev/…` 支撑的可见文件系统，并按设备折叠到最浅挂载点（btrfs 子卷不再重复）。

验证：真实机器上 `list_disks_sync()` 输出 `/`、`/boot` 与未挂载的
`/dev/nvme0n1p3`（ntfs），`volume_roots()` 为 `["/", "/boot"]`；
EFI / MSR / 恢复分区、LUKS、loop 与已挂载卷的过滤由单测覆盖。
`strace -f -e trace=execve` 的启动跟踪里已没有 `lsblk`/`udisksctl`；代码中也不再
存在这两个名字的派生点。侧栏查询与设备信号订阅共用
`dae_core::fs::udisks::system_connection()`，整个启动只有一次系统总线连接。

### 12.3 打开终端、桌面打开与 D-Bus / Wayland 探测

- `open_system_terminal()` 先试 `$TERMINAL`、再试 `xdg-terminal-exec`，两者成功即
  返回；GNOME 的 `gsettings` 只在这之后才派生。KDE 改为直接解析
  `$XDG_CONFIG_HOME/kdeglobals`（`[General] TerminalApplication` 优先于
  `Terminal`），不再调用 `kreadconfig6/5`。验证：`TERMINAL=/bin/true` 时
  `strace` 只看到 `/bin/true` 本身，`gsettings`/`kreadconfig6` 派生数为 0。
- `open_with_desktop_handler()` 在 Linux 走 `gio::AppInfo::launch_default_for_uri`
  （`dae_core::fs::open_with::launch_default`），不再 `gio open` 并等待其退出；
  `xdg-open` 仅作兜底。
- `platform::portal::session()` 提供进程级会话总线连接：启动强调色读取、首帧后的
  `FileManager1` 揭示、强调色信号 watcher 共用一次握手；连接失效时
  `forget()` 后重拨。启动跟踪（`strace -f -e trace=connect`）中会话总线
  `connect` 恰好 **1** 次，系统总线也由 udisks 侧共用为 1 次。
- 打开文件不再派生 `gio`：用临时 `XDG_DATA_HOME` 里的探针 `.desktop` 验证，
  glib 自己执行 `/usr/lib/gio-launch-desktop` 并直接拉起 `Exec=`，跟踪中没有
  `gio open` 也没有 `xdg-open`。
- Wayland `ext-background-effect-v1` 探测在绑定到 manager 后直接按“支持 blur”
  继续，删掉第二次阻塞 `wl_display_roundtrip_queue`；capability 事件仍由常驻
  监听器在 Qt 自己的 dispatch 中纠正。

## 13. P1 落地记录（2026-12-01）

### 13.1 目录图标缓存与主题查表

- **普通目录改走共享缓存**：`crates/dae-qt/src/icons.rs` 的 `source_for()` /
  `source_for_entry()` 在 Linux 上对 `is_dir` 直接返回
  `image://fileicon/folder?size=…`，不再为每个目录生成 `path/` URL。该 URL 由新的
  `dae_qt_render_folder_icon()`（`cxx` 桥）落到
  `dae_core::fs::icons::folder_decoded()`，命中 `CacheClass::Shared` 的 512 槽预算；
  `source_for_entry()` 连 `full_path()` / `version()` 闭包都不再调用。Linux 的
  `icon_names_for(path, true)` 本来就不看路径，所以行为等价；日后若解析 `.directory`
  的 `Icon=`，再在读到自定义图标时回退到 `path/` URL。
- **主题目录排序按 `(contexts, size)` 缓存**：`Theme` 新增
  `ordered: Mutex<Vec<OrderedDirectories>>`，缓存的是目录下标
  `Arc<Vec<u32>>` 而不是每次 `filter` + `sort` + 分配两个 `Vec`；上下文列表精确比较，
  不引入哈希碰撞可能。`lookup()` 对每个 `(theme, root)` 只进一次
  `IconIndex` 锁，由 `IconIndex::find()` 在锁内按已排序目录查找
  `name.svg` / `name.png`；候选文件名在 256 字节栈缓冲里拼装，只有超长名称才
  `format!`。因此一次 miss 搜索不再为每个候选名分配字符串、也不再逐候选加锁。
  `icon-theme.cache` 没有接入：现有目录清单已经让名字存在性成为 O(1)，再解析一份
  上游二进制格式只会多一处需要跟随的变化。
- **SVG 直出预乘 RGBA**：`rasterize_svg()` 在从 gdk-pixbuf 复制像素时完成
  `RGB *= A`，`BitmapLayout` 新增 `premultiplied`，`cpp/icon_image.h` 据此用
  `QImage::Format_RGBA8888_Premultiplied` 接管，Qt 场景图上传时不再做逐像素转换。
  `gdk-pixbuf` 依赖保留：QtSvg 需要 Qt 侧的插件/线程约束，而这条光栅化路径在
  `dae-core` 的渲染线程上、不能回主线程；预乘输出已经消掉了原先的额外拷贝与上传转换。
- **实测**（`cargo test -p dae-core --lib --release -- --ignored --nocapture
  reports_icon_lookup_and_rasterization_costs`，同一台 Ryzen 9 7940H / Adwaita +
  hicolor，中位 15 次）：

| 行 | 第 1 轮后 | P1 后 |
|---|---:|---:|
| miss 搜索（走完主题/根/目录） | 0.040 ms | **0.022 ms** |
| `folder` 首次共享目录图标 | — | 1.501 ms |
| `folder` 热查找 + 原始像素 | — | **0.842 ms** |
| `pdf` 命中（编码 PNG） | 1.129 ms | 1.035 ms |
| `pdf` 命中（原始像素） | 0.864 ms | 0.772 ms（含预乘 pass） |
| `rs` 命中（通用 SVG） | 1.258 ms | 1.111 ms |

  目录项的缓存收益落在前端：万级子目录滚动时所有普通目录共享
  `image://fileicon/folder` 一个键，`CacheClass::Path` 不再被相同位图挤满；
  只有快捷方式/可执行文件等真正按路径取图的少数行继续使用 128 槽预算。

### 13.2 标签读取热路径

- **属性名静态化**：`sys::name()` 从每次 `CString::new("user.dae.tags")` 改为
  `&'static CStr`（Linux `c"user.dae.tags"`、macOS `c"com.dae.tags"`），读写
  共用，不再有每文件一次的名字分配。
- **批量上下文缓存**：`TagStore::tags_for()` 按父目录缓存
  `(shard 路径, stream 是否可用)`；卷键、挂载前缀扫描与 `STREAM_SUPPORT` 查询
  从每文件一次降为每个目录一次。Unix 读取用新的 `sys::PathBuffer` 复用同一块
  NUL 结尾缓冲区，`getxattr` 路径不再每文件一个 `CString`。
- **空分片短路与借用键**：`index_key_ref()` 在大小写敏感平台上返回
  `Cow::Borrowed`，不再每文件 `path.to_owned()`；分片为空时直接跳过键构造、
  `stat` 与身份表。只有分片里确有 `file_id` 时才会在首个未索引路径上构建
  `file_id -> key` 的哈希表，未命中仍是一次 `getxattr`，但没有额外
  `file_identity` `stat`。外部重命名恢复从线性扫全部条目改为 O(1) 查表。
- **POSIX ACL 对齐栈首读**：`security::posix::read_xattr()` 先读 512 字节栈缓冲，
  只有 `ERANGE` 才走长度查询 + 堆缓冲；单个 ACL 读取从两次 `getxattr` 降为一次。
- **实测**（`reports_untagged_batch_cost`，1024 个无标签文件、空分片）：

   native release 中位 **1.019 µs/file**（1.043 ms/batch）。同一测试在
   `strace -f -c -e trace=newfstatat,statx,stat,lstat,getxattr` 下：
   10 轮共 **10,240 次 `getxattr`**（每文件每轮一次，全部 `ENODATA`），而
   `statx` + `newfstatat` 合计只有 **52 次**——包括 1024 个 fixture 文件的创建；
   即批次读取没有新增每文件 `stat`。

### 13.3 缩略图失败路径与短视频单次 `ffmpeg`

- **先判断生产者，再碰失败目录**：`extract()` 仍先尝试共享缓存命中；随后
  `producer_for(path)?`，只有确定本机有 producer 才检查两条 `fail/` 路径。没有
  对应 `.thumbnailer` / `ffmpeg` 的格式从“1 次缓存 stat + 2 次失败 stat”降为
  1 次缓存 stat、0 次失败 stat。
- **C++ 侧跳过无效的 Qt 图像探测**：`image_provider.cpp` 新增
  `qtImageReaderClaims()`，用 `QImageReader::supportedImageFormats()` 的缓存集合
  判断后缀；视频、PDF 等不在 Qt 插件集合里的文件不再打开 `QImageReader`，直接进入
  系统缩略图管线。空后缀仍探测，避免误伤无扩展名图片。
- **短视频只起一次 `ffmpeg`**：`ffmpeg_command()` 现在在同一个进程里给同一输入建两个
  输出：`-ss 1`（避开黑场开场）与从头（短视频回退）。`run_and_collect()` 依次检查
  两个 staged 文件，取第一个 PNG 签名有效的帧，另一个删除。实测 0.4 s WebM 在
  `-ss 1` 下没有输出、第二个输出成功且进程退出码为 0；5 s MP4 两个输出都成功。
  原先“失败后再冷启动一次”的第二次 `fork+exec` 删除。
- **实测**：上述行为用真实 `ffmpeg` 命令验证；Rust 单测覆盖 argv 形状、两个 staged
  路径与失败路径，Qt 侧未改变公开接口。

### 13.4 验证

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib fs::icons::linux::tests` | 21 passed / 1 ignored |
| `cargo test -p dae-core --lib fs::tags::tests` | 21 passed / 3 ignored |
| `cargo test -p dae-core --lib fs::thumbnails::linux::tests` | 20 passed / 2 ignored |
| `cargo test -p dae-core --lib fs::security::linux_tests` | 1 passed |
| `cargo test -p dae-qt --lib icons::tests` | 10 passed |
| `cargo check -p dae-qt --all-targets` | 通过（含 C++ 桥与 `icon_image.h`） |
| `reports_icon_lookup_and_rasterization_costs` | 见 §13.1 |
| `reports_untagged_batch_cost` + `strace -c` | 见 §13.2 |

## 14. P2 落地记录（2026-12-01）

### 14.1 `file_index`：加 watch 合并进单次并行遍历

- `crawl()` 不再经过 `ignore` 的 `WalkParallel`，而是自己的目录队列
  （`CrawlWork`，LIFO、`Condvar` 唤醒、`available_parallelism().min(12)` 个
  scoped worker）。每个目录在 `fs::read_dir` **之前**调用
  `WatchBackend::arm_directory()`，这正是 `ignore` 并行 walker 做不到的：
  它在 visitor 之前就 `read_dir` 了。
- 遍历规则与原来的 walk 对齐：`standard_filters(false)`（只看
  `ALWAYS_IGNORED`）、不跟随符号链接、根目录永远遍历、忽略规则同时作用于
  文件与目录。根行仍不进入索引（`roots` 表覆盖它）。
- `arm_backend()` 改为 `WatchBackend::new()`：Linux 上只创建 watcher 和空的
  watch 集合，树的挂载全部来自 crawl；其他平台仍是一次递归 watch。溢出重扫
  同样走“新 watcher + 一次 crawl”。macOS/Windows 行为不变。
- watch 限额中途命中时：停止 crawl、`forget_root()` 清掉已写入的部分索引、
  `uncover_root()`，并返回 `false`（保持 `STARTED` 闩锁，避免反复重建）。
- 新增测试 `the_crawl_mounts_watches_as_it_walks`：crawl 后 watch 集合包含
  根与正常子目录、不含 `.git`/`node_modules`，且被忽略目录里的文件没有进索引。
- 实测（`reports_single_pass_crawl`，241 个目录 / 2000 个文件 / 临时文件系统）：

| 行 | 耗时 |
|---|---:|
| 被删除的单独 watch walk（`directories_to_watch`） | 1.685 ms |
| 单次并行 crawl（仅索引） | 3.205 ms |
| 单次并行 crawl（同时挂 watch，生产路径） | 4.773 ms |
| 旧形态：watch walk + crawl | ≈4.89 ms |

  临时文件系统上 `read_dir` 很便宜，墙钟收益约 **2%**；实际省掉的是整趟
  dcache/目录读取（元数据访问次数减半），在冷盘或网络文件系统上差距会更大。
  watch 数量不变，仍是一目录一个非递归 inotify watch。

### 14.2 递归操作下沉 `dirfd`

新增 `crates/dae-core/src/fs/local/linux_dir.rs`：`openat` 打开目录，
`getdents64` 128 KiB 窗口逐条读名，`d_type` 决定类型（仅 `DT_UNKNOWN`
回退到 `statx`），并用 `statx(dirfd, name)` / `unlinkat` /
`fchmodat` / `fchownat(AT_SYMLINK_NOFOLLOW)` 操作子项。调用方只把完整路径
用于进度事件，不再用于系统调用。

- **删除**（`operations.rs`）：`count_entry_units()` 与 `delete_entry()` 的
  Linux 分支共用上述描述符遍历；子目录用 `entries.par_iter()` 并行删除，
  `d_type` 命中的普通文件直接 `unlinkat`，没有每文件 `stat`。
- **属性**（`properties.rs`）：`count_walkable_entries()` 在 Linux 上删除；
  `apply_properties_recursive()` 现在边遍历边应用，目录在其子项之后应用
  （递归返回时），因此限制性 mode 仍不会锁住尚未处理的子树。
  `fchmodat`/`fchownat` 都走父目录描述符。进度总量在遍历结束后用实际处理数
  发布（`progress.start(completed)`），操作期间 UI 显示不确定态；这是去掉
  预遍历的代价，`progress.advance_by` 对 `total == 0` 也不再每项强制发事件。
- **目录大小**（`directory_size.rs`）：Linux 分支用同一描述符 walker；单层宽目录
  的条目批次交给 rayon，多个 worker 对同一个 `dirfd` 发 `statx`。小树仍在调用
  线程串行（`SERIAL_ENTRY_LIMIT`），避免每几毫秒的池启动。大小查询用
  `statx_size_at()`，掩码只有 `STATX_BASIC_STATS`；不再为不需要的创建时间问
  `STATX_BTIME`。
- **watcher 补行**（`directory.rs` / `stat_named_children`）：
  `stat_named_children()` 在 Linux 上打开目录一次，按名字 `statx(dirfd)`；
  符号链接的 `broken_link` 答案随行返回。`DirectoryEntry` 新增
  `broken_link: Option<bool>`（serde 默认、缺省不序列化），
  `entry_codec` 与 Qt `StoredRow::from_entry` 直接采用，模型不再按全路径二次
  `fs::metadata`。`ListingRow` 的 `statx` 仍带 `STATX_BTIME`，因为 listing 行
  要填 `created_at`；只有不需要创建时间的递归/大小路径降了掩码。
- **主列举**（`linux_directory.rs`）：`take_rows()` 复用
  `LinuxDirectoryEntries::names` 的 `Vec`，不再每批分配
  `Vec<(usize, usize)>`。
- 实测与系统调用：

| 场景 | 结果 |
|---|---:|
| count 1169 entries（16×8 目录 × 8 文件） | 0.69–0.76 ms |
| delete 同上（transfer pool） | 1.08–1.36 ms |
| recursive chmod 1169 entries | 1.62 ms |
| 单层 35,803 文件目录的大小 | 23.99 ms（0.67 µs/file） |
| `crates/`（273 文件 / 103 MiB）大小 | 0.44 ms |

  `strace -c`（delete + properties 两个 benchmark，含 fixture 创建）：
  `unlinkat` 2338（delete 1169 + 属性 benchmark 清理 1169）、
  `getdents64` 1160、`openat` 2671、`fchmodat` 1168；而
  `statx` 仅 20、`newfstatat` 仅 31——递归路径没有逐项全路径 `stat`。

### 14.3 大文件复制：单对 fd + `copy_file_range`

- `copy_file_fast()` 接管 Linux 无速限复制：打开一对 `src_fd`/`dst_fd` 后
  1. 先用 `FICLONE`（所有尺寸都试；`(src_dev, dst_dev)` 失败结果缓存，
     同挂载点后续文件不再发无效 ioctl）；
  2. 失败则在同一对 fd 上用 `copy_file_range(2)` 分块复制（4 MiB/块），
     每块直接 `progress.advance_by`；内核/文件系统不支持时回退到
     `pread`/`pwrite`，仍不重新打开文件；
  3. 结束时在仍持有的 fd 上 `posix_fadvise(SEQUENTIAL/DONTNEED)`，并
     `set_permissions` 保持 `fs::copy` 的权限语义。
- 50 ms 轮询线程、`copy_file_with_progress` 的第二次 `open`/`create`/`stat`
  以及 `drop_file_cache` 的第三次打开在 Linux 上全部删除
  （非 Linux 仍保留轮询实现）。
- 新增 `the_copy_file_range_fallback_writes_every_byte`：测试钩子跳过
  `FICLONE`，逐字节校验回退路径与进度计数。
- 实测（256 MiB，tmpfs，`reports_reflink_and_large_copy_costs`）：

| 路径 | 耗时 |
|---|---:|
| `fs::copy` 基线 | 90.1 ms |
| `FICLONE`（本机不支持，快速失败） | 27.6 µs |
| `copy_file_fast`（`copy_file_range`） | 89.3 ms |
| 限速路径（保留 `READ`/`WRITE` + fadvise） | 85.4 ms |

  `strace -c`：`copy_file_range` 66 次、`fadvise64` 6 次、`ioctl` 2 次；
  没有为复制额外打开文件（`openat` 总数 43，含 fixture 与三次复制）。

### 14.4 内容搜索 `mmap` 与文件哈希 `fadvise`

- `content_search::build_searcher()` 配置 `MmapChoice::auto()`（`memory_map`），
  安全前提写在调用处：只对常规文件、已过 `MAX_FILE_BYTES` 上限的条目使用；
  并发截断导致 SIGBUS 的残余风险与 ripgrep 本地搜索相同，且有大小上限。
- `hashing::hash_file()` 对 ≥16 MiB 的文件在打开句柄上加
  `POSIX_FADV_SEQUENTIAL`，正常完成或取消时加 `POSIX_FADV_DONTNEED`，
  避免 GB 级镜像哈希把 explorer 的页缓存冲掉。
- 实测（`reports_the_cost_of_a_content_search`，`crates/` 272 个文件 / 103 MiB）：
  fresh 5.47 ms、cache 全命中 3.08 ms；构建 searcher 0.15 ms。
  35,803 个空文件的目录 fresh 136.6 ms / cached 69.9 ms（空文件不触发 mmap）。

### 14.5 验证

| 命令 | 结果 |
|---|---|
| `cargo test -p dae-core --lib` | 522 passed / 3 failed / 21 ignored |
| `cargo test -p dae-qt --lib` | 260 passed / 0 failed / 5 ignored |
| `cargo check -p dae-core --all-targets` | 通过 |
| `cargo check -p dae-qt --all-targets` | 通过 |
| `cargo clippy`（P2 新增/改写文件） | 无新增 warning |
| `reports_single_pass_crawl` | §14.1 |
| `reports_recursive_delete_costs` / `reports_recursive_property_cost` | §14.2 |
| `reports_the_cost_of_a_directory_size_walk` | §14.2 |
| `reports_reflink_and_large_copy_costs` + `strace -c` | §14.3 |
| `reports_the_cost_of_a_content_search` | §14.4 |

3 个 `dae-core` 失败均为既有 Windows 路径断言在 Linux 上失败
（`parent_of_derives_the_containing_directory`、
`coverage_prefix_is_separator_aware`、`upsert_then_query_round_trips`），
与 P2 改动无关。

## 15. P3 落地记录（2026-12-01）

### 15.1 lld 选择与 clang++ 固定

- `scripts/opt/lib.mjs` 新增 `lldLinker()` / `lldLinkFlags()`：读 PATH 上
  `ld.lld --version`，只有与 `rustc -vV` 的 LLVM 主版本一致才返回
  `-C link-arg=-fuse-ld=lld`；缺失或不匹配时打印原因且不添加该 flag。
  `DAE_LLD=0` 可关闭脚本自己的 flag（`qt-build-utils` 仍可能按自己的探测选 lld）。
- `boltLinkFlags` 从常量改为函数，返回 `lldLinkFlags()` + `-Wl,--emit-relocs`；
  `pgo.mjs build --bolt` 与 `pgo.mjs flags --bolt` 都走它，CI 因此拿到同一组 flag。
- `profiledCxxEnv()` 不再只看 `clang++`：按 `clang++-<rustc major>`、`clang++`、
  `/usr/lib/llvm-<major>/bin/clang++`（含 `/usr/local/lib`）顺序找第一份主版本匹配的
  编译器；显式 `CXX` 只检查、不覆盖；`CC` 从同目录或 `clang-<major>` 取。
- `pgo.mjs status` 增加 `ld.lld` 的可用性与 C++ profile 编译器的实际路径；
  `release.yml`、`perf-check.yml` 的 Linux 依赖列表不再安装发行版 `clang`/`lld`。
- CI 的发行版 LLVM 只有 22（默认 21），而 rustc 1.100.1 是 LLVM 23。新增
  `scripts/install-llvm.sh 23`：从 apt.llvm.org 安装
  `clang-23`/`lld-23`/`bolt-23`/`libclang-rt-23-dev`，并把 `ld.lld`、`lld`、
  `llvm-bolt`、`merge-fdata`、`perf2bolt` 指向 `/usr/local/bin`。`release.yml`
  在镜像不可达时回退发行版 BOLT，发布继续；`perf-check.yml` 不回退，专门让这条链路
  的失败变红。CI 因此与本地 §15.2 的 clang/lld/BOLT 主版本一致。
- 发现并记录：`cxx-qt` 的 `qt-build-utils` 在本机本来就会在
  `CARGO_ENCODED_RUSTFLAGS` 不含 `-fuse-ld` 时自动选 `lld`（否则 `gold`/`mold`）。
  因此 P3 的 lld 改动是显式化与版本护栏，不是新的默认链接器；实测的 14.2% 是
  bfd 与 lld 之间的差距，不能写成「改动前后链接快了 14.2%」。

### 15.2 实测（同机：Ryzen 9 7940H / rustc 1.100.1 LLVM 23.1.5 / Qt 6.12.1）

| 口径 | 结果 |
|---|---|
| `--bolt` 重链接（touch `apps/dae/src/main.rs`，PGO profile-use） | GNU ld.bfd 136.6 s → LLD 23.1.5 **117.2 s（−14.2%）** |
| 产物 | bfd 180.1 MiB / lld 179.0 MiB；两者都有 `.rela.text`+`.symtab` |
| BOLT `-dyno-stats`（60 s 训练负载） | 动态指令 401,249,771 → **395,619,775（−1.4%）**；总分支 −6.6%；taken 分支 −59.8% |
| 启动 A/B（7 轮交替，中位） | `first-frame` 基线 151.01 / PGO 149.79 / PGO+BOLT 150.80 ms；组内散布 ±5–13 ms，**无可测收益** |
| 2,600 行完成重排（7 轮交替，中位） | `sort` 三份均为 1.4 ms（1.1–1.6），`permute` 0.0；**无可判读差异** |
| Profile 覆盖 | 94,036 个函数 / 32,720,440 counts / 24.3 MiB；200 个 C++ 桥符号（31 个 `dae_qt$cxxbridge…` + 169 个 `_ZN6dae_qt…`） |

完整表格、BOLT 布局统计与复现命令见 [`docs/pgo-bolt.md`](../pgo-bolt.md) §9。

### 15.3 验证

| 命令 | 结果 |
|---|---|
| `bun scripts/opt/pgo.mjs status --qt` | 列出 LLD 23.1.5（usable）与 `CXX=/usr/bin/clang++` |
| `bun scripts/opt/pgo.mjs flags --qt --bolt` | `CARGO_ENCODED_RUSTFLAGS` 含 `-fuse-ld=lld` 与 `--emit-relocs` |
| 伪造 `LLD 22.1.0` 的 `ld.lld` 再跑 `flags` | 警告版本不匹配，输出回退为仅 `--emit-relocs` |
| `pgo.mjs train --seconds 60 --qt` | 94,036 函数、32,720,440 counts、24.3 MiB profdata |
| `pgo.mjs build --qt --bolt`（bfd / lld） | 两者均产出 `.rela.text`+`.symtab`；`strace -f -e execve` 分别确认 `ld.bfd` / `ld.lld` |
| `bolt.mjs all --qt --exe … --seconds 60` | BOLT 成功重写 lld 产物；strip 后 122.8 MiB |
| 启动 / 重排 A/B | 见 §15.2；7 轮交替，中位 |
| `bash -n scripts/install-llvm.sh` | 通过 |
| `Bun.YAML` 解析 `release.yml` / `perf-check.yml` | 通过 |
| apt.llvm.org `resolute` 包检查 | `clang-23` / `lld-23` / `bolt-23` / `libclang-rt-23-dev` 均存在；`clang++-23`、`ld.lld`/`lld`、`llvm-bolt`/`merge-fdata`/`perf2bolt` 路径与安装脚本一致 |
| 真实 Ubuntu 26.04 安装 | 在 `ubuntu-base-26.04` chroot 中执行 `scripts/install-llvm.sh 23` → rc 0；`ld.lld` 23.1.7（Ubuntu LLD）、`clang++-23` 23.1.7、`llvm-bolt` 23.1.7，`libclang_rt.profile-x86_64.a` 存在 |
