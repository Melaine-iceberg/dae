# Linux Snapper 快照写操作：创建、删除、恢复（第 3 轮第 3 步的后续）

> **日期：2026-12-09 · 状态：已实施并实测（core + Qt/QML + 单测/构建/lint；本机经 pkexec + Noctalia polkit 授权，创建/删除/恢复三条链均真实执行成功）**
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

- **snapperd 不做 polkit 授权**（本机实证：snapperd 二进制无任何 polkit action/`CheckAuthorization`，`/usr/share/polkit-1/actions` 下也无 snapper 策略文件）。它只认配置里 `ALLOW_USERS`/`ALLOW_GROUPS`（外加 root），不通过就让 CLI 报 `No permissions.`，因此纯 D-Bus 模式在默认配置下必然失败。故执行流是：进程已 root → 直接 `--no-dbus`；否则先试 D-Bus（被 allow-list 覆盖时免密成功），权限拒绝时回退一趟 `pkexec --no-dbus` 拿系统 polkit 提示。授权在 snapperd 的动作执行前判定，被拒的那趟不创建/删除/恢复任何东西，重试安全。
- pkexec 拿不到 agent 时（126/127 或 `Not authorized`）错误会追加指引：从图形桌面会话内启动 dae，或把用户加进该配置的 `ALLOW_USERS`。注意从无图形会话的进程（如无头 shell 里 `setsid` 拉起的实例）发起的 pkexec 同样找不到对应会话的 agent——这类实例下请用 ALLOW_USERS，或由用户在自己桌面会话里启动 dae。
- 常规读取路径（挂载事实、快照列表、配置解析）仍然零子进程；只有点击写操作才 fork `snapper`（及可能的 `pkexec`）。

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

- core 单测（`fs::mount_info` 20 passed）：配置目录解析与跳过规则、subvolume→挂载点两级匹配、argv 形状（含全局选项位置、空描述不传旗）、非法配置名/0 号/坏描述在 fork 前被拒、假 `snapper`+假 `pkexec` 脚本端到端验证回退链（D-Bus 拒绝 → pkexec 重试成功、无 pkexec 时的错误文案、root 直连 `--no-dbus`）。
- 真实解析抽样（ignored 交叉核对测试）：`/` → `snapper_config=Some("root")`（`/etc/snapper/configs/root` 的 `SUBVOLUME="/@"`）；`/home`、`/tmp` → `None`。与 `snapper list-configs` 一致。
- Qt：`cargo test -p dae-qt --lib` 285 passed（含号码 double→u64 边界测试）；`cargo build -p dae-app` 通过。
- QML：`qmllint qml/PropertiesDialog.qml` 无新增警告（仅既有 import 类 5 条）；`bun scripts/a11y-audit.mjs --baseline` 通过（新按钮均有 Accessible 名称）。仓库 `lint:qml` 脚本在本机因 `qmllint qml` 目录参数失败，为既有环境问题，与本次无关。
- 全量 core：636 passed / 3 failed，3 个失败是第 3 轮已记录的既有 Windows 路径断言（`parent_of_derives_the_containing_directory`、`coverage_prefix_is_separator_aware`、`upsert_then_query_round_trips`）。
- **实测通过**（2026-12-09 本机）：图形会话内启动的实例点创建 → D-Bus 拒绝 → pkexec 回退 → Noctalia 弹窗授权 → `Snapshot #N created.`；删除、恢复（rollback）同样走通。首测的两次失败分别是启动环境污染（沙箱 `NoNewPrivs` 让 setuid 失效）与中文 locale 下拒绝信息匹配失败，均已修复（干净会话启动方式、`LC_ALL=C` 固定 + 中文变体匹配）。
