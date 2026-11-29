# 语义矩阵（design-options.md §4.7 逐条登记）

> 来源：`.docs/perf-redesign/design-options.md` §4.7.1（语义回归条目，10 条）与 §4.7.2（组 α 测试矩阵 A1–A19 + 反向门禁 R1–R4）。
> 规则（照抄 §4.7）：「本矩阵是**阶段无关的固定回归集**——任何阶段都不得按阶段改写它；组 α/继承类语义变更必须同时保留反向门禁（§5.4），且不得删除既有条目。」
> 本文件是 P0 交付物（§5.2 P0 前置交付：「语义矩阵逐条登记（§4.7，P0 交付物）」）。

## 登记约定

1. **编号**：§4.7.1 原文没有编号列，本表按原表行序编号 `M1`–`M10`（只加编号，不改语义）；§4.7.2 与 R1–R4 沿用原文编号（含 `A6b` / `A9a` / `A9b` / `A10a` / `A10b` / `A12a` / `A12b`；原文把 `A9`/`A10`/`A12` 拆成 a/b 两行，故 §4.7.2 实际是 **23 行**，不是 19+3）。
2. **「期望（照抄）」的照抄口径**：§4.7.2 与 R1–R4 照抄原文「期望」列；§4.7.1 原文没有独立的「期望」列（只有「语义 | 当前设计落点 | 证据」），本表把**原文「语义」列整句**放进「语义」列（它本身就是期望），把**原文「当前设计落点」列**放进「期望（照抄）」列，原文「证据」列写进「载体」列。三列内容均为原文逐字复制，不改写、不合并、不省略。
3. **「首个生效阶段」**：取 `design-options.md` §4.4 / §4.4.1 / §5.2 中该语义第一次被门禁看守的阶段；平台轴按原文写死（A6b 有 Windows / mac-Linux 两个区间）。多阶段语义写「首个（部分）→ 完整」。
4. **「载体」**：已有具体测试/bench 就写名字；P0 尚未实现的写 `pending:<阶段>`，括号内是该语义在设计中点名的预期载体（A# / E# / golden / bench），便于后续阶段直接挂接。P0 只登记，不执行这些测试。
5. **边界**：§4.6 门禁实现清单里的「逐 kind α」不在 §4.7 的任何表格中，本文件不新增该条目；如需门禁，应由后续阶段在 §4.7 原文中补充后再登记。

## §4.7.1 语义回归条目（10 条）

| id | 语义 | 期望（照抄） | 首个生效阶段 | 载体 |
|---|---|---|---|---|
| M1 | 两层各 0.5 的重叠区 = 0.25（不是 `1-(1-a)²`） | §3.3.1 INV-A5 | P4b（Windows；mac/Linux 组层在 P6a） | pending:P4b（原文证据：E13 + α 矩阵 A1） |
| M2 | wrapper 组（只有子组、无自身 op）必须保留并合成，否则退化成 0.5 | §3.3.1「wrapper 组保留」 | P4b | pending:P4b（原文证据：α 矩阵 A2） |
| M3 | 快路径组 + 颜色动画（内容与 α 同时变） | §3.3.3 `chunk_version` → 重读基色 | P4b（P3d 起 α 变化先按 PAINT 子树重发射，§4.4 P3d） | pending:P4b（原文证据：α 矩阵 A7） |
| M4 | chunk 复用/代际后快路径仍正确 | §3.2.2 代际 + §3.3.3 每帧重建 patch | P3b（chunk 代际）→ P4b（快路径 patch） | pending:P3b（chunk 代际单测）；pending:P4b（原文证据：α 矩阵 A8） |
| M5 | 实例契约不变（128 B `GpuPrimitive`） | §3.4.3 的 run 管线不改实例契约 | P0（`size_of` 可观测）→ P2b（像素/契约门禁） | pending:P0（§4.4 的 `size_of` 清单使 `GpuPrimitive` 尺寸可观测，非门禁）；pending:P2b（原文证据：三端像素 + `static_assert`） |
| M6 | 组 α 0 → 恢复（0 时不发射、不建层） | §3.3.1 INV-A6 | P4b | pending:P4b（原文证据：α 矩阵 A9） |
| M7 | 文本三色通道：显式色 > 节点色 > 继承 foreground > 黑；改前景不 reshape；装饰线同源 | §3.4.2 INV-T3 + §3.4.3 `RunHeader.color: Option<Color>` | P2a（颜色不进文本键、不 reshape）→ P4a（继承 foreground） | pending:P2a；pending:P4a（原文证据：E8 + 颜色 golden） |
| M8 | 焦点环随宿主组 α 淡出，且不参与继承 | §3.3.7 `focus_ring` 落点 | P4a（不参与继承）→ P4b（随组 α 淡出） | pending:P4a；pending:P4b（原文证据：像素 + 继承矩阵） |
| M9 | 弹层不跨边界继承 | §3.3.7 popup 边界 | P4a（computed 继承落地） | pending:P4a（原文证据：像素 + a11y） |
| M10 | a11y hidden 判定序列（显式 patch > 模态/菜单/行窗口 > `computed.visible`） | §3.3.7 a11y 判定序列 | P4a（a11y 投影接 computed，§4.4.1 E4c → P4a） | pending:P4a（原文证据：E4c + a11y 单测） |

## §4.7.2 组 α 测试矩阵（23 行）

| id | 语义 | 期望（照抄） | 首个生效阶段 | 载体 |
|---|---|---|---|---|
| A1 | 单组 3 op 重叠（Canvas 之外的 quad+text+shadow），α=0.5 | 走 `Layer`；像素 = 合成结果（重叠区不是 `1-(1-a)^n`） | P4b（Windows） | pending:P4b（预期：`mixed_nesting_alpha` 同批层 golden；E13） |
| A2 | wrapper：父组只有子组，父 `Linear` 0.5 / 子 `Layer` 0.5 | 层内 op 的 `α_content == 1`；`α_composite(子) = local(子) × linear_up(子) = 0.5 × 0.5 = **0.25**`，**恰好 2 次乘法** | P4b（Windows） | pending:P4b（设计点名的 G14 wrapper 用例） |
| A3 | 三层混合：Layer 0.5 → Linear 0.5 → Layer 0.5 | `α_content`(最内 op)=1；`α_composite(L2)=0.5×0.5=0.25`；`α_composite(L1)=0.5×1=0.5` ⇒ **0.125，恰好 3 次乘法（三个 local 各一次）** | P4b（Windows） | pending:P4b（设计点名的 `mixed_nesting_alpha` 用例） |
| A4 | Linear 组内单 op + 边框 + 渐变，α=0.5 | `color0` 与 `color1` **都**乘 0.5 | P4b（Windows） | pending:P4b（设计点名的「边框+渐变淡出」用例） |
| A5 | GlyphRun 多实例（36 000）在 Linear 组内，α=0.5，**且显式声明 `no_self_overlap`** | 全部实例的颜色乘 0.5（判据是 op 数 + 不可自重叠）；**未声明时该组必须判为 `Layer`**，像素 = 合成结果 | P4b（Windows） | pending:P4b（设计点名的「GlyphRun 多实例淡出 / 组合标记自重叠」用例） |
| A6 | Canvas 在嵌套组内，α=0.5、父 0.5 | 两层 `Layer` 合成；Canvas 内容随组淡出（R-22 消除） | P4b（Windows） | pending:P4b（设计点名的「Canvas 嵌套」用例） |
| A6b | **Canvas α 例外的过渡期**：Canvas 在 α=0.5 组内 | Canvas 的 `α_content` **恒为 1**（保留现状 R-22），像素与现状逐字节一致（§3.3.6 过渡规则）。**有效期按平台**：Windows = P3d–P4a（P4b 起层生效）；mac/Linux = **P3d–P6a**（`layer_pass == true` 之前） | P3d（Windows：P3d–P4a；mac/Linux：P3d–P6a） | pending:P3d（过渡期逐字节一致；Windows 窗口在 P4a 前、mac/Linux 在 P6a 前） |
| A7 | 快路径组 + 内容与 α 同时变 | 基色重读正确；像素无跳变 | P4b（Windows） | pending:P4b（预期：快路径 golden + `chunk_version` 重读基色） |
| A8 | compact/复用后快路径 | 代际校验通过；旧 patch 不误用 | P4b（Windows） | pending:P4b（预期：chunk 代际 + 快路径 patch 反例） |
| A9a | **Layer** 组 α 从 0 淡入 / 淡出到 0 | 0 时不发合成 op、不建 target、按旧 bounds 清屏 | P4b（Windows） | pending:P4b（设计点名的「α 跨 0」用例） |
| A9b | **Linear** 组 α=0 | 颜色乘成 0（**允许仍发射**，`paint_emitted` 非 0）；像素全透明、damage 正确 | P4b（Windows） | pending:P4b（设计点名的「α 跨 0」用例） |
| A10a | α 跨 1.0 的**首帧与终帧**（**441 节点 = E11 的规模**） | 首帧 ≤**1.0 ms**；终帧（拆层）≤**1.0 ms**；中间帧 ≤5 µs | P4b（Windows） | pending:P4b（预期：E11 + 「α 跨 1.0 的首帧/终帧」用例） |
| A10b | α 跨 1.0 的**首帧与终帧**（**10k 子树 = E13 的规模**） | 首帧 ≤**2.5 ms**；终帧 ≤**2.5 ms**；中间帧 ≤5 µs（的「E11 ≤1.0 vs A10 ≤2.5」矛盾） | P4b（Windows） | pending:P4b（预期：E13 + 同批层 golden） |
| A11 | **`Linear`(wrapper 0.5) → `Layer`(0.5) → 单 op** | 层内 op 的 `α_content = 1`；合成 = **0.25**；乘法次数 = **2**。**公式验算**：`linear_up(Layer) = local(wrapper) = 0.5`、`local(Layer) = 0.5` ⇒ `α_content(op) = 1`（分支式：`channel == Layer`）、`α_composite = local × linear_up = 0.25` ✓；断言乘数来源「`α_composite(Layer)` 含 `local(Layer)` 与 `linear_up(=wrapper 0.5)`，**不含**任何层内乘数」 | P4b（Windows） | pending:P4b（设计点名的 `linear-in-layer` 用例） |
| A12a | **层内圆角 clip**：wrapper(0.5) → Layer → 圆角 clip 容器 → 500 图元 | α=0.5 与 α=1 的圆角边缘逐字节一致（α=1 不得有暗边）；clip 在层 pass 内施加一次（§3.3.4 契约⑤⑥） | P4b（Windows） | pending:P4b（预期：层 golden + 层池统计） |
| A12b | **祖先圆角 clip 在层外**：圆角 clip 容器 → wrapper(0.5) → Layer → 500 图元 | α=0.5 与 α=1 的**圆角边缘逐字节一致**；断言**合成 quad 的 clip 覆盖率只乘一次** | P4b（Windows） | pending:P4b（预期：层 golden + 层池统计） |
| A13 | **层 + 祖先 scroll**：Layer 组在滚动容器内滚动 1 px | 层内容像素**不变**、合成位置恰好变化 1 px（不是 2 px）；`#17`（层内 scroll 才重画）与 `#18`（层外平移）各走各的 | P4b（Windows） | pending:P4b（设计点名的「层+祖先 scroll」用例；E18） |
| A14 | **层 + 祖先 scale**：Layer 组在 scale=1.25 的祖先内 | 层 content 按 scale=1 栅格化、合成期缩放；层桶不因 scale 变化而重建（`LayerDegraded::Rebucket == 0`） | P4b（Windows） | pending:P4b（设计点名的「层+祖先 scale」用例；层池统计） |
| A15 | **popup 双 α 源**：popup root 的 `style.opacity=0.5` + `PopupFx.opacity=0.5` | 组 α = **0.25** 且只施加一次（`alpha_local` 两因子相乘，§3.3.1） | P4b（Windows） | pending:P4b（设计点名的「popup 双 α 源」用例；popup bench） |
| A16 | **Linear 套 Linear**：wrapper(0.5) → Linear(0.5) → 单 op | `α_content(op) = linear_up(op) × local(op) = 0.5 × 0.5 = **0.25**`，**恰好 2 次乘法** | P4b（Windows） | pending:P4b（与 A3 同批 mixed nesting 用例） |
| A17 | **层内容增长**：淡入过程中插入 200 px 高的子块 | 第 N 帧后桶扩大、旧∪新桶都重画；`LayerDegraded::Rebucket` 在**结构帧允许 1**、增量帧 **0**；INV-A7 的 `ceil(bucket×dpr) ⊇ target 像素包围盒` 成立 | P4b（Windows） | pending:P4b（预期：E13 增长档 + 层池统计） |
| A18 | **DPR × 活动层**：窗口内有 1 个含 500 唯一文本的活动 Layer，DPR 1.0→1.5 | `EffectNode.target` 有效键 `(bucket, dpr, format)` 变化 ⇒ **该窗口所有 Layer target 按新 dpr 重建 + 层内容重画 + damage 旧∪新**；**层内文本与直接渲染（同 dpr）逐字节一致**；`Rebucket` 只在结构帧 ≤1 | P4b（Windows） | pending:P4b（预期：E4d + 层 golden） |
| A19 | **Q12 逐图元降级的许可边界**：池超限的 Layer 组含**未声明** `no_self_overlap` 的 `GlyphRun`（组合标记） | **禁止降级**：`LayerDegraded::PerPrimitive` 必须为 0，落到第 3 级（`HalfRes`）或第 5 级（沿用旧 target）；**若强制降级** ⇒ 组合标记重叠区按 `1-(1-a)^n` 双乘 ⇒ 像素断言必须红。正向对照：组内全部 `Quad` + `overlap=No`（非门禁场景）⇒ 允许降级，且**降级后不得再发合成 op** | P4b（Windows） | pending:P4b（预期：层池超限压力场景 + 正/反两向像素断言） |

## 反向门禁（R1–R4，4 条）

| id | 语义 | 期望（照抄） | 首个生效阶段 | 载体 |
|---|---|---|---|---|
| R1 | 反向：把 `α_content` 改成含层 α | 测试必须红 | P4b | pending:P4b（预期：α 矩阵变异运行；§5.4 反向门禁） |
| R2 | 反向：快路径只乘 `color0` | 边框/渐变像素测试必须红 | P4b | pending:P4b（预期：A4 像素变异；§5.4 反向门禁） |
| R3 | 反向：层内容乘本层 α | 测试必须红 | P4b | pending:P4b（预期：A1/A6 变异运行；§5.4 反向门禁） |
| R4 | 反向：把**层之上的 Linear α** 也算进 `α_content` | **A11/A2/A3 必须红**（会得到 **0.125 / 0.125 / 0.0625** 而非 0.25 / 0.25 / 0.125） | P4b | pending:P4b（预期：A11/A2/A3 同时红；§5.4 反向门禁） |

## 条目计数核对（P0 交付自检）

| 范围 | 原文条目 | 本文件行数 | 核对 |
|---|---|---|---|
| §4.7.1 语义回归条目 | 10 条（原文无编号） | M1–M10 = **10** | ✅ |
| §4.7.2 组 α 矩阵 | A1–A19，其中 `A9`/`A10`/`A12` 拆分为 a/b、另有 `A6b` ⇒ **23 行** | A1, A2, A3, A4, A5, A6, A6b, A7, A8, A9a, A9b, A10a, A10b, A11, A12a, A12b, A13, A14, A15, A16, A17, A18, A19 = **23** | ✅（工作包文本写作「22 行」；按原文逐行核对为 23 行，本文件按原文登记，未增删） |
| R1–R4 反向门禁 | 4 条 | R1–R4 = **4** | ✅ |
| 合计 | **37 行** | **37** | ✅ |

## 阶段 → 待补载体清单（P0 视角）

| 阶段 | 本矩阵中在该阶段首次生效的条目 |
|---|---|
| P0 | M5（`size_of` 可观测，非门禁） |
| P2a | M7（颜色不进文本键） |
| P2b | M5（实例契约像素/`static_assert`） |
| P3b | M4（chunk 代际） |
| P3d | A6b（过渡期） |
| P4a | M7（继承 foreground）、M8（不参与继承）、M9、M10 |
| P4b | M1–M4、M6、M8（随组 α 淡出）、A1–A19（除 A6b）、R1–R4 |
