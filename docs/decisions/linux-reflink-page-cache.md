# Linux 大文件拷贝：reflink 与页缓存：**已实测，已实施**

> **状态：已实施**（`crates/dae-core/src/fs/local/operations.rs`；非 Linux 平台
> 仍走原来的 `fs::copy` / 用户态限速循环）。
> 被测量机器：Ryzen 9 7940H / Arch / btrfs 根。
> 测量入口：
> `DAE_REFLINK_BENCH_DIR=$HOME/.cache cargo test -p dae-core --lib -- --ignored --nocapture --test-threads=1 reports_reflink_and_large_copy_costs`。

## 0. 结论先行

无速限的大文件拷贝（≥16 MiB）现在先尝试 `ioctl(FICLONE)`：

- 成功：目标是源文件的 CoW 克隆，**不经过用户态、不创建 50 ms 轮询线程**，
  按文件长度一次性报告进度；
- 失败（ext4、跨设备、XFS 未开 reflink 等）：目标已被截断，随后原路径
  `fs::copy` / `copy_file_with_progress` 覆盖，语义与以前一致；
- 有限速时不尝试克隆：限速要求字节经过本进程，克隆会绕过它。

页缓存侧：

- 限速拷贝在源句柄上设 `POSIX_FADV_SEQUENTIAL`（同一个 fd 才会影响该次读取的
  readahead），成功后在源/目标句柄上 `POSIX_FADV_DONTNEED`；
- 无速限的大文件 `copy_file_with_progress` 成功后对源和目标 `POSIX_FADV_DONTNEED`
  （`fs::copy` 内部自己持有 fd，无法从外部给它设 SEQUENTIAL）。

实测（256 MiB 已分配数据，btrfs，debug 构建）：

| 路径 | 耗时 |
|---|---:|
| `fs::copy` | 40.45 ms |
| `FICLONE` | **6.30 ms** |
| `copy_file_with_progress`（fs::copy + 轮询线程） | 51.71 ms |
| `copy_file_throttled`（无速率、256 KiB 块） | 82.24 ms |

`strace -e trace=ioctl,fadvise64`：一次 `ioctl`（FICLONE），五次 `fadvise64`
（普通路径 2 次 DONTNEED；限速路径 SEQUENTIAL + 2 次 DONTNEED）。

## 1. 实测

`reports_reflink_and_large_copy_costs` 在 `DAE_REFLINK_BENCH_DIR` 指向的
reflink 文件系统上写 256 MiB 真实数据，依次测：

```text
fs::copy 256 MiB: 40.446552ms
FICLONE 256 MiB: 6.296404ms (supported: true)
copy_file_with_progress 256 MiB: 51.714547ms
copy_file_throttled 256 MiB: 82.240351ms
```

同一测试二进制交给 `strace -f -c -e trace=ioctl,fadvise64`：

```text
% time     seconds  usecs/call     calls    errors syscall
------ ----------- ----------- --------- --------- ----------------
 99.72    0.002817         563         5           fadvise64
  0.28    0.000008           8         1           ioctl
```

`copy_file_with_progress` 的两次 DONTNEED、限速路径的 SEQUENTIAL + 两次
DONTNEED 都按预期出现。

## 2. 实现

### 2.1 FICLONE

`try_clone_file`：

1. 打开源文件，创建/截断目标文件；
2. `ioctl(dst_fd, FICLONE, src_fd)`；
3. 成功则把源文件权限复制到目标（`std::fs::copy` 也复制 mode），返回 true；
4. 任何一步失败返回 false，调用方走原来的拷贝路径。

`copy_entry` 只在“文件、无速率限制、≥16 MiB”时调用它。克隆成功时
`progress.advance_by(metadata.len().max(1))`，与普通拷贝的字节进度一致，但不
启动轮询线程。

### 2.2 页缓存

新增 `advise_cache(file, advice)` 与 `drop_file_cache(path)`：

- `copy_file_throttled` 打开源后按文件大小决定是否
  `POSIX_FADV_SEQUENTIAL`；成功（含 flush）后对 reader/writer 调
  `POSIX_FADV_DONTNEED`。取消/失败时保留缓存，续传还要读这些页。
- `copy_file_with_progress` 成功返回前对源和目标各开一次 fd 调 DONTNEED；
  这里无法设置 SEQUENTIAL，因为 `fs::copy` 的读取 fd 在 std 内部，file
  description 的 readahead 设置不会跨 fd 生效。
- 小文件不调用：省下每次 copy 的额外 open/advise，缓存压力也只在大文件上成立。

## 3. 正确性

- `a_reflink_clone_preserves_content_and_mode_when_supported` 在支持的文件系统上
  断言克隆内容逐字节相同、mode 保留（`DAE_REFLINK_BENCH_DIR` 不在 tmpfs 时可
  实际执行；tmpfs 不支持时跳过）。
- 克隆失败时目标文件已被截断，随后 `fs::copy` 会重新创建并写入；先失败后回退
  不会留下半克隆的目标。
- 有速率限制时不进入克隆分支，限速语义不变。
- FICLONE 只在 Linux 编译；Windows 的复制、macOS 的复制/限速循环不变。
- 进度单位仍是文件字节数（空文件为 1），与 `count_transfer_units` 一致。

## 4. 仍然存在的边界

- `POSIX_FADV_DONTNEED` 只回收 **clean** 页；刚写入的目标页在回写前可能仍是
  dirty。实现刻意不 `fsync`，否则拷贝要等磁盘，收益被写回延迟吃掉。调用是
  best-effort，失败只看返回值、不影响拷贝结果。
- 跨设备或非 CoW 文件系统上 FICLONE 返回 `EXDEV`/`EOPNOTSUPP` 等，随后仍走
  数据拷贝；这一步的失败代价是一次 ioctl。
- `copy_file_with_progress` 的 `fs::copy` 路径无法设置源 fd 的 SEQUENTIAL；
  只有限速路径自己持有 fd 时设置。
- 克隆保留 CoW 共享，之后任一侧写入才复制数据块；这是 reflink 的预期语义。
