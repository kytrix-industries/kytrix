# UI 节点树与数据布局：是否/如何重构（性能最优先）

> 范围：`ui_core` 的 `NodeTree`（节点 = 布局树）、taffy 适配层、paint 侧 lane/instance 编码、`ui_kit` 组件层的数据归属；以及“逻辑树 / 布局树 / 渲染树”拆分选型。
> 方法：本仓库源码与实测（`cargo test` 打印尺寸、既有 bench/文档数值）+ Blink / Flutter / Qt Quick 一手文档 + Rust 生态一手文档。**未修改任何代码**。
> 事实分级：**【实测】**=本仓库可复现；**【源码】**=代码位置；**【估算】**=由已知尺寸/字段推算，标注推算依据；**【引用】**=外部文档原文。
> 结论先行：**推荐 A+（保留单树 + 数据布局与失效粒度改造），否决 C（三树）与 D（ECS）；B 只在“平铺 layer 表”这一窄形态上采纳，不新增对象树。**

---

## 0. 结论（TL;DR）

| 问题 | 结论 | 一句话理由 |
|---|---|---|
| 拆成“逻辑/元素树 + 布局树 + 渲染树/图层树”？ | **不拆** | Blink 拆 DOM/布局树的原因是 Shadow DOM 拍平、匿名盒、1:N 映射；Flutter 拆三树的原因是声明式重建 + Element 保留状态。本仓库两条前提都不成立（1 节点 = 1 盒；命令式 mount，状态在 `Signal`）。 |
| 布局树独立？ | **不独立** | `NodeTree` 直接实现 taffy 的 7 个 trait（`layout/taffy_tree.rs:111-274`），且 taffy cache 已使“稳定帧 0 节点重排”（`layout/taffy_tree.rs:652-665`）。独立布局树只有一个可验证收益：访问局部性；当前没有证据表明布局访问占帧时间大头。 |
| 渲染树/图层树独立？ | **已经存在（平表形态）**：`Scene.lanes + order + 实例/几何缓冲` | Blink 自己正在**删除** PaintLayer 对象树（官方 README 原文），改为 paint chunk + 4 棵 property tree 的平表；我们的 lane/instance 就是同一形态。需要补的只是**组 layer 表**（inheritance 方案 §3.1）。 |
| SoA / ECS / slotmap？ | **Node 保持 AoS + 生成式索引 arena；侧表改 SoA；不引入 ECS/slotmap crate** | 现有 `Arena` 已等价 slotmap 语义（`node/id.rs:129-259`）；ECS 不表达“有序单父树”，且与 taffy 的 `&mut self` 随机访问冲突。 |
| 保留 336 B AoS 硬上限？ | **保留，但把预算从“`Node` 336 B”改为“每节点总字节”** | 实测 `Node`=336 B，但每节点真实占用 ≈**1.6–1.8 KB**（`taffy::Cache` 408 B 在 HashMap 里、`Box<Style>` ≈0.5 KB、13 张稠密侧表 ≈249 B）。盯 336 B 是在优化占比 20% 的项。 |
| 为修 opacity 而重构树？ | **不要** | 组不透明度是**渲染数据**问题（Qt 官方文档同款结论：Item.opacity 逐图元会出伪影，正解是 layer）；继承是**计算值**问题（侧表）。两者都不需要新树。 |

**推荐落点（按收益/风险排序，详见 §4.4）**：P0 三项（布局缓存去哈希、失效戳化 + O(1) 子树标脏、字段 hot-first 重排）→ P1 两项（侧表 SoA 合并、children arena）→ P2 一项（order 增量重建）。**不做**：三树、独立布局树、ECS。

---

## 1. 本仓库事实基础（度量的起点）

### 1.1 现状结构：一棵实体树 + 三层派生数据

```
App/Window
 ├─ NodeTree ──────────────── 唯一实体树：逻辑 + 布局 + 样式 + 交互 + a11y 源 + lane 句柄
 │   ├─ Arena<Node>          index+generation 句柄（NodeId 12 B）
 │   ├─ taffy 适配           NodeTree 直接 impl 7 个 taffy trait
 │   ├─ 侧表 ×13（稠密 Vec）+ ×4（HashMap）
 │   └─ 6 个 DirtySet + 2 个文本脏队列
 ├─ Scene(lanes, order) ───── 绘制数据（Primitive 列表/条），按节点句柄 liveness 复用
 ├─ instance/geometry 缓冲 ── 编码后的 GPU 载荷，per-lane version 复用
 ├─ a11y 投影               ── 按 dirty 增量交付（首帧全量 + 100 ms 节流）
 └─ hit-test                ── 直接读 Node.layout + subtree_bounds，递归 DFS
```

【源码】`node/tree.rs:428-489`（`NodeTree` 字段清单）、`layout/taffy_tree.rs:111-274`（7 个 trait 实现）、`paint/scene.rs:131-294`（`Scene`）、`node/id.rs:129-259`（`Arena`）、`a11y/adapter.rs:116-147,264-330`（a11y 增量）。

### 1.2 每节点内存模型

【实测】`cargo test -p ui_core --features test-support --lib node_and_handle_sizes -- --nocapture`（本工作区运行，输出原文）：

```
size_of::<Node>() = 336
size_of::<LayoutBox>() = 32
size_of::<NodeKind>() = 16
size_of::<TextContent>() = 112
size_of::<Option<LayoutOverride>>() = 20
size_of::<Option<LaneId>>() = 12
size_of::<Option<Node>>() = 336
size_of::<Option<TextSlot>>() = 72
size_of::<Option<SmolStr>>() = 24
size_of::<Option<(u8, Option<DeviceRect>)>>() = 24
size_of::<taffy::Cache>() = 408
size_of::<Option<Box<crate::a11y::tree::NodeA11y>>>() = 8
```

据此给出每节点占用（100k 节点量级）：

| 项 | 字节/节点 | 依据 |
|---|---|---|
| `Arena` 槽位 `Slot<Node>` = `u32 generation` + `Option<Node>`（336，niche）→ 340 补齐 8 对齐 | **344** | 【源码】`node/id.rs:138-142`；【估算】对齐后 344 |
| `layout_cache: ahash::HashMap<NodeId, taffy::Cache>` | **≈480** | 【实测】value 408 + key 12 + 1 B 控制字节；hashbrown 负载因子 0.875 ⇒ ≈481 |
| 稠密侧表合计：`text_slots 72 + editable 8 + debug_ids 24 + clip_keys 24 + baked_screen_bounds 20 + painted_extents 24 + popup_transforms 32 + paint_scales 12 + popup_pointer_transparent 1 + subtree_bounds 16 + a11y_slots 8 + paint_marks 4 + scroll_slot_of 4` | **249** | 【实测】前 4 项与 `Option<SmolStr>`/`Option<(u8,Option<DeviceRect>)>`；【引用】`.docs/popup-overlay-redesign-design.md:931` 给出 20 B / 24 B |
| `Box<Style>` 堆对象 | **≈550–600** | 【估算】`taffy::Style<SmolStr>` 45 个字段（其中 6 个 `GridTrackVec` = 6×24 = 144 B，`grid_*_names` 2×24、`grid_row/column` 各含 `Option<SmolStr>`）+ `Clip`（1 B）。**待实测**（§8-Q1） |
| `children: Vec<NodeId>`（有子节点的均值，含 allocator 开销） | **≈24 + 12×边数** | 【源码】`node/tree.rs:184` |
| `Node` 内其余指针（`paint/hit_shape/measure/bind_*/deps/interaction`）指向的堆对象 | 按需，**0（未分配）～200** | 【源码】`node/tree.rs:181-211` |
| **合计（有子节点、已布局、无绑定闭包的普通 Box）** | **≈1.6–1.8 KB** | 汇总 |
| 10k 节点 / 40k 节点 / 100k 节点 | **≈16–18 MB / 64–72 MB / 160–180 MB** | 线性外推 |

三条**结构性**结论：

1. `Node` 本体 336 B 只占每节点真实占用的 **19–21%**；“336 B 硬上限已无余量”这个约束（`node/tree/tests.rs:288-293`）优化的是占比最小的那块。
2. **布局缓存的哈希表是最大单项**（≈480 B/节点，占 27–30%）。taffy 0.15 的 `Cache` 为 9 个 measure 条目 + 1 个 final-layout 条目（【引用】`taffy-0.15.0/src/tree/cache.rs:12` `const CACHE_SIZE: usize = 9;`），而 `compute_cached_layout` 对每个被分派的节点**先 `cache_get` 再 `cache_store`**（`taffy-0.15.0/src/compute/mod.rs:330-345`），我们这一侧的唯一入口 `taffy_cache()` 用 `entry().or_default()` 建条目（`node/tree/layout.rs:198-200`）⇒ **每个经过布局分派的节点都常驻一条（仅 `PerformHiddenLayout` 早退的隐藏子树除外，`layout/taffy_tree.rs:74-76`）**。
3. **每节点至少 3 次堆分配**（`Box<Style>`、`Vec<NodeId>`、按需的 `StylePatch`/闭包盒），分配器开销与随机访问是遍历时的隐性成本。

### 1.3 失效粒度与遍历剪枝（现状）

| 机制 | 现状 | 证据 |
|---|---|---|
| 脏位 | `DirtyFlags: u8`，已用 5 位（BIND/LAYOUT/PAINT/A11Y/REUSABLE），剩 3 位 | `node/dirty.rs:6-15` |
| 脏集合 | `DirtySet = Vec<NodeId> + ahash::HashSet<NodeId>`；每次标脏 = 1 次哈希插入 | `node/dirty.rs:17-77` |
| 布局冒泡 | `bubble_layout` 上溯 + `invalidate_caches_upwards` 清祖先 taffy cache | `node/tree/layout.rs:26-36` |
| 子树标脏 | **O(子树)**：先 DFS 收集到 `Vec`，再逐节点 `touch`（每节点 1 次 HashSet 插入） | `node/tree/dirty.rs:79-101` |
| 增量绘制 | 用 `paint_marks` epoch 戳做闭包标记，`paint_node` 首行即 `if !force && !paint_marked(node) { return }` ⇒ **只访问脏闭包** | `node/tree.rs:937-967`、`paint/pass.rs:526-541` |
| 增量不变量 | 单节点脏帧：**只重编码 1 条 lane、其余整段复用、只上传 128 B**（1 实例） | `benches/perf.rs:130-154` |
| 结构变化 | `order` 重建 = **O(N) DFS**（`rebuild_order_only`），文档已登记 | `paint/pass.rs:709`、`.docs/popup-overlay-redesign-design.md:989`（§11.3-2 原文“结构帧 order 重建仍为 O(n) DFS”） |
| a11y | 投影树，首帧全量，之后按 `dirty_a11y` 增量 + 100 ms 节流 | `a11y/adapter.rs:116-147,264-330`、`app.rs:73` |

**要记住的不对称**：普通绘制帧是 O(脏闭包)（极好），而**子树级失效与结构帧是 O(子树)/O(N)**。这正是“继承/组效果”需求会踩到的两条路径（§5）。

### 1.4 规模与已测帧时间

规模事实【源码/实测】：bench 覆盖 512 / 1k / 10k Box 树与 10k 行虚拟滚动（`benches/perf.rs:503-608,610-717`）；文本网格 320 节点（40×8，`perf.rs:25-26`）；单实例 128 B（`paint/instance.rs:4435`）。

已公布数值（**沿用仓库文档记录，非本次重测**；来源与日期随行标注）：

| 指标 | 数值 | 来源 |
|---|---|---|
| 空转帧 `idle_frame` | **432 ns** | `.docs/text-input-redesign-design.md:877`（2026-11 记录，criterion，release+lto） |
| popup 打开/关闭帧 | 中位 **29 µs / 26 µs**，p95 64–138 µs；idle p95 0.6–1 µs | `.docs/popup-overlay-redesign-design.md:1580` |
| `text_update_320`（320 个文本节点全部换文本 → 整帧） | **1.94 ms**（≈6.1 µs/节点） | 同 `text-input` 文档 :874 |
| `text_shape_32`（32 个文本节点重新整形） | **1.57 ms**（≈49 µs/节点） | 同上 :875 |
| `text_layout_32`（32 个文本节点 layout/断行） | **140 µs**（≈4.4 µs/节点） | 同上 :876 |
| taffy 全量布局 10k 节点（M1 Pro，taffy 自带树） | **2.69 ms（huge nested）/ 4.80 ms（wide）/ 11.89 ms（deep auto）** | 【引用】taffy README 基准表 |

**推论（重要）**：文本整形/断行是数量级更贵的一项（49 µs/节点冷整形、4.4 µs/节点断行），而盒布局约 0.27 µs/节点（taffy 10k/2.69 ms）。**因此“节点树重构”能影响的是每节点 0.1–1 µs 量级的项，而不是 4–50 µs 量级的文本项。** 这也解释了为什么当前真正的性能护城河是“增量帧 1 lane / 128 B”而不是树本身。

---

## 2. 外部框架：拆了什么、为什么拆、付出什么

### 2.1 Blink：DOM → LayoutObject → paint chunk / property tree / fragment

结构（全部【引用】，URL 见 §7.3）：

- **几何的权威树是 layout tree**：“The purpose of the layout tree is to do layout (aka reflow) and store its results for painting and hit-testing.”（`layout_object.h`）
- **映射成本是一个成员指针**：`Member<LayoutObject> layout_object_;` + `LayoutObject* GetLayoutObject() const { return layout_object_.Get(); }`（`node.h`）。**不是** NodeRareData 侧表——即“DOM 节点上 1 个指针”就是这棵额外树的入口开销。
- **paint 不是对象树**（官方正在删）：`core/paint/README.md` 明确 “The primary responsibility of this directory is to convert the outputs from layout (the `LayoutObject` tree) to the inputs of the compositor (the `cc::Layer` list, which contains display items, and the associated `cc::PropertyNode`s).”，并称 PaintLayer 是 “an old implementation detail of Blink … We would like to remove this class in the future.”
- **paint 数据是平表**：paint artifact “consists of a list of display items in paint order (ideally mostly or all drawings), partitioned into *paint chunks*”；属性用 **4 棵 property tree**（transform/clip/effect/scroll）表达。
- **LayoutNG 的输出是不可变 fragment 树**：“Though `PhysicalFragment` is immutable…”，layout 被约束为 (input node, constraint space) 的纯函数（“The current layout should not access any information outside this set, this will break invariants in the system.”），并缓存 fragment（“After layout, we cache the resulting fragment to avoid redoing all of layout the next time.”）；paint 与 hit-test 改为遍历 fragment tree。无 multicol 时 `LayoutObject` 与 `FragmentData` **1:1**，有分栏则 1:N。

**为什么分离（文档给的原因，不是推测）**：

1. composed tree 不能直接渲染：“A composed tree itself can't be rendered *as is*. From the rendering's perspective, Blink has to construct a _layout tree_…”；Shadow DOM 导致必须先拍平成 flat tree。
2. 匿名盒： “Some LayoutObjects don't have an associated Node and are called "anonymous" … usually required by CSS.”
3. 反向也不 1:1：“some Node don't have an associated LayoutObjects e.g. if display: none or display: contents is set.”
4. layout 昂贵，故意延迟：“Due to the high cost of layout, a lot of effort is done to avoid doing full layouts of nodes.”

**失效传播（粒度）**：style 用节点级 bit + invalidation set，且**故意过度失效**（“They are not perfect, they err on the side of correctness, so we invalidate elements that do not need recalculation but this are significantly better than recalculating everything.”）；layout 失效上溯到 relayout boundary（“we need to mark the ancestors all the way to the enclosing relayout boundary in order to do a correct layout.”，代码 `kMarkContainerChain`→`MarkContainerChainForLayout()`）；paint 失效以 display item client 为单位，在 PrePaint 前序遍历中处理，遍历范围由 **self / subtree / descendant 三类 dirty bit** 收窄（“The `NeedsPaintPropertyUpdate`, `SubtreeNeedsPaintPropertyUpdate` and `DescendantNeedsPaintPropertyUpdate` dirty bits … control how much of the layout tree is traversed”）。

**代价（文档承认）**：内存被针对性优化（“To save memory, especially for the common child class LayoutText, LayoutObject doesn't provide storage for children.”）；dirty bit 打包成 1 bit（`unsigned self_needs_full_layout_ : 1`）；fragment 上可省字段是 “merely a memory optimization”。**公开资料没有任何“每 LayoutObject 多少字节”的数字**（【缺口】§7.4）。

> 对本项目的三条直接映射：
> ① “subtree/descendant dirty bit”正是我们缺的那一层（我们现在是 O(子树) 标脏）；
> ② “paint 数据是带版本的平表 chunk”= 我们的 lane + version，方向一致；
> ③ “LayoutObject 不给 LayoutText 存 children”= 冷字段装箱，方向一致。

### 2.2 Flutter：Widget / Element / RenderObject / Layer

- 三树关系：“These widgets are used to manage a separate tree of objects for layout, which is then used to manage a separate tree of objects for compositing.”（architectural-overview）
- Widget = 不可变描述：“A widget is an immutable description of part of a user interface. Widgets can be inflated into elements, which manage the underlying render tree.”（`Widget`）
- Element = 位置实例、跨帧持久：“An instantiation of a Widget at a particular location in the tree.”；“The element tree is persistent from frame to frame, and therefore plays a critical performance role, allowing Flutter to act as if the widget hierarchy is fully disposable while caching its underlying representation. By only walking through the widgets that changed, Flutter can rebuild just the parts of the element tree that require reconfiguration.”（architectural-overview）
- 复用的判据是 `runtimeType` + `key`（`Widget.canUpdate`），子系统入口是 `updateChild`（“This method is the core of the widgets system.”）；`GlobalKey` 可搬运 Element 子树（“will reuse that element (potentially grafting it from another location in the tree …)”）。
- RenderObject 负责布局/绘制，由 Element 创建与销毁（“Typically, the creator is a RenderObjectElement, and that element will dispose the object it creates when it is unmounted.”）。
- 失效边界：`markNeedsLayout` 视 relayout boundary 决定“注册自己还是上交父”，并说明这就是批处理（“This mechanism batches the layout work that multiple sequential writes are coalesced, removing redundant computation.”）；`RepaintBoundary` “creates a separate display list for its child”，其 RenderObject “always has a Layer”；Layer 树由 paint 生成供合成器使用（“During painting, the render tree generates a tree of composited layers…”），且 **Layer 树自身没有脏状态**（“The scene must be explicitly recomposited after such changes are made; the layer tree does not maintain its own dirty state.”）。
- 三树的内存/成本：**官方没有任何 bytes/对象 或“为什么不用单树”的量化陈述**（子调研明确标 UNVERIFIED）。唯一相关表述是设计前提：“This approach relies on certain characteristics of a language runtime (in particular, fast object instantiation and deletion).”——即它假设分配很便宜，而不是论证成本低。

**为什么三树，以及为什么对我们不成立**：三树解决的是“每帧重建不可变描述（Widget）+ 保留位置状态（Element）+ 布局/绘制算法（RenderObject）”三者生命周期不同。本仓库：组件是**命令式 mount**（`ui_kit/src/kit/button.rs:58-81` 直接持 `NodeId` 与 `Rc<RefCell<Option<NodeId>>>`），没有 `build()`、没有 reconciliation、状态在 `StateStore/Signal`（`node/signal.rs`）。因此 Flutter 的第一、第二个理由在本仓库**不存在**。

### 2.3 Qt Quick：单 item 树 + 独立 scene graph + sync 阶段

- 单树： “All visual items in Qt Quick inherit from QQuickItem. Although a QQuickItem instance has no visual appearance, it defines all the attributes that are common across visual items, such as x and y position, width and height…”；“This property holds the visual parent of the item.” 且 “The concept of the visual parent differs from that of the QObject parent.”
- 渲染数据是**独立结构**：“The scene graph is a graphical representation of the Item scene, an independent structure that contains enough information to render all the items. Once it has been set up, it can be manipulated and rendered independently of the state of the items.”
- **唯一的同步点**：“Synchronization of the QML state into the scene graph. This is done by calling the `QQuickItem::updatePaintNode()` function on all items that have changed since the previous frame. **This is the only time the QML items and the nodes in the scene graph interact.**”
- 收益：批处理（“could reorganize the primitives … reducing the total amount of draw calls to only 3”，原文例子 10 item × 3 图元 = 30 → 3）、GPU 几何保留（“Batching of draw calls, and retention of geometry on the GPU.”）、渲染线程（“On many platforms, the scene graph will even be rendered on a dedicated render thread”）。
- 代价：官方承认 item 数与小图元开销（“in the case of a typical UI, there are many small items which add up to a considerable overhead.”）；layer 不能参与批处理（“an item using a layer can not be batched during rendering”），且 layer 占 GPU 内存 “width x height x 4”。
- **不透明度模型（与本项目需求直接相关）**：“When this property is set, the specified opacity is also applied individually to child items. **This may have an unintended effect in some circumstances.**”；Qt 6.0 文档更直白：“When applying opacity to an item hierarchy the opacity is applied to each item individually. This can lead to undesired visual results when the opacity is applied to a subtree.”；正解是 layer：“A layer is rendered with the root item's opacity being 1, and then the root item's opacity is applied to the texture when it is drawn. This means … can be done without the overlap artifacts that the normal item by item alpha blending has.”

### 2.4 横比与我们是否满足“拆树前提”

| 维度 | Blink | Flutter | Qt Quick | 本仓库 |
|---|---|---|---|---|
| 实体树数量 | 1（DOM）→ 布局树 + paint 属性树 + fragment（多棵派生） | 3（Widget/Element/RenderObject）+ Layer 树 | **1**（QQuickItem）+ scene graph（派生、独立结构） | **1**（Node）+ lane/instance（派生、平表） |
| 视图/逻辑是否 1:1 | 否（匿名盒、display:none/contents、pseudo、table wrapper、multicol 1:N fragment） | Widget:Element:RenderObject ≈ 1:1:1 | 是 | **是**（1 节点 = 1 盒，`NodeKind` 仅区分叶子内容） |
| 声明式重建 | 部分（JS 改 DOM） | **核心**（`build()`） | 否（QML 绑定，属性写入） | **否**（命令式 mount + 信号绑定） |
| 布局/绘制是否分离 | 是（LayoutObject vs paint chunk） | 是（RenderObject 内部两阶段） | 是（sync → scene graph） | **是**（layout → lane/instance 编码） |
| 失效粒度 | self/subtree/descendant 位 + relayout boundary | relayout boundary + repaint boundary | item 级 `update()` | per-node `DirtyFlags` + `paint_marks` 闭包；**子树级仍是 O(子树)** |

**拆树前提检验**（三条全不满足 ⇒ 不拆）：

1. *1:N 或 N:1 映射*：不存在（无匿名盒、无 shadow/flat tree 概念、无分栏 fragment）。
2. *每帧重建不可变描述*：不存在（节点持久、原地更新）。
3. *布局/绘制需要跨线程或独立生命周期*：部分存在（compositor 线程已独立，见 `render/compositor_thread.rs`），但数据以平表跨线程，不需要对象树。

---

## 3. Rust 数据结构机制与数字

### 3.1 Arena / 生成式索引（现状已达标）

- 现实现：`Vec<Slot<T>>` + `free: Vec<u32>` + `generation: u32`；句柄 `NodeId{index, scope(window tag), generation}` = **12 B**，`Option<NodeId>` 同为 12 B（niche）。代际耗尽时退休槽位而不是回绕。见 `node/id.rs:6-67,129-259`。
- 生态对照【引用】slotmap crate：`SlotMap` 每槽内存 “4 + max(sizeof(T), 4) rounded up to the alignment of T”；代价是 “It can never shrink the size of its underlying storage … iteration can be slow as it must iterate over potentially a lot of empty slots”；`DenseSlotMap` 迭代最快（“as fast as a normal Vec”）但随机访问 “two indirections”。
- 判断：**不引入 `slotmap` crate**。现有实现功能等价、且额外携带 window tag（跨窗口 stale 句柄防护，`NodeId::window()`）。唯一可考虑的是遍历密集场景的“稠密压缩”，但我们的遍历必须按父→子顺序，不能重排，收益不成立。

### 3.2 AoS vs SoA：缓存行算术

- 缓存行 64 B。`Node` 336 B = **5.25 行**。
- 按现有字段声明顺序（`node/tree.rs:181-211`）推算的偏移【估算】：`id..kind` 占 `[0,64)`；`canvas_generation/style/style_patch/bind_style/measure/hit_shape` 与 `layout_override` 的一部分占 `[64,144)`；`paint/content_offset/text_bind` 占 `[152,184)`；**`layout`(32 B) 起于 ≈196，`local`(16) ≈228，`local_border`(16) ≈244，`damage`(16) ≈264，`lanes`(24) ≈280**。
- 结论：一次绘制访问要读 `children`（第 0 行）+ `style` 指针（第 1 行）+ `layout/local`（第 3 行）+ `lanes/damage`（第 4 行）⇒ **一次访问碰 4–5 条缓存行**。把这些热字段前移可压到 2–3 行：**这是零语义风险的收益**（只改字段顺序）。
- SoA 的真实收益不在 `Node` 本体，而在**侧表**：`baked_screen_bounds`/`painted_extents`/`clip_keys` 这类“只在 paint 用”的列，与“只在 a11y 用”的列混在同一批 `Vec<Option<T>>` 里没有坏处（它们本来就是列），坏处是**每张列各自 8 B/节点的 `Option` 标签与对齐填充**，以及“同一逻辑对象的冷热字段被拆成 N 次独立寻址”。合并成 `NodeAuxHot`（内联，paint/layout 常用）+ `Box<NodeAuxCold>`（按需）是更合适的粒度。

### 3.3 ECS / archetype：机制与不匹配点

- 机制【引用】：archetype = “collections of entities that have the same set of components”；同组合的实体共享列式存储；hecs 追求 “fast traversals / a simple interface / a small dependency closure”，并以 archetype 列（SoA）暴露 `ArchetypeColumn`。
- 不匹配点（逐条对本仓库）：
  1. **层级与顺序**：UI 树要求单父 + 兄弟有序 + 前序 DFS + 中间插入（`reorder_children`，`node/tree/arena.rs:452-505`）。ECS 不表达顺序，需要外挂 children 索引 ⇒ 等于在 ECS 里再造一棵树。
  2. **祖先上下文**：paint/hit-test 都需携带 `clip/scroll/opacity/offset` 上下文（`paint/pass.rs:526-537`、`layout/hit_test.rs:350-358`）。ECS 查询无法自然传递这些，需要显式栈。
  3. **随机访问代价**：ECS 的 `entity → archetype → row` 至少 2 次间接；我们现在 `NodeId.index → Vec` 1 次。而 UI 的访问模式是**大量随机单点访问**（信号写 → 标脏 → 命中 → a11y 单节点查询）。
  4. **与 taffy 合同冲突**：taffy 要求 `&mut self` 上实现 `LayoutPartialTree`（`set_unrounded_layout`、`compute_child_layout`）并按节点取 `&Style`/children（`layout/taffy_tree.rs:139-208`）。ECS 里“遍历查询”与“对单个实体可变借用”天然冲突，需要命令缓冲或阶段拆分 ⇒ 每帧一次额外拷贝/同步。
  5. **组件迁移成本**：给实体增删组件会触发 archetype 迁移（整行拷贝）。UI 的形态是“节点的可选能力随用法出现/消失”（绑定闭包、可编辑、滚动槽、虚拟列表槽），迁移会变常态。
- 判断：**否决 ECS**（详见 §4.3）。

### 3.4 侧表形态：`Vec<Option<T>>` / `HashMap` / 稠密 `Vec<T>`

| 形态 | 每节点开销 | 随机访问 | 适用 |
|---|---|---|---|
| `Vec<Option<T>>`（现状主流） | `size_of::<Option<T>>`（如 `text_slots` 72 B） | `node.index()` 直接索引 | 大多数节点持有的属性 |
| `ahash::HashMap<NodeId, T>`（`layout_cache` 等 4 张） | `T` + 12 B key + 哈希桶/控制字节；`taffy::Cache` 实测 408 B ⇒ 摊薄 ≈480 B/节点（估算） | 1 次哈希 + 探测 | 稀疏属性（geometry 变换、chunks） |
| 稠密 `Vec<T>` + 哨兵 | 仅 `T`（如 `taffy::Cache` 408 B） | 直接索引 | **`taffy::Cache` 属于这一类：`Cache::default()` 就是空缓存，无需 `Option`** |

**可立即改**：`layout_cache: ahash::HashMap<NodeId, taffy::Cache>` → `Vec<taffy::Cache>`。收益：省 ≈70–90 B/节点；每次布局访问省一次哈希（10k 节点全量布局估算 −0.2～−0.4 ms）。风险：低（`taffy_cache()` 是唯一入口，`node/tree/layout.rs:198-200`）。

### 3.5 借用检查与 taffy / parley 集成约束

- **taffy 是硬约束**：`NodeTree` 直接实现 `TraversePartialTree / LayoutPartialTree / LayoutContainingBlock / CacheTree / LayoutFlexboxContainer / LayoutGridContainer / LayoutBlockContainer`（`layout/taffy_tree.rs:111-274`）。任何“把布局拆到另一棵树”的方案都必须在新树上重实现这 7 个 trait，并解决 `NodeId ↔ TaffyNode` 双向转换（现在是 `to_bits/from_bits` + window tag，`layout/taffy_tree.rs:17-36`）。
- 借用检查：现结构“1 棵树 + N 张侧表”把可变借用限制在 `&mut NodeTree` 单点上，绘制/布局/命中都各自持有 `&mut`/`&`；这是**简单且已验证**的形态。拆树会引入“两棵树同时可变 + 跨树一致性”，Rust 下通常演化为更多 `RefCell` 或拆分成更多 pass（每次 pass 一次全树遍历）。
- **parley 也带自己的层级结构**：文本整形/断行产出 `ShapedLine`/行内流（`text/shape.rs` 5503 行、`text/inline_flow.rs` 690 行），布局通过 `measure` 闭包接入 taffy（`layout/measure.rs:11-45`）。**文本的“片段树”已经存在**，只是它挂在文本节点内部，而不是成为全局布局树的一部分——这与 Blink 的 fragment 思路同构，且没有增加第三棵树。

### 3.6 内存预算模型（可直接用于预算断言）

建议把不变式从“`size_of::<Node>() == 336`”改为：

```
每节点预算 = size_of::<Node>()                       // 336
           + size_of::<Slot<Node>>() - size_of::<Node>()  // 8（generation + 对齐）
           + Σ 稠密侧表 size_of::<Option<T>>()       // 249
           + layout_cache 摊薄                          // 408（稠密化后）
           + style 堆对象均摊                            // ≈560
           ≤ 1.6 KB（当前）/ 目标 ≤ 1.45 KB（A+ 完成后）
```

按此预算做的取舍才会命中真正的大项（布局缓存、Style、侧表），而不是 336 B 本体。**建议给 `NodeTree` 增加一个 `debug_memory_report()`（仅 test-support）**，用 `Vec::capacity × size_of` + 堆对象计数产出可断言的数字（当前完全没有这张账单）。

---

## 4. 四种可选方案：定量比较与推荐

### 4.1 方案定义

- **A：单树保持（现状）**。
- **A+：单树 + 数据布局/失效改造**（6 项，见 §4.4）。
- **B：二树**。B1 = UI 树 + **渲染树（对象树）**；B2 = UI 树 + **独立布局树（arena）**。
- **C：三树** = Widget/Element/RenderObject 式（新增描述层 + 保留层）。
- **D：ECS/archetype 化**。

### 4.2 对比表

| | A 现状 | **A+（推荐）** | B1 渲染对象树 | B2 独立布局树 | C 三树 | D ECS |
|---|---|---|---|---|---|---|
| 每节点内存（估算） | 1.6–1.8 KB | **≈1.45–1.5 KB（−12~15%）** | +200–400 B（layer/op 对象） | +120–200 B（重复 parent/children） | +80–150 B（Element）+ Widget 临时对象 | 列式更紧凑，但边数/顺序索引另计；小树 archetype 碎片化 |
| 增量帧（单节点脏） | 现状已是最优（1 lane/128 B） | 不变（略优：少哈希） | 不变 + 一次同步检查 | 不变 + 可能多一次布局树访问 | +reconcile 步行 O(改动子树) | 查询快、单点访问慢（2 次间接） |
| 全量/结构帧 | O(N) order 重建；O(子树) 子树标脏 | **结构帧 −0.2~0.4 ms（10k）**；子树标脏 O(1) | 同步 O(改动) + 内存涨 | 布局 pass 局部性 +10~30%（不确定） | +一次 build/update 遍历 | 遍历 +10~30%，但上下文栈成本抵消 |
| 实现复杂度 | — | 低–中（3–5k 行改动，语义不变） | 高（身份/版本/生命周期重造） | 高（7 个 taffy trait + 几何回写） | 极高（新框架层） | 极高（全访问面重写） |
| 迁移成本（估算） | 0 | **2–4 周**（含 bench 与三端像素门禁） | 6–10 周 | 4–8 周 | **数万行 + 破坏全部 API（ui_kit 61,925 行 + 所有调用点）** | 不可估（172 文件 / 3,448 处 `NodeId` 引用） |
| 主要风险 | 继承/组效果会踩 O(子树) | 失效语义回归（残影） | 引入第二个真源，双写不一致 | 布局/几何双真源、命中与 a11y 读取点遗漏 | 无收益前提下的大面积回归 | 性能反退 + 无法表达顺序 |
| 何时才值得 | — | **现在** | 需要跨帧缓存绘制树且 lane 复用不够时 | 基准显示布局访问占帧时间 >25% 且 cache miss 主导时 | 需要公开声明式 API 且接受重写时 | 需要同构实体大规模批处理（本项目不是） |

### 4.3 分项论证

**A 的问题在哪（为什么要 A+）**：
1. 布局缓存是最大单项内存且带哈希（§1.2、§3.4）。
2. 子树级标脏 O(子树)（`node/tree/dirty.rs:79-101`）；而**继承方案会对容器 foreground / 字体字段调用 `mark_subtree_paint`**（`.docs/ui-effect-inheritance-refactor-plan.md:467`）——即“改一个主题前景色 = 10k 次哈希插入 + 10k 次 Vec push”，一次 ~0.2–0.5 ms（估算：10k × (hash insert 20–40 ns)）。这是**新需求直接踩到的旧瓶颈**。
3. 结构帧 order 重建 O(N)（`paint/pass.rs:709`），而 popup 开关、虚拟列表滚动都改结构（虽然虚拟列表只换窗口内节点，见 `app/virtual_list.rs`）。
4. 每节点 3 次堆分配 + 冷热字段混排（§1.2、§3.2）。

**B1（渲染对象树）为什么不做**：
- 我们已经有“带版本的绘制数据平表”：`Scene.lanes`（每 lane 有 `version`）、`order`、实例/几何缓冲，以及 `LaneStore::apply` 的增量重编码。**这正是 Blink 现在的形态**（paint chunk + property tree 平表），而 Blink 正在删掉 PaintLayer 对象树（§2.1 引用）。把它改成对象树 = 逆向迁移。
- 唯一确实缺的能力是**组不透明度所需的 layer 表**（同 alpha 的子图集合 + 合成点）。但它应是**平表**（`FrameOp::Layer{index,bounds} + payload.layers: Vec<LayerSpec{parent,alpha,bounds,op_range}>`），已在继承方案 §3.1.4 设计好，不需要对象树。

**B2（独立布局树）为什么现在不做**：
- 收益路径只有“布局访问局部性”和“未来并行布局”；而 (a) 稳定帧 0 节点重排已达成（`layout/taffy_tree.rs:652-665` 的 `second_run_without_changes_does_no_work`），(b) 增量帧的布局工作只覆盖脏闭包，(c) 全量布局的绝对成本（taffy 10k = 2.7–4.8 ms）主要花在**算法**而不是字段访问。
- 成本：重实现 7 个 taffy trait、几何/命中/a11y 三处读取点改源或回写、`NodeId` 映射双份、布局树与 Node 树的一致性不变量（谁持有 `layout.bounds` 真源？）。这是本项目“最高风险类别”的改动（§6）。

**C（三树）为什么否决**：
- 三树的两个理由（声明式每帧重建、Element 保留组件状态）在本仓库不存在；引入后 `ui_kit` 61,925 行组件全部要改成 `Widget` 描述 + reconcile，且现有 `NodeBuilder` 命令式 API 全部作废。
- 收益：组件级复用/状态保留——但状态已在 `StateStore`；节点复用——虚拟列表已按窗口复用节点（`app/virtual_list.rs`）。**没有可验证的新收益**。
- AGENTS.md §1.2/§1.5（简单优先、架构一次到位）也指向：不引入当前无需求的层。

**D（ECS）为什么否决**：
- 无法表达“有序单父树 + 祖先上下文”（§3.3 第 1、2 条），这是 UI 遍历的核心；
- 与 taffy 的 `&mut self` 单点访问合同冲突；
- 迁移面最大（`NodeId` 3,448 处引用 / 172 文件），而收益（遍历快）被“树形上下文栈 + 随机访问 2 次间接”抵消；
- 没有任何公开证据表明“ECS 化的 UI 树”在同类引擎上更快；反过来，taffy README 的消费者列表（Servo/Blitz/Bevy/Slint/Zed 等）说明这些引擎的布局都落在**专门的布局树**里，而不是 ECS 组件查询——这是“层次结构需要专门树”的旁证。

### 4.4 推荐：A+ 的具体六项（按落地顺序）

| # | 改造 | 预期收益 | 成本/风险 | 门禁 |
|---|---|---|---|---|
| **P0-1** | `layout_cache: HashMap<NodeId, taffy::Cache>` → 稠密 `Vec<taffy::Cache>`（`node/tree/layout.rs:198-200` 唯一入口） | −70~90 B/节点；布局每节点少一次哈希（10k 全量 −0.2~0.4 ms 估算） | 低；槽位复用/移除要同步 clear（已有 `layout_cache.remove` 调用点 2 处） | `layout_postpass` / `perf::bench_layout` 前后对比；`slot_reuse_drops_cache` 等既有测试 |
| **P0-2** | 失效戳化：`DirtySet` → per-node `u32` epoch（复用 `paint_marks` 现成模式，`node/tree.rs:937-967`）；新增 **subtree/descendant 两级脏位**，`mark_subtree_paint` 从 O(子树) 变 O(1) | 标脏侧：主题/foreground 切换从 10k 次哈希插入 + 10k 次 Vec push → 1 次（≈−0.2~0.4 ms/次）；**遍历侧仍是 O(子树)**（要重新发射图元，这部分省不掉）；为继承方案清障 | 中（漏标 = 欠绘制）；需为“子树戳 + 逐节点 visit 时下传”建立不变量断言 | 现有 paint 闭包测试 + 三端像素门禁 + 新增“标脏后必须访问到”断言 |
| **P0-3** | `Node` 字段 hot-first 重排（`layout/local/lanes/damage/dirty/reads` 前移；`bind_*/measure/hit_shape/deps/interaction/layout_override` 后置或装箱） | 每次遍历少 1–2 条缓存行（估算 −10~25% 遍历时间，**需 bench 证伪**） | 低（纯字段顺序；尺寸基线测试更新） | `node_and_handle_sizes` 更新 + `layout_postpass` / `perf` |
| **P1-1** | 侧表合并：热列并入 `NodeAuxHot`（与 `Node` 同一 arena 槽或并列 Vec），冷列合并为 `Box<NodeAuxCold>`（按需分配）；`text_slots`(72 B) 拆成“热 8 B 指针 + 冷盒” | −100~150 B/节点（≈−8~10%）；访问同逻辑对象的字段命中同缓存行 | 中（侧表访存点分散在 `node/tree/content.rs` 1145 行） | 尺寸断言 + `paint/pass.rs`/`a11y` 回归 |
| **P1-2** | children 存储改 children arena（first_child/next_sibling 或 CSR），消除每父 `Vec` 分配 | −24 B/父 + 去掉一次堆分配；DFS 顺序访问连续 | 中高（`insert_child` 插中间、`reorder_children`、`pin_tail_child` 三个语义要重写） | 现有 `append_child_*`/`reorder_*`/popup tail 测试 + a11y 顺序 |
| **P2** | order 增量重建（Subtree 记录 lane 区间，结构变化只重排受影响区间） | 结构帧从 O(N) 降到 O(改动)；10k −0.2~0.4 ms | **高**（绘制顺序正确性 + popup z/tail 语义） | 必须先在 `paint/instance.rs` 加 order 不变量自检 + 持久像素门禁（`--pixel-check`） |

**明确不做**：独立布局树（B2）、渲染对象树（B1）、三树（C）、ECS（D）、引入 `slotmap` crate。

---

## 5. 与 opacity / 继承需求的关系（第 6 项调研）

### 5.1 两个不同机制，别混在一个改动里

| | 组效果（group effect） | 继承值（inherited value） |
|---|---|---|
| 是什么 | 对**子树渲染结果**施加一次操作（alpha） | 父的 computed value 成为子的默认值 |
| 数据落点 | **渲染数据**：合成点 + layer 表 + 目标纹理 | **计算值侧表**：`ComputedStyle`，按节点一列 |
| 是否能被子覆盖 | 不能（子不能局部覆盖组 alpha） | 能（逐字段 `Inherit/Initial/Value`） |
| 与树的关系 | 不影响树的形状；只影响绘制顺序里的“成组标记” | 不影响树的形状；只影响 resolve pass 与失效范围 |
| 归谁 | `paint`/`encode`/`compose`（+ 三端 layer PSO） | `style_pass` + `ComputedStyle` 侧表 |

**结论：opacity 与继承都不构成“必须拆树”的理由。** 它们分别落在我们已有的三层派生数据（lane/instance 与侧表）上。

### 5.2 组不透明度在单树里的落点（对树的影响只有两处）

按 `.docs/ui-effect-inheritance-refactor-plan.md` §3.1（该文档已定稿，本文不重复设计，只评估对树的影响）：

- **侧表 +1**：`NodeTree.group_key: Vec<Option<GroupKey>>`（组根节点 → 当前组），与既有 13 张侧表同形态，不改变 `Node` 尺寸（文档 §3.1.1）。
- **删除 1 个字段**：`Node.paint_opacity`（4 B）与其逐图元传播（文档 §3.1.3）；`Scene`/payload 增加**平表** `layers/fast_groups`。
- **新增一个 pass**：组结构 pass（alpha 跨 1.0 / 节点增删 / order 变化时触发），只有 alpha-only 变化保持 O(1)。
- **需要的失效能力**：组结构变化要能“对该子树强制访问”（`force=true` 路径已存在，`paint/pass.rs:537`），而 alpha-only 变化要能**不访问子树**（O(1)）。→ 与 A+ 的 P0-2（两级子树脏位）正好互补，不冲突。

Qt 的官方结论可直接引用为旁证：逐图元 opacity 会出视觉伪影，正解是 layer（§2.3 引用）。我们的 lane 是逐图元路径，所以必须补 layer 表——但那是**渲染数据的扩展**，不是树的重构。

### 5.3 继承值需要的只是 computed 侧表 + 解析顺序

- 侧表 `computed: Vec<Option<ComputedStyle>>`（文档 §3.2.3 已定义字段），`Node` 尺寸不变。
- resolve pass 在 `refresh_styles` 之后、`text_pass` 之前（`app/frame.rs:95-105` 已有 `refresh_styles` 两处调用点）。
- 失效：继承字段变化 → 标 `STYLE` 位（`DirtyFlags` 用完 5 位后正好还有 3 位，`node/dirty.rs:8-14`），或改用 A+ 的 epoch 位图，避免位耗尽。
- **注意**：`DirtyFlags` 是 `u8` 且已用 5 位（BIND/LAYOUT/PAINT/A11Y/REUSABLE），继承方案要新增 `STYLE` 后只剩 2 位。A+ 的 P0-2（改成 epoch 位图或 `u16/u32` 位集）同时解决“位数不够”和“子树标脏贵”两个问题——这是把继承需求与树改造对齐的**唯一一处真实耦合**。

### 5.4 各关注点在四种方案中的位置

| 关注点 | A+（单树） | B2（独立布局树） | C（三树） | D（ECS） |
|---|---|---|---|---|
| 组不透明度 | layer 平表（渲染数据） | 同 A+（与布局树无关） | 同 A+，但 Widget/Element 层无收益 | 同 A+，但组栈上下文在查询中难传 |
| 继承样式 | `computed` 侧表（SoA） | 布局树需复制继承后的字体度量字段 → **双写风险** | Element 层可挂样式 → 但那只是“在侧表上多套一层对象” | 组件列可放 computed，但 resolve 需要父链 → 外挂索引 |
| 动画 | lane + 组 alpha O(1) | 同 A+ | 同 A+ | 同 A+ |
| 虚拟列表 | 窗口内节点 mount/unmount；O(窗口) | 同 A+ | C 会要求 delegate/reconcile（Qt/Flutter 都这么做） | ECS 实体池化可行，但顺序索引仍是问题 |
| a11y | 投影 + 节流（现状已对） | 布局树不参与（bounds 从哪读要定真源） | Element 层可提供 component 语义（收益有限） | 需另建 a11y 索引 |
| 命中测试 | 读 `Node.layout` + `subtree_bounds`（现状） | 从布局树读（几何真源迁移，风险点） | 同 A+ | 同 A+，但祖先 clip 链需显式栈 |

### 5.5 两条反面教训（要写进设计约束）

1. **不要把继承实现成“每个节点复制一份解析后样式”**：`ComputedStyle` 若含字体 5 字段 + 颜色 + 可见性 + 指针 + enabled + cursor，量级 40–80 B/节点；复制到 `Node` 内会撞 336 B 上限并放大内存；侧表存“有覆盖的节点”即可（`Vec<Option<ComputedStyle>>`）。
2. **不要把组 alpha 实现成“每节点乘 alpha”**：这正是当前实现（`paint_opacity` 逐图元传播，文档 §1.2 的数学误差分析：两层 a=0.5 误差 0.25）。Qt 文档给了同样的警告（§2.3）。

---

## 6. 迁移风险

### 6.1 风险排序（概率 × 影响）

| 排名 | 风险 | 触发项 | 概率 | 影响 | 依据 |
|---|---|---|---|---|---|
| **1** | **失效/绘制顺序语义回归**（缺 damage、欠绘制、残影、z 序错） | P0-2、P2 | 中 | **高**（用户可见、三端像素门禁才知道） | 本项目历史：popup 残影（`.docs/popup-overlay-redesign/implementation/repro-colorpicker-ghost.md`）、R-22/R-23、`damage_full` 契约；`rebuild_order_only` 与 `paint_tail`/`pin_tail_child` 的隐式顺序约定（`node/tree/arena.rs:414-450`） |
| 2 | children 存储改写破坏“父/序/尾”语义 | P1-2 | 中高 | 高 | `reorder_children` 是公开 API（`node/tree.rs:651-657`）；a11y 依赖遍历顺序；popup 依赖 tail 固定（hud feature） |
| 3 | `NodeId` 语义面巨大（任何句柄/寻址变化） | 任意 | 中 | 中高 | 【实测】`NodeId` 3,448 处引用 / 172 文件；`tree.get(` 563 处 / 91 文件；`NodeTree` 在 ui_core 765 处、widgets 108、ui_kit 90 |
| 4 | taffy 适配重写（B2） | B2 | 高 | 高 | 7 个 trait（`layout/taffy_tree.rs:111-274`，1,076 行）+ 双向 id 转换 + cache 语义 |
| 5 | 尺寸/内存基线断言连带更新 | P0-1/P1-1/P0-3 | 高 | 低 | `node/tree/tests.rs:288-305`（Node/TextContent/NodeId/LayoutBox 尺寸断言） |
| 6 | 测试/像素基线维护 | 全部 | 高 | 低–中 | 本次运行 `--lib` 过滤掉 3,026 条测试（即 lib 单测规模 ≈3,027）+ 三端 golden（`tests/snapshot.rs`） |

### 6.2 最大迁移风险（单独说明）

**“无声的欠绘制”是本次唯一无法用类型系统兜住的风险类别。** 具体机制：

- 现在的正确性依赖两条隐式约定：(a) `paint_marks` epoch 闭包必须覆盖“所有需要重新生成的祖先”；(b) `order` 必须是完整前序（`rebuild_order_only` 与增量 `order_changed` 两条路径必须同构，见 `paint/pass.rs:166-178,709`）。
- A+ 的 P0-2（两级子树脏位）与 P2（order 区间重建）都会**放宽**这两条约定；放宽后，“少标一个位”“少拼一段 order”都不会编译失败，只会在特定交互序列下产生残影/闪烁。
- 现有门禁的覆盖边界：三端像素 golden（WARP/lavapipe/Metal）+ headless 持久像素 `--pixel-check`（`PersistentPixels`）。这些是本项目最值钱的基础设施，**任何失效类改动必须在同一提交里补一条“反向门禁”**（故意少标一位 → 测试必须红），否则无法证明新机制真的覆盖了旧语义。
- 因此 §4.4 中 P0-2 与 P2 的门禁列写的是“断言/像素门禁”，而不是“单测通过”。

### 6.3 落地纪律（每步独立可回滚）

1. **一个 PR 一项**，顺序：P0-1 → P0-3 → P0-2 → P1-1 → P1-2 →（评估）P2。
2. 每项先加**可观测计数**（复用 `PaintCounters`/`LayoutReport`/`FrameStats` 的形态：`paint_visited`、`bounds_updated`、`encoded_lanes`），再加优化。
3. 基准门槛：`cargo bench -p ui_core --bench perf`（`layout_512`/`frame_incremental_*`/`frame_full_10k`/`scroll_1px_10k`）+ `--bench layout_postpass`；单机连跑、无并行编译（该仓库文档已记录“bench 与编译并行会抬高一个量级”，`.docs/text-input-redesign-design.md:883-885`）。
4. 语义门槛：`cargo test -p ui_core --features test-support`、三端 golden、`ui_kit`/widgets 回归。
5. **禁止**在 P0/P1 里顺手改语义（AGENTS.md §1.5/§1.1：不做过渡层，也不要夹带）。

---

## 7. 证据清单

### 7.1 本仓库源码路径

| 主题 | 位置 |
|---|---|
| `Node` 字段与 336 B 基线 | `crates/ui_core/src/node/tree.rs:181-211`；`crates/ui_core/src/node/tree/tests.rs:19-22,288-305` |
| `NodeTree` 字段（13 稠密侧表 + 4 HashMap + 6 DirtySet） | `crates/ui_core/src/node/tree.rs:428-489`；初始化 `node/tree/arena.rs:25-130` |
| `Arena` / `NodeId`（12 B，窗口 tag，代际退休） | `crates/ui_core/src/node/id.rs:6-67,129-259` |
| taffy 7 个 trait 实现 + id 转换 | `crates/ui_core/src/layout/taffy_tree.rs:17-36,111-274` |
| 增量布局“稳定帧 0 重排” | `crates/ui_core/src/layout/taffy_tree.rs:651-665` |
| 布局缓存入口（`entry().or_default()`） | `crates/ui_core/src/node/tree/layout.rs:198-200` |
| `DirtyFlags` / `DirtySet` / 子树标脏 O(子树) | `crates/ui_core/src/node/dirty.rs:6-77`；`node/tree/dirty.rs:79-101,166-200` |
| 增量绘制闭包剪枝（`paint_marks` epoch） | `crates/ui_core/src/node/tree.rs:937-967`；`paint/pass.rs:526-541` |
| order 重建 O(N) | `crates/ui_core/src/paint/pass.rs:709`；`window/paint.rs:163-186` |
| `Scene`/lane version | `crates/ui_core/src/paint/scene.rs:9-93,131-294` |
| 命中测试（递归 DFS + subtree_bounds 剪枝） | `crates/ui_core/src/layout/hit_test.rs:328-448` |
| a11y 投影（全量 + 增量 + 100 ms 节流） | `crates/ui_core/src/a11y/adapter.rs:116-147,264-330`；`app.rs:73` |
| 虚拟列表（窗口内 mount/unmount） | `crates/ui_core/src/app/virtual_list.rs:14-120`；`interaction/virtual_list.rs` |
| 组件层无 Widget/Element（命令式 mount） | `crates/ui_kit/src/kit/button.rs:39-81` |
| bench 负载与不变量 | `crates/ui_core/benches/perf.rs:25-26,130-154,503-608,610-717`；`benches/layout_postpass.rs:13-16` |
| 既有内存/性能记录 | `.docs/popup-overlay-redesign-design.md:931,989,1580`；`.docs/text-input-redesign-design.md:874-877,883-889`；`.docs/ui-effect-inheritance-refactor-plan.md:99-105,443-478` |

### 7.2 本次本地实测

```
cargo test -p ui_core --features test-support --lib node_and_handle_sizes -- --nocapture
```

输出（节选，完整见 §1.2）：`Node 336 / Option<Node> 336 / TextContent 112 / LayoutBox 32 / NodeKind 16 / Option<TextSlot> 72 / Option<SmolStr> 24 / Option<(u8,Option<DeviceRect>)> 24 / taffy::Cache 408 / Option<LayoutOverride> 20 / Option<LaneId> 12`。
（注：不带 `--features test-support` 时该 crate 的 lib test 目标无法编译——既有测试模块依赖该 feature，与本文改动无关。）

### 7.3 外部一手文档（URL）

**Blink**
- `layout_object.h`（布局树职责、匿名盒、display:none/contents、relayout boundary、bitfield）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/layout/layout_object.h
- `core/paint/README.md`（paint 层职责、PaintLayer 待删、PrePaint 遍历、三类 dirty bit、FragmentData 1:1）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md
- `platform/graphics/paint/README.md`（paint artifact / paint chunk / 4 棵 property tree）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md
- `core/dom/README.md`（composed → flat → layout tree 的由来）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/README.md
- `core/dom/node.h`（`Member<LayoutObject> layout_object_`）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/node.h
- `core/layout/layout_ng.md`（layout 纯函数约束、fragment 缓存、paint/hit-test 遍历 fragment tree）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/layout/layout_ng.md
- `core/layout/physical_fragment.h`（fragment 不可变）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/layout/physical_fragment.h
- `core/css/style-invalidation.md`（节点级 style bits、故意过度失效）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/css/style-invalidation.md
- `core/dom/layout_tree_builder.h`（DOM+style → LayoutObject）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/dom/layout_tree_builder.h

**Flutter**
- 架构总览（三树、Element 持久性、layout DFS、scene）：https://docs.flutter.dev/resources/architectural-overview
- `Widget`（不可变描述）/`canUpdate`（runtimeType+key）：https://main-api.flutter.dev/flutter/widgets/Widget-class.html 、 https://main-api.flutter.dev/flutter/widgets/Widget/canUpdate.html
- `Element`/`updateChild`/`inflateWidget`（reconcile、GlobalKey 搬运）：https://main-api.flutter.dev/flutter/widgets/Element-class.html 、 https://main-api.flutter.dev/flutter/widgets/Element/updateChild.html 、 https://main-api.flutter.dev/flutter/widgets/Element/inflateWidget.html
- `RenderObject`/`markNeedsLayout`（relayout boundary、批处理理由）：https://main-api.flutter.dev/flutter/rendering/RenderObject-class.html 、 https://main-api.flutter.dev/flutter/rendering/RenderObject/markNeedsLayout.html
- `RepaintBoundary`/`Layer`（display list 隔离、Layer 无脏状态、保留资源）：https://main-api.flutter.dev/flutter/widgets/RepaintBoundary-class.html 、 https://main-api.flutter.dev/flutter/rendering/Layer-class.html
- 性能最佳实践（saveLayer/opacity 的绘制代价）：https://docs.flutter.dev/perf/best-practices

**Qt Quick**
- Scene graph（独立结构、sync 唯一交互点、批处理 30→3、渲染线程）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html
- Scene graph renderer（QSGTransformNode、批处理与 GPU 几何保留、item 开销）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html
- `QQuickItem`（单 item 树属性）：https://doc.qt.io/qt-6/qquickitem.html
- `Item`（visual parent、opacity 逐子项、layer.enabled/layer 内存与不可批处理）：https://doc.qt.io/qt-6/qml-qtquick-item.html ；Qt 6.0 存档（“Layer Opacity vs Item Opacity” 原文）：https://doc.qt.io/archives/qt-6.0/qml-qtquick-item.html
- 性能建议（delegate 元素数）：https://doc.qt.io/qt-6/qtquick-performance.html

**Rust / 依赖**
- slotmap（槽位内存公式、迭代空槽、DenseSlotMap 双间接、版本回绕）：https://docs.rs/slotmap/latest/slotmap/
- taffy README（10k 节点布局 2.69–4.80 ms；消费方含 Servo/Bevy/Slint/Zed；网站节点规模 3k–10k）：https://github.com/DioxusLabs/taffy/blob/main/README.md
- taffy 0.15 `Cache` 结构与 `compute_cached_layout`（`CACHE_SIZE = 9`，本轮 408 B 的来源；每节点先 get 后 store）：本地 registry `taffy-0.15.0/src/tree/cache.rs:12`、`taffy-0.15.0/src/compute/mod.rs:330-345`
- hecs（archetype 列、fast traversal 目标）：https://docs.rs/hecs/latest/hecs/
- bevy_ecs archetype（archetype 定义、永不清理的空 archetype）：https://docs.rs/bevy_ecs/latest/bevy_ecs/archetype/index.html

### 7.4 证据缺口（明确标注，不臆断）

1. **没有任何公开的“每节点/每对象字节数”**：Blink（LayoutObject）、Flutter（Element/RenderObject）均无官方数字；本文所有跨框架内存对比都是机制对比，不是字节对比。
2. **Flutter 官方没有“为什么不用单树”的论证**；只有“假设分配廉价”的前提表述（architectural-overview）。
3. **`taffy::Style<SmolStr>` 的实际字节数未实测**（本文用 ≈550–600 B 估算）。建议后续在测试里补一行打印（当前不动代码）。
4. **Blink 的 LayoutNG box-tree ↔ fragment-tree 结构关系**：`layout_ng.md` 中两节正文均为 `TODO(layout-dev)`，官方未文档化；“并行化是 LayoutNG 目标”也未在取到的一手页面中出现。
5. **本仓库 10k 节点真实帧时间**未在本轮重测（§1.4 的数值来自仓库既有文档记录，日期与机型如各行标注）。若需要 A+ 的收益证据，必须按 §6.3 重跑 bench。

---

## 8. 需要与其他子调研合入的未决问题

| # | 问题 | 需要的输入 |
|---|---|---|
| Q1 | `taffy::Style<SmolStr>` 与 `Clip` 的精确尺寸（影响 §1.2 预算表） | 一行 `size_of` 打印（可与 P0-1 同 PR 加进现有尺寸测试） |
| Q2 | 真实应用的节点规模分布（中位/尾部） | `perf-baseline/workload-survey` 的结论 |
| Q3 | 现有 10k 节点的帧时间分解（layout / paint / encode / upload 各占多少） | `perf-baseline/chain-map` 的阶段链 + 一次带计时插桩的 bench |
| Q4 | 继承方案落地时 `mark_subtree_paint` 的实际调用频率与子树规模 | `framework-research`/`style-audit` 的容器前景使用统计 |
| Q5 | 组不透明度 layer 表是否需要跨帧缓存（继承方案 §3.1.9 首版不缓存） | `research-gpu` 的结论 |
| Q6 | 是否接受“每节点预算”替代“`Node` 336 B”作为新的不变量 | 项目所有者裁决（AGENTS.md 精神：不维护过时约束） |
