# glass 像素对比（C1 的切换门槛）

`docs/ui-redesign/m3-2026.md` §C1 要求：`Glass.qml` 从 `maskGrab` + 第二个
`MultiEffect` 切到 `shaders/glass.frag` 的 SDF 遮罩之前，两条路径必须在
亮 / 暗、100% / 150% DPR 下逐像素一致。这个目录就是那次对比的 harness。

## 怎么跑

需要一台能真正渲染自定义着色器的机器（见下方"已知限制"）：

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
cd K:\code\dae\bench\glass-pixel-compare
mkdir out -Force
qml.exe -I qml qml/main.qml -- --out out --settle 500
```

每种组合写出两个 PNG（`<case>-old.png` / `<case>-new.png`），四种组合共八张。
`main.qml` 把两条路径分开放进同一个窗口、先后渲染：scene grab 是 live 的，
两块板同时可见会让它们互相模糊对方。

然后逐像素比较同一组合下的 `old` / `new`：

```powershell
bun compare.mjs out
```

比较通过后，把 `Theme.glassShader` 翻成 `true`（`qml/Theme.qml`）完成切换。

## 已知限制：沙箱里 `ShaderEffect` 不出图

在无 GPU 的沙箱里，这个 harness **只能产出 `*-old.png`**，`*-new.png` 是
450 字节的全白图。已确认这不是着色器或 QML 的问题：

- 同一个 `ShaderEffect` 换成普通 `Rectangle`，`grabToImage` 正常出图；
- 项目里**已知可用**的 `qml/shaders/shimmer.frag`（`Shimmer.qml` 在用）在
  同一环境下同样是 450 字节空白；
- `QSG_RHI_BACKEND` 试过 `d3d11` / `opengl` / `software` 三种，结果一致；
- 同一环境下的 `MultiEffect` 正常出图（1084 字节）。

也就是说，这个环境能跑 Qt Quick 的场景图，但自定义 fragment 着色器不进
render pass。**C1 的像素对比因此未能在本机完成**，需要在有 GPU 的机器上
复跑这个 harness 才能翻 `Theme.glassShader`。

## 目录

| 文件 | 作用 |
|---|---|
| `qml/main.qml` | 驱动四种组合，每种渲染两条路径并存 PNG |
| `qml/GlassProbe.qml` | 两条路径的同一份几何：grab + blur 相同，只有最终遮罩不同 |

`GlassProbe.qml` 里 `edgeTop` / `edgeBottom` / `dither` 都是 0，所以对比的是
**遮罩本身**；边缘光和抖动是叠加项，遮罩一致之后单独看。
