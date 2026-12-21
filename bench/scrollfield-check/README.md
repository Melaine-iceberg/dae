# scroll field 交互检查（C2）

`qml/ScrollField.qml` 的五种输入逐项断言，结果画在窗口上再截一张图读回，
所以不需要控制台——`qml.exe` 在无头环境里不输出 `console.log`。

## 怎么跑

被测组件不在仓库里留副本（两份 `ScrollField.qml` 迟早会漂移），跑之前现拷
组件和烘焙好的着色器：

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
cd K:\code\dae
New-Item -ItemType Directory -Force bench\scrollfield-check\qml\shaders | Out-Null
cp qml\ScrollField.qml bench\scrollfield-check\qml\ScrollField.qml
cp qml\shaders\scrollfield.frag.qsb bench\scrollfield-check\qml\shaders\scrollfield.frag.qsb

# 线性条回退（任何机器）
qml.exe bench\scrollfield-check\qml\main.qml -- --out bench\scrollfield-check\out\field.png

# 柱面着色器（需要 ShaderEffect 能渲染的 GPU 机器）
qml.exe bench\scrollfield-check\qml\main.qml -- --out bench\scrollfield-check\out\field-shader.png --shader
```

`out/field.png` 上半是字段本身，下半是断言结果；右上角 `shaderActive=`
显示着色器是否真的加载（`--shader` 下应为 `true`，回退模式为 `false`）。

## 覆盖

| 输入 | 断言 |
|---|---|
| 取值范围 | `count = 73`（24–96，步长 1） |
| 滚轮 | 一格一值：`wheel -1 = 39`、`wheel +2 = 41` |
| 键盘左右 | 与滚轮同一条 `step` 路径：`key left = 40` |
| 点击跳转 | `click jump +2 = 42` |
| 钳位 | `clamp high = 96`、`clamp low = 24` |
| 拖拽吸附 | `offset` 18.4 → `drag snap = 42`，且 `moved` 跟到 42 |
| 输入模式 | `editing = true` → `edited = 41` |

`settle()` 是拖拽吸附的入口：`offset` 与 `value` 一起落在同一格上。早先
只吸附 `offset` 时两者会停在不同的值上（`drag snap = 42` 但 `moved = 40`），
这条断言就是为守住那个回归而留的。

## 目录

| 文件 | 作用 |
|---|---|
| `qml/main.qml` | 逐项驱动并截图；默认线性回退，`--shader` 开柱面 |
| `qml/Theme.qml` + `qmldir` | `Theme` 的替身，只有 ScrollField 用到的 token |

`Theme.qml` 是替身而非引入真实单例：真的 `qml/Theme.qml` 读 Rust 的
`Appearance` / `Workspace`，脱离应用跑不起来。

## 两种渲染都验过

- 默认：线性条回退（无 GPU 也能跑）。
- `--shader`：`shaderActive=true`，柱面投影在 GPU 上实际渲染出来；两侧值
  收窄变淡、中间选中值保持 1:1，外围 `sourceX` 越出条带纹理时透明而不
  拉伸边缘像素。`DisplayMenu` 的图标大小 footer 也用同一个组件。

着色器修复过的两处真机问题：反向 `smoothstep(1.0, edgeFade, …)` 在
D3D11 上会让边缘保持不透明，以及只衰减 alpha 不衰减预乘 RGB 会让两侧
文字发亮；现在用 `1.0 - smoothstep(edgeFade, 1.0, …)` 并对条带整体衰减。
