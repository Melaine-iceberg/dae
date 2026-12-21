# scroll field 交互检查（C2）

`qml/ScrollField.qml` 的五种输入逐项断言，结果画在窗口上再截一张图读回，
所以不需要控制台——`qml.exe` 在无头环境里不输出 `console.log`。

## 怎么跑

被测组件不在仓库里留副本（两份 `ScrollField.qml` 迟早会漂移），跑之前现拷：

```powershell
$env:Path = "K:\Qt\6.12.1\msvc2022_64\bin;" + $env:Path
cd K:\code\dae
cp qml\ScrollField.qml bench\scrollfield-check\qml\ScrollField.qml
qml.exe bench\scrollfield-check\qml\main.qml -- --out bench\scrollfield-check\out\field.png
```

`out/field.png` 上半是字段本身，下半是断言结果。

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
| `qml/main.qml` | 逐项驱动并截图 |
| `qml/Theme.qml` + `qmldir` | `Theme` 的替身，只有 ScrollField 用到的 token |

`Theme.qml` 是替身而非引入真实单例：真的 `qml/Theme.qml` 读 Rust 的
`Appearance` / `Workspace`，脱离应用跑不起来。

## 只验证了回退路径

这里 `shaderEnabled: false`，跑的是**线性条**回退，不是柱面着色器。
`scrollfield.frag` 在这台机器上渲染不出来（见
[`../glass-pixel-compare/README.md`](../glass-pixel-compare/README.md) 的
"已知限制"），所以柱面投影本身**未经目视验证**。

这不影响断言的有效性：两条渲染路径共用同一份条带、同一个 `offset`、
同一组输入处理，着色器只负责投影。柱面效果仍需在有 GPU 的机器上过目。
