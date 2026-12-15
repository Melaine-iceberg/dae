# 空闲时的 8 条 Shimmer 动画与常驻 120 fps 呈现

> **日期：2026-12-15 · 基线：`c1d9e45` · 状态：已实施并实测（Windows 本机）**
> 用 PresentMon 与 `qmlprofiler` 复核空闲负载时发现：文件列表读完后，界面仍以显示器刷新率（本机 120 Hz）持续提交帧，空闲 CPU 占用约一个核心的 11%。根因是列表骨架屏的 8 个 `Shimmer` 在父 `Column` 隐藏后动画仍在运行。

---

## 1. 现象

在 35,803 条目目录 `K:/dae-listing-bench/big` 上以 release（opt-level 3 / fat LTO / QML AOT）启动应用，等列表完成并空闲 4 s 后，把鼠标停在窗口外（并轮询确认采样期间未移动），用 PresentMon `--process_id` 采样 8 s：

| 指标 | 基线（修复前） | 修复后 |
|---|---:|---:|
| PresentMon 帧数（8 s） | 954（120.2 fps） | 0（无 CSV 行；另一次 5 s 采样同样为 0） |
| 进程 CPU 时间（8 s） | 0.875 s（≈ 10.9% 单核） | 0.047 s（≈ 0.59% 单核） |
| `qmlprofiler` 空闲 `animationcount` | 8，持续推进到采样结束 | 启动后 1.28 s 起为 0 |
| `qmlprofiler` 动画帧事件 | 7.4 s 内 889 条（约 120/s） | 仅启动阶段 18 条瞬态帧，之后无事件 |

修复后另一次 5 s 采样（`pm-zero`）中进程 CPU 为 0.016 s；PresentMon 正常输出 `Started recording` / `Stopped recording`，但因目标进程没有任何呈现事件而不产生数据行（用不存在的进程名做过同样验证）。鼠标移入窗口时仍会因正常的 hover/ToolTip/切换视图动画出帧，这属于交互响应，不是空闲负载。

## 2. 根因

[`qml/FileList.qml`](../../qml/FileList.qml) 的加载骨架屏：

```qml
Column {
    id: skeletonRows
    visible: root.listingLoading && root.loadingLineVisible
        && list.count === 0 && root.viewMode === "list"
    ...
    Repeater {
        model: 8
        Shimmer { ... }
    }
}
```

[`qml/Shimmer.qml`](../../qml/Shimmer.qml) 里是一个普通的 `NumberAnimation on phase { loops: Animation.Infinite; running: root.running && Theme.motion }`，`running` 默认为 `true`。QML 的声明式属性动画**不随父项 `visible: false` 暂停**：`Column` 隐藏后，8 个 `ShaderEffect` 的 `phase` 仍每帧变化，场景图因此每帧变脏并唤醒渲染线程，以 120 fps 持续呈现（同一时期 `M3Progress` 与 `ChromeSpinner` 的 C++ 实现都以 `isVisible()` 停止 `QVariantAnimation`，所以不在这个计数里）。

## 3. 修复

在骨架屏的 `Shimmer` 上把动画运行状态绑定到自身的显示条件：

```qml
Shimmer {
    ...
    running: skeletonRows.visible
}
```

列表超过 300 ms 尚未返回第一批时 `skeletonRows.visible` 为 `true`，骨架条动画照常运行；列表完成、切换到 grid/column 或空目录状态结束瞬间绑定变为 `false`，8 条动画全部停止。`Shimmer.qml` 的公共行为未改，未来新增调用方若放在隐藏容器中同样需要显式绑定 `running`。

## 4. 验证

- release（AOT）构建通过；`DAE_QML_LINT=1` 下 `FileList.qml` 无警告（本机 Qt 6.12.0 的 `MediaPreview.qml` 仍有既有的 `QtMultimedia` import 告警，与本次改动无关）；`node scripts/a11y-audit.mjs --baseline` 返回 `0 known`。
- 修复前后各用 `qmlprofiler` 抓取空闲会话：修复前 `animationcount` 恒为 8；修复后启动瞬态结束后无动画帧事件。
- PresentMon 空闲 A/B 见 §1；采样期间鼠标停在窗口外且位置未变化，避免外部 pointer hover 污染空闲帧统计。

复现入口：

```bash
# qmlprofiler（debug 构建带 QML 调试服务）
"K:/Qt/6.12.0/msvc2022_64/bin/qmlprofiler.exe" -o target/profiler/traces/idle.qtd \
  -- target/debug/dae.exe K:/dae-listing-bench/big

# PresentMon：应用空闲后按 PID 采样 8 s，输出 CSV 并统计帧数 / CPU 时间
presentmon.exe --process_id <pid> --timed 8 --terminate_after_timed \
  --output_file target/profiler/idle-frames.csv
```

## 5. 何时重新考虑

若把骨架屏改回 `Loader` 按需创建，或 `Shimmer` 内部接入对 `isVisible()` 的感知，这行 `running` 绑定可以删除；新增任何放在隐藏容器里的 `Shimmer` / `NumberAnimation` 时，先确认空闲态 `qmlprofiler` 的 `animationcount` 为 0，再谈其他渲染优化。
