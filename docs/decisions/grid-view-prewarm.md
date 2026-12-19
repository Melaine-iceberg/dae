# 网格视图空闲预热、delegate 瘦身与 1 行 cacheBuffer

> **日期：2026-12-15 · 基线：`3840802` · 状态：已实施并实测（Windows 本机）**
> 上一条记录留下「切网格瞬间 38–44 ms 的 delegate 创建停顿」。用 PresentMon、临时 `Startup.mark` 探针和最小 delegate 对照复核后发现：旧数字混入了脚本在 `Ctrl` 与 `2` 之间 20 ms 的按键间隔，且把停顿归给 `cacheBuffer` 是错的——Qt 的缓冲 delegate 异步创建，真正阻塞首帧的是视口内约 31 个 delegate 的同步构造与视图切换级联。修复分两层：把 `cacheBuffer` 缩到 1 行并瘦身 delegate（降低稳态/后台成本），以及列表空闲 1 s 后预热隐藏网格（把首次切网格的 delegate 构造移出交互关键路径）。

---

## 1. 现象与归因

语料为本机 `K:/dae-listing-bench/`（`folders` 1,200 个目录、`png-only` 600 个 PNG、`images` 1,200 个图片文件），release 构建（opt-level 3 / fat LTO / QML AOT / 保留符号），窗口 1180×780、主屏 120 Hz。流程：列表启动、点击列表区域、`Ctrl+2` 切网格；PresentMon `--process_id` 采帧，`t_key` 在按下 `2` 前记录。

### 1.1 临时探针（已移除）拆出同步阻塞

在 `Shortcut` 前后、`GridView.onContentHeightChanged`、首个 delegate 与 `FileGrid.Component.onCompleted` 放 `Startup.mark`，release 构建读数：

| 阶段 | folders 1,200 目录 | png-only 600 PNG |
|---|---:|---:|
| 按键前 → 视图布局 | 2.11 ms | 2.01 ms |
| → 首个 delegate 完成 | 0.86 ms | 1.19 ms |
| → 其余 delegate + `FileGrid` 完成 | 10.04 ms | 12.65 ms |
| → 按键后（`FileList` 级联、隐藏列表 `model = null` 等） | 3.24 ms | 4.14 ms |
| **同步总计** | **16.25 ms** | **19.99 ms** |

debug 构建里把 delegate 从完整版换成只保留 10 个 `required property` 与宽高的最小版：同样 31 个 delegate 的创建阶段从约 10.5 ms 降到约 3.0 ms；逐项移除测得的净成本为缩略图块约 2.5 ms、两个文本约 1.7 ms、底板约 0.5 ms、`MouseArea` 约 0（剩余是 Qt delegate 模型与角色属性建立）。**delegate 内容不是缩略图或 `cacheBuffer` 的锅，而是每个可见 tile 的绑定/对象创建。**

### 1.2 纠正旧记录的两个误判

- Qt 文档明确说明 `cacheBuffer` 中的 delegate **异步创建**（`GridView.cacheBuffer`: “buffered delegates are created asynchronously”）。把 `cacheBuffer` 从 1200 px 缩到 1 行后，临时探针的同步总时长仍是 16.25 ms（folders）/19.99 ms（png-only），并未变慢或变快首帧；旧文把 38–44 ms 归给「154 个缓存 tile 一次性创建」不成立。
- 旧脚本的 PresentMon 帧间隔包含了合成按键时 `Ctrl` 按下与 `2` 按下之间的 20 ms `sleep`，以及空闲后第一帧唤醒；把 `t_key` 改记在按下 `2` 前，同一基线二进制 `3840802` 的「按键 → 首张网格帧」中位数是 **23.0 / 25.3 / 25.2 ms**（folders / png-only / images），不是 38–44 ms。`MsBetweenPresents` 的 37.9 ms 主要来自这段脚本间隔加同步阻塞，不是 154 个缓存 delegate。

## 2. 修复

### 2.1 `cacheBuffer` 1 行 + delegate 瘦身（降低后台与稳态成本）

- [`qml/FileGrid.qml`](../../qml/FileGrid.qml) 的 `cacheBuffer` 由固定 1200 px 改为 `root.tileHeight + root.gapY`（视口上下各 1 行）；`reuseItems` 保留。缓冲 delegate 从约 100 个降到视口附近，滚动时仍够池化复用；缩略图本来就由 `thumbWanted` 窗口单独门控。
- delegate 不再实例化 `FileIcon`（Loader + 内联 Component + 每 tile 的 known-folder 绑定），改为直接用 `image://fileglyph/` 和 `image://glyph/` 的 URL 缓存；缩略图卡、选中徽标、known-folder 标记三个内联 `Component` 上提到网格根；颜色/字号/圆角等 Theme 常量在网格根读一次；去掉 `Column` 包装，两个 `Text` 直接以锚点定位。外观与已知目录标记由截图比对保持一致。
- `FileGrid` 新增 `active` 属性：隐藏预热时把缩略图窗口绑定关掉，`onActiveChanged` 恢复/清空窗口并收起 ToolTip，避免预热触发图片解码。

### 2.2 空闲预热隐藏网格（把首次切换移出关键路径）

[`qml/FileList.qml`](../../qml/FileList.qml) 增加 `gridUsed` / `gridPrewarm` 状态和 1 s 空闲定时器：

- 仅当列表可见、`viewMode === "list"`、无搜索、有 tab 与模型、列表已读完（`!listingLoading`）、不在改名/拖拽、Flickable 未在移动时触发；触发时 `gridSurface.instantiate()` 并临时把 `gridPrewarm` 置真，让 `FileGrid.model` 在隐藏状态绑定到当前 listing。
- `FileGrid.active` 始终绑定 `viewMode === "grid"`：预热出的隐藏网格不会解码缩略图、不弹提示；真正切到网格时再把缩略图窗口打开。
- 在用户真正打开网格前，以下任一变化都会清掉 `gridPrewarm` 并把隐藏模型置空（销毁隐藏 delegate）：切换 tab、进入搜索、`modelReset`、`pathChanged`、切到 column 等非 list/grid 模式。这样**只在列表里浏览、从不打开网格的用户不会为目录导航支付隐藏网格重建成本**；导航结束后空闲 1 s，定时器会为新目录重新预热。
- 一旦真正切到网格，`gridUsed = true`，保留原先「网格加载后常驻并同步」的行为。
- 启动即处于网格模式时 `Component.onCompleted` 直接把 `gridUsed` 置真，不会多余触发列表预热。

> 2026-12-19 更新：`gridPrewarmTimer` 已改为一次性（`repeat: false`），`running` 同时要求 `!list.moving && !list.flicking`；Qt 6.12.1 下重复 Timer 在自身超时回调里停止，会让 `QQmlAnimationTimer` 以空动画列表被 `QUnifiedTimer` 持续驱动（列表空闲 CPU 9.2% → 0.0%）。原因与 Linux 实测见 [`idle-prewarm-timer.md`](idle-prewarm-timer.md)。

## 3. 实测结果

### 3.1 首次切换到网格的首帧延迟

同一 `switch5` 脚本（点击列表后 0.6 s，`t_key` 在按下 `2` 前），每个配置 3 次中位数（括号为三次）：

| 语料 | 基线 `3840802` | 仅瘦身 + 1 行 cacheBuffer | **加空闲预热（最终）** | 相对基线 |
|---|---:|---:|---:|---:|
| folders 1,200 目录 | 23.0 ms（16.2 / 23.0 / 23.1） | 21.2 ms（18.8 / 21.2 / 22.5） | **12.4 ms**（13.9 / 12.4 / 9.0） | **−46%** |
| png-only 600 PNG | 25.3 ms（26.3 / 24.7 / 25.3） | 24.6 ms（25.8 / 23.2 / 24.6） | **11.9 ms**（9.5 / 14.6 / 11.9） | **−53%** |
| images 1,200 图片 | 25.2 ms（25.7 / 25.2 / 24.8） | 24.6 ms（24.5 / 24.6 / 25.5） | **14.0 ms**（14.7 / 14.0 / 13.5） | **−44%** |

仅靠 delegate 瘦身和缩小 `cacheBuffer` 只省了 1–2 ms（可见 delegate 数量不变，绑定/对象创建仍同步）；预热把同步阻塞整体前移到空闲期，debug 探针里 folders 的 `key-before → key-after` 从 17.2 ms 降到 4.4 ms（png 6.3 ms），release 外部首帧延迟降到 9–15 ms 区间。

预热失效后也能恢复：debug 探针先等 folders 预热完成（37 个隐藏 delegate），导航到 png-only 后在 0.6 s 内没有产生任何 delegate 重建；再空闲 2.5 s 于新目录切网格，release 首帧延迟 13.4 ms，与初始目录预热后一致。

### 3.2 成本与副作用（显式取舍）

| 指标 | 不加预热 | 加预热 | 说明 |
|---|---:|---:|---|
| 稳定工作集（启动后 10 s，folders，单次） | 218.94 MB | 223.30 MB | **+4.36 MB** |
| 私有内存（同次） | 341.48 MB | 349.23 MB | **+7.75 MB** |
| 峰值工作集 | 388.77 MB | 387.41 MB | 启动峰值噪声内 |
| 列表空闲 CPU（png-only 启动后 4–6 s） | 0.016 s | 0.016 s | 预热已结束；隐藏缩略图未解码（`active` 门控有效） |
| 预热本身 | — | 约 13 ms（debug 探针隐藏 37 delegate 建立） | 发生于闲置期一次；导航后空闲 1 s 重新发生 |

代价是每个可见的 `FileList`（主窗格；分屏时两个窗格各自独立）在列表闲置后多保留一个隐藏网格及约 37 个 delegate 的内存；若用户从不打开网格，导航会销毁这批 delegate，不会长期占用。若内存预算收紧，可把 `gridPrewarmTimer` 去掉退回按需加载，首帧延迟回到 21–25 ms。

### 3.3 网格进入 CPU 与滚动

- 按 [`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md) §1 的流程（点击列表、`Ctrl+2`、等 1.2 s）复测单次：folders 进入阶段 CPU 0.109 s（旧记录基线）→ **0.062 s**；png-only 0.609 → **0.453 s**；images 0.484 → **0.469 s**。图片语料仍由可见缩略图解码主导；预热的 delegate 成本移到按键前的空闲期（见 §3.2）。
- 最终 release 在 images 语料上切网格后连续滚轮 2 s：**243 帧 / 2.024 s（120 fps）**，滚动期间无 >16.7 ms 帧间隔（仅输入到首帧的起步间隔）；连续滚轮手感与 1200 px 缓冲一致。快速连按 PageDown 在只保留 1 行缓冲时仍会出现 17–33 ms 的偶发间隔，这是缩小 `cacheBuffer` 的代价，若后续发现体感问题可单独调回 2 行。

## 4. 验证

- release（opt-level 3 / fat LTO / QML AOT）与 debug 构建均通过；`qmllint` 对 `qml/FileList.qml`、`qml/FileGrid.qml` 0 警告；`node scripts/a11y-audit.mjs --baseline` 返回 `0 known`。
- 截图确认预热后的 png-only 网格缩略图、已知目录（Documents/Downloads）标记、文件名/大小两行排版与基线一致；`fileGlyphUrl`/`knownFolderFor` 的 URL 缓存未触发 provider 错误。
- 视图循环（`Ctrl+3` column → `Ctrl+1` list → `Ctrl+2` grid 连续往返）无 QML 报错；窗口出现后 0.35 s（预热尚未触发）直接切网格也正常，走的是原按需加载路径。
- 空闲 CPU 与内存对照见 §3.2；导航失效探针见 §3.1。
- 复现入口：`target/profiler/switch5.py`（PresentMon 首帧延迟，可改 `DAE_EXE` 指定二进制）、`target/profiler/grid_enter.py`（进入阶段 CPU）、`target/profiler/memtest.py`（10 s 稳定内存）、`target/profiler/scroll_test.py`（滚轮/键盘帧间隔）；语料在 `K:/dae-listing-bench/`。

## 5. 何时重新考虑

- 若以后把 `FileGrid` delegate 做到明显更轻，或 Qt 提供可见 delegate 的异步孵化，可重新评估是否需要空闲预热（预热的内存换延迟可能不再划算）。
- 若列表导航时发现预热销毁/重建引起卡顿（尤其是文件监听频繁触发 `modelReset` 的目录），把 `gridPrewarmTimer` 的间隔调长或只在窗口不活跃时预热；或改成只预热首次目录、不随导航重复。
- 分屏模式下两个 `FileList` 会各自预热，内存约为单窗格两倍；若这是问题，可让 `FileList` 暴露 `prewarmEnabled`，由 `ShellWindow` 只给聚焦窗格打开。
