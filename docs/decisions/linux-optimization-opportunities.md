# Linux 平台优化机会清单：Wayland 集成、存储生态、内存收敛与分发

> **日期：2026-12-31 · 基线：`b02024b2` · 状态：P0（项 1–4，§7）、P1（项 5–8，§8）、P2（项 9–11，§9）与 P3（项 12，§10）已实施并通过构建、单测、`desktop-file-validate`、`xmllint`、`appstreamcli validate`、`makepkg --printsrcinfo`、`DAE_QML_LINT=1`、P1-8 release A/B 与 P2-11 120k `strace` A/B 校验（真机 Wayland 合成器/物理 USB/LUKS2/跨应用拖拽/NFS·SSHFS·MTP 挂载/Polkit 弹窗/`chattr +i`/SELinux/Snapper Btrfs 宿主机/分享工具/共享回收站，以及 GitHub ARM64 CI 与各发行版干净环境安装卸载待复核）**
>
> 本文基于当前 `main`（Qt Quick 壳 + `dae-core`）代码走查，承接前 5 轮 Linux 性能与文件系统专项文档
> （[`linux-performance-opportunities.md`](linux-performance-opportunities.md)、
> [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md)、
> [`linux-filesystem-optimizations-round3.md`](linux-filesystem-optimizations-round3.md)、
> [`linux-performance-opportunities-round4.md`](linux-performance-opportunities-round4.md)、
> [`linux-performance-opportunities-round5.md`](linux-performance-opportunities-round5.md)），
> 只聚焦前 5 轮尚未覆盖的 **Wayland/桌面集成、存储生态、安全提权、内存与资源收敛、以及打包分发** 方向。
> 每一项先记录现状与根因，再列优化方案和测量/验收方式；落地前仍按仓库惯例补单测或真机 A/B 实测。

## 0. 结论先行

优先级按「用户体感 × 修复成本 × 平台一致性」排列，覆盖全部 12 项优化机会：

| 优先级 | 编号 | 项目 | 主要位置 | 核心收益 / 目标 |
| --- | --- | --- | --- | --- |
| **P0** | 1 | `xdg-activation-v1` 聚焦传递（`FileManager1` 与单实例二次唤起） | `crates/dae-qt/src/file_manager1.rs:68`、`crates/dae-qt/cpp/activation.cpp:79`、`crates/dae-qt/cpp/window.h:1275` | **已实施（§7）**：接入 `xdg-activation-v1` 绑定，透传 `FileManager1` `startup_id` 与二次启动 `XDG_ACTIVATION_TOKEN` / `DESKTOP_STARTUP_ID`（真机 Wayland 合成器焦点策略待复核） |
| **P0** | 2 | `FileChooser` Portal 补齐三处缺口（`parent_window`、MIME 过滤器展开、`choices`） | `crates/dae-qt/src/file_chooser.rs:444,763` | **已实施（§7）**：支持 `wayland:`（`zxdg_importer_v2`）与 `x11:` 父窗口挂载、`globs2`/`aliases` MIME 过滤器展开及 `choices` UI 渲染/校验回传（外部 Portal 客户端真机联调待复核） |
| **P0** | 3 | `.desktop` `Exec=%U` / `StartupNotify=true` 与单实例 Socket 迁至 `$XDG_RUNTIME_DIR` | `packaging/qt/dae-installed.desktop:18`、`crates/dae-qt/src/default_manager.rs:197`、`crates/dae-qt/cpp/activation.cpp:53` | **已实施（§7）**：`.desktop` 与生成模板统一改为 `Exec=%U` + `StartupNotify=true`；Linux 单实例锁与 socket 优先迁至 `$XDG_RUNTIME_DIR`（`sun_path < 100` 守卫，否则回退 `/tmp`） |
| **P0** | 4 | UDisks2 USB 安全移除（`Drive.PowerOff` + 同驱动器全分区卸载） | `crates/dae-core/src/fs/drives.rs:368` | **已实施（§7）**：一次 `GetManagedObjects` 按深度降序卸载同驱动器全部已挂载分区，优先 `Drive.PowerOff`，否则 `Drive.Eject`（物理多分区 U 盘待真机复核） |
| **P1** | 5 | UDisks2 `Encrypted`（LUKS / BitLocker / VeraCrypt）侧栏展示、解锁与加锁 | `crates/dae-core/src/fs/udisks.rs`、`drives.rs`、`sidebar.rs`、`qml/Sidebar.qml`、`ArchivePasswordDialog.qml` | **已实施（§8）**：解析 `Encrypted` 接口与 `CryptoBackingDevice`，侧栏展示锁定卷并支持口令解锁挂载（含清零与重试）、右键卸载并锁定及安全移除前自动锁定（物理/loop LUKS2 闭环待真机复核） |
| **P1** | 6 | Linux 跨应用虚拟/远程文件拖拽（Archive / SFTP / SMB / WebDAV） | `crates/dae-qt/cpp/drag.cpp`、`crates/dae-qt/src/virtual_file.rs` | **已实施（§8）**：Linux 新增 `LazyVirtualMimeData` 延迟物化至 `0700` `$XDG_RUNTIME_DIR/dae-drag`（超阈值/空间不足回退缓存），仅开放 `CopyAction`，并可选探测 `org.freedesktop.portal.FileTransfer`（跨应用/Flatpak 实机拖放待复核） |
| **P1** | 7 | LVM-on-LUKS 加密检测修复与已挂载网络/FUSE/GVfs 卷可见性 | `crates/dae-core/src/fs/drives.rs`、`sidebar.rs`、`sidebar_model.rs`、`overview_model.rs` | **已实施（§8）**：抽出防环递归 `block_device_and_slaves` 修复 LVM-on-LUKS 误判与卷标/removable 探测；网络/FUSE/GVfs 卷进入侧栏独立分区且排除出 `search_roots`，补齐 `gio`/`fusermount` 卸载回退（真实 NFS/SSHFS/MTP 挂载待复核） |
| **P1** | 8 | `mimalloc` `override` +19% RSS 常驻内存收敛 | `apps/dae/src/main.rs`、`crates/dae-qt/src/allocator.rs`、`cpp/platform_watch.cpp`、`model/listing_ops.rs` | **已实施（§8）**：保留 THP 与 eager commit，采用 `purge_delay=2` / `arena_purge_mult=2` / `minimal_purge_size=64` 并接入空闲/切目录/隐藏 `mi_collect(true)`（120k 峰值 `VmHWM` −12.9%，稳态 `VmRSS` ~317 MB，首列表仅 +2.2%） |
| **P2** | 9 | Polkit `.policy` 文件与提权子进程 Unix Domain Socket IPC | `packaging/qt/org.dae.filemanager.policy`、`.github/workflows/release.yml`、`crates/dae-core/src/fs/elevated.rs` | **已实施（§9）**：新增中英文 `.policy`（`exec.path=/usr/lib/dae/dae`、`allow_gui=false`、`auth_admin_keep`）并接入 `.deb`/`.rpm` 安装与校验；Linux 提权通信迁至 `0700`/`0600` UDS + `SO_PEERCRED` 双向 UID 校验（失败保留文件回退）（实机 Polkit 弹窗与 `auth_admin_keep` 待复核） |
| **P2** | 10 | Linux 平台能力与属性元信息补齐（ACL / SELinux / `chattr +i`、Snapper `previous_versions`、字体安装、Share） | `crates/dae-core/src/types.rs`、`local/properties.rs`、`mount_info.rs`、`drives.rs`、`context_actions.rs`、`crates/dae-qt/src/properties.rs`、`share.rs`、`qml/PropertiesDialog.qml` | **已实施（§9）**：只读展示 `FS_IOC_GETFLAGS`（`+i`/`+a`）、POSIX ACL 摘要与 `security.selinux`；Snapper 打通 `previous_versions` 并跳转文件系统页；字体安装扩展 `otc`/`woff2` 并异步 `fc-cache -f`；按 `PATH` 探测 `kdeconnect-cli`/`xdg-email` 启用分享（真机特殊属性/Btrfs Snapper/分享工具待复核） |
| **P2** | 11 | 懒元数据按可见视口优先回填 & FreeDesktop Trash `directorysize` 缓存 | `crates/dae-core/src/fs/local/linux_directory.rs`、`listing.rs`、`trash_view/freedesktop.rs`、`linux_watch.rs`、`crates/dae-qt/src/model/`、`qml/FileList.qml`、`qml/FileGrid.qml` | **已实施（§9）**：改为视口 ±128 按需 `statx`（跳过 `directory_cache` 脏缓存并支持滚动取消与非元数据内存排序），同时修复 `.dae-tag-probe-<pid>` 触发自重载 bug（120k `statx` 121,493 → 1,515，−98.8%，`qml-first-list` −60.1%）；解析 Trash `directorysize` 按 mtime 校验填充目录大小（Dolphin/Nautilus 共享回收站待复核） |
| **P3** | 12 | Linux `aarch64` 构建与现代分发渠道（AUR / Flatpak / AppImage + AppStream `metainfo.xml`） | `.github/workflows/release.yml`、`qt-check.yml`、`packaging/qt/`、`packaging/aur/`、`packaging/flatpak/`、`crates/dae-core/src/package.rs` | **已实施（§10）**：补充 `ubuntu-26.04-arm` 原生 ARM64 构建腿、AppStream `metainfo.xml`、AppImage（含 `AppRun` 与载荷校验）、AUR `dae-bin`/`dae` 模板、Flatpak manifest 与权限评估，以及 Flatpak/AppImage 运行态防护（GitHub ARM64 CI 与各发行版实机装卸待复核） |

## 1. 已落地基线与已否决方向（不重复建议）

前 5 轮与近期的 Linux 专项工作已经落地以下能力，本文不再重复规划：

- **列举与监听**：128 KiB `getdents64` + `statx(dirfd, ...)` 批次并行列举；共享 `inotify` broker 去掉 `IN_OPEN`/`IN_CLOSE_WRITE` 并启用自适应合并（单事件中位 75.4 → 16.4 ms，突发 75 ms 封顶）；索引 feeder 忽略无关 Modify 并按 burst 合并事务。
- **搜索与索引边界**：Linux 纯名字搜索 `getdents64` + `d_type` 快走；默认索引与「所有位置」范围收敛至 `$HOME` 与可写数据卷，排除 `/` 与 `.snapshots`。
- **渲染、终端与缩略图**：终端已迁移为 `QQuickItem` + 场景图节点 + QRhi 共享字形图集；DAE1 缩略图缓存支持 C++ `QFile::map` 零拷贝与预乘缩放；视频缩略图直出 raw BGRA；PDF 无 `.thumbnailer` 回退 `pdftoppm`；8-bit RGB/RGBA PNG 走 Rust `image` 解码；`m3_items` 复用场景图节点；模块 `dae.qml` 已启用 AOT。
- **桌面与系统集成**：UDisks2 D-Bus 替代 `lsblk`/`udisksctl`；`poll(/proc/self/mountinfo)` 监听挂载变化；Portal `SettingChanged` 订阅主题与强调色；`org.freedesktop.FileManager1` 与 `org.freedesktop.impl.portal.FileChooser` 基础服务；Wayland `ext-background-effect-v1` 背景模糊；Snapper 快照只读浏览与写操作；KDE ServiceMenus；LLVM/Clang PGO + BOLT 与 Unix `mimalloc` `override`。

**已实测否决或受限制的方向（不重开）**：

- `IORING_OP_STATX` 批量元数据（裸机 35,803/120,000 条不如现有 rayon 并行 `statx`，第 5 轮 §8.1）；
- 非特权 `fanotify` 替代 `inotify` 整卷监听（`FAN_MARK_MOUNT`/`FAN_MARK_FILESYSTEM` 需 `CAP_SYS_ADMIN`）；
- Linux Qt RHI 从默认 OpenGL 切换为 Vulkan（首帧 +13.6%，[`linux-qt-startup.md`](linux-qt-startup.md) §3）；
- `statmount`/`listmount` 替代 `/proc/self/mountinfo` 解析与 `fallocate(KEEP_SIZE)` 预分配（实测均更慢，第 5 轮 §10）；
- `Glass.qml` 自定义模糊 shader（浮层已统一迁至顶层 `BackdropWindow` 原生模糊，无调用点，第 5 轮 §9.2）；
- 外部 `ffmpeg` 默认启用 VA-API/NVDEC 缩略图（每进程初始化墙钟更慢，保留 `DAE_THUMBNAIL_HWACCEL=1` opt-in，第 5 轮 §7.2）。

## 2. P0 项：Wayland 聚焦、Portal、桌面规范与 USB 安全移除

### 2.1 `xdg-activation-v1` 聚焦传递（`FileManager1` 与单实例二次唤起）

#### 现状与根因

- [`file_manager1.rs:68-76`](../../crates/dae-qt/src/file_manager1.rs#L68) 在 `forward()` 中显式丢弃了 D-Bus 传入的 `_startup_id`（注释指出 Qt 无公开 setter 设置 compositor focus token）。
- [`activation.cpp:79-90`](../../crates/dae-qt/cpp/activation.cpp#L79) 的 `forwardToOwner()` 仅在 Windows 上调用 `AllowSetForegroundWindow`，Linux 端未转发二次启动进程环境变量中的 `XDG_ACTIVATION_TOKEN` / `DESKTOP_STARTUP_ID`。
- 在 GNOME Mutter、KDE KWin（启用防抢焦点策略）、Sway/Hyprland 等 Wayland 合成器下，从浏览器/编辑器点击「在文件夹中显示」或打开 `dae://` 深链时，主进程缺少合法激活令牌，窗口通常只会闪烁任务栏而不会置顶聚焦。

#### 优化方案

1. 复用 [`window.h:1275-1357`](../../crates/dae-qt/cpp/window.h#L1275) 已有的 `wl_registry` / `wl_surface` 接入机制，引入 `xdg-activation-v1` 客户端协议绑定（随 `crates/dae-qt/cpp/wayland/` 生成协议文件并按运行态能力降级）。
2. **`FileManager1` 路径**：将 `ShowFolders` / `ShowItems` / `ShowItemProperties` 收到的非空 `startup_id` 经激活队列传给 GUI 线程，在激活目标窗口时调用 `xdg_activation_v1_activate(activation, token, wl_surface)`。
3. **单实例二次启动路径**：二次启动进程在序列化转发载荷时附带 `XDG_ACTIVATION_TOKEN`（回退 `DESKTOP_STARTUP_ID`）；若在 X11 下则透传启动通知 ID 并配合现有激活路径处理。协议未广告或 token 为空时回退现有 `requestActivate()`。

#### 测量与验收

- Wayland 会话（GNOME/KDE/Sway/Hyprland 至少覆盖一种严格焦点策略环境）下，从浏览器下载页「在文件夹中显示」、Zed/VS Code Reveal 以及终端执行 `xdg-open 'dae://open?path=/tmp'`，运行中 `dae` 窗口能直接置顶并获得输入焦点，而非仅任务栏提示。
- 无 `xdg-activation-v1` 的合成器及 X11 会话下无报错、无回归。

### 2.2 `FileChooser` Portal 补齐三处缺口

#### 现状与根因

[`file_chooser.rs`](../../crates/dae-qt/src/file_chooser.rs) 已实现 `org.freedesktop.impl.portal.FileChooser`，但存在三处功能缺口：

1. **未挂载父窗口**：`open_file` / `save_file` / `save_files`（[`file_chooser.rs:763-803`](../../crates/dae-qt/src/file_chooser.rs#L763)）忽略了 `_parent_window`，选择器无法作为调用方（Firefox、VS Code、LibreOffice 等）的 transient/模态子窗口，在多显示器或平铺/严格焦点策略下容易弹错屏幕或被主窗遮挡。
2. **跳过 MIME 过滤器**：`picker_filters`（[`file_chooser.rs:444-450`](../../crates/dae-qt/src/file_chooser.rs#L444)）直接跳过 `kind == 1` 的 MIME 条目（`if *kind != 0 { continue; }`）。大量 GTK/Flatpak/Electron 应用仅传递 MIME 类型（如 `image/png`、`application/pdf`），目前会直接退化为 `allow_all`（不过滤）。
3. **不展示 `choices`**：应用传递的附加选项（如编码下拉框、只读复选框、覆盖策略等）在 UI 层未呈现，后端仅原样回传初始值。

#### 优化方案

1. **父窗口挂载**：解析 `parent_window` 字符串前缀：
   - `wayland:<handle>`：绑定 `zxdg_importer_v2`，通过 `import_toplevel(handle)` 获取 `zxdg_imported_v2` 并对选择器顶层 `xdg_toplevel` 调用 `set_parent_of`；请求结束或窗口销毁时正确 destroy handle。
   - `x11:<xid>`：通过 `QWindow::fromWinId(xid)` 创建临时包装并调用 `setTransientParent`。
   - 解析失败或未知前缀时保持无父窗口回退，不阻断对话框弹出。
2. **MIME 过滤器展开**：读取 XDG `shared-mime-info` 的 `mime/globs2`（沿用 [`xdg.rs`](../../crates/dae-core/src/xdg.rs) 数据根顺序并做进程级缓存），将 `kind == 1` 的 MIME 类型（以及通配前缀如 `image/*`）展开为 `*.ext` 扩展名集合并去重；对无法解析的 MIME 仍按规范宽容回退不过滤。
3. **`choices` 渲染与回传**：在 `request_payload` 中透传 `choices`（id、label、options、initial）；在 `qml/FilePicker.qml` 底部工具区按类型渲染复选框（布尔空 options）或下拉选择框（键值列表），提交时将用户选择传回 `respond()` 并构造 D-Bus `choices` 返回项。

#### 测量与验收

- 单测：`picker_filters` 覆盖 `kind == 0`、`kind == 1`（精确 MIME 与 `image/*`）、混合及未知 MIME；`parent_window` 解析覆盖 `wayland:`、`x11:`、空串与非法输入；`choices` 序列化与回传。
- 实机：Firefox / LibreOffice / GTK 测试客户端触发文件打开/保存对话框时，选择器能正确跟随父窗口显示与居中、按 MIME 过滤文件，并正确返回用户修改后的 `choices`。

### 2.3 `.desktop` 规范与单实例 Socket 路径修复

#### 现状与根因

- [`packaging/qt/dae-installed.desktop:18-23`](../../packaging/qt/dae-installed.desktop#L18) 声明了 `MimeType=inode/directory;x-scheme-handler/dae;`，但 `Exec=dae %f`（而非 `%U`）且缺少 `StartupNotify=true`；[`default_manager.rs:197-208`](../../crates/dae-qt/src/default_manager.rs#L197) 生成的 `dae-folder.desktop` 也使用 `%f`。按 FreeDesktop Desktop Entry 规范，`%f` 只接受单个本地文件路径，会干扰 `dae://` URL 传递，且多选文件夹「用 dae 打开」时会多次派生进程。
- [`activation.cpp:53-60`](../../crates/dae-qt/cpp/activation.cpp#L53) 将单实例 `.lock` 和 `QLocalServer` Socket 放在 `QStandardPaths::TempLocation`（通常是 `/tmp`）。Linux 上更符合 XDG Base Directory 规范的位置是 `$XDG_RUNTIME_DIR`（`QStandardPaths::RuntimeLocation`，权限 `0700` 用户私有目录），可避免多用户共享 `/tmp` 命名空间冲突及 systemd/sandbox 的 `PrivateTmp` 隔离导致单实例失效。

#### 优化方案

1. 将 `dae-installed.desktop` 与 `default_manager.rs` 生成的 `dae-folder.desktop` 改为 `Exec=dae %U`（含合理引号规则，保留 `default_manager.rs` 对 `xdg-open` 无空格不加引号的现有注释与兼容处理），并为 `dae-installed.desktop` 补上 `StartupNotify=true`。
2. 在 Linux 上让 `activation.cpp` 优先选用 `QStandardPaths::RuntimeLocation`（校验非空且为绝对路径）存放锁文件与 local socket，缺失时再回退 `TempLocation`。
3. 考虑兼容平滑升级：首次使用新目录时无需迁移历史锁文件（旧版本进程退出后即失效），但在文档与发布说明中注明跨大版本原地热更新时可能短暂并存旧实例。

#### 测量与验收

- 桌面验证：`desktop-file-validate packaging/qt/dae-installed.desktop` 通过；多选文件夹「用 dae 打开」仅触发一次启动并打开多个标签；`xdg-open 'dae://open?path=/tmp'` 正常传递 URL。
- 检查运行时锁文件与 socket 落在 `$XDG_RUNTIME_DIR` 下，权限对其他用户不可读写；unset `XDG_RUNTIME_DIR` 时正常回退 `/tmp`。

### 2.4 UDisks2 USB 安全移除（`Drive.PowerOff`）

#### 现状与根因

- [`drives.rs:368-386`](../../crates/dae-core/src/fs/drives.rs#L368) 的 `eject_native` 仅卸载当前传入的 `mount_point`，随后统一调用 `UDisks2.Drive.Eject`。
- 在 Linux/UDisks2 语义中，`Drive.Eject` 仅适用于 `Ejectable=true` 的介质（如光驱、部分读卡器）；普通 U 盘与移动硬盘/SSD 通常是 `CanPowerOff=true, Ejectable=false`，直接调用 `Eject` 会返回不支持错误。
- 当一块移动硬盘/U 盘包含多个已挂载分区时，只卸载单个分区会导致设备仍被占用，后续 `PowerOff` 或 `Eject` 被 UDisks2 拒绝。

#### 优化方案

1. 在 [`udisks.rs`](../../crates/dae-core/src/fs/udisks.rs) 中扩展 `Drive` 属性解析，读取 `CanPowerOff` 与 `Ejectable`，并记录每个 `BlockDevice` 对应的 `drive` 对象路径。
2. 在执行安全移除时：
   - 先通过 `GetManagedObjects` 找出同一 `Drive` 下的全部 `Filesystem` 块设备；
   - 按顺序卸载所有已挂载分区（任一分区卸载失败即中止并保留明确错误信息）；
   - 若 `CanPowerOff == true`，调用 `org.freedesktop.UDisks2.Drive.PowerOff` 安全断电停转；
   - 否则若 `Ejectable == true`，调用 `Drive.Eject`；
   - 两者皆为 `false` 时，保留已完成全分区卸载的状态或给出明确提示。

#### 测量与验收

- 单测：mock/纯逻辑验证 `CanPowerOff` / `Ejectable` 选择顺序与同 `Drive` 多分区卸载收集。
- 真机：单分区与多分区 U 盘/移动 SSD 执行安全移除时不再报不支持错误，设备指示灯熄灭并从侧栏消失；分区存在占用进程时返回清晰的 UDisks2 错误且不强行断电。

## 3. P1 项：加密卷生态、虚拟拖放、可见性与内存收敛

### 3.1 UDisks2 `Encrypted`（LUKS / BitLocker / VeraCrypt）侧栏解锁与加锁

#### 现状与根因

- [`udisks.rs:22-26`](../../crates/dae-core/src/fs/udisks.rs#L22) 未订阅或解析 `org.freedesktop.UDisks2.Encrypted` 接口。
- [`sidebar.rs:353-370`](../../crates/dae-core/src/fs/sidebar.rs#L353) 只接受 `id_usage == "filesystem"`，并在 `is_user_volume` 中显式排除了 `crypto_luks` / `crypto_plain`。
- 插入 LUKS 加密 U 盘或双系统 BitLocker 分区时，侧栏完全不可见，用户必须切到 Nautilus/Dolphin 或命令行执行 `udisksctl unlock` 才能访问。

#### 优化方案

1. 在 `udisks.rs` 中新增 `ENCRYPTED = "org.freedesktop.UDisks2.Encrypted"`，解析 `CleartextDevice`（为 `"/"` 表示尚未解锁）、`HintEncryptionType`（如 `luks2`、`bitlk`、`tcrypt` 等）以及对应的 `unlock(device, passphrase)` / `lock(device)` 方法。
2. 在 `sidebar.rs` 的 `unmounted_volumes()` 中保留 `id_usage == "crypto"` 且 `CleartextDevice == "/"` 且 `!hint_ignore` 的块设备，复用现有 `DiskVolume.state = "locked"`（与 Windows BitLocker 对齐）展示锁定状态；已解锁后的明文卷由现有文件系统卷逻辑正常展示并关联所属加密容器。
3. 在 Qt/QML 侧栏点击锁定卷时弹出口令输入对话框（密码框、不在日志或配置文件中落盘、用后清零/及时释放），调用 `Encrypted.Unlock`，成功后自动调用 `Filesystem.Mount` 并导航至挂载点。
4. 为由加密容器打开的已挂载卷在右键菜单提供「卸载并锁定」（先卸载所有挂载点，再调用 `Encrypted.Lock`）。

#### 测量与验收

- 单测：`parse_objects` 正确区分未解锁/已解锁 `Encrypted` 设备与 `hint_ignore=true` 系统加密容器。
- 真机：使用 loop 镜像创建的 LUKS2 加密卷或实体加密 U 盘验证完整闭环：插入显示锁定图标 → 点击输入错误口令提示失败 → 输入正确口令解锁并自动挂载打开 → 右键卸载并锁定后回到锁定态。

### 3.2 Linux 跨应用虚拟/远程文件拖拽

#### 现状与根因

- [`drag.cpp:259-299`](../../crates/dae-qt/cpp/drag.cpp#L259) 中调用 [`virtual_file.rs`](../../crates/dae-qt/src/virtual_file.rs) 的虚拟文件拖拽分支仅在 `#if defined(Q_OS_WIN)` 下编译。
- Linux 上从压缩包或 SFTP / SMB / WebDAV 远程目录直接向浏览器上传框、聊天软件或编辑器拖放文件时，会落入 `QUrl::fromLocalFile` 分支，产生目标应用无法打开的无效路径。

#### 优化方案

1. **延迟物化 `QMimeData` 路径（兼容所有传统 X11/Wayland 应用）**：
   - 在 Linux 下实现自定义 `QMimeData` 子类，覆写 `retrieveData(mimeType, ...)`；仅当 drop 目标真正请求 `text/uri-list` 时（取消拖拽不解压/不下载），通过 `dae-core` VFS 流将选中条目物化到用户私有的 `$XDG_RUNTIME_DIR/dae-drag/<generation>/`（权限 `0700`；空间不足或大于阈值时回退 `$XDG_CACHE_HOME/dae-drag/`）。
   - 仅开放 `CopyAction`（禁止 `MoveAction` 静默删除压缩包或远程源文件），单次拖拽结束后的临时文件保留至下一次拖拽启动或进程退出时清理，避免目标应用异步读取尚未完成即被删除。
2. **可选进阶：对接 `org.freedesktop.portal.FileTransfer`**：
   - 对 Flatpak / 沙盒目标应用，评估通过 Portal 传递 `application/vnd.portal.filetransfer` 句柄与打开的 fd，避免权限受限应用无法访问 `$XDG_RUNTIME_DIR`。

#### 测量与验收

- 在压缩包及 SFTP 测试目录下：
  - 开始拖拽后直接按 `Esc` 取消，临时目录不得产生解包或下载文件；
  - 拖入浏览器、编辑器或另一个本地文件夹，文件完整可读且源压缩包/远程文件未被删除；
  - 多文件与包含特殊字符的文件名都能正确生成 `file://` URI 并安全落盘。

### 3.3 LVM-on-LUKS 加密检测修复与已挂载网络/FUSE/GVfs 卷可见性

#### 现状与根因

- **加密状态误报**：[`drives.rs:454-485`](../../crates/dae-core/src/fs/drives.rs#L454) 仅读取当前块设备的 `/sys/class/block/<name>/dm/uuid`。Linux 常见的 **LVM-on-LUKS** 布局中，顶层卷的 `dm/uuid` 以 `LVM-` 开头，`CRYPT-LUKS2-` 位于下层 `slaves/`，导致目前被误判为 `"Not encrypted"`。而 [`sidebar.rs:569-579`](../../crates/dae-core/src/fs/sidebar.rs#L569) 查卷标时已经实现了读取 `slaves/` 的逻辑。
- **网络/FUSE/MTP 卷不可见**：[`sidebar.rs:1049-1095`](../../crates/dae-core/src/fs/sidebar.rs#L1049) 将 `cifs`、`nfs`、`nfs4`、`fuse.sshfs`、`davfs2` 等全部归入 `HIDDEN`；同时未扫描 `$XDG_RUNTIME_DIR/gvfs`（GVfs 挂载的 MTP 手机、相机与 SMB/SFTP 会话）。用户已在系统层挂好的远端卷和手机存储无法在侧栏直接访问。

#### 优化方案

1. **递归检测 `slaves/`**：抽取共享的 sysfs 块设备 `slaves/` 遍历辅助函数（带 visited 集合防环与深度上限），在 `drives.rs::encryption_native` 中沿下层设备检查 `dm/uuid`，若任一底层设备匹配 `CRYPT-LUKS2-`/`CRYPT-LUKS1-`/`CRYPT-PLAIN-` 即准确返回对应加密类型。
2. **独立分类展示系统网络/GVfs 挂载**：
   - 将网络文件系统（`cifs`、`smb*`、`nfs*`、`sshfs`、`fuse.sshfs`、`webdav`、`davfs*`、`9p`、`afpfs`）从「完全丢弃」改为与本地伪文件系统区分：仅从本地物理卷及 `search_roots::data_roots()` 索引范围中排除（保持不自动建立全盘搜索索引的现有边界），但在侧栏以 `is_network = true` 展示（复用 Windows 已有字段）。
   - 扫描 `$XDG_RUNTIME_DIR/gvfs` 下的已挂载目录（跳过 `fusectl` 等无效条目，可从目录名解析协议与主机作为显示名），作为可卸载的设备/网络条目呈现，避免阻塞式 `statvfs`（遇到卡住的远端挂载可超时或跳过容量探测）。

#### 测量与验收

- 单测：构造临时 sysfs 模拟目录树测试单层 LUKS、LVM-on-LUKS、多层 DM 堆叠及普通未加密卷；测试文件系统分类将网络卷与伪文件系统严格分离，确保 `search_roots::data_roots()` 不误纳入网络挂载。
- 真机：检查已挂载的 `fuse.sshfs` / `nfs` / GVfs MTP 设备能出现在侧栏相应分区，且不会拖慢侧栏刷新或触发后台全盘索引。

### 3.4 `mimalloc` `override` +19% RSS 常驻内存收敛

#### 现状与根因

- 第 5 轮文档（[`linux-performance-opportunities-round5.md`](linux-performance-opportunities-round5.md) §9.3）记录：在 Unix 上为 [`apps/dae/src/main.rs`](../../apps/dae/src/main.rs) 开启 `mimalloc` `override` 后，120k 目录列举首屏/首列表耗时分别下降 5.7% / 6.0%、进程 CPU 下降 2.1%，但代价是 **RSS 增加约 15–19%**。
- 对于需要长时间常驻后台的文件管理器，默认保留的 arena 空闲页与较长的 purge 延迟会持续占用物理内存。

#### 优化方案

1. 在 `main()` 启动极早期通过 `libmimalloc-sys` 调用 `mi_option_set` 做参数 A/B：
   - 缩短 `mi_option_purge_delay`（如对比默认 10 ms、1 ms 与 0 ms 对 CPU 和 RSS 的影响）；
   - 评估关闭 `mi_option_eager_commit`（减少提前 commit 的物理页）；
   - 如使用大页/arena 预留参数，核实对常驻 RSS 的贡献。
2. 在低频自然边界（离开大目录释放行缓冲后、所有窗口最小化/隐藏、或空闲定时器触发一次）调用 `mi_collect(true)` 主动向内核归还空闲页；不在列表滚动或列举热路径中调用。

#### 测量与验收

- 在相同 120k 目录语料与隔离 `XDG_*` 环境下对比调优前后：
  - 启动空闲 RSS、打开 120k 目录峰值 RSS、切回小目录并空闲 5 s 后的稳态 RSS；
  - 120k 目录首屏/首列表耗时与进程 CPU（目标：保留绝大部分列举加速收益，将稳态 RSS 增量压至可接受范围）。

## 4. P2 项：安全提权、属性元信息、视口懒元数据与回收站缓存

### 4.1 Polkit `.policy` 文件与提权子进程 Unix Domain Socket IPC

#### 现状与根因

- [`elevated.rs:1120-1135`](../../crates/dae-core/src/fs/elevated.rs#L1120) 直接执行 `pkexec <exe> --elevated-job <path>`，但打包产物中没有安装 `/usr/share/polkit-1/actions/*.policy`。结果是授权弹窗只显示原始可执行文件路径和参数，缺乏可读的本地化说明与 `auth_admin_keep` 会话缓存配置。
- [`elevated.rs:34`](../../crates/dae-core/src/fs/elevated.rs#L34) 记录 Linux 和 macOS 仍使用磁盘 `.progress.json` 轮询和 `.cancel`/`.pause` 标志文件传递进度与控制（Windows 已迁移为命名管道），存在额外磁盘 I/O、轮询延迟与清理复杂度。

#### 优化方案

1. 在 `packaging/qt/` 新增 `org.dae.filemanager.policy`（配置 `<annotate key="org.freedesktop.policykit.exec.path">/usr/lib/dae/dae</annotate>`、`<annotate key="org.freedesktop.policykit.exec.allow_gui">false</annotate>`、默认 `auth_admin_keep` 以及中英文 `message`/`description`），并在 `.deb` / `.rpm` 构建流程中安装到 `/usr/share/polkit-1/actions/` 并校验文件存在。注意：仍保留 `elevated.rs` 现有对 job 文件属主与路径的信任校验，避免 `.policy` 扩大提权面。
2. 在 Linux 上为提权通道新增 Unix Domain Socket 实现：父进程在 `$XDG_RUNTIME_DIR/dae-elevated/`（`0700`）创建 `0600` Socket 并通过环境变量或 `--elevated-pipe` 形态传路径，连接建立后双方通过 `SO_PEERCRED` 校验对端 UID（父验证子为 `0`、子验证父为预期 UID），复用与 Windows 命名管道相同的 JSON 进度/暂停/取消协议；失败或未启用时保留现有文件通道回退。

#### 测量与验收

- `pkaction --action-id ... --verbose` 确认 `.policy` 被 Polkit 正确识别；提权复制/删除弹窗显示友好描述文案，短时间内连续提权可按 `auth_admin_keep` 生效。
- 大目录提权传输时不再产生 `.progress.json` 文件轮询，暂停/取消响应及时；伪造 UID 连接被 `SO_PEERCRED` 拒绝；`.policy` 路径安全检查通过（仅允许受控 `--elevated-job` 且 job 文件校验不变）。

### 4.2 Linux 平台能力与属性元信息补齐

#### 现状与根因

- **属性元信息缺失**：[`linux_metadata.rs`](../../crates/dae-core/src/fs/local/linux_metadata.rs) 在复制时已经保留了 POSIX ACL 和 `user.*` xattr，但 [`properties.rs`](../../crates/dae-core/src/fs/local/properties.rs) 与属性面板仅展示基础 `rwx` / owner / group。用户遇到「明明有写权限却无法删除/修改」（如 `chattr +i`、`system.posix_acl_access` 限制或 SELinux 上下文拒绝）时缺乏诊断线索。
- **Snapper `previous_versions` 未打通**：[`drives.rs:65-76`](../../crates/dae-core/src/fs/drives.rs#L65) 在 Linux 将 `previous_versions` 硬编码为 `false`，但 [`mount_info.rs`](../../crates/dae-core/src/fs/mount_info.rs) 已经实现了完整的 Snapper 快照枚举与写操作入口。
- **用户级字体安装缺失**：[`elevated.rs:186-202`](../../crates/dae-core/src/fs/elevated.rs#L186) 的字体安装入口仅在 Windows 实现。
- **系统分享入口空白**：[`share.rs`](../../crates/dae-qt/src/share.rs) 在非 Windows 平台恒返回 `false`。

#### 优化方案

1. **只读 Linux 扩展属性展示**：在 `properties.rs` 中补充读取并向属性面板透传（按需探测，失败静默）：
   - `FS_IOC_GETFLAGS`（ext4/btrfs/xfs 等）：高亮标识 `immutable`（`+i`）与 `append-only`（`+a`）标记；
   - `system.posix_acl_access` / `system.posix_acl_default`：提示存在扩展 ACL（避免误读基础 `rwx` 位），并可格式化展示条目；
   - `security.selinux`：若存在非空上下文则只读显示。
2. **打通 `previous_versions`**：当目标挂载点存在可读 Snapper 快照或 `snapper_config` 时，将 Linux 的 `previous_versions` 能力置为可用，动作复用现有 Snapper 快照浏览器/文件系统属性页。
3. **Linux 字体安装**：提供用户级字体安装路径——复制 `.ttf`/`.otf`/`.ttc`/`.woff2` 至 `$XDG_DATA_HOME/fonts/`（默认 `~/.local/share/fonts/`），并异步执行 `fc-cache -f`（无需提权）。
4. **分享入口评估**：检测系统中可用的 `kdeconnect-cli`、`xdg-email` 等工具时按需暴露轻量分享动作；未安装则保持隐藏。

#### 测量与验收

- 单测：构造带 xattr / 模拟 flag 转换与 Snapper 能力判定用例。
- 真机：对 `chattr +i` 文件或带 ACL 的目录打开属性面板时能明确看到标记；存在 Snapper 配置的 btrfs 挂载能通过入口打开历史快照视图；安装字体后 `fc-list` 可识别且不阻塞 UI 线程。

### 4.3 懒元数据按可见视口优先回填 & FreeDesktop Trash `directorysize` 缓存

#### 现状与根因

- **懒元数据全量回填**：第 5 轮 §8.2 已在 Linux 本地流式列举中落地懒元数据，但后台工作线程会一口气跑完所有条目的 `statx`，导致 35,803 / 120,000 条语料下完整流式时间仅快 1.7–2.0%，进程 CPU 反而增加 18–22%，因此目前默认关闭（仅设置页或 `DAE_LAZY_METADATA=1` opt-in）。
- **回收站目录无大小**：[`freedesktop.rs:78-82`](../../crates/dae-core/src/fs/trash_view/freedesktop.rs#L78) 为避免打开回收站时递归扫描已删目录，目前对回收站内目录一律返回 `size_bytes = None`，无法显示大小也无法按大小排序。

#### 优化方案

1. **视口优先懒元数据调度**：
   - 将当前「后台全量推送所有 token」改为按需调度：Qt 列表/网格把当前可见行范围 + 上下缓冲窗口（如 ±128 行）对应的未加载 token 发给 metadata worker 优先 `statx`；
   - 滚动时动态更新请求队列并取消已滚出窗口的过期请求（可复用仓库现有的统一调度器或独立轻量队列）；
   - 只有在用户切换到需要元数据的排序/过滤/分组键时才触发全量补齐或回退 eager。
2. **读取 FreeDesktop `directorysize` 缓存**：
   - 依据 FreeDesktop Trash 1.0 规范解析各回收站根目录下的 `$Trash/directorysize` 文件（每行 `<size> <mtime> <percent-encoded-dir-name>`）；
   - 若 `<dir-name>` 与 `.trashinfo` stem 匹配且 `<mtime>` 与 `.trashinfo` 修改时间一致，则直接填入 `size_bytes = Some(size)`；缓存缺失、过期或格式异常时保持 `None`（不做递归扫描，零额外 I/O 风险）。

#### 测量与验收

- **视口懒元数据**：120k 目录冷进入仅查看首屏（不滚动）时，记录首屏完成时间、前 2 s `strace -c -e statx` 调用次数（应远低于 120,000）与进程 CPU；快速滚动到底部时可见行元数据迅速补齐且无过期 token 误写。
- **`directorysize`**：单测覆盖规范格式、percent-decoding、mtime 匹配/失效、缺失与损坏行；真机与 Dolphin/Nautilus 共享同一回收站时目录大小与排序一致。

## 5. P3 项：ARM64 构建与现代分发渠道

### 5.1 Linux `aarch64` 构建与现代分发渠道

#### 现状与根因

- [`.github/workflows/release.yml`](../../.github/workflows/release.yml) 目前仅构建 `x86_64` 的 `.deb`、`.rpm` 与 `.zip`，没有 `aarch64` 产物，也没有覆盖 Arch/CachyOS 用户常用的 AUR 或不可变发行版常用的 Flatpak/AppImage。
- 打包元数据中也尚未提供 AppStream `metainfo.xml`（影响 GNOME Software / KDE Discover 等软件中心的展示信息与版本说明）。

#### 优化方案

1. **补充 `aarch64` Linux 构建腿**：利用 GitHub 托管 `ubuntu-24.04-arm`（或等价 ARM64 runner）复用现有 Qt 部署与 `.deb`/`.rpm`/`.zip` 校验逻辑，同步检查 `crates/dae-core/ghostty-vt` 静态库及 `aqt-per-arch.py` 的 ARM64 支持情况。
2. **补齐 AppStream `metainfo.xml`**：新增 `packaging/qt/org.dae.filemanager.metainfo.xml`（含图标、截图引用、许可证、release 版本记录），安装至 `/usr/share/metainfo/` 并在构建中跑 `appstreamcli validate`。
3. **分阶段扩展分发渠道**：
   - **AUR `PKGBUILD`**：维护 `dae-bin`（直接解包官方 release `.tar.gz`/`.deb`）与可选源码包模板，覆盖 Arch/CachyOS/Manjaro 用户；
   - **AppImage**：提供免安装跨发行版单文件包（需确认 Qt 插件与 GStreamer 边界说明）；
   - **Flatpak Manifest**：评估权限模型（文件管理器需要 `filesystem=host`、UDisks2 D-Bus 与 `org.freedesktop.FileManager1` talk/own 权限，以及与主机 `pkexec` 提权和终端环境的兼容性限制，明确权衡后再发布）。

#### 测量与验收

- ARM64 CI 构建全绿并通过与 x86_64 相同的载荷断言（`/usr/bin/dae` 启动器、`qt.conf`、`wayland-graphics-integration-client/*.so`、Qt soname 自洽）；
- `appstreamcli validate` 与桌面文件校验零错误；
- 新增分发产物在对应发行版干净环境中完成安装、启动、Wayland 渲染与卸载无残留验证。

## 6. 建议实施顺序与验证入口

按收益与依赖关系建议分 4 批推进：

1. **第 1 批（桌面规范与 Wayland 核心体验）**：项 3（`.desktop` `%U` + `$XDG_RUNTIME_DIR` Socket）→ 项 1（`xdg-activation-v1`）→ 项 2（`FileChooser` Portal 三处缺口）。改动集中、用户体感最直接、风险低。
2. **第 2 批（存储设备与加密卷生态）**：项 4（`Drive.PowerOff` 安全移除）→ 项 7 中的 LVM-on-LUKS 加密检测 → 项 5（UDisks2 `Encrypted` 解锁/加锁）。均建立在已有 `udisks.rs` / `drives.rs` / `sidebar.rs` 之上，可共用真机 U 盘/loop 镜像测试。
3. **第 3 批（跨应用拖放与内存/性能收敛）**：项 6（虚拟/远程拖放延迟物化）→ 项 8（`mimalloc` purge/collect RSS 收敛）→ 项 11（视口懒元数据 & Trash `directorysize`）→ 项 7 中的网络/GVfs 卷分类。
4. **第 4 批（提权体验、属性完善与分发扩展）**：项 9（Polkit `.policy` + UDS IPC）→ 项 10（ACL/SELinux/`chattr +i`、Snapper `previous_versions`、字体安装、Share）→ 项 12（`aarch64`、AppStream、AUR/AppImage/Flatpak）。

常用验证入口：

- 单元测试：`cargo test -p dae-core --lib`（定向模块如 `fs::drives`、`fs::sidebar`、`fs::trash_view`、`fs::mount_info`、`fs::elevated`）与 `cargo test -p dae-qt --lib`（如 `file_chooser`、`default_manager`、`linux_desktop`）；
- 桌面与打包校验：`desktop-file-validate`、`appstreamcli validate`、`pkaction`、`dpkg-deb --info/--contents`、`rpm -qlp`；
- 性能与内存：`DAE_STARTUP_PERF=1`、`strace -c -e statx`、`/proc/<pid>/status`（`VmRSS`）及前 5 轮文档记录的列举基准命令。

## 7. P0 实施与验证记录（2026-12-31）

### 7.1 改动摘要

- **P0-3 · `.desktop` 规范与 `$XDG_RUNTIME_DIR` 单实例路径**：
  - `packaging/qt/dae-installed.desktop`、`packaging/qt/dae.desktop`、`crates/dae-qt/src/default_manager.rs` 与 `crates/dae-qt/src/linux_desktop.rs` 统一将主入口 `Exec=` 改为 `%U` 并确保声明 `StartupNotify=true`（保留 `entry_is_usable` 对历史 `%f` 条目的兼容）。
  - `crates/dae-qt/cpp/activation.cpp` 新增 `runtimeDirectory()` 与 `socketServerName()`：Linux 下优先将 `.lock` 与 `.sock` 放入 `QStandardPaths::RuntimeLocation`（校验绝对路径与存在/可创建），并对 Unix domain socket 路径做 UTF-8 `< 100` 字节长度保护以避开 `sun_path` 上限，不可用时回退 `TempLocation`。
- **P0-4 · UDisks2 USB 安全移除**：
  - `crates/dae-core/src/fs/udisks.rs` 解析 `Drive` 的 `Ejectable` 与 `CanPowerOff` 属性，新增 `safe_remove_plan()`（按挂载路径深度降序收集同驱动器全部已挂载分区；动作优先级 `PowerOff` → `Eject` → `UnmountedOnly`）与 `safely_remove()`；`crates/dae-core/src/fs/drives.rs` 的 Linux `eject_native()` 在 UDisks2 可用时直接委托 `safely_remove()`（不可用时保留 `umount` + `eject(1)` 回退）。
  - 同步更新 `crates/dae-core/src/fs/sidebar.rs` 测试中的 `BlockDevice` 构造字面量，并补充多分区 `PowerOff`、光驱 `Eject`、双 false `UnmountedOnly` 及 `device_hint` 匹配单测。
- **P0-1 · `xdg-activation-v1` 聚焦传递**：
  - 从 `/usr/share/wayland-protocols` 引入 `xdg-activation-v1.xml`（及 P0-2 所需的 `xdg-foreign-unstable-v2.xml`），经 `wayland-scanner` 生成客户端头文件与协议源码存入 `crates/dae-qt/cpp/wayland/`，并接入 `crates/dae-qt/build.rs`。
  - `crates/dae-qt/cpp/lookup.h` 提供线程安全的 `set_pending_activation_token()` / `take_pending_activation_token()`；`crates/dae-qt/cpp/window.h` 绑定 `xdg_activation_v1` 并在 `dae_qt_focus_window()` 中对 Wayland `wl_surface` 调用 `xdg_activation_v1_activate()` 后刷新显示队列（非 Windows 下窗口最小化时先 `showNormal()`）。
  - `FileManager1`（`crates/dae-qt/src/file_manager1.rs` → `activation.rs` → `activation.h/.cpp`）透传 D-Bus `startup_id`；单实例二次启动（`activation.cpp`）读取并按规范清除 `XDG_ACTIVATION_TOKEN`（回退 `DESKTOP_STARTUP_ID`），作为向后兼容末尾字段随 `QDataStream` 转发给主实例。
- **P0-2 · `FileChooser` Portal 三处缺口补齐**：
  - **父窗口挂载**：`window.h` 实现 `dae_qt_set_external_parent_rs` / `dae_qt_clear_external_parent_rs`（Wayland `wayland:<handle>` 走 `zxdg_importer_v2` 并在远端 `destroyed` 或窗口销毁时释放；X11 `x11:<xid>` 在 `xcb` 下走 `QWindow::fromWinId` + `setTransientParent`）；经 `shell.rs` 暴露给 `qml/ShellWindow.qml`，在 `servePortalRequest()` 挂载、关闭/取消/退出时清理。
  - **MIME 过滤器展开**：`crates/dae-qt/src/file_chooser.rs` 新增进程级缓存 `MimeGlobs` 读取 `xdg::data_roots()` 下的 `mime/globs2` 与 `mime/aliases`，支持精确 MIME、`alias` 及 `type/*` 通配展开，查不到时按规范回退不过滤。
  - **`choices` 渲染与回传**：后端保留 `label`、在 `request_payload` 透传 `choices`，`respond()` 兼容旧版数组与新版 `{"paths": [...], "choices": [...]}` 并校验返回值；`qml/FilePicker.qml` 新增底部 `choicesFlow`（布尔项 `M3CheckBox`、下拉项 `PickerButton` + 弹出菜单）并在确认时回传。

### 7.2 验证结果

| 命令 / 检查 | 结果 |
| --- | --- |
| `desktop-file-validate packaging/qt/dae-installed.desktop packaging/qt/dae.desktop` | 退出码 0（仅既有 `Categories` 提示，无错误） |
| `cargo test -p dae-core --lib fs::udisks` | **4 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::drives` | **3 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::sidebar` | **9 passed / 0 failed** |
| `cargo test -p dae-qt --lib` | **322 passed / 0 failed / 11 ignored**（含 `file_chooser`、`default_manager`、`linux_desktop` 与新增 Wayland 协议编译链接） |
| `env DAE_QML_LINT=1 cargo build -p dae-app` | 通过（退出码 0；`dae-qt`/`dae-app`/C++/Wayland/QML AOT/`qmllint` 均无新增警告） |

**待真机复核**：严格焦点策略 Wayland 合成器下从浏览器/编辑器唤起与 `dae://` 聚焦置顶、外部 Portal 客户端（如 Firefox / LibreOffice / GTK）模态父窗口与 `choices` 交互、以及多分区物理 U 盘/光驱的 `Drive.PowerOff` / `Drive.Eject` 实机表现。

## 8. P1 实施与验证记录（2026-12-31）

### 8.1 改动摘要

- **P1-7（第 1 部分）· LVM-on-LUKS 加密检测修复与共享 `slaves/` 遍历**：
  - `crates/dae-core/src/fs/drives.rs` 新增 Linux 共享辅助函数 `block_device_and_slaves(class_block, start_name)`（BFS + `visited` 防环 + 深度上限 16 / 节点上限 64）与 `classify_dm_uuid`（识别 `LUKS2`/`LUKS1`/`dm-crypt`/`BitLocker`/`VeraCrypt / TrueCrypt`），`encryption_native` 改为沿 `slaves/` 链检测；`encryption_from_dm_uuid` 限定为 `#[cfg(all(target_os = "linux", test))]`。
  - `crates/dae-core/src/fs/sidebar.rs` 的 `block_is_removable` 与 `label_for_device` 复用 `block_device_and_slaves`，确保多层 DM（LVM-on-LUKS）与已解锁加密 U 盘能正确识别卷标与可移除属性。
- **P1-5 · UDisks2 `Encrypted` 侧栏展示、解锁与加锁**：
  - `crates/dae-core/src/fs/udisks.rs` 新增 `org.freedesktop.UDisks2.Encrypted` 常量与 `is_encrypted` / `cleartext_device` / `hint_encryption_type` / `crypto_backing_device` 解析；实现 `zeroize_string()`、`unlock()`（`Encrypted.Unlock` 后重试挂载 `Filesystem.Mount`，最多 5×100 ms 容忍 `UnknownObject`/`UnknownInterface`，LVM PV 无直接文件系统时返回空串以便侧栏刷新）、`lock_plan()` / `unmount_and_lock()`、`is_crypto_backed()`，并扩展 `safe_remove_plan()` / `safely_remove()` 在 `PowerOff`/`Eject` 前自动卸载并锁定同驱动器上已解锁的加密容器。
  - `crates/dae-core/src/fs/drives.rs` 为 `DriveCapabilities` 增加 `unlock_encrypted`（Linux `true`），提供 `unlock()` / `lock()` 接口；`crates/dae-core/src/fs/sidebar.rs` 为 `DiskVolume` 增加 `can_lock`，单次刷新复用同一次 `udisks::block_devices()` 调用，在 `unmounted_volume` 中保留未解锁加密卷（含 `/dev/loop*` LUKS 镜像，`state = "locked"`）并排除系统分区与 `hint_ignore`。
  - Qt/QML：`sidebar_model.rs` 新增 `ROLE_CAN_LOCK`（`"canLock"`）；`workspace.rs` 与 `workspace/actions.rs` 暴露 `unlockEncrypted`、`unlock_drive`（独立 `"unlockDrive"` 操作类型，调用 `udisks::zeroize_string` 清零口令缓冲并刷新卷列表）与 `lock_drive`；`qml/ArchivePasswordDialog.qml` 新增 `"unlockVolume"` 模式并在 `close()` 清空输入框；`qml/Sidebar.qml`、`qml/ShellContextMenus.qml`、`qml/ShellActionRouter.qml`、`qml/ShellWindow.qml` 与 `qml/Localize.js` 贯通点击锁定卷解锁、错误口令原位重试与右键「解锁并挂载…」「卸载并锁定」。
- **P1-7（第 2 部分）· 已挂载网络/FUSE/GVfs 卷可见性与卸载回退**：
  - `crates/dae-core/src/fs/sidebar.rs` 将 `is_visible_file_system` 拆分为 `is_network_file_system` 与 `is_pseudo_file_system`（补充 `fuse.portal`、`fuse.gvfsd-fuse`、`fuse.revokefs-fuse`、`fuse.appimage`、`fuse.snapfuse`），保持 `search_roots::data_roots()` 严格排除网络/FUSE/GVfs 挂载；新增 `mounted_network_volumes` 与 `gvfs_volumes` / `gvfs_volumes_in`（不调用阻塞式 `statvfs`，解析 MTP/PTP/AFC/Audio CD 与 SMB/SFTP/FTP/WebDAV/NFS/AFP 等显示名并 percent-decode，跳过 `fusectl`）。
  - `crates/dae-core/src/fs/drives.rs` 的 Linux `unmount_native` 对 `$XDG_RUNTIME_DIR/gvfs/` 优先调用 `gio mount -u`，其他非 UDisks2 管理的 FUSE/网络挂载仅在 UDisks2 明确未知该卷时回退 `fusermount3 -u` / `fusermount -u` / `umount`（保留真实 busy/未授权错误）。
  - `crates/dae-qt/src/sidebar_model.rs` 将 `is_network` 卷聚拢至连续的 `Network Storage` 分区（图标 `server`），对 `total_bytes == 0` 的已挂载卷使用 `fill = -1.0` 与 `detail = file_system`；`qml/Sidebar.qml` 仅在 `fill >= 0` 时绘制容量条并避免显示 `"0 B 可用"`；`crates/dae-qt/src/overview_model.rs` 过滤 `total_bytes == 0` 与 `is_network` 卷。
- **P1-6 · Linux 跨应用虚拟/远程文件拖拽**：
  - `crates/dae-qt/src/lib.rs` 在 Linux 启用 `virtual_file` 模块；`crates/dae-qt/src/virtual_file.rs` 保留 Windows OLE 实现并新增 Linux 延迟物化实现（优先 `$XDG_RUNTIME_DIR/dae-drag`，单次估计 > 64 MiB 或可用空间不足时回退 `$XDG_CACHE_HOME/dae-drag`；目录 `0700`、文件 `0600`；保留真实文件名与重名分目录；支持递归目录与混合本地/虚拟选择；`prepare_drag` 不写盘，`cleanup_drag` 于 `aboutToQuit` 清理）以及可选的 `org.freedesktop.portal.FileTransfer` 探测与 `StartTransfer`/`AddFiles`。
  - `crates/dae-qt/src/workspace.rs` 与 `crates/dae-qt/cpp/drag.cpp` 启用 Linux `LazyVirtualMimeData`（覆写 `formats()` / `hasFormat()` / `retrieveData()`，按需返回 `application/vnd.portal.filetransfer` 或 `text/uri-list`），并强制仅开放 `Qt::CopyAction`。
- **P1-8 · `mimalloc` `override` RSS 收敛**：
  - 新增 `crates/dae-qt/src/allocator.rs`（`register_trim_hook` / `trim_now` 2 s 限频 / `schedule_idle_trim`），避免 `dae-qt` 单测无 `mimalloc` 链接问题，也不引入离线缓存缺失的 `cty` / `libmimalloc-sys/extended`。
  - `crates/dae-qt/cpp/platform_watch.h/.cpp` 与 `workspace.rs` 增加 GUI 线程单次 `QTimer` 回收触发及 `applicationStateChanged`（隐藏/挂起或全部窗口最小化/不可见时延迟 500 ms 回收）。
  - `crates/dae-qt/src/model/listing_ops.rs` 在离开大目录（`rows.len() >= 4_096`）时重建空 `rows`/`base`/`tags_cache`/`custom_values_cache`/`folder_sizes` 释放堆容量并调度 3 s 空闲回收，大目录加载完成后调度 5 s 空闲回收。
  - `apps/dae/src/main.rs` 新增 `mimalloc_tuning`（直接绑定 `libmimalloc-sys 0.1.49` v3 符号 `mi_option_set_default` / `mi_collect`，支持 `DAE_MIMALLOC_TUNING=0` 绕过且不覆盖显式 `MIMALLOC_*` 环境变量）；依据下述拆分 A/B 实测，保留 THP 与 `arena_eager_commit`，默认设为 `MI_OPTION_PURGE_DELAY = 2`、`MI_OPTION_ARENA_PURGE_MULT = 2`、`MI_OPTION_MINIMAL_PURGE_SIZE = 64`。

### 8.2 验证与 A/B 实测结果

| 命令 / 检查 | 结果 |
| --- | --- |
| `cargo test -p dae-core --lib fs::udisks` | **8 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::drives` | **4 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::sidebar` | **11 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::search_roots` | **2 passed / 0 failed** |
| `cargo test -p dae-qt --lib` | **329 passed / 0 failed / 11 ignored**（含 `virtual_file`、`allocator`、`sidebar_model`、`overview_model`） |
| `env DAE_QML_LINT=1 cargo build -p dae-app` | 通过（退出码 0；无新增警告） |

**P1-8 `mimalloc` A/B 实测**（release，`QT_QPA_PLATFORM=offscreen`，隔离 `XDG_*`，`DAE_STARTUP_PERF=1`，各组 3 轮交替中位数；`/tmp` 合成 100 条 / 120,000 条空文件目录）：

| 语料 / 批次 | 配置 | `first-frame` | `qml-first-list` | 峰值 `VmHWM` | `VmRSS @ 1.5s` | `VmRSS @ 6–6.5s` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `small-100` | `stock`（默认 + 空闲 `mi_collect`） | 176.2 ms | 199.5 ms | 287.4 MB | 285.4 MB | 285.4 MB |
| `small-100` | `eager0+pd1+mult2+thp0` | 179.2 ms | 202.1 ms | 283.6 MB | 283.6 MB | 283.6 MB |
| `small-100` | `eager0+pd0+mult2+thp0` | 177.3 ms | 200.3 ms | 281.0 MB | 281.5 MB | 280.5 MB |
| `huge-120k`（初测） | `stock` | 178.2 ms | 205.6 ms | 409.7 MB | 324.4 MB | 320.4 MB |
| `huge-120k`（初测） | `eager0+pd1+mult2+thp0` | 183.9 ms (+3.2%) | 215.4 ms (+4.8%) | 360.5 MB (−12.0%) | 317.7 MB | 315.9 MB (−1.4%) |
| `huge-120k`（初测） | `eager0+pd0+mult2+thp0` | 185.9 ms (+4.3%) | 218.6 ms (+6.3%) | 344.5 MB (−15.9%) | 317.1 MB | 315.3 MB (−1.6%) |
| `huge-120k`（单项拆分） | `stock` | 179.8 ms | 208.0 ms | 413.4 MB | 324.9 MB | 319.4 MB |
| `huge-120k`（单项拆分） | `eager0` | 191.8 ms | 222.3 ms (+6.9%) | 370.9 MB (−10.3%) | 289.5 MB | 288.7 MB (−9.6%) |
| `huge-120k`（单项拆分） | `thp0` | 202.7 ms | 231.1 ms (+11.1%) | 342.6 MB (−17.1%) | 269.5 MB | 268.7 MB (−15.9%) |
| `huge-120k`（单项拆分） | `mult2` | 177.6 ms | 206.4 ms (−0.7%) | 412.2 MB (−0.3%) | 413.1 MB | 321.8 MB (+0.7%) |
| `huge-120k`（单项拆分） | `pd5+mult2` | 189.2 ms | 227.8 ms (+9.5%) | 372.8 MB (−9.8%) | 320.6 MB | 318.8 MB (−0.2%) |
| `huge-120k`（`mps64` 组合） | `stock` | 196.8 ms | 230.7 ms | 413.7 MB | 328.0 MB | 322.1 MB |
| `huge-120k`（`mps64` 组合） | `mps64` | 189.8 ms | 228.2 ms (−1.0%) | 412.0 MB (−0.4%) | 325.8 MB | 322.0 MB (0.0%) |
| `huge-120k`（`mps64` 组合） | `mps64+pd1` | 201.8 ms | 239.3 ms (+3.7%) | 349.1 MB (−15.6%) | 318.0 MB | 316.2 MB (−1.8%) |
| `huge-120k`（`mps64` 组合） | **`mps64+pd2`（已采用，含 `mult2`）** | 200.0 ms | **235.7 ms (+2.2%)** | **360.3 MB (−12.9%)** | 318.7 MB | **316.9 MB (−1.6%)** |

说明：关闭 `arena_eager_commit` 或 `allow_thp` 会导致 120k `qml-first-list` 回退 +6.9%~+15.0%（抵消 `mimalloc` `override` 约 6% 加速）；最终保留 THP 与 eager commit，结合 `purge_delay=2` / `arena_purge_mult=2` / `minimal_purge_size=64` 与空闲 `mi_collect(true)`，将峰值 `VmHWM` 压低 12.9%（−53.4 MB）、稳态 `VmRSS` 较 `stock` 峰值下降 23.4%，首列表耗时增量控制在 +2.2%。注：`mps64` 最终组测得的是 `MIMALLOC_MINIMAL_PURGE_SIZE=64` + `MIMALLOC_PURGE_DELAY=2`，未单独在该组叠加 `arena_purge_mult=2`（单项拆分已验证 `mult2` 首列表 −0.7% / 稳态 +0.7%）。

**待真机复核**：物理或 loop 镜像 LUKS2/BitLocker/VeraCrypt 加密卷的解锁/错密重试/挂载/卸载并锁定/安全移除完整闭环；真实 Wayland/X11 合成器下从压缩包与 SFTP 拖文件到浏览器、聊天软件与 Flatpak 应用（及 `Esc` 取消无残留）；真实 NFS/SSHFS/CIFS 与 GVfs MTP 手机挂载在侧栏的展示与卸载；以及 live Wayland 会话下的 `mimalloc` RSS 复测。

## 9. P2 实施与验证记录（2026-12-31）

### 9.1 改动摘要

- **P2-9 · Polkit `.policy` 文件与提权子进程 Unix Domain Socket IPC**：
  - 新增 `packaging/qt/org.dae.filemanager.policy`（action id `org.dae.filemanager.pkexec.run`，`exec.path` 指向实际可执行文件 `/usr/lib/dae/dae` 而非 `/usr/bin/dae` 包装脚本，`allow_gui=false`，`allow_active=auth_admin_keep`，含英文与 `zh_CN` 文案），并在 `.github/workflows/release.yml` 的 `.deb` 与 `.rpm` 打包及载荷断言中安装到 `/usr/share/polkit-1/actions/org.dae.filemanager.policy`。
  - `crates/dae-core/src/fs/elevated.rs` 保留原有 `is_own_job` / `is_trusted_pkexec_owner` 校验边界，抽出 `pipe::ParentSetup` 统一 Windows 命名管道与 Linux Unix Domain Socket：父进程在 `$XDG_RUNTIME_DIR/dae-elevated`（或回退 `/tmp/dae-elevated-<euid>`，校验 `0700`、属主与非符号链接，且 `sun_path < 100` 字节）绑定 `0600` socket，通过 `--elevated-pipe` 传入；子进程在 `connect` 前校验父目录与 socket 属主/非符号链接/非全局可写；双方在连接后经 `SO_PEERCRED` 双向校验 UID（父验 `0`、子验 `PKEXEC_UID`）；`accept_for_uid` 在 `pkexec` 存活且未出现 `.progress.json` 回退文件时持续等待（避免用户在授权弹窗输入密码超时断开），并在 `poll_child_pipe` 退出前再排空一次进度帧，退出时自动 unlink socket。
- **P2-10 · Linux 扩展属性、Snapper `previous_versions`、字体安装与轻分享**：
  - `crates/dae-core/src/types.rs` 扩展 `UnixProperties`（向后兼容默认字段 `immutable`、`append_only`、`has_extended_acl`、`acl_summary`、`selinux_context`）并同步 `crates/dae-core/src/fs/sftp.rs`。
  - `crates/dae-core/src/fs/local/properties.rs` 在 Linux 下以 `O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC` 读取常规文件/目录的 `FS_IOC_GETFLAGS`（识别 `FS_IMMUTABLE_FL` `+i` 与 `FS_APPEND_FL` `+a`），通过 `getxattr`/`lgetxattr` 读取 `security.selinux` 与 POSIX ACL v2（`system.posix_acl_access` / `system.posix_acl_default`）摘要并解析 UID/GID；探测失败静默降级。`crates/dae-qt/src/properties.rs` 与 `qml/PropertiesDialog.qml` 在「权限」页展示 `+i`/`+a` 警示横幅、扩展 ACL 提示与 SELinux 上下文，在「详细信息」页展示对应只读条目（使用 `Qt.rgba` 满足 `qmllint`）。
  - `crates/dae-core/src/fs/mount_info.rs` 新增 `has_snapper_support_with` / `has_snapper_support` / `any_snapper_support`；`crates/dae-core/src/fs/drives.rs` 在 Linux 上将 `capabilities().previous_versions` 动态对接 `any_snapper_support()` 并提供 `has_previous_versions` 与 `previous_versions_native`；`crates/dae-qt/src/workspace.rs` / `workspace/actions.rs` 暴露 `volumeHasPreviousVersions`；`qml/ShellContextMenus.qml` 按卷门控菜单项，`qml/ShellActionRouter.qml`、`qml/ShellDialogs.qml` 与 `qml/PropertiesDialog.qml`（新增 `openOnTab` 与 `scrollToFilesystemOnLoad`）直达文件系统/快照区域。
  - `crates/dae-core/src/fs/context_actions.rs` 在 Linux 上扩展字体后缀至 `.ttf`/`.otf`/`.ttc`/`.otc`/`.woff2`，抽出可测辅助函数 `install_fonts_into_dir`，并在独立后台线程异步执行 `fc-cache -f <fonts_dir>`（不阻塞调用线程与 UI）。
  - `crates/dae-qt/src/share.rs` 在 Linux 下按 `PATH` 纯 `stat` 探测 `kdeconnect-cli` 与 `xdg-email`（均缺失时保持隐藏），异步调用 `kdeconnect-cli --list-available --id-only` + `--share` 或 `xdg-email --attach ...`（纯 argv 无 shell）。
- **P2-11 · 视口优先懒元数据、Trash `directorysize` 与自重载修复**：
  - `crates/dae-core/src/fs/trash_view/freedesktop.rs` 新增 `read_directorysize` 与 `parse_directorysize`（每个回收站根目录读取一次 `directorysize`，按 `<size> <mtime> <percent-encoded-dir-name>` 解析并复用 `percent_decode`），仅在 `.trashinfo` 的 `mtime` 与缓存一致时为目录填充 `size_bytes = Some(size)`，缺失/过期/损坏均保持 `None` 且不做递归扫描。
  - `crates/dae-core/src/fs/local/linux_directory.rs` 新增 `LazyMetadataReader`（持有单个 `O_DIRECTORY` fd，支持 `AtomicBool` 取消与 rayon 批量 `statx`）及 `enable_lazy_on_demand` / `is_lazy_on_demand`；旧后台全量 `MetadataWorker` 限定为 `#[cfg(test)]` 以保留既有对照测试且消除 dead-code 警告。`local/directory.rs` 与 `local.rs` 导出 `LazyMetadataReader`；`listing.rs` 在 on-demand 模式下跳过 `CachingBatchTarget`（避免将未回填行写入 `directory_cache`）且不再发送背景 `Metadata(_, true)`。
  - `crates/dae-qt/src/model.rs`、`model/patch.rs`、`model/listing_ops.rs` 接入 `plan_viewport_metadata`（可见行 `[first..=last]` 优先，再向外扩散 `±128` 缓冲，自动去重在途 token）、`request_visible_metadata` 与 `apply_viewport_metadata`；首屏 512 行 eager 期间若 `unloaded_metadata_count == 0 && !finished` 保持 `metadata_pending = true`；`apply_order` 在 `metadata_pending` 时仅对依赖元数据的排序键触发 eager 重载，纯名字/倒序切换保留懒模式；`qml/FileList.qml` 调用 `requestVisibleMetadata(first, last)`，`qml/FileGrid.qml` 新增 `viewportChanged` 信号联动刷新。
  - **验证中额外发现并修复的自重载 bug**：`tags::volume_stream_support()` 首次进入目录时创建并删除 `.dae-tag-probe-<pid>`，触发 `inotify` 导致 120k 目录在排序阶段被 `reload_after_change` 二次全量重载（此前 eager 执行 241,494 次 `statx`、lazy 执行 121,370 次）。在 `crates/dae-core/src/fs/local/linux_watch.rs` 的 `BrokerState::handle_event` 中忽略本进程 `.dae-tag-probe-<pid>` 后彻底消除误重载。

### 9.2 验证与 A/B 实测结果

| 命令 / 检查 | 结果 |
| --- | --- |
| `xmllint --noout packaging/qt/org.dae.filemanager.policy` | 退出码 0 |
| `cargo test -p dae-core --lib fs::elevated` | **16 passed / 0 failed**（含 Linux UDS 双向通信、drop 清理、`SO_PEERCRED` 错 UID 拒绝、跳过 `.progress.json`） |
| `cargo test -p dae-core --lib fs::local::properties` | **6 passed / 0 failed / 1 ignored** |
| `cargo test -p dae-core --lib fs::mount_info` | **23 passed / 0 failed / 2 ignored** |
| `cargo test -p dae-core --lib fs::drives` | **4 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::context_actions` | **7 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::trash_view` | **11 passed / 0 failed / 1 ignored** |
| `cargo test -p dae-core --lib fs::local::directory` | **13 passed / 0 failed / 2 ignored** |
| `cargo test -p dae-core --lib fs::listing` | **8 passed / 0 failed** |
| `cargo test -p dae-core --lib fs::local::linux_watch` | **10 passed / 0 failed / 1 ignored**（含 `i_ignores_own_tag_probe_events`） |
| `cargo test -p dae-qt --lib` | **335 passed / 0 failed / 11 ignored**（含 `share`、`plan_viewport_metadata`、非元数据排序与 `unloaded_metadata_count == 0` 守卫） |
| `env DAE_QML_LINT=1 cargo build -p dae-app` | 通过（退出码 0；修复 `Theme.withAlpha` → `Qt.rgba` 后无新增警告） |

**P2-11 120k 目录冷进入 `strace -f -c -e trace=statx` A/B 实测**（debug 构建，`QT_QPA_PLATFORM=offscreen`，隔离 `XDG_*`，`DAE_STARTUP_PERF=1`，启动后 3 s 终止进程组；`/tmp` 合成 120,000 个空文件）：

| 阶段 / 配置 | `qml-first-model` | `first-frame` | `qml-first-list` | `statx` 总调用 | `statx` 内核耗时 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 修复 `.dae-tag-probe` 前 · `DAE_LAZY_METADATA=0` | 882.72 ms | 883.71 ms | 972.97 ms | 241,494（含自重载二次扫描） | 5.75 s |
| 修复 `.dae-tag-probe` 前 · `DAE_LAZY_METADATA=1` | 305.98 ms | 310.24 ms | 388.44 ms | 121,370（含自重载一次全量扫描） | 2.68 s |
| 修复后 · `DAE_LAZY_METADATA=0`（eager） | 860.87 ms | 861.93 ms | 954.90 ms | **121,493** | **2.89 s** |
| 修复后 · **`DAE_LAZY_METADATA=1`（视口优先）** | **296.47 ms** | **299.87 ms** | **381.41 ms (−60.1%)** | **1,515 (−98.8%)** | **0.094 s (−96.7%)** |

说明：修复 `.dae-tag-probe-<pid>` 误重载后，eager 单次冷进入为 121,493 次 `statx`；开启视口优先懒元数据后总 `statx` 降至 1,515 次（含应用/Qt 启动、512 行 head 与首屏 ±128 缓冲），首列表绘制由 954.90 ms 降至 381.41 ms（−60.1%）。

**待真机复核**：安装 `.deb`/`.rpm` 后执行 `pkaction --action-id org.dae.filemanager.pkexec.run --verbose` 及真实 Polkit 弹窗文案/`auth_admin_keep` 校验与大目录提权传输 UDS 进度/暂停/取消；在支持 `chattr +i`/`+a`、SELinux 与 Snapper Btrfs 配置的宿主机验证属性警示与历史版本跳转；在安装 `kdeconnect-cli` 或可用邮件客户端的环境验证分享动作与用户字体安装后 `fc-list`；以及在 Dolphin/Nautilus 共享同一回收站时验证目录大小与排序一致性。

## 10. P3 实施与验证记录（2026-12-31）

### 10.1 改动摘要

- **AppStream 元数据与 CI 静态校验**：
  - 新增 `packaging/qt/org.dae.filemanager.metainfo.xml`（AppStream 1.x `desktop-application`、`id` 与 Polkit 对齐为 `org.dae.filemanager`、`launchable` 指向 `dae.desktop`、中英文 `<summary>`/`<description>`、`<branding>` 主题色、`oars-1.1` 内容分级及 `0.6.0`/`0.5.0` 发布记录），安装到 `/usr/share/metainfo/`（`.deb`/`.rpm`/AppImage/AUR/Flatpak 均覆盖）。
  - `.github/workflows/qt-check.yml` 与 `.github/workflows/release.yml` 均新增 `appstream`、`desktop-file-utils`、`libxml2-utils` 依赖并执行 `desktop-file-validate`、`xmllint --noout` 与 `appstreamcli validate --no-net`。
- **Linux `aarch64` 构建腿、AppImage 打包与既有 CI 缺陷修复**：
  - `.github/workflows/release.yml` 的 `plan` 作业结构化输出 `os`、`qt_host`、`qt_arch`、`rust_triple`、`zig_arch`、`zig_sha256`、`deb_arch`、`rpm_arch`、`appimage_arch`，新增 `linux-aarch64`（`ubuntu-26.04-arm` + Qt `6.12.1` `linux_arm64`/`linux_gcc_arm64` + Zig `0.17.1` `aarch64` + 官方 SHA-256 校验），并同步扩展 `workflow_dispatch.inputs.platform_key`。
  - 修复 `release.yml` 两处既有遗漏：补充 `libwayland-dev` 构建依赖，以及在 RPM `%files` 中补上 `/usr/share/xdg-desktop-portal/portals/dae.portal`（与新增的 `/usr/share/metainfo/org.dae.filemanager.metainfo.xml` 一并加入 `.deb`/`.rpm` 载荷断言）。
  - 新增 `packaging/qt/AppRun`（直接 `exec "$HERE/usr/lib/dae/dae"`，避免将 `LD_LIBRARY_PATH`/`QT_PLUGIN_PATH` 泄露至内置终端或外部子进程）；`release.yml` 基于已校验 `$staging` 调用 `appimagetool-<arch>.AppImage --no-appstream` 生成 `dae-<version>-{x86_64,aarch64}.AppImage`，解包校验核心载荷与 `ldd`，并在 `qt-feed` 上传至 draft release。
  - 更新 `scripts/aqt-per-arch.py` 顶部 docstring，注明 Linux `x86_64` 与 `aarch64` 均不受 Windows 专属 `win64_msvc*` 子目录拆分影响。
- **AppImage / Flatpak 运行态感知与安全防护**：
  - `crates/dae-core/src/package.rs` 新增 `is_flatpak()` / `appimage_path()`（含纯函数 `is_flatpak_with` / `appimage_path_from` 与单测），保持 Windows MSIX `is_packaged()` 语义不变。
  - `crates/dae-core/src/update/install.rs` 在 Flatpak 或 AppImage 运行态下返回 `None`，禁用便携 zip 覆写自更新。
  - `crates/dae-qt/src/linux_desktop.rs` 新增 `effective_exe()`（优先使用外层 `APPIMAGE` 路径而非 `/tmp/.mount_*`），在 Flatpak 下跳过桌面入口与图标注册及动作刷新。
  - `crates/dae-qt/src/default_manager.rs` 在 Linux 下 `current_exe()` 优先 `appimage_path()`；Flatpak 下 `status_now()` 返回 `supported: false`、`refresh()` 早退、`set()`/`unset()` 返回 `FileSystemError::Unsupported`。
- **AUR 与 Flatpak 分发模板及文档**：
  - 新增 `packaging/aur/dae-bin/PKGBUILD`（解包官方 `.deb`，`bsdtar` 兼容 zstd/xz）、`packaging/aur/dae/PKGBUILD`（源码编译并链接系统 Qt 6）及 `packaging/aur/README.md`。
  - 新增 `packaging/flatpak/org.dae.filemanager.yml`（`org.kde.Platform//6.12`，敏感权限 `--own-name=org.freedesktop.FileManager1` 与 `--talk-name=org.freedesktop.Flatpak` 默认注释关闭）及 `packaging/flatpak/README.md`（完整记录 `filesystem=host`、UDisks2/GVfs、`pkexec` 不可用、内置终端与 Portal 后端限制及提交 Flathub 前待办）。
  - 同步更新 `docs/packaging.md` 与 `README.md`。

### 10.2 验证结果

| 命令 / 检查 | 结果 |
| --- | --- |
| `desktop-file-validate packaging/qt/dae-installed.desktop packaging/qt/dae.desktop` | 退出码 0（仅既有 `Categories` 提示，无错误） |
| `xmllint --noout packaging/qt/org.dae.filemanager.policy packaging/qt/org.dae.filemanager.metainfo.xml` | 退出码 0 |
| `appstreamcli validate --no-net packaging/qt/org.dae.filemanager.metainfo.xml` | 退出码 0（验证成功） |
| `appstreamcli validate --pedantic --no-net packaging/qt/org.dae.filemanager.metainfo.xml` | 退出码 0（验证成功） |
| `sh -n packaging/qt/AppRun`、`bash -n scripts/build-ghostty-vt.sh`、`bash -n packaging/aur/*/PKGBUILD`、`python3 -m py_compile scripts/aqt-per-arch.py`、`node --check scripts/qt-update-feed.mjs` | 全部通过（退出码 0） |
| YAML 文件检查（`.github/workflows/release.yml`、`qt-check.yml`、`packaging/flatpak/org.dae.filemanager.yml`） | UTF-8 无 TAB 检查通过；注：当前环境无 `PyYAML`/`bun`/`actionlint`/`yamllint`/`ruby`，待 GitHub Actions 解析校验 |
| `makepkg --printsrcinfo`（`packaging/aur/dae-bin` 与 `packaging/aur/dae`） | 均退出码 0；输出含 `arch = x86_64`、`arch = aarch64` 及对应 `source*`/`depends`/`optdepends` |
| `cargo test -p dae-core --lib package` | **3 passed / 0 failed**（含 Flatpak/AppImage 检测单测） |
| `cargo test -p dae-core --lib update` | **30 passed / 0 failed** |
| `QT_QPA_PLATFORM=offscreen cargo test -p dae-qt --lib linux_desktop` | **11 passed / 0 failed**（含 `effective_exe_prefers_appimage_path_over_mount`） |
| `QT_QPA_PLATFORM=offscreen cargo test -p dae-qt --lib default_manager` | **8 passed / 0 failed** |
| `QT_QPA_PLATFORM=offscreen cargo test -p dae-qt --lib` | **336 passed / 0 failed / 11 ignored** |
| `env DAE_QML_LINT=1 cargo build -p dae-app` | 通过（退出码 0；无新增警告） |

**待真机 / CI 复核**：GitHub Actions `ubuntu-26.04-arm` 首次运行 `release.yml`（`workflow_dispatch` `platform_key=linux-aarch64`）验证 Qt `6.12.1` `linux_gcc_arm64`、`libghostty-vt`、`linuxdeploy-aarch64`、`appimagetool-aarch64` 与 `.deb`/`.rpm`/`.AppImage`/`.zip` 载荷断言；以及在 Arch/CachyOS、Fedora Silverblue/SteamOS、Debian/Ubuntu ARM64 等干净环境中验证安装、启动、Wayland 渲染与卸载无残留。
