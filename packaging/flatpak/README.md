# Flatpak Manifest 模板与权限模型评估

本目录提供 [`org.dae.filemanager.yml`](org.dae.filemanager.yml) 模板，用于评估 dae 在 Fedora Silverblue / SteamOS 等不可变发行版上的 Flatpak 分发形态。**当前阶段仅作为评估与参考模板，尚未作为官方发布渠道或提交 Flathub。**

## 权限模型与功能边界

| 能力 | 所需权限 | Flatpak 下的限制与风险 |
| --- | --- | --- |
| 浏览用户文件 | `--filesystem=host` | Flatpak 命名空间仍会排除 `/usr`、`/etc`、`/boot`、`/sys` 等宿主系统目录（宿主根位于 `/run/host`），与原生包行为不一致。 |
| UDisks2 / GVfs 挂载 | `--talk-name=org.freedesktop.UDisks2`、`--talk-name=org.gtk.vfs.*`、`--filesystem=xdg-run/gvfs:ro`、`--filesystem=xdg-run/gvfsd` | 可访问外部磁盘与 GVfs 会话；需关注沙盒权限提示与发行版 GVfs 套接字布局差异。 |
| 跨应用虚拟拖拽 | `--talk-name=org.freedesktop.portal.FileTransfer` | 可向其他沙盒应用传递文件句柄；`$XDG_RUNTIME_DIR/dae-drag` 对非宿主路径目标可能不可见，依赖 Portal 回退。 |
| **`org.freedesktop.FileManager1`** | `--own-name=org.freedesktop.FileManager1`（**默认关闭**） | 与宿主默认文件管理器抢占同一 D-Bus 名称，且在 Flathub 审核中属于敏感总线权限。 |
| **`pkexec` 提权文件操作** | 不可用 | 沙盒内无宿主 `pkexec`，也无法向宿主 `/usr/share/polkit-1/actions/` 安装 `org.dae.filemanager.policy`；提权操作在 Flatpak 中不可直接工作。 |
| **内置终端（`libghostty-vt`）** | 默认仅见沙盒 runtime | 要调用宿主 shell 与 CLI 工具必须授予 `--talk-name=org.freedesktop.Flatpak` 并改走 `flatpak-spawn --host`，这等价于允许逃逸沙盒，审核门槛高（**默认关闭**）。 |
| **`FileChooser` Portal 后端** | 不可用 | 无法写入宿主 `/usr/share/xdg-desktop-portal/portals/dae.portal`，不能作为系统级文件选择器后端。 |
| 设为默认文件管理器 / 自更新 | 应用内已自动禁用 | `dae-core::package::is_flatpak()` 检测到 `FLATPAK_ID` 或 `/.flatpak-info` 后会关闭便携 zip 自更新、跳过桌面文件注册并将 `default_manager` 标记为不支持。 |

## 提交 Flathub 前仍需完成的工作

1. **明确产品权衡**：决定内置终端是否接受仅在沙盒内运行、以及「不支持 `pkexec` 提权 / 宿主默认文件管理器注册 / Portal 后端」是否可作为 Flatpak 版本已知限制。
2. **离线构建依赖清单**：Flatpak Builder 与 Flathub 构建环境断网运行，需补齐：
   - 使用 `flatpak-cargo-generator` 从 `Cargo.lock` 生成 `cargo-sources.json`；
   - 将 `libghostty-vt` 源码包、`deps` 归档及 Zig 工具链以带 `sha256` 的 `archive` source 写入 manifest，避免构建期联网下载；
   - 替换本地开发用的 `type: dir` source 为正式 Release `type: git`（tag + commit）或源码 tarball；
   - 为 `org.kde.Sdk` 环境验证 `wayland-client` 与 `qt6-multimedia` 头文件/运行库完备性。
3. **验证与审核准备**：在 `flatpak-builder`（建议 `org.kde.Platform//6.12` 可用后）中完成构建、沙盒启动、Wayland 渲染、UDisks2 解锁/挂载与权限说明审查。

## 结论

在不可变发行版（Fedora Silverblue、SteamOS 等）上，若用户需要完整的宿主文件系统、内置宿主终端、`pkexec` 提权与系统级集成，优先推荐使用官方 **AppImage** 或通过 `toolbox`/`distrobox`/rpm-ostree 使用 **`.rpm`/`.deb`**；Flatpak 仅在明确接受上述沙盒限制并补齐离线构建源后再考虑正式发布。
