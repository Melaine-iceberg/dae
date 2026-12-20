# 决策记录

这个目录存放**已经做过判断的技术决策**，以及支撑那些判断的实测证据。
每份文档都应当能回答：「当时为什么这么定」，以及「如果情况变了，凭什么重新考虑」。

| 文档 | 状态 | 一句话 |
|---|---|---|
| [`idle-prewarm-timer.md`](idle-prewarm-timer.md) | **已实施并实测（2026-12-19），Linux 本机（Qt 6.12.1）** | 列表空闲 1 s 预热隐藏网格后 `QQmlAnimationTimer` 以空列表被 `QUnifiedTimer` 持续驱动，列表空闲 CPU 9.2%（`QSGRenderThread` 6.4%）—— `gridPrewarmTimer` 改为一次性并绑定 `!moving && !flicking` 后稳态 0.0%，隐藏网格仍照常预热（RSS +3.9 MB） |
| [`gtk-stack-pinned-by-upstream.md`](gtk-stack-pinned-by-upstream.md) | **已定案，等上游** | gtk/gio 被上游锁在 0.18 —— gtk 0.19 连依赖解析都过不去，实测证据在案 |
| [`completion-io.md`](completion-io.md) | **已实测否决，不改** | 文件 IO 换成 IOCP/io_uring —— 枚举无异步形态、小文件慢 12.6 倍、拷贝输给 `CopyFileExW`；harness 与原始数据在 `bench/io-backends/` |
| [`windows-directory-enumeration.md`](windows-directory-enumeration.md) | **已实测，已实施** | Windows 目录枚举补上 `FIND_FIRST_EX_LARGE_FETCH` —— 35,803 条目 24.2ms → **13.7ms**（-43%）、120,000 条目 -42%；首次绘制不变；harness 与原始数据在 `bench/listing-pipeline/` |
| [`listing-shell-costs.md`](listing-shell-costs.md) | **审计完成；第 1 项、§4 watcher 补丁、§5 批量选择/前缀、§6 选区表示、§10 可见视图按需、完成/交互式排序移出线程、终端输出按帧合并已实施，§7 次级清单未动** | 列表外壳的剩余开销 —— 枚举已到位（35,803 条 12.64 ms / 120,000 条 50.71 ms）；已修：完成时的整段重排（120,000 条 GUI 线程 **147.5 → 34.0 ms**，release 单测）、逐行拼路径的 `index_of_path`、watcher 变更按名字补丁（app 内冒烟）、全选/Shift/框选/前缀输入的逐行跨 FFI（app 内冒烟）、选区进模型（delegate 读 `selected` 角色、`dataChanged` 只发变化的行、计数是属性、框选与历史恢复在模型里做；app 内冒烟）；§9 复测后：隐藏视图不再随 reset 重建（341 → 165 个 delegate），≥2048 行的完成排序移到 worker（120,000 条单轮 GUI 阻塞 94.5 → 13.0 ms），交互式改排序同样移到 worker（12 万条 60–100 → 单轮 12.8 ms），终端输出按帧合并（10 万行 CPU 3.09 → 2.30 s）；未做：§7 的次级清单 |
| [`listing-selection-costs.md`](listing-selection-costs.md) | **已实施（2026-12-15），Windows 本机验证** | 选区摘要与可见行标签补丁不再扫描整张行表 —— 复用 `Selection` 已有的索引（120k 行单行汇总 debug 0.598 ms → 0.0006 ms）；`request_tags` 带行下标，`adopt_tags` 校验后只改可见行（30 条标签补丁 36.78 ms → 0.048 ms），全量标签读取与行重排仍走原回退路径 |
| [`thumbnail-wic-png-decode.md`](thumbnail-wic-png-decode.md) | **已实施（2026-12-15），Windows 本机验证** | PNG 缩略图改走 WIC 解码（Qt 的 PNG 插件不支持 `ScaledSize`）—— 1024×1024 PNG 9.7 → 6.9 ms、1240×600 6.2 → 3.3 ms；网格向下滚动 CPU cycles −19%，像素与 Qt 逐字节一致；非 PNG、16-bit、失败与系统缩略图兜底仍走原路径 |
| [`thumbnail-jpeg-exif.md`](thumbnail-jpeg-exif.md) | **已实施（2026-12-15），Windows 本机验证** | JPEG 本地缩略图优先读 EXIF 内嵌缩略图（Orientation 与 Qt 逐像素一致，≤1.5× 放大）—— 2048×2048 JPEG 101 px 缩略图 11.6 → 0.27 ms、228 px 高 DPI 0.33 ms；网格向下滚动 CPU cycles −76%，缺失/损坏/过小回退原 `QImageReader` 路径 |
| [`thumbnail-video-windows.md`](thumbnail-video-windows.md) | **已实施（2026-12-15），Windows 本机验证** | Windows 视频缩略图改走 D3D11 硬解 `IMFSourceReader` + `%LOCALAPPDATA%` 私有 RGBA 缓存 + 2 线程异步 provider —— 30×4K 冷生成 1704 ms（CPU 1.2 s，旧 Shell 串行约 4.6 s），1080p 569 ms，缓存命中 0.05–0.14 ms；H.264 ≤4096/无旋转之外的视频与失败仍回退 Shell |
| [`p1-integrations.md`](p1-integrations.md) | **已实施（P1）** | 驱动器动作自己做、格式化交系统；自定义动作走 argv 不走 shell；状态中心进程内记录 200/持久化 50；会话存路径与几何不存选区；RAR/ISO 只走外部工具；FTP/FTPS 用 8 连接池避免同服务器复制自锁；WebDAV 可读可改但上传缺 `finish()` 钩子 |
| [`file-tags-storage.md`](file-tags-storage.md) | **已实施（P0）** | 标签两层存储：文件流（ADS/xattr）负责随文件移动，分片 JSON 索引负责 `tag:` 搜索/计数/排序；卷能力探测一次，失败即索引模式并告知用户 |
| [`tag-index-integrity.md`](tag-index-integrity.md) | **已实施（2026-11-07）** | 索引条目记文件身份（Windows 卷序列号+文件索引，Unix `dev:ino`）：dae 内改名直接迁移，dae 外改名在读取时找回，路径复用不继承旧标签；重建索引只遍历索引、损坏分片隔离；定义导入按 id 合并 |
| [`search-index.md`](search-index.md) | **已实施（2026-11-07）；MSIX 形态未验** | 平台索引只做候选源：名字与过滤器仍由遍历那套规则裁；Windows 走 ISearchQueryHelper + CollatorDSO（列是 VARIANT，取 ItemUrl），Linux 走 tracker3/baloo；失败即退回遍历 |
| [`network-discovery.md`](network-discovery.md) | **已实施（2026-11-07）** | 侧栏网络段用 1.5 s 一次性 mDNS 探测而不是常驻守护；只取实例名/主机/端口，不读 TXT（广告方写的东西不进对话框）；按协议+主机+端口去重，失败即空表 |
| [`sftp-host-key-tofu.md`](sftp-host-key-tofu.md) | **已实施，未对真实 sshd 验证** | SFTP 之前接受任何主机密钥 —— 改为按用户 `~/.ssh/known_hosts` 的 `accept-new`：首次记录、变更即拒、记不下来也拒 |
| [`transfer-control.md`](transfer-control.md) | **已实施（2026-11-09）** | 暂停/取消/限速挂在操作上而不是窗口上；本地 `fs::copy` 不可中断，故暂停在条目边界生效，只有设了限速才走 256 KiB 分块；续传判据是「长度相同且目标不旧于源」，单文件字节续传留给下一步 |
| [`permission-failures.md`](permission-failures.md) | **已实施（2026-11-09），macOS 未真机验证** | 提权的是**一次操作**不是应用（job 文件 + `--elevated-job` 子进程，job 限定在用户配置目录内）；「拒绝访问」的另一半答案是占用者查询，Windows 走 Restart Manager、Linux 扫 `/proc/*/fd`、macOS 用 `lsof`，只接到错误文案上 |
| [`glyph-source-solar.md`](glyph-source-solar.md) | **已实施（2026-11-13），Windows 本机验证；渲染器已被 `ui-glyph-raster-cache.md` 取代** | 界面字形改用 Solar Icons `linear`（`@solar-icons/static@2.5.0`，MIT）：65 个标记的路径数据进 `qml/solar-marks.json`；描边仍是 ≤16 dp 恒 1.2 设备像素、文件夹仍是 30 % 填充 + 描边；mac 三色灯与 `diamond` 留自绘；解析器补全 SVG 语法（`A` 圆弧按端点→圆心切贝塞尔） |
| [`file-glyph-raster-cache.md`](file-glyph-raster-cache.md) | **已实施（P2，2026-11-14），Windows 本机验证；DriftSheet 已于 2026-11-15 删除** | 列表行字形从每行 Canvas 改为 C++ `QQuickImageProvider` 栅格缓存：`image://fileglyph/<family>?size=&ink=&fc=`，20 单位网格由 `QPainter` 绘制，`QCache` 键为 `family|edge|ink|tint`（64 项）；`FileIcon.qml` 行内只剩一个 `Image`；网格、分栏、冲突卡片与预览也已改用 `FileIcon` |
| [`ui-glyph-raster-cache.md`](ui-glyph-raster-cache.md) | **已实施（2026-11-15），Windows 本机验证** | 界面字形也从每图标一个 `Canvas` 改为栅格缓存：`image://glyph/<kind>?size=&dp=&ink=&wash=`，Solar 路径数据在 `qml/solar-marks.json`，SVG 解析与 `QPainter` 绘制搬到 `crates/dae-qt/cpp/solar_marks.cpp`，`QCache` 键为 `kind|edge|dp|ink|wash`（128 项）；`Glyph.qml` 只剩一个 `Image`，分栏 delegate 的 chevron 随之落盘；描边补偿与剪影填充逐字保留 |
| [`engine-qt-quick.md`](engine-qt-quick.md) | **方向已定，四组门槛全过（§5.1–§5.4）；Qt 壳已覆盖浏览/标签/终端/搜索/预览/压缩包/文件图标（§4.3–§4.7）；图标接入后 12 万行复测通过（§5.1.1）** | 引擎从系统 WebView 换成 Qt Quick（QML 视图 + cxx-qt 的 Rust 后端）—— 结构性理由：每 tab ~200 MB PSS、WebView2 占冷启动 63–65%；12 万行列表实测工作 p95 最差 5.68 ms、PSS 峰值 123.7 MB（全 CJK）；画真实图标后同会话 A/B 的 work p95 1.60–1.66 ms、PSS +3–4 MB；IME 214 项检查全过；无边框 + Mica + 自绘标题栏 63 项检查全过；第二个窗口撕出最差 76.82 ms、PSS 增量最差 13.74 MB（热态 5.1–6.2 MB）、关闭后私有提交不增长；Qt 壳已跑通真实配置/列举/标签撕出/终端/搜索/预览/压缩包/回收站/设置，图标与系统缩略图走 `dae-core`；连接管理、深链、更新链路与旧壳退役已在 §9.13–§9.17 记完（MSIX 版「设为默认文件管理器」已知不生效，§9.15）。**迁移收尾：`main` 即 Qt 壳，Tauri 壳留档在 `tauri` 分支（§9.18）** |
| [`linux-performance-opportunities.md`](linux-performance-opportunities.md) | **第 1 轮已完成并实测；清单已清空** | Linux 平台专属性能优化机会清单（第 1 轮）：汇总 `getdents64`+`statx(dirfd)` 列举、图标免 PNG 往返与主题缓存、索引递归 `inotify` 避开忽略目录/`fanotify`、缩略图缓存直读与 `pidfd_open`、替换 2 s 卷/强调色轮询为 `poll(/proc/self/mountinfo)`/`zbus` 信号、直读 `.trashinfo`、标签按 `st_dev` 分片与单次 `getxattr`、`/proc` UID 过滤、`FICLONE`/`posix_fadvise`，以及按需 Alpha 与 Clang+PGO+BOLT 训练覆盖 |
| [`linux-performance-opportunities-round2.md`](linux-performance-opportunities-round2.md) | **P0–P3 已落地并实测（2026-12-01）** | Linux 平台专属性能优化机会清单（第 2 轮，`6cbdd7d` 基线）：移除启动同步 `xdg-mime` 与 `lsblk`/递归 `/dev/disk` 监听（改直连 UDisks2 D-Bus）、修正终端/打开/Wayland 多余探针、Linux 目录图标改回 512 槽共享缓存、标签去多余 `stat`/堆分配、缩略图早短路、`file_index` 合并单次并行遍历、`operations`/`properties` 下沉 `dirfd`+`unlinkat`/`copy_file_range`、搜索 `mmap`/哈希 `fadvise`，以及 `lld` 版本护栏、CI 从 apt.llvm.org 安装 LLVM 23 与自然负载 PGO/BOLT A/B（bfd→lld 重链接 −14.2%，BOLT 动态指令 −1.4%，启动无可测收益） |
| [`linux-performance-opportunities-round4.md`](linux-performance-opportunities-round4.md) | **P0-1、P0-2、P0-3（去并发部分）已实施并实测（2026-12-20）；P0-3 全卷索引边界待产品取舍；P1 未动** | Linux 平台专属性能优化机会清单（第 4 轮，`38c3e80` 基线）：inotify 掩码去掉 `IN_OPEN`/`IN_CLOSE_WRITE`（2,000 次 open 事件 2,000 → 0，2,000 次写入 7,470 → 索引 0）；索引 watcher 忽略 Data/Metadata Modify 并按 burst 合并事务（2,000 Create 138.15 → 7.75 ms，17.8×）；首次搜索的 `ensure` 移到前景 walk 之后（60,001 文件 18.23 → 16.18 ms，−11.3%）；P1 列名称搜索快走/侧栏 `for_path` 放大/缩略图系统池/索引 crawl 分配 |
| [`linux-snapper-write-ops.md`](linux-snapper-write-ops.md) | **已实施并实测（2026-12-09）** | Snapper 快照写操作（第 3 轮第 3 步只读浏览的后续）：属性「文件系统」页按 `/etc/snapper/configs` 的 `SUBVOLUME` 解析管辖配置后，可创建（只读 single + 可选说明）、删除、恢复（`rollback` 设默认、重启生效）；snapperd 不做 polkit 授权（仅 `ALLOW_USERS`），故 D-Bus 被拒时回退 `pkexec --no-dbus`；argv 全校验，删除/恢复两段式确认；创建/删除/恢复已经本机经 Noctalia 授权真实走通 |
| [`linux-unmounted-volumes.md`](linux-unmounted-volumes.md) | **已实施（2026-11-30）** | 侧栏卷列表补上未挂载块设备（双系统 Windows 分区、未自动挂载的 U 盘）——`lsblk` 列举、`udisksctl` 挂载、`/dev/disk` 事件刷新；不引入轮询 |
| [`windows-performance-opportunities.md`](windows-performance-opportunities.md) | **P0–P3 已实施并验证（2026-12-02，§10–§13，含 clang-cl C++ PGO）** | Windows 平台（NTFS 与 ReFS / Dev Drive）专属性能优化与适配清单：汇总已落地基线（`LARGE_FETCH`、`CopyFileExW`、USN、ADS、直读 `$Recycle.Bin`、Restart Manager 等），梳理 ReFS 128 位 File ID 在 `usn.rs`/`tags.rs` 的兼容缺口、大文件复制原生回调与块克隆、`FIND_FIRST_EX_LARGE_FETCH` 复用、卷能力直读、图标去 PNG 往返及仅 NTFS 可用的 `ReadDirectoryChangesExW` 分流边界 |
| [`windows-optimization-opportunities.md`](windows-optimization-opportunities.md) | **P0–P3 已实施（2026-12-08，`774be92`/`7b3513d`/`d85ac2c`/`7110021`）；功能/安全项复核见文档 §6（2026-12-18）；剩余后端机会见 [`backend-performance-opportunities.md`](backend-performance-opportunities.md)** | 延续上一轮的 Windows 专项优化全景清单（性能、文件系统与 Shell 生态）：盘点 USN 首搜回退漏洞/Cursor 持久化/ReFS 混合索引、回收站还原/撤销脱离慢速 `trash::os_limited::list()`、Cloud Files 防误触发水合、右键 `EnumSubCommands()`/`IContextMenu`、OLE 虚拟文件拖放、异步分享/`SHOpenFolderAndSelectItems`、`system_watch` 并入主消息循环、WSL 零进程注册表枚举及 UAC 命名管道与 MSIX 清单增强 |
| [`backend-performance-opportunities.md`](backend-performance-opportunities.md) | **§1–§5 已实施并验证（§1 2026-12-16 见文档 §9；§2 2026-12-17 见文档 §10；§3 2026-12-17 见文档 §11，真实 C: release 提权 USN 首扫 39.14 s / 峰值 105.2 MB、真实 ReFS journal 与 K: ReFS 并行 crawl 均已通过；§4 2026-12-17 见文档 §12；§5 2026-12-17 见文档 §13，SMB/SFTP/FTP 偏移续写与完成刷新，SFTP 续传重复字节 0、混合负载 −22%）；§6 已实测收口（2026-12-17 见文档 §14）** | `dae-core` 与 Qt 桥接层的后端性能机会：§1 文件索引名字查询已落地（`name_folded`/`path_folded` + FTS5 trigram `detail=none` + 只读连接，80 万行无命中查询 118 ms → 0.32 ms、写不被查询阻塞）；§2 图片缩略图 DAE1 持久缓存（键含 path/目标框/mtime/size/解码器版本，BGRA 直存）与 6 线程图片池/2 线程系统池（1,200 图重启进入 CPU 0.33→0.11 s、滚动 1.16→0.45 s，滚动 0 次 >16.7 ms）；§3 USN 两遍分批可续扫（`sweep_dirs`/`sweep_scans` 持久化进度，Pass 1 只留目录、Pass 2 流式写文件；300k 合成节点峰值 138.5→43.4 MB、耗时 15.89→9.18 s；真实 C: 提权 release 首扫 39.14 s / 1,008,793 行 / 峰值 105.2 MB、warm 0 ms，K: ReFS journal 128 位 V3 增量通过）与 ReFS 并行 `FindEntries` crawl（真实 ReFS 并行 crawl 已在非提权 K: 临时子树补测通过）；§4 有界未过滤行缓存 + worker 内存重过滤（≤150k 行/64 MiB，差量落盘保留选区/滚动；120k 本地筛选 86–123→24–79 ms，SFTP 8,080 项 3.3–4.8 s→5–45 ms、动作窗口网络请求 1–2→0）；§5 传输 Job 按 backend/host/port 分组（每组 1，本地不分组；混合负载 504→395 ms）与 SMB/SFTP/FTP 按偏移续写、flush 返回服务端最终错误（SFTP 8 MiB 文件 3 MiB 半成品续传重复前缀 0 字节）；其余：QML 视图层；§6 watcher 补丁规划 64 新子项 315→5.4 ms（`stat_named_children` 0.60 ms vs 重读 80.3 ms）、标签每批 608→50 ms，PTY 缓冲 64 KiB 与 16 KiB 无差异（保留 16 KiB） |
| [`qml-performance-opportunities.md`](qml-performance-opportunities.md) | **P0–P3（Step 1–6）已实施并构建/运行验证（2026-12-02）** | 前端 QML 性能优化与 Qt 6.12 现代特性机会清单：汇总已落地基线（主视图 `reuseItems`、`LazySurface`、光栅图标缓存、RHI `dae.m3`、`qmlcachegen` AOT），P0 已完成遗漏 `ListView` 复用补齐与 `onPooled`/`onReused` 防护、`Glass.qml` 内部懒加载及 `Workspace.activeTransferTargets`/汇总标量解耦 `JSON.parse`；P1–P3 待分步推进 `FileList` 行内 `TextMetrics`/`renameWell` 瘦身、`Text.PlainText`/`preferShaping: false`、`DelegateChooser` + `TreeView` + Qt 6.10+ `SortFilterProxyModel`、残余 `Canvas`/`QRangeModel` 及 AOT 类型覆盖率提升 |
| [`idle-shimmer-animation.md`](idle-shimmer-animation.md) | **已实施并实测（2026-12-15），Windows 本机验证** | 空闲时的 8 条 Shimmer 动画让应用以 120 fps 持续提交帧、空闲 CPU 约占单核 11% —— 将骨架屏 `Shimmer.running` 绑定到 `skeletonRows.visible` 后，空闲时 PresentMon 采到 0 帧、CPU 降至 0.6%（8 s 0.875 s → 0.047 s）；`qmlprofiler` 的常驻 `animationcount` 8 → 0（启动瞬态后） |
| [`grid-offscreen-thumbnails.md`](grid-offscreen-thumbnails.md) | **已实施并实测（2026-12-15），Windows 本机验证** | 网格 `cacheBuffer` 内的离屏 tile 也立即请求缩略图 —— `FileGrid` 只对视口上下各 1 行预取范围激活缩略图 `Loader`：1,200 张图片目录进入网格 CPU 0.984 s → 0.484 s（−51%），进入阶段 >16.7 ms 掉帧 9 → 3 次（无 39.5 ms 尖峰）；PNG-only 0.969 → 0.609 s；滚动全部图片总 CPU 不变 |
| [`grid-view-prewarm.md`](grid-view-prewarm.md) | **已实施并实测（2026-12-15），Windows 本机验证** | 首次切网格停顿纠正为视口内 ~31 个 delegate 同步构造（旧 38–44 ms 含脚本 20 ms 按键间隔，`cacheBuffer` delegate 是异步的）—— delegate 瘦身 + `cacheBuffer` 1200 px → 1 行，并在列表空闲 1 s 后预热隐藏网格（`active` 门控缩略图、导航/搜索/tab 变化失效）：切网格首帧延迟 23.0/25.3/25.2 ms → **12.4/11.9/14.0 ms**（folders/png/images，−44%～−53%）；代价 +4.36 MB 工作集/+7.75 MB 私有内存 |

`gtk-stack-pinned-by-upstream.md` 与其余各份**无关**：它记录的是**依赖升级遇到的上游阻断**，
不是方案取舍 —— gtk/gio 0.18 今天仍是 `dae-core` 在 Linux 上取主题图标的依赖。
`completion-io.md` 是一次**被实测否决的 IO 机制迁移**，结论、方法与原始数据都自洽。
`windows-directory-enumeration.md` 与它相邻但结论相反，并不矛盾：
后者问的是「换**派发机制**值不值」（不值），前者做的是「同一套机制下减少**系统调用次数**」
（值，-43%）—— 后者结尾自己给出的建议就是「把力气花在减少系统调用次数、批量读上」。

## 已归档：WebView（Tauri）壳时期的记录

下列内容描述的是**已退役的 WebView 壳**：该壳于 2026-11-01 退役、`main` 转为 Qt 壳，
这批记录随后于 2026-11-02 从 `main` 移除，留档在 `tauri` 分支。

- `cold-start-js.md`、`boot-screen-prerender.md`、`first-mount-cost.md` —— 冷启动归因，
  以及预渲染与 React 首次挂载这两项被实测否决的优化
- `tab-drag-webview-reparent.md`、`tab-tear-off-warm-pool.md`、`poc/webview-reparent/` ——
  标签撕出的两条路线：被否决的 webview reparent 与已实施的预热窗口池
- `slice-8-core-extraction.md` —— 把文件系统搬进 `dae-core` 的施工单、验收记录与踩坑清单
- `performance-opportunities.md` —— WebView 前端的性能机会清单与复现命令
- `bench/cold-start/`、`bench/frontend-scans/` —— 上述两份文档依赖的 harness

`engine-qt-quick.md` 仍然引用其中的实测数字（每 webview +190–200 MB PSS、预热池
+200 MB、WebView2 占冷启动 63–65%），作为「为什么离开系统 WebView」的论据来源；
要复核这些数字，到 `tauri` 分支取对应的文档与 harness。
