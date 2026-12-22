# Windows 平台专项性能机会（第 2 轮）：名字解码、Nt 目录查询、USN 首扫与相对句柄

> **日期：2026-12-22 · 基线：`933222b7` · 状态：调研与实施（2026-12-22）；第 1 项（P0）、第 2 项（P1）、USN 区间并行（opt-in，真实 C: 实测默认保持顺序）、相对句柄递归删除/改属性、portable `SegmentHeap` 清单、后台线程 QoS（below-normal + EcoQoS，非 `THREAD_MODE_BACKGROUND_BEGIN`）与图标/WIC 微优化已实施并完成 UAC 提权真机 USN A/B（见 §1.1 / §2.1 / §3.1 / §4.1 / §5.1–§5.3）；仅 Intel 混合核 E-core 绑定仍需混合核真机验证**
>
> 本文延续 [`windows-performance-opportunities.md`](windows-performance-opportunities.md)、
> [`windows-optimization-opportunities.md`](windows-optimization-opportunities.md)、
> [`backend-performance-opportunities.md`](backend-performance-opportunities.md) 与
> [`windows-directory-enumeration.md`](windows-directory-enumeration.md)，盘点目录
> 枚举、名字解码、USN 首扫和递归文件操作上仍剩下的 Windows 专属优化。已经落地或
> 已实测否决的方向不重复；每一项都给出代码位置、探针数据、改造边界和验收方式。
>
> 本轮探针跑在 Ryzen 9 7940H（8C/16T）、Windows 11 build 29728、K: 为 ReFS 的
> 同一台机器上；数据集在 `K:/dae-listing-bench/{big,huge,cjk}`，名字生成规则与
> [`bench/listing-pipeline`](../../bench/listing-pipeline/README.md) 一致
> （35,803 混合名、120,000 混合名、35,803 全 CJK）。探针是临时独立 crate、
> **系统堆（未装 mimalloc）**，只测「目录枚举 + 逐条解出名字/属性/大小并存入
> `Vec`」，不含 `ListingRow` 组装、排序与 Qt 模型；因此绝对值不可直接与 app 数字
> 相加，结论读同一探针内的 A/B 比例。探针代码和临时目录已清理，复现要点见 §7。

## 0. 结论先行

| 优先级 | 优化项 | 位置 | 现状 | 实测 / 预期 | 状态 |
|---:|---|---|---|---|---|
| **P0** | Windows 名字 UTF-16→UTF-8 单遍快路径 | `crates/dae-core/src/fs/local/windows_directory.rs::name_of`、`file_index/usn.rs::decode_name` | 每条目 `String::from_utf16_lossy`；混合名目录里解码与分配占 walk 的 10–20% | 35,803 混合名 **19.04 → 16.86 ms（−11.5%）**；120,000 **72.51 → 65.71 ms（−9.4%）**；CJK 仍 −2.9% | **已实施（§1.1）** |
| **P1** | `NtQueryDirectoryFileEx` + `FileIdExtdDirectoryInformation` | `crates/dae-core/src/fs/local/windows_find.rs` | `FindFirstFileExW(LARGE_FETCH)` 每取一条走一次系统调用并拷贝 592 B 固定记录 | 120,000 条系统调用 **226 → 5**；单独换 API 只快 **4.6%–5.1%**，与 P0 合并后 **−13%～−15%**（16.22 / 63.10 ms） | **已实施（§2.1）** |
| **P1** | USN 全卷首扫并行化 / 单遍化 | `crates/dae-core/src/fs/file_index/usn.rs`（`MftEnumerator`、`sweep_with_pages`） | 首扫瓶颈是 SQLite/FTS upsert（~60 s），MFT 枚举+解码每遍仅 ~1 s 级；区间并行保留为 `DAE_USN_SWEEP_WORKERS=N` opt-in，**默认恢复单句柄顺序** | UAC 提权 release 真实 C:（1.056M 行）：顺序 **70.48 / 70.33 s**，8 区间并行 **69.57 / 65.92 s**（−1%～−6%），warm resume 0 ms | **已实施并行 opt-in（§3.1），默认顺序** |
| **P2** | 递归删除/改属性改走相对目录句柄 | `local/operations.rs::delete_entry_at`、`local/properties.rs::apply_properties_windows`、新增 `local/windows_relative.rs` | 每个子项只以父目录句柄为 `RootDirectory` 做 `NtOpenFile` + `FileDispositionInfoEx` / `FileBasicInfo`，不再按完整路径重走父目录；进度仍构造完整路径 | 探针 8,702 条目 −13%～−15%、4,606 条目 −16%～−17%；新增 9 层深树、只读、占用、文件/目录符号链接用例通过 | **已实施（§4.1）** |
| **P2** | Portable exe 嵌入 `SegmentHeap` 应用清单 | `apps/dae/build.rs` | portable 没有 Win32 应用清单；Rust 有 mimalloc，但 Qt/UCRT 分配仍走进程堆 | MSIX 打包应用默认 Segment Heap；portable 加清单后 A/B 启动、首帧、网格滚动 CPU / 私有内存 | **已实施（§5.1）** |
| **P3** | 后台线程 QoS / 混合核调度 | 索引 feeder/USN watcher、缩略图、目录大小、内容搜索 | 后台 worker 与 GUI/render 同优先级；大索引/搜索时抢 CPU 与 I/O | 默认 `THREAD_PRIORITY_BELOW_NORMAL` + EcoQoS + 低 I/O 句柄提示（`THREAD_MODE_BACKGROUND_BEGIN` 实测 3.3× 降速，弃用）；异构机 `DAE_BACKGROUND_ECORE=1` 绑最低 `EfficiencyClass` CPU set | **已实施（§5.2），E-core 绑定待混合核真机验证** |
| **P3** | 图标/缩略图零散项 | `crates/dae-qt/src/icons.rs`、`cpp/image_provider.cpp` | per-path 图标 LRU 仅 128 槽；WIC 每次解码重建 factory | 128 → 1024 槽；thread-local `IWICImagingFactory` 复用；`cargo check -p dae-qt` 通过 | **已实施（§5.3）** |

**不要回头：** 非管理员 unprivileged USN 在本机 build 29728 上能读但**所有记录 name 为空**，
不能做非管理员文件名索引（§6）；`ReadDirectoryChangesExW`、IOCP 通用 I/O、
`COPY_FILE_NO_BUFFERING`、内容搜索 mmap 已有实测否决记录。

---

## 1. P0：Windows 名字解码改单遍快路径

### 现状

- [`windows_directory.rs`](../../crates/dae-core/src/fs/local/windows_directory.rs) 的
  `name_of` 直接把 `WIN32_FIND_DATAW.cFileName` 交给
  `String::from_utf16_lossy`；`row_from_find_data` 对每条枚举结果调用一次。
- [`usn.rs`](../../crates/dae-core/src/fs/file_index/usn.rs) 的 `decode_name` 同样按
  `char::decode_utf16` 逐码元解码，路径是 USN 首扫与增量 watcher 的公共入口。
- 枚举本身换成 `FIND_FIRST_EX_LARGE_FETCH` 后（见
  [`windows-directory-enumeration.md`](windows-directory-enumeration.md)），剩余成本
  集中在每条目一次 UTF-16→UTF-8 解码 + `String` 分配，以及 592 B `WIN32_FIND_DATAW`
  的固定拷贝；混合名目录里前者占 walk 的约 10–20%。

### 探针结果

独立探针（系统堆）对同一个目录分别做「`FindFirstFileExW(LARGE_FETCH)` vs
`NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation, 1 MiB)`」× 「
`String::from_utf16_lossy` vs 手写单遍解码器」，15 次计时取中位，2 次预热；
每项都包含把名字、属性、大小推进 `Vec<(String, u32, u64)>`：

| 目录 | Find + `from_utf16_lossy` | Find + 手写解码 | Nt 1 MiB + `from_utf16_lossy` | Nt 1 MiB + 手写解码 |
|---|---:|---:|---:|---:|
| 35,803 混合名 | 19.04 ms | **16.86 ms（−11.5%）** | 18.06 ms（−5.1%） | **16.22 ms（−14.8%）** |
| 120,000 混合名 | 72.51 ms | **65.71 ms（−9.4%）** | 69.14 ms（−4.6%） | **63.10 ms（−13.0%）** |
| 35,803 全 CJK | 18.22 ms | **17.69 ms（−2.9%）** | 17.50 ms（−4.0%） | **16.92 ms（−7.1%）** |

手写解码器做的事：

1. 连续 ASCII 码元（`< 0x80`）整段直接写成字节，省掉逐字符 `char::decode_utf16`；
2. BMP 非代理、合法高低代理对分别按 1/2/3/4 字节写入，和 `char::decode_utf16` 同规则；
3. 孤立高/低代理项写 `U+FFFD`（`from_utf16_lossy` 的语义），因此对任何输入都保持
   「与 `String::from_utf16_lossy(&units)` 逐字节相等」；
4. 目标缓冲区按 `units.len() + units.len() / 8` 预留，最后用
   `String::from_utf8_unchecked`（编码分支保证合法）；若团队不接受 unsafe，可换
   `String::from_utf8(...).expect(...)`，但验证成本会吃掉一部分收益。

### 改造边界

- 在 `windows_find.rs` 提供模块内共享的 `utf16_to_string_lossy(&[u16])`，`name_of`
  改用它；`usn.rs::decode_name` 可复用同一套字节输入的入口，避免第二份实现。
- **不改**需要保留 WTF-8 / 非 UTF-8 语义的路径：`FindEntry::name()` 仍走
  `OsString::from_wide`；`recycle_bin`、`sidebar` 等 `OsString` 路径不动。
- 测试必须覆盖：全量 0..=0xFFFF 单码元、代理项边界组合（`D7FF/D800/DBFF/DC00/DFFF/E000`）、
  高-高-低、低-高、emoji 代理对、CJK、ASCII、空串，逐项断言与
  `String::from_utf16_lossy` 相等；USN 的 `decode_name` 已有同类等价测试，可改为
  直接钉共享实现。
- 验收：`cargo test -p dae-core --lib --release`；再用
  `DAE_LISTING_BENCH=K:/dae-listing-bench/big|huge` 跑
  `reports_where_a_large_listing_spends_its_time` 对比 `streamed` 行（注意该测试也是
  系统堆，与探针同口径）。

### 1.1 实施记录（2026-12-22）

- `crates/dae-core/src/fs/local/windows_find.rs` 新增共享的 `Utf16Source` /
  `utf16_to_string_lossy` / `utf16le_bytes_to_string_lossy`：单遍 ASCII 连续段写字节、
  BMP 与代理对直接按 UTF-8 写入、孤立代理项写 `U+FFFD`，语义与
  `String::from_utf16_lossy` 逐字节一致；尾部奇数字节忽略（保留 `chunks_exact(2)` 的旧行为）。
- `windows_directory.rs::name_of` 与 `file_index/usn.rs::decode_name` 改用共享入口；
  保留 `FindEntry::name()` 的 `OsString::from_wide`（不改变 WTF-8 路径语义）。
- 新增 `utf16_decoding_matches_std_lossy_for_every_single_unit_and_surrogate_pair`：
  覆盖全量 `0..=0xFFFF` 单码元、代理项边界 `D7FF/D800/DBFF/DC00/DFFF/E000` 两两组合、
  高-高-低 / 低-高、emoji、CJK、ASCII、空串，以及 LE 字节入口与尾部奇数字节；USN 既有
  `decode_name_matches_std_lossy_for_unicode_and_unpaired_surrogates` 继续通过。
- **检查**：`cargo test -p dae-core --lib -- --test-threads=1`：**647 passed, 0 failed,
  31 ignored**；`cargo test -p dae-core --lib --release utf16_decoding`：**1 passed**。
- **实现后 measured**（release，系统堆，`reports_where_a_large_listing_spends_its_time`，
  同机当前值）：`streamed` 35,803 混合名 **13.16 ms**、120,000 **41.39 ms**、
  35,803 全 CJK **16.60 ms**（绝对值含既有优化与机器状态，改动本身的 A/B 见 §1 探针表：
  −11.5% / −9.4% / −2.9%）。

---

## 2. P1：`NtQueryDirectoryFileEx` + `FileIdExtdDirectoryInformation`

### 现状

[`windows_find.rs`](../../crates/dae-core/src/fs/local/windows_find.rs) 的
`FindEntries` 是主列表和所有树遍历（feeder、目录大小、搜索、属性、删除、
回收站）共用的原语，内部用 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)`。

### 探针结果

同一批数据上改用 `CreateFileW(FILE_LIST_DIRECTORY)` + `NtQueryDirectoryFileEx`
（信息类 `FileIdExtdDirectoryInformation = 60`，`SL_RESTART_SCAN`，缓冲 64 KiB /
256 KiB / 1 MiB / 4 MiB）：

- 顺序与字段和 `FindFirstFileExW` 完全一致（35,803 / 120,000 条均通过集合与顺序对比）。
- 系统调用次数：
  - 35,803 条：64 KiB 缓冲 68 次，1 MiB 6 次，4 MiB 3 次；
  - 120,000 条：64 KiB 226 次，1 MiB 5 次，4 MiB 3 次；对照 `FindNextFileW` 约每条 1 次。
- 时间见 §1 表：**单换 API 只快 4.6%–5.1%，和手写解码合并后 13%–15%**；4 MiB 缓冲
  不比 1 MiB 快（大缓冲本身有 memset/缓存成本）。

结论：内核目录索引遍历、每条记录的名字拷贝与解码才是主成本，系统调用次数不是。
`NtQueryDirectoryFileEx` 的价值在于：

1. 顺手把每条记录从 592 B 固定 `WIN32_FIND_DATAW` 换成紧凑的
   `FILE_ID_EXTD_DIR_INFORMATION`（88 B 头 + 实际名字），并免费带出 128 位 `FileId`
   与 `ReparsePointTag`；
2. 1 MiB 用户缓冲把每目录的系统调用压到个位数，对 120,000 条这类超大目录比 35k 更明显；
3. 与 P0 的手写解码组合后是当前探针里最快的一档（−13%～−15%）。

### 改造边界

- 封装在 `windows_find.rs` 内部，保持 `FindEntries::open/next_entry` 的
  `io::Result` / `Option` 语义：`CreateFileW` 失败映射到原来的 Win32 错误码（空目录、
  不存在路径、权限拒绝要逐一对齐现有测试）；`NtQueryDirectoryFileEx` 返回
  `STATUS_NO_MORE_FILES` / `STATUS_BUFFER_OVERFLOW`，其它负 NTSTATUS 用
  `RtlNtStatusToDosError` 转 Win32 错误。缓冲必须保持对齐（`Vec<u64>` 或对齐包装），
  不能把 `Vec<u8>` 强转成含 8 字节字段的结构体。
- `FindEntry` 目前把 `data(): &WIN32_FIND_DATAW` 暴露给
  `windows_directory.rs` 与 `recycle_bin.rs`；切换前要么把这两处改为用
  `name/attributes/size/modified` 等方法（不再借用 `WIN32_FIND_DATAW`），要么在
  `FindEntry` 内保存一份 `WIN32_FIND_DATAW` 兼容层（会抵消收益）。现有
  `the_two_walks_build_the_same_rows` 是必须保留的逐字段 parity 测试。
- 文件系统边界：ReFS 与 NTFS 上 `FILE_ID_EXTD_DIR_INFORMATION` 均可用；FAT/exFAT /
  SMB 兼容性需在 `windows_find` 层做一次实测（探针只覆盖 K: ReFS 与 C: NTFS 本机卷），
  不支持时回退 `FindFirstFileExW`。若只追求低风险，也可以先只把 P0 的手写解码接到
  现有 `FindFirstFileExW` 路径，拿 9%–11%，把本项留到需要 `FileId` 或再压 120k 目录时。

### 2.1 实施记录（2026-12-22）

- `windows_find.rs`：`FindEntries` 改为 `Backend::{Nt, Find}` 两路。`NtDirectory` 用
  `CreateFileW(FILE_LIST_DIRECTORY | SYNCHRONIZE, share=R/W/D, OPEN_EXISTING,
  FILE_FLAG_BACKUP_SEMANTICS)` 打开目录，`open` 时先执行第一页
  `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation, FileName="*")`，写入线程本地
  复用的 1 MiB `Vec<u64>` 缓冲；每个 `FILE_ID_EXTD_DIR_INFORMATION` 用非对齐读解析，
  跳过 `.`/`..`，`STATUS_NO_MORE_FILES` / `STATUS_NO_SUCH_FILE` 视为枚举结束，
  `STATUS_BUFFER_OVERFLOW` 视为有效下一批。首次查询失败或 `CreateFileW` 失败时回退到
  `FindDirectory`（原 `FindFirstFileExW(LARGE_FETCH)` 路径，保留既有的空目录/缺失/
  拒绝访问错误拼写）；后续页查询失败则与旧 `FindNextFileW` 失败一样结束本次遍历。
  缓冲在 `NtDirectory::drop` 归还线程本地池（每线程一槽），避免树遍历里每个小目录
  重新分配/清零 1 MiB。
- `FindEntry` 不再借用 `WIN32_FIND_DATAW`，改为统一字段（name UTF-16 slice、attributes、
  normalized reparse_tag、size、modified/created FILETIME），新增 `name_units()` /
  `created_millis()`；`windows_directory.rs::row_from_entry` 与 `recycle_bin.rs` 改用
  这些方法，旧的 `data()` 接口移除。`verbatim_path` 抽给 `search_pattern`（回退路径）
  与 `open_path`（`\\.\C:` 映射后补根分隔符供 `CreateFileW` 使用）共用。
- **检查**：`cargo test -p dae-core --lib -- --test-threads=1`：**649 passed, 0 failed,
  31 ignored**；新增 `the_nt_query_walk_opens_and_reads_a_directory`（直接走
  `NtDirectory`，防止静默回退）与 `the_find_fallback_matches_the_nt_walk`（NT 与
  `FindFirstFileExW` 回退逐字段一致）；`the_two_walks_build_the_same_rows`、
  `lists_an_empty_directory_without_a_stream` 以及 Windows 长路径边界测试均通过。
- **实现后 measured**（release，系统堆，同一机器，每个数据集 3 次
  `reports_where_a_large_listing_spends_its_time` 的 `streamed` 中位范围）：
  - 35,803 混合名：12.68 / 12.71 / 12.57 ms，对比 §1.1 的 13.16 ms 约 **−3.6%**；
  - 120,000 混合名：40.05 / 40.60 / 40.30 ms，对比 §1.1 的 41.39 ms 约 **−2.6%**；
  - 35,803 全 CJK：16.66 / 16.64 / 16.25 ms，对比 §1.1 的 16.60 ms 在噪声内。
  探针预测的 API 本身 4.6%–5.1% walk 收益在完整的 `streamed` 形状（排序、行构造都在内）
  里被摊薄到约 2%–3%；收益方向与探针一致。

---

## 3. P1：USN 全卷首扫并行化 / 单遍化

### 现状

- 真实 C:（NTFS）首扫记录：**39.14 s / 1,008,793 行 / 峰值工作集 105.2 MB**，完整记录见
  [`backend-performance-opportunities.md`](backend-performance-opportunities.md) §11。
- [`usn.rs`](../../crates/dae-core/src/fs/file_index/usn.rs) 当前是双遍单线程：
  `MftEnumerator`（`FSCTL_ENUM_USN_DATA`，`MFT_ENUM_DATA_V1`，1 MiB 缓冲）第一次只取
  目录写入 `sweep_dirs`，第二次取文件按父目录路径流式写 `entries`；每页都持久化
  `next_frn` 续扫位置。ReFS 的 `FSCTL_ENUM_USN_DATA` 返回 `ERROR_INVALID_FUNCTION`，
  走并行 `FindEntries` crawl。
- 既有记录没有把首扫 39 s 拆成 `DeviceIoControl`、记录解码、SQLite/FTS upsert 三段，
  所以下一步必须先测占比，而不是直接改：

### 候选方案

1. **并行 MFT 区间枚举（NTFS）**：`FSCTL_GET_NTFS_VOLUME_DATA` 给出
   `MftValidDataLength` 与 `BytesPerFileRecordSegment`，可估算 MFT 记录号上界；
   `MFT_ENUM_DATA_V1.StartFileReferenceNumber` 是页游标，可把记录号切成 N 段，
   每段开独立卷句柄（`CreateFileW(\\.\C:, GENERIC_READ, ...)`，需要管理员）并发
   `FSCTL_ENUM_USN_DATA`，返回 FRN 越过本段上界即停。合并时保留两遍语义：Pass 1
   仍只落目录到 `sweep_dirs`，Pass 2 只落文件到 `entries`；需要验证并发
   `DeviceIoControl` 在 NTFS 卷上确实并行而不是被卷锁串行，以及 FRN 高 16 位序列号
   与续扫游标的一致性。
2. **单遍落盘暂存**：Pass 1 同时把目录和文件记录（不含路径解析）写进临时表/追加文件，
   Pass 2 从暂存回放并解析路径，省掉第二遍内核 MFT 扫描；代价是 100 万行暂存写盘与
   读回，需和方案 1 一起 A/B。
3. **解码快路径**：§1 的 `decode_name` 快路径对 Pass 1 / Pass 2 都有直接收益；在
   200,000 条合成记录基准上先看解码占比（既有
   `reports_the_cost_of_decoding_sweep_pages`）。

验收：`DAE_USN_SWEEP_ROOT=C:\` 提权 release 重跑 `sweeps_a_real_ntfs_journal`
（记录首扫墙钟、峰值工作集、warm resume 0 ms、行数），并覆盖中断续扫、
journal 回绕、ReFS crawl 与非提权 feeder 不退化。这是本轮唯一需要管理员真机的项。

### 3.1 实施记录（2026-12-22）

- `usn.rs`：新增 `query_mft_record_count`（`FSCTL_GET_NTFS_VOLUME_DATA` 的
  `MftValidDataLength / BytesPerFileRecordSegment`）与 `split_mft_ranges`。
  `sweep_with_parallel_ranges` 把 `[当前游标, 几何上界)` 切成最多 8 段（最后一段延伸到
  `u64::MAX`，避免扫描期间 MFT 增长漏记录），每个 worker 用 `VolumeHandle::open` 打开
  自己的卷句柄和 1 MiB `MftEnumerator` 缓冲；`walk_mft_range` 以 FRN 低 48 位做区间
  过滤与推进。可恢复性：每页先落盘（`append_sweep_dirs` / `upsert`），再把
  `sweep_scans.next_frn` / `advance_sweep` 推进到全部区间游标的**最小 FRN**，完成区间用
  `record_count` 哨兵；任意 worker 失败回退到调用方已打开句柄的顺序扫描。ReFS 等不支持
  枚举的卷仍按原路径 `ERROR_INVALID_FUNCTION` → 并行 crawl。
- **UAC 提权 release 真机 A/B（2026-12-22，本机 C:，1,056,877–1,057,138 行，warm resume
  0 ms）**：
  - 顺序单句柄：**70.48 s**（普通优先级）/ **69.76 s**（below-normal + EcoQoS）；
  - 8 区间并行（关闭 QoS 隔离）：**69.57 s**；逐 worker 计时显示目录遍每 worker
    `DeviceIoControl` 枚举约 0.7–0.9 s、落盘约 0.5–2.5 s，文件遍每 worker 枚举约
    0.6–0.9 s、落盘约 **17.9–48.4 s**（在 SQLite 写连接锁上串行等待）；总墙钟仍 ~69.6 s。
  - 结论：瓶颈是约 100 万行的 SQLite/FTS upsert（约 60 s），不是 MFT 枚举/解码（每遍
    1 s 级），区间并行没有实质收益；单遍先把文件记录写临时表还会增加 SQLite 临时写与
    回放，因此**默认恢复单句柄顺序扫**，并行保留为 `DAE_USN_SWEEP_WORKERS=N` opt-in。
  - 附带验证：`FSCTL_ENUM_USN_DATA` 接受任意记录索引起点（探针 `start=708096` 首条即
    `708096`，sequence 0 起点同样生效）；一次并行 worker 曾因
    `THREAD_MODE_BACKGROUND_BEGIN` 降 I/O 优先级退化到 225.2 / 232.6 s，修复见 §5.2。
  - 修复 QoS 后最终提权 release 复测：默认顺序（below-normal + EcoQoS 生效）**70.33 s**；
    显式 `DAE_USN_SWEEP_WORKERS=8` + 同一 QoS **65.92 s**（−6.3%，同轮第二次跑；前一组
    同条件对比为 −1.3%，即收益在 1%–6% 区间，仍低于默认开启的价值），两次分别索引
    1,056,665 / 1,056,672 行，warm resume 0 ms。
- 检查：`cargo test -p dae-core --lib -- --test-threads=1` **655 passed, 0 failed,
  31 ignored**；新增 `parallel_ranges_index_every_record`（30,000 记录 / 4 区间 / 700 条
  分页，无回退）与 `a_failed_range_falls_back_to_the_sequential_pager`（区间 worker 首查
  失败后顺序回退仍 6,000 行完整）。

---

## 4. P2：相对目录句柄的递归删除 / 改属性

### 现状

- [`operations.rs`](../../crates/dae-core/src/fs/local/operations.rs) 的
  `delete_entry_of` 对目录用 `FindEntries` 收集子项后，对每个子文件调用
  `remove_file_win32(path)`（完整路径 `CreateFileW` + `FileDispositionInfoEx`），
  对空目录调用 `fs::remove_dir(path)`。
- [`properties.rs`](../../crates/dae-core/src/fs/local/properties.rs) 的
  `apply_properties_windows` 已避免逐条 `stat`，但 `SetFileAttributesW(path)` 仍按
  完整路径重新解析每一层目录。

### 探针结果

独立探针在 K: ReFS 上比较路径版删除与「父目录句柄 + `NtOpenFile(RootDirectory=parent,
ObjectName=0x40 OBJ_CASE_INSENSITIVE)` + `SetFileInformationByHandle(FileDispositionInfoEx)`
（POSIX 语义，DELETE | POSIX_SEMANTICS）」：

- 4,606 条目深层树（2 叉 × 8 层 × 16 文件）：路径版 78.1 / 83.2 ms → 相对句柄版
  **64.7 / 69.6 ms**（−16%～−17%）；
- 8,702 条目（2 叉 × 8 层 × 32 文件）三次：路径版 140.7 / 147.0 / 166.8 ms → 相对句柄版
  **119.6 / 126.0 / 145.8 ms**（−13%～−15%）。

相对句柄省掉的是每个子项按完整路径重走父目录的路径解析；文件本身仍需一次打开 +
`SetFileInformationByHandle`，所以收益是中等而非数量级。相对句柄版在枚举目录时
本来就用目录句柄，正好可以 `NtQueryDirectoryFileEx` 直接吐名字和属性，避免再拼
`PathBuf` 去打开子目录。

### 改造边界

- 先只接递归删除（`delete_entry_of`）和递归改属性（`apply_properties_windows`）；
  主列表、复制、拖放保持 Win32 路径 API。
- 打开子项必须带 `FILE_OPEN_REPARSE_POINT`（操作链接本身，不跟随目标）和
  `FILE_SYNCHRONOUS_IO_NONALERT`（同时需要 `SYNCHRONIZE` 访问位，否则
  `NtOpenFile` 返回 `STATUS_INVALID_PARAMETER 0xC000000D`）；目录用
  `FILE_DIRECTORY_FILE`，文件用 `FILE_NON_DIRECTORY_FILE`。
- 进度/日志仍需要完整显示路径：可以只在 `progress.begin_entry/advance` 时拼，
  或维护当前路径栈；不要为了省解析把路径从 UI 进度里省掉。
- 失败语义要逐项对齐：只读文件仍应拒绝删除（不置 `IGNORE_READONLY_ATTRIBUTE`）、
  占用文件仍走 `annotate_path_lock` 错误文案、符号链接不跟随、深层路径超过 255
  仍通过现有 verbatim 根句柄工作。
- 验收：`cargo test -p dae-core --lib --release` 的 operations/properties 单测 +
  新增深层树（≥ 8 层）与符号链接/只读/占用文件的真机用例；同一数据集上 A/B 删除和
  递归改属性墙钟与 `CreateFileW` 调用数。

### 4.1 实施记录（2026-12-22）

- 新增 `crates/dae-core/src/fs/local/windows_relative.rs`：`DirHandle` 封装以
  `FILE_LIST_DIRECTORY | SYNCHRONIZE` 打开的目录句柄；`NtOpenFile` 以
  `OBJECT_ATTRIBUTES.RootDirectory = parent` + 相对 `UNICODE_STRING` 打开子目录/文件/链接，
  统一带 `FILE_OPEN_REPARSE_POINT` 与 `FILE_SYNCHRONOUS_IO_NONALERT`（目录
  `FILE_DIRECTORY_FILE`、文件 `FILE_NON_DIRECTORY_FILE`、链接不设二者）；删除走
  `SetFileInformationByHandle(FileDispositionInfoEx, DELETE | POSIX_SEMANTICS)`，改属性走
  `FileBasicInfo`（时间字段全 0 表示不改）。错误经 `RtlNtStatusToDosError` 转回 Win32 原始码。
- `windows_find.rs` 新增 `list_directory_handle` / `OwnedEntry`：对已打开目录句柄复用
  线程本地 1 MiB 缓冲做 `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation)`；
  FAT/exFAT 拒绝该信息类时首查回退 `FileFullDirectoryInformation`（无 reparse tag，按
  链接处理，不跟随）。
- `operations.rs`：`delete_entry` 打开目标父目录句柄，`delete_entry_at` 递归只做相对
  打开/枚举/删除，仍保留 `progress.begin_entry` / `advance` 的完整显示路径构造与
  `par_iter` 并行；只读文件仍拒绝（不设 `IGNORE_READONLY_ATTRIBUTE`）、占用文案经
  `annotate_path_lock` 保留。顺带修正 Windows `count_entry_units` 把符号链接计入删除
  进度（链接按 1 单元删除、不下降）。
- `properties.rs`：`apply_properties_windows` 改为句柄递归（根仍按路径打开并最终应用自身
  属性），子目录先递归其子项，再经父句柄以 `FILE_WRITE_ATTRIBUTES` 打开写入；属性未变化
  时不打开句柄。符号链接继续整项跳过。
- 检查：`cargo test -p dae-core --lib -- --test-threads=1` 655 passed；新增
  `deletes_a_deep_tree_through_relative_handles`（9 层、27 单元）、
  `deleting_a_tree_removes_links_without_following_them`（文件/目录符号链接目标均存活）、
  `applies_attributes_through_a_deep_tree`（9 层、19 项，隐藏置位/清除各一轮）、
  `recursive_apply_skips_symlinked_entries_on_windows`；既有
  `deleting_a_read_only_file_still_fails` 与
  `failed_folder_rename_and_delete_identify_the_holding_app` 通过。

---

## 5. P2/P3：其余候选

### 5.1 Portable exe 的 `SegmentHeap` 应用清单（已实施，2026-12-22）

- 现状：`apps/dae/build.rs` 的 `winresource::WindowsResource` 原先只设置了图标，
  portable `dae.exe` 没有嵌入 Win32 应用清单。MSIX 打包应用按 Windows AppModel
  默认使用 Segment Heap；portable 未声明时走 NT heap。
- Rust 侧有 `#[global_allocator] mimalloc`，但 Qt6 DLL / QML 的 `QString` /
  `QQuickItem` / 场景图对象走预编译 Qt 的 `ucrtbase` 分配，最终落在进程堆。
  临时微基准（`malloc/free` / 临时 crate、release、单机；单位 ns/op）：
  
  | 分配器 | 单次 32 B | 批量 64 B × 1000 | 8 线程 32 B |
  |---|---:|---:|---:|
  | UCRT / NT heap | 21.7–22.1 | 25.5–25.8 | 4.5–5.8 |
  | UCRT + `SegmentHeap` 清单 | **17.8–18.1** | **18.0–18.4** | 3.4–4.7 |
  | mimalloc（对照） | **3.6** | **4.5** | **~0.9** |
  
  SegmentHeap 对 UCRT 小对象分配约 **−18%（单次）/ −28%（批量）**；mimalloc 仍快
  4–5 倍，但 Windows 上无法靠 Cargo feature 静态覆盖 Qt DLL（见 §5.4）。
- 应用级 A/B：对 `dist/dae.exe` 副本用 Windows 资源 API 写入同一份 manifest，与原
  `dist/dae.exe` 做 6 对交替启动（隔离 `APPDATA`/`LOCALAPPDATA`，`DAE_STARTUP_PERF=1`，
  每轮 2.3 s 后采样并结束）：
  - `first-frame` 中位 **661.4 → 654.8 ms**（约 −1%；剔除首对冷启动后 ~657 → ~653 ms）；
  - `qml-first-model` 中位 636.9 → 629.7 ms；进程私有内存 ~299 → ~293 MB（约 −2%）；
  - 启动主要仍由字体/D3D11/QML 初始化占据，分配器只能摊薄到约 1%；收益小但无额外
    DLL、无 hook、无导入表改写。
- 实施：`apps/dae/build.rs` 新增 `WINDOWS_MANIFEST`（`assemblyIdentity` 版本取
  `CARGO_PKG_VERSION.0`，`<heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>`），
  在 Windows 资源分支和图标一起 `winresource::set_manifest` 编译进 `dae.exe`。MSIX 载荷
  里的同一 exe 也带这份清单（包策略本就默认 SegmentHeap，不冲突）。
- 边界：清单只声明 `heapType`，不覆盖 Qt 自己的 DPI/兼容性设置；A/B 是在现有
  `dist/dae.exe` 副本上注入同内容 manifest 完成的。新构建的
  `target/release/dae.exe` 已从资源 `RT_MANIFEST(24)/ID(1)` 读出同一份
  `SegmentHeap` 清单，并用 `dist` 载荷副本启动冒烟确认 `first-frame` 正常产出、
  无加载错误。

### 5.2 后台工作线程 QoS / 混合核调度（已实施，2026-12-22）

- 当前索引 feeder / USN watcher、缩略图池、目录大小、内容搜索线程都是普通优先级。
  可以先用 `SetThreadInformation(ThreadPowerThrottling)` 或
  `SetThreadPriority(THREAD_MODE_BACKGROUND_BEGIN)` 给后台线程降 CPU 调度优先级，
  必要时再给只读扫描句柄设 `FileIoPriorityHintInfo` 低 I/O 优先级；前台目录打开、
  复制、预览不受影响。
- Intel 12 代以后混合核机器可以用 `GetSystemCpuSetInformation` 读
  `EfficiencyClass`，再用 `SetThreadSelectedCpuSets` 把后台 worker 绑到 E-core，
  GUI/render 线程留 P-core。本机 Ryzen 9 7940H 没有异构效率核，只能先测优先级
  部分；没有硬件验证前不默认开启 E-core 绑定。
- 验收方式不是吞吐，而是后台全盘索引/搜索期间打开大目录的 p95 首行延迟与掉帧次数。
- 实施：`crates/dae-core/src/fs/local/thread_qos.rs` 提供线程本地幂等的
  `begin_background_work()`：Win32 `SetThreadPriority(THREAD_PRIORITY_BELOW_NORMAL)` +
  `SetThreadInformation(ThreadPowerThrottling, EXECUTION_SPEED)`，并对该线程打开的目录/
  卷句柄设 `FileIoPriorityHintInfo = IoPriorityHintLow`。接入点：USN sweep/watcher/crawl、
  feeder crawl/watcher、目录大小（含 Windows 并行 worker）、内容搜索 `ignore` worker、
  Qt 缩略图池任务（经 `dae_qt_begin_background_work` cxx 桥）。异构机通过
  `GetSystemCpuSetInformation` 读取非 parked CPU set 的 `EfficiencyClass`，仅当存在不同
  等级且 `DAE_BACKGROUND_ECORE=1` 时 `SetThreadSelectedCpuSets` 绑定最低等级（E-core）；
  默认关闭，因本机 7940H 同构无法验证。
- 真机实测（UAC 提权 release，C: 1M 行 USN 首扫，单线程）：无 QoS **70.48 s**；
  EcoQoS-only 70.73 s；below-normal-only 69.76 s。**不采用
  `THREAD_MODE_BACKGROUND_BEGIN`**：它同时把线程发出的所有文件 I/O（包括 SQLite 写入）
  降到 very low，8 worker 并行首扫退化到 **225.2 / 232.6 s**，同条件关闭 QoS 为
  **69.57 s**（约 3.3× 降速）。最终策略保持吞吐不变（~70 s）同时让后台线程让出 CPU；
  修复后最终复测默认真实 C: 首扫 **70.33 s**（below-normal + EcoQoS 生效，与无 QoS
  70.48 s 持平），8 worker 并行 + 同一 QoS **65.92 s**，不再出现 3.3× 退化。
  `cargo check -p dae-qt`（`QMAKE=K:/Qt/6.12.1/msvc2022_64/bin/qmake.exe`）通过。

### 5.3 图标与缩略图零散项（已实施，2026-12-22）

- `crates/dae-qt/src/icons.rs:28` 的 `PATH_CACHE_ENTRIES = 128` 只缓存 per-path 图标
  （自定义图标目录、快捷方式、`.exe/.lnk/.ico/.msi` 等）；在 `target/debug` 这种有
  数百个 `.exe` 的目录滚动时，128 槽会被反复淘汰并重新走
  `IShellItemImageFactory`。先加 miss 计数，再评估扩大 LRU 或复用缩略图 DAE1 磁盘缓存。
- `crates/dae-qt/cpp/image_provider.cpp:286` 的 `decodePngWithWic` 每次解码都
  `CoCreateInstance(CLSID_WICImagingFactory)` 并在调用末尾 `CoUninitialize`；
  改成 thread-local factory / 每线程一次 COM 初始化是微优化，先量每张图的 factory
  占比再动。
- 实施：`icons.rs` `PATH_CACHE_ENTRIES` 128 → 1024；`image_provider.cpp`
  `decodePngWithWic` 改为线程局部 `WicThreadContext`（每线程一次 `CoInitializeEx` +
  `CoCreateInstance(CLSID_WICImagingFactory)`，线程退出时释放 factory，并在本线程初始化过
  COM 时 `CoUninitialize`；`RPC_E_CHANGED_MODE` 复用现有 apartment）。

### 5.4 Windows 整进程 mimalloc：静态 `override` 不可行，动态 redirect 留作实验

- 二进制核对：`Qt6Core.dll` / `Qt6Gui.dll` / `Qt6Quick.dll` 与 `dae.exe` 的 C++ bridge
  都从 `api-ms-win-crt-heap-l1-1-0.dll` 导入 `malloc/free/calloc/realloc`（解析到
  `ucrtbase.dll`）。`libmimalloc-sys` 的 `build.rs` 在 `target_family == "windows"`
  时跳过 `MI_MALLOC_OVERRIDE`（`alloc-override.c` 也要求 `!defined(_DLL)`），所以只在
  `apps/dae/Cargo.toml` 里加 `features = ["override"]` 在 Windows 上是空操作，Qt/QML
  仍走 UCRT。
- 整进程 mimalloc 只能走 Windows 动态重定向：`mimalloc.dll`（共享库，MI_OVERRIDE）
  + 同目录 `mimalloc-redirect.dll`，并确保 `mimalloc.dll` 在 exe 导入表靠前
  （`minject` 或链接 `/include:mi_version`）。用上游 v3.7.2 的二进制作了一次临时原型
  （`mimalloc.dll` + `mimalloc-redirect.dll` + `minject` 注入 `dist/dae.exe` 副本，
  `MIMALLOC_VERBOSE=1` 确认 `mimalloc: malloc is redirected.`）：
  - 6 对交替启动 `first-frame` 中位 **632.9 → 610.6 ms**（约 −3.5%），`qml-first-model`
    同方向约 −3.5%；
  - 私有内存约 **295 → 340 MB（+15%）**，与 Linux `override` 的 RSS +15%～19% 同量级；
  - Rust 的静态 mimalloc（v3.1.6）与 DLL（v3.7.2）是两个独立堆实例；原型没有崩溃，
    但尚未覆盖插件/IME/终端/图像解码/Shell 扩展回归。
- 结论：收益约 3% 首帧、代价是两个额外 DLL、导入表改写/打包签名链路和双堆；
  不做默认方案，留作单独的 opt-in 实验。若将来要做，需要把 Rust 的
  `#[global_allocator]` 也接到同一个 `mimalloc.dll` 导出上，按 Windows 动态重定向
  要求把 DLL 放进 portable zip 与 MSIX，并跑全量平台冒烟。

---

## 6. 实测否决 / 不投入

| 方向 | 结论 |
|---|---|
| 非管理员 unprivileged USN 做文件名索引 | **不可行**：本机 build 29728 标准用户用 `FILE_TRAVERSE` 可打开 `\\.\C:` 与 `\\.\K:`，`FSCTL_QUERY_USN_JOURNAL` 成功，`FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` 也成功（返回 65,480 字节 / 1,023 条记录），但**所有记录 `FileNameLength = 0`，没有名字**；特权 `FSCTL_READ_USN_JOURNAL` 对 NTFS 与 ReFS 标准用户均返回拒绝访问 5。USN 只能继续走提权路径。 |
| `NtQueryDirectoryFileEx` 单独替换 `FindFirstFileExW` | 探针里 4.6%–5.1%，与名字快路径合并后才 13%–15%；若不做 §1 / 不需要 128 位 FileId，单独上的性价比低。 |
| 通用 I/O 换 IOCP、`COPY_FILE_NO_BUFFERING`、内容搜索 `MmapChoice::auto()`、`ReadDirectoryChangesExW` 目录增量补丁 | 均已有实测否决记录（[`completion-io.md`](completion-io.md)、[`windows-performance-opportunities.md`](windows-performance-opportunities.md)），不再回头。 |
| Windows 上直接启用 mimalloc `override` / 默认动态 redirect | 静态 `override` 在 Windows 为空操作（PE DLL 直接导入 `ucrtbase`）；动态 redirect 原型首帧 −3.5% 但私有内存 +15%、多两个 DLL/导入表改写且 Rust 静态堆与 DLL 堆分离，不默认。 |

---

## 7. 复现要点

本轮探针是临时独立 Rust crate（未入库、已清理），在 `K:/dae-listing-bench/{big,huge,cjk}`
上运行：

1. 用 `bench/listing-pipeline` 的 `fixture_name` 规则生成三组空文件数据集；
2. 用 `FindFirstFileExW(FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)` 与
   `CreateFileW` + `NtQueryDirectoryFileEx(FileIdExtdDirectoryInformation, 1 MiB)` 分别
   遍历，每条把 `(name, attrs, size)` 推进 `Vec`；对照 `String::from_utf16_lossy` 和
   手写单遍解码；
3. 另做 `NtOpenFile(RootDirectory=parent)` + `SetFileInformationByHandle(FileDispositionInfoEx)`
   与完整路径 `CreateFileW` + `FileDispositionInfoEx` 的递归删除对比；
4. 所有计时先预热 2 次，再取 15 次（删除为 3 组冷树）中位；机器负载与目录索引缓存
   状态会改变绝对值，只比较同一批运行内的差值。

落地 §1 后，出货路径的回归口径用现有的
`DAE_LISTING_BENCH=K:/dae-listing-bench/big|huge cargo test -p dae-core --lib --release
-- --ignored --nocapture reports_where_a_large_listing_spends_its_time` 的 `streamed` 行；
§2 的 parity 口径用 `the_two_walks_build_the_same_rows`。
