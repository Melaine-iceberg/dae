# 列表空闲预热定时器与常驻 120 fps 呈现（Linux / Qt 6.12.1）

> **日期：2026-12-19 · 基线：`280bbc7` · 状态：已实施并实测（Linux 本机，Qt 6.12.1）**
> [`idle-shimmer-animation.md`](idle-shimmer-animation.md) 修掉骨架屏的 8 条 Shimmer 后，Linux release 在列表视图空闲约 1 s 后仍持续按刷新率出帧：同一采样口径下 `QSGRenderThread` 占 6.4%、进程总 CPU 9.2%（更早一次聚焦窗口连续采样为 15–20%），而网格模式为 0%。根因不是 ShaderEffect，而是 [`qml/FileList.qml`](../../qml/FileList.qml) 的 `gridPrewarmTimer`：一个 `repeat: true` 的 QML Timer 在 `onTriggered` 里通过 `gridPrewarm = true` 把 `running` 置假，Qt 6.12.1 的 `QQmlAnimationTimer` 之后仍留在 `QUnifiedTimer` 的驱动里，动画列表已空却每 8–9 ms 被调用一次。

## 1. 现象

Linux（CachyOS，Wayland/niri，Qt 6.12.1，release，QML AOT）、临时 `XDG_*` 目录、200 个条目的临时目录、配置 `viewMode=list` 且 `reduceMotion=true`，窗口出现后聚焦并等待预热触发：

- 线程 CPU 来自 `/proc/<pid>/task/*/stat`：聚焦后等待 1.2 s 起采 2.5 s，修复前进程 9.2%（`QSGRenderThread` 6.4% + 主线程 2.0% + 其它 0.8%）；同一配置的 `viewMode=grid` 对照组为 0.0%。更早一次等 2 s 后手采 2 s 为 17.5%（`QSGRenderThread` 14.0%）。
- `QML_ANIMATION_TICK_DUMP=1`（release，聚焦窗口）：预热在 tick 1005 触发；tick 1021 时 `animations` 已空（没有 job 行）；从 tick 2005 起每 8–9 ms 打印一次空列表的 `Dumping Animation Tree`，到抓取结束的 2.1 s 动画时间内共 250 条这种空 tick（tick 2005 → 4079，约 120/s），期间没有任何 job。`QSG` 的渲染循环随这些动画 tick 重启并每帧提交。

## 2. 根因

[`FileList.qml`](../../qml/FileList.qml) 的隐藏网格预热（见 [`grid-view-prewarm.md`](grid-view-prewarm.md) §2.2）此前写成：

```qml
Timer {
    id: gridPrewarmTimer
    interval: 1000
    repeat: true
    running: ... && !root.gridPrewarm && ...
    onTriggered: {
        if (list.moving || list.flicking)
            return
        root.gridPrewarm = true
        gridSurface.instantiate()
    }
}
```

运行期间 QML Timer 的 `QPauseAnimationJob` 是 `loopCount = -1` 的重复暂停动画。1 s 到点后 `onTriggered` 置 `gridPrewarm = true`，`running` 绑定随后调用 `stop()` 停掉这个处于重复循环中的 pause job；同一轮里 `gridSurface.instantiate()` 创建 `FileGrid`，其中的 QML Timer 又触发 `registerAnimation`/`unregisterAnimation`。`QQmlAnimationTimer::stopTimer()` 与 `startAnimations()` 的排队事件交错后，`QQmlAnimationTimer` 留在 `QUnifiedTimer` 的已注册、未暂停状态，但 `animations` 为空；`QUnifiedTimer` 的动画驱动继续以显示器刷新率调用 `updateAnimationsTime`（`lastTick` 不再清零），Qt Quick 于是持续出帧。

`idle-shimmer-animation.md` 的 Shimmer 修复只处理了声明式动画不随隐藏父项停止的问题，没有覆盖这条 C++/QML Timer 生命周期路径。

## 3. 修复

把 `gridPrewarmTimer` 改成一次性 Timer，并把“列表是否在滚动”纳入 `running` 条件：

```qml
Timer {
    id: gridPrewarmTimer
    interval: 1000
    repeat: false
    running: root.visible && root.viewMode === "list" && root.searchModel === null
        && root.tab !== null && root.model !== null && !root.gridUsed
        && !root.gridPrewarm && !root.listingLoading
        && !list.moving && !list.flicking
        && root.renamePath === "" && !root.dragArmed
    onTriggered: {
        if (list.moving || list.flicking)
            return
        root.gridPrewarm = true
        gridSurface.instantiate()
    }
}
```

一次性 Timer 在 `setCurrentTime` 到达终点时由 `QPauseAnimationJob` 自己停止，`QEvent_Triggered` 之后才执行 `onTriggered`，不再出现“外部停掉一个暂停中的重复 job”的交错。滚动、甩动时 `running` 绑定为假停止计时；恢复静止后绑定重新为真，开启下一次 1 s 等待。`onTriggered` 里的 `moving/flicking` 守卫保留，用于兜住属性变化与已排队触发事件之间的竞态。

## 4. 验证

| 项目 | 修复前 | 修复后 |
|---|---|---|
| release 列表稳态空闲（聚焦后 2.2 s 起采 2 s） | 6.4% `QSGRenderThread` / 9.2% 总（1.2 s 起采口径；更早手采 15–20%） | **0.0%**（两次采样；网格对照同样 0.0%） |
| 聚焦后 1.2–3.7 s（含预热与 hover 瞬时） | 9.2% 总 | 2.0% 总（一次性预热与 ToolTip 定时器，不持续） |
| `QML_ANIMATION_TICK_DUMP` | 预热后每 8–9 ms 空 tick 到进程结束（2.1 s 动画时间内 250 条） | tick 1002 后停止并重置 `lastTick`（下一次从 tick 11 开始）；debug 后台运行 300 s 无空闲 tick |
| 隐藏网格仍预热 | — | `/proc/<pid>/status` 的 `VmRSS` 在 1.50 → 1.75 s 由 421,668 → 425,568 kB（**+3.9 MB**，与 `grid-view-prewarm.md` 的隐藏 delegate 增量一致） |
| 静态检查 | — | `DAE_QML_AOT=1 DAE_QML_TYPEC=1 DAE_QML_LINT=1 cargo build --package dae-app` 通过 |

Linux 上一次切换网格的首帧延迟没有重测（本机没有可用的键盘注入工具）；预热仍会创建隐藏 `FileGrid`，Windows 的 23.0/25.3/25.2 ms → 12.4/11.9/14.0 ms 结论见 [`grid-view-prewarm.md`](grid-view-prewarm.md) §3.1。

## 5. 何时重新考虑

- 若 Qt 修复 `QQmlAnimationTimer` 在停止暂停中的重复 Timer 后仍被 `QUnifiedTimer` 驱动的问题，可以把 `repeat` 改回 `true` 并删掉 `running` 里的 `moving/flicking` 条件；当前一次性写法在两种行为下都安全。
- 若将来把预热搬到 C++ `QTimer` 或 `Qt.callLater`，这项 QML Timer 限制随 `gridPrewarmTimer` 一起删除。
- 在列表导航频繁、`modelReset` 反复清掉预热时，仍按 `grid-view-prewarm.md` §5 评估是否延长间隔或只在窗口不活跃时预热。
