# 扩展契约设计：WLX 预览器、WDX 自定义列与 WFX 评估

> 日期：2026-12-29 · 状态：WLX / WDX 已落地，WFX 暂缓实施
> 关联文档：[`../architecture-optimization.md`](../architecture-optimization.md)（阶段二 `--vfs-worker`、阶段三 `TaskScheduler`、阶段四扩展边界）

本文记录 `dae` 在阶段四引入的克制扩展契约（借鉴 Double Commander 四象限模型中的 WLX 与 WDX，以及 Yazi 的并发车道取消机制），并给出 WFX（外部 VFS）的评估结论与未来演进蓝图。

---

## 1. 设计原则

1. **默认零开销**：无扩展目录或无已启用扩展时，预览与目录列举均通过 `has_previewers()` / `has_columns()` 快路径零分配跳过。
2. **禁止 Shell 注入**：所有外部命令统一以 `Command::new(program).args(...)` 直接拉起，不做命令字符串拼接。
3. **有界与可取消**：全部外部扩展任务统一进入 `TaskLane::Extension`（默认并发 `2`），受 `CancellationToken`、超时（`100..=15000 ms`）与输出字节上限约束；取消或超时时立即 `kill()` + `wait()` 并放弃阻塞读线程 join，避免孙进程持有 stdout 管道导致卡死。
4. **安全隔离**：`extension.toml` 的相对命令路径禁止 `..` 越界逃逸扩展目录；HTML 预览输出经 `sanitize_preview_html` 清洗；自定义列 ID 强制使用 `ext:<ext_id>.<col_id>` 命名空间，与内置列完全隔离。

---

## 2. 发现机制与清单（`extension.toml`）

- 扫描目录：优先读取环境变量 `DAE_EXTENSIONS_DIR`（非空时），否则为 `<config_dir>/extensions`。
- 目录布局：仅扫描一级子目录 `*/extension.toml`；目录缺失时安静返回空列表。
- 版本门禁：`apiVersion = 1`；非法 TOML、非法 slug（`[a-z0-9]` 开头、长度 `1..=64`、字符集 `[a-z0-9._-]`、禁止 `..`）、重复扩展/列 ID、跨平台不匹配或命令不可用均记日志跳过，不阻断启动。

```toml
apiVersion = 1
id = "sample-ext"
name = "Sample Extension"
version = "0.1.0"
description = "Demo WLX/WDX extension"
enabled = true
platforms = ["linux", "macos", "windows"]

[[previewers]]
id = "summary"
name = "Demo Summary"
command = "python3"
args = ["preview.py", "%f", "%t", "%w", "%h"]
extensions = [".demo"]
categories = []
priority = 10          # > 0 覆盖内置预览；<= 0 作为十六进制回退前的兜底
outputFormat = "html"  # plain_text | markdown | html | json
timeoutMs = 3000
maxOutputBytes = 262144

[[columns]]
id = "lines"
label = "Lines"
width = 100            # 钳制 60..=420
align = "right"        # left | right
command = "python3"
args = ["columns.py"]
extensions = ["rs", "toml"]
categories = []
protocol = "batch_json" # batch_json | per_file_stdout
timeoutMs = 3000
```

---

## 3. WLX 预览器契约（`crates/dae-core/src/extensions/wlx.rs`）

- **Trait 接口**：`PreviewExtension`（`id` / `name` / `priority` / `matches` / `render`）。
- **占位符**：`%f`（完整路径）、`%d`（父目录）、`%n`（文件名）、`%t`（`dark` / `light`）、`%w` / `%h`（预览宽高）。
- **两级优先级**：
  - `priority > 0`（覆盖层）：在本地文件非目录预览开始前执行，按优先级降序取首个返回 `Some(PreviewOutput)` 的实现，命中即跳过内置正文探测。
  - `priority <= 0`（兜底层）：仅当内置预览器（文本、媒体、EXIF、Office、PDF、归档、字体、缩略图）均未认领时执行，先于二进制 hex dump 兜底。
- **输出格式与清洗**：
  - `plain_text`：纯文本等宽渲染。
  - `markdown`：复用 `preview_markup::render_markdown_blocks` 虚拟化渲染，并在右上角标注提供方名称。
  - `html`：经过 `sanitize_preview_html` 剥离 `<script>` / `<style>` / `<iframe>` / `<object>` / `<embed>` 及其内容、移除 `on*=` / `srcdoc` / `formaction` 属性并过滤 `javascript:` / `vbscript:` / `data:text/html` URI 后交由 QML `RichText` 渲染。
  - `json`：若为包含 `content` 字符串的对象，解析 `{ content, format, title }`；否则格式化 JSON 作为 `plain_text`。
- **取消语义**：`PreviewController` 将 `open_scope` / `preload_scope` 的 `CancellationToken` 透传至 `snapshot_cached` → `snapshot_body` → `run_wlx_preview`，切选即刻终止旧子进程且不写入快照缓存。

---

## 4. WDX 自定义列/元数据契约（`crates/dae-core/src/extensions/wdx.rs`）

- **Trait 接口**：`MetadataColumnExtension`（`descriptor` / `matches` / `fetch_batch`）。
- **命名空间与持久化**：`canonical_column_id` 生成 `ext:<ext_id>.<col_id>`；`settings::sanitize_columns` 在保留 5 个内置列规范顺序后，最多允许追加 16 个合法的 `ext:*` 列 ID，`sanitize_column_widths` 保持仅管理 5 个内置列，确保旧版 `settings.toml` / `views.toml` 完全兼容。
- **两种通信协议**：
  - `batch_json`（默认）：stdin 写入 `{"paths": [...]}\n` 后关闭，读取最多 `1 MiB` stdout JSON（兼容 `{"values": {"/path": "val"}}` 或扁平 `{"/path": "val"}`）。
  - `per_file_stdout`：按文件展开 `%f`/`%d`/`%n`，取首个非空修剪行（单格上限 256 字符），文件间检查 `CancellationToken`。
- **缓存与按需加载**：
  - `ColumnValueCache`（上限 `8,192` 条）以 `(column_id, path, mtime-size)` 为键缓存结果，支持 `invalidate_path`。
  - `DirectoryListModel` 新增 `ROLE_CUSTOM_VALUES`（`0x0120`）与 `request_custom_columns(first, last, column_ids)`（`SearchModel` 同步暴露空值角色保证共享 delegate 契约一致）；仅在本地目录存在启用自定义列时于可见范围定时器内异步派发至 `TaskLane::Extension`（`Priority::Low`）。

---

## 5. WFX（外部 VFS）评估结论与演进蓝图

### 5.1 当前结论：**暂缓运行时加载外部 WFX 插件**

理由：
1. `dae-core` 已内置覆盖 `local` / `smb` / `sftp` / `ftp` / `ftps` / `webdav` / `s3` / `cloud` / `rclone` / `archive` 的完整协议栈，短期无生态强需求。
2. 外部 VFS 涉及任意网络凭据、会话状态、缓存一致性、双向流式读写与大文件断点续传，过早开放第三方加载面会显著扩大攻击面与 ABI 维护成本。

### 5.2 未来启用时的技术蓝图

若后续出现明确生态需求（例如网盘插件市场、专用存储后端），应直接复用阶段二已验证的隔离基础设施：
1. **协议与隔离**：复用 `--vfs-worker` 的 NDJSON stdio RPC 协议与 `WorkerBackend` 客户端，不引入动态库（`.so`/`.dll`）进程内加载。
2. **URI 命名空间**：固定为 `ext+<ext_id>://<path>`，与内置协议完全隔离，禁止覆盖内置 scheme。
3. **能力协商**：启动握手返回阶段二定义的 `Capabilities` JSON，由 `vfs::capabilities_for_path` 统一暴露给传输引擎与 UI。
4. **凭据隔离**：临时密码/令牌经父进程受控匿名管道按会话下发，禁止通过命令行参数或环境变量传递；OAuth 刷新统一由父进程协调以避免多进程竞态。
5. **重开条件**：出现至少 2 个无法通过 `rclone` 或现有内置协议覆盖的高频存储需求，且用户明确要求独立分发安装时再启动实施。
