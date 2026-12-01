# Linux 系统状态与挂载卷：事件驱动：**已实测，已实施**

> **状态：已实施**（Linux 的 `crates/dae-qt/src/system_watch.rs`、
> `crates/dae-qt/src/platform.rs`；macOS 仍保留 2 秒轮询，Windows 一行未改）。
> 被测量机器：Ryzen 9 7940H / Arch / niri / xdg-desktop-portal 运行中。
> 测量入口：
> `cargo test -p dae-qt --lib -- --ignored --nocapture --test-threads=1 system_watch::tests`。

## 0. 结论先行

Linux 上两条常驻的 2 秒轮询线程被事件通道替换：

- **挂载卷**：`start_mount_watch` 阻塞在 `poll(/proc/self/mountinfo, POLLPRI|POLLERR)`；
  内核在挂载表变化时唤醒它，之后才计算
  [`disk_signature`](../../crates/dae-core/src/fs/sidebar.rs) 并通知 `Workspace`；
- **强调色**：`start_accent_signal` 用一条进程级 `zbus` 会话连接订阅
  `org.freedesktop.portal.Settings.SettingChanged`，只处理
  `org.freedesktop.appearance` / `accent-color`，解码与启动时的一次性读取共用
  `platform::portal::decode`。

实测：

- 空闲 6 秒（`QT_QPA_PLATFORM=offscreen`，跟踪 `openat`/`connect`）：
  - `/proc/self/mountinfo` 只打开 **1** 次（启动）；
  - `/proc/mounts` 与 `/dev/disk/by-label` 只在启动和初始签名时出现，之后 **0** 次；
  - 会话总线 `connect` 全部发生在启动段，之后 **0** 次。
  - 同样的 6 秒，旧实现会各执行 3 次（每 2 秒一轮）。
- 单轮旧轮询的成本（debug 构建，中位数）：`disk_signature` **约 0.4 ms**，
  `platform::accent()`（新建 D-Bus 连接 + `Read`）**约 0.8 ms**；即每 2 秒约
  1.2 ms、两个线程唤醒。
- 事件延迟：
  - 合成 mount 命名空间里 mount/unmount 安排在 0.3 s 后，
    `poll` 分别在 **0.304 s / 0.328 s** 返回；
  - 应用内 `strace` 显示 mountinfo 在挂载发生的同一毫秒被重新打开；
  - portal 信号从发出到解码回调 **约 0.7 ms**（debug，私有总线）。

## 1. 实测

### 1.1 空闲 syscall

`QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software timeout 6 strace -f -tt \
-e trace=openat,connect -o dae-idle.trace target/debug/dae`：

```text
mountinfo opens: 1
  88409 14:45:33.265977 openat(AT_FDCWD, "/proc/self/mountinfo", O_RDONLY|O_CLOEXEC) = 12
proc/mounts:
  88409 14:45:33.266019 openat(AT_FDCWD, "/proc/mounts", O_RDONLY|O_CLOEXEC) = 13   # 启动列举
  88428 14:45:33.276112 openat(AT_FDCWD, "/proc/mounts", O_RDONLY|O_CLOEXEC) = 22   # 初始签名
by-label: 2                                                                          # 同上
dbus connects: 3                                                                     # 全部在启动段
```

6 秒内没有第二次 `mountinfo`、`/proc/mounts` 或 `/dev/disk/by-label`。
旧实现每 2 秒调用一次 `disk_signature()`，其中 `sysinfo::Disks` 读
`/proc/mounts`、`udev_volume_labels()` 扫 `/dev/disk/by-label`；同一循环还会
`platform::accent()` 新建一条会话总线连接。

### 1.2 挂载事件唤醒

用户命名空间内（`unshare -rm`），mount 与 umount 都安排在 0.3 s 后：

```text
mount wait: 0.304s events=['0xa']       # POLLERR|POLLPRI
reopened handle: 0.502s events=[]       # 重开后正常阻塞
unmount wait: 0.328s events=['0xa']
```

同一测试确认了 `/proc/self/mountinfo` 的 poll 事件不会被 `read()` 清掉，
必须关闭并重新打开句柄才能重新等待——实现因此每轮都重新 `open`。

应用内 7 秒跟踪（3 秒时 mount 一个 tmpfs，5 秒时 umount）：

```text
 88325 14:45:18.376006 openat("/proc/self/mountinfo", O_RDONLY|O_CLOEXEC)   # 启动
 88325 14:45:21.103257 openat("/proc/self/mountinfo", O_RDONLY|O_CLOEXEC)   # mount
 88325 14:45:23.106239 openat("/proc/self/mountinfo", O_RDONLY|O_CLOEXEC)   # umount
```

每次事件后 `disk_signature()` 才运行，`/proc/mounts` 与 `/dev/disk/by-label`
只在对应时间点被打开；两次事件之间没有轮询。

### 1.3 强调色信号

`portal_setting_changed_reaches_the_accent_watcher` 启动私有 `dbus-daemon`
（最小配置，无 `<servicedir>`，不会激活真实 portal），模拟
`org.freedesktop.portal.Desktop` 依次发出：

1. `org.freedesktop.appearance` / `color-scheme` —— 被忽略；
2. `accent-color` / `(ddd)` `(0.2, 0.4, 0.6)` —— 解码为 `#336699`；
3. `accent-color` / `u32` 索引 `3` —— 解码为 `#3a944a`，端到端 **约 0.7 ms**。

测试同时固定了信号体 `(s namespace, s key, v value)` 的反序列化、sender/path
匹配规则和 `(ddd)`/索引两种载荷。

## 2. 实现

### 2.1 挂载卷：`poll(/proc/self/mountinfo)`

`start_mount_watch` 在专用线程里：

1. 打开 `/proc/self/mountinfo`；
2. 在打开**之后**计算 `disk_signature()`，与上一次比较，变化时
   `notify_volumes_changed()`；
3. `poll(fd, POLLPRI|POLLERR, -1)` 无限阻塞；
4. 任何返回（含 `EINTR`）都关闭句柄并回到 1。

把签名放在 `open` 之后关闭了竞态：若挂载恰好发生在签名与打开之间，下一次
poll 会立刻返回，随后重新计算签名即可看到变化；若发生在打开之后，poll 负责
唤醒。挂载表变化但可见卷集合未变（tmpfs、网络盘等被
`is_visible_file_system` 过滤，或普通写入只改变可用空间）时，签名相同，不发
通知。

### 2.2 强调色：portal `SettingChanged`

`listen_for_accent_changes` 建立一条长期 `zbus::blocking::Connection`，并在其上：

- `MatchRule`：`type=signal, sender=org.freedesktop.portal.Desktop,
  path=/org/freedesktop/portal/desktop,
  interface=org.freedesktop.portal.Settings, member=SettingChanged`；
- 初始值：在该连接上直接 `Read org.freedesktop.appearance accent-color`，与启动
  时 `platform_accent()` 共用 `portal::read`/`portal::decode`；
- 信号体反序列化为 `(String, String, OwnedValue)`，过滤 namespace/key 后解码；
- 值未变化时不回调；`None` 交给 `Workspace::apply_system_accent`，其既有语义
  是保留当前强调色；
- 会话总线或 portal 不可用时每 2 秒重连，同一失败序列只记一次日志（裸环境
  或用户命名空间里 `EXTERNAL` 被拒是正常情况）。

`system_watch::start` 在 Linux 上只启动这两条事件线程；macOS 仍走原
`start_accent_poll` + `start_volume_poll`，Windows 继续用注册表通知与
`WM_DEVICECHANGE`。

## 3. 正确性与回退

- `poll(/proc/self/mountinfo)` 自 Linux 2.6.30 起可用；事件后重开句柄是内核文档
  要求的重新武装方式。
- 事件通道失败不会退化成高频轮询：挂载路径重试间隔 2 秒；强调色只在整个
  会话总线不可用时重试，portal 缺席时匹配规则仍保留，portal 稍后启动即可收到
  信号。
- 信号解码与启动读取共用同一个函数，`(ddd)` 与 1-based 索引两种历史格式
  含义一致。
- Windows 与 macOS 行为不变；新增的 `libc` 依赖只在
  `cfg(target_os = "linux")` 下引入。

## 2026-12-01 更新：P0 之后的三处变化

上述测量与事件通道本身仍然成立；本轮只替换了每次事件之后的工作与设备通道：

1. **挂载事件的签名**：`start_mount_watch` 不再调用
   `sidebar::disk_signature()`（`sysinfo` + udev 标签 + 未挂载卷）。它比较新的
   `sidebar::mount_signature()`——只读 `/proc/self/mounts` 并取设备 / 挂载点 /
   文件系统三元组。整张卷表由被唤醒的 `SidebarModel::refresh()` 构建一次，消除
   同一变化周期里 `lsblk`/UDisks2 的重复查询。
2. **设备插拔**：`/dev/disk` 的递归 inotify watch 已删除，改为订阅系统总线上
   `org.freedesktop.UDisks2` 的 `InterfacesAdded` / `InterfacesRemoved`；事件仍
   合批 250 ms 后通知一次。没有自读回环，也没有每个 udev 链接目录一个 watch。
3. **D-Bus 握手**：启动强调色读取、强调色信号 watcher 与
   `org.freedesktop.FileManager1` 揭示共用 `platform::portal::session()` 的一条
   会话总线连接；连接失效后重拨。空闲期仍为 0 次 connect。
