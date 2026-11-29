# 成熟 Web / 移动渲染架构调研：Blink+cc / WebRender / HWUI-RenderNode

> 角色：UI 引擎架构调研（web/mobile 线）
> 日期：2026-11-29
> 目标：为自研 Rust 桌面 GUI 引擎（`ui_core`）的**性能最优先重构**提取可落地机制
> 范围：Chrome/Blink + cc、Servo/Firefox WebRender、Android HWUI/RenderNode
> 方法：官方文档 + Chromium/AOSP/WebRender 源码 + 公开设计文档；**不修改任何代码**
> 证据约定：未标注的陈述均由文末 URL 的源码或官方文档直接支持；标【推断】的是基于源码结构的推理；标【算术】的是简单计算
> 同批调研：本目录 `baseline.md`（本仓性能基线）、`research-node-tree.md`（节点树/数据布局）、`research-gpu.md`（GPU 架构/后端）、`research-declarative.md`（Flutter/Qt/WPF）。本报告只负责 web/mobile 三套成熟架构，并在第 5 节与它们交叉校验。

---

## 0. 结论（TL;DR）

### 0.1 如果只抄 5 个机制（排序见第 7 节）

1. **保留式 paint chunk + 分层失效边界 + 未变项复用**（Blink paint invalidation / display item cache / subsequence cache）
   —— 直接对治本仓增量帧最确定的固定成本之一（≈30–33 ns/节点、随总节点数线性增长，`baseline.md` §2.2）。
2. **共享的渲染属性状态表**（cc/Blink property trees 的简化版：transform / clip / effect / scroll + chunk 引用）
   —— 让"只改属性不改内容"的更新不进入重绘，并消除当前 per-lane clip 栈重复与逐图元 alpha 戳。
3. **组 layer / effect 表 + 离屏 pass**（Blink effect tree + render pass；HWUI RenderLayer；WR picture composite）
   —— 修正组不透明度语义，并为"只改层属性不重绘子树"和后续纹理解缓存提供载体。
4. **按批处理键切 chunk + run 化**（WR batch / Qt batch root 的共同结论）
   —— 把 lane 切分依据从"节点边界"改成"批处理键 + 可变性分组"，降低 draw、顶点重放与实例写带宽。
5. **damage 驱动的重放收口 + 局部 present**（cc DamageTracker/partial swap；HWUI DamageAccumulator；WR per-tile dirty rect）
   —— 多脏区帧不重放全量 op、不整帧拷贝；与第 4 条互补。

**明确不抄**：全屏 tiling、checkerboarding、GPU-driven（indirect/compute culling）、viz 式跨进程 surface 聚合、浏览器式自动 layerization 启发式。理由见 §5.5 与 §5.6。

### 0.2 节点树 / 布局树要不要重构？

**结论：不拆树；要补"平表化的渲染状态层"。**

- Blink 的 DOM→LayoutObject 拆分前提在本仓不成立：Blink 拆是因为 1 个 DOM 节点可能对应多个 fragment（多列/分页）、匿名盒、`display:none` 等 1:N/N:1 关系（[core/paint README 的 Fragments 节](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md)）；本仓是 1 节点 = 1 盒、Node 树就是 taffy 布局树（`layout/taffy_tree.rs`），没有可跳过的冗余节点。
- 更关键的反向证据：**Blink 的官方 README 已把 PaintLayer 对象树标为待移除的旧实现**（原文：*"an old implementation detail of Blink … We would like to remove this class in the future"*），替代形态是 paint chunk（display item 的扁平序列）+ property tree state + 层列表；layer 列表在 property trees 之后"不再需要 layer 树"（[How cc Works](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)：*"When there are property trees, there is also no longer a need for a tree of layers, and instead an ordered list of layers can be used"*）。成熟方向是"平表 + 状态树"，不是再加一棵渲染对象树。
- 真正的结构性问题不是"Node=布局树"，而是 **Node 同时承担样式、布局输入/输出、绘制指令、damage、透明度、交互、a11y 七种角色**，且 336 B 热结构已无余量（`node/tree.rs` 字段；`node/tree/tests.rs` 基线注释写明"后续加字段须先装箱搬走冷字段"）。正确动作是把渲染状态外置为按 `NodeId` 平行的稠密侧表（与 `research-node-tree.md` 的"L2 + S1"结论一致），而不是复制一棵 RenderObject 树。

### 0.3 三条架构线的取舍一句话

- **Blink+cc**：成熟度最高、机制最全，但大量复杂度来自 Web 兼容（CSS 层化启发式、跨进程、网络内容渐进到达）。可抄"失效单位/属性状态/层效果/合成流水线"，不可抄"自动 layerization 与全屏 tiling 的整套启发式"。
- **WebRender**：把"display list → scene → tile cache → GPU batch"做到极致，且明确用 **spatial tree + clip chain 取代 layer tree**；但 picture cache 是为"滚动大内容 + 部分呈现"设计的，桌面 GUI 只在"大而稳定的子树"上局部可用。
- **HWUI**：与桌面 GUI 最接近的"单进程、保留 display list、RenderThread 渲染"模型；最值得抄的是 **display list 双缓冲同步、transform-aware damage、组 layer 自动提升规则、effect/RenderEffect 模型**；AOSP 源码里没有 cc 式 tiling（见 §4.5），可作为"tiling 不是 2D UI 必需品"的反证。

---

## 1. 方法与证据等级

| 等级 | 含义 | 本报告用法 |
|---|---|---|
| A | 官方文档 / 官方源码（Chromium、Mozilla、AOSP、Android Developers） | 机制原理、阈值、线程模型 |
| B | 官方设计文档 / 官方博客（chromium.org design docs、Chrome Developers RenderingNG 系列） | 架构演进、设计取舍 |
| C | 第三方复述/二手整理 | 仅用于定位线索，不单独作为结论依据 |
| 【推断】 | 由源码结构推导，无直接文字证据 | 明确标注，供决策者复核 |
| 【算术】 | 由已核实数字计算 | 标注推导过程 |

本报告优先使用源码里的**常量与注释**（阈值、tile 尺寸、内存策略）和官方文档里的**机制描述**；Chrome Developers / Android Developers 页面在本次网络环境下无法直接抓取全文，相关条目用检索摘要与官方源码交叉核对，URL 均给官方原文。

---

## 2. Chrome / Blink + cc

### 2.1 端到端流水线：阶段、产物、失效单位

Blink 文档生命周期在源码里是显式状态机（[`document_lifecycle.h`](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/document_lifecycle.h)）：

```
kVisualUpdatePending
→ kInStyleRecalc / kStyleClean
→ kInPerformLayout / kAfterPerformLayout / kLayoutClean
→ kInCompositingInputsUpdate / kCompositingInputsClean
→ kInPrePaint（建 paint property trees、发 paint invalidation）
→ kInPaint（生成 paint artifact、发 raster invalidation；CAP 生成/更新 composited layers）
→ kPaintClean
```

| 阶段 | 产物 | 失效单位 | 缓存 / 复用 | 线程 |
|---|---|---|---|---|
| Style | `ComputedStyle` | 每个脏元素/脏子树 | 样式共享、继承 | 主线程 |
| Layout（LayoutNG） | 不可变 fragment 树 | 脏布局子树（dirty bits） | fragment 不可变、可跨帧复用；增量重建"脊柱" | 主线程 |
| Compositing inputs | 层化输入（transform/scroll/fixed 等） | 每节点 | property tree 节点 | 主线程 |
| PrePaint | paint property trees + paint invalidation | 每个 display item client 的 visual rect | 属性节点共享、isolation boundary 截断 | 主线程 |
| Paint | `PaintArtifact`：display item 列表 + paint chunk | 每个 paint chunk / display item | display item cache、subsequence cache | 主线程 |
| Commit | LayerImpl 树 + property trees 快照 | 每个 layer / 属性节点 | pending/active/recycle 树 | 主线程→合成器 |
| Tiling / Raster | tile 纹理 | 每个 tile 的 raster invalidation | tile 复用、partial raster、image decode cache | 合成器 + raster worker + GPU |
| Activate / Draw | CompositorFrame（RenderPass + Quad） | 每个 quad / surface | active tree、SharedQuadState | 合成器 |
| Display（viz） | 屏幕像素 | damage rect | partial swap、hardware overlay | GPU 进程显示合成器 |

**关键点（对自研引擎最重要）**：Blink 的失效不是"节点脏→整树重画"，而是四级、逐级收窄的：

1. **Style/Layout 失效**：脏位沿树传播，但只重算受影响子树（[LayoutNG 设计](https://developer.chrome.com/docs/chromium/layoutng)）。
2. **Paint invalidation**：把"需要重画"缩小到**每个 display item client 的 visual rect**；PrePaint 阶段统一处理（[core/paint README · Paint invalidation](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md)）。
3. **Raster invalidation**：比较新旧 `PaintArtifact`，算出"哪些 layer 的哪些像素要重新 raster"；clip-only 变化只失效新旧 bounds 的差集，否则失效新旧两块的并集（[platform paint README · Raster invalidation](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md)）。
4. **Damage**：合成器再算"屏幕哪块要重画/重合成"（见 §2.7）。

> 对自研引擎的直接含义：现在只有"lane version → 重建 lane → damage rect"两级；缺的是 **paint 级（display item/chunk 复用）与 raster 级（chunk diff）** 这两级。

### 2.2 线程模型与调度

- **主线程**：Blink 生命周期（style→layout→prepaint→paint），把 paint chunk 与 property tree 提交给 cc（`commit`）。
- **合成器线程**：持有 pending/active/recycle 层列表、property trees，计算 draw properties、调度 tile raster、构建 CompositorFrame（[How cc Works](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)）。
- **Raster worker 线程池**：TileManager 生成 TaskGraph，按 tile 优先级并行 raster；GPU raster 因 context 锁一次只能一个 worker，图像解码可并行。
- **GPU 进程 / viz 显示合成器**：`SurfaceAggregator` 汇总各 producer 的 CompositorFrame，`DirectRenderer` 最终绘制；`Display` 按 vsync 驱动 BeginFrame（[cc/README](https://chromium.googlesource.com/chromium/src/+/main/cc/README.md)）。

调度器有两个关键设计（[How cc Works · Scheduling](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)）：

- **pending/active 双树**：commit 到 pending tree（raster 暂存区），raster 完成才 activate；active tree 在 raster 期间继续响应滚动/动画，**避免"半张新半张旧"**。
- **高延迟模式（high latency mode）**：主线程错过 deadline 时，先用 active tree 出帧，牺牲输入延迟换吞吐；恢复后再追回低延迟。raster 慢时允许第二个 BeginMainFrame 先跑，但 commit 会被 scheduler 拦住等 activation。

> 自研引擎已有 `kytrix-compositor` 线程、`LatestFrame` 合并、`InFlightRing`，形态上与 cc 的 pending/active 接近；差距在 **"commit 的失效范围"**（是否值传递整帧/全量 lane）与 **"高延迟/追赶策略"**（当前是 latest-wins 合并，可能丢中间帧）。

### 2.3 机制卡：Blink paint invalidation + paint 结果缓存

- **原理**：PrePaint 阶段对"需要重画"的对象标记 paint invalidation，并给出 visual rect（该对象所有 display item 的包围盒，位于其 transform 节点空间）。Paint 阶段遍历时，如果 painter 产出的 `DrawingDisplayItem` 与上一帧完全相同，直接复用缓存项；如果整个 `PaintLayer`（或 stacking context）确认无变化，用 **subsequence cache** 整体复用其 display item 序列。PaintController 会把 display item 序列切成 **paint chunk**：相邻、且共享同一 `PropertyTreeState` 的 display item 归为一个 chunk。
- **失效与缓存粒度**：display item（最小）/ paint chunk（层化与 raster 失效单位）/ stacking context（subsequence 复用单位）。
- **性能收益**：未变内容不重新记录绘制指令；paint chunk 的稳定 id 使 raster invalidation 可以做**新旧 diff**，而不是整层重栅格。
- **成本**：需要稳定的 client/item/chunk id、上一帧 artifact 的保留（内存）、以及正确的 invalidation 原因分类（clip-only vs 其它）。
- **对自研引擎的适用性：直接借鉴 + 改造**。本仓已有 lane（≈chunk）+ `version` + `reusable` 判定，但：
  - lane 是"每节点一条"，无法跨节点合并同状态图元；
  - paint 阶段仍然**递归访问所有节点**（`paint_node` 全树 walk；`PaintNodeState.reusable` 只省 lane 重建，不省 walk）；
  - 没有 display item 级缓存，文本重编码仍逐 run 分配。
  改造点：给每个 chunk 稳定 id + 上一帧 chunk 列表；用"脏节点集合 + 子树失效边界"把 walk 剪枝；保留 `Arc<[Primitive]>` 段并做 chunk diff 产生 raster/damage。
- **证据**：[core/paint README · Paint result caching](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md)、[platform paint README · Paint controller](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md)、[RenderingNG data structures](https://developer.chrome.com/docs/chromium/renderingng-data-structures)。

### 2.4 机制卡：paint chunk + 属性状态 → layerization（CAP）

- **原理**：Paint 阶段维护"当前 property tree state"（transform/clip/effect/scroll 四个节点的组合），把 display item 序列切成 chunk。**层化发生在 paint 之后**（CAP，Compositing After Paint）：`PaintArtifactCompositor` 把 chunk 列表转成 `cc::Layer` 列表；先为每个 chunk 建 `PendingLayer`，再尝试合并，合并失败的原因包括：属性节点上有直接层化理由、层间内容交错（overlap testing）、合并后面积浪费过大（sparsity，`kMergeSparsityAreaTolerance`）。
- **失效与缓存粒度**：chunk（层化输入）/ cc::Layer（合成与 raster 单位）；层化结果可被 `DirectlyUpdateTransform`、`UpdateRepaintedLayers` 等快路径绕过（当层化不会变时）。
- **性能收益**：把"哪些内容一起栅格/一起变换"从"绘制时猜测"变成"绘制后统一决策"；paint 不需要查询层化状态，避免层化→重绘→层化抖动的循环（BlinkNG 明确把层化移到 paint 之后，并删除了旧的 compositing query 断言）。
- **成本**：PAC 每次 Update 要遍历 chunk、做 overlap/sparsity 测试；层化启发式本身复杂。
- **对自研引擎的适用性：借鉴"分离"而非"启发式"**。保持 paint 不感知层；在 paint 之后用一张**显式的 effect/layer 表**（由 API/样式声明 + 少数自动规则）决定离屏与合成，而不是复刻浏览器的 overlap/sparsity 启发式。
- **证据**：[platform paint README · Paint artifact compositor](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md)、[BlinkNG（layerization moved after paint）](https://developer.chrome.com/docs/chromium/blinkng)、[document_lifecycle.h（kInPaint 注释"For CAP, composited layers are generated/updated"）](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/document_lifecycle.h)。

### 2.5 机制卡：property trees（transform / clip / effect / scroll）

- **原理**：cc 不再用"父层属性递归作用到子层"的方式计算变换/裁剪/效果，而是独立的属性树（现代 cc 含 transform / clip / effect / scroll；How cc Works 的早期文本只列了前三棵）；每个 layer（或 Blink 的每个 paint chunk）只持有对应节点 id。属性更新只需改对应节点，复杂度从 O(layers) 降到 O(interesting nodes)；层与层之间也退化成有序列表，不再需要树。
- **失效与缓存粒度**：属性节点（一次更新影响其子树）；节点本身可共享（多个 chunk 指向同一 clip/effect 节点）。
- **性能收益**：动画/滚动只改属性节点，不触发 layout/paint；clip/effect 去重减少 raster 状态；`O(interesting nodes)` 的更新成本是 cc 处理大页面的核心。
- **成本**：属性树构建（Blink 的 PrePaint 遍历）+ 失效传播的脏位设计；错误共享/生命周期管理复杂。
- **对自研引擎的适用性：改造（简化版）**。当前每个 lane 内联 `Clip(ClipOp::Push/Pop)`，最多 8 层；`Lane::rounded_clip_depth()` 在 canvas 绘制路径上扫描 lane（`paint/canvas.rs`）；alpha 直接乘进每个图元。应改为：
  - 三张平表：`TransformNode`（含 scroll offset）、`ClipNode`（矩形+圆角，父指针）、`EffectNode`（opacity/filter）；
  - chunk 引用节点 id，不再内联 push/pop；
  - 组 effect 由 EffectNode 表达（见 §5.4）。
  先做 transform/clip/effect 三棵，scroll 复用现有 slot 表即可；不必做完整的 4 棵树与 cross-frame 共享。
- **证据**：[How cc Works · Property Trees](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)、[platform paint README · Paint properties](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md)。

### 2.6 机制卡：compositing reasons（什么时候值得一层）

- **原理**：Blink 把"为什么这棵子树要独立合成"枚举成 `CompositingReason`，再由层化算法转成 cc layer。源码里的直接理由包括：3D transform、**active transform/scale/rotate/translate/opacity/filter/backdrop-filter 动画**、`will-change` 系列、fixed/sticky、iframe、video/canvas/plugin、overflow scrolling、backdrop-filter、mask/blend 等。
- **失效与缓存粒度**：每个属性节点/元素；层一旦存在，其内容可独立 raster 并只更新属性（transform/opacity）。
- **性能收益**：让"每帧都在变的属性"与"基本不变的内容"解耦；动画/滚动在合成器线程或 GPU 上完成，不需要重绘。
- **成本**：层数增加 → GPU 内存、合成开销、overlap 处理；过度层化会伤性能（所以才有 will-change 的滥用问题）。
- **对自研引擎的适用性：不照搬枚举，只抄原则**。桌面 GUI 没有 CSS 的 `will-change` 语义，但有明确的产品语义：
  - 弹层/菜单的淡入淡出、缩放（本仓 `PopupTransform` 已把 opacity/scale 作为浮层属性）；
  - 大面积滚动容器（虚拟列表）；
  - 显式声明的动画子树。
  这些应通过 **EffectNode/Layer 表**显式建立，而不是运行时用 overlap 启发式猜。
- **证据**：[compositing_reasons.h](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/compositing_reasons.h)、[core/paint README · Compositing algorithm](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md)。

### 2.7 机制卡：damage（invalidation ≠ damage）

- **原理**：Chrome 区分三层"变化"：
  - **paint invalidation**：文档里哪些内容需要重画；
  - **raster invalidation**：哪些 layer 的哪些像素需要重栅格（含首次 raster、纹理丢弃等"合成失效"）；
  - **damage**：屏幕上哪些像素需要重画/重合成（draw invalidation）。
  damage 又分 **invalidation damage**（raster 变化导致）与 **expose damage**（层被移走/新增/重排，没有 raster 变化但屏幕要更新）。`DamageTracker` 计算 damage 并随 CompositorFrame 提交，用于 **partial swap**（只更新屏幕脏区，省电）和 **hardware overlay**（只更新 overlay 区域，不必重合成整个 scene）。
- **失效与缓存粒度**：每帧屏幕 damage rect 集合；raster 层按 tile/layer 的 invalidated region。
- **性能收益**：小范围变化只付小范围合成/呈现成本；对桌面 4K/多窗口尤其重要。
- **成本**：damage 计算的正确性（transform/clip/occlusion/层序变化都会产生 expose damage）；rect 合并策略；后端 partial present 能力差异。
- **对自研引擎的适用性：直接借鉴（已有基础）**。本仓已有 `DamageAccumulator`（最多 16 个 rect、超限合并、超 50% 面积退化为全帧）、`Plan::Full/Partial`、Linux 的 swapchain 分区拷贝计划；但 **Windows/Metal 后端基本没有把 damage 用于 scissor / 局部重放**，GPU 仍按整帧实例重放。应把 damage 从"present 提示"升级为"渲染输入"：scissor/pass 裁剪、per-rect op 区间（`research-gpu.md` P0 #3）。
- **证据**：[How cc Works · Damage](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)、[cc/README · Damage](https://chromium.googlesource.com/chromium/src/+/main/cc/README.md)。

### 2.8 机制卡：tiling / tile priority / checkerboarding

- **原理**：`PictureLayer` 的内容被切成 tile（软件 raster 约 256×256；GPU raster 约"视口宽 × 1/4 视口高"）。`TileManager` 收集 active tree 需要绘制的 tile、pending tree 需要 activate 的 tile、视口附近的低优先级 tile，以及离屏图片解码任务；按 `TilePriority` 排序并分配 GPU 内存预算，超出预算的低优先级 tile 被回收/降级。tile 缺失时先画棋盘格（checkerboard），等 raster 完成再替换；pending tree 保证 activation 时所有必需 tile 已就绪，避免"半张新半张旧"。
- **失效与缓存粒度**：tile（raster 与内存单位）；`PictureLayerTiling` 支持多 scale（pinch/zoom）。
- **性能收益**：把大 layer 的 raster 工作切成可并行、可优先级调度、可增量失效的小块；内存可控（按优先级分配/回收）。
- **成本**：tile 管理、多 scale 启发式（How cc Works 原话 "change them at your own peril"）、seam/AA、内存碎片；GPU raster 一次只能一个 worker（context 锁）。
- **对自研引擎的适用性：不抄全屏 tiling；只抄"按需分块纹理缓存"**。cc 自己也不是所有 layer 都 tiling：`max_untiled_layer_size = 512×512`（小于该尺寸的层可以整张纹理），tile 默认 256×256；这套机制是为"大层 + 多 scale + 异步内容"设计的。本仓窗口通常 1 张全屏 swapchain，draw 的是实例/几何，不是大 layer 的 raster；全屏 tiling 会把现有 damage/实例复用收益吃掉。可借鉴的局部形态见 §7 的 P1 条件项（子树纹理解缓存）。
- **证据**：[How cc Works · PictureLayer/Raster](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)、[layer_tree_settings.cc（256×256、512×512、64 MB）](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc)、[tile_manager.h](https://chromium.googlesource.com/chromium/src/+/main/cc/tiles/tile_manager.h)、[Multithreaded Rasterization](https://www.chromium.org/developers/design-documents/impl-side-painting/)。

### 2.9 机制卡：occlusion culling

- **原理**：合成器按**从前往后**遍历层/effect tree，`OcclusionTracker` 维护"已被不透明内容遮挡的区域"；查询当前层的可见区域时返回未被遮挡部分，层内被完全遮挡的 draw quad 可以跳过；每离开一个层就把它的不透明区域并入遮挡集合。小于 `minimum_occlusion_tracking_size`（默认 160×160）的遮挡不跟踪，避免记账成本超过收益。
- **失效与缓存粒度**：每帧的层遍历；遮挡区域 per render target。
- **性能收益**：跳过被完全遮挡内容的 raster/draw；对大页面/多层 UI 明显。
- **成本**：需要不透明性判定、正确的层序/effect 边界；遮挡记账本身有成本，所以有最小尺寸阈值。
- **对自研引擎的适用性：暂不采纳（条件项）**。理由：
  - 本仓是单窗口、扁平 chunk 列表，遮挡关系随数据每帧变化；`research-gpu.md` §0.4 明确把 occlusion culling 列为"收益不抵复杂度"；
  - 现有 damage 已经剔除了"不在脏区"的图元，剩余 overdraw 主要靠片元取数优化（`research-gpu.md` P0 #1）解决；
  - 若未来出现"大面积不透明面板覆盖大量底层内容"的固定布局，可先做**廉价的"完全覆盖矩形"跳过**（类似 `SimpleEnclosedRegion` 的整块判定），而不是完整 OcclusionTracker。
- **证据**：[occlusion_tracker.h](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/occlusion_tracker.h)、[layer_tree_settings.cc（160×160）](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc)。

### 2.10 机制卡：image decode cache（cc 的 raster cache 实体）

- **原理**：常见说法里的 cc "raster cache" 在现行源码里主要落到两处（没有单独暴露的 `RasterCache` API）：
  - **tile 纹理缓存**（TileManager，见 §2.8）；
  - **ImageDecodeCache**：为每个 `DrawImage` 生成 decode task，按 cache key（图像 + 缩放/质量 + 色彩空间）缓存解码结果（软件 bitmap 或 GPU texture），raster 线程通过 `DecodedDrawImage` 取用；TileManager 为每个图像解码建独立 task，避免阻塞 raster。
  大图可用 **checker imaging** 渐进解码（`enable_checker_imaging` / `min_image_bytes_to_checker`）：先以低分辨率占位、可见后再解码全分辨率，避免大图 decode 造成长时间空白。
- **失效与缓存粒度**：每个 DrawImage/cache key；与 tile 缓存分离；GPU 模式下解码结果上传为纹理并计入 discardable memory。
- **性能收益**：How cc Works 明确指出图像解码是 raster 中"最贵的一部分"；缓存避免重复解码/缩放/上传；checker imaging 降低首帧内存与延迟。
- **成本**：解码缓存内存、缩放变体数量、纹理上传；缓存淘汰策略。
- **对自研引擎的适用性：已具备/扩展**。本仓已有图片图集与 `ResourceCache`（`paint/atlas.rs`、`render/atlas.rs`、`app/resources.rs`），与 cc 的 image decode cache 对应；可补的是**变体缓存键**（fit/DPR/色彩空间）与**大图降采样占位**，不需要独立的 raster cache 抽象。
- **证据**：[image_decode_cache.h](https://chromium.googlesource.com/chromium/src/+/main/cc/tiles/image_decode_cache.h)、[How cc Works · Image Decoding](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)、[layer_tree_settings.cc（checker imaging）](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc)。

### 2.11 机制卡：raster invalidation 的两级 diff

- **原理**：`RasterInvalidator` 按 paint chunk id 匹配新旧 artifact：
  - 新增/消失的 chunk → 新旧 bounds 全失效；
  - chunk 后移（reorder）可能暴露下方内容 → 新旧 bounds 都全失效；
  - 只有 clip 变化 → 失效新旧 bounds 的差集（增量）；
  - 否则进入 display item 级 diff，按 client 的新旧 visual rect 决定全失效/增量失效。
- **失效与缓存粒度**：chunk 与 display item 两级。
- **性能收益**：避免"改一个像素、重栅格整层"；是 display list 保留式渲染的关键闭环。
- **成本**：需要稳定的 chunk/item id 与上一帧 artifact；reorder/层序变化要正确处理 expose。
- **对自研引擎的适用性：改造（高价值）**。现在 lane 重建后整条 lane 的 `Arc<[Primitive]>` 全量替换（`delta.rs` 每变更 lane 一次 `to_vec`），没有 chunk diff；应引入 chunk id + 新旧 chunk 比对，输出 damage 与"可复用段"。
- **证据**：[platform paint README · Raster invalidation](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md)。

### 2.12 机制卡：viz / display compositor（RenderPass + Quad + Surface 聚合）

- **原理**：cc 的输出是 `CompositorFrame`：元数据 + 有序 RenderPass 列表；每个 RenderPass 是 DrawQuad 列表；quad 通过 `SharedQuadState` 共享 transform/clip/opacity 等状态。需要离屏的效果（mask、filter/blur、旋转裁剪、**子树 opacity**）会生成额外 RenderPass（先渲染到纹理，再作为 RenderPassDrawQuad 合成）。多个 producer（渲染进程、浏览器 UI、OOPIF）的 frame 由 `SurfaceAggregator` 聚合，`DirectRenderer` 按 damage 做 partial swap，或把内容提升为 hardware overlay 交给显示控制器。
- **失效与缓存粒度**：RenderPass（离屏目标）/ Quad（绘制单位）/ Surface（producer 输出）。
- **性能收益**：把"效果"表达成显式的离屏 pass，使 opacity/filter/mask 的语义正确且可缓存；SharedQuadState 降低逐 quad 状态；overlay 降低合成功耗。
- **成本**：RenderPass 排序/依赖、离屏纹理生命周期、跨进程 surface 管理。
- **对自研引擎的适用性：只借"RenderPass/离屏 pass"概念，不做跨进程 Surface 聚合**。本仓三后端已有 render pass 概念（各后端 renderer/pipeline），需要的是把 effect 表映射为"主 pass + N 个离屏 pass + 合成 pass"，并统一三端 RT 生命周期；多窗口已经是独立 surface，不需要 viz 式聚合。
- **证据**：[cc/README · Render Pass/Quad/Shared Quad State](https://chromium.googlesource.com/chromium/src/+/main/cc/README.md)、[How cc Works · Compositor frames, render passes, quads](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)。

### 2.13 cc 究竟什么决定帧时间 / 内存（结论）

【推断，基于上述源码机制 + 本仓基线】按影响排序：

1. **主线程的失效范围**（style/layout/paint 是否只碰脏子树；display item/chunk 是否复用）——决定"改一点东西"的 CPU 成本，是桌面 UI 的第一瓶颈。
2. **property tree 更新 vs layer 重建**——只改 transform/opacity/scroll 不应触发 paint/raster；否则动画成本随内容规模增长。
3. **raster 工作量与 tile 内存预算**——决定大内容/首次呈现/缩放的 GPU 与内存；桌面 UI 可用"按需纹理缓存"替代全屏 tiling。
4. **GPU 端的状态/带宽**（draw call、纹理采样、overdraw、clip 复杂度）——本仓对应 `research-gpu.md` 的片元取数与文本图元通道问题。
5. **commit/activation 流水线与 damage/partial present**——决定输入延迟与多脏区帧的呈现成本。

---

## 3. Servo / Firefox WebRender

### 3.1 数据流：display list → scene → frame → GPU batch

- **API 模型没有 layer**：应用提交 `BuiltDisplayList`（含可嵌套的 stacking context）与资源更新；`RenderApi` 在独立线程处理，文档明确"frame = 当前屏幕上的几何"，由 `set_display_list()` 触发（[webrender/src/lib.rs](https://github.com/servo/webrender/blob/main/webrender/src/lib.rs)）。
- **Scene building 在 scene builder 线程异步执行**：把可序列化的 display list 转成内部 scene；核心工作包括构建 primitive list、为需要 surface/缓存的内容创建 picture、维护 stacking context 栈、拼接多个 display list、以及 **interning**（检测跨 display list 不变的保留状态）（[scene_building.rs 模块文档](https://github.com/servo/webrender/blob/main/webrender/src/scene_building.rs)）。
- 每帧在 frame builder 里生成 render task graph / picture tree / batches，再由 GPU 按 batch 绘制。

> 对本仓：本仓的 `SceneDelta` + lane 段复用已经是"display list 增量"的雏形；WR 的增量点是 **scene builder 异步 + interning**（跨帧识别不变对象）。如果本仓要把 paint/scene 构建移出 UI 线程，WR 是可直接对照的形态。

### 3.2 机制卡：spatial tree / clip chain 取代 layer tree

- **原理**：WR 的定位/裁剪曾由一棵 Layer 树承担（官方文档原话：`SpatialTree` 的名字是"when this tree was a tree of Layers"的历史遗留）；现在所有定位与裁剪由 `SpatialTree` 承担：
  - `SpatialNode` 分三类：reference frame（变换/透视）、scrolling node（滚动偏移）、sticky frame（sticky 定位）；
  - `ClipNode` + `ClipChain` 表达"一个 item 被哪些 clip 作用"，**clip 的 spatial node 与 item 自身的 spatial node 完全解耦**；
  - 兼容坐标系（只差 2D 平移）的 clip 可以合并，避免生成 mask；
  - 每个 spatial node 的 screen-space transform 写入 `TransformPalette`，shader 直接可用。
- **为什么放弃 layer 树**（官方文档原文的因果）：
  - 原始设计把 clipping/scrolling/transform 都作为 stacking context 的层级属性，**无法表达非层级裁剪**：sticky、滚动区域内外交错的内容、同一滚动根下不同 clip、部分继承部分不继承的 clip；
  - layer 树同时承担"定位 + 裁剪 + 缓存"三种职责，边界情况多且难优化；
  - 改成 spatial tree + clip chain 后，定位/裁剪可以独立更新，且天然适合 GPU（transform palette、clip mask）。
- **失效与缓存粒度**：spatial node / clip node（属性更新）；不再有"层"这一层失效单位。
- **性能收益**：滚动/变换只更新 spatial node；clip 复用减少 mask 生成；shader 侧变换查表。
- **成本**：scene building 更复杂（要构建 spatial tree/clip chain）；失去"层"作为天然 raster cache 单位的便利（WR 用 picture cache 补回来）。
- **对自研引擎的适用性：改造（clip 去重 + transform/scroll 节点化）**。本仓滚动已有 slot 表；clip 还在 lane 内联，应改为共享 ClipNode + chunk 引用；transform 目前只有 popup scale/offset 特例，缺少通用节点。**不要**引入完整 spatial tree（sticky/reference frame 语义对本仓无需求），只借"共享节点 + 解耦"。
- **证据**：[CLIPPING_AND_POSITIONING.md](https://hg.mozilla.org/mozilla-central/file/tip/gfx/wr/webrender/doc/CLIPPING_AND_POSITIONING.md)、[spatial_tree.rs](https://github.com/servo/webrender/blob/main/webrender/src/spatial_tree.rs)、[CLIPPING_AND_POSITIONING 原文："The name is a holdover from when this tree was a tree of Layers"](https://hg.mozilla.org/mozilla-central/file/tip/gfx/wr/webrender/doc/CLIPPING_AND_POSITIONING.md)。

### 3.3 机制卡：picture cache（slices + tiles + 依赖四叉树 + dirty rect）

- **原理**：
  - scene 被切成少量 **slice**（典型：content slice、UI slice、被前两者遮住的 background UI slice）；每个 slice 由固定尺寸 tile 组成。源码常量 `TILE_SIZE_DEFAULT = 1024×512` 设备像素（模块注释写的是 2048×512 / UI slice 128×128，与常量不一致；本报告以常量与 `picture_textures` 的默认值为准，【推断】注释未同步）；滚动条另有 1024×32 / 32×1024。
  - **每个滚动根一个 slice**；超过上限时把剩余内容合并成单 slice，避免 GPU 内存/合成开销失控。注意：`picture.rs` 模块文档写"currently 8"，`tile_cache.rs` 常量是 `MAX_CACHE_SLICES = 12`；两者不一致，本报告以源码常量为准【推断：模块文档滞后】。
  - 每个 tile 记录影响它的依赖（primitives、clips、image keys、opacity bindings、transforms）；依赖列表每帧重建并与上一帧比较，判断 tile 是否变化；primitive 依赖组织成**四叉树**，失效叶子的并集 = per-tile dirty rect，作为重放时的 scissor，并可用于 partial present。
  - tile cache 状态（tiles、spatial nodes、opacity bindings、root transform 等）**跨 scene 保留**（`PictureCacheState` "Picture-caching state to keep between scenes"）。
  - **compositor surfaces**：video/WebGL 等大且频繁变化的 primitive 可提升为原生合成表面，直接从 tile 中"挖洞"（cutout），避免每帧使 tile 失效；tile 与 surface 重叠时走 overlay/alpha 路径。每 picture cache 最多 4 个 compositor surface。
- **失效与缓存粒度**：tile（1024×512）/ slice（滚动根）/ 依赖项（primitive/clip/image/opacity/transform）。
- **性能收益**：滚动时只重绘新暴露的 tile + 变化 tile 的 dirty rect；静态内容零重绘；大内容分块使 GPU 内存可控。
- **成本**：tile 管理/依赖跟踪/四叉树维护；大 tile 意味着 dirty rect 可能很大（改一个像素可能重绘 1024×512 的一块）；源码里存在 `SubpixelMode` 与 quality setting，说明多个 slice 会限制 subpixel AA 的可用范围（取舍项）。
- **对自研引擎的适用性：改造/按需（不是全屏 picture cache）**。本仓窗口内容不是"大 layer + 滚动"，而是"很多小 chunk + damage"；直接套 tile cache 收益有限。可借的是：
  - **tile 作为"大而稳定子树"的缓存单位**（如背景图、复杂图表、静态面板），tile 尺寸按本仓 GPU 预算选（不必 1024×512，512×512 或整块纹理更现实）；
  - **依赖列表 + dirty rect** 的思路：对缓存条目记录"影响它的 chunk/资源"，变化时只失效相关条目；
  - **跨帧保留 + 按需过期**（WR tile 引用计数、`picture_textures` 的 expire_old_tiles）。
- **证据**：[picture.rs 模块文档与常量](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs)、[tile_cache.rs（MAX_CACHE_SLICES=12）](https://github.com/servo/webrender/blob/main/webrender/src/tile_cache.rs)、[picture_textures.rs（tile 过期/复用）](https://github.com/servo/webrender/blob/main/webrender/src/picture_textures.rs)。

### 3.4 机制卡：compositor surfaces（原生 overlay / cutout）

- **原理**：把"大且每帧变化"的内容（video、WebGL canvas）提升为原生合成表面，直接由 OS 合成器叠加；tile 中对应区域挖洞，避免这些内容进入 tile 缓存导致整 tile 失效。只有 opaque primitive 才能提升；tile 与 surface 重叠时切 overlay/alpha 模式。
- **失效与缓存粒度**：compositor surface（独立 surface，不进入 tile cache）；surface 内容每帧更新，不影响相邻 tile。
- **性能收益**：视频/Canvas 不使 tile 失效，省 raster 与带宽；原生 surface 可走硬件 overlay。
- **成本**：排序/挖洞/alpha 正确性；平台相关（合成器能力）。
- **对自研引擎的适用性：暂不适用**。本仓 Canvas 是"引擎图元逃生口"，没有视频/外部 surface；若未来接入视频/地图/WebView，可借鉴"独立 surface + 挖洞"而不是把其内容塞进 chunk。
- **证据**：[picture.rs 模块文档 · Compositor Surfaces](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs)、[MAX_COMPOSITOR_SURFACES](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs)。

### 3.5 机制卡：GPU batching（brush batch / clip mask tile / instancing）

- **原理**：scene 的 primitive 在 frame build 时按 **batch key** 分组：`BrushBatchKind`（Solid / Image / LinearGradient / Opacity / TextRun / YuvImage / MixBlend / SplitComposite…）+ 纹理/混合模式等；每个 batch 写实例数据，GPU 一次 instanced draw。复杂 clip 生成 mask：小 clip 直接画，大 clip 按 **128×128 tile** 分块（`CLIP_RECTANGLE_TILE_SIZE = 128`，面积超过 4 个 tile 才分块）。`TransformPalette`、`ZBufferId` 等把变换/排序信息放进 GPU 常量/实例。
- **失效与缓存粒度**：batch key 级别；primitive 内容/顺序变化 → 重建 batch 与实例数据（WR 的 interning 减少重建）。
- **性能收益**：draw call 与状态切换大幅减少；clip mask 分块避免超大 mask 纹理；实例化适合 2D UI 的大量同构图元。
- **成本**：batch key 设计、实例数据布局、clip mask 缓存。
- **对自研引擎的适用性：直接借鉴"batch key 驱动切分"**。本仓 lane 按节点切，导致同材质/同 clip 的图元分散；应引入 batch key（pipeline/材质/纹理页/clip 状态/可变性），并让 chunk 划分服从 batch key。与 `research-gpu.md` 的"run 化/字形 run"结论一致。
- **证据**：[batch.rs（BrushBatchKind、CLIP_RECTANGLE_TILE_SIZE）](https://github.com/servo/webrender/blob/main/webrender/src/batch.rs)。

### 3.6 机制卡：effect / opacity 的 picture composite

- **原理**：WR 把 CSS filter（含 `Filter::Opacity`）表达为 picture 的 `PictureCompositeMode`；需要效果的 picture 渲染到中间 surface（render task）再合成。opacity 还可作为 shader 参数（`get_shader_opacity`）或 `BrushBatchKind::Opacity` 处理；动画 opacity 通过 binding 传递，不重建 display list。
- **失效与缓存粒度**：picture / 中间 surface；opacity binding 变化只影响依赖该 binding 的 tile/surface（WR 的 opacity bindings 依赖跟踪）。
- **性能收益**：组 opacity/filter 语义正确；opacity 动画只改 binding；中间 surface 可按需缓存。
- **成本**：离屏 surface 的分配/合成开销；大 surface 内存。
- **对自研引擎的适用性：改造（组 opacity 的正确实现）**。见 §5.4。
- **证据**：[picture.rs `PictureCompositeMode`](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs)、[scene_building.rs（Filter::Opacity/CompositeMode 构建）](https://github.com/servo/webrender/blob/main/webrender/src/scene_building.rs)、[batch.rs（BrushBatchKind::Opacity / get_shader_opacity）](https://github.com/servo/webrender/blob/main/webrender/src/batch.rs)。

### 3.7 与 cc 的取舍对比

| 维度 | cc/Blink | WebRender |
|---|---|---|
| 层模型 | layer 列表 + 4 棵 property trees；layerization 由 Blink PAC 决定 | 无 layer 树；spatial tree + clip chain + picture tree；缓存单位是 slice/tile |
| 失效驱动 | paint chunk diff → raster invalidation；damage | 依赖列表 diff → per-tile dirty rect |
| 缓存单位 | tile（256²）+ layer + image decode cache | picture cache tile（1024×512）+ compositor surface |
| 效果 | RenderPass（离屏） | picture composite（render task 中间 surface） |
| 滚动 | composited layer + property tree | 每个 scroll root 一个 slice |
| 复杂度来源 | Web 兼容 + 多进程 + 层化启发式 | 数据驱动失效 + tile cache + GPU batch |
| 对本仓的启发 | 失效分级、属性状态、effect/layer 语义 | 数据驱动失效、batch key、tile 作为"大而稳定子树"缓存 |

---

## 4. Android HWUI / RenderNode

### 4.1 RenderNode 模型：display list + 属性 + 双缓冲同步

- **RenderNode 是 display list 的载体**：Android 官方定义是"记录批量绘制操作、并在绘制时应用渲染属性的结构"（[RenderNode API](https://developer.android.com/reference/android/graphics/RenderNode)）；AOSP 源码里 `RenderNode` 持有 `mDisplayList` 与 `mStagingDisplayList`，UI 线程通过 `setStagingDisplayList()` 写入 staging，RenderThread 在帧同步时 `syncDisplayList()` 切换（[RenderNode.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderNode.cpp)）。
- **属性与 display list 分离**：位置/大小/alpha/transform/clip/layer type 等在 `RenderProperties` 中，display list 只记录绘制命令；属性变化可以只更新属性，不必重录 display list。
- **线程**：UI 线程录制 display list 并写 staging；RenderThread 在 vsync 回调里同步属性/display list、构建绘制树、提交 GPU。`RenderThread` 用 Choreographer 获取 vsync/frame deadline，并把帧回调任务安排在 `frameTime + (deadline - frameTime)/4`（[RenderThread.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/renderthread/RenderThread.cpp)）。
- **性能收益**：UI 线程与渲染线程解耦；属性动画（alpha/translation）可只改属性；display list 双缓冲避免渲染线程读到半更新数据。
- **成本**：staging 内存/同步；跨线程属性一致性。
- **对自研引擎的适用性：已具备（形态等价）**。本仓 `SceneDelta` + `FramePayload` 值传递 + compositor 线程已实现"UI 线程产出 delta，渲染线程消费"；可借鉴的是**属性与 display list 分离**：现在 opacity/scroll/transform 仍会触发 lane 重建或逐图元 alpha，应该走独立属性通道。
- **证据**：[RenderNode.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderNode.cpp)、[RenderProperties.h](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderProperties.h)、[HardwareRenderer API](https://developer.android.com/reference/android/graphics/HardwareRenderer)。

### 4.2 机制卡：DamageAccumulator（transform-aware 脏矩形）

- **原理**：`DamageAccumulator` 维护一个变换栈（RenderNode / Matrix4 / None）；每个节点在栈上 `pushTransform`，脏矩形先记录在 `pendingDirty`；`popTransform` 时把 pendingDirty 通过当前变换映射到父空间并 `join` 到父的 pendingDirty。透视变换无法可靠映射时，直接退化为 `DIRTY_MIN..DIRTY_MAX`（全脏）。根节点的 dirty rect 作为窗口 damage 交给后续合成（【推断】基于 `DamageAccumulator` 的栈式设计；窗口级提交路径在 `CanvasContext`/`SkiaPipeline`）。
- **失效与缓存粒度**：节点/层内 dirty rect；硬件层更新时用 `peekAtDirty` 拿到层内 damage，只重绘层内该区域。
- **性能收益**：属性/内容变化只更新受影响区域；层纹理可局部更新；窗口级 damage 交给系统合成器做局部合成。
- **成本**：变换栈维护；透视/复杂变换退化；damage 合并策略。
- **对自研引擎的适用性：直接借鉴（已有基础）**。本仓 `render/damage.rs` 已有 AA padding、覆盖合并、最大 16 rect、50% 退化全帧；缺的是：
  - **按 chunk/lane 的 damage 传播**（现在 lane 级 damage 汇总后成为整帧 rect 集合）；
  - **后端真正按 damage 裁剪绘制**（Windows/Metal 目前基本整帧重放）；
  - **透视/复杂 transform 的保守退化**（本仓只有 popup scale，暂无透视，但缩放/旋转要定义退化规则）。
- **证据**：[DamageAccumulator.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/DamageAccumulator.cpp)、[RenderNode.cpp `damageSelf`](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderNode.cpp)。

### 4.3 机制卡：hardware layer 的自动提升规则

- **原理**：`RenderProperties` 有 `LayerType::{None, Software, RenderLayer}`。`effectiveLayerType()` 在以下条件自动把节点提升为 `RenderLayer`（离屏纹理）：
  - `functors` 需要 stencil（例如某些 mask/效果）；
  - 有 `ImageFilter`；
  - 有需要层的 `StretchEffect`；
  - **`alpha < 1` 且 `hasOverlappingRendering()` 为真**；
  - 且 `fitsOnLayer()`（尺寸不超过 `maxTextureSize`）。
  非重叠内容不提升，走"逐 op alpha"的 fast path（`RenderNode.setHasOverlappingRendering(false)` 的官方说明：非重叠渲染可用 fast path 避免离屏 buffer）。
- **失效与缓存粒度**：层（离屏纹理）；层内内容变化走 damage，层属性变化只更新层属性。
- **性能收益**：组透明度语义正确；离屏层可缓存，属性动画只改层属性；非重叠内容避免离屏开销。
- **成本**：离屏纹理内存/带宽；层更新与 damage 传播；层数过多会伤性能。
- **对自研引擎的适用性：改造（规则可直接写进 API）**。这是三套架构里最可操作的 opacity 方案：
  - 默认按"逐图元 alpha"渲染（现有 fast path）；
  - 当节点声明 `group_opacity < 1 && has_overlapping_content`（或检测到子图元重叠）时，提升为离屏层；
  - 离屏层作为 effect/layer 表条目，支持缓存与属性动画。
- **证据**：[RenderProperties.h `promotedToLayer`/`effectiveLayerType`](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderProperties.h)、[RenderNode API `setHasOverlappingRendering`](https://developer.android.com/reference/android/graphics/RenderNode)。

### 4.4 机制卡：RenderEffect / 离屏效果与层更新队列

- **原理**：Android 12（API 31）引入 `RenderEffect`，可对 RenderNode 应用模糊等效果；效果需要离屏/中间 surface，通常与 hardware layer 配合。源码里 `RenderNode::pushLayerUpdate()` 在层被创建/更新时把层加入 `LayerUpdateQueue`，并把该层的 damage 一起入队；`SkiaPipeline::renderLayers()` 只重绘 dirty layer，`renderLayerImpl()` 用 `layerDamage` 作为 clip restriction 只更新层内脏区，`recordLayers()` 把 dirty layer 录成 SkPicture。
- **失效与缓存粒度**：dirty layer 队列（每层）+ 层内 damage rect；未变层不重绘。
- **性能收益**：效果只影响其子树；层内局部更新；dirty layer 列表避免全树重绘。
- **成本**：离屏 RT 生命周期；效果链/嵌套效果；三端一致实现（对自研引擎而言）。
- **对自研引擎的适用性：改造（effect node + 离屏 pass），但先做单层、非嵌套**。本仓弹层已有 opacity/scale 组合，filter/backdrop 尚未建模；建议 effect 表只支持 `opacity`、`blur`、`color matrix` 三类，全部走"子树 → 离屏纹理 → 合成"的同一路径，避免三后端各写一套。
- **证据**：[RenderNode.cpp `pushLayerUpdate`](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderNode.cpp)、[SkiaPipeline.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/pipeline/skia/SkiaPipeline.cpp)、[RenderEffect API](https://developer.android.com/reference/android/graphics/RenderEffect)、[Android 12 RenderEffect 说明（RenderScript 迁移页）](https://developer.android.com/guide/topics/renderscript/migrate)。

### 4.5 机制卡：无 tiling 的逐帧 replay（与桌面的差异）

- **原理**：AOSP hwui 源码中没有 cc 式 tile manager（【推断】基于 `RenderNode`/`SkiaPipeline`/`Layer` 的结构，没有 tile 优先级/内存预算相关设施）；它把窗口的 display list 逐帧"replay"到窗口 surface（Skia/GL），硬件层（RenderLayer）是唯一的"缓存纹理"机制；层内用 damage 局部更新。窗口级 damage 交给 SurfaceFlinger 做局部合成【推断】。
- **失效与缓存粒度**：窗口 display list（逐帧）/ 硬件层纹理（跨帧）+ 层内 damage rect；没有 tile 级失效。
- **性能收益/成本**：实现简单、适合移动 GPU（TBDR）与小屏幕；代价是大内容每帧重放、缺少 tile 级内存预算与异步 raster。
- **对自研引擎的适用性：不适用（但提供了反证）**。桌面 GPU（尤其本仓 D3D12/Metal/Vulkan 三端）是 IMR 为主，逐帧重放大量实例/片段成本高；但 HWUI 证明"2D UI 不需要全屏 tiling 也能生产可用"，本仓应走"damage + 批处理 + 按需纹理缓存"，而不是 cc 式 tiling。
- **证据**：[SkiaPipeline.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/pipeline/skia/SkiaPipeline.cpp)、[Layer.cpp](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/Layer.cpp)、[Android GPU 渲染分析（16.67 ms 基准）](https://developer.android.com/topic/performance/rendering/inspect-gpu-rendering)。

### 4.6 HWUI 对自研引擎的净结论

| HWUI 机制 | 是否借鉴 | 理由 |
|---|---|---|
| display list 双缓冲 + RenderThread | 已具备，保持 | 本仓 delta + compositor 线程同形态 |
| DamageAccumulator（transform-aware） | 直接借鉴并扩展 | 与现有 damage.rs 同构；补 chunk 级传播与后端 scissor |
| hardware layer 自动提升 | 改造 | 组 opacity/effect 的正确解法，规则可复制 |
| RenderEffect / 层更新队列 | 改造 | effect 表 + 离屏 pass；先单层非嵌套 |
| 无 tiling 逐帧 replay | 不适用 | 桌面 IMR 成本结构不同；但可作为"tiling 非必需"的证据 |

---

## 5. 对自研引擎（`ui_core`）的映射

### 5.1 现状盘点（代码事实）

> 只读代码 + 同批调研的度量；不重复 `baseline.md` 的完整数字，只列与机制选择相关的事实。

| 项 | 现状 | 证据 |
|---|---|---|
| 树模型 | 一棵 `Node` 树 = 逻辑 + 布局 + 样式 + 交互 + a11y 源 + lane 句柄；taffy 直接跑在 `NodeTree` 上（1:1） | `node/tree.rs`；`layout/taffy_tree.rs` |
| 节点内存 | `Node` 336 B（Linux 328 B），测试有硬上限；每节点实际总占用约 1.6–1.8 KB（含 taffy cache/Box<Style>/侧表） | `node/tree/tests.rs`；`research-node-tree.md` §1.2 |
| 绘制数据 | `Scene { lanes, order }`；≈每节点一条 lane（几何节点按块，部分节点可多 lane），lane 内 `Vec<Primitive>`；`Primitive` 80 B | `paint/scene.rs`；`baseline.md` §1 |
| 复用 | `PaintNodeState.reusable` + 每 lane `version`；未变 lane 直接复用；order 可增量重建 | `paint/pass.rs` |
| 失效 | 样式/文本/布局/paint 多套 dirty 集合；`mark_subtree_paint`；damage 累加器最多 16 rect | `app/style_pass.rs`、`app/text_pass.rs`、`render/damage.rs` |
| 提交 | `SceneDelta`（每变更 lane `Arc<[Primitive]>` 全量拷贝）→ compositor 线程编码实例 → `FramePayload`（实例 delta、clips、geometry、scroll） | `render/delta.rs`、`render/compose.rs`、`render/frame.rs` |
| GPU | `GpuPrimitive` 128 B；实例/几何/atlas；三后端 D3D12/Metal/Vulkan；Linux 有 damage 分区拷贝计划，Windows/Metal 基本整帧 | `paint/instance.rs`、`render/*/` |
| 透明度 | `inherited_opacity` 逐图元 `with_opacity()`；无离屏/组语义；弹层的 opacity/scale 也走此路径 | `paint/pass.rs` |
| clip | lane 内 `Clip(Push/Pop)`，最大深度 8；`rounded_clip_depth()` 在 canvas 路径扫描 lane；无共享 clip 节点 | `paint/pass.rs`、`paint/scene.rs`、`paint/canvas.rs` |
| 文本 | parley 整形 + `ShapeCache` + 字形图集；每条 run 生成 `Vec<PositionedGlyph>` | `text/cache.rs`、`text/shape.rs`、`text/atlas.rs` |
| 几何 | 静态几何 `GeometryId` + 顶点/索引页 + `GeometryDraw` 实例，走快速路径不重建 lane | `paint/geometry_store.rs`、`render/geometry_upload.rs` |
| 虚拟列表 | 已有 rewindow/挂载卸载 | `app/virtual_list.rs` |

### 5.2 机制映射总表（按收益/成本排序）

| # | 机制 | 来源 | 适用性 | 收益 | 成本 | 落点 |
|---|---|---|---|---|---|---|
| 1 | 保留式 display list + chunk 失效边界 + 未变项复用 | Blink | **改造**（高优先） | 增量帧 O(N)→O(变化)；直接对治 30–33 ns/节点 | 中（chunk id、diff、缓存生命周期） | lane → chunk；paint walk 剪枝 |
| 2 | 共享属性状态表（transform/clip/effect/scroll） | cc/Blink、WR | **改造**（高优先） | 属性动画不重绘；clip 去重；为 1/3 提供稳定 key | 中（三张表 + 失效传播） | 新增 side tables；chunk 持 id |
| 3 | 组 layer/effect + 离屏 pass | Blink/HWUI/WR | **改造**（高优先） | 组 opacity/filter 正确；可缓存；属性动画只改层 | 中-高（三端 RT/pass 管理） | Effect/Layer 表 + 主 pass/离屏 pass/合成 pass |
| 4 | batch key 驱动 chunk 划分 + run 化 | WR/Qt | **改造**（高优先） | draw/顶点重放/实例写带宽下降 | 中（pipeline/材质/clip 分组） | chunk 切分规则 + 文本 run |
| 5 | damage 驱动重放收口 + 局部 present | cc/HWUI/WR | **直接借鉴/扩展** | 多脏区帧不全量重放；呈现省带宽 | 中（三端 scissor/per-rect op） | damage.rs → 渲染 plan |
| 6 | paint chunk diff → raster invalidation | Blink | 改造（与 1 合并） | 只重绘变化 chunk | 中 | chunk 新旧比对 |
| 7 | 属性节点/层列表取代 layer 树 | cc | **直接借鉴（概念）** | 无树、O(interesting nodes) | 低（本仓本来无 layer 树） | 保持平表 |
| 8 | 子树纹理缓存（picture-cache 简化版） | WR/cc | **条件项（P1）** | 静态大子树零重放 | 高（显存/失效） | 按 chunk/子树分配纹理 |
| 9 | 全屏 tiling + tile priority + checkerboarding | cc | **不适用** | — | 高 | 不引入 |
| 10 | occlusion culling | cc | **暂不采纳** | 低（本仓 damage 已剔除多数） | 高 | 仅做整块覆盖跳过（可选） |
| 11 | 自动 layerization 启发式（overlap/sparsity/will-change） | Blink | **不适用** | — | 高 | 用显式 effect/layer 表 |
| 12 | compositor surfaces / hardware overlay | WR/viz | **不适用（当前）** | — | 高 | 视频/WebView 接入时再评估 |
| 13 | GPU-driven（indirect/compute culling） | cc/WR/HWUI 均未采用（对照） | **不适用** | 低（draw 上界不高） | 高 | 与 `research-gpu.md` §0.4 一致 |
| 14 | viz 跨进程 surface 聚合 | Chromium | **不适用** | — | 高 | 单进程多窗口已有 |
| 15 | image decode cache / 图像变体缓存 | cc | **已具备/扩展** | 避免重复解码/缩放/上传；大图降采样占位 | 低 | 复用 `ResourceCache`/atlas，补变体键与 DPR 键 |

### 5.3 节点树 / 布局树合一是不是结构性问题？

**判断：不是"必须拆树"的结构性问题，但存在"必须补平表渲染状态层"的结构性问题。**

依据 1：Blink 拆 DOM 与 LayoutObject 的直接原因是 1:N/N:1 关系——一个 LayoutObject 可对应多个 `FragmentData`（多列/分页时每个 fragment 有独立的 transform/clip 节点与 `LocalBorderBoxProperties`），`display:none`、匿名盒等也会让树不同构（[core/paint README · Fragments](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md)）。本仓 1 节点 = 1 盒，taffy 节点与 `NodeId` 一一对应，文本是叶子（`NodeKind::Text` + `ShapedLine`），**没有 1:N fragment 场景**，拆布局树没有可验证收益（`research-node-tree.md` 同结论）。

依据 2：Blink 的 LayoutNG fragment 树之所以独立且不可变，是为了**跨帧共享/增量布局**（不可变、无父指针、只向下读、可复用上一棵树），但不要求它和 DOM 同构（[RenderingNG data structures · immutable fragment tree](https://developer.chrome.com/docs/chromium/renderingng-data-structures)）。本仓 taffy cache 已提供"稳定帧 0 节点重排"；如果要进一步提升布局访问局部性，应优化 `taffy::Cache` 的存放（现在是 `HashMap<NodeId, taffy::Cache>`，每节点一次哈希），而不是新建第二棵树。

依据 3：**真正的问题在渲染侧**。Blink 把"渲染"拆成三件独立的事：不可变 fragment（布局结果）、paint artifact（display item + chunk + property tree state）、composited layer list（层化结果）。本仓把这三件都塞回 `Node`：
- `Node.layout: LayoutBox`（布局结果）；
- `Node.lanes: SmallVec<[LaneId; 2]>`（绘制指令句柄）；
- `Node.damage: LogicalRect`（失效）；
- `Node.paint_opacity: f32`（效果）；
- `Node.style: Box<Style>`（样式）；
- 再加上交互/a11y/闭包。

这导致：
- 任何渲染新特性都要往 336 B 热结构里加字段（测试已写"无余量"）；
- paint 复用判定要读 Node 的多个字段（`PaintNodeState` 由 Node 派生），无法把"渲染状态"作为紧凑数据单独遍历；
- clip/opacity 无法跨节点共享，也无法把"只改属性"的更新与"改内容"的更新分开；
- 无法在不改 Node 的前提下把 chunk 合并/重排（chunk 边界被 lane=node 固定）。

**建议落点（与 `research-node-tree.md`、`research-declarative.md` 一致）**：
1. 保持 `Node` 树 = 逻辑 + 布局 + 交互 + a11y 的唯一实体树；
2. 新增按 `NodeId` 平行的**渲染侧表**：chunk 表（稳定 id、属性状态引用、绘制数据、bounds、可缓存标志）、属性状态表（transform/clip/effect/scroll）、effect/layer 表（组 opacity/filter、离屏层）；
3. 把 `lanes`/`damage`/`paint_opacity` 等渲染字段从 `Node` 迁出到侧表（不是拆树，是减热结构 + 便于批量遍历）；
4. 动画属性（transform/opacity/scroll）走独立属性通道，不触发 lane 重建。

**什么时候才需要真的独立渲染树**（写死触发条件）：
- paint/encode 迁到独立线程，且 UI 线程继续修改 Node 树 → 需要不可变快照 + 独立 arena（当前 `SceneDelta` 值传递已隔离，不触发）；
- 出现 1:N fragment 语义（富文本 inline 多 fragment、多列布局、同一节点的多个可独立变换片段）→ 需要 fragment id 独立于 NodeId；
- 跨窗口共享渲染对象（全局纹理缓存被多窗口引用）→ 需要独立生命周期/引用计数。

### 5.4 opacity / 组效果：三套架构怎么做，自研该怎么做

| 架构 | 组 opacity 的落点 | 关键条件 |
|---|---|---|
| Blink+cc | effect tree 的 opacity 节点；层化/`RenderPass` 决定是否需要离屏；不需要离屏时可由合成器在 layer/quad 级应用 | 有属性树与层化；离屏 pass 由 `cc` 生成 |
| WebRender | `Filter::Opacity` 作为 picture composite mode → 中间 surface（render task）；简单场景也可走 shader opacity / `BrushBatchKind::Opacity` | picture 边界 + 中间 surface |
| HWUI | `alpha < 1 && hasOverlappingRendering()` 自动提升为 `RenderLayer`（离屏纹理）；非重叠内容走逐 op alpha fast path；`setHasOverlappingRendering(false)` 是性能开关 | 自动提升规则 + 层纹理 |
| 自研现状 | `inherited_opacity` 逐图元乘进颜色（`with_opacity`），无离屏；重叠子内容会得到错误结果（每个图元分别与背景混合） | 无 effect 节点 |

**建议（性能与正确性兼顾）**：
- **默认 fast path**：节点声明 `opacity < 1` 且**内容不重叠**（或只有一个绘制图元）时，继续逐图元 alpha（零额外 RT）；
- **组语义路径**：`opacity < 1` 且内容重叠（或含文本/子节点）时，生成 EffectNode，把子树渲染到离屏纹理，再以 opacity 合成；离屏层可缓存，动画时只更新层属性；
- **API 约束**：类似 `setHasOverlappingRendering`，给控件作者一个"保证不重叠"的开关，避免默认走离屏；
- 与 `research-declarative.md` §0.2 的"层属性更新通道"一致：`opacity` 动画只改 EffectNode 的 uniform/属性，不重绘子树。

### 5.5 GPU-driven 的判断

成熟方案**没有走 GPU-driven 路线**：
- cc：CPU 端生成 DrawQuad/RenderPass，GPU 端按 quad 绘制；没有 indirect/compute culling 的通用机制。
- WR：CPU 端 scene build + batch + 实例数据，GPU 端 instanced draw + clip mask；`TransformPalette`/`ZBufferId` 是"把 CPU 决策放进 GPU 常量"，不是 GPU 自主调度。
- HWUI：CPU 端 replay display list，Skia 产生 draw call。

【推断】原因：2D UI 的 draw 数量级远低于 3D 场景（本仓 `baseline.md`/`research-gpu.md` 的 draw 上界是"pass 数 × (实例 op + 几何块)"），瓶颈在**片元取数、文本图元、状态切换、CPU 失效遍历**，不在 draw 提交；GPU-driven 需要 GPU 可读的场景缓冲/间接参数/可见性缓冲，复杂度高且跨三端收益不确定。

**结论**：不引入 GPU-driven；先把"CPU 端 batch key 切分 + 实例/几何 delta 上传 + damage/scissor 收口"做到位（与 `research-gpu.md` §0.4 一致）。

### 5.6 不适用清单（以及为什么）

| 机制 | 不适用原因 |
|---|---|
| 全屏 tiling + tile priority + checkerboarding | 本仓没有"大 layer + 异步内容到达 + 多 scale 滚动"；全屏 tiling 会把 damage/实例复用收益吃掉。cc 自己也只对 >512² 的 layer tiling，默认 tile 256² |
| 自动 layerization 启发式（overlap/sparsity/will-change） | 没有 CSS 语义；启发式复杂且不可预测；用显式 effect/layer 表替代 |
| viz 式跨进程 surface 聚合 | 单进程、多窗口已有独立 surface；没有跨 producer 聚合需求 |
| GPU raster 的 tile 调度 | 本仓是实例化 2D 图元，不是 Skia picture 的 tile raster；GPU raster 的"一次一个 worker"限制不适用 |
| occlusion culling（完整版） | 本仓遮挡关系动态、damage 已剔除大部分；`research-gpu.md` 判定收益不抵复杂度；只保留"整块不透明覆盖跳过"的可选优化 |
| picture cache 的 compositor surfaces | 当前无视频/WebGL/外部 surface；未来接入时再按 WR 的"独立 surface + cutout"设计 |
| 浏览器式 paint chunk 的跨进程序列化 | 本仓同进程，chunk 可直接用 `Arc`/索引共享，不需要序列化/安全校验 |

**受 taffy / parley / 三后端约束的具体取舍**：

- **taffy**：没有 Blink 式 fragment tree（1:N），布局结果直接写回 `Node`；因此渲染失效**不能依赖布局侧的对象身份**，必须由 chunk id + 属性状态驱动。布局缓存目前是 `HashMap<NodeId, taffy::Cache>`（每节点一次哈希），应改为按 arena slot 的稠密 `Vec<Option<Cache>>`（与 `research-node-tree.md` 的 P0 一致），但这属于布局侧优化，不是引入第二棵树的理由。
- **parley**：`ShapeCache` + 字形图集已经覆盖"整形/光栅缓存"；Blink 的 display-item cache 在文本上等价于"未变文本节点复用 lane"，已部分具备。进一步收益在 **run 化**（run 级颜色/clip + 紧凑 glyph 记录），不要在 parley 之上再造一套文本缓存。
- **三后端**：所有新机制（effect/离屏、damage scissor、batch key）必须在 D3D12/Metal/Vulkan 同时实现；建议先定义与后端无关的 `RenderPlan`（pass、RT、scissor、batch key），三端只做翻译。Windows 有 `Present1` 脏矩形、Linux 有分区拷贝、macOS 的 drawable/present 语义不同，partial present 必须按能力降级。
- **无跨进程**：chunk/属性状态/effect 表都可以用 `Arc`/索引在同进程共享，不需要 Blink/WR 的序列化与安全校验；这能显著降低第 1/2 条的改造成本。
- **内存**：336 B 的 `Node` 不能再加渲染字段；把 `lanes`/`damage`/`paint_opacity` 迁出后，侧表用 SoA/稠密 `Vec` 存储（每节点几十字节量级），总内存可能持平甚至下降（与 `research-node-tree.md` §1.2 的 1.6–1.8 KB/节点结论一致）。

### 5.7 与同批调研的交叉校验

- 与 `research-node-tree.md`：一致——不拆树；渲染侧用平表（lane 已是雏形）；336 B 不是主要矛盾，每节点总占用才是。
- 与 `research-declarative.md`：一致——L2 RenderObject 表 + S1 Group/Layer 表；层属性更新通道；组 opacity 必须走 layer。
- 与 `research-gpu.md`：一致——保留三后端；P0 是片元取数、文本通道、damage 重放收口；不做 occlusion culling / GPU-driven / MSAA。
- 本报告补充的 web/mobile 证据：**失效分级（paint→raster→damage）、属性树、effect/layer 语义、batch key、tile 作为"大而稳定子树"缓存**。

---

## 6. 性能数据汇总（可引用，不编造）

| 数字 | 含义 | 来源 |
|---|---|---|
| 16.67 ms | 60 Hz 每帧预算（Android 官方 GPU 渲染分析的基准线） | [Android: inspect GPU rendering](https://developer.android.com/topic/performance/rendering/inspect-gpu-rendering) |
| 16.67 ms 周期 | cc 的 BeginImplFrame 由 `viz::BeginFrameSource`/显示合成器按刷新率驱动（60 Hz 即 16.67 ms 周期） | [How cc Works · Scheduling](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md)、[RenderingNG architecture](https://developer.chrome.com/docs/chromium/renderingng-architecture) |
| 8.33 ms / 6.94 ms | 120 Hz / 144 Hz 预算【算术：1000/120、1000/144】 | 由 16.67 ms 推导 |
| 256×256 | cc 默认 tile 尺寸（`default_tile_size`），软件 raster 约 256×256 | [layer_tree_settings.cc](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc)、[How cc Works](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md) |
| 512×512 | `max_untiled_layer_size`：小于该尺寸的 layer 可不 tiling | [layer_tree_settings.cc](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc) |
| 160×160 | `minimum_occlusion_tracking_size`：小于该尺寸的遮挡不跟踪 | [layer_tree_settings.cc](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc) |
| 64 MB | cc 默认 GPU 内存策略（`memory_policy(64 * 1024 * 1024, ...)`） | [layer_tree_settings.cc](https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc) |
| 视口宽 × 1/4 视口高 | cc GPU raster 的 tile 尺寸启发式（软件 raster 约 256×256） | [How cc Works](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md) |
| 1024×512 | WebRender picture cache 默认 tile（`TILE_SIZE_DEFAULT`，设备像素） | [picture.rs](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs) |
| 4096 | WebRender 单个 surface 最大尺寸（超过则缩放，可能模糊） | [picture.rs `MAX_SURFACE_SIZE`](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs) |
| 12 | WebRender 最大 picture cache slice 数（`MAX_CACHE_SLICES`） | [tile_cache.rs](https://github.com/servo/webrender/blob/main/webrender/src/tile_cache.rs) |
| 4 | 每个 picture cache 最多 compositor surface 数 | [picture.rs `MAX_COMPOSITOR_SURFACES`](https://github.com/servo/webrender/blob/main/webrender/src/picture.rs) |
| 128×128 | WebRender clip mask 分块尺寸（`CLIP_RECTANGLE_TILE_SIZE`），面积超过 4 个 tile 才分块 | [batch.rs](https://github.com/servo/webrender/blob/main/webrender/src/batch.rs) |
| 16.67 ms 基准 | Android HWUI 的帧预算参照 | [Android: inspect GPU rendering](https://developer.android.com/topic/performance/rendering/inspect-gpu-rendering) |
| `maxTextureSize` | HWUI 自动提升为 RenderLayer 的尺寸上限（`fitsOnLayer`） | [RenderProperties.h](https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderProperties.h) |

> 本仓相关数字（不同口径，来自 `baseline.md` / `research-node-tree.md`）：`Node` 336 B；每节点实际总占用约 1.6–1.8 KB；增量帧 512/1k/10k 节点 = 19.1/29.6/325.1 µs（≈30–33 ns/节点）；整帧重绘 10k 节点 1.51 ms（151 ns/节点）；320 个文本节点换文本 1.83 ms（5.7 µs/节点）；`GpuPrimitive` 128 B；`Primitive` 80 B。

---

## 7. 如果只抄 5 个机制：排序与理由

> 排序原则：先做"决定失效单位与数据形态"的地基，再做"直接降帧时间"的优化；与本仓实测瓶颈（增量帧 O(N) 遍历、文本贵、GPU 片元/实例带宽）对齐；与 `research-gpu.md`/`research-declarative.md` 的结论不冲突。

### 第 1：保留式 paint chunk + 分层失效边界 + 未变项复用（Blink）

- **抄什么**：
  - chunk = 相邻、同 property tree state 的绘制项序列，带稳定 id；
  - paint invalidation 只标记脏 client/subtree，paint walk 在"未变子树/stacking context"处整体复用（display item cache + subsequence cache）；
  - 上一帧 artifact 保留，供 diff 与复用。
- **为什么第一**：本仓增量帧成本 ≈30–33 ns/节点，10k 节点改 1 个 label 要 325 µs；这来自每帧仍存在的多条 O(N) 遍历/状态检查（样式/文本脏集合处理、paint 全树 walk、每节点复用判定），其中 paint 的全树 walk 与 lane 重建是机制上最可收敛的一段。Blink 的这套机制把"改一点"的成本从 O(N) 降到 O(变化)，是 baseline 里最大、最确定的收益点。
- **改造点**：lane → chunk（允许一个节点多 chunk / 跨节点合并）；chunk 表存 `Arc<[Primitive]>` + 属性状态 id + bounds + 版本；`PaintPass` 增加"脏子树剪枝"（DirtyFlags 已有，需增加"子树无脏 + chunk 可复用 → 不递归"的判定）；chunk diff 产出 damage。
- **成本/风险**：chunk 边界重排会影响 order/raster 失效，需要像素回归；缓存生命周期与 `Arc` 引用计数要设计好。
- **验收指标**：10k 节点单节点变化帧从 325 µs 降到 <50 µs；paint walk visited_nodes 从 O(N) 降到 O(脏路径)。

### 第 2：共享的渲染属性状态表（transform/clip/effect/scroll）

- **抄什么**：cc/Blink 的四棵属性树、WR 的 spatial node + clip chain，简化为三张平表 + chunk 引用：
  - `TransformNode`（2D 变换 + scroll offset）；
  - `ClipNode`（矩形/圆角 + 父指针，可共享）；
  - `EffectNode`（opacity/filter，见第 3 条）；
  - chunk 只持节点 id，不再在 lane 内联 clip push/pop。
- **为什么第二**：它是第 1 条"稳定 key"与第 3 条"effect"的共同前提；同时直接解决本仓两个具体成本：per-lane clip 栈重复（同 clip 在每条 lane 重录 push/pop）、opacity 逐图元乘。
- **改造点**：`paint/scene.rs` 的 `Lane` 去掉 `clip_depth`/`Clip` 图元，改持 `clip_node`/`transform_node`/`effect_node`；`paint/pass.rs` 的 `ClipContext` 改为建/查节点；`Primitive` 里的绘制项不再携带 clip；三端 encoder 读节点表。
- **成本/风险**：clip 语义（圆角、嵌套、popup 裁剪）必须逐像素对齐现有 golden；节点生命周期与 arena 复用。
- **验收指标**：clip 相关 CPU 成本下降；同 clip 的 chunk 可合并；属性动画帧不重建 lane。

### 第 3：组 layer / effect 表 + 离屏 pass

- **抄什么**：Blink effect tree + RenderPass、HWUI RenderLayer 自动提升、WR `PictureCompositeMode`：
  - 显式 `EffectNode { kind: Opacity/Blur/ColorMatrix, value, has_overlapping_content }`；
  - 层化规则（可照抄 HWUI）：`opacity<1 && overlapping`、filter、backdrop、显式 `Layer`；
  - 离屏 pass：子树 → 纹理 → 合成；非重叠/单图元走 fast path。
- **为什么第三**：它同时修正确性（组 opacity）与性能（层缓存、属性动画只改层）；且是 P1"子树纹理缓存"（见 §7 条件项）的载体。没有它，弹层淡入淡出/复杂面板动画只能逐图元 alpha，重叠内容会错。
- **改造点**：三后端各加"离屏 RT + 合成 pass"的统一抽象（不要各写一套 effect）；Effect 表与 chunk 表关联；`paint/pass.rs` 的 `inherited_opacity` 改为 effect 节点引用；弹层 `PopupTransform` 的 opacity/scale 映射到 EffectNode。
- **成本/风险**：三端 RT 生命周期、色彩空间/翻转、混合精度、damage 传播；层化可能破坏 lane 复用与 order 不变量（`research-declarative.md` §0.3 已列为最大风险）。
- **验收指标**：组 opacity 重叠场景像素正确；opacity 动画帧不重建子树 lane；离屏层可缓存。

### 第 4：batch key 驱动 chunk 划分 + run 化

- **抄什么**：WR batch key（材质/纹理页/clip 状态/混合）+ Qt batch root 的"批处理即渲染契约"：
  - chunk 切分依据从"节点边界"改为"batch key + 可变性分组"；
  - 静态几何与每帧变动几何分 chunk（本仓静态 geometry 已是独立通道，可扩展）；
  - 文本按 run（颜色/clip 相同）组织，而不是逐 glyph 实例。
- **为什么第四**：本仓 GPU 侧瓶颈是片元取数与实例写带宽（`research-gpu.md` P0 #1/#2），而 lane 按节点切会让同材质/同 clip 的图元分散、增加 draw/状态切换与顶点重放；batch key 是成熟方案里"用数据结构换 draw"的核心手段。
- **改造点**：chunk 表增加 `batch_key`；`compose`/instance encoder 按 batch key 合并；文本 run 化（run 级颜色/clip + 紧凑 per-glyph 记录）；与第 2 条 clip 节点配合（clip 状态作为 batch key 的一部分）。
- **成本/风险**：改变 chunk 顺序会影响像素等价；三端 pipeline 状态需对齐。
- **验收指标**：draw call 与实例数下降；文本密集场景实例写带宽下降；像素回归通过。

### 第 5：damage 驱动重放收口 + 局部 present

- **抄什么**：cc DamageTracker/partial swap、HWUI DamageAccumulator、WR per-tile dirty rect：
  - damage 作为渲染输入（scissor/pass 裁剪、per-rect op 区间），而不只是 present 提示；
  - 多脏区帧不重放全量 op；
  - partial present 按后端能力启用（Windows `Present1` 脏矩形、Linux 分区拷贝已有基础）。
- **为什么第五**：它是"最后一段帧时间"的确定性收益，且与第 4 条互补（batch 降低单次 draw 成本，damage 降低重放次数）；`research-gpu.md` 已把它列为 P0 #3，本报告用 cc/HWUI/WR 的成熟机制补上设计依据。
- **改造点**：`render/damage.rs` 的 16 rect 与 `Plan::Partial` 接到渲染计划；三端按 damage 设 scissor/viewport；per-rect 实例区间；避免"每个 pass 全量 op 重放"（`MAX_DRAW_PASSES=4` 的现有实现要改成区间）。
- **成本/风险**：damage 正确性（transform/clip/层序变化产生 expose damage）；三端差异。
- **验收指标**：多脏区帧顶点/实例工作量与脏区面积成正比；整帧拷贝频率下降。

### 为什么不把 tiling / occlusion / GPU-driven / picture cache 放进前 5

- **tiling**：cc 只对 >512² 的 layer tiling；本仓是实例化图元 + damage，全屏 tiling 的复杂度/内存/失效成本高于收益；WR 的 tile cache 是为滚动大内容 + 部分呈现设计的，本仓只在"大而稳定子树"上有局部价值（P1 条件项）。
- **occlusion culling**：`research-gpu.md` 已判定收益不抵复杂度；本仓 damage 已剔除多数非脏图元；最多做"整块不透明覆盖跳过"的廉价版。
- **GPU-driven**：成熟方案（cc/WR/HWUI）都没有走 GPU 自主调度；本仓 draw 上界不高（见 `research-gpu.md` §4.3）；复杂度/跨端风险高。
- **picture cache**：作为第 3/4 条之后的 P1 条件项（仅静态大子树/图表/背景），需先有 chunk/effect 表与显存预算，否则容易变成"缓存了但失效不对"。

### 依赖与落地顺序（一句话版）

```
第 1 条（chunk + 失效边界）
   ├→ 第 2 条（属性状态表）→ 第 3 条（effect/layer + 离屏）
   ├→ 第 4 条（batch key + run 化）
   └→ 第 5 条（damage 重放收口）
第 3 条 + 第 4 条 → 可选 P1：子树纹理缓存（picture-cache 简化版）
```

---

## 8. 参考 URL

### Chromium / Blink / cc（官方源码与文档）

- How cc Works: https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md
- cc/README.md（active/pending/recycle、invalidation/damage、tiles、render pass/quad 术语）: https://chromium.googlesource.com/chromium/src/+/main/cc/README.md
- Blink core paint README（PrePaint、paint chunk、display item/subsequence cache、fragments）: https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md
- Blink platform paint README（property trees、PaintArtifactCompositor、raster invalidation）: https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md
- DocumentLifecycle（生命周期状态机；CAP 注释）: https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/document_lifecycle.h
- CompositingReason 枚举: https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/compositing_reasons.h
- LayerTreeSettings（256×256、512×512、160×160、64 MB）: https://chromium.googlesource.com/chromium/src/+/main/cc/trees/layer_tree_settings.cc
- OcclusionTracker: https://chromium.googlesource.com/chromium/src/+/main/cc/trees/occlusion_tracker.h
- TileManager: https://chromium.googlesource.com/chromium/src/+/main/cc/tiles/tile_manager.h
- Multithreaded Rasterization（impl-side painting / checkerboarding）: https://www.chromium.org/developers/design-documents/impl-side-painting/
- RenderingNG 系列（官方 Chrome Developers）:
  - https://developer.chrome.com/docs/chromium/renderingng
  - https://developer.chrome.com/docs/chromium/renderingng-architecture
  - https://developer.chrome.com/docs/chromium/renderingng-data-structures
  - https://developer.chrome.com/docs/chromium/layoutng
  - https://developer.chrome.com/docs/chromium/blinkng
  - https://developer.chrome.com/docs/chromium/compositing
- LayoutNG README（历史版本，fragment 不可变/可共享）: https://chromium.googlesource.com/chromium/src/+/78976acde0acfb273f215696833101a3e59a8c00/third_party/blink/renderer/core/layout/ng/README.md

### WebRender（Mozilla / Servo，官方源码与设计文档）

- WebRender README（Firefox/Servo 使用；上游在 mozilla-central）: https://github.com/servo/webrender/blob/main/README.md
- picture.rs（picture cache、tile 1024×512、dirty rect/quadtree、compositor surfaces）: https://github.com/servo/webrender/blob/main/webrender/src/picture.rs
- tile_cache.rs（slice、MAX_CACHE_SLICES=12）: https://github.com/servo/webrender/blob/main/webrender/src/tile_cache.rs
- picture_textures.rs（tile 纹理缓存/过期）: https://github.com/servo/webrender/blob/main/webrender/src/picture_textures.rs
- scene_building.rs（display list → scene、scene builder 线程、interning）: https://github.com/servo/webrender/blob/main/webrender/src/scene_building.rs
- spatial_tree.rs（spatial node/coordinate system）: https://github.com/servo/webrender/blob/main/webrender/src/spatial_tree.rs
- batch.rs（BrushBatchKind、clip mask tile 128）: https://github.com/servo/webrender/blob/main/webrender/src/batch.rs
- lib.rs（API：display list + stacking context）: https://github.com/servo/webrender/blob/main/webrender/src/lib.rs
- CLIPPING_AND_POSITIONING.md（SpatialTree 取代 layer tree 的因果）: https://hg.mozilla.org/mozilla-central/file/tip/gfx/wr/webrender/doc/CLIPPING_AND_POSITIONING.md

### Android HWUI / RenderNode（AOSP 源码 + Android 官方文档）

- RenderNode API: https://developer.android.com/reference/android/graphics/RenderNode
- HardwareRenderer API: https://developer.android.com/reference/android/graphics/HardwareRenderer
- RenderEffect API: https://developer.android.com/reference/android/graphics/RenderEffect
- Android 12 RenderEffect 说明（RenderScript 迁移页）: https://developer.android.com/guide/topics/renderscript/migrate
- Hardware acceleration / hardware layer 说明（Android 3.0 文档）: https://developer.android.com/about/versions/android-3.0
- GPU 渲染分析（16.67 ms 基准）: https://developer.android.com/topic/performance/rendering/inspect-gpu-rendering
- AOSP `libs/hwui/RenderNode.cpp`（display list staging、damageSelf、RenderLayer 队列）: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderNode.cpp
- AOSP `libs/hwui/RenderProperties.h`（LayerType、promotedToLayer、alpha/overlap）: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/RenderProperties.h
- AOSP `libs/hwui/DamageAccumulator.cpp`（transform-aware dirty rect）: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/DamageAccumulator.cpp
- AOSP `libs/hwui/renderthread/RenderThread.cpp`（vsync/frame deadline）: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/renderthread/RenderThread.cpp
- AOSP `libs/hwui/pipeline/skia/SkiaPipeline.cpp`（dirty layer 重绘、layerDamage）: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/pipeline/skia/SkiaPipeline.cpp
- AOSP `libs/hwui/Layer.cpp`: https://android.googlesource.com/platform/frameworks/base/+/master/libs/hwui/Layer.cpp

### 本仓交叉引用

- 性能基线：`baseline.md`
- 节点树/数据布局：`research-node-tree.md`
- GPU 架构/后端：`research-gpu.md`
- 声明式框架（Flutter/Qt/WPF）：`research-declarative.md`
