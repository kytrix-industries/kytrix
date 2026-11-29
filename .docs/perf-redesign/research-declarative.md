# 声明式/保留式 UI 架构调研：Flutter（含 Impeller） / Qt Quick / WPF-WinUI

> 状态：调研报告（只读调研，未修改任何代码）
> 目标读者：`ui_core` 性能重构的决策者
> 目的：为「节点树是否应拆分为 Widget/Element/RenderObject 三树、layer tree、retained display list」提供源码级依据与可落地机制
> 调研基线：仓库工作树 `E:\kytrix\.agents\worktrees\dsh-44be97f5-6b93`，`crates/ui_core`、`crates/ui_kit`
> 外部基线：Flutter 文档标注为 3.50（页面更新 2026-11-23/2026-08-21）；Flutter 源码 `master` 分支（2026-11-29 抓取）；Qt 6 文档（2026 年快照，部分为 Qt 5 文档用于历史机制对照）；Windows 文档（Learn 2026 年快照）

---

## 0. 结论前置

### 0.1 对「节点树是否拆分」的明确建议

**不拆分 Flutter 式三树（Widget/Element/RenderObject）。建议拆成「2 层 + 2 张侧表」，即 2.5 树。**

| 层 | 内容 | 是否独立树 | 依据 |
| --- | --- | --- | --- |
| L1 `Node` 树（保留现有） | 拓扑、布局（taffy）、交互动效、a11y、样式解析结果 | 唯一「真树」，唯一权威 | Qt Quick 证明「item 树 + 渲染节点树」二树足够；WPF 证明「单 visual 树 + 每节点保留指令表」也能高性能 |
| L2 `RenderObject` 表（由 lane 升级） | 每节点对应的绘制指令块（lane）、可缓存性标志、`needs_paint` / `needs_layer_update`、批次键、包围盒 | **按 NodeId 槽位平行的稠密数组 + 反向 id，不是第二棵树（无 parent/children 指针）** | Flutter `RenderObject` 的性能价值来自「失效边界 + 独立 paint 阶段」，不来自「拥有自己的父子指针」 |
| S1 Group/Layer 表 | 组不透明度、离屏层、raster cache 条目、组包围盒、层属性（alpha/offset/transform） | 扁平 slotmap，组嵌套用 `parent_group: Option<GroupId>` + 子树深度区间表达，不建完整 layer 树 | Flutter `OpacityLayer`/`ContainerLayer` 的收益是「合成阶段的行为」，不是拓扑本身 |
| S2 GPU 资源表（已存在） | `LaneStore` / `GeometryCatalog` / `ScrollTable` / atlas 页 | 已有 | 见 §2 |

三树**不成立**的三条硬理由（详见 §7.1、§8）：

1. **Widget 层存在的性能前提在我们这里不成立。** Flutter 三树的性能收益建立在「Widget 不可变、每帧可重建，Element 持久并复用状态/布局」之上；`ui_kit` 是命令式构建器（直接 mutate `NodeTree`），没有「每帧 build 出全新描述树」这一步，硬加 Widget 层只会得到一个每帧空转、无消费者的不可变树。Flutter 自己的官方文档把「Element 与 RenderObject 分离」的收益限定为三条：布局只走相关部分（性能）、关注点分离（清晰）、类型安全——后两条是工程性收益，第一条依赖「Element 树因组合而远大于 RenderObject 树」这一事实，而我们的节点树本来就是布局树（1:1），没有可跳过的冗余节点。
2. **Element 层的核心机制（`canUpdate` + 深度排序脏列表 + 全局 key 复用）可以用更便宜的方式实现。** 我们需要的是「失效边界 + 分阶段脏集合 + 深度序处理」，这三件事在现有 `DirtySet` + `laid_out_epoch` 上补齐即可（§7.2），不需要引入一个持有 State 的第二棵树。
3. **二树是我们已经付过的成本，且是唯一被两个成熟体系同时验证的形态。** Qt Quick 是二树（QQuickItem 树 + QSGNode 树），WPF 是「单 visual 树 + 每 visual 的保留指令列表」。我们现状是「Node 树 + 每节点 lane 的保留显示列表」，形态等价于 WPF，且比 Qt 少一次跨线程同步原语。

**何时才应升级成真正的三层（写死触发条件，避免「以后再说」）：**
- 若把 paint pass 迁到独立线程，且需要「UI 线程继续改 Node 树」与「渲染线程读绘制数据」并行，则 L2 必须变为独立 arena + 不可变快照（因为 Node 树会被写）。当前 compositor 线程已经用 `SceneDelta`（值传递、`Arc<[Primitive]>`）达成同样隔离，故**当前不触发**。
- 若引入「跨窗口共享的渲染对象」（如全局 raster cache 条目被多窗口引用），则 L2 需要独立生命周期与引用计数，届时再拆。

### 0.2 三个最值得借鉴的机制

1. **Flutter 的分层失效边界 + 层属性更新通道**：`markNeedsLayout` 在 relayout boundary 处截断、`markNeedsPaint` 在 repaint boundary 处截断、`markNeedsCompositedLayerUpdate` 让「只改层属性（不透明度/偏移）」完全不重绘子树。其中第三条是我们最缺的一条通道（当前组不透明度靠逐图元 alpha 戳 `paint_opacity` 实现）。
2. **Qt Quick 的「批处理即渲染契约」**：批次键 = material + geometry 类型（+ mutability group），裁剪与透明度是**打破批处理**的边界；batch root 之下的几何在 CPU 预变换后常驻 GPU，只更新 root 矩阵。对应到我们：lane 的切分依据应从「节点边界」改为「批处理键边界 + 可变性分组」，静态几何与每帧变动几何必须分 lane。
3. **WPF/WinUI 的「独立动画属性白名单」**：只有能在合成线程上从开始算到结束的属性（`Opacity`、`Canvas.Left/Top`、变换子属性、`SolidColorBrush.Color`）才允许走「只改 uniform/实例字节」的通道；布局属性动画必须显式 opt-in，且被 `CacheMode=BitmapCache` 会退化为依赖动画。这是一条可以直接写进 API 的硬约束。

### 0.3 最大风险

**组不透明度/离屏层一旦成为一等公民，三后端（D3D12/Metal/Vulkan）的离屏目标生命周期、色彩空间/翻转、混合精度与 damage 传播会同时变复杂；而「每帧整窗重合成」会让现有脏矩形与 lane 复用收益归零。** 证据侧写：Flutter 在 Impeller 路径上直接不编译 raster cache（`#if !SLIMPELLER`）。【推断】这意味着在没有 raster cache 的情况下，每帧的栅格工作量按「整场景」结算（Flutter 本来就没有像素级脏矩形），持续动画无法靠「只重栅格变化区域」省成本——这正是「层化」必须与「保留 + 增量上传」一起做、而不能只做层化的原因。次生风险：layer 化会破坏现有 lane 复用与 order 重建的不变量（仓库已有 B3/M-new4 一类不变量），测试守卫成本高。

---

## 1. 证据约定与方法

标注约定（全文一致）：

- 【源码】= 直接读到框架/引擎源码；给出文件链接。
- 【官方文档】= 官方文档明确表述。
- 【推断】= 由源码/文档推导，未获直接表述；结论依赖假设，已在正文写出假设。
- 【未公开】= 找不到公开数据，不编造。

抓取方式说明：`api.flutter.dev` 在本环境返回 404，Flutter API 文档改用同一套文档的 main 通道镜像 `main-api.flutter.dev`（内容同源）；Flutter 框架源码取自 `github.com/flutter/flutter` 的 `master` 分支文件页；Qt 文档取自 `doc.qt.io`；Windows 文档取自 `learn.microsoft.com`。

---

## 2. 基线：`ui_core` 现状（用于映射的事实基础）

| 事实 | 证据（本仓库） |
| --- | --- |
| 单棵 `Node` 树（slotmap arena），节点同时承载布局/样式/绘制入口/交互/a11y | `crates/ui_core/src/node/tree.rs`：`pub struct Node`（`id/parent/children/kind/style/layout/lanes/dirty/interaction/...`）、`pub struct NodeTree { arena: Arena<Node>, ... }` |
| 节点尺寸基线 **336 B**，测试看守「已无余量，后续加字段须先装箱搬走冷字段」 | `crates/ui_core/src/node/tree/tests.rs:22`（`NODE_SIZE_BASELINE = 336`）与 `:290-298` 的说明 |
| 阶段化脏集合：`BIND / LAYOUT / PAINT / A11Y / REUSABLE` 五个 `DirtySet` | `crates/ui_core/src/node/dirty.rs:6-15`、`node/tree.rs:448-453` |
| 每条节点可有 **多个 lane**（几何分块烘焙），lane 是带 `version` 的原始图元 `Vec<Primitive>` | `crates/ui_core/src/paint/scene.rs:10-93`（`Lane`）、`node/tree.rs:204`（`lanes: SmallVec<[LaneId; 2]>`）、`paint/pass.rs:825`、`paint/pass.rs:1221` |
| 全量/增量 paint 两模式，增量按节点标记（`paint_marks`/`paint_epoch`/`painted_structure_epoch`）局部重建 lane | `crates/ui_core/src/paint/pass.rs:52-98`（`PaintMode::{Full, Incremental}`）、`node/tree.rs:467-480` |
| 保留式 GPU 侧：`LaneStore` + `SceneDelta`（lane 版本/scroll/order/geometry 增量）+ `InstanceEncoder` 增量编码 | `crates/ui_core/src/render/delta.rs:19-57`（`LaneDelta`/`SceneDelta`）、`render/compose.rs:32-120`（`WindowComposer::compose`） |
| 脏矩形（damage）与几何/滚动视口的 damage 合并 | `crates/ui_core/src/render/damage.rs:10-15`、`render/compositor.rs:7`、`render/delta.rs:588-594` |
| 独立合成线程 + 三后端 GPU 队列 | `crates/ui_core/src/render/compositor_thread.rs`、`render/{windows,macos,linux}/` |
| 刷新率门控 / 帧预算 | `crates/ui_core/src/window/frame_budget.rs`（24–480 Hz 区间，`admits`/`note_start`） |
| 组不透明度目前是**逐节点 alpha 戳**（`paint_opacity` 级联到子节点与文本/图片/几何颜色），不是离屏组 | `node/tree.rs:210`、`node/tree/content.rs:807`、`paint/pass.rs:950,1189,1406`、测试 `paint/pass.rs:6159,6279` |
| 组件层 `ui_kit` 是**命令式构建器**，不是声明式/可重建的描述树 | `crates/ui_kit/src/kit/*.rs`（如 `button.rs`/`dialog.rs` 直接构建节点），`ui_kit/src/lib.rs` 仅导出 `kit`/`theme` |

**基建判断（事实）：** 我们已经有「保留显示列表（lane）+ 增量上传 + 脏矩形」这套组合。三者中：Flutter 有前两者、没有脏矩形（整帧重绘 + layer 保留）；Qt Quick 有前两者、没有脏矩形（官方明说默认渲染器不做 CPU 侧裁剪/遮挡剔除）；WPF 三者都有但以「视觉树 + 每 visual 指令表 + 独立渲染线程」实现。**也就是说我们缺的不是「retained display list」，而是「分组（group/layer）作为一等公民」与「层属性通道」。**

---

## 3. Flutter（含 Impeller）

### 3.1 三棵树的职责与生命周期

**职责（官方）**

- Widget：`immutable` 的配置描述，每次 build 返回新树；`build()` 设计为可每帧调用、无副作用。
- Element：`persistent from frame to frame`，承载「State」与「RenderObject」，是复用单元；由 `BuildContext` 暴露给用户代码。
- RenderObject：布局与绘制的执行者；`RenderBox` 是二维笛卡尔约束模型。
  证据：[Flutter architectural overview](https://docs.flutter.dev/resources/architectural-overview)（"widgets are immutable ... The element tree is persistent from frame to frame, and therefore plays a critical performance role"）。

**复用判定（源码）**

```dart
static bool canUpdate(Widget oldWidget, Widget newWidget) {
  return oldWidget.runtimeType == newWidget.runtimeType && oldWidget.key == newWidget.key;
}
```
`Widget.canUpdate` 是 Element 复用的唯一依据；不匹配则 `deactivateChild` + `inflateWidget` 重建。Element 生命周期状态机 `_ElementLifecycle { initial, active, inactive, defunct, failed }`，其中 `inactive` 可被 GlobalKey 重新收编，`defunct` 在 `BuildOwner.finalizeTree` 时终结。
证据：[framework.dart（`Widget.canUpdate`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart)、[framework.dart（`_ElementLifecycle`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart)。

**脏元素处理（源码，性能关键）**

```dart
_dirtyElements.sort(Element._sort);          // _sort: 先比 depth，再让 dirty 的排前
...
int _dirtyElementIndexAfter(int index) {     // build 期间新变脏 → 重排
  if (!_dirtyElementsNeedsResorting!) return index + 1;
  index += 1;
  _dirtyElements.sort(Element._sort);
  ...
}
```
`Element._sort` 的实现是「`a.depth - b.depth`，深度相同再按 dirty 排序」。也就是说 **build 阶段只跳到脏元素，且父先于子**，每个元素一次 build 后不可能再变脏（除 LayoutBuilder 类交错例外）。官方文档对此的表述是 "the framework keeps a list of dirty elements and jumps directly to them during the build phase, skipping over clean elements"。
证据：[framework.dart（`_flushDirtyElements` / `_dirtyElementIndexAfter` / `Element._sort`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart)、[Inside Flutter](https://docs.flutter.dev/resources/inside-flutter)。

### 3.2 失效边界：`relayoutBoundary` 与 `repaintBoundary`

这是 Flutter 最值得抄的机制，且**两个边界的判定条件完全不同**：

```dart
// 布局失效：要么自己就是重布局边界，要么把脏往上抛给父
void markNeedsLayout() {
  if (_needsLayout) return;
  _needsLayout = true;
  if (owner case final PipelineOwner owner? when (_isRelayoutBoundary ?? false)) {
    owner._nodesNeedingLayout.add(this);
    owner.requestVisualUpdate();
  } else if (parent != null) {
    markParentNeedsLayout();
  }
}

// 重布局边界在 layout() 入口处一次性算出：
_isRelayoutBoundary = !parentUsesSize || sizedByParent || constraints.isTight || parent == null;
```

```dart
// 绘制失效：自己是 repaint boundary 才独立重绘，否则冒泡给父
void markNeedsPaint() {
  if (_needsPaint) return;
  _needsPaint = true;
  if (isRepaintBoundary && _wasRepaintBoundary) {
    owner!._nodesNeedingPaint.add(this);
    owner!.requestVisualUpdate();
  } else if (parent != null) {
    parent!.markNeedsPaint();
  } else { owner?.requestVisualUpdate(); }
}
```

阶段执行顺序（源码）：

- `flushLayout()`：`dirtyNodes.sort((a, b) => a.depth - b.depth)`（**浅先**），逐个 `_layoutWithoutResize()`；layout 期间新产生的脏节点被合并回 `_nodesNeedingLayout` 重跑一轮。
- `flushPaint()`：`dirtyNodes..sort((a, b) => b.depth - a.depth)`（**深先**），命中 `_needsPaint` 走 `PaintingContext.repaintCompositedChild`，命中 `_needsCompositedLayerUpdate` 走 `PaintingContext.updateLayerProperties`；若 layer 已 detach 则 `_skippedPaintingOnLayer()` 向上标脏。

证据：[rendering/object.dart（`markNeedsLayout` / `_isRelayoutBoundary` / `flushLayout` / `markNeedsPaint` / `flushPaint`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart)；API 侧同一语义见 [RenderObject（main-api 文档）](https://main-api.flutter.dev/flutter/rendering/RenderObject-class.html)（`isRepaintBoundary`："Whether this render object repaints separately from its parent"；`needsCompositing`："Whether we or one of our descendants has a compositing layer"）。

**为什么这样分层（官方三条理由，原文摘要）**

| 理由 | 官方表述 |
| --- | --- |
| 性能 | "When the layout changes, only the relevant parts of the layout tree need to be walked. Due to composition, the element tree frequently has many additional nodes that would have to be skipped." |
| 清晰 | 两套协议（widget protocol / render object protocol）各自特化，降低 API 面与测试负担 |
| 类型安全 | render 树可保证子节点类型（各坐标系有自己的 RenderObject 类型），Element 树做不到而需遍历校验 |

证据：[Inside Flutter · Separation of the Element and RenderObject trees](https://docs.flutter.dev/resources/inside-flutter)。

> 【推断·重要】这三条里只有第一条与性能直接相关，且它的前提是「Element 树节点数远多于 RenderObject 树」。Flutter 的 `Padding`/`Align`/`SizedBox` 等都是独立 Widget，故 Element 树膨胀数倍是常态。`ui_core` 的节点树本身就是布局树（一个 Node 对应一个 taffy 节点），不存在可跳过的冗余节点，因此**第一条收益在我们这里趋近于零**。

### 3.3 layer tree 与 retained rendering

每个 repaint boundary 拥有自己的 `OffsetLayer`；绘制时 `PaintingContext.paintChild` 判断 `child.isRepaintBoundary`，是则 `stopRecordingIfNeeded()` + `_compositeChild()`（把子层挂到父层，不并入当前 PictureLayer）。合成阶段：

```dart
ui.Scene buildScene(ui.SceneBuilder builder) {
  updateSubtreeNeedsAddToScene();
  addToScene(builder);
  ...
  _needsAddToScene = false;      // 在 addToScene 之后清，因为其子层可能刚标脏
  return builder.build();
}
```
`ContainerLayer.updateSubtreeNeedsAddToScene()` 自底向上 OR 出「本子树是否需要重新 addToScene」，**不需要的子树直接用 `builder.addRetained(_engineLayer!)` 交给引擎复用**；layer 属性变化时把旧 `engineLayer` 作为 `oldLayer` 传给 `pushXxx`，让引擎原地更新属性而不是重建节点。
证据：[rendering/layer.dart（`Layer._needsAddToScene` / `addRetained` / `ContainerLayer.buildScene`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart)。

**反例（重要）：** `FollowerLayer.alwaysNeedsAddToScene => true`，源码注释写死理由："A FollowerLayer copies changes from a LeaderLayer that could be anywhere in the Layer tree, and that leader layer could change without notifying the follower layer. Therefore we have to always call a follower layer's addToScene." 即**跨子树的隐式依赖会彻底摧毁 retained rendering**。我们已有类似的隐式依赖（popup 跟随锚点、scroll 影响任意后代位置），做 layer 保留时必须显式把这些依赖建模进依赖图，否则会静默画出陈旧帧。

### 3.4 RepaintBoundary 与 raster cache（含公开阈值）

`RepaintBoundary` 的语义是「把子树隔离成独立 layer，从而限制 `markNeedsPaint` 需要标脏的节点数」；`RenderRepaintBoundary.isRepaintBoundary => true`。
证据：[proxy_box.dart（`RenderRepaintBoundary`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/proxy_box.dart)。

raster cache 的公开参数（源码常量，非猜测）：

| 参数 | 值 | 含义 |
| --- | --- | --- |
| `RasterCache::access_threshold` | **3**（默认构造参数） | 一个 picture/layer 需被「准备并绘制」到第 3 次之后才真正缓存；0 表示永不缓存 |
| `RasterCacheUtil::kDefaultPictureAndDisplayListCacheLimitPerFrame` | **3** | 每帧最多新生成 3 个 picture/display list 缓存，源码注释："Generating too many caches in one frame may cause jank on that frame. This limit allows us to throttle the cache and distribute the work across multiple frames." |
| `RasterCacheUtil::kMinimumRendersBeforeCachingFilterLayer` | **3** | ImageFilterLayer 连续 3 帧稳定后，才从「缓存子节点」切换为「缓存过滤后结果」 |
| 命中后的采样对齐 | `GetIntegralTransCTM` / `GetRoundedOutDeviceBounds` | 只含缩放/平移的矩阵会把平移吸附到整数像素，并在**未缓存时也走同一条吸附路径**，否则缓存开关会导致位置跳变 |

证据：[flow/raster_cache.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h)、[flow/raster_cache_util.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache_util.h)。

**关键否定事实：`OpacityLayer` 自己永不被 raster cache。** 源码把 threshold 设为 `std::numeric_limits<int>::max()`：

```cpp
// the opacity_layer couldn't cache itself, so the cache_threshold is the max_int
OpacityLayer::OpacityLayer(uint8_t alpha, const DlPoint& offset)
    : CacheableContainerLayer(std::numeric_limits<int>::max(), true), ...
```
并且在 `Preroll` 中：若「子节点能够接受不透明度」（`children_can_accept_opacity()`，即子树可以用逐图元 alpha 表达而不需要离屏），则**禁止**缓存子节点（`auto_cache.ShouldNotBeCached()`）。
证据：[flow/layers/opacity_layer.cc](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/opacity_layer.cc)。

> 【推断】这条设计说明 Flutter 把「不透明度组」和「可缓存内容」视为互斥的关注点：组不透明度是**合成期行为**，缓存是**栅格期行为**，两者叠加会导致缓存键必须包含 alpha。我们的 `GroupFx`/`GroupShape` 设计（见 `.docs/ui-effect-inheritance-refactor-plan.md` §3.1）应把 alpha 放进「每帧 patch 通道」而非缓存键，与这条一致。

### 3.5 Opacity / ColorFilter / BackdropFilter 如何建层，以及与逐图元 alpha 的数学差异

**组不透明度（源码级语义）**

```dart
/// Makes its child partially transparent.
/// This class paints its child into an intermediate buffer and then blends the
/// child back into the scene partially transparent.
/// For values of opacity other than 0.0 and 1.0, this class is relatively
/// expensive because it requires painting the child into an intermediate
/// buffer. For the value 0.0, the child is not painted at all. For the
/// value 1.0, the child is painted immediately without an intermediate buffer.
class RenderOpacity extends RenderProxyBox {
  bool get alwaysNeedsCompositing => child != null && _alpha > 0;
  bool get isRepaintBoundary => alwaysNeedsCompositing;

  set opacity(double value) {
    ...
    if (didNeedCompositing != alwaysNeedsCompositing) markNeedsCompositingBitsUpdate();
    markNeedsCompositedLayerUpdate();     // ← 只改层属性，不重绘子树
  }

  OffsetLayer updateCompositedLayer({required OpacityLayer? oldLayer}) {
    final OpacityLayer layer = oldLayer ?? OpacityLayer();
    layer.alpha = _alpha;
    return layer;
  }
}
```
`RenderAnimatedOpacityMixin._updateOpacity()` 同样只调 `markNeedsCompositedLayerUpdate()`（并仅在「是否还是 repaint boundary」变化时标 compositing bits）。这就是「透明度动画零重绘」的完整实现。
证据：[proxy_box.dart（`RenderOpacity` / `RenderAnimatedOpacityMixin`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/proxy_box.dart)、[object.dart（`markNeedsCompositedLayerUpdate` 的文档明写"RenderOpacity, which uses this method when its opacity is updated to update the layer opacity without repainting children"）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart)。

`OpacityLayer` 在合成期的两条路径：alpha==255 → `pushOffset`（不产生 opacity 节点，等于快路径）；alpha<255 → `pushOpacity(alpha, oldLayer: _engineLayer)`。且「无子节点的 OpacityLayer」会被直接跳过（源码注释："Try to avoid an OpacityLayer with no children. Remove that layer if possible to save some tree walks."）。
证据：[layer.dart（`OpacityLayer.addToScene`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart)。

**ColorFilter / BackdropFilter**：`ColorFilterLayer`/`BackdropFilterLayer` 都是「push 一个层再画子节点」，`BackdropFilterLayer` 用 `builder.pushBackdropFilter(filter, blendMode, oldLayer, backdropId)` 把「已绘制的背景」当输入采样——即**它必须能读到当前帧已积累的像素**，这决定了它是纯合成期效果，不可能用逐图元 alpha/颜色等价表达。
证据：[layer.dart（`BackdropFilterLayer.addToScene`）](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart)。

**数学差异（为什么逐图元 alpha 不是组不透明度）**

设子树有图元 P1、P2 重叠区域，组不透明度 α：

- 组不透明度：`out = src_subtree·α + dst·(1-α)`，**只混合一次**；子树内部先按自己的 alpha 正常合成，重叠区颜色不会被 α 反复插值。
- 逐图元 alpha：每个图元各自 `α` 与背景混合，重叠处得到 `α·c1 + (1-α)·α·c2 + ...`，即**每个图元都向背景泄漏一次**；最直接的可见差异是「半透明容器里的不透明子矩形会透出容器背后的内容」。

Qt 官方对此有一句精确描述（用于交叉验证同一数学事实，见 §4.4）：把父容器统一设 α，重叠子元素会互相透出。Flutter 的选择是「α<1 一律走离屏」，代价就是 `RenderOpacity` 注释里的 "relatively expensive"。

### 3.6 Impeller 的收益与代价

**官方目标（原文）**：可预测性能（所有 shader 与 reflection 在 build 期离线编译，所有 pipeline state object 预先创建，缓存显式由引擎控制）；可观测（资源打标签、可抓帧）；可移植（一次写 GLSL，多后端转译）；高效利用现代 API；可并发（单帧工作可跨线程分发）。
证据：[Impeller rendering engine（官方文档）](https://docs.flutter.dev/perf/impeller)、[impeller/README.md](https://github.com/flutter/flutter/blob/master/engine/src/flutter/impeller/README.md)。

**离线编译链路（源码 README 摘要）**：GLSL 4.60 →（impellerc）SPIRV → 后端转译（Metal / Vulkan SPIRV / GLSL ES 1.00）→ 打包成单个 shader blob 编进二进制；同时反射生成 C++ 绑定，使 uniform/pipeline 在编译期即被类型检查。
证据：[impeller/README.md · The Offline Shader Compilation Pipeline](https://github.com/flutter/flutter/blob/master/engine/src/flutter/impeller/README.md)。

**代价 1：没有 raster cache。** 源码中 `RasterCache` 整个类被 `#if !SLIMPELLER` 包住；`AutoCache::IsCacheEnabled()` 在 `SLIMPELLER` 下直接 `return false`。Flutter 引擎侧提交记录亦明说："The default allocation of RasterCacheItems in the layer tree was showing up in profiles of apps running on Impeller which **don't actually use the raster cache**."（修复 flutter/flutter#133377）
证据：[flow/raster_cache.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h)、[flow/layers/cacheable_layer.cc](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/cacheable_layer.cc)、[引擎提交（Lazily allocate RasterCacheItems only when caching is enabled, #45211）](https://chromium.getwebdriver.com/external/github.com/flutter/engine/+/df619c6a5237c2f82fd48806be2cfaf621024759)。

**代价 2：平台可用性不均。** iOS 只有 Impeller（无 Skia 可切）；Android API 29+ 默认、旧设备回退 OpenGL 旧渲染器；macOS/Linux/Windows 自 3.47 起默认（"In a future release, the ability to opt out of using Impeller will be removed"）；Web 仍是 Skia。
证据：[Impeller rendering engine · Availability](https://docs.flutter.dev/perf/impeller)。

> 【推断】Impeller 的路线对我们最有价值的结论不是「抄它的 shader 体系」，而是：**在「保留显示列表 + 显式缓存控制」做得足够好时，可以放弃启发式 raster cache**。我们已经有 lane 复用 + geometry bake + damage rect，三者叠加的收益方向与 raster cache 相同（减少每帧栅格工作量），而实现复杂度与三后端一致性成本低得多。因此 raster cache 应作为「可选的、显式的、按子树开启」的能力（类似 WPF `BitmapCache`、Qt `layer.enabled`），而不是默认启发式。

### 3.7 Flutter 机制卡

| 机制 | 原理 | 失效粒度 | 性能收益 | 成本 | 对 `ui_core` 适用性 | 证据 |
| --- | --- | --- | --- | --- | --- | --- |
| Widget/Element/RenderObject 分层 | 不可变描述 / 持久复用单元 / 布局绘制执行者 | 元素（复用判定 = type+key） | 布局只走相关子树；状态与布局可保存 | 额外一层对象与 build 遍历（依赖廉价分配） | **低**：无每帧 build，节点树=布局树 | [Inside Flutter](https://docs.flutter.dev/resources/inside-flutter)、[framework.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart) |
| 深度排序脏列表 + 阶段化 flush | 脏元素按 depth 排序，父先于子；layout 浅先、paint 深先 | 元素 | 跳过干净子树；每元素最多访问一次 | 排序 + 脏列表维护 | **高**（已有 DirtySet，需补 depth 序与合并回灌） | [framework.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart)、[object.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart) |
| relayout boundary | `!parentUsesSize \|\| sizedByParent \|\| constraints.isTight \|\| parent==null` | 布局子树 | 约束不变的子树整体跳过布局 | 边界判定与约束比较 | **高**（taffy 已有 per-node cache，缺边界截断） | [object.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart) |
| repaint boundary + layer | 边界拥有独立 layer，重绘不触及祖先 | 绘制子树 | 局部重绘；layer 可被 retained | 每边界一个 layer 与引擎节点 | **中高**（lane 已近似，缺「边界」显式化与缓存复用判定） | [layer.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart) |
| `markNeedsCompositedLayerUpdate` | 只改层属性（alpha/offset），不重绘子树 | 层属性 | 透明度/位移动画 O(1) | 需区分「内容脏」与「层属性脏」两条通道 | **最高**（当前组不透明度逐图元重编码） | [object.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart) |
| retained rendering（`addRetained` + `oldLayer`） | 子树未变则整段交给引擎复用；属性更新用 `oldLayer` 原地改 | 层子树 | 帧间零重建 | `needsAddToScene` 一致性维护；隐式依赖会摧毁它 | **高**（`LaneStore` 已做 lane 级保留，可加「子树级」保留） | [layer.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart) |
| raster cache（启发式） | 多次复用的 picture/layer 栅格成纹理 | picture/layer（+ 矩阵） | 复杂静态内容省栅格时间 | 显存；每帧上限 3；阈值 3 帧延迟；三后端一致性 | **低-中**（Impeller 证明可不需要；建议改为显式 opt-in） | [raster_cache.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h)、[raster_cache_util.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache_util.h) |
| 组不透明度 = 离屏层 | 子树画进中间 buffer 后整体混合一次 | 组 | 正确语义；α 动画只改层属性 | 一次离屏 pass + 带宽；破坏 batching | **高**（当前是逐图元 alpha，语义错误已在 `.docs/ui-effect-inheritance-refactor-plan.md` §1.2 记录） | [proxy_box.dart](https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/proxy_box.dart)、[opacity_layer.cc](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/opacity_layer.cc) |
| 逐图元 alpha 快路径 | 若子树所有 op 都能接受 opacity，则不建层 | op/图元 | 省一次离屏 | 判定逻辑与「每 op 是否可接受 alpha」白名单 | **高**（对应我们的「单图元快路径」D5 决策） | [opacity_layer.cc](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/opacity_layer.cc) |
| Impeller 离线 shader | 预编译 shader + 预建 PSO + 显式缓存 | 引擎 | 消除首帧 shader 编译卡顿 | 二进制/显存上升；平台矩阵分裂 | **中**（我们已手写三后端 shader 契约，收益方向一致） | [Impeller 文档](https://docs.flutter.dev/perf/impeller)、[impeller/README.md](https://github.com/flutter/flutter/blob/master/engine/src/flutter/impeller/README.md) |

---

## 4. Qt Quick

### 4.1 Item 树 vs QSGNode 树：二树 + 渲染线程

Qt Quick 的结构是**两棵树**：QML 的 `QQuickItem` 树（GUI 线程，含属性/事件/布局）与 `QSGNode` 树（渲染线程，含 geometry/material/状态）。二者只在 `QQuickItem::updatePaintNode()` 这一刻交互：

> "Synchronization of the QML state into the scene graph. This is done by calling the QQuickItem::updatePaintNode() function on all items that have changed since the previous frame. This is the only time the QML items and the nodes in the scene graph interact."

场景图节点只描述「如何渲染一帧」，不持有回指 item 的引用；因此可以在渲染线程独立遍历。节点脏状态是一组位标志：`DirtyMatrix / DirtyNodeAdded / DirtyNodeRemoved / DirtyGeometry / DirtyMaterial / DirtyOpacity / DirtySubtreeBlocked`；`isSubtreeBlocked()` 允许整棵子树被跳过（`QSGOpacityNode` 在累计 opacity 为 0 时返回 blocked）。
证据：[Qt Quick Scene Graph](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html)、[QSGNode Class](https://doc.qt.io/qt-6/qsgnode.html)。

> 【推断·关键】Qt 的二树是「GUI 状态 → 渲染指令」的**单向派生**，但代价是必须维护一个「哪些 item 变了 → 需要同步哪些 node」的脏集合，以及一套只允许在 render thread 使用的规则（"It is crucial that native graphics operations and interaction with the scene graph happens exclusively on the render thread"）。我们如果拆出第二棵「可编辑树」，会继承同样的同步成本；如果只把 lane 当「paint pass 的单向产物」（现状），则成本为零。

### 4.2 渲染循环（threaded / basic）与线程模型

- `threaded`：渲染在专用线程。每帧顺序为：GUI 线程 `updatePolish()` → **GUI 阻塞** → `beforeSynchronizing` 信号 → `updatePaintNode()`（同步）→ **解除阻塞** → `beforeRendering` → `preprocess()` → 渲染器生成状态与 draw call → `afterRendering` → swap/present → `frameSwapped`。GUI 线程在渲染期间可继续推进动画与处理事件。
- 动画驱动：`basic` 用系统定时器（约 16 ms）；`threaded` 安装**两个**动画驱动（GUI 线程一个、渲染线程一个），并把它们挂在 vsync 节流上——官方写明「按 16.67 ms 推进更准确」（60 Hz），144 Hz 则为 6.94 ms；Qt 6.5 起可选 `QSG_USE_SIMPLE_ANIMATION_DRIVER`（纯 `QElapsedTimer`）。
- 单窗口 + vsync 正常是 threaded 平滑的前提；多窗口或窗口不可见时自动退回定时器驱动。
证据：[Qt Quick Scene Graph · Scene Graph and Rendering](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html)。

### 4.3 批处理、batch root 与可变性分组（Qt 最值得抄的部分）

官方给了具体量级：一个 10 项列表（每项背景 + 图标 + 文本），传统逐项绘制是 **30 次 draw call**，场景图重排后 **3 次**。

渲染器两大策略：**批处理**与**几何在 GPU 上保留**。

- 不透明图元：开启 depth test、前到后绘制，靠 early-z 省片段着色；不透明批次的判定依据是「material state」。
- 半透明图元：关 depth mask、开 blend、后到前；批处理还要看**包围盒是否重叠**，重叠则必须拆批。
- **texture atlas**：多个 `QSGTexture` 分配为同一大纹理的子区域，使带纹理的 draw call 也能合批；「大纹理不进 atlas」；尺寸/阈值由启发式决定，可用 `QSG_ATLAS_WIDTH/HEIGHT/SIZE_LIMIT` 覆盖。
- **batch root（按 transform node 选）**：某个 transform node 子树足够复杂且会变化（如列表滚动），就把它的几何在 CPU 上**预变换**到 root 空间、上传后常驻 GPU；滚动时只更新 root 矩阵——"For successive frames, as long as nodes are not being added or removed, rendering the list is effectively for free." 阈值可用 `QSG_RENDERER_BATCH_NODE_THRESHOLD` / `QSG_RENDERER_BATCH_VERTEX_THRESHOLD` 覆盖。
- **mutability group**（Qt 6.12）：把「每帧变动」的几何与静态几何强制分到不同批次，避免每次更新都整块重传。官方例子：一个每秒变的 Text 与两个静态 Text 合批后，静态文本的 88 个顶点会被反复上传；给动态 Text 设 `Item.DynamicMutabilityGroup` 后二者永不同批。共 16 个组（0–15）。
- **裁剪破坏批处理**：`Item.clip` 会产生 `QSGClipNode` 并需要唯一 GL 状态，因此该子树内部才能合批；官方明确「Never use clipping on delegates / table cells / text」。
- 其它硬约束：合批只支持 16-bit 索引；`QSGMaterial::RequiresFullMatrix` 会禁止一切合批；mipmapped Image 不进 atlas 因此不合批。

官方性能目标："batches should be fewer than 10 and at least 3-4 of them should be opaque"（用 `QSG_RENDERER_DEBUG=render` 观察）。
证据：[Qt Quick Scene Graph Default Renderer](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html)、[Item QML Type · mutabilityGroup](https://doc.qt.io/qt-6/qml-qtquick-item.html)。

**Qt 不做的事（对我们的重要否定）**：
> "The default renderer does not do any CPU-side viewport clipping nor occlusion detection. If something is not supposed to be visible, it should not be shown."
> "Even in the case where every frame is unique and everything is uploaded from scratch, the default renderer will perform well."

【推断】这解释了 Qt 的设计取舍：**不做脏矩形，把「每帧重画」当成常态，靠批处理 + GPU 保留把每帧成本压到足够低**。我们的路线（脏矩形 + lane 保留）在「局部变化」场景更强，但在「全屏动画」场景必须依赖 §7.5 的层属性通道与 §7.6 的批处理键，否则会输给 Qt 的稳态吞吐。

### 4.4 `layer.enabled` 与逐 item opacity 的伪影

**逐 item opacity 的语义（官方原文 + 例子）**：

> "When this property is set, the specified opacity is also applied individually to child items. This may have an unintended effect in some circumstances. For example in the second set of rectangles below, the red rectangle has specified an opacity of 0.5, which affects the opacity of its blue child rectangle even though the child has not specified an opacity."

即 Qt 默认把父 opacity **乘到每个子 item 的 alpha 上**（逐项混合），而非先把子树做平再整体混合。重叠处会「互相透出」，这正是 §3.5 的数学差异在实际框架里的表现。
证据：[Item QML Type · opacity](https://doc.qt.io/qt-6/qml-qtquick-item.html)。

**正确做法：`layer.enabled: true`**（把 item 渲染到离屏表面并缓存）：

> "A layered item is rendered into an offscreen surface and cached until it is changed. Enabling layering for complex QML item hierarchies can sometimes be an optimization."

配套属性：`layer.live`（6.5，默认 true=每次更新都更新纹理，false=冻结图）、`layer.samples`（局部 MSAA）、`layer.textureSize/sourceRect/mipmap/smooth`、`layer.effect`（自定义 ShaderEffect）。
证据：[Item QML Type · layer.*](https://doc.qt.io/qt-6/qml-qtquick-item.html)。

> 【推断·重要】注意官方措辞是 "can sometimes be an optimization" —— 即 `layer.enabled` 是**双刃**：它同时带来「组不透明度正确性 + 子树栅格缓存」两种收益，但代价是离屏 RT 与一次额外合成，并且 `layer.live=true` 时频繁变化的内容反而更慢。这正好对应我们 S1 组表要建模的两类用途：**语义组**（α/FX，必须）与**缓存组**（静态子树，可选）。

### 4.5 Qt Quick 机制卡

| 机制 | 原理 | 失效粒度 | 性能收益 | 成本 | 对 `ui_core` 适用性 | 证据 |
| --- | --- | --- | --- | --- | --- | --- |
| 二树（Item → QSGNode 单向派生） | GUI 状态树与渲染节点树分离，仅在同步点交互 | 变脏的 item | 渲染可在独立线程；节点树不含回指引用 | 需维护「哪些 item 变了」；跨线程使用约束 | **中**（我们已用 `SceneDelta` 达到等价隔离，但 lane 仍是 UI 线程产物） | [Scene Graph](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html) |
| 节点脏位（DirtyGeometry/Material/Opacity/…） | 位标志描述变更种类，渲染器据此增量处理 | 节点属性类别 | 只重建必要部分 | 需用户/框架正确置位 | **高**（我们的 lane `version` 只有「整块变了」，缺类别细分） | [QSGNode](https://doc.qt.io/qt-6/qsgnode.html) |
| `isSubtreeBlocked()` | 整棵子树可被声明为不可见（如累计 opacity=0） | 子树 | 省遍历与绘制 | 状态正确性 | **高**（我们已有 `hidden`/`hide_subtree`，可扩展为「累计 alpha=0 自动 block」） | [QSGNode](https://doc.qt.io/qt-6/qsgnode.html) |
| 批处理（opaque / alpha，material state + 包围盒） | 合并相同状态图元，减少 draw call 与状态切换 | 批次 | 10 项列表 30→3 draw call | 合批判定（重叠/裁剪/索引位宽） | **最高**（lane 切分应改为「批次键」驱动） | [Default Renderer](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html) |
| batch root + GPU 几何保留 | 子树几何 CPU 预变换后常驻 VBO，只更新 root 矩阵 | 子树 | 列表/网格滚动近乎免费 | 子节点增删时整批重建；阈值调参 | **高**（我们有 `GeometryId`+bake，可对 scroll 容器做同一件事） | 同上 |
| mutability group（16 组） | 静态/动态几何强制不同批，避免静态几何被反复上传 | 组 | 省静态几何重传（官方例：88 顶点） | 需 API 提示 / 自动推断 | **高**（可按「该节点 lane 版本变化频率」自动分组） | [Default Renderer](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html)、[Item.mutabilityGroup](https://doc.qt.io/qt-6/qml-qtquick-item.html) |
| texture atlas | 多纹理合成一张大图以便合批 | 纹理页 | 带纹理图元可合批 | atlas 管理、大图例外 | **高**（已有 atlas，需把「进/不进 atlas」与合批键打通） | [Default Renderer](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html) |
| 裁剪 = 打破批处理 | clip 需要唯一 GPU 状态，只能在子树内合批 | clip 子树 | 无收益，是成本 | 直接降低合批率 | **高**（决策依据：别对单元格/委托加 clip） | 同上 |
| 线程化 render loop + 双动画驱动 | 渲染线程 vsync 节流，GUI 线程并行 | 帧 | 动画更平滑、GUI 有更多余量 | 多窗口/无 vsync 时退化 | **中**（我们已有 compositor 线程 + frame budget） | [Scene Graph · Render Loop](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html) |
| `layer.enabled`（离屏 + 缓存） | 子树画进离屏表面，未变化则复用 | 子树 | 组 α 正确性 + 静态子树缓存 | 离屏 RT、额外合成、`live` 时更慢 | **高**（S1 组表的主要实现目标） | [Item.layer.enabled](https://doc.qt.io/qt-6/qml-qtquick-item.html) |
| 逐 item opacity | 父 α 乘到每个子项 | 每个图元 | 零成本（无需离屏） | **语义错误**：重叠处互相透出 | **不适用**（我们已决定改为组不透明度，D2） | [Item.opacity](https://doc.qt.io/qt-6/qml-qtquick-item.html) |

---

## 5. WPF / WinUI

### 5.1 WPF：保留模式 + milcore 合成 + 双线程

- **保留模式**：应用只定义「序列化的绘制数据」，之后由系统负责重绘；官方称之为 retained rendering，"the entire tree of visuals and drawing instructions is cached… This enables the system to repaint at high refresh rates without the composition system blocking on callbacks to user code."
- **合成**：托管层通过消息协议驱动非托管 `milcore`（唯一非托管组件，为紧贴 DirectX 而存在）里的 composition node 树；采用 painter's algorithm（后到前，允许复杂半透明形状）。
- **双线程（官方原文）**："Typically, WPF applications start with two threads: one for handling rendering and another for managing the UI. The rendering thread effectively runs hidden in the background while the UI thread receives input, handles events, paints the screen, and runs application code."
- **布局/渲染分离**：`UIElement` 定义两阶段布局契约 `Measure` / `Arrange`；`Visual` 负责渲染、变换、裁剪、命中测试与包围盒，**不含**事件/布局/样式/绑定。每个 `Visual` 存「vector graphics instruction list」（`DrawingGroup` 的四种绘制内容：Vector/Image/Glyph/Video），`DrawingGroup` 的算子按固定顺序施加：`OpacityMask → Opacity → BitmapEffect → ClipGeometry → GuidelineSet → Transform`。

证据：[WPF Architecture](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture)、[WPF Graphics Rendering Overview](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/graphics-multimedia/wpf-graphics-rendering-overview)、[Threading model](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/threading-model)。

**「智能重绘」的官方表述**："One of the biggest benefits in using retained mode graphics is that WPF can efficiently optimize what needs to be redrawn in the application. Even if you have a complex scene with varying levels of opacity, you generally do not need to write special-purpose code to optimize redrawing."（对比 Win32 需要自己维护 update region。）

### 5.2 WPF 的 Opacity 组语义与 BitmapCache

**组语义**：`UIElement.Opacity` 是「applied to the entire UIElement when it is rendered」；父级向子级逐层相乘但**属性值本身不相乘**——官方例子：列表 α=0.5、其中一项 α=0.2，则该项"rendered as if it were 10% (0.1)"，但读属性仍是 0.2。这与 Qt 的「逐 item 相乘」在**结果**上不同。WPF 的算子顺序也从侧面印证了「opacity 是作用于整组的算子」：`DrawingGroup` 渲染时依次施加 `OpacityMask → Opacity → BitmapEffect → ClipGeometry → GuidelineSet → Transform`（即 opacity 作用于「已被遮罩、但尚未裁剪/变换」的整组内容）。【推断】这与「逐图元 alpha」不等价，是组不透明度的实现依据。
证据：[UIElement.Opacity](https://learn.microsoft.com/en-us/dotnet/api/system.windows.uielement.opacity)、[WPF Graphics Rendering Overview · DrawingGroup 顺序](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/graphics-multimedia/wpf-graphics-rendering-overview)。

**BitmapCache（WPF 的 raster cache，显式开启）**：

> "Create a BitmapCache and assign it to the CacheMode property of a UIElement to cache the element and its subtree as a bitmap in video memory. This is useful when you need to animate, translate, or scale a UIElement as quickly as possible."
> "Cache regeneration occurs only when the structure of the UIElement or its subtree changes, or when the CacheMode settings change. … Changes to the parent visual tree of the cached UIElement, such as transforms, scales, opacities, and effects, do not affect the cache."
> 软件渲染回退时最大位图 2048×2048。

即：**缓存键 = 子树结构 + CacheMode 参数**；父级变换/透明度/特效不进缓存键（对缓存内容无影响），因此「父级做动画、子级被缓存」是零重栅格。这正好是「缓存组」的理想语义。
证据：[BitmapCache Class](https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache)。

### 5.3 WinUI 3 / Visual layer：合成线程与独立动画白名单

- Visual layer 是 "a high performance, retained-mode API for graphics, effects, and animations"，动画"rendered … independent of the app's UI thread"；`Visual` 是"a lightweight, thread-agile proxy in the app process for visual state in the compositor"；`ContainerVisual` 组织树、`SpriteVisual` 承载内容。
- **合成线程**："In the XAML framework there is a thread called the composition thread that is dedicated to the composition and animation of an app's visual elements. Because the composition thread is separate from the UI thread …, apps can achieve a consistent frame rate and smooth animations regardless of complicated layout passes or extended calculations."
- **独立动画（independent）vs 依赖动画（dependent）**：独立动画"can be calculated from beginning to end at the time of creation because changes to the property being animated don't affect the rest of the objects in a scene"，因此可跑在合成线程。官方**保证独立**的清单：
  - 关键帧对象动画（object animations using key frames）
  - 零时长动画
  - `Canvas.Left` / `Canvas.Top`
  - **`UIElement.Opacity`**
  - `Brush` 的 `SolidColorBrush.Color` 子属性
  - `UIElement` 变换类属性的子属性（`CompositeTransform3D` 的每个属性可独立动画）
- 依赖动画（如 `Width`/`Height`）影响布局，"are not run by default and require an opt-in"；一旦 opt-in 且 UI 线程繁忙就会卡。
- 三个「把独立动画退化成依赖动画」的陷阱：`EnableDependentAnimation`、在 `CompositionTarget.Rendering` 里做逐帧更新、**在被 `CacheMode=BitmapCache` 的元素上跑独立动画**（"the cache must be re-rasterized for each frame"）。
- `CompositionTarget.Rendering` 等价于「无限动画」：会让 UI 线程每帧都醒。
- **「不是所有属性都可动画」**：Composition animations 文档明确 "Not all properties of a CompositionObject are animatable. Refer to the documentation of the individual CompositionObject to determine whether a property is animatable."，并明确其动画"operate on an independent thread at 60 FPS"。这条给了我们「白名单必须是显式的、可查询的」的官方先例。

证据：[Optimize animations, media, and images](https://learn.microsoft.com/en-us/windows/apps/develop/performance/optimize-animations-and-media)、[Visual layer overview](https://learn.microsoft.com/en-us/windows/uwp/composition/visual-layer)、[Composition animations](https://learn.microsoft.com/en-us/windows/uwp/composition/composition-animation)。

### 5.4 WPF/WinUI 机制卡

| 机制 | 原理 | 失效粒度 | 性能收益 | 成本 | 对 `ui_core` 适用性 | 证据 |
| --- | --- | --- | --- | --- | --- | --- |
| 保留模式 + 合成器持久指令树 | 应用只写绘制数据；合成器持有 composition node 树并重绘 | visual / 子树 | 高频重绘不阻塞用户代码 | 内存占用（指令常驻） | **已具备**（lane + LaneStore） | [WPF Architecture](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture) |
| 布局/渲染分离（Measure/Arrange；Visual 不含布局） | 布局契约与渲染契约解耦 | 元素 | 布局可独立失效与重跑 | 两阶段测量（WPF 允许 parent 多次 measure 子） | **中高**（taffy 已提供；需避免 measure 内读 style 闭包） | [WPF Architecture](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture) |
| 独立 UI 线程 + 渲染线程 | UI 线程记录指令，渲染线程合成 | 帧 | 用户代码卡顿不必然掉帧 | 线程间同步与对象亲和性 | **已具备**（compositor thread + SceneDelta） | [Threading model](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/threading-model) |
| 组不透明度（合成期算子） | opacity 作为组算子施加，子级属性值不变 | 组 | 正确语义；α 动画不重绘 | 需要离屏或合成期等价能力 | **高**（对应 D2 决策） | [UIElement.Opacity](https://learn.microsoft.com/en-us/dotnet/api/system.windows.uielement.opacity) |
| `BitmapCache`（显式子树位图缓存） | 缓存键 = 结构变化；父级变换/α/特效不进键 | 子树结构 | 父级动画零重栅格 | 显存（2048² 软件上限）；结构变化即失效 | **最高**（正好补我们「静态子树 + 位移动画」场景） | [BitmapCache](https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache) |
| 独立动画属性白名单 | 只有能从起始状态解析到结束状态的属性可跑在合成线程 | 属性 | 动画与 UI 线程解耦，稳定 60 FPS | 布局属性动画需 opt-in 且会卡 | **最高**（可直接作为 API 约束） | [Optimize animations…](https://learn.microsoft.com/en-us/windows/apps/develop/performance/optimize-animations-and-media) |
| `CacheMode=BitmapCache` 使独立动画退化 | 缓存必须逐帧重栅格 | 元素 | —（负面） | 掉帧 | **注意**（缓存组里不能放动画内容） | 同上 |
| 依赖属性稀疏存储 + 表达式 | 只有被显式设置/继承/绑定覆盖的属性才占存储 | 属性 | 节点内存小（大量默认值不落存储） | 查找开销（表达式求值） | **高**（直接对应 336 B 无余量问题：冷字段稀疏化） | [WPF Architecture · DependencyObject](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture) |

---

## 6. 横向对比

| 维度 | Flutter | Qt Quick | WPF | WinUI 3 | `ui_core` 现状 |
| --- | --- | --- | --- | --- | --- |
| 树的层数 | 3（Widget/Element/RenderObject）+ 合成 layer 树 | 2（Item 树 + QSGNode 树） | 1 逻辑/视觉树 + 每 visual 指令列表 | 1 XAML 树 + compositor visual 树 | 1 节点树 + 每节点 lane（≈ WPF 形态） |
| 失效边界 | relayout boundary / repaint boundary，显式 | QSGNode 脏位（类别细分） | 依赖属性变更 → 失效 visual 子树；`InvalidateVisual` | XAML 属性系统 + compositor 事务 | `DirtySet` 阶段级，无「边界截断」 |
| 脏矩形（像素级） | 无（整帧 + layer 保留） | 无（官方明说不做 CPU 裁剪/遮挡剔除） | 有（智能重绘） | 有（compositor 内部） | **有** |
| 保留显示列表 | 有（`PictureLayer` 的 `ui.Picture`） | 有（QSG 几何 + VBO 保留） | 有（每 visual 指令列表） | 有（compositor visual） | **有**（lane + LaneStore） |
| 启发式 raster cache | 有（阈值 3 / 每帧上限 3），Impeller 路径**无** | 无（用 `layer.enabled` 显式） | 无（用 `BitmapCache` 显式） | 无（用 `CacheMode=BitmapCache` 显式） | 无 |
| 组不透明度 | 离屏层（α∈(0,1) 时强制 repaint boundary） | 默认逐 item 相乘；`layer.enabled` 才是组语义 | 合成期组算子 | compositor 层 | 逐图元 α（待改） |
| 层属性快通道 | `markNeedsCompositedLayerUpdate` | `QSGNode::DirtyOpacity` + batch 更新 | 依赖属性 → 合成节点属性 | 独立动画 | **无** |
| 动画与渲染线程 | 渲染线程（raster），UI 与 raster 分离 | 渲染线程 + 双动画驱动 | 渲染线程 | 合成线程（独立动画） | compositor 线程（但动画仍在 UI 侧 tick） |
| 批处理策略 | 无显式批处理（Impeller 靠 pass collapse / render pass 合并） | 显式批处理 + batch root + mutability group | 交给 D3D | 交给 compositor | lane 内实例化（`InstanceEncoder`） |

**三条可直接落地的横向结论**

1. **「脏矩形 + 保留显示列表」是我们的相对优势**，不必因为 Flutter/Qt 没有就怀疑自己；WPF 证明这条路在成熟体系里存在。真正要补的是「层的语义」与「批处理键」。
2. **「层」的三种用途必须分开建模**（三家框架把它们混在一个 `layer` 概念里）：(a) 语义组（不透明度/FX/backdrop），(b) 缓存组（静态子树位图），(c) 隔离边界（repaint/relayout boundary）。混在一起会重蹈「`layer.enabled` 有时是优化有时是负担」与「CacheMode 让独立动画退化」的坑。
3. **动画属性白名单是唯一被三家同时验证的「零成本动画」前提**（Flutter 的 `markNeedsCompositedLayerUpdate`、WinUI 的 independent animations、Qt 的 `DirtyOpacity`/transform root 都是同一件事的不同实现）。

---

## 7. 对 `ui_core` 的映射与取舍

### 7.1 三树 vs 二树 vs 单树（Rust 语境）

| 方案 | 优点 | 代价 | 判断 |
| --- | --- | --- | --- |
| 单树（现状） | 拓扑唯一、无需同步；a11y/hit/layout 直接遍历 | 每节点必须容纳全部职责 → 336 B 无余量、遍历 cache 命中差；绘制语义无法独立演进 | 保留为「唯一真树」，但把绘制相关状态外移 |
| 三树（Flutter 式） | 声明式重建 + 元素复用 + 布局树瘦身 | 需要不可变描述对象与每帧 build；Rust 下需要 arena + 生命周期管理；我们没有声明式 API 消费者 | **不采用** |
| 二树（Qt 式，手工同步） | 渲染树可独立线程遍历、可独立优化布局 | 需要「脏 item → 同步 node」的双向维护；跨线程使用约束；同步代码是 bug 温床 | **不采用**（但借用其「单向派生」思想） |
| **2.5 树（建议）** | L1 真树 + L2 平行数组（无父子指针）+ S1 组表 + S2 GPU 资源表 | 需定义 L2 与 L1 的一致性不变量；需要一次迁移 | **采用** |

**L2 的关键设计约束（写死）**：

1. L2 **不持有** `parent/children`。任何需要拓扑的操作回到 L1（查 `Node::parent`/`children`）。
2. L2 的条目由 paint pass **单向写入**，生命周期由 L1 的节点存在性驱动（节点删除 → 对应 L2 槽位释放，lane 迁移到 `removed`）。
3. L2 用**稠密槽位**（`Vec<RenderSlot>`，`Option`/空槽 + free-list），索引即 `NodeId::slot()`；这样「按节点遍历」与「按渲染对象遍历」都不需要 hash 查表（现状 `layout_cache: ahash::HashMap<NodeId, taffy::Cache>`、`geometry_transforms`、`geometry_chunks` 等多处 HashMap 都在热路径上，参见 `node/tree.rs:433,464-466`）。
4. L2 的「可变性」只允许发生在 paint 阶段；合成阶段只读（与现有 `SceneDelta` 契约一致）。

### 7.2 失效粒度：把 Flutter 的边界机制搬进现有 DirtySet

现状：5 个阶段级 `DirtySet`（BIND/LAYOUT/PAINT/A11Y/REUSABLE）+ `laid_out_epoch` + `paint_epoch`/`paint_marks`。缺三样东西：

| 缺口 | 补法（低成本） | 对应 Flutter 机制 |
| --- | --- | --- |
| 布局失效没有「边界截断」 | 增加 `layout_boundary: bool`（或复用 `laid_out_epoch` + 约束相等判定）：`set_style`/`set_measure` 时若该节点满足「父不读其尺寸 && 约束未变」，直接把脏记到自身集合，否则冒泡 | `_isRelayoutBoundary = !parentUsesSize \|\| sizedByParent \|\| constraints.isTight \|\| parent==null` |
| 绘制失效没有「边界截断」 | lane 即天然边界：节点 lane 重编不应沿父链冒泡（现状已是按节点局部重建，但 `order_dirty`/`structure_epoch` 仍会全量重建 order，需确认是否只在结构变化时发生） | `markNeedsPaint` 在 `isRepaintBoundary` 截断 |
| **缺「层属性」通道** | 新增 `DirtyFlags::LAYER_FX`：仅当组 α/offset/transform 变化时置位；处理路径只改 payload 字节（每帧 alpha patch），不重建 lane、不重编码 | `markNeedsCompositedLayerUpdate` + `OpacityLayer.updateCompositedLayer` |
| 脏集合缺少深度序 | 入队时携带 `depth`（可复用节点字段），出队时按 depth 升/降序；build/layout 升序、paint 降序 | `Element._sort`（升序）、`flushPaint`（降序） |

> **注意（不要照抄的部分）**：Flutter 的 `markNeedsLayout` 在**非边界**时会把脏一路冒泡到祖先边界，这在深树上是 O(depth) 的写放大。我们有 `laid_out_epoch`，可以改成「先按 epoch 批量判定，再只登记最终边界」——即「延迟冒泡」：把脏记在节点自身，layout 阶段自顶向下扫一遍 epoch 决定是否需要重排。这样避免每帧 O(depth·改动数) 的冒泡成本（这是我们的**增量优势**，不是照搬）。

### 7.3 节点内存布局：336 B 已无余量怎么办

现状事实：单节点 336 B，测试看守已明说「已无余量，后续加字段须先装箱搬走冷字段」（`node/tree/tests.rs:290-298`）。而 §7.2 还要加字段（`layout_boundary`、`LAYER_FX`、批次键、组 id）。

建议（按性价比排序）：

1. **热/冷分离（P0，直接对应 336 B 问题）**
   - `NodeHot`（目标 ≤ 96 B，密集数组，`Vec<NodeHot>` 按 slot 索引）：`id`、`parent: u32`、`children: Range<u32>`（子节点存在一个 `Vec<NodeId>` 池里）、`layout: LayoutBox`、`lanes: SmallVec<[LaneId;2]>`、`dirty: DirtyFlags`、`flags: u16`（含 layout_boundary/needs_layer_fx）、`laid_out_epoch`/`paint_epoch`、`damage`。
   - `NodeCold`（slotmap/arena，`Option<Box<NodeCold>>` 或 `Vec<Option<..>>`）：`kind: NodeKind`、`style: Box<Style>`、`style_patch`、`bind_style`/`measure`/`hit_shape`/`paint: Box<PaintSpec>`/`text_bind`/`interaction`/`deps`/`a11y`。
   - 依据：WPF 的依赖属性稀疏存储（"sparse storage of property values … not every instance of an object needs to have the full weight of every property defined on it"，[WPF Architecture](https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture)）；Flutter 的 `RenderObject` 刻意保持极薄（"A RenderObject … does not define a child model … doesn't define a coordinate system"，[RenderObject 文档](https://main-api.flutter.dev/flutter/rendering/RenderObject-class.html)）。
   - 收益：布局/遍历阶段只触热数组 → 顺序访问、cache line 利用率提升；每次布局遍历的字节数可从 336 B/节点降到 ~96 B/节点。
   - 成本：一次大迁移；闭包（`dyn Fn`）与 `Box` 的间接访问在冷路径上仍存在。
2. **集合去哈希化（P0）**：`layout_cache: HashMap<NodeId, taffy::Cache>` → `Vec<Option<taffy::Cache>>`（按 slot）；`geometry_transforms`/`geometry_chunks`/`painted_extents`/`popup_transforms`/`paint_scales` 中已有 `Vec` 形态的保持 `Vec`，仍在 `HashMap` 的评估改为 `Vec` 或 `Vec<SmallVec>`。依据：Qt Quick 明确把「子节点用链表而非索引」当作性能选择说明（[QSGNode](https://doc.qt.io/qt-6/qsgnode.html)："Children are stored internally as a linked list, so iterating over the children via the index is suboptimal."），反向说明「遍历形态决定数据结构选择」——我们的遍历是「按 slot 全量扫」，稠密数组优于 hash。
3. **不建议 AoS→SoA 全量铺开**：热结构保持 AoS（`NodeHot` 一个 struct），但把「只被某个阶段读的字段」拆成平行的小数组（如 `Vec<u32> subtree_bounds`、`Vec<u8> flags`）——即 **AoS 为主 + 按阶段 SoA 补充**。理由：我们的遍历是「阶段化」的（layout 扫一遍、paint 扫一遍），阶段专属字段 SoA 能显著减少每阶段触碰的字节；但纯 SoA 会让「一个节点的跨阶段状态」散落，增加维护成本。此为【推断】，需基准验证。
4. **不要用 slotmap 的「generation 校验」在热路径上**：现 `NodeId { index, generation }` 已在 `Arena` 中校验。热路径（layout/paint 内部遍历）可直接用 `u32` index + `debug_assert` 校验 generation；只在对外 API 边界做全校验。依据：Flutter 的 `depth`/`canUpdate` 等判定都在热路径上刻意用最少的比较（`Widget.canUpdate` 只比 `runtimeType` 与 `key`）。

### 7.4 布局与绘制分离

- 布局侧已用 taffy 的 per-node `Cache`（`layout_cache: HashMap<NodeId, taffy::Cache>`）——保留，但迁到稠密数组（§7.3）。
- 文本侧 parley：现状 `text_dirty`/`text_layout_dirty` 两个队列 + `ShapeKey`/`same_shaping_inputs`（见 `.docs/ui-effect-inheritance-refactor-plan.md` §3.2.3 的说明）。**关键约束（沿用文档 N1）**：显式颜色进光栅、`foreground` 只在 emitter 施加；否则「只改前景色」会触发全量重 shape，违背 Flutter「paint-only 失效」的原则。
- 绘制输入应仅依赖：`layout` + 已解析样式（resolved）+ 文本 shape 结果 + 资源（atlas/geometry）。**不得在 paint 内读闭包/信号**（否则无法保证 paint 阶段可重放、可跨线程）。这条是「布局/绘制分离」在我们语境下的真正含义——不是分两棵树，而是**禁止 paint 阶段产生新的失效**。依据：Flutter "During build, information flows unidirectionally down the element tree, which means each element is visited at most once during the build phase"（[Inside Flutter](https://docs.flutter.dev/resources/inside-flutter)）。

### 7.5 动画与合成：独立属性白名单

建议直接采用 WinUI 的白名单思路作为 API 约束：

| 属性类别 | 通道 | 是否允许每帧 | 依据 |
| --- | --- | --- | --- |
| 组/节点 `opacity`（α） | 层属性 patch（只改实例/geometry 基准色的 alpha 字节） | 允许（独立动画） | WinUI 独立动画清单含 `UIElement.Opacity`；Flutter `markNeedsCompositedLayerUpdate` |
| `translate`（含 scroll offset） | uniform / 实例 uint 偏移 | 允许 | WinUI `Canvas.Left/Top`；Qt batch root 只更新 root 矩阵 |
| `scale` / `rotate` | 层 transform / uniform | 允许 | WinUI transform 子属性；Qt `QSGTransformNode` |
| `color`（纯色填充） | 实例颜色字节 | 允许（若未烘焙进光栅） | WinUI `SolidColorBrush.Color` |
| `width/height/margin/padding/flex` | 触发布局 | **默认禁止**，需显式 opt-in 且接受掉帧 | WinUI dependent animations "not run by default and require an opt-in" |
| 文本内容 / 字体 / 字号 | 触发 shape | 禁止每帧 | 现状 `text_dirty` 队列成本高 |

> 【推断】我们已具备实现条件：`InstanceEncoder` 是增量编码（`render/compose.rs`），`FramePayload` 有「变更区间」概念（`render/frame.rs` 的 `FramePayload`/`clear_changes`），因此「只 patch alpha 字节」在架构上是自然延伸，而不是新机制。这也是 `.docs/ui-effect-inheritance-refactor-plan.md` B2 已裁决的方向（「实例/geometry 基准色 + 每帧 alpha patch 通道」）。

### 7.6 组不透明度与离屏层：什么时候值得

**必须成组（离屏）**：任意 `0 < α < 1` 的子树，当其含 ≥2 个重叠图元或含 Canvas 逃生口内容时。理由：§3.5 的数学差异 + 仓库已实测「Canvas 内部完全不继承 opacity」（`.docs/ui-effect-inheritance-refactor-plan.md` §1.1 的探针表）。

**可以不成组（快路径）**：子树只有单个 op，或所有 op 都能接受「逐图元 alpha」且不重叠（Flutter 的 `children_can_accept_opacity` + 我们的 D5「单图元快路径」）。判据必须是**op 数与重叠判定**，不是「节点数」（对应文档 B1 的裁决）。

**成本模型（三后端通用）**：一次离屏 pass =
`RT 分配/复用` + `切换 render pass` + `子树几何重画` + `一次全屏 quad 混合`。
收益门槛：子树重画成本 > 一次全屏 quad 的成本。因此：
- 小面积子树（按钮淡入）：离屏几乎总是亏；应尽量走快路径或在「α 变化但不重画」的通道上完成（§7.5）。
- 大面积/复杂子树（对话框淡入、整页转场）：离屏明显赚。
- 若子树是**静态且大**：应升级为「缓存组」（§7.7），把重画也省掉。

**三后端实现要点（风险清单）**：RT 的 sRGB/线性空间与 `color.rs`/`colorspace.rs` 契约一致；D3D12 的 RT 需在 `ResourceBarrier` 上正确进出；Metal 的 `CAMetalLayer` 与离屏 texture 的 `pixelFormat` 一致；Vulkan 需处理 `VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL` 与 subpass 依赖；Y 翻转（见 `render/shaders/*.vert.glsl` 与各端 `geometry.*` 的现有约定）不得在组层引入第四种约定。

### 7.7 raster cache 的取舍（我们的版本）

**建议：不做 Flutter 式启发式 raster cache；做「显式缓存组」**（WPF `BitmapCache` / Qt `layer.enabled` 语义）。

| 维度 | 启发式 raster cache（Flutter/Skia） | 显式缓存组（建议） |
| --- | --- | --- |
| 触发 | 引擎按访问次数/复杂度猜测（阈值 3 帧、每帧上限 3） | API/组件显式声明（如「图表主体」「静态工具栏」） |
| 缓存键 | 矩阵 + picture/layer 身份 | 子树结构版本 + 缩放档位 |
| 失效 | 内容变化即失效（且需处理矩阵吸附） | 结构变化/CacheMode 变化才失效；父级变换/α/特效**不**失效（WPF 语义） |
| 风险 | 猜错 → 显存浪费 + 首帧抖动；三后端行为不一致 | 组件作者需判断；错用 → 缓存了动画内容（WinUI 已警告） |
| 适用 | 大量未知内容 | 已知的静态复杂子树（长列表外的固定区域、K 线图底板、复杂矢量图标） |
| 依据 | [raster_cache.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h) | [BitmapCache](https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache)、[Item.layer.enabled](https://doc.qt.io/qt-6/qml-qtquick-item.html)、Impeller 无 raster cache 的事实 |

### 7.8 落地清单（性能优先排序）

| 优先级 | 动作 | 预期收益 | 风险 | 证据依据 |
| --- | --- | --- | --- | --- |
| P0 | 新增 `LAYER_FX` 脏通道 + 组 α 的「每帧 patch 字节」通道；α 动画零重编码 | 透明度/淡入淡出动画从「重编码 N 条 lane」降到「改少量字节」 | payload 跨帧保留 + compact 的正确性（已有 B6 类不变量） | §3.5、§5.4、§7.5 |
| P0 | 336 B 的热/冷拆分 + 布局 cache 去哈希 | 每帧遍历字节数下降；hash 查找从热路径消失 | 一次大迁移；闭包访问仍需 Box | §7.3 |
| P0 | 组不透明度：按「op 数 + 重叠」判据做快路径/离屏二选一（D5 已裁决，需实现 + 测试） | 语义正确 + 只在必要时付离屏成本 | 三后端离屏 RT 一致性 | §3.5、§7.6 |
| P1 | lane 切分改为「批处理键 + 可变性分组」驱动（静态几何不随动态内容重传） | 减少每帧上传字节（对应 Qt 的 88 顶点例） | lane 数量上升 → order 重建成本上升 | §4.3 |
| P1 | paint/repaint 边界显式化 + 布局边界截断（延迟冒泡版） | 大树上局部失效不再触及祖先 | 不变量与测试守卫 | §3.2、§7.2 |
| P1 | 显式缓存组（子树位图缓存），仅对静态复杂子树开放 | 静态子树在父级动画时零重画 | 显存；错用会缓存动画 | §5.2、§7.7 |
| P2 | 独立动画属性白名单进 API（布局属性动画需 opt-in） | 从源头阻止「每帧布局」 | API 破坏性变更 | §5.3 |
| P2 | 组表（S1）支持嵌套组与 backdrop/color filter | 能力补齐（磨砂、调色） | 复杂度高；先只做 α | §3.5、§5.1 |
| 不做 | Flutter 式 Widget/Element 树；启发式 raster cache；CPU 端遮挡剔除 | 避免无消费者的复杂度 | — | §3.1、§7.7、§4.3 |

---

## 8. 明确建议与反例

### 8.1 建议（一句话版）

**节点树不拆三树；保持「1 棵真树 + 1 张平行渲染表 + 组表」，把「组/层」和「层属性通道」当成新增的一等公民来做——即 2.5 树。**

### 8.2 拆成几层：定稿

```
L1  Node 树（唯一真树，唯一权威；布局/交互/a11y/样式）
     └── NodeId
L2  RenderSlot 平行数组（按 NodeId::slot() 索引；绘制指令 lane + 批次键 + 可变性组 + 失效位）
     └── LaneId(s)
S1  Group 表（组 α / 离屏层 / 缓存组；嵌套用 parent_group + 深度区间，不建可编辑树）
S2  GPU 资源表（LaneStore / GeometryCatalog / ScrollTable / atlas；已有）
```

「层数 = 2」指**逻辑树层数**（L1 + L2/S1 是渲染侧表，不构成第三棵有父子指针的树）。若必须给一个数字：**2.5 层**。

### 8.3 反例（为什么不在其它方向上走）

1. **反例 A：硬套 Flutter 三树。** Feasibility 上可行（Rust 也能做出不可变 Widget 树 + arena），但收益前提缺失：我们没有「每帧 build 的描述树」这个 API 消费者（`ui_kit` 是命令式构建器），Element 层唯一的强性能理由是「不可变 Widget 复用 + 深度排序脏列表」，而其中「深度排序脏列表」我们可以直接加在现有 `DirtySet` 上；「不可变 Widget 复用」在没有每帧 build 的场景下等价于「什么都不做」。净结果：多一层空转的树 + 一次大迁移。
2. **反例 B：手工同步的 Qt 式二树。** Qt 的代价明确记录在官方文档里（同步只发生在 `updatePaintNode()`，且 QSG 对象只能在渲染线程用）。我们的 lane 是 paint pass 的单向产物；一旦允许「渲染侧树被单独编辑」，就必须回答「谁负责把 L1 的变更同步到 L2」——这是 Qt 用一整套脏位 + 线程规则回答的问题，我们不值得付。
3. **反例 C：单树走到黑（含冷字段）。** WPF 用单 visual 树证明可行，但它靠两个我们目前没有/不完全有的东西兜底：(a) 依赖属性稀疏存储使节点本身很小，(b) 独立渲染线程 + 合成节点树吸收重绘压力。我们现状 336 B/节点且无稀疏存储，单树走到黑会让每次遍历都付出全量字段的 cache 代价。**结论：单树可以留，但冷字段必须稀疏化**——这也正是 §7.3 的做法。
4. **反例 D：上启发式 raster cache。** Flutter 已经把这条路走到了「Impeller 直接不要它」；Qt/WPF/WinUI 全都把它做成显式开关（`layer.enabled` / `BitmapCache` / `CacheMode`）。我们三个后端各自实现启发式缓存的一致性与淘汰策略成本极高，收益与「lane 保留 + damage + 显式缓存组」重叠。**结论：只做显式缓存组。**

### 8.4 三个最值得借鉴的机制（给决策者的浓缩版）

1. **Flutter 的层属性快通道**（`markNeedsCompositedLayerUpdate` + `OpacityLayer.updateCompositedLayer`）：把「α/offset 变了」与「内容变了」彻底分开；这是所有动画性能的地基，也是我们当前最明显的缺口（组 α 靠逐图元重编码实现）。
2. **Qt Quick 的批处理契约**（batch 键 + batch root + mutability group + 裁剪/α 是破批边界）：它把「渲染性能」变成一组可检查的守恒律；我们的 lane 需要一个「批处理键」字段，并让静态/动态几何永不同 lane。
3. **WPF/WinUI 的独立动画白名单 + 显式子树缓存**（Opacity/Offset/Scale/Rotation + `BitmapCache` 的失效键语义）：用 API 约束换稳定帧率；缓存只对「结构不变、父级在动」的子树开放。

### 8.5 最大风险（给决策者的浓缩版）

**离屏层引入后，「正确性」与「性能」会同时变难：** 组 α 需要离屏（正确性），离屏会让 batching/damage/三后端 RT 生命周期同时复杂化（性能与稳定性）；且一旦某条路径退化为「每帧整窗重合成」（Flutter Impeller 无 raster cache 的现实后果），现有脏矩形与 lane 复用的收益会被清零。缓解：先把「层属性 patch」做出来（P0，不动离屏），再按「op 数 + 面积」阈值逐步放开离屏，并把「缓存组」严格限制在静态子树。

---

## 9. 公开性能数据汇总（不编造，逐条给源）

| 数据 | 值 | 出处 | 备注 |
| --- | --- | --- | --- |
| 60 FPS 帧预算 | ≈16 ms/帧 | [Qt 5 Performance Considerations](https://doc.qt.io/qt-5/qtquick-performance.html)："60 FPS means that there is approximately 16 milliseconds between each frame in which processing can be done" | Qt 文档表述 |
| vsync 下 60/144 Hz 的动画步长 | 16.67 ms / 6.94 ms | [Qt Quick Scene Graph](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html) | Qt 用它作为「按 vsync 推进动画」的依据 |
| 场景图批处理收益（10 项列表：背景+图标+文本） | 30 draw calls → 3 | [Qt Quick Scene Graph](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html)："this would result in 30 draw calls … reducing the total amount of draw calls to only 3" | 官方举例，非基准测试 |
| Qt 批处理健康度目标 | 批次数 <10，其中 ≥3–4 为 opaque | [Qt Quick Scene Graph Default Renderer](https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html)："batches should be fewer than 10 and at least 3-4 of them should be opaque" | 官方经验值 |
| Qt mutability group 的浪费示例 | 静态文本 88 个顶点被反复上传 | 同上 | 官方举例 |
| Qt 合批索引位宽上限 | 16-bit | 同上："Batching only works for 16-bit indices" | — |
| Qt mutability group 数量 | 16（0–15） | [Item.mutabilityGroup](https://doc.qt.io/qt-6/qml-qtquick-item.html) | Qt 6.12 引入 |
| Flutter raster cache 访问阈值 | 3 次 | [raster_cache.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h)（默认构造参数 `access_threshold = 3`） | 源码常量 |
| Flutter 每帧新缓存上限 | 3 个 | [raster_cache_util.h](https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache_util.h) | 源码常量 |
| Flutter ImageFilterLayer 稳定判定 | 连续 3 帧 | 同上（`kMinimumRendersBeforeCachingFilterLayer = 3`） | 源码常量 |
| WPF BitmapCache 软件回退上限 | 2048×2048 | [BitmapCache](https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache) | 官方文档 |
| WinUI 独立动画目标帧率 | 60 FPS（independent，独立线程） | [Composition animations](https://learn.microsoft.com/en-us/windows/uwp/composition/composition-animation)："animations on the Windows UI platform operate on an independent thread at 60 FPS"；"Not all properties of a CompositionObject are animatable" | 官方文档 |
| 我们自己的量化基线 | **未测** | — | 建议重构前先补：单帧各阶段耗时、lane 重编码字节数、每帧上传字节、`paint_visited`、damage 面积占比（现有 `render/stats.rs`、`app/frame.rs` 的 `FrameStats` 已有埋点可用） |

---

## 10. 未决问题（需要在设计文档里回答）

1. **组 α 的「快路径 vs 离屏」判据**是否只看「op 数 + 重叠」？Canvas 逃生口内容（`Primitive::Canvas`）是否一律视为「不可逐图元 α」→ 强制离屏？（现状已知 Canvas 内部完全不继承 α，见 `.docs/ui-effect-inheritance-refactor-plan.md` §1.1）
2. **popup/scroll 这类跨子树隐式依赖**如何进入 layer 保留的依赖图，避免 Flutter `FollowerLayer` 式的「retained rendering 被静默摧毁」或画出陈旧帧？
3. **L2 平行数组与 lane 的基数关系**：一节点多 lane（几何分块）时，L2 条目是「每节点一条」还是「每 lane 一条」？建议前者（每组 lane 的元数据合并），但需要确认 `geometry_chunks` 的增量上传语义。
4. **热/冷拆分的边界**：`interaction`（`NodeInteraction`）是否算热？（hit test 每帧可能跑，但它不进 layout/paint 遍历——建议冷）。
5. **「缓存组」的失效键**：只认「结构版本 + CacheMode 参数」（WPF 语义），还是也认「缩放档位」（Qt `layer.textureSize`/`renderAtScale`）？后者影响 DPI 变化时的缓存复用率。

---

## 11. 参考链接清单

**Flutter**

- Flutter 架构总览：https://docs.flutter.dev/resources/architectural-overview
- Inside Flutter（三树分离的三条理由）：https://docs.flutter.dev/resources/inside-flutter
- Impeller 概览与可用性：https://docs.flutter.dev/perf/impeller
- Impeller 源码 README（离线编译链路/子系统职责）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/impeller/README.md
- `rendering/object.dart`（markNeedsLayout/markNeedsPaint/flushLayout/flushPaint/markNeedsCompositedLayerUpdate）：https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart
- `rendering/proxy_box.dart`（RenderOpacity/RenderAnimatedOpacity/RenderRepaintBoundary）：https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/proxy_box.dart
- `rendering/layer.dart`（Layer/addRetained/OpacityLayer/ContainerLayer.buildScene）：https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/layer.dart
- `widgets/framework.dart`（Widget.canUpdate/Element 生命周期/脏元素排序）：https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/widgets/framework.dart
- `flow/raster_cache.h`（阈值/生命周期/指标）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h
- `flow/raster_cache_util.h`（每帧上限/FilterLayer 阈值/整数对齐）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache_util.h
- `flow/layers/opacity_layer.cc`（OpacityLayer 不缓存自身/children_can_accept_opacity）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/opacity_layer.cc
- `flow/layers/cacheable_layer.cc`（SLIMPELLER 下缓存关闭）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/cacheable_layer.cc
- 引擎提交（Impeller 不使用 raster cache 的证据）：https://chromium.getwebdriver.com/external/github.com/flutter/engine/+/df619c6a5237c2f82fd48806be2cfaf621024759
- Flutter API 文档镜像（本环境 `api.flutter.dev` 不可用）：https://main-api.flutter.dev/flutter/rendering/RenderObject-class.html

**Qt Quick**

- Qt Quick Scene Graph（二树/render loop/threaded/basic/动画驱动）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html
- Qt Quick Scene Graph Default Renderer（批处理/opaque/alpha/atlas/batch root/mutability group/裁剪代价/性能目标）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html
- QSGNode（脏位/isSubtreeBlocked/链表子节点）：https://doc.qt.io/qt-6/qsgnode.html
- Item QML Type（opacity 逐子项相乘/layer.enabled/mutabilityGroup）：https://doc.qt.io/qt-6/qml-qtquick-item.html
- Qt 5 Performance Considerations（16 ms 帧预算/裁剪成本/半透明成本）：https://doc.qt.io/qt-5/qtquick-performance.html

**WPF / WinUI**

- WPF Architecture（milcore/retained rendering/painter's algorithm/依赖属性稀疏存储/Measure-Arrange）：https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture
- WPF Graphics Rendering Overview（Visual/指令列表/DrawingGroup 算子顺序/保留模式/智能重绘）：https://learn.microsoft.com/en-us/dotnet/desktop/wpf/graphics-multimedia/wpf-graphics-rendering-overview
- WPF Threading model（UI 线程 + 渲染线程）：https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/threading-model
- UIElement.Opacity（组语义/属性值不被父级乘）：https://learn.microsoft.com/en-us/dotnet/api/system.windows.uielement.opacity
- BitmapCache（子树位图缓存/失效键/2048² 软件上限）：https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache
- Optimize animations, media, and images（composition thread/独立动画白名单/依赖动画 opt-in/CacheMode 退化/Rendering 事件成本）：https://learn.microsoft.com/en-us/windows/apps/develop/performance/optimize-animations-and-media
- Visual layer overview（Visual 为 compositor 代理/retained-mode/动画独立于 UI 线程）：https://learn.microsoft.com/en-us/windows/uwp/composition/visual-layer
- Composition animations（60 FPS 独立线程；并非所有属性可动画）：https://learn.microsoft.com/en-us/windows/uwp/composition/composition-animation

**本仓库（基线事实）**

- `crates/ui_core/src/node/tree.rs`、`node/dirty.rs`、`node/tree/tests.rs`（336 B 基线）、`paint/scene.rs`、`paint/pass.rs`、`render/delta.rs`、`render/compose.rs`、`render/damage.rs`、`window/frame_budget.rs`、`app/frame.rs`
- `.docs/ui-effect-inheritance-refactor-plan.md`（组不透明度、快路径、Canvas 不继承 α 的实测、`GroupKey`/`GroupShape`/`GroupFx` 设计）
