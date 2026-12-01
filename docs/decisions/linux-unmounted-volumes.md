# Linux 未挂载卷的列举与挂载：**已实施**

> 日期：2026-11-30 · 相关：`crates/dae-core/src/fs/{sidebar,drives,mounts}.rs`、
> `crates/dae-qt/src/{sidebar_model,system_watch}.rs`、`qml/Sidebar.qml`

## 问题

侧栏的卷列表来自 `sysinfo::Disks`，Linux 上就是 `/proc/self/mounts` 的每一行。
这满足了「已挂载卷」，但双系统机器上 Windows 的 NTFS 分区、以及插上后没有自动挂载的
U 盘都没有挂载点，于是：

- 侧栏完全不显示它们，用户没有入口去挂载；
- 设备的插入/拔出也不改变挂载表，`poll(/proc/self/mountinfo)` 不会唤醒，侧栏连刷新
  都不会发生。

GNOME Files 没有这两个问题，因为它向 udisks 要设备列表，而不是向挂载表要卷。

## 决定

1. **列举**：`list_disks_sync()` 保留已挂载卷，再追加 `lsblk --json --bytes` 中
   「有文件系统、没有挂载点」的块设备。`lsblk` 读的是同一份 udev 信息，标签和文件系统
   类型已在输出里，不需要再跑 `blkid`。
2. **过滤**：没有文件系统的分区、容器格式（LUKS/LVM/mdraid/swap）、EFI 系统分区、
   Windows 恢复分区、BIOS boot 与 MSR 不列为用户卷；整盘会递归走到它的分区。
3. **挂载**：行携带设备节点。点击未挂载行时 `drives::mount(device)` 调
   `udisksctl mount -b`，挂载点从工具回复或 `/proc/self/mounts` 取得；外壳通过
   `operation_finished` 的 `focus` 参数导航到该路径。卸载后行不消失，而是回到
   「未挂载」状态。
4. **事件**：`system_watch` 用 `notify` 递归监听 `/dev/disk`（udev 为每个文件系统和
   分区表项写链接）。一次插入会产生一串事件，合并 250 ms 后再刷新侧栏一次。

## 不做

- 不新增定时轮询：`linux-system-events.md` 的空闲零 syscall 测量仍然成立。
- 不用 `GVolumeMonitor`：它的挂载是异步 GLib API，需要一条 GLib 主循环；Qt 壳没有。
- 不给未挂载行「打开」：没有挂载点可打开；菜单只提供「挂载并打开」。

## 验证

- 在报告问题的双系统机器上运行 `list_disks_sync()`：输出 `/`、`/boot` 与
  `/dev/nvme0n1p3`（NTFS，未挂载）；EFI、MSR 与 Windows 恢复分区均被过滤。
- `fs::sidebar`、`fs::mounts`、`fs::drives` 的新用例覆盖 lsblk 树、系统分区过滤与
  `udisksctl` 回复解析。
- `DAE_QML_TYPEC=1 cargo build -p dae-app` 通过。

## 何时重新考虑

- 打包形态进入 Flatpak/Snap，`/dev/disk` 或 `lsblk` 在沙箱里不可见：改走 udisks2 的
  D-Bus `ObjectManager`，并用它的 `InterfacesAdded/Removed` 信号代替 udev 监听。
- 需要支持 BitLocker 密码输入、只读挂载或文件系统修复：这些属于 udisks 的挂载选项，
  现在的 `Mount` 调用没有暴露它们。

## 2026-12-01 更新：`lsblk` 已替换为 UDisks2

P0 第二项把上文第 1/3/4 条的传输层换掉了，过滤规则与交互不变：

- **列举**：`crates/dae-core/src/fs/udisks.rs` 通过进程级系统总线连接调用
  `org.freedesktop.DBus.ObjectManager.GetManagedObjects`，从 Block / Filesystem /
  Partition / Drive 属性直接构造 `DiskVolume`；`lsblk --json` 子进程与 JSON 解析
  删除。`IdUsage == "filesystem"` 取代了「有 fstype」判断，容器格式（LUKS/LVM/
  mdraid）由 udisks 自身的分类排除。
- **挂载/卸载/弹出**：`fs::drives` 的 Linux 动作直接调用 `Filesystem.Mount` /
  `Filesystem.Unmount` / `Drive.Eject`；`which("udisksctl")` 与回复行解析删除。
  系统总线不可达时才回退 `umount`/`mount`/`eject`。
- **事件**：递归 `/dev/disk` inotify 改为订阅 udisks2 的
  `InterfacesAdded`/`InterfacesRemoved`，不再有自读 `/dev/disk/by-*` 造成的
  access 事件回环；见 [`linux-system-events.md`](linux-system-events.md) 同日更新。
- **验证**：真实机器上未挂载的 `/dev/nvme0n1p3`（ntfs）仍出现在卷表；EFI、MSR、
  恢复分区、LUKS、loop 与已挂载卷的过滤由 `fs::sidebar` 单测覆盖。

因此「何时重新考虑」的第一条（沙箱里看不到 `/dev/disk` 或 `lsblk`）已是当前实现。
