# AUR 打包模板

本目录提供两个面向 Arch / CachyOS / Manjaro（支持 `x86_64` 与 `aarch64`）的 `PKGBUILD` 模板：

| 目录 | 包名 | 构建方式 | 说明 |
| --- | --- | --- | --- |
| [`dae-bin/`](dae-bin/PKGBUILD) | `dae-bin` | 直接解包官方 Release `.deb` | 下载即装，自带 Qt 6.12 运行时（`/usr/lib/dae`），免编译 |
| [`dae/`](dae/PKGBUILD) | `dae` | 从源码 Tag 编译并链接系统 Qt 6 | 使用系统 `qt6-base` / `qt6-declarative` / `qt6-multimedia` / `qt6-shadertools` / `qt6-wayland` |

两个包均将真实可执行文件安装于 `/usr/lib/dae/dae`，通过 `/usr/bin/dae` 启动器转调，以保持与 `org.dae.filemanager.policy` 的 `org.freedesktop.policykit.exec.path` 一致。源码版不安装 `qt.conf`，因此系统 Qt 6 自动使用 `/usr/lib/qt6` 插件路径。

## 发版同步与推送流程

1. 将对应 `PKGBUILD` 的 `pkgver` 更新为目标版本号（与 Git tag `v<pkgver>` 一致），重置 `pkgrel=1`。
2. 在该包目录下生成真实校验和与 `.SRCINFO`（需要安装 `pacman-contrib` 与 `pacman`）：

   ```bash
   cd packaging/aur/dae-bin   # 或 packaging/aur/dae
   updpkgsums
   makepkg --printsrcinfo > .SRCINFO
   ```

3. 本地试装验证：`makepkg -si`，检查启动、Wayland 渲染、媒体预览与 `pacman -Rns` 卸载无残留。
4. 仅将 `PKGBUILD` 与 `.SRCINFO` 提交到 AUR 仓库（模板仓库中 `sha256sums*` 保留 `'SKIP'`，且不提交临时 `.SRCINFO`）。

## 可选依赖（Arch 包名）

- **媒体预览播放（GStreamer）**：`gst-plugins-base`、`gst-plugins-good`、`gst-plugins-bad`、`gst-libav`
- **提权文件操作**：`polkit`
- **可移动设备与加密卷管理**：`udisks2`
- **GVfs / MTP / SMB / SFTP 挂载**：`gvfs`
- **分享到手机**：`kdeconnect`
