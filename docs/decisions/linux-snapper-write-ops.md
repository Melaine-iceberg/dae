# Linux Snapper 快照写操作：创建、删除、恢复（第 3 轮第 3 步的后续）

> **日期：2026-12-09 · 状态：已实施（core + Qt/QML + 单测/构建/lint 验证）；真实 polkit 授权路径待桌面会话人工点一次确认**
>
> 前置：[第 3 轮](linux-filesystem-optimizations-round3.md)第 3 步已完成挂载/文件系统能力展示与 Snapper 只读浏览，明确把创建/删除/恢复留作后续。本文补上这一块。

## 1. 做了什么

属性对话框「文件系统」页在当前挂载被某个 Snapper 配置管辖时，多出写操作区：

- **创建快照**：可选说明文本 + 按钮 → `snapper -c <config> create --type single --read-only --print-number [--description <text>]`，返回新快照号并刷新列表。
- **浏览**：原有只读浏览保留（打开 `<mount>/.snapshots/<n>/snapshot`）。
- **恢复**：`snapper -c <config> rollback --print-number <n>`。这是 Snapper 的系统级恢复语义：把该快照记为默认并生成一个新的可写快照，**当前运行系统不动、重启后生效**。界面文案明确写了这一条。
- **删除**：`snapper -c <config> delete <n>`。

不在范围内（明确不做）：

- `undochange` 文件级恢复（需要双快照间文件选择 UI，与“恢复到某快照”不是同一语义）；
- 裸 `btrfs subvolume snapshot/delete`：绕过 Snapper 的编号、保留策略与 cleanup 就造子卷，会和 Snapper 的命名空间打架。所有写操作只走 Snapper CLI；
- 快照的 modify（改说明、设默认单独操作、类型转换）与 config 的增删。

## 2. 授权模型

- 默认走 **D-Bus 模式**：`snapper` → `snapperd`（root）→ polkit，用户在桌面上看到的是系统授权提示，应用不接触密码、也**不自己提权**（不用 `pkexec` 包一层 `--no-dbus`）。
- 仅当进程本身已是 root（`geteuid() == 0`）时加 `--no-dbus` 直连，避免 root 进程绕 snapperd 还要过 D-Bus。
- 常规读取路径（挂载事实、快照列表、配置解析）仍然零子进程；只有点击写操作才 fork `snapper`。

## 3. 安全门（fork 之前全部在 core 里校验）

实现在 `crates/dae-core/src/fs/mount_info.rs`（`snapper_command_args` / `snapper_write_target`）：

- **配置由路径解析，不信任 UI**：解析 `/etc/snapper/configs/*` 的 `SUBVOLUME=`，按挂载的 subvolume 精确匹配、其次挂载点匹配。无配置管辖该挂载 → 不提供写操作（`FsInfo.snapper_config = None`）。
- **配置名白名单**：单 token、ASCII 字母数字与 `_-.`、不得以 `-` 开头、不得为 `.`/`..` —— 它要成为 `-c <name>` 的参数。
- **快照号必须 > 0**：0 是正在运行的系统本身，删除/恢复一律拒绝；QML 传来的 double 在 Qt 层也要过正整数校验才进 core。
- **描述清洗**：trim、≤200 字符、无控制字符；不合规直接报错，不执行。
- **路径门**：挂载不存在、生挂载只读、或路径位于快照浏览树内 → 拒绝（快照管理只能从活动系统发起）。
- **argv 直连**：`Command::new(<PATH 中 stat 到的 snapper>)` + 数组参数，无 shell 拼接；stderr 原样带进错误信息，`--print-number` 的输出取最后一个数字行解析。
- **UI 二次确认**：删除/恢复按钮两段式（第一击变红“确认删除？/确认恢复？”，第二击才执行），切页/换条目自动解除；操作中（`snapshotBusy`，含 polkit 弹窗等待）全部按钮禁用。
- **代次隔离**：沿用属性控制器的 generation 约定，慢操作回来后若对话框已换条目，结果不写回新条目；成功后按同一代重新读取挂载事实刷新列表。

## 4. 验证（2026-12-09，本机 CachyOS/Btrfs）

- core 单测（`fs::mount_info` 17 passed）：配置目录解析与跳过规则、subvolume→挂载点两级匹配、argv 形状（含全局选项位置、`--no-dbus` 仅 root、空描述不传旗）、非法配置名/0 号/坏描述在 fork 前被拒、用假 `snapper` 脚本端到端验证 runner（记录 argv 与解析号码、失败时 stderr 透传）。
- 真实解析抽样（ignored 交叉核对测试）：`/` → `snapper_config=Some("root")`（`/etc/snapper/configs/root` 的 `SUBVOLUME="/@"`）；`/home`、`/tmp` → `None`。与 `snapper list-configs` 一致。
- Qt：`cargo test -p dae-qt --lib` 285 passed（含号码 double→u64 边界测试）；`cargo build -p dae-app` 通过。
- QML：`qmllint qml/PropertiesDialog.qml` 无新增警告（仅既有 import 类 5 条）；`bun scripts/a11y-audit.mjs --baseline` 通过（新按钮均有 Accessible 名称）。仓库 `lint:qml` 脚本在本机因 `qmllint qml` 目录参数失败，为既有环境问题，与本次无关。
- 全量 core：633 passed / 3 failed，3 个失败是第 3 轮已记录的既有 Windows 路径断言（`parent_of_derives_the_containing_directory`、`coverage_prefix_is_separator_aware`、`upsert_then_query_round_trips`）。
- **未实测**：真实 `snapper create/delete/rollback` 的 polkit 弹窗与执行需桌面授权代理在场，本轮用假 binary 验证了 argv/解析/错误路径；桌面人工点一次（创建→列表出现→删除）即可补齐该证据。
