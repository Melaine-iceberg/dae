# glass 像素对比（C1 的切换门槛）

`docs/ui-redesign/m3-2026.md` §C1 要求：`Glass.qml` 从 `maskGrab` + 第二个
`MultiEffect` 切到 `shaders/glass.frag` 的 SDF 遮罩前，两条路径要在亮 / 暗、
100% / 150% DPR 下做像素对比。这个目录就是那次对比的 harness。

## 怎么跑

需要一台 `ShaderEffect` 能真正出图的机器（`QSG_RHI_BACKEND=d3d11` 或默认
D3D11 均可）：

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
cd K:\code\dae\bench\glass-pixel-compare
Remove-Item out\*.png -ErrorAction SilentlyContinue

# 100%：在缩放桌面上强制进程 DPR=1.0
$env:QT_ENABLE_HIGHDPI_SCALING = "0"
qml.exe -I qml qml/main.qml -- --out out --settle 500
Remove-Item Env:QT_ENABLE_HIGHDPI_SCALING

# 150%：本机桌面本身是 150%；在其他机器上以目标 DPR 起进程
qml.exe -I qml qml/main.qml -- --out out --settle 500
```

一个进程跑亮 / 暗两种场景；文件名带实际 `Screen.devicePixelRatio`，
所以 100% / 150% 两次运行写出四种组合的八张图：

```text
light-100-old.png   light-100-new.png   dark-100-old.png   dark-100-new.png
light-150-old.png   light-150-new.png   dark-150-old.png   dark-150-new.png
```

然后逐像素比较：

```powershell
bun compare.mjs out
```

`compare.mjs` 要求：尺寸与文件名标注的 DPR 相符；**离开圆角轮廓 1 设备
像素以外的所有像素**在 RGB 上相差不超过 2；只有轮廓周围 1 px 的边缘带
允许不同。旧路径的 mask 是硬边栅格，新路径是解析 SDF + 1px 抗锯齿，边缘
带的差异是设计上的变化，盘面内部和轮廓外必须一致。实测 100% / 150% 的
亮 / 暗四组 `interior max delta 0`，边缘 `max delta` 68–77，仅 60–99 个
边缘像素不同。像素对比通过后 `Theme.glassShader` 已翻成 `true`，旧路径
仍留在标志后面作为回退。

## 注意

- `GlassProbe.qml` 把 `blurred` 包在 `ShaderEffectSource` 里再交给
  `ShaderEffect`：`ShaderEffect` 只能采样纹理提供者，直接绑定
  `MultiEffect` 会编译成功但整块读成透明。
- `GlassProbe.qml` 的 shader 路径是 `../../../qml/shaders/glass.frag.qsb`；
  相对路径写错时 `ShaderEffect` 也会编译失败或整块空白。
- `GlassProbe.qml` 里 `edgeTop` / `edgeBottom` / `dither` 都是 0，所以对比
  的是**遮罩本身**；边缘光和抖动是叠加项，遮罩一致之后单独看。

## 目录

| 文件 | 作用 |
|---|---|
| `qml/main.qml` | 驱动亮 / 暗各一次，每种渲染两条路径并存 PNG，文件名带实际 DPR |
| `qml/GlassProbe.qml` | 两条路径的同一份几何：grab + blur 相同，只有最终遮罩不同 |
| `compare.mjs` | 解码 PNG，检查盘面/盘外逐像素一致，边缘带单独统计 |
