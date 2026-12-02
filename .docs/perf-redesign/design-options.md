# Kytrix UI 引擎 · 性能最优先重构设计

> 状态：设计文档（**本次不写生产代码、不提交 git**；只读代码 + 复用已完成的基线/调研）
> 工作树：`E:\kytrix\.agents\worktrees\dsh-44be97f5-6b93`，基线提交 `9e74dc0c43ebbad5707e7aa6a50e21a27a792fc5`
> 证据输入：`baseline.md`、`research-{web,declarative,gpu,node-tree,new-libs}.md`、`crates/ui_core/src/**`（只读，行号为当前工作树）。
> 约束（所有者已定，不再讨论）：保留自研引擎并重写内部架构；允许应用层 API 破坏式重写；可改节点树数据布局但需证据决定是否拆树；**60 fps@4K 集显（WARP + Intel Iris 代理）+ 120 fps@1440p 独显**；**多窗口/多屏**；输入延迟 ≤16 ms；UI 首帧 ≤10 ms（口径见 §7-Q1）；内存越低越好；Windows 先做、三端最终对齐；三端原生后端保留；不写注释、无兼容层、过时设计直接删除。

## 0. 读法与证据约定

| 标记 | 含义 |
|---|---|
| 【实测】 | `baseline.md` 在本机（9800X3D / RTX 5080 / Windows 11 / release+lto）实测，或本仓实测的 `size_of`；按其章节引用 |
| 【源码】 | 本仓代码位置（`文件:行`），只读核对 |
| 【调研】 | 五份调研报告的章节结论 |
| 【算术】 | 由已核实常数推算，正文给出算式 |
| 【估算】 | 由尺寸/字段数推算，未经实测（显式标注） |
| 【推断】 | 工程判断，无直接数据；用于排序与取舍 |
| 【设计承诺】 | 本设计对目标常数的承诺值，**不是实测**；由对应阶段门禁证伪（§4.4） |
| 【裁决】 | 由项目所有者决定的事项（§7 给出最终裁决） |
| ⏳P0 | 必须由 P0 度量阶段给出实测/裁决后才能进硬门禁的项 |

四条**方法论**约束，全文遵守：

1. **数字只用基线、实测或算术推出**。凡是「拍脑袋」的目标值，都写成「模型值 = 常数 × 数量」，并给出常数出处；无法标定的（如 WARP 填充率、iGPU 带宽）不写死，改为 P0 先测。
2. **区分「事实」与「推断」**。例如「`paint_node` 对每个被访问节点遍历全部子节点」是【源码】事实；「改成脏列表驱动后 10k 单点 ≤ 4 µs」是【设计承诺】，必须由 P1 门禁证伪。
3. **每个设计决定都要能回答「为什么不是另一个」**。§2 给出 A/B/C 三案；§3 的每个小节末尾给出「不这么做会怎样」的一句话（多为对现状的直接对照）。
4. **硬门禁只允许建立在【实测】或【算术】之上**。凡标 ⏳P0 的常数，其门禁在 P0 完成前写成「相对基线不回归」的形式；P0 完成后回填绝对值（§4.4 每阶段的「回填」列）。**禁止用未定值支撑硬门禁**。

**标定常数与口径（全文唯一一套数）**：帧时间模型与标定常数见 **§2.0**，结构与内存见 **§3.1.7**，GPU 与文本缓存见 **§4.3**，工期与规模见 **§5.3**。任何章节都不得另立口径；同一量的多处引用必须同值。

> 口径提醒：`baseline.md` 的 criterion 数字是**不带 `test-support`** 的构建（`baseline.md` §2 的「生产代码形状」）；probe 数字是**带插桩**的同机测量，两者差 2.7–3.4×。本文所有门禁以 **criterion 为主锚**，probe 只用于分项比例（§4.5 第 8 条）。

# 1. 结论先行

## 1.1 当前 Top 结构性瓶颈（按「能不能修、修了值多少」排序）

> 数值出处：`baseline.md` §2.1（criterion 无插桩）、§2.2、§3.2（插桩分阶段）、§4、§5、§6、§7.1。口径：1280×800、DPR 1.0、release+lto；probe 数字不含 GPU。

| # | 瓶颈 | 证据（数字） | 机制（源码事实） | 为什么微优化救不了 |
|---|---|---|---|---|
| **B1** | **「增量」不是 O(dirty)，是 O(总节点数)** | 单节点色变帧：**19.1 µs@512 / 29.6 µs@1k / 325.1 µs@10k**（criterion；1k→10k 涨 11×，节点 10×）；probe：10.9 / 95.1 / 775.7 µs；**paint walk 占该帧 67–79%**（§7.1：7.3 µs@1k、74.8 µs@10k、~375 µs@50k）；10k→50k 超线性出现点 ≈10k（§4.1） | `paint_node` 每个**被访问**节点都 `for index in 0..child_count` 遍历全部子节点，且循环内每个子节点都 `tree.get(node)` 再取 `children()[index]`（`paint/pass.rs:651-669`）；`rebuild_order_only` 结构帧全树 DFS（`paint/pass.rs:709-729`）；`InstanceEncoder` 无 `changed_lanes()` 时全 lane 扫（`paint/instance.rs:809-845`） | 剪枝闸门（`pass.rs:539-541`）只保证「不重建干净 lane」，但**访问**仍按兄弟数线性展开；`tree.get` 冗余查找是常数因子。要修必须把驱动源从「树遍历」换成「脏列表 + 正向索引」 |
| **B2** | **文本是独立全量管线，15 µs/节点且超线性** | 文本 320 全变 = **1482 µs**（layout_text 634=43%、paint walk 337=23%、compose 112=8%、分配 1.78 MiB）；**1000 = 15.2 ms**；**5000 = 92 ms / 82 MiB 分配**（§4.2）；320 节点整帧 1.83 ms（criterion）；冷整形 32 节点 1.79 ms（≈56 µs/节点，§2.2） | 每次文本变更：`shape_cached` → `set_text_shaped` 新建 measure 闭包（`node/tree/content.rs:182-186`）→ `layout_text` 逐节点 `shaped.rasterize(width,...)` 断行+逐字形光栅+写图集+`Rc::new(ShapedLine)`（`app/text_pass.rs:725-787`）。**宽度级布局无共享**；`ShapeCache` 的 LRU 用 `VecDeque` 线性扫描（`text/cache.rs:87-100`，命中即 O(≤1024)）；每节点独占 `ShapedLine`（`ShapedLine` 80 B + `PositionedGlyph` 48 B/字形，§5.2） | 分配 82 MiB/帧说明是「每节点一份排版对象 + 每字形一份记录」的数据形态问题；只调优断行算法最多 2×，达不到「5k 文本不掉帧」 |
| **B3** | **内存 3.3–3.8 KB/节点 + 只增不减 + 同数据三份副本** | 纯 box 10k = **37.0 MiB**、50k = **159.5 MiB**（§5.1）；纯文本 1k = 7.8 KB/节点、5k = **15.1 KB/节点**（随总量上升）；解析式估计 1.65 KB，实测是 2 倍；13 张侧表 `Vec<Option<T>>` 按 slot 只增不减（`node/tree/arena.rs:287-343`）；`Node` 336 B 硬上限已无余量（`node/tree/tests.rs:20-22,290-291`） | 每节点 ≥3 次堆分配（`Box<Style>` **560 B**【实测】、`Vec<NodeId>`、`Box<PaintSpec>` 192）+ `taffy::Cache` 408 B 放在 `ahash::HashMap`（摊薄 ≈480 B，`node/tree.rs:433`）+ 图元在 `Scene`/`SceneDelta`(`Arc::from(primitives.to_vec())`，`render/delta.rs:288`)/`LaneStore` 三份 | 「Node 336 B」优化的是占比 19–21% 的项（【调研】`research-node-tree.md` §1.2）；真正的三座大山是 taffy cache、Style、图元副本 |
| **B4** | **编码/提交不是增量，且会同步等 GPU** | DPR 1.0↔1.5 @2k = **459 µs**（compose 282=62%、delta_collect 113）；滚动 10k 帧 = 22.6 µs（compose 13.7=61%，是 **O(lane) 段扫描**）；离屏同步提交把 GPU 时间串进帧 CPU：**258 µs–3.8 ms**（WARP 滚动 3.78 ms）；每变更 lane 一次 `Arc::from(to_vec())` 全量拷贝（`render/delta.rs:288`）；每帧至少 3 类 `Mutex`（§1 表「线程与锁边界」） | 编码器按「lane 段」重建 op 序列，DPR 变化整表重置；`Plan` 只决定 present 的 damage，不决定「重放多少」 | 8.33 ms@120fps 的预算里，459 µs 的 DPR 帧不是稳态，但**滚动 22.6 µs 是稳态**，其中 61% 是 O(lane) 扫描 ⇒ 必须让滚动/属性变化不碰 op 表 |
| **B5** | **组不透明度语义错误（逐图元 alpha）+ Canvas 例外** | 同帧内普通图元按祖先链相乘（值语义已对，E13），但**重叠处退化为 `1-(1-a)^n`**；`Primitive::Canvas` 内部**完全不随组淡出**；设计文档自述 **R-23「无隔离组」**（`custom-gui-engine-design.md:3411-3412`） | `Node.paint_opacity: f32` 戳记 + `paint_node` 逐级 `inherited_opacity` 参数 + 14 处 `with_opacity`（`paint/pass.rs:535,544-548`；`node/tree/content.rs:775`）；没有离屏 target、没有 effect 表（`research-gpu.md` §6.1「现在没有 layer 开销，也没有 layer 能力」） | 逐图元 alpha 在数学上不可能等价于组 alpha；Canvas 内容由应用生成颜色，引擎无从乘 alpha ⇒ 必须引入离屏层 |
| **B6** | **失效粒度粗：子树标脏 O(子树)、order 重建 O(N)、脏位只剩 3 位** | 子树标脏 = DFS 收集 + 每节点 1 次 `HashSet` 插入（`node/tree/dirty.rs:79-101`）；改一个容器前景色 = 10k 次哈希插入 + 10k 次 Vec push ≈0.2–0.5 ms（`research-node-tree.md` §4.3）；`DirtyFlags: u8` 已用 5 位（`node/dirty.rs:6-15`），`STYLE` 位加进去只剩 2 位 | 每个阶段一个 `DirtySet = Vec<NodeId> + ahash::HashSet`，没有 self/subtree/descendant 两级位，也没有深度序 | 继承（容器前景/字体）+ 组效果（子树强制访问）会**直接踩**这两条路径；先把失效机制换掉，后做层/继承才不会互相返工 |
| **B7** | **GPU 现在不是瓶颈，但片元取数会成为 4K/集显/WARP 的瓶颈（基线未测过 4K 全覆盖）** | RTX 5080：draw **1–8**、实例 1k–36k、GPU **10–22 µs**——但该数字是**1280×800 / 960 内容描进 4K target**（覆盖 ≈1.02 Mpx，`baseline.md:333-340`），**不是 4K 全覆盖**。WARP 慢 **190–575×**：4–11 ms/帧且与负载**不相关**（1k box 6.2 ms 反而比 10k box 4.1 ms 慢） | `quad.hlsl:44` 每像素读整个 128 B 实例；`common.hlsl:134-161` 每像素再沿 clip 链读最多 **9×48 B**（`KYTRIX_MAX_CLIP_ITEMS = 9`）⇒ **最坏 432 B/像素 clip 读 + 128 B 实例 = 560 B/像素**。4K = 3840×2160 = **8 294 400 px** ⇒ 单次全屏 pass 的实例结构体读 = 128 B × 8.2944 Mpx = **1.06 GB**【算术】；clip 链最坏 560 B/px = **4.64 GB**【算术】。文本每字形一个 128 B 实例（2k 文本 = 36 000 实例 = 4.6 MB/帧） | 硬件 GPU 上「10–22 µs」只证明 1.02 Mpx 的覆盖便宜，**不能外推到 4K 全覆盖**：按 iGPU 级共享内存带宽 ≈68 GB/s【估算】、60 fps、留 50% 余量，每帧 load 预算 ≈0.57 GB ⇒ **≤68 B/px 全屏单 pass**；现状 solid path 128 B/px 超预算 1.9×。⇒ 片元取数必须在**能验证 4K 的阶段**（P3c，§5.2）落地，不能拖到收尾；且 `bytes/px` 必须是**静态可断言的算术量**（§3.5.3），不依赖实测采集 |
| **B8** | **可观测性缺口：没有 release 可见的分段，GPU 时间被丢弃** | `GpuTimer` 离屏路径解析出的 GPU 时间**被直接丢弃**（`render/windows/compositor.rs:381-404`）；CPU 只有 `Section::{Upload,Gpu,Present}`，无 build/layout/shape/paint 分段（设计文档 §2.10 自述）；带 `test-support` 的基准因 `FrameRecord` 捕获**失真 53×**（10k 场景 1223 µs vs 22.6 µs，`baseline.md` §3.3） | 分级埋点缺失 ⇒ 任何优化「改了不知快没快」；门禁若带 `test-support` 则数字无效 | 先做 P0 度量，否则后面每个阶段都不可验收 |
| **B9** | **多窗口/多屏未设计（设计缺口，不是性能瓶颈）** | 现有设计文档把「生产只有一个窗口」当作约束（「门禁不需要多窗口场景」），G1–G8/S1–S4 也没有任何多窗口场景；GPU 预算按「每 4K 窗口」给出却没有多窗口总量/隔离公式 | 现状事实只有一个生产窗口（唯一 `create_window` 在 `crates/kytrix/src/shell/root.rs:47`），但 `NodeTree` 已有 `window: Option<WindowId>` 与 `window_tag`（`node/tree.rs:431,509-522`）、`NodeId` 含 window tag —— 多窗口是**已埋线未设计**；每窗口的 persist/swapchain/实例镜像/层池/图集/输入焦点/帧预算全部按单窗口写死 | 「生产只一个窗口」是**现状**，不是**约束**；所有者的硬约束要求多窗口/多屏覆盖。不设计 ⇒ 图集跨窗口 UV、显存 N×、焦点/输入路由、帧预算与 pacing 全部在实施期返工 |

**一句话**：B1/B2/B3/B6 是「数据形态 + 遍历模型」问题（结构级），B4/B5/B7 是「渲染数据平面 + GPU 预算」问题（能力/通道），B8 是「没有护栏」，B9 是「硬约束场景缺设计」。这五条决定了重构范围必须是**渲染数据平面重构 + 多窗口资源模型**，而不是继续在 `Node` 上加字段。

## 1.2 推荐架构（一句话）与和现状的差异

> **推荐方案 B：保留一棵 Node 树作为唯一真树；把渲染数据外移成「RenderSlot/chunk 平行数组 + 渲染属性链（transform/clip/effect/scroll）+ Effect/Layer 表 + DamageTracker」；失效驱动从「每帧从 root 遍历」改为「脏 chunk 列表」；文本从「每节点一份 ShapedLine」改为「共享排版对象 + run 级字形数据」；组透明度从「逐图元 alpha」改为「层属性快通道 + 按需离屏」；多窗口下每窗口独立 L1/L2/S1 与 GPU 目标，共享设备与图集。**

这就是【调研】`research-declarative.md` §8.2 的「2.5 树」+ `research-node-tree.md` §4.4 的「A+」+ `research-web.md` §7 的「Blink 五个机制」的合流，但**把「渲染侧表」当成一等设计对象**，而不是在旧 `Scene`/`Lane` 上打补丁。

| 维度 | 现状 | 方案 B | 差异性质 |
|---|---|---|---|
| 实体树 | Node 树 = 逻辑+布局+样式+绘制指令+damage+透明度+交互+a11y | Node 树只留**逻辑+布局+交互+a11y+内容**；绘制指令/damage/透明度/chain 外移 | 数据布局（不拆树） |
| 失效驱动 | 每帧从 root 走 paint closure；`O(Σ兄弟)` | `dirty_chunks: Vec<ChunkId>` 直接驱动；paint 不再需要 root 遍历 | 遍历模型 |
| 节点内存 | 336 B `Node` + 480 B taffy cache + Style + 13 侧表 + lane + 图元 ≈3.3–3.8 KB | `NodeHot` ≤88 B（热）+ `NodeCold`（v3：一次 Box，负载 **232–824 B**，分配 248–840 B）+ 稠密 `Vec<taffy::Cache>` + `RenderSlot` 48 B + chunk 内图元 | **≈1.5 KB/节点**（`NodeCold` v3 混合模型 **1.46 KB**，10k **14.2 MiB**，见 §3.1.7） |
| 属性（clip/transform/effect/scroll） | per-lane 内联 `Clip(Push/Pop)` 图元 + `ClipContext` 栈 + `paint_opacity` 参数 | 四张平表 + `Chain` 解析 + 调色板（transform/clip/effect palette） | 新增能力 + 去重复 |
| 文本 | 每节点 `ShapedLine`（含 48 B/字形）；宽度级布局不共享 | 共享 `Arc<ShapedLayout>`（键含 resolved 样式/宽度/ppem）+ 20 B/字形 run 数据 | 数据结构 |
| 组不透明度 | 逐图元乘 alpha；Canvas 例外；无隔离组 | effect 表 + **每个组只在自己的通道施加一次 local α**（快路径 patch 或离屏合成）+ 显式缓存组 | 语义修正 + 快通道 |
| 编码 | 每变更 lane 全量 `Arc::from(to_vec())`；DPR 全量重置 | chunk 内容 `Arc` 共享（零拷贝）；op 表只随结构和内容变化；属性变化只改 palette | 编码增量 |
| 线程 | UI 到「图元」为止；离屏/无 sink 时实例编码在 UI 线程且同步等 fence | UI 只产 `ChunkDelta`；编码/提交恒在合成线程；UI 线程**永不**等 GPU | 线程边界 |
| **窗口** | 单窗口隐含假设；图集/预算按单窗口写 | **每窗口独立 L1/L2/S1 + swapchain/persist/layer 池 + 帧预算**；共享 device/queue 与图集；`W1–W3` 门禁（§3.6.6、§4.2.2） | 资源模型 + 门禁覆盖 |

## 1.3 组不透明度与继承的设计要点

组 α 与计算样式继承是本次重构语义改动最集中的两处，设计结论如下（实现细节与不变量见 §3.3）：

| 要点 | 结论 | 落点 |
|---|---|---|
| 组不透明度必须离屏 | 逐图元 α 在重叠处退化为 `1-(1-a)^n`，数学上不可能等价于组 α；含 `Primitive::Canvas` 的组（颜色由应用生成）也无法逐图元乘 α ⇒ 必须引入离屏层 | §3.3.1、§3.3.4 |
| 每个组只在自己的通道施加一次 local α | `Linear` 组在发射期乘颜色（快路径 patch，无 target）；`Layer` 组在离屏合成 quad 上乘；跨层累计规则由 INV-A 写死 | §3.2.3、§3.3.1、§3.3.3 |
| 单图元/单 op 快路径 | 判据 = op 数 × 全部颜色通道可乘 × 是否显式声明非重叠 × 是否含 Canvas；**允许非重叠多 op 走逐图元 α**，小面积淡入不建层 | §3.3.1、§3.3.2 |
| Canvas 随组淡入淡出 | 含 Canvas 的组**强制**走 `Layer`；在该端 `Capabilities::layer_pass == false` 期间按 §3.3.6 的过渡规则保留现状 α=1 | §3.3.6、§3.5.7 |
| 显式色 vs 继承 foreground 双通道 | `foreground` 只改 paint、不进光栅；文本缓存键**不含任何颜色**（这是文本失效规模的分水岭） | §3.3.7、§3.4.1 |
| computed-value 继承 + 显式复位 | 每字段 `CascadeValue<T>` + `overrides: FieldMask`；求值 = **子树解析 + 逐字段覆盖早停**，不维护消费者索引 | §3.3.7 |
| 可见性/交互语义 | `visible` 可复活、`pointer_events` 可覆盖、`enabled` 不可恢复；`disabled` 单源；`ImageTint` 三态；`interactive` 字段删除 | §3.3.7、§3.7.4 |
| 弹层不跨边界继承 | popup 子树的继承链从 popup 根开始，不继承 anchor 的祖先 | §3.3.7 |
| 继承的类型载体 | `CascadeValue<T>` / `LineHeight` / `TextStylePatch` / `ResolvedTextStyle`；`GlyphRun.color: Option<Color>` | §3.3.7、§3.4.1 |
| 不变量编号 | `INV-D*`（数据，§3.0.1）、`INV-T*`（文本，§3.4.2）、`INV-A*`（组 α 与层空间，§3.3.1/§3.3.4）、`INV-M*`（内存，§3.1.7）、`INV-W*`（多窗口，§3.6.6）、`INV-ALLOC-1…3`（分配，§3.2.7） | §3.0.1 起 |

> 编号约定（全文唯一）：`E1–E18` = 引擎原语门禁场景（§4.2.1）；`G1–G8` = `baseline.md` §9.2 的真实应用场景（§4.2.2）；`S1/TTID/TTFD/S2/S3/S3b/S4` = 首帧与输入延迟门禁（§4.2.2）；`W1/W1b/W2/W2'/W2a/W3/W3'/W4` = 多窗口门禁（§4.2.2）；`A1–A19` 与 `R1–R4` = 组 α 语义矩阵（§4.7.2）。

## 1.4 目标可达性判断（摘要；推导见 §4）

| 目标 | 换算 | 本设计的判断 | 关键前提 |
|---|---|---|---|
| **60fps@4K 集显** | 16.67 ms/帧；GPU 与 CPU 共享内存带宽 | **可达（有前提）**：CPU 稳态增量帧 ≤3 ms、全量/结构帧 ≤4 ms（10k 节点）。GPU 侧按 §3.5.3 的预算模型：4K 全屏单 pass ≤**68 B/px**、总 load ≤**0.57 GB/帧**（**模型参考值，不进硬门禁**，§3.5.3/§4.5 第 9 条）；现状 solid path 128 B/px 需降 16×、clip 链最坏 560 B/px 需降 ≥10×。**`bytes/px` 是静态可断言的算术量（P0 建立 `shader_contract` 断言），GPU 时间才是实测项**；验收硬件与代理口径见 §7-Q5 | §7-Q5、P3c 的 4K 门禁、§3.5.3 |
| **120fps@1440p 独显** | 8.33 ms/帧 | **可达**：RTX 5080 上 1.02 Mpx 覆盖的 GPU 10–22 µs（baseline §6.1）远低于预算，1440p 全覆盖 = 3.69 Mpx，按 ≤68 B/px ⇒ ≤0.25 GB/帧 ≈ 15 GB/s@120 Hz，远低于独显带宽；CPU 全量 10k ≤4 ms、增量 ≤4 µs | 编码/提交移出 UI 线程（P5） |
| **输入延迟 ≤16 ms** | 注入事件 → 该帧 present 完成（真实 swapchain / waitable 时间戳） | **Q11=A**：**60 Hz：p95 ≤16.7 ms（1 vsync）、p99 ≤33 ms（2 vsync）；120 Hz：p95 ≤8.3 ms；p50 只观测、不作硬门禁**。可达前提 = **S3b（输入帧提交 `T` ≤0.8 ms p95 @60 Hz / ≤0.4 ms @120 Hz）**，与 S3 并列、S3 不得单独通过。相位模型（§3.6.4）：`p = T/T_v`、`p95 = T + 0.95/(1−p)·(T_v−T)`、`p99 = T + 0.99/(1−p)·(T_v−T)`；`T=0.8 ms` ⇒ **p95 = 16.63 ms、p99 = 33.0 ms**（`T ≤0.86 ms` 时 p95 仍 ≤16.7）；**p50 的物理中位数 = `T_v/2 + T` ≈9.1 ms ⇒ 只观测**。措施 = 输入帧绕过 pacing + late-latch + waitable swapchain + UI 不等 GPU | §3.6.4、§4.2.2 S3/S3b、§7-Q11 |
| **UI 首帧 ≤10 ms** | mount → 首帧 **CPU 提交**（warm engine） | **Q1-①**：口径 = 不含设备创建/字体初始化/vsync 等待。模型 2k **≈2.2 ms（4.5× 余量）**；10k **≈10.1 ms（1× 余量，不作门禁）**。另外两层由 **TTID ≤150 ms p95**（冷启动→首帧显示，含设备/字体初始化）与 **TTFD ≤250 ms p95**（冷启动→内容完整）承担（§4.2.2、§7-Q1） | §7-Q1、§4.2.2 S1/TTID/TTFD、附录 A.4 |
| **多窗口/多屏** | **2 窗口硬承诺 + 3–4 窗口尽力** | **可达（有预算前提）**：每窗口独立 L1/L2/S1 与目标；GPU = Σ 每窗口独占（固定 + 池）+ App 共享图集（§4.3.2 公式）；W1 = 4K + 1440p 双窗口（一窗动画）单窗口 CPU ≤3 ms、合计 GPU ≤8 ms；**W1b = 4 窗口 UI 线程合计 p50 ≤8 ms / p95 ≤12 ms**；W2 = 第二窗口创建→首帧（两个口径，§4.2.2）；W3 = 焦点在 A、B 滚动时 A 的输入延迟不回归 | §3.6.6、§4.2.2、Q10/Q16 |
| **内存越低越好** | 每节点 + 总量 + GPU | **可达（数字按实测重算，MiB 口径修正）**：模型 **1.46 KB/节点**（混合，`NodeCold` v3），10k = **14.2 MiB**（现 37.0，−62%），50k = **71.1 MiB**（现 159.5）；`f=1.30` 端点 1.69 KB / 16.5 / 82.6 MiB（仍在门禁内）；文本节点 ≤2.2 KB 且与总数无关；**分配次数 ≤1.5×节点数**（设计达成 1.0–1.2，§3.1.2）；GPU 每 4K 窗口（**Q3=A**）：固定 **≈109.4 MB**（swapchain 2×33.18 + persist 33.18 + 镜像/上传 9.84）+ 池 **≤212 MB**（= 层 64 + 缓存组 32 + 图集摊派 84 + 扩容预留 32）⇒ **单窗口上限 ≈321.4 MB、典型 ≈209.4 MB**（§4.3.2 逐项算式） | §7-Q2/Q3、§4.3 |

**本设计的「不做」清单**（与 `research-gpu.md` §0.4、`research-web.md` §5.6 一致）：全屏 tiling/checkerboarding、GPU-driven（indirect/compute culling）、遮挡剔除、MSAA、真 bindless、启发式 raster cache、自动 layerization 启发式、Widget/Element 三树、ECS、独立布局树、wgpu/Skia/Vello 替换主链路。**另外不做**：Euler 序侧表与消费者索引（§3.3.7）、层 target ping-pong（除非某端实测必须，§3.3.4）、`Rc` 跨线程（§3.6.1）、`LayoutKeyCompact` 压缩（§3.4.1）。**注意**：合成器侧滚动**不在「不做」清单**——它是 Q14=B 的 **P6b ③（必做）**，见 §3.6.7/§5.2 P6b。

---

# 2. 候选方案 A/B/C 对比

## 2.0 评估方法与标定常数（所有方案共用同一把尺子）

三个方案用同一个代价模型比较。模型只由基线实测值标定，**不引入新常数**：

```
T_frame = T_fixed                                         // 帧脚手架：定时器/needs_frame/publish/锁/提交
        + T_style(dirty_bind)                             // 样式求值 + patch 应用
        + T_text(dirty_text)                              // 整形 + 断行 + 光栅 + 行对象
        + T_layout(dirty_layout)                          // taffy
        + T_paint(changed_chunks)                         // 图元发射
        + T_delta(changed_chunks)                         // delta 构建
        + T_encode(changed_ops, changed_instances)        // 实例编码
        + T_damage + T_submit
```

| 标定常数 | 基线值 | 出处 / 算式 | 说明 |
|---|---|---|---|
| `c_walk_child` | **7.4 ns / 每个被遍历的子节点** | 74.8 µs ÷ 10 000（10k 扁平树根节点 1 万个子节点）；1k：7.3 µs ÷ 1000；50k：375 µs ÷ 50 000 —— 三档一致 | paint walk 的「看一个子节点」成本 = `tree.get` + 递归调用 + `paint_marked` 检查（`paint/pass.rs:651-669`） |
| `c_full_node` | **151 ns/节点**（criterion）/ **198 ns/节点**（probe） | `frame_full_10k` = 1.510 ms；probe 全重绘 10 003 = 1 983.7 µs（§4.1） | 全量重绘含 walk + 发射 + delta + order，**不含实例编码**（bench 无 renderer，`compose_inline` 早退） |
| `c_dirty_node` | **0.96–1.12 µs/脏节点**（边际） | 10k 节点同绑一信号：100 脏 = 188 µs、1 000 = 1 117 µs、10 000 = 9 594 µs（§4.4） | 含样式求值 + lane 重建 + 编码 + delta 拷贝；1% 脏的 188 µs 中约 90 µs 是固定底噪（walk 7.5 µs + 其他） |
| `c_style_bound` | **0.47 µs/脏绑定节点** | 表格 1600 单元格全变：`focus+styles2` = 750 µs ÷ 1600（§3.2） | 含 `content.style.clone()`、`TextContent::cloned()`、`mark_subtree_a11y` 的 `Vec` 分配 |
| `c_text_node` | **4.6 µs@320 / 15.2 µs@1k / 18.4 µs@5k** | §3.2、§4.2 | 超线性来自分配压力（1k = 10.9 MiB/帧、5k = 82.4 MiB/帧） |
| `c_text_layout` | **2.0 µs/节点** | 文本 320 全变：layout_text 634 µs ÷ 320（§3.2） | 断行 + 逐字形光栅 + 图集写 + `Rc::new(ShapedLine)` |
| `c_text_shape_hot` | **0.68 µs/节点** | `text_pass_320_parley` 218 µs ÷ 320（§2.1） | 热态、无宽度布局；**第 4 前提：命中路径须压到 ≤0.4 µs**（§3.4.7） |
| `c_layout_node` | **128–160 ns/节点** | resize 2k = 256 µs（128 ns）；全量 10k = 1.6 ms（160 ns）（§3.2、§4.1） | taffy 全量（cache 失效路径） |
| `c_compose_lane` | **1.37 ns/lane**（O(lane) 扫描） | 滚动 10k：compose 13.7 µs（§3.2） | 无 `changed_lanes` 快路径时的段扫描 |
| `c_encode_lane` | **141 ns/lane** | DPR 2k：compose 282 µs ÷ 2000（§3.2） | 全量重编码（含 op 重建 + 128 B 实例写） |
| `c_delta_lane` | **≈50–100 ns/变更 lane** | 单点帧 delta 0.4 µs；DPR 2k delta 113 µs ÷ 2000 = 56 ns（§3.2） | 含 `Arc::from(to_vec())` 一次分配 + 拷贝 |
| `r_arc_copy` | **图元 80 B × 每变更 lane** | `render/delta.rs:288`；三份副本见 §5.2 | chunk 化后应为 0 |
| `c_draw` | **1–8（全帧）** | RTX：1k/10k box = 8；2k 文本 = 6；滚动 = 1（§6.1） | draw 上界 = `P×(⌈lanes/64⌉+Σ⌈idx/12288⌉)`，`P ≤ 4`（`research-gpu.md` §2.3） |
| `c_gpu_cover` | **10–22 µs @1.02 Mpx 覆盖**（RTX）／**3.6–10.8 ms**（WARP，与负载不相关） | §6.1；`baseline.md:333-340` 的场景是 **1280×800 / 960 内容描进 4K target** | **不是「4K 全覆盖」的数字，不能外推**（§3.5.3） |

**三组标定常数（GPU/分配/尺寸），其中前两组由 P0 实测回填**：

| 常数 | 当前值 | 出处 | 用途 |
|---|---|---|---|
| `bytes_per_px`（片元 load 字节/像素，按 PSO 变体） | solid **128**（现状）→ 目标 **≤8**；rounded ≤24；shadow ≤40；clip **≤56**（= 预合成 1 条 `ClipItem` 48 B + 8 B 余量） | 【源码】`quad.hlsl:44`、`common.hlsl:134-161`；目标值是【算术】目标（§3.5.3）。**这是静态量**：由「每像素 storage load 指令数 × 结构体大小」手算，P0 写成 `shader_contract` 单测断言，**不由 `gpu_gate` 实测** | 4K 填充预算的唯一可比较单位；**组合规则见 §3.5.3（Σ 启用通道）** |
| `ALU/px`（阴影/圆角/裁剪） | shadow ≈60–80 ALU/px（【算术】`research-gpu.md` §2.6） | 【算术】 | 与 `bytes_per_px` 一起组成 4K 门禁；P0 用 sweep 实测每档时间 |
| `gpu_bw_effective`（有效带宽） | iGPU 级共享内存 **≈68 GB/s**【估算】；dGPU（RTX 5080）≈960 GB/s【调研】 | 【估算】 | 把「4K 像素 × bytes/px × 60 Hz」换算成带宽占用；P0 用 sweep 实测（⏳P0） |
| 分配器开销 | malloc 取整 + 碎片：**×1.10–1.30**（现状解析式 1.65 KB vs 实测 3.79 KB = 2.3×，说明至少 +10–15%） | 【实测】`baseline.md` §5.1；【估算】校准因子 | 内存预算必须乘这个因子 |
| `taffy::Cache` / `Style` / `NodeCold` 形状 | **408 / 552(taffy)·560(engine) / 128** | 【实测】 | 内存模型（§2.2.3） |
| `LayoutInput` / `LayoutOutput` | **56 / 88** | 【实测】 | taffy 调用开销 |

> **口径**：以上 CPU 常数是 1280×800、DPR 1.0 的数字。4K/1440p 主要影响 GPU 与 persist 显存，不影响 CPU 侧常数（场景像素不变），但**多窗口会放大 GPU 与内存的绝对量**（§4.3.2）。


## 2.1 方案 A：增量演进（修失效/缓存/文本，不动数据模型）

### 2.1.1 范围

保留 `Node`（336 B）+ `Scene.lanes`/`order` + `LaneStore`/`InstanceEncoder` 全部形态，只做六件事：

1. **paint walk 从「遍历子节点」改为「脏列表驱动」**：`mark_paint` 时把节点 push 进 per-epoch 的 `dirty_paint_list`，`paint_node` 不再 `for 0..child_count`，改为遍历脏列表；`paint_state` 需要的祖先上下文（clip/total/opacity）改为在**标脏时**记录（或沿父链一次性上溯）。
2. **order 增量**：`order.insert/remove` 区间 splice + `lane_index` 反查表。
3. **文本**：`ShapeCache` 改为 O(1) LRU；新增「宽度级布局缓存」（键含宽度）共享 `Rc<ShapedLine>`；把光栅从 `layout_text` 拆出来（先布局后光栅，跨帧补齐）。
4. **delta 零拷贝**：`Lane` 持 `Arc<[Primitive]>`，delta 只传 `Arc` 克隆。
5. **统计/观测**：分段耗时、GPU 时间接回、内存账单（**编译期 feature `perf-probe`**，见 Q7=C）。
6. **语义不变**：组 α 保持逐图元（继续登记 R-22/R-23），继承不做。

### 2.1.2 帧时间模型（用 §2.0 常数校准）

| 场景 | 现状 | A 的模型 | 推导 |
|---|---|---|---|
| 10k 单点色变 | 325 µs（criterion）/ 95 µs（probe） | **60–90 µs（保守）/ 12–20 µs（乐观）** | 去掉 `c_walk_child×N`（75 µs）后，剩 probe 的 20 µs；其中 `stats_build` 4.7 µs（test-support 才有，生产为 0）、compose 1.3–5 µs、delta 拷贝、样式 0.4 µs。若同时修 delta 拷贝与 compose，乐观值 12–20 µs |
| 10k 全量重绘 | 1.51 ms（criterion） | **1.4–1.5 ms** | `c_full_node` 不变；order splice 只省结构帧的 DFS（10k ≈0.2–0.3 ms，非全量帧） |
| 文本 1k 全变 | 15.2 ms | **5–7 ms** | layout_text 从 2.0 → ~1.2 µs/节点（共享布局命中）；paint walk 337/320 降到 ~0；构造 `ShapedLine` 与字形记录仍是每节点一份、每字形 48 B；分配从 10.9 MiB 降到 ~4 MiB ⇒ 只能拿到一半收益 |
| 文本 5k 全变 | 92 ms | **30–40 ms** | 同上；`ShapedLine`/`PositionedGlyph` 的每节点成本未消 |
| 弹层 FadeScale（441 节点） | 45.1 µs | **40–45 µs** | 每帧 `mark_paint(content)` → 441 条 lane 重建；无层属性通道 |
| 滚动 10k 行 1 px | 22.6 µs | **10–15 µs** | `compose` 的 O(lane) 扫描改成「按 op 扫 scroll 槽」可省一半；但 lane 仍每节点一条、op 仍 157 个，扫描下界 ≈ op 数 |
| 结构帧（虚拟列表挂 20 行） | 8.7 µs（10k 行） | 8.7 µs | 已由虚拟化兜住 |
| 首帧 10k 节点 | ≈11.5 ms（模型，mount 4.28） | ≈11.5 ms | 建树 4.28 ms（428 ns/节点，§2.1）是硬成本；A 不动 `NodeBuilder`/arena |

### 2.1.3 内存模型

| 项 | 现状 | A | 说明 |
|---|---|---|---|
| 每节点 | **3.3–3.8 KB** | **2.6–3.2 KB（−15%）** | 只能省「图元第二份拷贝」（约 0.2–0.3 KB@10k）+ 部分侧表收缩；`Box<Style>`、`taffy::Cache` 在 HashMap（480 B）、13 张稠密侧表（245 B）、`Node` 336 B 全保留 |
| 10k 节点 | 37.0 MiB | **26–32 MiB** | |
| 50k 节点 | 159.5 MiB | **115–135 MiB** | |
| 文本节点 | 7.8→15.1 KB | 6–12 KB | `ShapedLine` 共享能省一部分，但每节点仍有 `Rc<ShapedLine>` 与 `TextSlot` 72 B |

### 2.1.4 复杂度、迁移成本、风险

- **复杂度**：低。改的是「同一数据结构下的算法」，不动 `Node`/`Scene`/`payload`/三端契约。
- **迁移成本**：`ui_core` 约 3–5k 行（`paint/pass.rs` 的 walk 重写 + `text_pass.rs` + `delta.rs` + `scene.rs`）。应用层零改动（`ui_kit` 不动）。预计 3–5 周。
- **风险**：
  - 「脏列表驱动」需要把祖先上下文在标脏时快照，等价于在 `Node` 上再加字段（336 B 已无余量）⇒ 只能侧表化，**又回到数据布局问题**；
  - 组 α/Canvas、DPR、内存、首帧四个目标都拿不到；
  - 做完 A 之后，B 的 chunk/属性链/effect 表仍要重做一遍 paint/delta/encode —— **二次返工**，违反 AGENTS §1.5。
- **成熟方案对应**：`research-web.md` §7 第 1/5 条（paint chunk 失效边界 + damage 收口）的**最弱形态**；`research-node-tree.md` §4.4 的 P0-2/P2 两项。

### 2.1.5 A 能达标吗

| 目标 | A | 判定 |
|---|---|---|
| 60fps@4K（CPU 侧） | 增量帧 12–20 µs、全量 1.5 ms，CPU 够 | ✅ CPU 达标 |
| 文本密集页 | 5k 文本 30–40 ms | ❌ 不达标 |
| 组不透明度/Canvas | 不可能（无离屏） | ❌ 不达标 |
| 内存 | 26–32 MiB@10k | ⚠️ 未达「越低越好」的目标区间 |
| 首帧 10ms | 10k ≈11.5 ms（略超），2k ≈3–4 ms | ⚠️ 2k 达标、10k 略超（B 的 10k ≈10.1 ms 也只有 1× 余量） |
| 未来扩展（层、继承、缓存组） | 每次都要再改一遍 paint/delta | ❌ 架构不可持续 |

**结论：A 是 B 的 P1+P2 子集，作为里程碑可独立验收，但单独不能满足目标，故不作为最终方案。**

## 2.2 方案 B：渲染数据平面重构（推荐）

### 2.2.1 范围（与 A 的差别就是「数据模型」）

1. **节点存储**：`NodeHot`（≤88 B，稠密）+ `NodeCold`（一次 `Box`，≈320 B）+ 稠密 `Vec<taffy::Cache>` + children arena（段头存 capacity）+ 侧表稀疏化。
2. **渲染数据**：`RenderSlot`（48 B，按 slot 平行）+ **chunk 表**（`Arc<[Primitive]>` + batch key + 可变性组 + **代际 id**）+ **属性链**（transform/clip/effect/scroll 四张平表 + `Chain` + palette）+ 稳定 order（splice + 锚点算法）。
3. **失效驱动**：`dirty_chunks: Vec<ChunkId>`；paint 不再从 root 遍历；结构变化走「结构脏 + 显式 DFS（受影响子树）」。
4. **组效果**：`EffectNode` 表（**`alpha_local`，永不存累乘**）+ 通道判定（`Linear`/`Layer`）+ 离屏层 + **层属性快通道** + 显式缓存组。
5. **继承**：`ComputedStyle` 侧表 + resolve pass + **逐字段覆盖早停的子树解析**（不使用消费者索引/Euler 区间）。
6. **文本**：两级共享缓存（`Arc<ShapedText>` → 宽度级 `Arc<ShapedLayout>`）+ run 级字形数据（20 B/字形，`Arc` 跨线程）+ 多页图集（**含 atlas 世代**）+ 光栅/整形/布局分离 + 预建字体系统。
7. **编码/合成**：UI 只产 `ChunkDelta`；编码/提交在合成线程；per-rect 实例区间；damage scissor；partial present；层 target 池。
8. **GPU**：片元取数最小化（插值器 + clip palette）、run 级文本 pipeline、多页字形图集；**4K 填充预算模型 + 分两阶段验收**（§3.5.3、§5.2 P3c/P5）。
9. **多窗口/多屏**：每窗口独立 L1/L2/S1 + swapchain/persist/layer 池 + 帧预算/pacing/DPR；共享 device/queue 与图集；W1–W3 门禁（§3.6.6、§4.2.2）。

### 2.2.2 帧时间模型

用 §2.0 常数，B 的每项取「目标常数」（标【设计承诺】，由 P1–P4 门禁逐项证伪）：

| 目标常数 | 基线 | B 目标 | 依据 |
|---|---|---|---|
| `c_walk_child` | 7.4 ns | **0**（不遍历） | 脏 chunk 列表直接驱动（§3.2.6） |
| `c_emit_box` | 151–198 ns | **120–150 ns** | 图元发射本身；chunk 复用后全帧只发射脏的 |
| `c_style_bound` | 470 ns | **150–250 ns** | 去掉 `style.clone()`/`TextContent::cloned()`/`Vec` 分配（改 `Arc` 共享 + 复用 scratch） |
| `c_text_node` | 15.2 µs@1k | **1.6–2.0 µs**（P2a 后） | 共享布局命中 + run 级数据 + 无每节点 `ShapedLine`（§3.4.7） |
| `c_text_layout` | 2.0 µs | **0.8–1.0 µs** | 布局与光栅分离 + 共享（同一文本/宽度只做一次） |
| `c_layout_node` | 128–160 ns | **120–150 ns** | 稠密 `Vec<taffy::Cache>` 去掉每节点哈希（`research-node-tree.md` §3.4：10k 全量 −0.2~−0.4 ms【估算】） |
| `c_compose_lane` | 1.37 ns | **0** | op 表只在结构/内容变化时重建；属性变化只改 palette（§3.3.2） |
| `c_encode_lane` | 141 ns | **60–100 ns** | 段复用 + 无 `Arc` 拷贝 + 128 B 写（文本 run 化后进一步到 ~20 B/字形） |
| `c_delta_lane` | 56–100 ns | **20–30 ns** | delta 只传 `(chunk_id, version, Arc)` |
| `r_arc_copy` | 80 B/lane | **0** | chunk 内容共享（§3.3.2） |

**场景模型**（门禁用；推导见脚注）：

| 场景（门禁用） | 现状 | B 模型（p50） | 倍数 | 算式与说明 |
|---|---|---|---|---|
| 10k 单点色变 | 325 µs / 95 µs | **3–4 µs** | ~90× / ~25× | `fixed 1.0` + `style 0.2` + `emit 0.13` + `delta 0.03` + `encode 0.08` + `damage 0.02` ≈ 1.5；取 3–4 µs 覆盖 p50 波动 |
| 单节点文本更新（10k 树） | 未单测；1k 全变 15.2 ms 为上界 | **5–7 µs** | — | 盒子路径 1.5 + 文本 1.7 + 字形 run 编码 0.3 ≈ 3.5；取 5–7 |
| 10k 全量重绘（resize/DPR 外） | 1.51 ms | **1.1–1.5 ms** | 1.0–1.3× | `c_emit 0.13×10k` = 1.3 ms + delta 0.2 + order 0.05；layout 另计 |
| resize 2k（布局 84%） | 304 µs | **260–300 µs** | 1.0× | layout 256 µs 是硬项；paint 从 40 → ~10 µs。**门禁写 ≤280 µs（−8%）**，不写 0.3 ms |
| resize 10k | ≈2 ms | **1.7–2.0 ms** | 1.0× | layout 1.6 ms 主导 |
| DPR 1.0↔1.5 @2k（无文本） | 459 µs | **180–260 µs** | ~2× | compose 282 → 100（只重编 UV 相关 op + palette）；delta 113 → 30；paint 36 不变。**E4a** |
| DPR + 500 文本节点（**E4b**） | 未测 | **≤5–10 ms，且 5 帧内文本完整度 ≥90%** | — | 500 文本 × 18 字形 = **9 000** 字形重光栅（`dpi_epoch` 换代；见 §3.4.5 的 DPR 光栅档）+ 重编码；单独门禁，不与 E4a 混 |
| 文本 320 全变 | 1.48 ms | **≤1.0 ms** | 1.5× | 320 × 1.85 µs ≈ 0.59 + 固定 0.15 = 0.74；留 35% 余量取 1.0 |
| 文本 1k 全变（重复文本） | 15.2 ms | **2.0–2.5 ms** | ~6–7× | 1k × 2.0–2.5 µs（§3.4.7） |
| 文本 1k 全变（**唯一文本 E8a**） | 15.2 ms | **≤3.5 ms** | 4.3× | shape 0.4 + layout 1.0 + glyph 0.2 + run 0.1 + emit 0.1 + encode 0.2 = 2.0 µs/节点 ⇒ 2.0 ms + 固定；0% 命中场景按 3.5 µs/节点给 3.5 ms |
| 文本 5k 全变（虚拟化前的压力值） | 92 ms | **10–12 ms** | ~8× | 5k × 2.0 + 分配摊薄；**不作门禁**，只做压力参考 |
| 表格 200×8（1600 单元全变） | 2.94 ms | **≤1.7 ms** | 1.7× | style 1600×0.2=0.32 + text 1600×0.4（数字快路径）+ layout 0.36 + paint 0.2 + 编码 0.15 = 1.67；门禁按分解取 1.7 |
| 弹层 FadeScale（441 节点，alpha+scale 动画） | 45.1 µs | **3–6 µs** | ~10× | 层属性 patch：`set_effect_alpha` + `set_transform` + damage 合并 + present ≈ 3–6 µs；**不重编子树、不重编码实例** |
| Dialog+scrim（462 节点） | 4.2 µs（动画外）/ p95 90 µs | **2–4 µs / p95 ≤10 µs** | p95 ~9× | 同上；动画帧不再展开 462 条 lane |
| 滚动 10k 行 1 px | 22.6 µs | **3–5 µs**（P3d 后） | ~5× | scroll 槽更新 O(1) + op 表不重建 + damage 视口并集 + 无实例写；**P1 阶段只要求 ≤10 µs**（无 chunk 前的增量） |
| 变高虚拟列表滚动（10k 行） | 8.7 µs | **8–12 µs** | 1.0× | 已由虚拟化兜住；B 允许略升（挂载行要建 cold/chunk），且**含 order splice + delta 的 order 增量** |
| 组不透明度（10k 节点容器 α 0→1） | 9.6 ms（全脏路径） | **首帧 ≈1.3 ms（组结构变化，一次性）+ 之后 ≤5 µs/帧（alpha-only）+ 终帧 ≈1.3 ms（α 到 1 拆层）** | 首帧 ~7×，中间帧 ~2000× | 组结构变化强制访问子树一次（首次 10k × 130 ns）；之后 alpha-only 只改 palette；**终帧**在动画结束 + 8 帧空闲后拆层。**首/终帧的 chunk 发射只重建 header、payload `Arc` 复用（0 新分配）**，见 §4.2.1 E13 |
| 容器 foreground 变化（10k 子树，只有 800 个文本/图标消费） | 旧计划估算 0.2–0.5 ms 标脏 + 全量重绘 | **≤0.6 ms** | ~16×（相对 9.6 ms 全量） | 子树解析 10k × 4 ns ≈ 0.04 ms（无哈希/无分配）+ 800 消费者 × 0.47 µs ≈ 0.38 ms；门禁 0.6 ms。**阶段归属 P4a** |
| 首帧 2k 节点 | 模型 3–4 ms | **≈2.2 ms** | 1.5× | mount 2k×320 ns = 0.64 + resolve 0.2 + text 200×1.7 = 0.34 + layout 0.3 + paint 0.26 + 编码 0.16 + 提交 0.3 |
| 首帧 10k 节点 | 模型 ≈11.5 ms | **≈10.1 ms** | 1.14× | mount 3.2 + resolve 1.0 + text 1.7 + layout 1.6 + paint 1.3 + 编码 0.8 + 提交 0.5；**10k 不作首帧门禁**（余量 1×） |

**模型可信度声明**：上表 B 列是「按目标常数乘数量」的**设计承诺**，不是实测；P0 必须先测出每个常数，P1–P4 逐项用门禁证伪（§4.4）。最不确定的三项是 `c_text_node`、`c_emit_box`、`mount 320 ns`（`428 − 60~100 ≈ 328 ns`，靠 `NodeCold` 合并分配 + children arena 达成）。

### 2.2.3 内存模型（按实测常数重算）

**量出来的结构尺寸**：

| 类型 | 字节 | 说明 |
|---|---|---|
| `taffy::Cache` | **408** | taffy 0.15 固定结构，无法再小 |
| `taffy::Style<SmolStr>` / 引擎 `Style` | **552 / 560** | 【实测】（两次量测一致） |
| `NodeCold` 字段形状 | **128** | 12 个字段（`kind` 16 + 8 个指针 48–64 + `paint` 8 + …） |
| `NodeCold` v3（kind 并集载荷 + `NodeAux`） | **负载 232–824 / 分配 248–840** | `TextContent`/`TextSlot`/`Style` 全部内联进 cold 的 kind 并集，9 个 `Option<Box>` 合并成 1 个 `NodeAux` ⇒ **每节点恰 1 次分配**（纯容器 0 次） |
| `ComputedStyle` | **≈76** | 消费者才分配 `Box`（+16 头） |
| `NodeHot` 字段账 | **84**（实测；预算按 88 计） | 见 §3.1.1 |
| `RenderSlot` | **48** | 见 §3.2.1 |
| `Chunk` 头 | **104** | 见 §3.2.2 |
| `Primitive` / `GpuPrimitive` / `ShapedLine` / `PositionedGlyph` | **80 / 128 / 80 / 48** | 有断言 |

**每节点模型（含分配器开销 ×1.12）**：

| 项 | 字节 | 说明 |
|---|---|---|
| `NodeHot`（稠密） | **88** | §3.1.1 字段账（实测 84，预算按 88 留 4 B 余量） |
| slot generation | 4 | `Vec<u32>`，与 hot 平行 |
| children edge + 段头 | **4 + ≈2** | 4 B/边；段头 4 B/父段（有子节点才付），10k 节点 ≈0.4 个段 ⇒ 摊薄 ≈2 |
| `taffy::Cache`（稠密） | **408** | 只去掉 HashMap 的 key/控制字节（≈72） |
| `NodeCold`（一次 Box，kind 并集载荷） | **248 / 280 / 808 / 840** | 纯容器不分配（0）；default-style paint **248**、纯文本载荷 **280**、own-style paint **808**、文本+own-style **840**；**`Style` 已内联，无第二次分配** |
| `RenderSlot`（稠密） | **48** | 全量稠密（无绘制的节点也占） |
| chunk 头 + payload（1 图元） | **104 + 96** | `Chunk` 头 + `Arc<[Primitive]>`（80 + Arc 头 16） |
| order 条目 | **8** | `Vec<ChunkId>` |
| `computed`（稀疏） | 8 + 92 | 空槽 8 B（`Option<Box<..>>`）；消费者 +92（76 + 16 头） |
| `subtree_bounds`（稠密） | 16 | 命中剪枝与删除 damage 必需（§3.1.4，**不删除**） |
| `Style`（仅自有样式节点） | **0**（内联） | **内联进 `NodeCold` 的 `*Owned` 变体**，不单独分配 576 B；共享默认样式仍零成本 |
| a11y/geometry/deps 等稀疏项 | ≈8 | 摊薄 |

| 原型 | 组成 | 每节点 | 10k 总量（`bytes/1_048_576`） |
|---|---|---|---|
| 纯布局容器（默认样式、无 cold） | 88+4+6+408+48+8+16+1+8 = 587 ×1.12 | **≈657 B** | **6.27 MiB** |
| 有 paint 的叶子（默认布局样式） | 上 + cold 248 + chunk 头 104 + payload 96 + **8**（order）= 1043 ×1.12 | **≈1.17 KB** | **11.1 MiB** |
| 有 paint 的叶子（自有布局样式，常见） | 上 + cold **808**（`Style` 已内联）= 1603 ×1.12 | **≈1.79 KB** | **17.1 MiB** |
| 文本节点（自有样式，20 字形） | 上 + cold **840**（文本载荷 232 + `Style`；**无 `PaintSpec`**）= 1635 ×1.12 | **≈1.83 KB**（且**不随总数上升**） | **17.5 MiB** |
| **混合页面（30% 文本、50% 默认样式、20% 自有样式）** | 加权（0.3×1831 + 0.5×1168 + 0.2×1795）= **1492 B/节点** | **≈1.46 KB** | **14.2 MiB** |
| 50k 混合页面 | 同上 | ≈1.46 KB | **71.1 MiB** |

> **三个易漏项**：`NodeCold` 实测 128、`computed` 76 B、分配器开销 1.12× —— 三项必须同时计入；漏项会得到 1.4–1.6 KB/节点的偏低值。计入后混合页面 = **1.46 KB/节点**、10k = **14.2 MiB**、50k = **71.1 MiB**（相对现状 −62% / −55%）。
> **口径**：① `NodeCold` **v3**（§3.1.2）：9 个可选字段合并成一次 `NodeAux` 分配、`TextContent`/`TextSlot`/`Style` **内联进 kind 并集** ⇒ **每节点恰 1 次分配**（纯容器 0 次），建树期加权 **1.0–1.2 次/节点 ≤ `INV-M6` 的 1.5×**（`INV-M6` 不放宽）；② 混合 **1.46 KB/节点、10k 14.2 MiB、50k 71.1 MiB**（`bytes/1_048_576`）；③ `INV-M*` 一律用 **Q2 裁决的绝对值**（1.8 KB / 17 MiB / 85 MiB / 1.5×），`f` 只在 P0 回填后作**校核**，两个端点（`f=1.12 / 1.30`）写在 §3.1.7，**不参与门禁判定**。
> 文本缓存（shape/layout/glyph）**不计入每节点**，它是全局池，上限 **32 MiB**（§3.4.1 / §4.3.1 统一口径）。

### 2.2.4 复杂度、迁移成本、风险

- **复杂度**：中–高。新增 9 张平表/索引（RenderSlot、chunk、Chain、Transform/Clip/Effect/Scroll、dirty chunk、order、子依赖），重写 `paint`（发射）、`delta`、`encode`（op 表）、`text_pass`（共享布局）、`NodeTree`（存储）；三端新增 layer pass、run 级文本 pipeline、片元取景变体；多窗口资源模型。
- **迁移成本**（【估算】，按 baseline 的代码规模与 `NodeId` 引用面；引用点数为实测计数）：
  - `ui_core` 内部：约 **24–36k 行**改动（`paint/pass.rs` 260 KB、`paint/instance.rs` 169 KB、`node/tree/**`、`app/text_pass.rs` 63 KB、`render/delta.rs` 52 KB、`text_edit.rs` ≈6.9k 行、`a11y/**`、`focus/**`、`popup/**`、三端 compositor）；
  - `ui_kit` + 应用层：`NodeBuilder::text(` 274 处、`TextStyle::new(` 503 处、`StylePatch {` 442 处、`foreground:` 227 处、`interactive:` 54 处，迁移约 **10–15k 行**；
  - 三端：layer target/PSO/descriptor + run 级文本 pipeline + 片元变体 ≈**12–18k 行**（§5.3）；
  - `NodeId` 引用实测 **3,644 处/172 文件**，其中 `.children()` 246、`.parent()` 114、`dfs_ids` 19、`for_each_dfs` 12、`for_each_subtree` 15。
- **工期**：**单人串行 36 周**（P0 2 + P1 3 + P2a 3 + P2b 2 + P3 9 + P4a 2.5 + P4b 3 + P5 2.5 + P6a 4 + P6b 5）；P2b 与 P3 并行、**P3c 与 P3d 并行** ⇒ **关键路径 32 周** = 36 − 2 − 2（§5.1 明写两条并行边）；含 0–20% 缓冲 **36–42 周**；2–3 人并行 + 1 名三端工程师 **24–28 周**。构成：P3a/P3d 的 `NodeSlot` 迁移（Q13=A，+1.5 周）、P4b（Windows 切片，−1 周）、P6a（mac/Linux layer + 多窗口 + 分帧挂载，+1 周）、**P6b（Q14=B 的四个条件项，+5 周）**。
- **风险**：见 §6。最高风险是「失效一致性」（残影/欠绘制）、「三端 layer/文本语义漂移」与「4K 填充达标」。

### 2.2.5 成熟方案对应关系（每个机制都有出处）

| B 的机制 | 成熟方案 | 证据 |
|---|---|---|
| chunk + 稳定 id + 未变项复用 | Blink paint chunk / display item cache / subsequence cache；cc DisplayItemList | `research-web.md` §2.3/§7 第 1 条，[Blink core/paint README](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md) |
| 属性链（transform/clip/effect/scroll）+ 平表 | cc/Blink property trees；WebRender spatial tree + clip chain | `research-web.md` §2.5/§3.2/§7 第 2 条，[platform/graphics/paint README](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md) |
| effect 表 + 离屏层 + 层属性快通道 + **local α 单通道施加** | Flutter `OpacityLayer` + `markNeedsCompositedLayerUpdate`；HWUI RenderLayer 自动提升；WPF 组算子 | `research-declarative.md` §3.5/§5.2；`research-web.md` §5.4 |
| 显式缓存组（结构 epoch + 内容 epoch + 缩放桶 + LRU） | WPF `BitmapCache`；Qt `layer.enabled`；Impeller 证明可不要启发式 raster cache | `research-declarative.md` §5.2/§3.6/§7.7 |
| 脏列表 + 深度序 + 边界截断 | Flutter `_dirtyElements.sort` + relayout/repaint boundary | `research-declarative.md` §3.2 |
| batch key + 可变性分组 | Qt batch root + `mutabilityGroup`；WebRender batch key | `research-web.md` §7 第 4 条；`research-declarative.md` §4.3 |
| damage 驱动重放 + 局部 present | cc DamageTracker/partial swap；HWUI DamageAccumulator；WR per-tile dirty | `research-web.md` §7 第 5 条 |
| run 级文本 + 多页字形图集 | Impeller `lazy_glyph_atlas`（run 级 `text_color`，逐字形紧凑几何） | `research-gpu.md` §5.2/§5.4，[glyph_atlas.vert](https://dart.googlesource.com/external/github.com/flutter/engine/+/3768ca0c02da70886a584b0945246ebe938b6720/impeller/entity/shaders/glyph_atlas.vert) |
| 片元取数最小化（插值器传参） | Zed GPUI PR #66807（同款 128 B 实例逐像素读的修复） | `research-gpu.md` §2.6，[PR](https://github.com/zed-industries/zed/pull/66807) |
| 热/冷分离 + 稀疏属性存储 | WPF 依赖属性稀疏存储；Blink `LayoutText` 不存 children | `research-declarative.md` §7.3；`research-node-tree.md` §2.1 |
| 单树 + 平行渲染表（不拆树） | Blink 正在删除 PaintLayer 对象树；Qt 二树但渲染数据单向派生 | `research-node-tree.md` §2.1/§2.3；`research-web.md` §0.2 |
| 继承 = 子树解析 + 覆盖早停（不用消费者索引） | Blink style recalc（`kSubtreeStyleChange` + 早停）；WPF `InheritanceContext` | `research-web.md` §7 第 1 条；`research-declarative.md` §7.3 |
| 128 B 实例 + uber-shader + 图集 + persist + damage | BUI（C kit，2026-11）与 Rune（GPU Rust UI，2026-11）都是同款形态，且 BUI 自述比 gpui-fast 少 2–4× CPU/帧 | §2.6.1 B-1、§2.6.2 R-7（[BUI ARCHITECTURE](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md)、[Rune ARCHITECTURE](https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md)） |
| 动画期间不跑应用层逻辑 | Rune：「Views never run just to animate」（retained tracks 推进） | §2.6.2 R-1 |
| damage 由帧间 diff 兜底（作测试 oracle） | BUI：CPU 光栅「compare frames in 64×32 tiles to redraw only changed tiles」 | §2.6.1 B-2 |

## 2.3 方案 C：彻底重写（新节点树/三树/ECS/新渲染器）

### 2.3.1 三种 C 的形态与代价

| 变体 | 内容 | 一次性成本 | 收益 | 判定 |
|---|---|---|---|---|
| **C1 三树**（Widget/Element/RenderObject） | 新增不可变描述层 + 保留层 + 渲染层 | `ui_kit` 61,925 行组件全部改 `Widget` + reconcile；`NodeId` 引用 3,448 处/172 文件（`research-node-tree.md` §6.1）；数万行 | 三树的性能前提（Element 树远大于 RenderObject 树，可跳过冗余节点）在**本仓不成立**：1 节点 = 1 盒，taffy 与 Node 1:1（`research-declarative.md` §3.1/§7.1） | **否决** |
| **C2 ECS/archetype** | 节点变实体，组件列式 | 172 文件/3,448 处 `NodeId` 重写；与 taffy 的 `&mut self` 单点合同冲突（`research-node-tree.md` §3.3） | 遍历局部性；但 UI 的访问是「大量随机单点 + 祖先上下文栈」，ECS 需外挂顺序索引 + 显式栈，收益被抵消 | **否决** |
| **C3 新渲染器**（wgpu/Skia/Vello 主链路） | 换后端 | 重写 render/窗口呈现/图集上传/计时；丢掉 DComp/Present1/swapchain age；wgpu 固定 5–10% CPU 开销（`research-gpu.md` §7.3） | 决策矩阵 A 4.35 vs wgpu 3.30 vs Skia 3.25 vs Vello 2.80（`research-gpu.md` §8.2） | **否决** |
| **C4 独立布局树** | 布局结果搬到第 2 棵 arena | 重实现 7 个 taffy trait（1,076 行）+ 双向 id + 几何真源迁移（命中/a11y/paint 三处读取点） | 访问局部性（无证据表明布局访问占帧时间大头）；稳定帧已 0 重排（`layout/taffy_tree.rs:651-665`） | **否决** |

### 2.3.2 C 的帧时间模型（为什么「重写」不自动更快）

**C 的五个场景「模型」——不可估，且机制上无理由更好**：

| 场景 | C 的机制性变化 | 相对 B 的判断 |
|---|---|---|
| 10k 单点更新 | 需在「新树」上重新实现脏列表/边界截断；若照抄成熟方案则与 B 等价，若不照抄则更差 | **≈B 或更差**（没有消除 `c_walk_child` 之外的新收益；重建 reconcile 反而多一次遍历） |
| 10k 全量重绘 | 三树/ECS 的遍历形态不同，但每节点仍要发射一次图元 | **≈B**（`c_emit_box` 不变） |
| 文本 1k 全变 | 仍需共享 layout + run 化；C 不自动带来文本缓存 | **≈B（前提是同样做 P2）** |
| 弹层动画 | 仍需要 effect 表 + 离屏层；声明式模型不改变合成数学 | **≈B（前提是同样做 P4）** |
| 滚动 10k | 仍需要 scroll 不碰重放；ECS 的祖先上下文反而要显式栈 | **≈B 或更差** |

**结论**：C 的收益不在帧时间，而在「API 形态/框架能力」；而这些能力当前没有消费者（§2.3.2 四条判据）。用 C 换 B 等于付「数万行 + 全部 API 破坏 + 三端 golden 重建」的成本，去获得**与 B 相同的帧时间**（且前提是 C 也实现了 B 的机制）。这是「过度设计」的典型：C 唯一能带来的新东西（声明式 API、1:N fragment、跨线程不可变快照）都不是本项目当前的需求。

- C1/C2：`T_frame` 多一次 reconcile/build 遍历（按 Flutter 的量级，build 阶段本身是 O(改动子树)，但 Rust 下需要 arena 分配 + 生命周期管理）；而本仓的瓶颈 **B1 paint walk 是 O(N)**，与「树是不是三棵」无关。C 不解决 B1/B2/B3 的任何一条，只是把同样的遍历换成新类型。
- C3：GPU 侧瓶颈是**片元取数与实例写带宽**（B7），换 API/渲染器不会自动修掉它们（`research-gpu.md` §8.3 理由 2）；而 C3 会丢掉已有的 damage/partial present/图集能力。
- **反向判据（何时 C 才成立）**：
  1. 需要公开声明式 API（`build()` 每帧重建 + 状态保留）作为产品能力；
  2. 出现 1:N fragment 语义（富文本 inline 多 fragment、多列布局、同一节点多个可独立变换片段）（`research-web.md` §5.3）；
  3. paint/encode 迁到独立线程且需要「UI 继续改树 + 渲染侧不可变快照」；
  4. 出现「运行时任意路径/实时滤镜」需求且量级不可忽略（`research-gpu.md` §8.3 反向条件）。
  当前四条都不成立。

### 2.3.3 复杂度、迁移、风险

- 复杂度：极高（新框架层 + 全部调用点）。
- 迁移：数万至十万行、数月；`ui_kit` 与所有 widget 重写；三端 golden 全部重建。
- 风险：在**没有收益前提**的情况下引入大面积回归；且 B1/B2/B7 的根因仍然存在。
- 结论：**C 是「必要时的逃生门」，不是推荐方案**；本设计把 C 的触发条件写进 §6.2（何时放弃 B）。

## 2.4 对比矩阵

| 维度 | A 增量演进 | **B 渲染数据平面重构（推荐）** | C 彻底重写 |
|---|---|---|---|
| 10k 单点色变 | 12–20 µs（乐观）/ 60–90 µs（保守） | **3–4 µs** | 不可估（新遍历成本） |
| 10k 全量重绘 | 1.4–1.5 ms | **1.1–1.5 ms** | 不可估 |
| 文本 1k 全变 | 5–7 ms | **2.0–2.5 ms（重复文本）/ ≤3.5 ms（唯一文本）** | 不可估 |
| 弹层 α/scale 动画 | 40–45 µs | **3–6 µs** | 不可估 |
| 滚动 10k | 10–15 µs | **3–5 µs** | 不可估 |
| 每节点内存 | 2.6–3.2 KB | **1.6–1.9 KB（混合 1.60）** | 未知（列式更紧凑，但顺序/上下文索引另计） |
| 10k 内存 | 26–32 MiB | **14.2 MiB** | 不可估 |
| 组不透明度/Canvas | ❌ 做不到 | ✅（P4b） | ✅ 但要重做 |
| 层属性快通道 | ❌ | ✅（P3d 起） | ✅ |
| 继承失效成本 | O(子树) 哈希插入 | **O(子树) 无哈希 + 覆盖早停**（≈40 µs@10k） | O(子树)（除非也做消费者索引） |
| 实现复杂度 | 低 | 中–高 | 极高 |
| 迁移成本（`ui_core`） | 3–5k 行 / 3–5 周 | **≈41.5k 行 / 36 周串行（单人，关键路径 32 周）· 24–28 周（3 人并行）** | 数万–十万行 / 数月 |
| 迁移成本（`ui_kit`+应用） | 0 | **10–15k 行** | 全部重写 |
| 三端改动 | 0 | layer pass + run 文本 + 片元/裁剪（P2b/P3c/P4b/P5） | 全部重写 |
| 主要风险 | 二次返工；目标拿不全 | 失效一致性 / 层缓存抖动 / 文本缓存膨胀 / 三端漂移 | 无收益前提下的大面积回归 |
| 何时值得 | 只想先拿「增量帧」一个指标 | **现在**（同时满足 CPU/内存/组语义/文本/动画） | 见 §2.3.2 四条判据 |
| 成熟方案对应 | Blink 第 1/5 条的最弱形态 | Blink 5 条 + Flutter 层通道 + Qt batch + WPF 缓存组 + Impeller 文本/片元 | Flutter/Qt 的完整形态（前提不成立） |

## 2.5 决策

**推荐 B。理由三条：**

1. **B 包含 A 的全部收益**：A 的六项（脏列表、order 增量、文本缓存、delta 零拷贝、观测）在 B 里都存在，且 B 不需要为 A 的临时形态再改一次（A 的脏列表要带祖先上下文，必然要侧表化 = 已经是 B 的第一步）。
2. **只有 B 能同时满足 6 个硬指标**：CPU 增量/全量、文本、组 α 的 Canvas 与重叠语义、内存、层动画、**多窗口**。A 在 5 项上不达标（§2.1.5），C 没有必要前提。
3. **B 的每个机制都有成熟工业实现**（§2.2.5），且与本仓已有能力（lane version、damage、partial present、几何通道、虚拟列表）方向一致，不是另起炉灶。**保留**的部分在 §1.3/§3 逐条标注。

**不选 A 也不选 C 的代价**：B 的 **36 周（单人串行）/ 32 周（关键路径）/ 24–28 周（3 人并行）** 与 **≈77k 行** 是真实成本（§2.2.4/§5.3 同一张表；Q14=B 的四个条件项已计入）；本设计通过「每阶段独立验收 + 回滚点 + 反向门禁 + 语义连续性门禁」把风险切成 12 段（§5），并给出「何时降级到 A 的子集」的判据（§6.2）。

**外部交叉验证**：所有者补充的三个 2026-11 一手项目（BUI / Rune / Winc）没有提供「B 之外更好的形态」，但独立验证了 B 的四个关键选择（单树 + 平表渲染数据、128 B 实例 + uber-shader、damage 驱动、动画不跑应用逻辑），并把「首帧 ~5 ms / 按键到帧 1 ms」变成有出处的存在性证明；净调整是三处阶段计划增补（P0 三项测量、P4a 一项验收、P6 两个条件项）。详见 §2.6。


## 2.6 外部参考库的适用性（BUI / Rune / Winc）

> 所有者补充的三个 2026-11 一手项目。本节只回答两件事：**借什么机制**、**要不要引组件**；并给出对推荐架构与阶段计划的净调整。
> 证据分级：`ARCHITECTURE.md`/`README.md` 属【项目自述】；对方 benchmark 属【对方基准】（单机、对方场景）；由机制推导到本仓的结论标【推断】。
> **借鉴边界（所有者口径）**：**只借鉴机制，不复制源代码**；引用外部机制时注明来源（下表与附录 B 即来源记录）。所有者已明确「**不考虑许可证问题**」，因此本文**不展开许可分析**；实现时**不得**引入任何外部项目的代码片段。
> 细节缺口（留待 `research-new-libs` 报告）：CPUI/`cpui-render` 的 crate 来源/版本/维护面；BUI tile-diff 的具体算法与阈值；Rune `springs.rs` 的 API 面与中断语义；三者在本仓场景（4K、CJK、三端）下的实测。

### 2.6.1 BUI：Blender UI 解耦（C kit + taffy 绑定 + damage 渲染）

**结构事实**【项目自述】（[ARCHITECTURE.md](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md)、[README](https://github.com/ppmpreetham/BUI)）：

- `kit/` = C11 retained 运行时：单棵 node 树、`uiLayout` 式布局、Blender 交互规则、控件绘制（`interface_widgets.cc` 移植）、damage 渲染、undo、动画、多平台 native window host（Win32/X11/Wayland/Cocoa/Android）。
- `gpu/` = **软件光栅（默认）** 或 **GPU renderer**（D3D11、D3D12 opt-in、OpenGL 3.3；**无 Metal/Vulkan**）；`bindings/rust` 用 taffy 做 HTML/CSS 布局、绘制仍回 kit。
- GPU 路径关键事实（原文）：**「one 128-byte instance per primitive」**、**「one uber-shader evaluates the software raster's coverage formulas, so the pixels match」**、**「Text runs and images are cached in atlases」**、**「Frames render into a persistent target, so damage rectangles still limit redraws」**、**「flip-model swap chain with dirty rects」**、**「The device is created on a worker thread, and a lost device falls back to software」**。
- CPU 路径：软件光栅 + **「compare frames in 64×32 tiles to redraw only changed tiles」**；idle 0% CPU。
- 已知限制：a11y/IME 仅 Windows；无 Metal/Vulkan；GPL。

**对方基准**【对方基准】（Ryzen 7 5800U / Win11 / D3D11，3000 animated cells；列为 blenderui-GPU | blenderui-CPU | gpui-fast | gpui）：

| 指标 | BUI GPU | BUI CPU | gpui-fast | gpui |
|---|---|---|---|---|
| FPS | 59.9 | 57.6 | 31.5 | 19.9 |
| 每帧 CPU | 11.6 ms | 22.0 ms | 31.9 ms + GPU | 50.5 ms + GPU |
| RAM | 40 MB | 30 MB | 65 MB | 77 MB |
| 首帧 | ~5 ms | ~5 ms | ~200 ms | ~220 ms |

1000 cells 时 BUI GPU 每帧 4.7 ms、CPU 10.2 ms（同一台机器）。自述结论「比 gpui-fast 少 2–4× CPU/帧、更少 RAM、首帧 ~5 ms」——**首帧是 runtime 计时口径**（进程内），不能与 Winc 的进程冷启动 95 ms 直接比较。

**可借鉴（采纳）**

| # | 机制 | 采纳形式 | 落点 |
|---|---|---|---|
| B-1 | 128 B 实例 + uber-shader + 图集 + persist target + damage rects + `Present1` 脏矩形 | **纯粹的外部验证**：本仓现状（`GpuPrimitive` 128 B、单 PSO uber-quad、3 张图集、三端 persist + damage、Windows `Present1`）与 2026 年一个性能领先项目**同形**。⇒ 强化 §1.3「保留三端 + 保留实例契约」的判断，避免在重构中误删 | §3.5、§1.3 |
| B-2 | damage 的「帧间 tile diff」兜底（正确性不依赖失效跟踪） | **降级为测试 oracle**：在 test-support/离线 CI 里对连续两帧做 64×32 tile diff，断言 `diff_tiles ⊆ damage`。这是 D5/D12「漏标=残影」风险（§6 R1）最直接的护栏，**不改生产路径** | P0/P1 门禁 |
| B-3 | GPU/CPU 像素等价门禁（`test_gpu_parity.c`） | 给片元优化（§3.5.3）加「逐像素等价」门禁：WARP golden + 一个**参考实现路径**（强制走非插值器版本或 CPU coverage） | P5 增强（可选） |
| B-4 | GPU 设备在 worker 线程创建、device-lost 降级软件 | **部分借鉴**：本仓已有 device-lost 与 WARP 路径；「GPU 初始化不阻塞首帧路径」与本设计 §3.6.2「UI 不等 GPU」一致。是否并行化设备创建由 P0 测量决定（口径已把设备创建排除在 10 ms 之外） | P0 测量 / P5 优化 |
| B-5 | 首帧 ~5 ms 的存在性证明 | **口径修正**：BUI 的「first frame ~5 ms」是从 **runtime 启动**计时（进程内；其 benchmark 页明确「First frame is measured from the runtime's start」），对应本设计的 **S1（mount→提交）**，不是 S2（进程冷启动）；Winc 的 95 ms 才是进程冷启动。⇒ 作为 S1 的外部证据，不用于 S2 | §1.4、§4.2.2 |

**不借鉴（以及为什么）**

| 项 | 不采纳理由 |
|---|---|
| BUI 的 C kit 作为引擎 | 它是完整引擎（布局/控件/交互/窗口 host），引入=替换本仓（§2.3 C1 同类风险）；C↔Rust FFI 边界破坏 AGENTS §3 的强类型错误模型与 §2 数据结构纪律；且无 Metal/Vulkan，与「三端最终对齐」冲突 |
| 双布局（Rust 绑定用 taffy、kit 另有布局） | 双布局=双真源；本仓是「Node 树 = taffy 布局树」（§3.1.6），引入即制造第二种布局语义 |
| CPU 软件光栅作为生产主路径 | 4K = 8.3 M px；对方 CPU 光栅在 3000 cells 全屏动画下 22 ms/帧（5800U）。60fps@4K 的填充率不成立。只保留「测试参考实现」用途（B-3） |
| Slug 轮廓覆盖率文本（`gpu/shaders/bui_ui.hlsl` 的 K_SLUG） | UI 正文仍需 CPU 光栅图集（`research-gpu.md` §5.1/§5.2 结论：主流实现无一用 SDF/轮廓做正文）；Slug 适合大字号/可缩放，属能力扩展非性能项 |

### 2.6.2 Rune：GPU Rust UI（El 树 → retained array，自有 renderer/text/layout/springs）

**结构事实**【项目自述】（[ARCHITECTURE.md](https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md)、[README](https://github.com/anomalyco/rune)）：

- **单线程帧模型**（明确「Unlike the two-thread target in PLAN.md §3, Rune has no separate render thread today」）。一帧：clock/catch-up → wakes/timers/poll/input → **commit**（`measure`：跑 view → flatten `El` 到 **retained node array** → text shaping/layout → taffy → 产出 `Measured`；`apply` 只接受 `Measured`）→ **step_motion**（推进 `rune_motion::Scene`、growth/scroll/reveal，然后 `build` 发射扁平 `Vec<Instance>`，**每实例 128 B `#[repr(C)]` Pod、设备像素**）→ GPU upload/encode/present（`rune-staging` 复用上传块、atlas 脏页、isolated layers/backdrop blur、Compositor passes）。
- **「Views never run just to animate.」**：view 只在 commit 时返回目标样式/结构；commit 之间由 retained tracks / scroll physics / growth stacks / live bindings / reveals 推进，**不调用 view 函数**。
- **GPU 求值动画**：`crates/rune-gpu/src/springs.rs` 自述「analytic GPU springs… opt-in **retained translation/opacity tracks evaluated on the GPU** while layout, hit testing, and presence stay CPU-owned」。
- **GPU prewarm**：`prewarm_gpu` 在后台线程创建设备并编译 pipeline，与窗口循环并行（`render/prewarm.rs`、`warm.rs`）；changelog 记录「Windows 窗口提前 ~290 ms 交给 GPU」。
- **后端**：wgpu（Win D3D12(+WARP) / Linux Vulkan / Apple Metal / wasm WebGPU）+ **native Metal backend 作为 wgpu 自定义后端插件**（`metal-backend` 默认开）；vendored patched `wgpu-hal`/`naga`/`winit`/`parley_engine`/`accesskit_*`（`[patch.crates-io]` 7 个 fork）；预编译 shader bytecode（metallib/DXBC）。
- **`rune-ref`**：标量 CPU 参考渲染器做**差分测试**；**`rune-taffy`**：CompactStyle/LayoutStore + memo cache + virtual list windows。
- 成熟度：pre-release，要求 pin 同一 `dev` rev，明确「不接 PR」。

**可借鉴（采纳）**

| # | 机制 | 采纳形式 | 落点 |
|---|---|---|---|
| R-1 | **动画期间不跑应用层逻辑**（retained tracks 推进，view 不调用） | 本设计已有动画白名单（§3.3.2），但现状**每轮泵无条件跑 `run_frame_hook`**（`platform/windows/event_loop/pump.rs:646-649` → shell `tick` + 全部 widget `sync`，`baseline.md` §9.1 已指出这是"独立于帧的每轮成本"）。采纳 Rune 的强形式：**动画帧只推进属性/合成，不跑应用层 hook**；`run_frame_hook` 仅在「有输入 / 有应用层脏（触发源声明）/ 有布局脏 / 有资源到达」时执行 | §3.6.3、P4a 验收 |
| R-2 | **GPU 求值的 translation/opacity 轨道** | 把「层属性快通道」再推进一步：`opacity/translate/scale` 的解析弹簧/tween 由 compositor 按 vsync 求值（无 UI 线程唤醒）。收益：Loading Spinner、持续行情淡入这类**永久连续动画**不再每帧唤醒 UI（现状 `order_book` 16 ms 自续期 ≈62.5 Hz）。代价：中断/重定向语义（Rune 用 `catch_up_motion` 从帧时间戳起算，避免把空闲时间倾倒到新动画上） | **P6 条件项**（§5） |
| R-3 | **GPU prewarm（后台创建设备 + 编译 pipeline）** | 先由 P0 量「设备创建 + PSO 编译」占「进程启动→首帧」多少；>10 ms 再做并行化。注意所有者口径已把 GPU 初始化排除在首帧 10 ms 之外，所以这项收益是「感知启动」而非「首帧口径」 | P0 测量 / P5 优化 |
| R-4 | **`rune-staging`：复用的 per-frame 上传 staging + GPU health polling** | 与我们的 payload 池（4 份，2 次 `Mutex`/payload）同构；采纳其「池健康度可观测」：命中率、等待时间、扩容次数进 `FrameProfile` | §3.5.5、P0 |
| R-5 | **`rune-ref` 标量参考渲染器做差分测试** | 与本仓 WARP golden 互补：WARP 是「另一个设备」，不是「另一个实现」。参考实现可覆盖 quad/shadow/clip 三类，用于片元优化的逐像素等价门禁 | **P6 可选**（与 B-3 合并评估） |
| R-6 | **`rune-taffy` 的 CompactStyle + layout memo cache** | 旁证：紧凑样式存储 + memo cache 是同类引擎的选择，支持本仓「`StyleRef` 默认共享 + 稠密 `Vec<taffy::Cache>`」方向 | §3.1.2/§3.1.4 旁证 |
| R-7 | **128 B 实例 + uber-quad 单管线（含 clip 数学 prepend 到 shader）** | 与 BUI 同款形态的第二份外部验证（128 B `Instance`、uber-quad、`clip.wgsl` 共享裁剪数学） | §3.5 旁证 |

**不借鉴（以及为什么）**

| 项 | 不采纳理由 |
|---|---|
| Rune 的 wgpu renderer | 与本仓三端原生后端冲突（`research-gpu.md` §7.3/§8.2：丢 DComp/`Present1`/swapchain age，5–10% CPU 固定开销）。**反证**：Rune 自己在 wgpu 之上又写了 native Metal 后端插件、并 vendor patch 了 `wgpu-hal`/`naga`——说明 wgpu 抽象层不足以覆盖性能关键路径；这强化了「保留三端原生」的结论 |
| El/commit 声明式模型 | 本仓是命令式 mount + `Signal`（`ui_kit/src/kit/button.rs:58-81` 直接持 `NodeId`）；引入 El 树=三树变体（§2.3 C1），性能前提（Element 树远大于 RenderObject 树）不成立 |
| `[patch.crates-io]` vendored forks | 违反 AGENTS §5（依赖在 workspace 根声明、不重复实现）与版本纪律；Rune 自己要求「所有 Rune 行 pin 同一 rev」，说明维护成本由使用者承担 |
| 单线程帧（无渲染线程） | 本仓已有 compositor 线程与 `SceneDelta` 跨线程隔离；Rune 的两线程目标是其 PLAN §3 的**未来**方向，现状是其过渡态 |

### 2.6.3 Winc：Rust 编辑器 + 自研 CPU 渲染引擎（CPUI / `cpui-render`）

**事实**【项目自述】（[README](https://github.com/DEEIX-AI/Winc)）：

- 窗口来自 **winit**；渲染在 **CPU**，由 CPUI 的渲染器 `cpui-render` 完成；macOS 上把帧直接写 **IOSurface**。
- 指标（对方自测，macOS）：**冷启动到首帧 95 ms**；打开 100 MB 文件 **35 MB 内存**；3.9 GB / 4100 万行打开 **154 ms**；**按键到帧 1.0 ms**；**滚动帧 0.6 ms**。
- `cargo xtask bench`：按预算测 **startup / memory / scrolling**。
- 许可 GPL-3.0-or-later（0.2.0 起；更早 Apache-2.0）。
- `cpui-render` 是仓库外依赖（`Cargo.lock` 记录「render with CPUI 0.1」），**crate 来源/版本/维护面待 `research-new-libs` 补充**。

**可借鉴（采纳）**

| # | 机制 | 采纳形式 | 落点 |
|---|---|---|---|
| W-1 | **1 ms 级输入→帧、0.6 ms 滚动帧** | 外部证据：文本密集编辑器做到 1 ms 级延迟是现实的 ⇒ 本设计「输入延迟 ≤16 ms」的重点不在渲染，而在**三件事**：UI 不等 GPU、每轮泵不无条件跑应用逻辑、不做全量重绘。采纳为 §4 的门禁拆分：输入→提交 ≤2 ms、提交→present 由 vsync 决定 | §4 |
| W-2 | **启动/内存/滚动全部预算化（`xtask bench` 按预算）** | 与本设计 §4「预算表 + 门禁」同构。把「冷启动→首帧」与「常驻内存」并入同一张预算表，执行体用本仓既有 `cargo xtask gates` | §4.2、P0 |
| W-3 | **大文件只保留可视窗口数据** | 与本仓虚拟列表/变高行同构；其「3.9 GB 不建全量结构」提示：建树/内存预算按**挂载节点数**而非数据行数设门禁（本设计已如此，§4.2 明确写） | §4.2 |
| W-4 | **CPU 渲染作为「无 GPU / 远程桌面」降级候选** | 如果 §7-Q5 裁决「WARP 不能作为 4K 绝对口径」，则一个 CPU 光栅后端可服务低端/远程场景（BUI 的 CPU/GPU 双路径先例）。但 CPU 光栅无法满足 4K 全屏动画（§2.6.1 算术），只适合小 damage 场景 | **P6 条件项**（与 B-3/R-5 的「参考光栅」合并评估） |

**不借鉴（以及为什么）**

| 项 | 不采纳理由 |
|---|---|
| CPUI 作为主渲染器 | CPU 光栅与「4K 60fps + 大列表滚动」预算不匹配；且是外部 crate（成熟度/许可/维护面未查），引入即替换渲染器（§2.3 C3 同类风险） |
| winit | 本仓自建三平台事件循环（`design/custom-gui-engine-design.md` §9.4 明确 winit 不进依赖图）；Winc 的编辑器定位与本仓「窗口/IME/多屏/浮层」控制需求不同 |
| macOS IOSurface 直写 | 本仓 macOS 已是 CAMetalLayer + persist + `DrawableSyncs`（`research-gpu.md` §2.7），换直写没有收益证据 |

### 2.6.4 对照表与对推荐方案的净调整

| 机制 | BUI | Rune | Winc | 本设计 | 净动作 |
|---|---|---|---|---|---|
| 保留式单树 + 平表渲染数据 | ✅ C kit | ✅ El→retained array | ✅ | ✅ B | 旁证（不改） |
| damage 驱动重放 | ✅ tile diff（CPU） | ✅ dirty atlas/instance | ✅（CPU） | ✅ B | **采纳 B-2（diff 作测试 oracle）** |
| 128 B 实例 + uber-shader + 图集 | ✅ | ✅ | ❌ CPU | ✅ 现状 | 旁证（强化保留三后端） |
| GPU/CPU 像素等价门禁 | ✅ `test_gpu_parity` | ✅ `rune-ref` | — | ⚠️ 仅 WARP golden | **P6 可选（B-3/R-5）** |
| 动画不重跑应用逻辑 | ✅ 引擎内 | ✅「views never run to animate」 | — | ⚠️ 现状每轮泵都跑 hook | **采纳 R-1（P4a 验收）** |
| GPU 求值动画轨道 | — | ✅ `springs.rs` | — | ⚠️ 规划中 | **Q14=B ⇒ P6b ① 必做**（R-2） |
| GPU prewarm / 设备后台创建 | ✅ worker 线程 | ✅ `prewarm_gpu` | — | ⚠️ 未做 | **P0 测量 → P5 优化（R-3/B-4）** |
| 首帧量级证明 | ~5 ms（runtime 内） | — | 95 ms（进程冷启动） | S1 目标 ≤10 ms | 外部证据（§1.4） |
| 上传 staging 复用/健康度 | — | ✅ `rune-staging` | — | ✅ payload 池 | **诊断增强（R-4）** |
| 参考 CPU 渲染器 | ✅（软件光栅本身） | ✅ `rune-ref` | ✅（CPU 主路径） | ❌ | **Q14=B ⇒ P6b ② 必做**（B-3/R-5/W-4 合并） |
| 声明式 El/Widget 树 | ❌ | ✅ | ❌ | ❌ | 不采纳（§2.3 C1） |
| wgpu 抽象层 | ❌ | ✅ + native Metal 插件 | ❌ | ❌ | 不采纳（反向证据） |
| vendored fork / `[patch]` | ❌ | ✅ 7 个 | ❌ | ❌ | 不采纳（AGENTS §5） |

**净结论（对推荐架构与阶段计划）**

1. **推荐架构不变（B）；「整体替换为 Rune」= 否**（所有者口径）：保留自研三端方案，只借鉴机制（R-1/R-2/R-4/R-7）。三者没有提供「B 之外更好的形态」；反而独立验证了 B 的四个关键选择：**单树 + 平表渲染数据**、**128 B 实例 + uber-shader + 图集**、**damage 驱动**、**动画不跑应用逻辑**。
2. **阶段计划的三处落点**（已写入 §5）：
   - **P0 的三项测量**：① `startup_bench`（进程启动→首帧、设备/PSO 初始化占比，R-3/B-4/W-2）；② `damage_oracle`（64×32 tile diff ⊆ damage 的离线断言，B-2）；③ `frame_hook_bench`（每轮泵无出帧的成本，R-1）。
   - **P4a 的验收项**：`run_frame_hook` 与出帧解耦——动画帧不跑 shell `tick`/widget `sync`（R-1；对照 Rune「views never run to animate」）。
   - **P6 的两个条件项**：GPU 求值动画轨道（R-2）；参考光栅后端（B-3/R-5/W-4 三选一评估，触发条件见 §6.2）。
3. **来源与边界**：本设计只借鉴**机制**、不复制**源码**；引用处注明项目与文件（附录 B.2）。按所有者口径不再讨论许可证；任何代码级复用都不在本次范围内。

---

# 3. 推荐方案 B 详细设计

> 本节按「数据模型 → 不变量 → 失效规则 → 消费面」写死。每一小节最后给一句「不这么做会怎样」，直接对照现状。
> 命名约定：`NodeSlot = u32`（arena 下标，`u32::MAX` 为 NONE）；`NodeId`（12 B，含 generation + window tag）只保留在**对外 API 边界**，内部遍历/侧表一律用 `NodeSlot`（【调研】`research-declarative.md` §7.3 第 4 条）。**明确约定**：NodeId ↔ NodeSlot 是**永久双表示**（API 边界类型 + 内部下标），不是兼容层；转换只在 API 边界（`tree.get(NodeId)` / `tree.id_of(NodeSlot)`），热路径不做转换（§3.7.1）。

## 3.0 总览：2.5 层数据平面（每窗口一套 L1/L2/S1/S2/S3；S4 与 device 跨窗口共享）

```
App
 ├─ Window(N) ────────────────────────────────────────────── 每窗口独立
 │  ├─ L1  NodeTree（唯一真树，唯一权威）
 │  │     Arena<NodeHot>[slot] + generation[slot] + children arena（段头存 cap，u32 无上限）
 │  │     NodeCold（一次 Box：kind/style/style_patch/bind/measure/hit_shape/paint/text/editable/interaction/deps/a11y）
 │  │     layout_cache: Vec<taffy::Cache>（稠密）
 │  │     computed: Vec<Option<Box<ComputedStyle>>>（稀疏；仅消费者与覆盖者）
 │  │     subtree_bounds: Vec<LogicalRect>（稠密；命中剪枝 + 删除 damage，**保留**）
 │  │     text_nodes: Vec<NodeSlot>（文本节点索引，供 text_dirty/图集换代扇出）
 │  │     dirty_bind / dirty_layout / dirty_a11y / dirty_structure（DirtyBits u16 + 列表）
 │  │
 │  ├─ L2  RenderTable（渲染数据，paint 单向写、encode 只读；无父子指针）
 │  │     render_slots: Vec<RenderSlot>[slot]          // 48 B/节点，稠密
 │  │     chunks: Vec<Chunk> + free list               // 代际 id；Arc<[Primitive]> + batch key
 │  │     order: Vec<ChunkId>                          // 稳定绘制前序（splice + 锚点，§3.2.5）
 │  │     order_pos: Vec<u32> / order_epoch            // chunk → order 下标（epoch 校验）
 │  │     dirty_chunks: Vec<ChunkId>                   // 本帧要重发射的 chunk
 │  │     structure_dirty: Vec<NodeSlot>               // 增删/重排/可见性翻转
 │  │
 │  ├─ S1  属性链（渲染属性状态；值可变，id 稳定，带代际）
 │  │     chains: Vec<Chain>            // { transform, clip, effect, scroll } 各 {index, generation}
 │  │     transforms / clips / effects / scrolls        // 各自平表 + parent
 │  │     palettes: TransformPalette / ClipPalette / EffectPalette
 │  │                                              // paint 末尾在 UI 侧重建的**只读快照**（INV-D18）
 │  ├─ S2  组/层（组不透明度、离屏层、缓存组）
 │  │     EffectNode { parent, alpha_local, channel, flags, content_bounds_local, content_epoch, target }
 │  │     layer_targets: TargetPool（尺寸桶 + FrameIndex 延迟回收 + 降级链 §3.3.4）
 │  │     raster_cache: 显式缓存组（结构 epoch + 内容 epoch + 缩放桶 + DPR + LRU）
 │  │
 │  └─ S3  GPU 资源（每窗口）
 │        instance/payload 镜像（3 in-flight）/ swapchain / persist target / layer 池
 │
 ├─ 全局共享（App 级）──────────────────────────────────────
 │  ├─ Device + Queue（单设备，多窗口共享；窗口描述符堆按窗口分段）
 │  ├─ glyph atlas（页 id 全局；**图集换代是 App 级 epoch**）/ color glyph atlas / image atlas
 │  └─ S4 文本缓存：shape_cache / layout_cache / glyph_cache（不可变 + `Arc`，跨线程只读）
 └─ 诊断面：FrameProfile / MemoryReport / RenderStats / GlyphAtlasStats（**仅 `--features perf-probe` 编译**；生产 release 不含，Q7=C）
```

**为什么是「2.5 层」而不是 3 棵有父子指针的树**：`research-node-tree.md` §2.4 的三条拆树前提（1:N 映射、每帧重建不可变描述、布局/绘制需独立生命周期）在本仓全部不成立；反过来，Blink 正在**删除** PaintLayer 对象树、改成 paint chunk + property tree 平表（`research-web.md` §0.2 引 `core/paint/README.md` 原文），Qt 的 `QSGNode` 树也是「item 树的单向派生、只在 `updatePaintNode` 同步」。我们的 L2/S1 就是同一形态的平表。

**为什么 palette 由 UI 侧构建**：palette 是「id → 绝对值」的纯函数派生，输入只有 paint 写的 L2/S1 表。若由合成线程构建，则 encode 期间必须读 L2/S1 的可变状态、且 UI 侧 damage 计算拿不到「新 bounds 对应的设备坐标」。因此写死：**paint 末尾在 UI 侧一次性重建脏 palette，作为不可变快照随 `ChunkDelta` 发送；compositor 只读**（INV-D2/INV-D18）。

### 3.0.1 数据不变量（INV-D 系列，实现与测试必须看守）

| 编号 | 不变量 | 违反后果 | 守卫 |
|---|---|---|---|
| **INV-D1** | Node 树是拓扑/布局/内容/交互/a11y 的唯一真源；L2/S1 不含 `parent`/`children` 指针，任何拓扑查询回 L1 | 两份真源 → 静默不一致 | `RenderSlot`/`Chunk` 类型不出现 `NodeId` 字段；代码评审 + 类型系统 |
| **INV-D2** | L2/S1 只由 paint 阶段写；palette 是 paint 末尾的派生快照；compose/encode 只读 | 合成线程读到半更新状态 | `&mut RenderTable` 只在 paint 入口出现；encode 取 `&RenderTable` + `&Palettes` |
| **INV-D3** | chunk 内图元坐标在「chunk 局部逻辑空间」；scroll offset、popup offset、组 α **不得**烘焙进图元；**唯一白名单**：`Primitive::Canvas` 与 screen-baked `Geometry`（设备空间烘焙保留，烘焙 α 记在 `Chunk.baked_alpha`，其父组 scale/α 变化时强制重发射该 chunk） | 属性动画必须重发射 chunk（回到现状） | `Primitive` 只用 `LogicalPx` 局部坐标类型；编码器断言 `scroll==0 \|\| 图元无偏移`；golden 覆盖「Canvas + popup scale」 |
| **INV-D4** | chunk payload 用 `Arc<[Primitive]>` 跨帧/跨线程共享，任何时刻不存在第二份可变副本；`Chunk`/`Primitive` 必须 `Send + Sync`（`static_assert`） | 回到 `to_vec()` 三份副本（§5.2） | `Chunk.payload` 为 `Arc`；delta 结构体禁止出现 `Vec<Primitive>`；`fn assert_send_sync<T: Send + Sync>()` |
| **INV-D5** | paint 只处理脏集合；脏集合必须闭合：任何受影响的 chunk 要么在 `dirty_chunks`，要么在其「结构 DFS 覆盖的子树」内 | 残影 / 欠绘制 | 反向门禁（§4.6）：故意漏标一位 → 测试必须红 |
| **INV-D6** | 结构变化（增删/重排/可见性翻转/成组边界）在**一帧内原子**完成：要么 `force_full`，要么按显式 DFS + `subtree_chunks` 锚点批量处理，并断言 `order`/`chunk` 一致 | order 与 chunk 错位 → 绘制顺序错 | `debug_assert!(order_is_consistent())` + 持久像素门禁 |
| **INV-D7** | 每个 chunk 的 `chain` 必须解析到 root；clip 链深 ≤ `MAX_CLIP_DEPTH=8`；chain 深 ≤ `MAX_CHAIN_DEPTH=16`；超限不 panic：`Chunk.flags` 置 `clip_baked` 位，clip palette 跳过已烘焙项 | 编码器越界/丢 clip | 编码前断言 + 诊断（`EngineError::ChainTooDeep` 只用于诊断上报，不中断帧） |
| **INV-D8** | `order` 是 chunk 的完整前序；任何 splice 之后 `order_pos` 与 `order` 一致（epoch 不符则本帧重算一次） | 增量插入位置错 | `order_pos_epoch` + 断言 |
| **INV-D9** | 组 α 的**每个通道只施加一次**，且**每个组自身的 `local` 恰好施加一次**：`Linear` 组经 `α_content`（发射期乘进颜色），`Layer` 组经 `α_composite`（合成 quad）。**不存、也不施加「累乘到根的有效 α」**（它只用于诊断）。细则见 INV-A1…A7（§3.3.1） | α 乘两次（0.5→0.25）或漏乘（边框/渐变不淡出） | 快路径组禁止生成 `LayerOp`；`Layer` 组的 `α_content ≡ 1`；G3/G14/`mixed_nesting_alpha`/A16 用例 + 反向门禁 |
| **INV-D10** | 继承只经 `computed` 侧表：paint/text/hit/a11y 只读 computed，不读祖先 patch；`computed` **只由两个入口写** —— `resolve pass` 与查询入口的 `ensure_resolved`（§3.3.7 规则 2，`resolved_epoch` 脏则沿 patch 链 O(depth) 现算并写回）；**任何读取必须经 `effective()`/`ensure_resolved`**；未物化的节点在查询时沿祖先链 O(depth) 解析（depth ≤64） | 帧外读到未解析值，或把陈旧 `computed` 当成已解析（禁用控件仍可点） | 访问器只暴露 `effective()`/`computed`；resolve 后置 `resolved_epoch`；「10k 树改 root 前景后**新挂载**文本节点」差分测试 + §5.4「去掉 `ensure_resolved` ⇒ 命中测试红」反向门禁 |
| **INV-D11** | 继承字段失效只按「子树解析 + 逐字段覆盖早停」写入；禁止对整子树做逐节点哈希插入，**禁止引入 Euler 区间/消费者索引** | 主题切换 O(子树) 哈希（旧 B6） | 解析遍历计数断言（`resolved_nodes ≤ 子树节点数`）+ 无 `tin/tout` 侧表 |
| **INV-D12** | damage 必须覆盖本帧所有像素变化的「旧 ∪ 新」区域；关闭 damage 的唯一方式是 `full_damage`；任何新失效源必须同时给出 damage 来源 | 残影（本项目出现过 ColorPicker ghost） | `DamageTracker` 单点入口 + 持久像素门禁 + tile diff oracle |
| **INV-D13** | UI 线程不得调用任何会阻塞在 fence/present 的接口（测试路径除外） | 输入延迟不可控（现状 258 µs–3.8 ms） | `#[cfg(not(test-support))]` 的同步提交路径删除；CI 断言 UI 帧无 `wait` 调用 |
| **INV-D14** | 每节点内存、每帧分配、draw/upload 由诊断断言看守，超限失败而非静默降级（**层/缓存组超限除外**：走 §3.3.4 的显式降级链并上报 `LayerDegraded`，门禁场景必须为 0） | 内存/带宽悄悄回归 | `FrameProfile`/`MemoryReport` + §4 预算表 |
| **INV-D15** | **代际 id**：`ChunkId`/`ChainId`/`TransformId`/`ClipId`/`EffectId`/`ScrollId` 均为 `{ index: u32, generation: u32 }`（8 B）；槽位释放后代际 +1，**3 帧 in-flight 内不得别名** | 旧 delta 画出别的内容（数据损坏级） | `RetireQueue` 延迟 ≥3 帧回收 + 代际断言 + `absorb` 时校验 |
| **INV-D16** | **多窗口隔离**：每窗口独立 L1/L2/S1/S2 + swapchain/persist/layer 池 + 帧预算/pacing/DPR/damage/焦点；共享 device/queue 与图集；任何跨窗口共享的可变状态为零（S4 缓存与图集是**只读共享 + App 级 epoch**） | 一窗口的 DPR/清屏/预算污染另一窗口 | `WindowResources` 类型不出现其它窗口的 id；`window_tag` 断言；W1–W3 |
| **INV-D17** | **分配不变量（INV-ALLOC）**：属性帧（只改 palette）= **0 次堆分配**；内容帧 = `脏 chunk 数 + O(1)` 次；禁止「稳态 0 分配」的过度承诺（见 §3.2.7） | 门禁写成不可能通过的值 | 计数分配器按帧断言：`allocs ≤ dirty_chunks + 8` 且属性帧 `== 0` |
| **INV-D18** | palette 是不可变快照：由 paint 末尾构建、随 delta 发送（`PaletteDelta` 带 **`base_epoch` + `buffer` 身份**，§3.2.3）；compositor 不得回写；`EffectPalette` 只含 **`local` / `linear_up`** 两个累乘量，**不含任何层组的 α**（层组的 α 只出现在合成 quad 的 `α_composite` 里） | α 双重乘法 / 线程竞争 | 类型 `&Palettes`（只读）；palette 单测 + §4.7 α 矩阵；absorb 时 `base_epoch` 不连续 ⇒ 改发全量 |

> **不这么做会怎样**：现状没有这些不变量，`paint_opacity` 同时是「值」和「lane 复用判据」（`content.rs:775`），所以「改祖先 α → 整子树重发射 ≈9.6 ms」；order 一致性只靠 `debug_assert` 与全树重建；damage 只在「有意记得推旧 bounds」的地方正确。

## 3.1 节点存储

### 3.1.1 NodeHot（热结构，稠密数组，**实测 84 B** / 预算 88 B）

| 字段 | 类型 | 字节 | 说明 |
|---|---|---|---|
| `parent` | `NodeSlot` | 4 | 根为 NONE |
| `children` | `ChildRange { start: u32, len: u32 }` | 8 | 指向 children arena 的本节点段（§3.1.5）；**capacity 在段头**，不在节点上 |
| `depth` | `u16` | 2 | 用于「父先于子 / 子先于父」排序与链深上限校验 |
| `kind` | `NodeKindTag` | 1 | Box/Text/Canvas/Geometry/Image/Editable 的**标签**；数据在 cold |
| `dirty` | `DirtyBits`（u16） | 2 | **16 位阶段位**（见下表；u8 放不下） |
| `flags` | `u16` | 2 | `display_none / visible / pointer_events / enabled / has_clip / has_effect / subtree_visible_override / subtree_pointer_override / has_consumers / …` |
| `layout` | `LayoutBox` | 32 | `bounds: LogicalRect`（本节点在父坐标系）+ `border: LogicalEdges`（现状同尺寸） |
| `local` | `LogicalRect` | 16 | 现有 `Node.local` 布局产物（命中/裁剪用）；与 `LayoutBox` 合并成一次读取 |
| `chain` | `ChainId`（`{index, generation}`） | 8 | 该节点内容的属性链 id（代际，INV-D15） |
| `laid_out_epoch` | `u32` | 4 | taffy 结果有效性（沿用现状语义） |
| `cold` | `u32` | 4 | `NodeCold` 槽位；`u32::MAX` = 无冷数据 |
| **合计** | | **83 → `size_of` = 84**（**预算仍按 88 计**，留 4 B 余量） | 最大对齐是 4（u32/f32；`ChainId` 8 B 但 align 4）⇒ **不存在 8 B 对齐填充**。对齐只有 4 B，不存在 8 B 填充；`INV-M*` 与 §3.1.7 仍按 88 记账（保守 +4 B/节点） |

`DirtyBits: u16` 的位表：

| 位 | 名称 | 消费者 | 生效阶段 |
|---|---|---|---|
| 0 | `BIND` | 样式求值（`refresh_styles`） | P1– |
| 1 | `LAYOUT` | taffy | P1– |
| 2 | `PAINT` | chunk 发射 | P1– |
| 3 | `TEXT` | 整形（shape） | P1– |
| 4 | `TEXT_LAYOUT` | 断行（layout）+ 字形解析 | P1– |
| 5 | `A11Y` | a11y 投影 | P1– |
| 6 | `STYLE` | 继承 resolve | **P4a–**（之前无 `computed` 侧表） |
| 7 | `STRUCTURE` | 结构 pass（slot/chunk/order） | P3b– |
| 8 | `CHILD_ORDER` | order splice | P3d–（P3b 用 DFS 重建受影响区间） |
| 9 | `EFFECT_FX` | EffectPalette | **P4b–**（P3d 的 α 走 `PAINT` 子树重发射，§3.2.6） |
| 10 | `SCROLL_FX` | ScrollSlice + Transform/Clip palette | P3d– |
| 11 | `TRANSFORM_FX` | TransformPalette | P3d– |
| 12 | `CANVAS` | Canvas 图元重建（`Canvas.generation`） | P3b– |
| 13 | `RASTER_PENDING` | 图集补齐重试 | P2a– |
| 14 | `REUSABLE` | 现状 `content.rs:772-777` 的 lane 可复用判据（**不是** `PAINT` 的等价物：方向相反） | **仅 P1–P3b**，随 lane 删除 |
| 15 | `SETTLE` | popup settle 状态机（现状 `node/tree.rs:452` 的 `dirty_settle`） | P1–P6；settle 结束按 §3.2.8 #19 标 `TRANSFORM_FX` |

- **两级位单独存**：`subtree_dirty: Vec<u8>`（**稠密 1 B/节点**，10k = 10 KB，已计入 §3.1.7）承载 `SELF/SUBTREE/DESCENDANT` 三态，**不挤进 `DirtyBits`**。它是**稠密**表（`Vec<u8>` 按 slot），已加入 §3.1.3 的 `SlotTable` 清空清单。
- **为什么删掉 `style` 与 `lane`**：`style` 移入 `NodeCold.style: StyleRef`；`NodeHot.lane` 删除 —— `RenderSlot` 已按 slot 平行（§3.2.1），节点是否有绘制由 `RenderSlot.flags` 判定，不再需要第二个下标。

**为什么不用 `NodeId` 做内部键**：`NodeId` 12 B（index+generation+window tag），`Node` 里出现 `id`+`parent` 两次就是 24 B；内部改用 `NodeSlot` 后省 ≈20 B/节点，且侧表下标直接命中。**generation 校验只在 API 边界做**（`tree.get(NodeId)`），内部遍历 `debug_assert` 校验。

**为什么保留热字段（layout/local/chain）**：绘制一次要读「子节点段 + layout/local + chain」，现状字段顺序把它们分散在 5.25 个缓存行里（`research-node-tree.md` §3.2【估算】`layout` 起于 ≈196、`lanes` ≈280）；88 B = 1.4 个缓存行，遍历时命中率提升是纯收益（`research-node-tree.md` §4.4 P0-3 称估算 −10~25%，本设计把它并入存储改造一起做、用 bench 证伪）。**限定**：该收益只对「paint 发射 + 命中/焦点/遍历」成立；**布局（resize 的 84%）每节点仍要 cold 指针跳 + 560 B Style 读**，不因 hot/cold 拆分变快。

### 3.1.2 NodeCold（一次 Box；kind 并集载荷 + 一次 `NodeAux`）

```rust
struct NodeCold {                                 // 负载 232–824；+16 Box 头 ⇒ 分配 248–840
    kind: NodeKind,                               // 16  Box/Text/Canvas/Geometry/Image/Editable 标签 + 载荷判别
    style: StyleRef,                              // 8   Default（共享静态默认）| Owned（**内联在 payload 的 *Owned 变体里**）
    aux: Option<Box<NodeAux>>,                    // 8   **9 个可选字段合并成 0 或 1 次分配**
    payload: ColdPayload,                         // 并集（互斥：paint 载荷与文本载荷不共存）
}
enum ColdPayload {                                // 一个节点只可能是其中一种
    Painted(PaintSpec),                           // 200  ⇒ cold 负载 232 / 分配 248
    PaintedOwned(PaintSpec, Style),               // 760  ⇒ 792 / 808
    Text(TextInline),                             // 232 = TextContent 128 + TextSlot 104 ⇒ 264 / 280
    TextOwned(TextInline, Style),                 // 792  ⇒ 824 / 840
    EditableBox(Box<EditableText>),               // 8（大对象仍 Box，冷数据里只放指针）
    Canvas(CanvasSpec), Geometry(GeometrySpec),   // ≤48
}
struct NodeAux {                                  // ≈120 负载 / 136 分配；只对有下述任一需求的节点分配
    style_patch: Option<Box<StylePatch>>,
    bind_style: Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>>,
    measure: Option<MeasureFn>,
    hit_shape: Option<Box<HitShape>>,
    deps: SmallVec<[SignalId; 8]>,
    a11y: Option<Box<NodeA11y>>,
    interaction: Option<Box<NodeInteraction>>,
}
```

规则：

1. **分配次数（唯一口径；P3a 门禁 = `INV-M6` 的 ≤1.5×）**：每个节点**至多 1 次 `NodeCold` 分配**（`cold == NONE` 的纯布局容器 0 次）+ **至多 1 次 `NodeAux`**（仅当有 style_patch/bind_style/自定义 measure/hit_shape/deps/a11y/interaction）。`Style`/`TextContent`/`TextSlot` **不再单独分配**（内联在 `ColdPayload`）。按 §3.1.7 原型：文本 1 次、自有样式叶 1 次、默认样式 paint 叶 1 次、容器 0 次 ⇒ 加权 **1.0**；真实页面加 `Aux` 后 **1.0–1.2** ⇒ **`INV-M6` 的 1.5× 达成**。**删除 2.2× 门禁、「两次分配上限」与「每出现一次各一次分配」三套互斥写法**。稳态帧 `alloc ≤ dirty_chunks + 8`（INV-ALLOC-3）。
2. **`PaintSpec` 放 kind 并集**：内联后可一次分配完成，且与文本载荷**互斥** ⇒ 无 paint 的文本节点不付 200 B。
3. **`StyleRef` 默认共享 + COW**：默认 `Style` 与「只设 paint / 只设 layout_override」的节点用 `Painted`（不付 560 B）；任何写 `Style` 的 API 触发 COW ⇒ `NodeCold` 换成 `*Owned` 变体（**一次重新分配**，计入 `set_style` 成本，不计入建树期 `INV-M6`）。**约束**：`DEFAULT_STYLE` 与现有 `Style::default()` 逐字段相等（`debug_assert_eq!` 看守）。
4. **单一所有权**：`Style` 只由 `NodeCold.payload` 拥有；`NodeHot` 不存 style。`Hot` 里没有的字段不得在别处再存一份。
5. **冷槽复用**：`cold` 槽回收进 free list；`NodeAux` 内的 `Box` 直接 drop（`Aux` 小，不保容量以免空洞）。
6. **`Node.cold == NONE` 是合法状态**：纯布局容器（无 paint/无 text/无绑定/无 a11y/默认 style）可以完全无冷数据。
7. **`measure` 的归属写死**：文本节点的 measure 由内联的 `TextSlot` 提供（`measure_max_content/min_content` 基于 `Arc<ShapedLayout>`，§3.4.2）；`NodeAux.measure` 只给自定义 measure 的节点（`set_measure` 显式设置）。P0 的 `size_of` 清单打印 **`NodeCold` 的四个变体 + `NodeAux`**，并据此回填 §3.1.7 的两端点数。

> **不这么做会怎样**：现状 `Box<Style>` 在所有节点上分配（560 B × 10k = 5.6 MB ≈ 5.3 MiB），其中大量节点是「默认布局 + 只设 paint」；同时 ≥3 次分配/节点是建树 428 ns/节点的组成部分。

### 3.1.3 Arena / generation / 槽位复用

- `Arena<NodeHot>`：`Vec<NodeHot>` + `free: Vec<u32>` + `generation: Vec<u32>`。沿用现状 `node/id.rs:129-259` 的语义（代际耗尽时退休槽位、不回绕），只把 `Slot<Option<Node>>` 的 `Option` 去掉（niche 不再需要，因为 `NodeCold` 用 `u32` NONE）。
- **gen 表与 hot 平行**：`generation: Vec<u32>` 4 B/节点（88+4 = 92 B 比现状 344 B 小 73%）。
- **槽位复用必须清空**：所有与 slot 平行的表收口到一个 `SlotTable` 类型，`remove/reuse` 只有一处实现，按清单逐项清：`hot` 全字段、`generation`（+1）、`taffy::Cache = default()`、`render_slot`（归还 chunk/chain 引用）、`computed = None`、`subtree_bounds = 空`、`subtree_dirty = 0`、**`own_chunks = 0`**、`text_nodes`（若在表内则移除）、**四张反向索引（`text_nodes`/`image_nodes`/`geometry_nodes`/`canvas_nodes`）里该 slot 的条目**、**`interaction_subscribers`（#30 的订阅表：按 slot 扫桶 + `retain`，或维护 node→state 反查一次性摘除）**、稀疏表（`text/editable/a11y/clip_key/debug`）、**索引类侧表**（`hoisted`/`scroll_containers`/`virtual_containers`/`geometry_{transforms,chunks,bindings}`/`popup_pointer_transparent`/`moved_nodes`/`dirty_settle`/`retired_scopes`/`paint_tail`/`a11y_focus`/`popup_root` 中该 slot 的条目）、`chain/effect/transform` 引用计数 -1、`order` 中的 chunk（结构 pass）、`dependencies`（parent/children 已由结构 pass 处理）。**验收**：P3a 加一条 randomized 测试「mount/unmount/reuse × 1 000 次后，每张平行表（含 HashMap 型索引）读到的值 == 新节点默认值」；P4a 的 #30 验收加「unmount 已订阅节点后 focus 变化不得标该 slot」。
- **容量收缩**：`shrink_to_fit()` 在生产路径的**空闲帧**执行：`structure_epoch` 稳定 ≥120 帧、`live/total < 0.5`、且本帧 `damage == 0`（不打断动画）⇒ 收缩 dense 表（hot/gen/cache/render_slots/subtree_bounds）并把高水位下降记入 `MemoryReport`。`shrink` 不改任何视觉输出，不需要 full damage。诊断面另有显式 `NodeTree::shrink_now()` 供测试。

### 3.1.4 侧表：稠密 / 稀疏 / 合并 / 删除四类

| 类别 | 表 | 策略 |
|---|---|---|
| **稠密平表（每节点必有）** | `render_slots`（48 B）、`taffy::Cache`（408 B）、`generation`（4 B）、`subtree_bounds`（16 B） | 按 slot 直接下标；`Vec<Cache>` 无 `Option`（`Cache::default()` 是空缓存）——【调研】`research-node-tree.md` §3.4 明确这一项「可立即改，省 ≈70–90 B/节点 + 每次布局省一次哈希」 |
| **稀疏侧表（仅消费节点有）** | `computed: Vec<Option<Box<ComputedStyle>>>`（8 B 空槽 + 92 B/消费者）、`text: Vec<Option<Box<TextSlot>>>`（8 + 104）、`clip_key`、`a11y`、`debug_id` | **不用 `Vec<Option<T>>` 直接存 T**：大对象一律 `Box`，槽位 8 B；P0 打印 `size_of` 校准 |
| **索引（非按节点）** | `text_nodes: Vec<NodeSlot>`（文本节点索引，供 `invalidate_text_lines`/图集换代扇出）；**`image_nodes: HashMap<ImageId, SmallVec<[NodeSlot;2]>>`**、**`geometry_nodes: HashMap<GeometryId, SmallVec<[NodeSlot;1]>>`**（反向 `geometry_bindings`）、**`canvas_nodes: Vec<NodeSlot>`**；`interaction_subscribers: HashMap<InteractionState, SmallVec<[NodeSlot;4]>>`（§3.2.8 #12/#30）；`chain` 引用计数 | 每张索引在插入/删除时 O(1) `swap_remove`/`retain`，规模 ≪ 总节点；**这四张内容索引是 §3.2.8 #22/#23/#26 的唯一实现路径**；**清空规则见 §3.1.3（含 `interaction_subscribers`：按 slot 扫桶或维护 node→state 反查后 `retain`）** |
| **并入 NodeCold** | `paint`（已内联 `PaintSpec`）、`interaction`、`deps`、`measure`、`hit_shape`、`style_patch`、`bind_style`、`editable`、`a11y` | 一次 Box，见 §3.1.2 |
| **删除 / 换载体** | 见 §3.1.8 逐张去向 | —— |

**`subtree_bounds` 保留**：它是**子树包围盒**，hit-test 的逐层剪枝（`layout/hit_test.rs:410,411-422`）与删除/隐藏时的 damage 都需要它；删除它会让剪枝与 damage 同时失效。保留为稠密 `Vec<LogicalRect>`（16 B/节点，10k = 160 KB），由布局 pass 增量维护（沿用 `recompute_subtree_bounds` 语义）；**它不是 `RenderSlot.bounds`**（后者是单 chunk 内容包围盒，见 §3.2.1）。

**为什么不用 HashMap 做侧表**：`layout_cache: ahash::HashMap<NodeId, taffy::Cache>` 是最大单项（≈480 B/节点，含 408 B value + 12 B key + 控制字节 + 负载因子），且每次布局访问一次哈希（【调研】`research-node-tree.md` §1.2/§3.4）。稠密 `Vec<taffy::Cache>` 是 **408 B + 一次下标**，省 ≈72 B/节点、10k 全量布局估算 −0.2~−0.4 ms。

### 3.1.5 children 存储：per-parent segment 的 children arena

```rust
struct ChildRange { start: u32, len: u32 }        // 8 B，在 NodeHot
// NodeTree
children: Vec<u32>,      // 段布局：[cap][slot][slot]…；ChildRange.start 指向首个子 slot
                         // 段头 cap = children[start - 1]，u32，无上限
holes: Vec<(u32, u32)>,  // (start, cap) 空洞，供 compact
```

规则：

1. **capacity 在段头、类型 u32、无 255 上限**：`cap = max(len*2, 4)`，每次增长申请新段并拷贝旧内容（旧段成空洞）。**不设 per-node `children_cap` 表**。
2. **插入/删除**：段内 `memmove`（成本 = `len × 4 B`）；**不影响其它父的段**。10k 扁平树（E1/E2/E5 的 fixture，`benches/perf.rs:43-62` 的 `mount_boxes(10_000)` 把 10k 节点全挂 root）的尾部追加是 O(1)，中间插入是 40 KB memmove ≈4 µs（**一次性，不进入增量帧门禁**）。**门禁**：`mount_boxes(10_000)` 后 `children().len() == 10_000`、DFS 顺序与现状 golden 一致、在 10k 父上追加/中插/删除各 1 次。
3. **顺序语义**：段内顺序 = 兄弟顺序 = 绘制前序；`reorder_children` / `pin_tail_child`（popup 依赖尾部固定，`node/tree/arena.rs:414-450`）都退化为段内 memmove。
4. **遍历局部性**：DFS 用显式栈（`SmallVec<[(NodeSlot, u32/*段内游标*/); 32]>`），对每个父顺序读 `children[start..start+len]` —— 连续 4 B 元素，比现状「`tree.get(node)` + `children()[index]`」每子节点一次 arena 访问（`paint/pass.rs:651-655`）省 2 次访存。
5. **回收**：节点删除时把其子节点递归删除（现状语义）；`compact_children()` 仅在结构抖动阈值（空洞 > 25% 且 > 4k 槽）时调用一次，O(N)，进结构帧（不进入增量帧）。
6. **内存账**：4 B/边 + 4 B/父段头（有子节点才付）；10k 扁平树 = 40 008 B。**记账**：4 B/边 + 段头摊销 ≈2 B/节点，cap 为 u32（无 255 上限）。

> **不这么做会怎样**：现状每个有子节点的 `Node` 带 24 B `Vec` + 一次堆分配 + 一次间接跳转；paint 的子节点循环还有一次冗余 `tree.get()`（`baseline.md` §7.1 热点 1 明说「设计目标没实现」）。

### 3.1.6 是否保留「节点 = 布局树」与「RenderSlot 平行数组」

| 决定 | 结论 | 证据 |
|---|---|---|
| 节点 = 布局树（`NodeTree` 直接实现 taffy 7 个 trait） | **保留** | 1 节点 = 1 盒，无匿名盒/1:N fragment（`research-node-tree.md` §2.4）；拆独立布局树要重实现 7 个 trait（**实测 164 行**：`layout/taffy_tree.rs:111-274`）+ 几何真源迁移，而稳定帧已 0 重排（`layout/taffy_tree.rs:651-665`） |
| RenderSlot 平行数组 | **引入** | 它是「按节点遍历」与「按渲染对象遍历」都不需要 hash 的载体（`research-declarative.md` §7.1 的 L2 关键约束 1–4）；且渲染字段从 `Node` 外移正是 336 B 无余量的解 |
| 一节点多 chunk（几何分块烘焙） | **保留能力** | 现状 `Node.lanes: SmallVec<[LaneId;2]>`（`node/tree.rs:204`）；B 里节点 → 首 chunk + `subtree_chunks`。**几何按 12288 索引/块切分，块粒度与节点边界无关，但每个块仍归属该节点**（`Chunk.next` 链）；**不是「块可跨节点合并」** |

### 3.1.7 每节点内存预算（与 §2.2.3 对齐，按实测常数重算）

| 原型 | 组成 | 每节点 | 10k 总量（MiB） |
|---|---|---|---|
| 纯布局容器（默认样式、无 cold） | hot 88 + gen 4 + edge/段头 6 + cache 408 + slot 48 + computed 空槽 8 + subtree 16 + `subtree_dirty` 1 + 稀疏 8 = **587** ×1.12 | **≈657 B** | **6.27 MiB** |
| 有 paint 的叶子（默认布局样式） | 上 + cold **248** + chunk 头 104 + payload 96 + order 8 = **1043** ×1.12 | **≈1.17 KB** | **11.1 MiB** |
| 有 paint 的叶子（自有布局样式，常见） | 上 + cold **808**（`PaintedOwned`，含内联 `Style`）= **1603** ×1.12 | **≈1.79 KB** | **17.1 MiB** |
| 文本节点（自有样式，20 字形） | 上 + cold **840**（`TextOwned`：文本载荷 232 + `Style`；**无 `PaintSpec`**）= **1635** ×1.12 | **≈1.83 KB** | **17.5 MiB**（共享布局可摊薄） |
| **混合页面（30% 文本、50% 默认样式、20% 自有样式）** | 加权（0.3×1831 + 0.5×1168 + 0.2×1795）= **1492 B** | **≈1.46 KB** | **14.2 MiB** |
| 50k 混合 | 同上 | ≈1.46 KB | **71.1 MiB** |

**内存不变量**：

- `INV-M1`（生效阶段 **P3a**）：**纯容器 10k**（P0 新夹具 `mount_containers_10k`：默认样式、无 cold、无 paint）≤ **12.5 MiB**（模型 6.27 MiB；`f=1.30` 端点 7.3 MiB）。**夹具对象写死**；
- `INV-M1b`：**painted 叶子 10k**（现有 `benches/perf.rs` 的 `mount_boxes(10_000)`，每节点 `.paint(background)`）≤ **13.0 MiB**（模型 **11.1 MiB** @`f=1.12`；`f=1.30` 端点 **12.9 MiB**）——纯容器夹具与 painted 夹具分开登记，不共用一条阈值；
- `INV-M2`（生效阶段 **P3a**）：混合场景（G1 工作区 4 pane）每节点 ≤ **1.8 KB**、10k ≤ **17 MiB**（模型 1.46 KB / 14.2 MiB；`f=1.30` 端点 1.69 KB / 16.5 MiB，**两个端点都在门禁内**）；
- `INV-M3`：文本节点 ≤ **2.2 KB/节点**（模型 1.83 KB），且**同字形数下 1k 与 5k 的每节点差值 ≤5%**（不随总量上升）。P2a 阶段只要求「文本相关内存（`TextSlot` + 每节点文本对象）≤0.6 KB 且 1k/5k 差值 ≤5%」；
- `INV-M4`（生效阶段 **P3a**）：50k 混合 ≤ **85 MiB**（模型 71.1 MiB；`f=1.30` 端点 **82.6** MiB = 1732 B×50 000 / 2²⁰）；
- `INV-M5`：`MemoryReport` 必须报「高水位 / 当前 / 各表容量利用率 / 每个窗口的合计 / **分配次数分项（cold/Aux/chunk）**」，且空闲帧收缩（§3.1.3）后高水位下降可观测；
- `INV-M6`：**每节点分配次数 ≤1.5 × 节点数**（建树期）；`NodeHot` ≤ **84 B**（实测，`size_of` 断言）。**验收进 §4.4 P3a**。

> **算术**：`NodeCold` v3 把 `Style`/`TextContent`/`TextSlot` 内联进 cold、9 个可选字段合并为 1 个 `NodeAux` ⇒ 分配次数 = **1.0（混合原型的三种组成——纯容器记 0、painted 与文本节点各 1 次 cold——按 §2.2.3 的 30/50/20 加权时，有 cold 的节点比例 = 1.0）+ `Aux`（只对有绑定/a11y/自定义 measure 的节点，实测 10–20%）≈ 1.0–1.2**，**≤1.5× 且有 ≥20% 余量**。两个 `f` 端点都写在每条 `INV-M*` 内，**门禁只用绝对值**：P0 若实测 `f >1.30`，按 §6.2 #14 上报 Q2 重开，**不得静默改门禁**。

**可选压缩杠杆（保留为可选，不再是门禁前提）**：① `taffy::Cache` 稀疏化（`display:none` 子树不分配）**−0.2~−0.4 MiB@10k**；② `RenderSlot` 无绘制节点紧凑 32 B 变体 **−0.16 MiB@10k**；③ `subtree_bounds` 只在有子节点的节点分配 **−0.06 MiB@10k**；④ `PaintSpec` 已内联 **−0.15 MiB**。**触发条件**：P3a 末若 G4/G6 实测 > 门禁 80% 则 P3a **必须**开启 ①③。按 v3 模型 `f=1.30`：G4 = 13.9/16 = **87%**、G6 = 19.8/22 = **90%**、G1(5k) = 8.3/8.5 = **98%**（G1 门禁已按 §4.2.2 拆成 3k/5k 两档）⇒ 杠杆从「必须」降为「可选」。

**与现状对照**：现状 10k = 37.0 MiB、50k = 159.5 MiB、文本 1k = 7.8 KB/节点 → 5k = 15.1 KB/节点（`baseline.md` §5.1）。B 的目标是 **−59% 总量**，文本节点 −75%~−87%。

### 3.1.8 删除清单（字段/侧表）

| 删除 | 位置 | 迁移到 |
|---|---|---|
| `Node.id`、`Node.parent`、`Node.children: Vec<NodeId>` | `node/tree.rs:182-184` | 槽位即 id；`parent`/`ChildRange` 进 `NodeHot` |
| `Node.style: Box<Style>`、`style_patch`、`bind_style`、`measure`、`hit_shape`、`layout_override`、`focus`、`paint`、`content_offset`、`text_bind`、`text_measured_size`、`text_content_width`、`damage`、`lanes`、`deps`、`reads`、`dirty`、`interaction`、`lane_offset` | `node/tree.rs:181-211` | `NodeHot`（dirty/chain/layout/local）+ `NodeCold`（其余） |
| `Node.paint_opacity` | `node/tree.rs:210` | **P6a-3b 已删除**：palette chunk 的 α 只经 `EffectNode`/palette（chunk 图元恒按 α=1 发射）；screen-baked chunk 的烘焙 α 记在 `Chunk.baked_alpha` 作为 chunk 内容键（复用判据 = `chunk.chain` + `chunk.baked_alpha`），不再回写 `Node` |
| `layout_cache: ahash::HashMap<NodeId, taffy::Cache>` | `node/tree.rs:433` | `Vec<taffy::Cache>` |
| `baked_screen_bounds` | `node/tree.rs:438` | **保留侧表**（P6a-3b 现状）：screen-baked chunk 的旧设备 bounds 参与 damage/reuse；不放进 `Chunk` |
| `painted_extents` | `node/tree.rs:439` | `Chunk.painted_bounds_local`（paint 写，含阴影/AA 外扩） |
| `popup_transforms` | `node/tree.rs:440` | 三拆分：`PopupFx{opacity,scale}` → S1（`EffectNode`/`TransformNode`；**`opacity` 不是直接写 `alpha_local`，而是 `alpha_local` 的一个因子**，与 `StylePatch.opacity` 相乘，见 §3.3.1）；`PopupHit{offset,blocked}` → L1（`NodeHot.flags` + `NodeInteraction`）；`pivot` → L1（settle 状态） |
| `paint_scales` | `node/tree.rs`（13 侧表之一） | **保留侧表**（P6a-3b 现状：scale/pivot 是 chunk 复用键）；烘焙 α 由 `Chunk.baked_alpha` 承担 |
| `scroll_slot_of` | 同上 | **`Chain.scroll: ScrollId`** |
| `Primitive::Clip(ClipOp)` 与 push/pop 栈 | `paint/primitive.rs:14-24`（B1 前 9 变体之一） | **已删除（B1，AD-086）**：clip 改 `ClipPalette` + `ClipNode` 平表（§3.2.3、§3.3.4）；`rg` 断言见 §3.7.4 |
| `Node.lanes` 的 `SmallVec<[LaneId;2]>` | `node/tree.rs:204` | `RenderSlot.chunk_head` + `Chunk.next` |
| `subtree_bounds` | —— | **不删除**（保留为稠密侧表，§3.1.4） |
| `tin/tout` 与消费者索引 | 候选方案（否决） | **不引入**（§3.3.7，改用子树解析 + 覆盖早停） |

## 3.2 渲染数据：RenderSlot / chunk / 属性链 / order

### 3.2.1 RenderSlot（48 B，按 slot 稠密）

```rust
struct RenderSlot {                  // 48 B
    chain: ChainId,                  // 8  该节点内容的属性链（{index, generation}）
    chunk_head: ChunkId,             // 8  首个 chunk（多 chunk 用 Chunk.next 链）
    bounds_local: LogicalRect,       // 16 内容包围盒，**节点局部逻辑坐标**（paint 写；damage/culling 经 palette 变换）
    subtree_chunks: u32,             // 4  **含自身**的子树 chunk 数（= own_chunks + Σ 子节点 subtree_chunks；order splice 锚点）
    own_chunks: u16,                 // 2  **本节点自己的 chunk 数**（chunk_head 链长度缓存；≤u16::MAX，超出即视为 >4 万 chunk 的异常并走 full）
    flags: RenderFlags,              // 4  Reusable / IsGroupRoot / ForceRepaint / HasCanvas / Hidden / NoDraw / ClipBaked…
    order_pos: u32,                  // 4  own chunk 区间起点；own_chunks == 0 时 = 子树起点（§3.2.1 规则）
    _pad: u16,                       // 2  对齐
}
```

- **「无绘制节点」不特殊化**：`render_slots` 全量稠密 48 B（`flags` 含 `NoDraw`），因为「节点→是否绘制」的判定在 paint 热路径上，一次下标比 `Option` 分支更稳；48 B × 10k = 480 KB，已在 §3.1.7 的预算内。稀疏与稠密两套写法不能并存，此处**只保留稠密**；可选压缩见 §3.1.7。
- **`bounds_local` 不是设备包围盒**：设备坐标由 palette 在「damage 计算/剔除」时现算（`transform palette × scroll`），避免「scroll/transform 只改 palette 而 bounds 是旧值」导致的欠绘制与漏 damage。**编码器不得写 L2**（INV-D2）；它自己的设备包围盒只存在于合成线程的 `FramePlan` 副本里（不参与 damage）。
- **`order_pos` 按 `own_chunks` 分两种语义**：`own_chunks > 0` ⇒ **本节点自己的首个 chunk 在 order 中的下标**；`own_chunks == 0`（`NoDraw` 的纯布局容器 / 无 paint 节点）⇒ **本节点子树在 order 中的起点**（即其首个子节点的插入点；首次插入子节点时由结构 pass 写 `order_pos(P) = 锚点(P,0)`，此后随 tail `±delta` 维护）。`debug_assert!(own_chunks > 0 || order_pos(N) == 子树起点(N))`；无 paint 的 wrapper 动态插入/删除子节点 + reorder 是 E6/P3d 的固定用例。`subtree_chunks` 维护成本 O(depth)；`own_chunks` 是 `chunk_head` 链长度的缓存（发射/释放 chunk 时 ±1）。
- **删除 `RenderSlot.version`**：delta 的版本比较以 `Chunk.version` 为唯一真源（§3.2.2 规则 1「`SceneDelta` 携带 `(ChunkId, version, Arc)`」），`RenderSlot` 上没有第二个消费者；保留两个版本号必然出现「只 +1 一个」的漏更新。腾出的 4 B 用于 `own_chunks`（u16）+ 对齐。
- **多 chunk 时 `bounds_local` 的含义**：**节点局部逻辑坐标**下、该节点**全部 own chunk** 的并集（不是「首 chunk 的局部坐标」）；整子树的可见包围盒用 `subtree_bounds`（§3.1.4），两者不是一件事。

### 3.2.2 Chunk（带版本与代际的可复用绘制块）

```rust
struct Chunk {                                    // 104 B
    payload: Arc<[Primitive]>,                    // 16  图元（chunk 局部逻辑坐标，INV-D3）
    batch: BatchKey,                              // 8   { kind: u8, tex_page: u8, chain_kind: u8, mutability: u8, flags: u32 }
    chain: ChainId,                               // 8
    version: u32,                                 // 4   内容版本（delta 比较）
    generation: u32,                              // 4   代际（INV-D15；槽复用 +1）
    structure_epoch: u32,                         // 4   创建/结构版本（缓存组失效键）
    glyph_atlas_epoch: u32,                        // 4   生成时使用的图集世代（**仅 flags.HasGlyphs 的 chunk 参与比较**，§3.2.2 规则 5）
    op_count: u8,                                  // 1   本 chunk 的 op 数（`Channel` 重判的聚合输入，§3.3.1；+1 B 后仍 104 对齐）
    canvas_generation: u32,                        // 4   Canvas 内容世代（仅 HasCanvas chunk 有意义）
    next: ChunkId,                                 // 8   同节点多 chunk 链
    bounds_local: LogicalRect,                     // 16  内容包围盒（chunk 局部）
    painted_bounds_local: LogicalRect,             // 16  含阴影/AA 外扩的包围盒（damage 用）
    baked_alpha: f32,                              // 4   烘焙进图元颜色的 α（palette chunk 恒 1.0；screen-baked chunk 参与复用键）
    flags: u32,                                    // 4   ScreenBaked / ClipBaked / HasGlyphs / Reusable…
}
```

规则（INV-D3/D4/D15 的落地）：

1. **chunk 是 delta 的最小单位**：`SceneDelta` 携带 `(ChunkId, version, Arc<[Primitive]>)`；未变 chunk 不发。现状是「每变更 lane 一次 `Arc::from(primitives.to_vec())`」（`render/delta.rs:288`）⇒ **每帧拷贝 80 B×图元数**；B 里 chunk 内容 `Arc` 直接克隆（引用计数 +1），**0 字节拷贝**。
2. **chunk 严格按「节点归属」切分**：一个节点拥有 1..N 个 chunk，用 `chunk_head` + `Chunk.next` 链表达；**chunk 不跨节点合并**（`order_pos`/`subtree_chunks`/`painted_bounds_local`/`removed_chunks`/damage 全部以节点子树为锚点，跨节点合并会迫使这些结构降级为「chunk 区间 + 节点→chunk 起始偏移」两级形态）。**批处理键（kind/纹理页/chain 类别/可变性）只用于 §3.5.2 的 op 合并**，不参与 chunk 切分——静态几何（`Geometry`）与每帧变动内容仍通过 `mutability` 分组隔离在同节点的不同 chunk 里（避免「静态文本 88 个顶点被反复上传」，Qt 官方例子，`research-declarative.md` §4.3）。
3. **代际 id**：`ChunkId = {index: u32, generation: u32}`，释放后槽位延迟 ≥3 帧（`MAX_FRAMES_IN_FLIGHT`）复用且 generation +1；`SceneDelta.absorb` 必须做**代际校验 + 按 slot 的 O(n+m) 合并**（§3.6.2），杜绝「旧 delta 配新 buffer」。
4. **不可变**：`payload` 一旦发布不再修改；内容变化 = 新 `Arc` + `version+1`。这让「上一帧 chunk 列表」天然可保留（Blink 的 display item cache / subsequence cache 语义，`research-web.md` §7 第 1 条）。
5. **`glyph_atlas_epoch` 只对含字形的 chunk 生效**：`GlyphQuad` 的 `page/uv` 只在同一图集世代内有效；**仅当 `flags.HasGlyphs` 时**才比较 `Chunk.glyph_atlas_epoch != App.atlas_epoch` ⇒ 该 chunk 进 `dirty_chunks`（发射时重解析 UV）。非文本 chunk 的该字段恒为 0、**不参与比较** ⇒ 一次页表换代只重发射「含字形的 chunk」（由 `text_nodes` 索引扇出），不会让 10k 个非文本 chunk 全部过期。**E17 的规模写死为「10k chunk 中 1k 文本」**（§4.2.1），并带两条子断言：① 该帧进 `dirty_chunks` 的**恰好是那 1k 个 `HasGlyphs` chunk**；② **9k 个非文本 chunk 不进 `dirty_chunks`**（`dirty_chunks.len() == 1000`）。
6. **screen-baked 白名单**：`Primitive::Canvas` 与 `GeometryDraw`（`paint/pass.rs:574,874,958` 按设备 scale+偏移烘焙）保留烘焙，但必须写 `flags.ScreenBaked` + `Chunk.baked_alpha`（图元颜色里实际乘过的 α，palette chunk 恒 1.0）；chunk 复用键 = `chunk.chain` + `chunk.baked_alpha` + `paint_scales` 侧表，其**祖先组的 scale/α 变化**不走 palette 快通道，而是强制重发射该 chunk（§3.2.4）。

### 3.2.3 属性链：Transform / Clip / Effect / Scroll + Chain + 调色板

```rust
struct Chain { transform: TransformId, clip: ClipId, effect: EffectId, scroll: ScrollId }  // 32 B，interned，各 id 8 B
struct TransformNode { parent: TransformId, translate: Vec2, scale: f32, origin: Vec2 }     // 24 B
struct ClipNode { parent: ClipId, rect: LogicalRect, radii: [Px; 4], flags: u8 }             // 40 B
struct EffectNode { parent: EffectId, alpha_local: f32, channel: Channel, flags: u8,
                    content_bounds_local: LogicalRect, content_epoch: u32, target: TargetId,
                    op_count: u16, subtree_op_count: u16, overlap_epoch: u32 }  // 48 B（其中 8 B 由原对齐余量吸收）
struct ScrollSlot { offset: LogicalPoint, viewport: DeviceRect }                             // 已有语义（render/delta.rs:525）
```

- **Chain 是 interned 的**：`HashMap<Chain, ChainId>` 在 paint 建链时去重；同 clip/同 effect/同 scroll 的兄弟共享一个 Chain ⇒ 编码器按 chain 分组能天然合批。`Chain`/各 id 带代际（INV-D15），arena 语义与 `Chunk` 相同。
- **属性值可变、id 稳定**（这是滚动/alpha 能 O(1) 的关键）：滚动只改 `ScrollSlot.offset`，组 α 只改 `EffectNode.alpha_local`，弹层位移/缩放只改 `TransformNode.translate/scale`。**chain 表本身不变**，因此不需要「组/滚动变化 → 强制 order 重建」。
- **调色板（palette）由 UI 侧在 paint 末尾重建（INV-D18）**：
  - `TransformPalette: Vec<Mat2x3>`（`transform_id → 累计设备变换`），重建 O(#transform)；
  - `ClipPalette: Vec<ClipItem>`（`clip_id → **预合成后的单条** `ClipItem`：矩形取交、圆角取最内层圆角 + 保守矩形，带 `rounded_approximate` 位），重建 O(#clip)。**这是「clip 通道 ≤56 B/px」的实现机制**；
  - `EffectPalette: Vec<EffectAlpha>`（`effect_id → { local: f32, linear_up: f32 }`），重建 O(#effect)。
- **α 的第三个值**：`EffectAlpha` 存**两个**累乘量，其余全部由它们推导，**不存「到根的有效 α」**：

  ```
  local(G)     = clamp01( StylePatch.opacity.unwrap_or(1) × PopupFx.opacity.unwrap_or(1) )   // 本组自身 α，永不累乘
  linear_up(G) = Π local(L)  for L 是「本组之上的 Linear 组」，路径从 G.parent 向上、
                 到第一个 Layer 组（不含）为止；若 Path 上没有 Layer 组，则到 root（含）
  // 两条派生公式：
  α_content(E)    = 1                              if E.channel == Layer      // 层内容相对本层 α=1 发射
                  = local(E) × linear_up(E)        if E.channel == Linear     // 层内 Linear 连乘 × 自身 local
  α_composite(E)  = local(E) × linear_up(E)        // 施加给 Layer 组 E 的合成 quad（唯一使用 alpha_local 的地方）
  // 等价写法：linear_up(Layer) := 1（层之上的 Linear α 只进 α_composite，绝不进层内容）
  ```

  - **两条公式就是「每个组 α 恰好出现一次」的可执行形式**：`Layer` 组的 `local` **只**出现在 `α_composite` 里（层内容的 `α_content` 恒为 **1**，即**既不含本层 α、也不含层之上任何 Linear α**）；`Linear` 组的 `local` **只**出现在 `α_content` 里（它没有合成 quad）。⇒「Linear(0.5) → Linear(0.5) → op」的 `α_content = 0.5×0.5 = **0.25**（A16）；「wrapper Linear 0.5 → Layer 0.5 → op」的层内容 `α_content = 1`、合成 `α_composite = 0.5×0.5 = **0.25**（A11/A2）。
  - **层之上的 Linear 组只进 `α_composite`，绝不进层内容的 `α_content`** —— 若写成 `α_content = linear_up(E) × (local if Linear else 1)`，在 `E` 本身是 `Layer` 时仍返回 `linear_up(E) ≠ 1`，于是 wrapper(0.5)→Layer(0.5) 得 **0.125**（期望 0.25）、A3 得 **0.0625**（期望 0.125）。因此 `α_content` 写死为分支式：**拥有组是 `Layer` ⇒ `α_content ≡ 1`**。
  - 重建只在对应 `*_epoch` 变化时发生；**增量重建**：只重算「脏 transform/clip/effect 子树 + 其下游」按深度序一次；**`Linear` 组 α 变化时「下游」= 到最近 Layer 边界为止的嵌套组的 `linear_up`**（§3.3.2 的 O(#组内 op + 下游组) 成本）；`FrameProfile` 记录 palette 重建节点数。
- **palette 的跨线程传输**：palette 用**双缓冲 + 基代 + 变更区间**传输 —— `PaletteDelta { base_epoch: u32, buffer: u8, transform/clip/effect: SmallVec<[Range<u32>; 4]>, full: bool }`：① **单 `Range` 表达不了散点脏集**（palette id 来自 interned 表 + free list，「只重算脏子树 + 下游」产生的 id 不连续，多区间合并会退化为全量、单区间会漏更新）；② **`base_epoch` 是丢弃/合并的判据**（与 `order_base_epoch` 同规则）：`absorb` 遇到任一侧 `base_epoch` 不连续 ⇒ 本帧改发全量并置 `full`；③ **`buffer` 身份**：消费端据此决定读第几份缓冲；3 帧 in-flight 下若某端必须 ping-pong，缓冲数按 Q12 的 `layer_targets_doubled` 口径（默认 2 份 + 全量兜底）；④ 属性帧只发「变更区间 + 新值」（写入另一份缓冲，切换指针），`INV-ALLOC-1` 的「0 次堆分配」靠**复用同一对缓冲**保证（`Vec::clear` 不释放容量）；只有首帧/`full` 才发全量快照。**读侧永远只读一份**（INV-D18），因此不需要 `Arc` 换新，也不需要每帧 clone。
- **深度上限**：`MAX_CHAIN_DEPTH = 16`；clip 链深 ≤8（现状）。超限**不 panic**：`Chunk.flags |= ClipBaked`，clip palette 跳过已烘焙项（图元的 clip 已烘焙进几何），并计入诊断。P0 增「最大链深实测」。
- **`EffectPalette` 不存累乘到根的 α**；「到根的有效 α」只用于诊断（`FrameProfile` 的 `alpha_effective_max`），不参与渲染。

> **不这么做会怎样**：B1 前 clip 是 lane 内的 `Clip(Push/Pop)` 图元 + `ClipContext` 栈（`paint/pass.rs:526-537`），同一个 clip 在每条 lane 里重复录 push/pop；opacity 是逐图元乘（`paint_opacity`）；scroll 是每 lane 一个 `u16` 槽位（还会静默饱和，`paint/scene.rs:55-61`）。三者都无法「只改属性不重发射」。

### 3.2.4 chunk 内容坐标系不变量（外提分期与唯一通道）

| 期 | 外提的坐标/属性 | 通道 | 收益 | 风险 |
|---|---|---|---|---|
| **P3b/P3d（必做）** | scroll offset（已有）、**弹层 offset/translate** | `ScrollSlot` + `TransformPalette` | 滚动/弹层位移不重发射 chunk | 低：`total` 平移现状是 `paint/pass.rs:543-549` 的纯平移，数学等价 ⇒ **P3b/P3d 的「像素 golden 零 diff」成立** |
| **P4b（必做）** | 组 α（层内容与合成）、**弹层 scale** | `EffectPalette`（Linear 组）+ 合成 quad 的 α（Layer 组）+ `TransformPalette`（scale） | 组动画零重发射 | 中–高：现状 scale 是**逐图元 CPU 烘焙**（`paint/pass.rs:290-362`：Quad.bounds/圆角/边框、Shadow.rect/blur、Image.bounds、每个 glyph 的 position+size、Clip 矩形+圆角、Path/Geometry transform、Canvas 整棵 `scale_canvas`）⇒ 走矩阵后字形/阴影/圆角是「位图拉伸」而非「重算尺寸」，**像素必然有可解释差异**。因此 scale 外提与「零 diff」不能同阶段：它随 P4b 的语义基线一次性重建（R15 的逐块解释），**P4b 的 golden 不再要求零 diff**|
| **P6b（Q14=B 裁决：必做）** | **layout translate**（节点在父坐标系中的位置）也外提到 `TransformNode` | `TransformPalette` | resize/布局移动不重发射图元；全量帧从「发射 10k 图元」降到「patch 10k transform」 | 中高：AA 边缘/子像素定位/DPR 需逐像素对齐；只对 `Quad/Image` 开放，文本/几何仍按位置烘焙；**排在 P6b ④，前置 = P6a 三端统一 golden**（§6.2 第 9 条） |

**P3d/P4b 的坐标系规则（写死）**：

- `Primitive` 的坐标 = 「相对本 chunk 的 chain 局部原点」；编码器施加 `TransformPalette[chain.transform]`。
- scroll 偏移不进图元：`ScrollSlot.offset` 由编码器的 transform palette 施加（**替代**现状「每 lane 一个 scroll 槽 + 编码器减偏移」）。
- **组 α 不进图元**：`α_content`（= `linear_up × local`，仅 `Linear` 组）在发射期乘进颜色；`Layer` 组的 α 只在合成 quad 上乘一次（`α_composite`，§3.2.3）。
- **`scale` 的唯一施加点 = TransformPalette（编码期）**：普通 chunk 内容与**层的合成 quad** 都经 `TransformPalette` 变换；**层 target 用固定分辨率 + 尺寸桶**，桶 = `content_bounds_local` 取整到 64 px，**与 scale 无关**（scale 只影响合成 quad 的变换）；因此 **`scale` 动画永不重画层内容，也永不换桶**。`FrameOp::Layer` 的字段集**只在 §3.5.2 定义一处**（`{effect, chain, layer_base, bounds}`），本节及其它章节**只引用名字、不重复字段列表**。
- **层内容空间**：`Primitive` 恒在 **chunk-local**（本条第一行）；层 pass 用 **rebase palette** `T_layer(i) = inverse(T[layer_base]) × T[i]` 把它变到 **layer-local**；**层链及以上的 transform/scroll/clip 只由合成 quad 施加一次**（`T[layer_base]` / `ClipPalette[layer_base]`）。三者的唯一性见 §3.3.4 契约表。与 §3.2.8 #17/#18 一一对应：**#17 层内 scroll（坐标变 ⇒ 重画层内容）；#18 层外 / `layer_base` 自身 scroll（只动合成变换）**。
- D3 断言：若 `Primitive` 坐标出现 device 像素（经坐标空间类型区分：`Primitive` 只用 `LogicalPx` 局部坐标类型），编译期就挡住；唯一例外是 `flags.ScreenBaked` 的 Canvas/Geometry（见 §3.2.2 第 6 条）。**P3b/P3d 期间被 popup scale 烘焙的图元不属于此白名单**——因为 scale 外提已移到 P4b，P3b/P3d 不做 scale 外提，`INV-D3` 与阶段计划不再冲突。

### 3.2.5 稳定 order（增量插入/删除而非全树重建）

- `order: Vec<ChunkId>`（**8 B/chunk**，INV-D15 的 `{index, generation}`），语义 = Blink 的 display item 顺序（完整前序）。`RenderSlot.order_pos` 记录本节点首 chunk 的位置，`own_chunks` 记录本节点 chunk 数，`subtree_chunks` **含自身**（`= own_chunks + Σ 子节点 subtree_chunks`）。
- **splice 锚点算法**：所有公式都基于「`order_pos(N)` = N 的首 chunk 在 order 的下标」且 `subtree_chunks` **含自身**。设父 P、插入位置 i（0-based，插入后成为第 i 个子节点）：

  ```
  锚点(P, i) =
      i == 0            → order_pos(P) + own_chunks(P)                       // P 自己的 chunk 先于其全部子
      i == len(P)       → order_pos(P) + subtree_chunks(P)                   // 纯尾部追加（O(1) 追加，无 memmove）
      0 < i < len(P)    → order_pos(P[i-1]) + subtree_chunks(P[i-1])         // 前一个兄弟的子树之后

  插入子树 S（count = subtree_chunks(S)，i = 插入位置）:
      insert_range(锚点, new_chunks(S))                                       // 结构 pass 按「父先于子」发射，一次 splice
      对 P 及全部祖先: subtree_chunks += count                                // **只沿父链 ±**（O(depth)）
      对**所有 order_pos > 锚点**的节点（= 插入点之后的兄弟及其子树，tail 区间批量 +delta）: order_pos += count
      若 own_chunks(P) == 0 且 i == 0 ⇒ order_pos(P) = 锚点（NoDraw 父的首个子节点，§3.2.1）

  删除第 i 个子节点 S:
      锚点 = 锚点(P, i)                                                       // **删除首子也有公式**（i==0 分支）
      remove_range(锚点, subtree_chunks(S))
      对 P 及全部祖先: subtree_chunks -= count
      对**所有 order_pos > 锚点**的节点: order_pos -= count（tail 区间批量）

  重排（reorder_children / pin_tail_child）:
      1) 对「被移动的最长连续段」逐个节点做 remove_range（记录其 chunk 序列到 scratch）
      2) 按新顺序逐段 insert_range（同一父的连续插入合并成一次 splice）
      3) 段内 memmove 语义与现状一致；被移动段之后的所有 order_pos 用 tail +delta 批量修正

  隐藏（visible=false 且 subtree_visible_override=false）:
      **chunk 留在 order 里**，RenderSlot.flags |= Hidden；编码器跳过 Hidden chunk；subtree_chunks **不变**
      （这是写死的选择：若把 Hidden chunk 移出 order，锚点公式必须改成「可见子树 chunk 数」，
       与删除/插入的计数口径分裂；保留在 order 里让「隐藏↔显示」= 位翻转，O(子树) 且不改 order）
  ```
- **一帧内多次结构变化**：先收集 `structure_dirty`，在结构 pass 中按 **「父先于子」（top-down）** 执行；同一父的连续插入合并成一次 splice；`order_epoch += 1`，`order_pos` 只对本帧受影响区间重算（其余靠 tail 批量 +delta，O(尾部) u32 加法）。
- **代价【算术】**：10k chunk × 8 B = 80 KB，一次 memmove ≈8 µs（10 GB/s 量级）；tail `order_pos` 批量 +delta ≈4 µs。对照现状 `rebuild_order_only` 的 10k DFS（`tree.get` + 遍历子节点 + push）≈0.2–0.3 ms（`research-node-tree.md` §4.3 估算）⇒ **快 25–75×**。
- **delta 的 order 形态**：结构帧发 `order_splices: SmallVec<[(u32 /*at*/, u32 /*insert_len*/, u32 /*remove_len*/); 8]>` + **`order_base_epoch: u32`**；合成线程按序应用，且**只在 `order_base_epoch` 与本地 epoch 连续时应用**。三条硬规则：① 一个 delta 被 `absorb`/丢弃后，编码端的 order 与 UI 侧不再连续 ⇒ **本帧改发全量 `Arc<[ChunkId]>` 并置 `full`**；② `absorb` 遇到「任一侧含 `order_splices`」时**禁止合并**，直接发全量（位置型增量不可合并）；③ 首帧/`full_damage` 发全量（80 KB 拷贝一次性）。**反向门禁**：「人为丢掉一个 delta 后像素必须与不丢一致」进 §5.4。E6 的预算已含 splice + order 增量。
- **结构帧的 damage**：splice 前后受影响的 order 区间 → 旧∪新 `painted_bounds_local` 经 transform palette 变换后求并；不可靠时 `full_damage`（INV-D12）。
- **删除/隐藏的旧 bounds 来源**：释放 chunk 前把 `(ChunkId, painted_bounds_local, chain)` 推入 `removed_chunks`；结构 pass 先用旧 palette 把它变换成设备矩形并入 damage，再释放。绝不允许「先释放后算 damage」。

**为什么不用「order key + 排序」**：排序 10k u64 每结构帧 ≈0.3–0.5 ms【估算】，且插入要处理 key 耗尽重排；splice 的 memmove 更简单、常数更低（AGENTS §1.2 简单优先）。

### 3.2.6 按 dirty list 驱动 paint（不再从 root 遍历）

**paint 入口（替换 `window/paint.rs:131-241` 的 `PaintPass::run` 形态）**：

```
1. 收脏：dirty_bind → refresh_styles；**dirty.STYLE → resolve（继承，P4a 起；§3.3.7）**；
          dirty_layout → taffy；text_dirty → refresh_text
          （沿用现有 pass 顺序，见 baseline §1 的 21 个阶段；B 只改「怎么走」不改「有哪些 pass」）
2. 结构：structure_dirty 非空 ⇒ 显式 DFS（受影响子树，显式栈，**父先于子 / top-down**）：
          分配/释放 RenderSlot、重建 chunk 头、splice order（§3.2.5 锚点）、写 damage、维护 subtree_chunks
          **同时处理「chunk 集合变化」**（节点从无绘制→有绘制 或反之，含 α 跨 0 / 零面积 / Canvas 变空）：
          创建/释放 chunk + order splice + subtree_chunks ±1 + removed_chunks 快照 + damage 旧∪新
3. 发射：for chunk in dirty_chunks.drain(..)：
          - 读 NodeHot + NodeCold + computed + TextSlot
          - 发射 Primitive 到新 Arc（复用 scratch，见 §3.2.7）
          - version += 1；把 (chunk, version, Arc) 推入 delta
          - damage += 旧 painted bounds ∪ 新 painted bounds（经当前 palette 变换）
4. 属性：if transform/clip/effect/scroll epoch 变 ⇒ 增量重建对应 palette；damage += 受影响 chunk 的旧∪新
5. palette 快照：把本帧 palette 的**变更区间**打包进 delta（只读，INV-D18；全量只在首帧/full）
6. 编码：交给合成线程（§3.6）
```

**关键点**：

1. **发射不需要祖先上下文**：
   - **P1 阶段**：尚无 chain。脏列表的每一项携带**祖先上下文快照** `PaintCtx { hidden, clip_depth, clip_rects[≤8], opacity, scale }`，在标脏时沿父链上溯 O(depth)（depth ≤64）一次性算出并缓存在 `dirty_roots` scratch 里；`paint_node` 不再从 root DFS，也不再 `for 0..child_count`。语义与现状**逐字节一致**（含逐图元 α 与 Canvas 例外）。
   - **P3d 阶段**：`Chain` 就位后**删除 `PaintCtx` 快照**（几何/裁剪/可见性改由 chain + palette 提供绝对值），但 **`Node.paint_opacity` 与 `inherited_opacity` 的等价载体必须保留到 P4b**：P3d 的 `Chain.effect` 槽为 `EffectId::NONE`，发射期按「沿链的 effect 段为空 ⇒ 取逐图元 `paint_opacity`」施加 α，**α 变化标 `PAINT` 并沿子树重发射（= 现状语义）**。因此 P3d **不启用** §3.2.8 #2/#15 的 `EFFECT_FX`「不重发射」通道（该通道 P4b 才生效，见 §3.2.8 的生效阶段列）。
   - 若 P3d 删 `PaintCtx` 且依赖 palette 提供 α，而 `EffectNode` 要到 P4b 才存在，则 P3d→P4b 之间组 α 会失效或 golden 变红（阶段内语义回退）；因此 **`paint_opacity` 保留到 P4b**（`§5.5` 的 P3d 行写明「α 变化路径 = 现状（子树重发射）」）。**时点**：P4b 起 **Windows 路径停用** `paint_opacity`（mac/Linux 的现状逐图元 α 路径持续到 **P6a**）；字段删除 = **P6a**（唯一真源 §5.2 P4b/P6a）。
2. **可见性剪枝**：`visible=false` 且 `subtree_visible_override=false` ⇒ 结构变化时整棵子树「批量隐藏」：显式 DFS 把子树内 RenderSlot 标 `Hidden`（O(子树) 一次，但只在**变化帧**发生），之后稳定帧不访问。**Hidden 的 chunk 留在 `order` 里**（§3.2.5）。
3. **`paint_scanned` / `paint_emitted` 两个计数**：`paint_scanned` 统计「发射循环实际访问的 chunk/slot 数」，`paint_emitted` 统计真正发射的 chunk 数；门禁断言 `paint_scanned ≤ 2 × dirty_chunks`。只统计 `paint_visited`（在 `paint_marked` 剪枝之后）会**掩盖** O(N) 回归。
4. **深度序**：发射本身不依赖深度（chain 已解析）；结构 pass 恒为**父先于子**（top-down），与 §3.2.5 的锚点顺序一致。

> **不这么做会怎样**：现状 `paint_node` 即使有 `paint_marked` 闸门，仍在每个被访问节点上 `for 0..child_count`（`paint/pass.rs:651-669`），10k 扁平树单点修改 = 1 万次「取子节点 + 递归调用 + 早退」= 74.8 µs。

### 3.2.7 分配与 scratch

- 发射器持有 `PaintScratch`：`Vec<Primitive>`（按 chunk 大小复用）、`SmallVec<[Primitive; 16]>`、`Vec<ClipItem>`、`Vec<GlyphQuad>`；每次发射 `clear()` 不释放容量。
- **分配不变量**：
  - 术语写死：**重编码** = 重建实例结构（op 表重建、实例数变化）；**patch** = 原地改颜色/变换字段的字节写（实例数不变）。
  - `INV-ALLOC-1`：**属性帧**（只改 palette：scroll/α/translate/scale/颜色 patch）= **0 次堆分配**，且 **patch 上传字节 ≤ 脏 op 的颜色/变换字节数**（新增 `FrameProfile.color_patch_bytes` 与 `instance_bytes_patched`）；**不写「0 字节上传」**——颜色 patch 的物理含义就是往实例缓冲写字节，"不重编码"与"不上传"不能同时为真。
  - `INV-ALLOC-2`：**内容帧** = 每个脏 chunk **恰 1 次** `Arc<[Primitive]>` 分配（新内容不可避免），其余 0 分配（scratch 复用）；
  - `INV-ALLOC-3`：每帧 `allocs ≤ dirty_chunks + 8`（固定 8 为 delta/order/palette 的常数项），由计数分配器断言。
  - **`ChunkDelta` 增 patch 通道（写死）**：`patches: SmallVec<[ColorPatch; 16]>`（`{chunk, op_range, channel_mask, color}`）与 `transforms: SmallVec<[TransformPatch; 16]>`；它们**不进 `chunks` 列表**（不触发 op 表重建）。E11/E13 的附加门禁列（`instance_reencoded` / `color_patch_bytes` / `instance_bytes_uploaded`）与字段清单见 §4.2.1「E11/E13 的附加门禁列」与 §5.2 P0 的 `FrameProfile` 清单（唯一真源）。
- **payload 池**：按「上一次同尺寸 chunk」预分配，并用 `Vec<Arc<[Primitive]>>` 池做块复用；G2 的 62.5 Hz tick ≈100 chunk/s ⇒ ≈6 000 Arc/s，池化后降一个数量级。P0 先测 `mount/emit` 的 allocator 影响再决定是否进 P3。

### 3.2.8 失效规则表（唯一入口；**33 行 = 32 个触发**；含「生效阶段」列与平台轴）

> **四列正交**：①「触发 → 标记」；②「标记 → 处理」；③「damage 来源」；④「**生效阶段**」。阶段列：标 P4b 的行在 P3d 之前**没有可用机制**，P3d 必须走「子树 `PAINT` 重发射」的现状路径。任何「可能影响像素」的失效必须同时出现在②③；不影响像素的项必须写「damage = 0（已证明）」。
> **平台轴**：④「生效阶段」隐含**平台条件** —— 标 **P4b** 的行（新 α/层通道）只在 **`Capabilities::layer_pass == true`** 的端生效（Windows 自 P4b 起）；**`layer_pass == false` 的端（mac/Linux，P4b→P6a）**：**α 变化按 `#1` 标 `PAINT` 并重发射子树**（= 现状语义），**`scroll` 仍走 P3d 已有的 `ScrollSlot` 快路径**（§3.3.2 / E5，与层无关），**`EFFECT_FX`（不重发射）通道与 `#17`（层内滚动）都不在该端生效**（该端没有层，`#17` 无对象；滚动由 `ScrollSlot` + transform/clip palette 处理）。⇒ mac/Linux 的组 α 动画在 P4b→P6a 期间**既不回退也不冻结**（像素随动画变化，与今日一致）；P6a 该端 `layer_pass` 置 true 后 `EFFECT_FX` 与 `#17` 才生效。`Capabilities::layer_pass` 登记在 §3.5.7 能力表；门禁见 §4.4 P4b 与 §5.4 的反向门禁（「`layer_pass=false` 下把 α 变化标成 `EFFECT_FX` ⇒ mac/Linux 的 FadeScale 像素测试必须红」）。

| # | 触发 | 标记 | 处理 | damage | 生效阶段 |
|---|---|---|---|---|---|
| 1 | `StylePatch` 绑定值变（颜色/边框/圆角/阴影） | `PAINT` | 该节点 chunk 重发射 | 旧∪新 painted bounds | P1– |
| 2 | **绑定求值后 opacity 变**（189+ 处 `bind_style` 逐帧写 opacity） | **`layer_pass=false`（含 P3d）：`PAINT` 子树重发射；`layer_pass=true`（Windows，P4b 起）：`EFFECT_FX`** | `EFFECT_FX`：`alpha_local` 更新 + `EffectPalette` 增量重建；**不重发射**（Linear 组另需 patch 下游组，§3.3.2） | 组 `content_bounds` 旧∪新 | **P4b（仅 `layer_pass=true`）**；其余按 #1 |
| 3 | **绑定求值后纯色变**（同一 batch 的实例颜色） | `PAINT` + `color_patch` | 实例颜色区间 patch（不重建 op 表） | 该 chunk bounds | P3b– |
| 4 | `StylePatch` 布局字段变（`affects_layout`） | `LAYOUT` + 祖先布局 | taffy 脏路径（`invalidate_caches_upwards`） | 布局后 `subtree_bounds` 旧∪新 | P1– |
| 5 | 文本内容 / **resolved 文本样式 5 字段** / 字体重载 | `TEXT` + `TEXT_LAYOUT` | 重整形（shape miss 才做）→ 断行 → 字形解析 → chunk 重发射 | 旧∪新 | P1– |
| 6 | **文本颜色（显式或继承 foreground）** | `PAINT` | **只重发射 chunk**：颜色在 emit 期施加，不进 shape/layout/raster 键 | 旧∪新（颜色不进文本键） | P1– |
| 7 | 宽度变化 / 换行/对齐等段落属性变 | `TEXT_LAYOUT` | 重断行（`LayoutKey` 变）+ 字形解析 + chunk | 旧∪新 | P1– |
| 8a | **单窗口 DPR 变**（显示器间移动） | 该窗口 `scale_epoch++` + `dpi_epoch` 不匹配 | 重解析 glyph UV + 重编码 op + 该窗口 chunk 重发射 + **该窗口所有 `Layer` target 重建并重画层内容**；**不 bump `atlas_epoch`** | **该窗口** full damage（不得跨窗口） | P2a–（层部分 P4b–） |
| 8b | **App 级图集换代**（仅扩页失败/页淘汰/重建/字体栈变） | App 级 `atlas_epoch++` | `GlyphDataKey` 陈旧 + **`flags.HasGlyphs` 且** `Chunk.glyph_atlas_epoch` 不匹配 ⇒ 重发射；由 `text_nodes` 索引把全部文本节点标 `TEXT`+`TEXT_LAYOUT`（扇出一次） | 全窗口陈旧行 bounds；**记录扇出数** | P2a– |
| 9 | 容器 `foreground` 变 | `STYLE` + 子树解析 | 解析到消费者 ⇒ 标 `PAINT`（#6） | 命中 chunk 旧∪新 | **P4a** |
| 10 | 容器字体 5 字段变 | `STYLE` + 子树解析 | 消费者标 `TEXT`+`TEXT_LAYOUT`+`PAINT`+`A11Y` | 命中行 bounds | **P4a** |
| 11 | `visible` 翻转 / `display:none` | `STRUCTURE` | 子树隐藏/摘除（显式 DFS）；**Hidden 的 chunk 留在 order**（§3.2.5） | 子树 `subtree_bounds` 旧∪新 | P3b– |
| 12 | `pointer_events` / `enabled` / `cursor` 变（**不读该状态的**节点） | `STRUCTURE`（hit 侧） | 只影响命中/焦点/cursor | **damage = 0（已证明：paint 不读这三个字段）**；**读该状态的应用绑定另有 #30** | P3b– |
| 13 | 节点增删/重排 | `STRUCTURE` + `CHILD_ORDER` | slot/chunk 分配释放 + order splice + `subtree_chunks`/`own_chunks`/`order_pos` 维护（§3.2.5 伪代码） | 受影响区间旧∪新（`removed_chunks` 快照） | P3d–（P3b 用 DFS 重建区间） |
| 14 | 组边界变化（**α 跨 0 或跨 1.0**、含 Canvas、**channel 变化**） | `STRUCTURE` + `effect_structure` | 强制访问子树一次，重建 EffectNode/op 表；**channel 重判规则见 §3.3.1** | 组 bounds 旧∪新 | **P4b（`layer_pass=true`）**；`layer_pass=false` 端仍按 #1 |
| 15 | 组 α 数值变（组已存在，**且 0 < α < 1**） | `EFFECT_FX` | `alpha_local = x` + palette 增量（**`Layer` 组 O(1)；`Linear` 组 O(#组内 op + 下游组)**，§3.3.2） | 组 bounds（旧∪新） | **P4b（`layer_pass=true`）**；`layer_pass=false` 端按 #1 |
| 16 | **组 α 回到 1.0 后拆层** | 延迟拆层 | **动画结束 + 8 帧空闲**后才拆（避免每帧结构抖动）；α 只是「经过」1.0 不拆 | 终帧一次性组 bounds | **P4b（`layer_pass=true`）** |
| 17 | **滚动偏移变（层内内容滚动）** | `SCROLL_FX` + 该层 `content_dirty` | **三个 case**：① scroll 挂在 `layer_base` **之下** ⇒ 层内坐标变、重画层内容（本条）；② scroll 挂在 **`layer_base` 自身** ⇒ 只改合成 quad 的变换（O(1)，**不算本条**）；③ scroll 在 `layer_base` **之上** ⇒ #18 | ①视口旧∪新 / ②合成 quad 旧∪新 | P3d–（P4b 起才与 #18 区分；**仅有层的端有意义**：`layer_pass=false` 端不存在层内滚动，scroll 一律走 §3.3.2 的 `ScrollSlot` 快路径） |
| 18 | **滚动偏移变（层外平移）** | `TRANSFORM_FX` | 只改合成 quad 的 `layer_base` 及其上的 transform，不重画层内容（O(1)） | 合成 quad 旧∪新 | **P4b（`layer_pass=true`）** |
| 19 | 弹层位移/缩放变（**P4b 起含 scale**） | `TRANSFORM_FX` | `TransformNode.translate/scale` + palette 增量 | 旧∪新 | P3d–（translate）；**scale 在 P4b** |
| 20 | **（指针行，不单列触发）** | 见 #8b | 与 #8b 是同一触发（图集换代 ⇒ 文本节点 `TEXT`+`TEXT_LAYOUT`）；不构成独立触发（编号保留以对齐 #8b） | 见 #8b | P2a– |
| 21 | 字体栈变 | 全局 `font_epoch` | 全量 reshape + `atlas_epoch++`（即 #8b） | full damage | P2a– |
| 22 | **Canvas 内容世代变**（`Canvas.generation`） | `CANVAS` | 重建 Canvas 图元（screen-baked）；按 **`canvas_nodes` 索引**定位引用者 | 旧∪新 | P3b– |
| 23 | 图片解码到达 / 图集页上传 | `PAINT`（**按 `image_nodes` 索引**定位引用该图的 chunk） | 重发射 | 旧∪新 | P2a– |
| 24 | **焦点变（focus 环 + 读焦点的绑定）** | `PAINT`（宿主 chunk，P1–）+ **`BIND`**（#30 的订阅者，**P4a–**） | focus ring 绘制在宿主 chunk 内 ⇒ 受组 α 作用；`focus_ring` **不参与继承**；**P1–P3d 期间订阅表不存在，BIND 子项退化为 `reads_focus` 全 DFS**（与 #30 的阶段声明一致） | 宿主 bounds + 订阅者旧∪新 | P1–（`PAINT`）；**P4a–**（`BIND` 子项） |
| 25 | **caret 闪烁 / 选区变化 / placeholder / IME 组合态变化** | `TEXT_LAYOUT` + `PAINT`（可编辑节点） | 行重算 + 重发射 | 行 bounds | P1– |
| 26 | GeometryStore 内容更新 | `PAINT`（**按 `geometry_nodes` 索引**定位 chunk） | 重发射 | 旧∪新 | P3b– |
| 27 | a11y 投影变（bounds/consumer epoch） | `A11Y`（分批） | 只影响 a11y 树，**不进帧预算** | **damage = 0（已证明：a11y 不参与绘制）** | P1– |
| 28 | 主题切换（颜色/背景） | `PAINT`（全树消费者）+ `STYLE` | **不 reshape**（颜色不进文本键）；只重发射 chunk | 受影响 chunk 旧∪新 | P1–（`STYLE` 部分 P4a） |
| 29 | **节点从「无绘制」变「有绘制」或反之**（首次设背景、零面积、Canvas 变空、α 跨 0） | `STRUCTURE` | chunk 创建/释放 + order splice + `subtree_chunks`/`own_chunks` ±1 + `removed_chunks` 快照 | 旧∪新 | P3d– |
| 30 | **交互状态变（focus / hover / pressed / enabled）** | `BIND` + `PAINT`（**仅读该状态的绑定节点**，由 `interaction_subscribers` 索引给出） | 重新求值这些节点的 `bind_style` ⇒ 视觉随状态变；hit/focus/a11y 侧同步 | 订阅节点旧∪新 | **P4a**（P1–P3d 走现状 `reads_focus` 全 DFS，成本记入 S3 预算） |
| 31 | **组内容包围盒变**（子树 painted bounds 变化 ⇒ 层桶可能过小/过大） | `EFFECT_FX`（仅 Layer/缓存组） | **增长**：沿 `effect.parent` O(depth) 更新并集；**缩小**：O(层内 chunk) 重扫且**只在结构帧做**（增量帧按「单调不减」保守保留旧桶）；**桶变 ⇒ 重建 target**（`LayerDegraded::Rebucket`）+ damage 旧∪新桶 | 旧∪新桶 | **P4b（`layer_pass=true`）** |
| 32 | `PopupHit.blocked` / `popup_pointer_transparent` 变 | 无帧内标记（hit/a11y 侧） | 只影响 hit 与 a11y 模态作用域 | **damage = 0（已证明：paint 不读 `blocked`）** | P1– |

**三条硬规则**：

1. **同一帧内同一字段只处理一次**（epoch 去重）；paint 入口断言「dirty 列表无重复 id」。
2. **任何「可能影响像素」的新失效源必须同时给出 damage 来源**（INV-D12）；无法给出精确 damage 时用 `full_damage`，**禁止静默 0 damage**；「不影响像素」的项必须写明理由——全表仅 **#12（不读交互状态的节点）/ #27（a11y）/ #32（`blocked`）** 三处，且都给了「paint 不读哪个字段」的证明依据。
3. **失效表计数口径**：**33 行 = 32 个触发**（`#8` 拆 `#8a/#8b`；`#20` 是 `#8b` 的指针行，不构成第 33 个触发）；任何引用「32 行失效表」的地方一律按此口径。
4. **失效只能由「数据写入 API」发起**（`set_style`/`set_text`/`insert_child`/`set_scroll`/…），paint 期间不得产生新的失效（不允许 paint 内重放，`research-declarative.md` §7.4）。**唯一例外是 #29**：一次发射能否产出 op 取决于内容（`PrimitiveEmitter::emit` 在 `!visible || bounds.is_empty()` 时不发射），因此结构 pass 必须**在发射前**判定「是否会产出 op」（`Chunk.flags` 的 dry-run 位或「内容非空」预判），**不允许在发射循环里改 `order`**。

## 3.3 组效果与继承

### 3.3.1 Effect 表、通道判定与 α 唯一施加契约

```rust
enum Channel { Linear, Layer }                 // 结构/内容版本驱动，可重判（见下）；不是「生命周期内固定」
// EffectNode 的**字段集只在 §3.2.3 定义一处**；本节只引用，不重复字段列表。
```

**组根判据（写死，关闭「有效 α < 1 即组根」的自相矛盾）**：一个节点成为组根，当且仅当它的**自身** α ≠ 1，或显式 `set_cache_mode`。**与祖先贡献无关**；「有效 α」只用于诊断，不参与是否成组的判定。

- **自身 α 的两个来源必须相乘**：`alpha_local = clamp01(StylePatch.opacity.unwrap_or(1) × PopupFx.opacity.unwrap_or(1))`。写成「来自 A **或** B」会丢掉一个因子：弹层根同时设 `PopupTransform.opacity` 与 `StylePatch.opacity` 是合法调用，现状 `paint/pass.rs:544-548` 与 `content.rs:766-771` 就是两者相乘。组根判据 = 「`alpha_local ≠ 1`」。
- **自重叠维度**：`op_count == 1` 只保证「图元之间不重叠」，**不保证单个图元自重叠**。因此快路径白名单加一列「**不可自重叠**」判定：

  | Primitive | 自重叠风险 | 快路径默认 |
  |---|---|---|
  | `Quad` / `Image` / `Shadow` | 低（单矩形/单圆角矩形、阴影是解析式） | 允许 |
  | `GlyphRun` | **中**：组合标记（泰文/阿拉伯 harakat/越南语声调）、负 kern、斜体溢出会让字形互相覆盖 | **默认 Layer**；仅当 `PaintSpec` 显式声明 `no_self_overlap`（纯 ASCII/等宽数字场景）才允许 `Linear` |
  | `Path` / `GeometryDraw` | **高**：自交填充（nonzero/evenodd）无法廉价判定 | **默认 Layer**；同上显式声明才 `Linear` |

**通道判定**：

```rust
op_count(G)         = 把子组降为 LayerOp 之后 G 内容里的 op 数
                    = Σ(G 的 own chunk 的 Chunk.op_count) + Σ(G 的子组各 1)
subtree_op_count(G) = Σ(子树内所有 chunk 的 Chunk.op_count)   // EffectNode 聚合字段，结构帧与 subtree_chunks 同比 ±1
judge(G):
  if G 含 Canvas / CanvasText / color-glyph            → Layer
  else if G 显式 cache_mode                             → Layer（缓存组，§3.3.5）
  else if op_count(G) == 1 且该 op 的 kind 不可自重叠   → Linear
  else if 全部 op 的 kind 在「可逐图元 α 白名单」、均声明 no_self_overlap/不适用、且未声明 HasOverlap → Linear
  else                                                  → Layer
重判触发（不是「生命周期固定」）：
  任一 chunk 的 op_count 变化 / 子树结构变化（插入/删除带 paint 的节点）：
    ① **先重判发生变化的组 G 自身**（O(1)：读 G 的 op_count 聚合）
    ② 再**只重判其最近的 `Layer` 祖先**（O(1)），计入 `channel_redecided`
  两者都只读 `EffectNode.op_count` / `subtree_op_count` 聚合，**禁止遍历子树**
```

- **为什么必须可重判**：组的 op 数会**因内容变化**而变（按钮 hover 加 1 px 边框：1 op → 2 op 且 bounds 相交 ⇒ 本应变 `Layer`）。若把判定固定为「整个生命周期内不变」，`Linear → Layer` 永不发生 ⇒ 重叠区回到 `1-(1-a)^n`。**重判成本 = O(1)**（读 `EffectNode.op_count`/`subtree_op_count` 聚合 + 一次相交判定），**禁止遍历子树**；`FrameProfile.channel_redecided` 计数，门禁场景 ≤ dirty_chunks。**载体**：`Chunk.op_count: u8`（§3.2.2）+ `EffectNode.op_count/subtree_op_count`（§3.2.3，结构帧 O(depth) 维护）。
- **为什么只重判「最近 Layer 祖先」**：**层可以嵌套**（§4.7.2 的 A3「Layer 0.5 → Linear 0.5 → Layer 0.5」、A6「Canvas 在嵌套组内」、INV-A4「父 Layer 的 α 通过父层的合成 quad 再乘一次」都是嵌套用例）：子组在父层内**始终折叠为 1 个 `LayerOp`**，所以父层的 `op_count` 不随子组 channel 变化 ⇒ 一个组的判定只影响它所在的最近层容器。**层内允许嵌套层**，不得限制为「层内只有一个层」。
- 「可逐图元 α 白名单」= `Quad / Image / Shadow / Path / Geometry / GlyphRun`（后三者需显式 `no_self_overlap`）；`Canvas / CanvasText / color-glyph` 永远不在白名单。**同一白名单也是 Q12 逐图元降级（`LayerDegraded::PerPrimitive`）的必要条件**（§3.3.4 降级链第 4 级）：组声明 `overlap == No` 只保证「op 之间不重叠」；若组内还有未声明 `no_self_overlap` 的 `GlyphRun/Path/Geometry`（组合标记 / 负 kern / 自交填充），逐图元 α 会在**单图元内部**双乘 ⇒ **禁止降级**，必须走降级链的 1/2/3/5 级。
- **重叠判据两段**：① `PaintSpec.overlap ∈ {Inherit, No, Yes}`（默认 `Inherit` = 保守当重叠）；② `Inherit` 时**只要组内 ≥2 个 op 且 painted bounds 相交就当重叠**（不做精确几何相交）。`declare_non_overlapping()` 是显式 API：`ui_kit` 的静态面板/卡片/工具条声明 `No`；声明错误由 tile-diff oracle 在 CI 抓（§4.6）。
- **wrapper 组保留**：自身无直接 op、只有子组的组必须保留 —— 它的 `op_count` = 子组 LayerOp 数 = 1 ⇒ `Linear`，其 α 进入子组合成 quad 的 `α_composite` 里乘一次。0.5×0.5 = 0.25 ✓（推导见 §3.2.3 的 `linear_up` 公式与 §4.7.2 A2/A11）。

**α 的唯一施加契约**：

> 记号：`local(G)` = 组自身 α（永不累乘）；`linear_up(G)` = 从 `G.parent` 向上、到第一个 `Layer` 组（**不含**）为止的 `Linear` 组 `local` 连乘（无 Layer 则到 root 含）；**`α_content(E) = 1 if E.channel == Layer else local(E) × linear_up(E)`**；`α_composite(E) = local(E) × linear_up(E)`。定义见 §3.2.3（**单一真源**）。

| 编号 | 不变量 | 守卫 |
|---|---|---|
| **INV-A1** | 每个组的 `local` 在渲染中**恰好出现一次**；施加位置由 `channel` 唯一决定 | `Linear` 组不产生 `LayerOp`，其 `local` 只经 `α_content`；`Layer` 组的内容发射时 `α_content ≡ 1`（不含本层 α，也不含层之上任何 Linear α），其 `local` 只经 `α_composite`。**手算四条路径**：A2/A11 = 0.25（2 次）、A3 = 0.125（3 次）、A16 = 0.25（2 次） |
| **INV-A2** | 发射期乘进图元颜色的 **只有** `α_content(E)`（`E` = `chain.effect`，由 §3.2.3 的分支式公式给出，**快路径 patch 与全量发射必须是同一个值**）；**任何 `Layer` 组的 `local` 都不得进入这个值**；`Layer` 组之上的 `Linear` 组的 `local` **只能**通过 `α_composite` 作用在合成 quad 上 | palette 单测：`wrapper(Linear 0.5) → Layer(0.5)` ⇒ 层内 op 的 `α_content == 1`；`α_composite(Layer) == 0.25`；`Linear(0.5) → Linear(0.5) → op` ⇒ `α_content == 0.25`（§4.7.2 A11/A2/A16） |
| **INV-A3** | `Layer` 组的内容**相对本层 α=1** 发射（层内不乘本层 α）；等价表述：「层内像素 == **该层 α 置 1、其余祖先 α 与层结构不变**时直接渲染的像素」 | 层 pass 的 golden：层内像素 vs 上句定义的直接渲染逐字节一致 |
| **INV-A4** | 合成 quad 的乘数 **只有** `α_composite(E) = local(E) × linear_up(E)`；父 `Layer` 的 α 通过「父层的合成 quad」再乘一次，父 `Linear` 的 α 已经含在 `linear_up` 里**不再重复** | `mixed_nesting_alpha`：Layer 0.5 / Linear 0.5 / Layer 0.5 = **0.125 且恰好 3 次乘法**（local×3）；`wrapper(0.5)→Layer(0.5)` = **0.25，恰好 2 次** |
| **INV-A5** | 嵌套语义 = 逐层施加：`α_total = Π local`（与逐图元数学在**互不重叠且不可自重叠**时一致，重叠时按合成结果） | G3（两层各 0.5 的重叠区 = 0.25 合成结果）、G14（wrapper）、组合标记文本用例 |
| **INV-A6** | **仅对 `Layer` 组**：`local == 0` ⇒ 组存在、不分配 target、**不发合成 op**，但**仍按旧 bounds 写 damage**（把已消失的像素擦掉）；α 由 0 变正时才首帧建层。**`Linear` 组 α=0 的行为 = 颜色乘成 0（仍发射，bit-exact 与现状 `with_opacity(0)` 的 `is_transparent` 跳过不同）**，且 α 跨 0 归入「组结构变化」(#14/#29) 而不是 palette 快通道 | `LayerDegraded`/`paint_emitted` 断言（A9a）；`Linear` α=0 的像素全透明 + damage 正确（A9b） |
| **INV-A7** | **层 target 桶必须 ⊇ 层内容的 target 像素包围盒**：`ceil(bucket(content_bounds_local) × dpr) ⊇ 层内容的 target 像素包围盒`（`debug_assert`；**不是「设备包围盒」**——祖先 scale 会改变设备坐标但不改变 target 像素，A14 正是该情形）；桶变化必须重建 target 并置 `LayerDegraded::Rebucket`（门禁场景 = 0；结构帧允许 1） | 淡入过程中内容边缘不得被裁（A12a/A12b）；**内容增长**：淡入中插入 200 px 高子块 ⇒ 第 N 帧后桶扩大且旧∪新桶都重画（**A17**）；`content_bounds_local` = 组局部空间的并集 ∩ 层内 clip 交集（§3.3.4 契约 ⑦） |

`debug_assert!`：每个 op 发射时计算 `α_content`，断言其等于 INV-A2 的定义值；每个合成 op 断言 `α_composite`；`FrameProfile` 记录「被乘过的组数 / 层数」。

**测试矩阵（§4.7 的 α 组，必须与阶段无关、不允许按阶段改写）**：G3 0.5×0.5 重叠、G14 wrapper、`mixed_nesting_alpha` 三层混合、**linear-in-layer（A11：wrapper 包 Layer）**、layer-in-linear、Canvas 嵌套、边框+渐变淡出（color0+color1）、GlyphRun 多实例淡出、组合标记自重叠、α 跨 1.0 的**首帧/终帧**、α 跨 0（A9a/A9b）、层+祖先 clip/scroll/scale（A12/A13/A14）、popup 双 α 源（A15）；**反向门禁**：把 `α_content` 改成含层 α → 红；把 `α_content` 改成含**层之上 Linear** 的 α → **A11 必须红**（R4）；只乘 `color0` → 红；层内容乘本层 α → 红。

> **不这么做会怎样**：若同时存在三个「乘法位置」（链累乘 palette、`base_color × alpha`、合成 quad × α）与一条「唯一施加点」不变量，却不写清「每个位置乘的是自身 α 还是累乘值」，读法 A 会得到 0.25、读法 B 嵌套时得到 0.125/0.0156 —— 公式必须先写死再实现。

### 3.3.2 层属性快通道（本设计最重要的一条性能通道）

| 变化 | 处理 | 成本 | 证据 |
|---|---|---|---|
| 组 α 数值变（**`Layer` 组**，0<α<1） | `EffectNode.alpha_local = x`；`EffectPalette` 该条增量重建；damage = 合成 quad 的旧∪新 bounds；**不访问子树、不重发射 chunk、不重编码实例** | **O(1)** + damage 合并 | Flutter `RenderOpacity.set opacity → markNeedsCompositedLayerUpdate`（不重绘子树），`research-declarative.md` §3.5 |
| 组 α 数值变（**`Linear` 组**，0<α<1） | `alpha_local = x`；`EffectPalette` 重建该组入口 **+ 其下游组的 `linear_up`**（直到最近的 Layer 边界）；**不重发射、不改 order**，但要对组内 op 与下游组写颜色 patch（`color_patch_bytes`/`instance_bytes_patched` 记录） | **O(#组内 op + 下游组数)**，受 patch 字节上限约束 | **注意**：只有 `Layer` 组的 α 变化是 O(1)；`Linear` 组的 α 变化传播到下游组的 `linear_up`，成本是 `O(#组内 op + 下游组数)`。E11/E13 的中间帧用例注明是 **Layer 组 α**，另加「10 个 Linear 子组」用例 |
| 组 α 跨 1.0（进入/离开） | 结构变化：建/删组与 target，强制访问子树一次；**α 回到 1.0 后、动画结束 + 8 帧空闲才拆层**（#16） | O(子树) 一次 | 同上；E11 门禁含首帧与终帧 |
| 组 α == 0 | **`Layer` 组**：不发合成 op、不分配 target、按旧 bounds 清屏（INV-A6）；**`Linear` 组**：颜色乘 0（仍发射），且 α 跨 0 归入结构变化（#14/#29） | O(1)（Layer）/ O(#chunk)（Linear 跨 0） | 现状 `with_opacity(0)` 后 `color.is_transparent()` 跳过发射；新设计对 Layer 保住零成本，对 Linear 明确写成「仍发射但全透明」 |
| 弹层 offset/scale 变 | `TransformNode.translate/scale = x`；`TransformPalette` 增量重算；damage 旧∪新 bounds；**每帧重编码实例数 = 0** | O(#transform 增量) | WinUI 独立动画白名单含 `Canvas.Left/Top` 与 transform 子属性，`research-declarative.md` §5.3；`scale` 唯一通道见 §3.2.4 |
| 滚动偏移变（内容滚动） | `ScrollSlot.offset = x`；Transform/Clip palette 增量；**若作用于 layer/缓存组内容 ⇒ 该层 content_dirty，本帧重画层内容**（§3.2.8 #17） | O(#scroll) 或 O(层内 chunk) | 现状滚动槽位快路径（22.6 µs@10k，`baseline.md` §7.3 必须保住）；scroll × layer 的规则见 §3.2.8 #17/#18 |
| 节点颜色变（无组） | chunk 重发射 1 个，或走**实例颜色 patch**（同一 batch） | O(1) | 现状路径 / 批处理 |
| 组内某子节点内容变 | 该 chunk 重发射 + 若组是缓存组则 `content_epoch += 1` | O(1) | |

**动画属性白名单**：

| 属性 | 通道 | 允许每帧 | 依据 |
|---|---|---|---|
| 组/节点 `opacity` | `EffectPalette`（Linear）/ 合成 quad（Layer） | ✅ | WinUI 独立动画、Flutter 层属性更新 |
| `translate`（含 scroll offset、popup offset） | `TransformPalette` / `ScrollSlot` | ✅ | WinUI `Canvas.Left/Top`；Qt batch root 只更新 root 矩阵 |
| `scale`（均匀与非均匀） | `TransformPalette`（内容与层合成 quad 同一通道，§3.2.4） | ✅ | WinUI transform 子属性；唯一通道 |
| `rotate` | `TransformPalette`（`Mat2x3`，无新增字段） | ✅（新增：只需 palette 重算） | 与 translate/scale 同族 |
| 纯色填充色 / 边框色 / 渐变 stop | 实例颜色字节 patch（`color0`/`color1`） | ✅ | WinUI `SolidColorBrush.Color` |
| `clip` 矩形/圆角数值 | `ClipPalette`（不重发射 chunk） | ✅ | 与滚动同族（裁剪值是 palette 输入） |
| `width/height/margin/padding/flex/gap` | 触发布局 | ❌ 默认禁止；显式 opt-in 且接受掉帧 | WinUI dependent animation 必须 opt-in |
| 文本内容/字体/字号 | 触发 reshape | ❌ 禁止每帧 | 现状 `text_dirty` 成本高 |

- **`bind_style` 逐帧改 opacity/颜色（现状 189+ 处）的治理**：绑定求值结果里只有 `opacity` 与颜色两类**不进 `PAINT` 的重发射路径** —— `opacity` ⇒ `EFFECT_FX`（#2），颜色 ⇒ 实例颜色 patch（#3）；只有几何/边框宽度/圆角/阴影参数变化才 `PAINT`。`ui_kit` 迁移时把「每帧写 style 做颜色动画」改为 `AnimationTarget::Fill`（§3.6.5）。
- **API 形状**：`AnimationTarget::{Opacity, Translate, Scale, Rotate, Fill, Clip}` 枚举 + `animate(node, target, curve)`；对布局属性的动画走 `animate_layout(node, …)` 显式命名。**不提供**「任意属性动画」的通用入口。

### 3.3.3 编码器里的 EffectPatch

```rust
struct EffectPatch {                       // 每帧从当前 buffer 重建，**永不跨帧保留**
    effect: EffectId,
    chunk: ChunkId,
    chunk_version: u32,                    // 变化 ⇒ 从 chunk 重新读取基色
    op_range: ChunkOpRange,                // 该 chunk 在本帧 op 序列中的区间（现查，不存绝对下标）
    channel_mask: ColorChannels,           // Color0 | Color1 | GeometryColor | Modulation
}
```

**逐 kind 的 α 施加面（写死，必须全覆盖）**：

| Primitive | 颜色通道 | 备注 |
|---|---|---|
| `Quad` + `QuadPaint::Solid { fill, border }` | **`color0 = fill`、`color1 = border.color`** | 边框必须淡出（`paint/instance.rs:1886-1898`） |
| `Quad` + `QuadPaint::Gradient { from, to }` | **`color0 = from`、`color1 = to`** | 渐变两端必须淡出（`:1899-1908`） |
| `Image` | `color0 = modulation` | |
| `Shadow` | `color0 = shadow.color` | 阴影必须随组淡出 |
| `Path` | `fill`（走几何色） | |
| `GeometryDraw` | `color`（几何实例色） | |
| `GlyphRun` | 每实例 `color0`（同一 run 同色；多实例允许，按 op 区间整体 patch） | 2k 文本 = 36 000 实例也走快路径（判据是 op 数，不是实例数）；**仅当组件显式声明 `no_self_overlap` 时**（组合标记/负 kern/斜体溢出会被判为自重叠 ⇒ `Layer`，§3.3.1） |
| `Canvas` / `CanvasText` | ❌ 永不走快路径（强制 Layer） | 颜色由应用生成 |
| color-glyph（emoji） | ❌ 永不走快路径 | `KIND_COLOR_GLYPH` 不乘 color0 |
| **`Clip(ClipOp)`** | **无颜色通道** | 该变体在 P3b **删除**，由 `ClipPalette` 承担（§3.1.8、§3.7.4）；α 表保留此行的唯一目的是让「9 个 `Primitive` 变体全覆盖」可被 `shader_contract` 单测枚举校验 |

- **按 `channel_mask` 逐通道重算 `channel_color × α_content(E)`（四分量 linear premultiplied）**：`Color0`/`Color1`/`GeometryColor`/`Modulation` 各自乘一次，不得用 `Color::with_opacity`；`channel_mask` 决定写哪几个颜色通道（**这是全颜色通道可乘的落地断言**）。**乘数必须是 §3.2.3 的 `α_content`，不得写 `alpha_local`**（否则「Linear 套 Linear」会少乘祖先 α，A16 会红）。
- `chunk_version` 变化 ⇒ 从 chunk 重新读取基色（避免「颜色动画 + 内容动画」丢色）。
- `EffectPatch` 永不跨帧保留（每帧从当前 buffer 重建），避免旧 patch 配新 buffer。
- **门禁**：每 kind 一条「组 α=0.5 覆盖在 0 / 0.25 / 1 背景」的 golden；**反向门禁**：故意只乘 `color0` ⇒ 边框/渐变像素测试必须红。

### 3.3.4 离屏层与 target 池（预算、降级链、三端清屏矩阵、LayerPass 契约）

**预算**：

```
layer_pool_peak ≥ Σ_{active layers} bytes(bucket(content_bounds)) × in_flight
bytes(4K 满窗) = 3840 × 2160 × 4 B = 33,177,600 B = **33.18 MB**
bytes(popup 典型 480×640) ≈ 1.23 MB
in_flight = 1（默认）/ 2（仅当某端实测要求 ping-pong，见下）
层池预算 = **96 MB/窗口** = **层 64 MB + 缓存组 32 MB** = 2.9 × 4K 满窗（层那部分 64 MB ≈ 1.93 × 33.18）
`in_flight=2` 档 = **160 MB/窗口** = **层 128 MB + 缓存组 32 MB**
```

- **为什么默认 `in_flight = 1`**：层内容的写法固定为「**写 target → barrier → 合成读**」，同一帧内完成；跨帧缓存的层用 `load + damage scissor` 增量写。同一 GPU 队列上的提交按序执行，不存在「合成器还在采样、UI 又在写同一 target」的窗口。**只有**在「某端驱动要求 ping-pong」或「未来支持 backdrop 反馈」时才需要第二份 ⇒ 预留 ×2 档，`FrameProfile.layer_targets_doubled` 计数，超 0 时由 Q12 裁决是否接受。「需 2 份」不是普遍前提：同帧 barrier 已覆盖该场景，故默认 1 份。
- **尺寸桶**：`content_bounds_local`（组局部空间，已与层内 clip 取交）向外取整到 64 px 桶（避免每帧尺寸抖动导致池 miss）；**层内容的分辨率只随桶与 dpr 变化**，α/offset/**scale** 动画都不换桶（scale 由合成 quad 的 transform 施加，§3.2.4）。**桶变小/变大都要重建 target 并 damage 旧∪新桶**（#31，`LayerDegraded::Rebucket` 在门禁场景必须为 0，结构帧允许 1）。
- **超限降级链**：
  1. **回收**：已结束动画（拆层延迟到期）的 target 立即回收 + 缓存组 LRU 淘汰；
  2. **合并**：同帧内生命周期不重叠的层复用同一 target（按区域子矩形分配，类似 atlas 分配器）；
  3. **降分辨率**：以 1/2 或 1/4 分辨率渲染 + 合成上采样（α 语义保持、空间精度下降），上 `LayerDegraded::HalfRes` 诊断；
  4. **语义降级（Q12=A+B 已许可；默认禁止作为长期形态）**：仅当 **组 `overlap == No`** **且组内全部 op 的 kind 在 §3.3.1 的「可逐图元 α 白名单」内（`GlyphRun/Path/Geometry` 必须显式声明 `no_self_overlap`；`Quad/Image/Shadow` 不适用）** **且不含 Canvas** 时，才退化为逐图元 α，上 `LayerDegraded::PerPrimitive`；**降级后不得再发该组的合成 op**（否则层 α 与逐图元 α 双乘）。**所有门禁场景该计数必须为 0**；该路径的许可来源已由 **Q12=A+B** 确定（仅限**非门禁**的压力场景，且 `LayerDegraded::PerPrimitive` 必须出现在诊断与 golden 基线里）。条件不满足 ⇒ 落到第 3 级（`HalfRes`）或第 5 级（沿用旧 target）；
  5. **兜底**：本帧沿用上一帧 target 内容 + `full_damage` 下一帧重试（保正确性，宁可慢一帧）。
- **`EngineError::LayerBudgetExceeded` 不再用于生产路径**：它是「诊断上报」而不是「整帧失败」；INV-D14 的「超限失败」只适用于内存/分配/draw 预算。
- **合成 quad**：**不画圆角几何、不做圆角 AA 的几何覆盖**；clip 的 AA 由 `ClipPalette` 的预合成单条 `ClipItem`（`rounded_approximate`）在合成 PS 施加**一次**；只受 damage scissor 限制；采样 × `α_composite`（层内已 premultiplied）。见契约⑤。

**层内容空间契约**：

| 项 | 约定 |
|---|---|
| **① 坐标编码空间（唯一）** | `Primitive` 坐标恒为 **chunk-local**（§3.2.4 第一条）。**层内容不做任何额外烘焙**；层内 chunk 与普通 chunk 用同一份 `Primitive`。⇒ 不存在「layer-local 编码 + rebase 再乘一次」的双重施加 |
| **② rebase palette 的唯一用途** | 层 pass 的顶点变换 = `T_layer(i) = inverse(TransformPalette[layer_base.transform]) × TransformPalette[i]`（**只对 `i` 是 `layer_base` 的后代有效**）；**它的唯一用途**是把 chunk-local 内容变到 **layer-local**；`TransformPalette` 的绝对累积值在层 pass 里**不再使用**。`i` 不在该子树时（含 `layer_base` 自身）该项不参与层 pass |
| **③ 合成 quad 施加什么（一次）** | 合成 quad 的变换 = `TransformPalette[layer_base.transform]`（**已含**祖先 transform/scroll 的累积）；clip = `ClipPalette[layer_base.clip]`（**已含**祖先 clip 链）；采样 × `α_composite`。合成 quad **不再施加任何层内或逐 chunk 的量** |
| **④ scroll 只施加一次** | 层内 scroll（`layer_base` **之下**的 `ScrollSlot`）只进 `T_layer(i)` ⇒ 层内内容移动、要重画（#17）；`layer_base` **自身**与之上的 scroll 只进 `TransformPalette[layer_base]` ⇒ 合成 quad 平移（#18 / #17-②，O(1)）。A13 的 1 px 必须是 **1 px**（不是 2 px） |
| **⑤ clip 只施加一次（含圆角 AA）** | `Clip_layer` 从 **`layer_base.clip` 的父**起截断（**层组自身的 clip 不进层 palette**，由合成 quad 施加一次）；层之上的 clip 同理不进层 palette。**合成 quad 不画圆角几何**：圆角 AA 由 `ClipPalette` 的**预合成单条 `ClipItem`**（带 `rounded_approximate`）在合成 PS 里施加一次 ⇒ 不会出现覆盖率乘两次的暗圈（A12a/A12b） |
| **⑥ 烘焙的显式边界（默认不烘焙）** | 默认「合成施加」：层内容**不**烘焙任何祖先/本层 clip。若某端/某层选择把 clip 烘焙进层内容（`Chunk.flags.ClipBaked`，仅当层内 clip 项 > 1 需要降 ALU），**必须同时把该 clip 从合成 quad 的 `ClipItem` 中剔除**（二者只能选一）；`ClipBaked` 的 chunk 其 `bytes_px` 的 clip 项按 0 计（§3.5.3） |
| **⑦ 层桶与 `content_bounds`** | `content_bounds_local` = **组局部（= `layer_base` 的 layer-local）空间**内「全部层内 chunk 的 `painted_bounds_local` 经 `T_layer` 变换后的并集」，**再与「`layer_base` 之下所有 clip 的交集」取交**（不裁到滚动视口外）⇒ 滚动不会让桶单调增大。桶 = 向外取整到 64 px；**桶变化才重建 target**，α/offset/scale 动画不换桶 |
| **⑧ target 尺寸/原点与 DPR** | target 物理尺寸 = `ceil(bucket × dpr)`；设备原点 = `floor(bucket_origin × dpr)`。**DPR 是 target 有效键的一部分**（`EffectNode.target` 的有效键 = `(bucket, dpr, format)`）⇒ 窗口换 DPR（#8a）必须**重建该窗口所有 `Layer` target 并重画层内容** |
| **⑨ 层内 damage → 父 target** | ① 层 target 内用 `Scissor(target 局部 damage)`；② 父 target 的 damage = **合成 quad 的设备包围盒**（旧∪新桶）；③ 缓存组另加「上次桶 ∪ 本次桶」 |
| **⑩ 三端 `RootUniform` / vertex** | 层 pass 有**独立 root 常量**（不改 112 B `RootUniform`，不扩 Vulkan push constant 128 B 下限）；VS = `T_layer[chain.transform]` × 层 pass 自己的投影（D3D12 y-down `xy∈[-1,1]`；Vulkan y-down + 负 viewport height；Metal y-up `z∈[0,1]`）；合成 quad 的 UV 写死（V=0 在 target 顶部），只在采样处翻一次 |

- **写死的四条推论**：① rebase palette（契约②）与合成 quad（契约③）各有唯一施加点，A12/A13/A14 的「只一次」因此可判定；② `content_bounds_local` 必须在 layer-local 组空间算并**与层内 clip 取交**，它是 `bucket()` 的唯一输入，INV-A7 的可执行形式见 §3.3.1；③ 层的 `content_bounds` 不含 Canvas 内部 clip 的外延（Canvas 的 screen-bake 已把 clip 烘焙进去，§3.3.6）；④ **DPR 变化 ⇒ target 重建**（#8a），不是「只重解析 glyph UV」。

**三端 load/clear 矩阵**：

| 端 | 首帧 / 尺寸桶变化 | 增量帧（跨帧缓存层） | 矩形清除手段 |
|---|---|---|---|
| D3D12 | `LoadOp::Clear` | `LoadOp::Load` + `ClearView(rect)` | `ClearRenderTargetView`（rect） |
| Vulkan | `LOAD_OP_CLEAR` | `LOAD_OP_LOAD` + `vkCmdClearAttachments`（scissor） | `vkCmdClearAttachments` |
| Metal | `MTLLoadActionClear` | `MTLLoadActionLoad` + **关闭 blend 的 scissor 全屏 quad（写 0）** | 无 rect clear ⇒ 专用 `clear_quad` PSO（与 `research-gpu.md` 的 MTL 约束一致） |

- **规则**：整附件 clear **只允许**用于「内容每帧全量重建」的层；**跨帧缓存层必须 `load + 增量写`**（否则未损坏区域被清掉）。
- **门禁（三端各一）**：层内有 2 个 damage 区域、只变 1 个 ⇒ 断言未变化区域像素逐字节不变；`gpu_gate` 记录每层的 loadOp。

**LayerPass 三端契约**：

| 项 | 约定 |
|---|---|
| 投影 / NDC | D3D12：y-down，`xy ∈ [-1,1]`；Vulkan：y-down + 负 viewport height 翻转；Metal：y-up，`z ∈ [0,1]`。三端共用 `to_ndc` 的**同一份数学**，只改视图port/翻转 |
| Y 翻转 | 只在「层 target 的 UV 采样」处翻转一次；合成 quad 的 UV 方向写死（V=0 在 target 顶部），禁止在 shader 里二次翻转 |
| target 尺寸 / UV | `target` 的物理尺寸 = `ceil(bucket(content_bounds_local) × dpr)`；**`uv = local / bucket_size`**（`local` 是 layer-local 逻辑坐标，`bucket_size` 是逻辑桶尺寸；**没有 `scale_bucket_scale`**——scale 只在合成 quad 的变换里，层内容分辨率与 scale 无关）；文本/图像采样不参与该换算 |
| `geometry_root` 等价物 | 层 pass 的 root 常量独立（不改 112 B `RootUniform`，不扩 Vulkan push constant 上限） |
| uniform 布局单测 | `render/uniform.rs` 已有布局单测扩展为「LayerPass 布局」；`build.rs` 的 `FRAME_FIELDS`/`CONTRACT_ANCHORS`、`shader_contract.rs`、`shaders/contract.md` 必须同步登记 |
| 像素门禁 | 三端 `--step layer` golden 覆盖「层 + 2 damage 区域 + 未变化区域」 |

### 3.3.5 显式缓存组（raster cache 的本仓形态）

**不做启发式 raster cache**（Flutter 已在 Impeller 路径关闭，`research-declarative.md` §3.6；Qt/WPF/WinUI 全是显式开关）：

```rust
struct CachedGroup {
    effect: EffectId,
    texture: TargetId,
    key: CacheKey {
        structure_epoch: u32,       // 子树结构版本
        content_epoch: u32,         // 子树内容版本（PAINT/TEXT/CANVAS 脏 +1）
        scale_bucket: u8,           // 累计缩放桶（×1.25 一档）
        dpr_bits: u32,              // 设备 DPR（DPR 变必须失效）
        clip_hash: u64,             // 祖先 clip 值哈希（保守；见下）
        format: u32,                // target 格式（sRGB/线性）
    },
    last_used: u64,
    bytes: usize,
}
```

- **缓存键 = 上述 6 项**；**父级的 transform/α 不进键**（WPF `BitmapCache` 语义：`"Changes to the parent visual tree … transforms, scales, opacities, and effects, do not affect the cache"`，`research-declarative.md` §5.2）。
- **失效**：子树内任何 `PAINT`/`TEXT`/`TEXT_LAYOUT`/`CANVAS`/`EFFECT_FX`/`SCROLL_FX` 脏 ⇒ `content_epoch += 1` ⇒ 缓存失效并重画一次。检测方式：脏位沿 `effect.parent` 上溯到最近缓存组（O(depth)），**不做 O(子树) 扫描**；`FrameProfile` 统计「因内部 FX 失效」次数。
- **滚动**：若组内 chunk 的 `chain.scroll` 非 NONE ⇒ 该缓存组 `content_dirty`（像素会移动，位图缓存不能只改 palette），按 §3.2.8 #17 重画。
- **DPR 变化**：全表失效（`dpr_bits` 进键 + 全局 `scale_epoch`）。
- **祖先 clip**：保守进键（clip 值变化不频繁；成本可忽略）。**若某端选择在内容里烘焙祖先 clip（性能优化），必须同时保证合成 quad 不再施加该 clip**，二者只能选一。
- **触发**：显式 API `set_cache_mode(node, CacheMode::Bitmap)`（组件作者声明「静态复杂子树」：K 线底板、复杂矢量图标、静态工具栏）；**不做**按访问次数自动推断。
- **构造期拒绝**：`set_cache_mode` 时若子树内已存在动画属性锚点（`AnimationTarget` 绑定）或滚动 chunk ⇒ 返回 `EngineError::CacheModeConflict`，而不是「运行期告警」。
- **淘汰**：LRU + 显存预算 —— **缓存组是 layer 池 96 MB 预算内的 32 MB 子预算**（`96 = 层 64 + 缓存组 32`，§3.3.4 的等式），不是与 layer 池并列的第二个 32 MB。`MemoryReport` 分别报「层峰值 / 缓存组峰值 / 两者合计」，合计 ≤96 MB。

### 3.3.6 Canvas 内容随组

- `Primitive::Canvas` 的颜色由应用生成 ⇒ **不可逐图元 α**。
- 规则：**含 Canvas 的组强制 `Channel::Layer`**（`EffectNode.flags |= HasCanvas`）；`Canvas` 图元本身不参与快路径判定；`Canvas` 的 screen-bake 见 §3.2.2 #6（其父组 scale 变化 ⇒ 重发射 chunk，不靠合成 quad 缩放）。
- `CanvasText`（`Primitive::Text(Arc<CanvasText>)` 多 run 各自颜色，`paint/canvas.rs:27-30,61`）与 `Canvas` 同级：**强制 Layer**，不得走快路径。
- 删除 R-22/R-23 登记项（时点见 §5.2 P6a），并保留 ColorPicker 色板 + Dialog/Alert 的组淡出场景作为回归。
- **过渡规则**：`Channel::Layer` 在 P4b 才落地，因此 **P3d 起、直到该端 `Capabilities::layer_pass == true` 之前**（Windows：P3d–P4a；mac/Linux：P3d–**P6a**），`Primitive::Canvas` / `CanvasText` / color-glyph 的 `α_content` **恒为 1**（保留现状 R-22：Canvas 不随组 α）。⇒ **该例外在 mac/Linux 上活到 P6a**（不是「随 P4b 的原子切换一并删除」）。**理由**：若不写死，`linear_up` 会把组 α 累乘到 Canvas 上 ⇒ P3d 的「与现状逐字节一致」立刻破。用例见 §4.7.2 A6b。

### 3.3.7 计算样式继承（computed 真源 + 子树解析）

**数据**：

```rust
enum CascadeValue<T> { Inherit, Initial, Value(T) }
struct ComputedStyle {
    foreground: CascadeValue<Option<Color>>,   // Initial = 未覆盖（继续向上）
    visible: CascadeValue<bool>,
    pointer_events: CascadeValue<bool>,
    enabled: CascadeValue<bool>,
    cursor: CascadeValue<Cursor>,
    text: InheritedText,                       // 5 字段，每字段都是 CascadeValue
    subtree_visible_override: bool,            // 仅「后代可复活」闸门，**不表示本节点是否显式声明**
    subtree_pointer_events_override: bool,
    overrides: FieldMask,                      // u16：本节点**显式**声明了哪些字段（Inherit 也置位 = 显式复位）
}
// 侧表：computed: Vec<Option<Box<ComputedStyle>>>（稀疏：仅消费者与覆盖者；空槽 8 B）
```

**「显式覆盖」的标记是传播算法的数据源**：

- **判据只能用 `overrides`（`FieldMask`，u16，与 `DirtyBits` 同风格）**，不能从 `ComputedStyle` 的解析结果反推——`visible: bool` 无法区分「继承来的 true」与「显式 false」。若把 `visible/pointer_events/enabled/cursor` 写成裸值，`propagate` 的截断判据不可实现，会把「显式 disabled 的子树」在祖先恢复 `enabled=true` 时改写 ⇒ 禁用控件复活。
- **`overrides` 的唯一写入面是 `style_patch`/`CascadeValue`（L1 的原始声明）**；`computed` 只是解析结果，**不能作为 override 的数据源**（解析后信息已丢）。
- 语义规则：`Value(x)` ⇒ 显式覆盖、可截断；`Inherit` ⇒ **显式复位到继承值**（也算覆盖，`overrides` 置位，`propagate` 到它就停并写新值）；`Initial` ⇒ 未声明（继续向上，`propagate` 穿过）。
- **测试**：三态语义逐条 +「10k 树祖先 `enabled` 翻转，子树内显式 disabled 节点保持 disabled」+ 与「从 root 全量重算」的**差分测试**（随机 1 000 次 覆盖/mount/查询 后逐字段对比）。

**唯一真源规则（关闭「只更新消费者留下陈旧 computed」）**：

1. **`computed` 是解析后的有效值**，由**两个入口**写：resolve pass 与 `ensure_resolved`（规则 2；INV-D10）。**未被物化的节点没有 `computed` 条目**，任何消费面读取时必须走 `effective(node, field)` —— 它先 `ensure_resolved`，再沿父链 O(depth)（≤64）解析，并在遇到第一个 `Value(..)` 时返回。
2. **挂载/插入时**：新节点在插入的那一刻沿父链解析一次并物化（如果它是消费者或有 override），成本 O(depth)。**「不存在读到旧值」必须靠入口机制而不是结论**：`set_style`/祖先 patch 写入到帧构建中的 resolve 之间，**已物化节点**的 `computed` 仍是旧值，而 hit/focus/a11y 在同一轮泵的事件处理与帧外查询中就会读它（「先把容器 `enabled=false`，随后指针事件命中其后代」= 禁用控件仍可点）。因此**所有查询入口先 `ensure_resolved(node)`**：若 `resolved_epoch < style_epoch(或其祖先)`，沿 patch 链 O(depth) 现算一次并写回（命中已物化节点也一样）。`effective()` 是唯一读入口，`computed` 条目不直接暴露。成本记入 S3b 预算（§4.2.2），并由「帧外查询读到旧 `enabled`」的反向门禁看守（§5.4）。
3. **不必维护消费者索引**：`tin/tout`、按字段排序的消费节点列表、`O(log n)` 插入全部删除。Euler 标签不是 order-maintenance 结构（中间插入会让其后所有节点编号改变）⇒ 「O(log n) 插入/删除」不成立。

**失效 = 子树解析 + 逐字段覆盖早停**（不使用 `mark_subtree_paint` 与消费者索引）：

```
propagate(node P, field F, new_value):
    stack = [P]
    while let Some(n) = stack.pop():
        if n != P && overrides(n) 命中 F ⇒ **截断**（该子树有自己的声明，不再下钻）
        if n 消费 F ⇒ 物化 computed(n).field = new_value；按失效矩阵标脏
        push n.children
```

- **成本【算术】**：每节点一次指针追逐 + 一次字段比较 ≈4 ns；10k 子树 = **40 µs**；命中的 800 个消费者各 0.47 µs 重发射 = **0.38 ms** ⇒ 合计 ≈**0.42 ms**，门禁 **≤0.6 ms**。
- **早停的收益**：显式覆盖的子树整段剪掉（主题局部覆盖常见）；`display:none` 子树直接跳过。
- **为什么不用 WPF 的 `InheritanceContext` 依赖者列表**：它需要在每次插入/删除/覆盖时维护反向边（等价于一份消费索引），收益只在「覆盖密集」的树上才显现；本仓的继承字段消费面主要是文本/图标，覆盖稀疏，子树解析更简单（AGENTS §1.2）。

**resolve pass**（在 `refresh_styles` 之后、文本整形之前）：
1. 只处理 `dirty.STYLE` 的节点（`set_style`/主题 root patch 的写入面是唯一入口）；
2. 对每个变更字段执行 `propagate`，比较有效值，变化时按下面的失效矩阵写入；
3. 写 `computed` 与 `resolved_epoch`。

**通过顺序修正**：`refresh_styles → 焦点修复 → 文本整形(shape) → taffy 布局 → 文本行布局(layout) → 虚拟列表 → canvas text → popup settle → paint`。易错点：整形在布局前、行布局在布局后（不是同一阶段）。

**失效矩阵**：

| 继承字段变化 | 标脏 | 消费者 | 为什么不是整子树 |
|---|---|---|---|
| `foreground` | 消费者 `PAINT` | Text/Image(FollowForeground)/Geometry/Custom | **不标 TEXT/不 reshape**：颜色在 emitter 施加 |
| 文本 5 字段 | 消费者 `TEXT` + `TEXT_LAYOUT` + `PAINT` + `A11Y` | 文本/可编辑节点 | 必须重整形（只标 LAYOUT 会用旧测量） |
| 显式文本色（patch/run） | `PAINT`（不标 TEXT） | 该文本节点 | 颜色不进光栅也不进键 ⇒ 只重发射 |
| `visible` | 消费者（自身 + 祖先 override 位）`STRUCTURE` | paint/hit/focus/a11y | 严格 CSS 可复活 ⇒ 只在无 override 时整棵剪枝 |
| `pointer_events` | 消费者 `STRUCTURE`（hit 侧） | hit/scroll routing | 不影响像素（damage = 0） |
| `enabled` | 消费者 `STRUCTURE`（交互侧） | hit/focus/action/hover/a11y | 不影响像素（damage = 0） |
| `cursor` | 复用普通 hit（不新增 pick） | hover/cursor 复算 | 不影响像素（damage = 0） |

- **`visible` 剪枝**：`subtree_visible_override == false` ⇒ 父隐藏仍可整棵跳过；`true` 才下钻。判定必须含 `Value(true)` **与** `Initial`。
- **a11y 的 hidden 判定序列**：`显式 A11yPatch.hidden` **>** 模态/菜单/行窗口的隐藏规则（`hidden_outside_modal_scope` / `hidden_menu_separator` / 行窗口收养 / `hidden_by_skipped_ancestors`）**>** `computed.visible`。即继承只提供**其中一个输入**，不得覆盖上述规则；这四条规则在 `a11y/tree.rs`/`a11y/adapter.rs` 保留并在 §3.7.3 列为 P4a 的回归项。
- **`focus_ring`**：绘制在**宿主 chunk** 内 ⇒ 受宿主所在组的 α 作用；`focus_ring` **不参与继承**（不是可继承样式属性）；焦点变化按 §3.2.8 #24 标宿主 `PAINT`。
- **弹层边界**：popup 子树的继承链**从 popup 根开始**，不继承 anchor 的祖先（`PopupHost` 处断开）；`PopupFx.opacity` 是**组 α**（进 EffectNode），不进继承。
- **`A11yPatch.disabled`/`A11yOverride.disabled` 删除**：a11y 的 disabled 只读 `computed.enabled`。
- **根默认**：复用 root 节点 patch；`App::set_root_style(window, StylePatch)` 唯一写入面。

**文本编辑消费面**：

| 项 | 规则 |
|---|---|
| `Editable.resolved_text_style` | resolve pass 写入的快照（字体 5 字段 + 行高 + 字距），供 caret/选区/占位/IME 用；**不在 paint 期现算** |
| 四色（`caret_color`/`selection_color`/`placeholder_color`/`composition_color`） | 仍为**显式**字段（`text_edit.rs:439-446`），**不参与继承**；`placeholder` 颜色**恒不继承 foreground**（现状 `paint/pass.rs:2184-2187` 的 `foreground.unwrap_or(placeholder_color)` 顺序要改）。**数据源写死**：`EditableSpec.placeholder_color` 改为 **`Option<Color>`**（默认 `None`）；`None` ⇒ 用主题默认占位色（`ui_kit/kit/input.rs` 的显式 set），**`Some(c)` ⇒ 恒优先**、任何继承值都不得覆盖。⇒ 「显式优先」有了可判定的数据源；该 API 改动列入 **P2a**（`EditableSpec` 四色批次）并在 P4a 的 `rg` 检查里断言「不存在 `placeholder_color: Color`」 |
| IME composition 下划线 | 厚度/位置从 `resolved_text_style` 取；组合态变化按 §3.2.8 #25 标 `TEXT_LAYOUT`+`PAINT` |
| `EditableSpec.disabled` 删除 | `text_edit.rs` 的 **15+ 处** `spec().disabled` 改读 `computed.enabled`（`:1297,1315,1485,2213,2239,2563,2618,2716,2762,2839,3312,3373,3476,3826,4251`），列入 **P4a** 的文件清单与规模（§5.3） |
| caret 闪烁 | 现状 `CARET_BLINK_HALF=530 ms`（`text_edit.rs:35`）保留；闪烁帧只重发射行 chunk（不触发布局） |

**消费面 15 行表**：以下每行都是**要改代码的语义**，规范不得外置到其它文档；P4a 的固定回归集与 §4.7.2 的消费面矩阵一一对应。

| # | 消费面 | 读什么（唯一真源 = `computed`/`effective()`） | 失效位 | damage |
|---|---|---|---|---|
| 1 | Paint（发射） | `foreground`、`visible`、`text`（颜色除外）、`subtree_*_override` | `PAINT`（颜色/前景）/ `STRUCTURE`（visible） | 旧∪新 painted bounds |
| 2 | Text（整形 + 断行） | `text` 5 字段（family/size/weight/line_height/letter_spacing） | `TEXT` + `TEXT_LAYOUT` | 行 bounds |
| 3 | Image（tint） | `foreground`（仅 `ImageTint::FollowForeground`） | `PAINT` | 图元 bounds |
| 4 | Geometry（几何色） | `foreground` | `PAINT` | 图元 bounds |
| 5 | Layout（taffy measure/尺寸） | `text` 5 字段、`visible == false` 的 `display:none` 等价 | `LAYOUT` | 布局后 `subtree_bounds` 旧∪新 |
| 6 | Hit（命中测试） | `visible`、`pointer_events`、`enabled`（禁用子树不可命中） | `STRUCTURE`（hit 侧） | **0**（#12） |
| 7 | Focus（焦点修复/可见焦点） | `enabled`、`visible`、`focus_ring`（不继承，绘制在宿主 chunk） | `STRUCTURE` + `PAINT` | 宿主 bounds |
| 8 | Actions（动作派发） | `enabled` | 无帧内位 | **0** |
| 9 | Hover（悬停态求值） | `pointer_events`、`enabled`；**以及读该状态的 `bind_style`（#30）** | `BIND` + `PAINT` | 订阅节点旧∪新 |
| 10 | Cursor | `cursor` | 复用普通 hit（不新增 pick） | **0** |
| 11 | Scroll（滚动路由/嵌套滚动） | `visible`、`pointer_events`、`scroll` 链 | `STRUCTURE` + `SCROLL_FX` | 视口旧∪新 |
| 12 | Popup（弹层边界与 α） | 继承链在 `PopupHost` **断开**；`PopupFx.opacity` 进 `alpha_local` 因子；`PopupHit` 不影响像素 | `STRUCTURE`（边界）/ `EFFECT_FX`（P4b） | 组 bounds / **0**（blocked） |
| 13 | a11y（树投影） | `visible`、`enabled`（单源）+ hidden 判定序列（§3.3.7） | `A11Y`（分批） | **0**（#27） |
| 14 | Style pass（resolve 自身） | 全部字段的 `overrides` + 级联（`CascadeValue`） | `STYLE` | 由下游消费者各自给出 |
| 15 | Diagnostics（`FrameProfile`） | `effective()` 的「到根有效 α」等，**只读** | 无 | **0**（不进帧预算） |

**文本色合并顺序**：

```
glyph_color   = run.explicit_color            // RunHeader.color（Some 时最高优先）
                 .or(node.text_color)          // 节点级 TextStylePatch.color（显式）
                 .or(computed.foreground)      // **继承后的有效值**，不得覆盖 run 的显式色
                 .unwrap_or(BLACK)
decoration_color = 同一条链
```

- **与现状代码方向相反，必须在 P4a 翻转**：`paint/pass.rs:2131-2135` 现在是 `patch.foreground.unwrap_or(run.color)`（节点前景**压过** run 色），`:2159` 的装饰线同理；`pass.rs:4703/4626/4779-4785` 三条测试**断言的是旧方向**。P4a 的改动面含「翻转这三处 `unwrap_or` 顺序 + 改写这三条测试」，§5.4 加反向门禁「恢复 `foreground.unwrap_or(run.color)` ⇒ 测试红」。
- **为什么必须写进正文**：顺序必须在 §3/§4 就能读出来 ⇒ 否则 P4a 之后「设置了独立颜色的 run」全部变成容器前景色（用户可见回归）。

## 3.4 文本

文本是 baseline 里扩展性最差的一项（§4.2：96→1000→5000 节点 = 382 µs → 15.2 ms → 91.8 ms；每节点成本从 3.98 退化到 18.4 µs；分配 2.4 → 82.4 MiB/帧）。根因不是断行算法，而是**数据形态**：每节点一份 `ShapedLine`（`Rc<ShapedLine>` 存在 `TextSlot`，`app/text_pass.rs:785`）、每字形一条 48 B `PositionedGlyph`（`text.rs:1246-1248` 尺寸断言）、宽度级布局不共享、LRU 是 O(≤1024) 线性扫描（`text/cache.rs:87-100`）。

### 3.4.1 三级共享缓存：整形（无宽度）→ 布局（含宽度）→ 字形解析（含图集世代）

**三级键定义**：

```rust
struct ShapeKey {
    text_hash: u64,
    text_len: u32,
    shaping_style_hash: u64,      // 【新增】resolved 文本样式：family/size/weight/stretch/style/
                                  //          line_height/letter_spacing/features/variations/locale
                                  // **不含任何颜色、装饰、背景**
    font_stack_version: u32,
    locale_hash: u32,
    parley_only: bool,
}
struct LayoutKey {                // ≈56 B
    shape: ShapeKey,
    width_bits: u32,              // f32 精确位（沿用现状 laid_width_bits = width.to_bits()，**不做 1/64 量化**）
    align: u8, wrap: u8, direction: u8,
    max_lines: u16,
    ellipsis_hash: u64,
}
struct GlyphDataKey {
    layout: LayoutKey,
    ppem_bits: u32,               // 物理 ppem（1/4 px 量化）
    scale_bits: u32,              // DPR（决定子像素相位网格）
    subpixel: u8,                 // 每端一致的相位档位
    atlas_epoch: u32,             // 【新增】图集世代：换代后旧 UV 必须失效
    color_atlas_epoch: u32,       // 彩色字形页世代
}
```

| 缓存 | 内容 | 键 | 上限（字节预算反推条目） | 共享粒度 |
|---|---|---|---|---|
| `shape_cache` | `Arc<ShapedText>`（parley Layout） | `ShapeKey` | **8 MiB**（≈4 096 条） | 同文本 + 同 resolved 样式 + 同字体栈 + 同 locale |
| `layout_cache` | `Arc<ShapedLayout>`（断行结果 + 每字形 glyph id/advance/行内位置，逻辑单位） | `LayoutKey` | **16 MiB**（≈4 096 条，按字形数反推） | **同文本 + 同宽度**（表格列、状态标签、重复行） |
| `glyph_cache` | `Arc<[GlyphQuad]>`（20 B/字形） | `GlyphDataKey` | **8 MiB**（按 **24 B/字形**计：`GlyphQuad` 20 B + `Arc` 头/分配取整/淘汰水位摊薄 4 B ⇒ **≈350 000 字形**） | 同布局 + 同 ppem/相位 + 同**图集世代** |
| `atlas` | 位图（多页，页 id 全局） | `(font_epoch, glyph_id, ppem, phase, variation)` + **页内槽位**（**不含 `atlas_epoch`**：分代只放在 `GlyphDataKey` 与 `Chunk.glyph_atlas_epoch`，否则每次换代全部 tile 都不命中 ⇒ 全量重光栅） | 页数 2–8（§3.4.4） | **App 级全局跨窗口** |

- **总预算 = 32 MiB（8 + 16 + 8）**，与 §4.3.1 / §7-Q3 同一口径。
- **淘汰粒度与计费**：`layout` 持有 `Arc<ShapedText>` 的引用，所以 `shape` 条目的内存**按被引用情况计费**：淘汰优先级 `glyph > shape（无 layout 引用）> layout`；`layout` 被淘汰后其 `ShapedText` 引用释放，`shape` 才能真释放。**不宣称「三层淘汰互不影响」**。
- **为什么 `LayoutKey` 不含 DPR**：`parley` 整形在逻辑 px 下完成，`HINTING=false`（`text/raster.rs:8`）⇒ advance 随 ppem 线性缩放，布局可跨 DPR 复用；只有**字形解析**（UV/相位/量化）依赖 ppem。这样窗口在不同 DPR 显示器间拖动时，**不重跑整形与断行**，只重解析 UV + 重编 op。
- **为什么颜色不进任何键**：单体字形的覆盖率与颜色无关（灰度 AA；子像素 AA 存每通道覆盖率，仍与**颜色值**无关）；颜色在 emitter 施加（`GlyphRun.color` / 节点色 / 继承 foreground）。⇒ **主题切换（颜色）不触发任何 reshape / 重光栅**，只重发射 chunk（G4 的「外观切换 ≤10 ms」由此成立，§4.2.2）。
- **宽度不做 1/64 量化**：现状键是 `width.to_bits()`（精确 f32，`node/tree/content.rs:256,363,400,429`），量化会改变断行点、与「文本基线逐字节一致」的门禁冲突。拖拽列宽这类高频场景改用「主键 = 精确宽度 + 上一帧宽度复用（同一拖拽序列复用上一布局，宽度差 <0.5 px 时用旧行 + 重发射）」，不引入量化。
- **LRU**：clock（二次机会）或侵入式双向链表 + `Vec` 槽，O(1) 命中/插入；淘汰按字节预算（现状 `ShapeCache::get` 的 `order.iter().rev().position(...)` 是 O(1024) 扫描，命中路径上直接付掉）。
- **键的集中定义与单测**：`ShapeKey`/`LayoutKey`/`GlyphDataKey` 定义集中在 `text/keys.rs` 一处 + 单测（沿用 `text/cache.rs` 的键区分测试）；**P0 打印 `size_of`**（`LayoutKey`/`TextSlot`），若超预算按实测校准条目上限。

### 3.4.2 节点持有什么、怎么失效

```rust
struct TextSlot {                          // 目标 ≤104 B 分配（P0 打印 size_of 校准）
    layout: Arc<ShapedLayout>,             // 8  共享（跨线程只读 ⇒ Arc，见 INV-T1）
    layout_key: Arc<LayoutKey>,            // 8  与缓存共享同一个 Arc（不复制、不压缩）
    runs: SmallVec<[RunHeader; 1]>,        // 16 每 run：显式色 Option<Color> + chain + quads Arc
    explicit_style: Box<ResolvedTextStyle>,// 8  显式样式（含 decoration/background）
    laid_width_bits: u32,                  // 4  上一轮布局宽度（f32 位）
    dpi_epoch: u32,                         // 4  DPR 世代：不匹配 ⇒ 只重解析字形
    raster_pending: bool,                   // 1  图集 soft-fail 重试（沿用 stale 语义）
    placeholder_line: Option<Arc<ShapedLayout>>, // 8 可编辑节点的占位行（独立于正文行）
}
struct RunHeader {                          // 挂在 TextSlot 里（每节点每 run）
    color: Option<Color>,                   // 显式色；None = 用节点色/继承 foreground
    chain: ChainId,                         // run 级 clip/effect
    quads: Arc<[GlyphQuad]>,                // 共享字形数据（20 B/字形，跨线程）
    flags: u8,                              // 装饰线/背景/彩色字形
}
```

失效矩阵：

| 变化 | 标脏 | 重做什么 | 不重做什么 |
|---|---|---|---|
| 文本内容变 | `TEXT` | `shape`（miss 才做）→ `layout`（miss 才做）→ glyph 解析 → chunk 重发射 | 其它节点的任何缓存 |
| **resolved 文本样式（字体 5 字段）变** | `TEXT` + `TEXT_LAYOUT` | `shape`（键变）+ `layout` + chunk | 其它节点 |
| **显式色 / 继承 foreground 变** | `PAINT` | **只重发射 chunk** | 整形、断行、光栅 |
| 宽度变（布局/容器 resize） | `TEXT_LAYOUT` | `layout`（键变）→ glyph 解析 → chunk | `shape`（`ShapedText` 复用） |
| DPR 变 | 全局 `scale_epoch` | `dpi_epoch` 不匹配 ⇒ 只重解析 glyph + 重编码 op；**图集换代时**全量 glyph 重解析 | `shape` 与 `layout`（除非字体栈变） |
| 图集换代（`atlas_epoch++`） | `TEXT` + `TEXT_LAYOUT`（按 `text_nodes` 索引扇出） | 重解析 UV + 重发射；`Chunk.glyph_atlas_epoch` 不匹配的强制重发射 | `shape`/`layout` |
| 字体栈变 | 全局 `font_epoch` | 全量 reshape + `atlas_epoch++` | — |
| alpha / translate / 组 α / 滚动 | 无文本脏 | 只改 palette | 一切文本工作 |

**文本不变量（INV-T 系列）**：

| 编号 | 不变量 | 违反后果 | 守卫 |
|---|---|---|---|
| **INV-T1** | 三级缓存的 value 不可变；**跨线程共享一律 `Arc`**（`Arc<ShapedText>`/`Arc<ShapedLayout>`/`Arc<[GlyphQuad]>`），`Rc` 只允许用于 UI 线程独占的 scratch。`Chunk.payload: Arc<[Primitive]>` 必须 `Send + Sync` | `Primitive` 不再 `Send` ⇒ 无法跨线程 | `static_assert` + 只在缓存/`TextSlot` 用 `Arc`；`Primitive: Send + Sync` 断言 |
| **INV-T2** | 缓存键包含所有影响像素的输入：内容、**resolved 文本样式**、段落、宽度、locale、字体栈版本、ppem/相位、**atlas 世代**；**不含任何颜色** | 陈旧像素（容器改字号命中旧 shape）或误失效（主题切换全量 reshape） | 键定义集中 + 单测：改字号 ⇒ miss 且像素宽度变；改前景 ⇒ hit 且只重发射 |
| **INV-T3** | 颜色（显式/继承/placeholder）**只在 emitter 施加**，不进 shape/layout/glyph 键、不进光栅 | 主题切换触发全量 reshape | 颜色路径断言 `text_dirty == 0` |
| **INV-T4** | 布局不因图集 miss 失败；光栅 miss 走占位 + 下帧补齐 | 图集满时整行重排抖动 | soft-fail 测试（现有 `a_constrained_atlas_reports_skips_and_retries_next_frame`） |
| **INV-T5** | 字形数据只存一次（`glyph_cache` + 图集）；节点只持 `Arc` 与 run 头 | 每节点 48 B/字形 + 128 B 实例 | 内存断言 + `GlyphQuad` 为共享类型 |
| **INV-T6** | 首帧文本完整度 ≥90% 字形；内容完整 TTFD ≤250 ms p95 | 首屏文字逐帧「长出来」 | `first_frame.rasterized` 与 `missing_glyphs/total_glyphs` 进基线；§4.2.2 TTFD |

### 3.4.3 run 级字形数据（20 B/字形，替代 48 B + 128 B 实例；P2a/P2b 拆分）

```rust
struct GlyphQuadData { quads: Arc<[GlyphQuad]> }   // 共享，跨线程
struct GlyphQuad {                                 // 20 B
    x: f32, y: f32,                                 // 局部逻辑坐标（子像素保留）
    page: u8, gw: u8, gh: u8, pad: u8,
    uv: [u16; 4],                                   // 0..1 映射到 1/2048
}
struct GlyphRunPrimitive {                          // 进 chunk 的图元（Send）
    run: RunHeader,                                 // { color: Option<Color>, chain, quads: Arc<[GlyphQuad]>, flags }
}
```

**收益算术**：

| 项 | 现状 | B | 依据 |
|---|---|---|---|
| 每字形绘制数据 | `PositionedGlyph` 48 B（`paint/primitive.rs:89-94`）+ `GpuPrimitive` 128 B/字形（`paint/instance.rs:54`，实测 2k 文本 = 36 000 实例，`baseline.md` §6.1） | **20 B/字形** + run 头 32 B | 20 ≈ 48×0.42；实例数从「字形数」降到「run 数」 |
| 2000 文本 / 36 000 字形上传 | 36 000 × 128 B = **4.6 MB/帧** | 36 000 × 20 B + 2 000 × 32 B ≈ **0.78 MB/帧** | 【算术】；`research-gpu.md` §5.4 目标「5 000 字形 640 KB → ~100 KB」 |
| 片元取数 | 每像素读 128 B 实例 | 每像素读「run 常量（颜色/裁剪）+ 图集」，字形 quad 只走插值器 | `research-gpu.md` §2.6/§5.2（Impeller 同款：`text_color` 在帧常量、逐字形只传紧凑几何） |
| 编码成本 | 每字形一个实例（写 128 B + op 记录） | 每 run 一个 op，字形数据整块一次写 | 同上 |

**执行拆分**：

- **P2a（必做）**：三级缓存 + 键重写 + 紧凑 CPU 字形数据（20 B/字形）+ 布局/光栅分离 + 多页图集 + 文本节点索引。**GPU 侧仍是 128 B 逐字形实例**（`paint/instance.rs:54`；`pass.rs:507-521` 每个 `PositionedGlyph` 压一条），所以：
  - **实例数 = 字形数**（2k 文本全变 = 36 000 条），上传字节 = 36 000 × 128 B = **4.6 MB/帧**，**与 P2a 的任何优化无关**（共享缓存省的是整形/断行/光栅，同色合批省的是 draw 次数，二者都不减实例字节）。
  - **P2a 的上传门禁 = 相对门禁「不回归 ≤4.6 MB/帧」**（外加「payload 拷贝 0 次」）；**≤0.8 MB/帧 只属于 P2b**。「P2a ≤3.2 MB」「P2a ≤1.5 MB」在 128 B 实例形态下都不可达（3.2 MB 只够装 26 000 条 ⇒ 全变场景不可能过），因此不作门禁或压力值。
- **P2b（必做，可与 P3 并行）**：三端 `GlyphRunPipeline`（实例 = run，存储缓冲 = `GlyphQuad` 数组，VS 用 `gid` 取 quad，PS 采样图集页）；门禁 **上传 ≤0.8 MB/帧**、**实例数 ≤ run 数 + 图元数**、三端像素与 128 B 路径逐字节一致。**上传目标（4.6 MB → 0.8 MB）完全由 P2b 承担，不存在「P2a 就降到 3.2 MB」的中间态。**
- 两条路径都保留 `I2` 契约（`GpuPrimitive` 128 B 不变，run 管线是**新增独立管线**），符合「一套数据契约 + 三套 renderer」（`design/custom-gui-engine-design.md` §2.1）。
- **不允许回退**：P2b 是必做，**不接受**回滚成「保留 128 B 实例 + 上传门禁 3.2 MB」（那个回退态的验收同样不可达）。P2b 不达标的处理写死在 §6.1 R8：**上传目标整体失效，由 Q17 裁决是否接受 4.6 MB/帧**，而不是悄悄改门禁。

### 3.4.4 多页字形图集与图集世代

- 现状：字形图集**恒 1 层**（`shaders/contract.md:340-350` 把字形页固定为 layer 0），单层 2048² R8 = 4.19 M texel；4 子像素相位把 CJK 正文有效容量压到 ≈3 236 个 glyph/ppem（`research-gpu.md` §5.3 算术：16 px CJK padded 18×18 = 324 texel；4.19 M / 324 / 4 ≈ 3 236），超过就「扩页失败 → 每批淘汰 1/8 → 重建 epoch」（`text/atlas.rs:328-403`）⇒ CJK 长文滚动 + 多字号 + emoji 场景的可预见抖动源。
- 设计（`research-gpu.md` §5.4 建议 1–3【采纳】）：
  1. **字形页变页表**：`AtlasTile.page` 已存在，契约只固定 0；改成 `glyph_atlas.Sample(s, float3(uv, page))`（一行 shader 改动），页数按需 2–8；淘汰作用域变「页」而非整张。**页 id 全局**（App 级），跨窗口共享（W2 门禁验 UV 一致性）。
  2. **子像素分级**：正文小字号保留 4 相位；大字号/CJK 降到 1–2 相位；X 相位与 Y 相位分离（行高方向通常不需要相位，Impeller 有 `subpixel X/Y/All/None` 先例）。
  3. **ppem 量化对齐**：现状 1/64 px（`text/atlas.rs:18`），高 DPI 下同逻辑字号会裂成多个 key；改为按「物理 px 的 1/4 或 1/8」量化并与子像素相位网格对齐。
  4. **彩色字形页**独立多页（emoji 64 px 单层仅 ≈962 个，`research-gpu.md` §5.3）。
- **图集世代（`atlas_epoch`）语义**：
  - **App 级 `atlas_epoch` 只在「页表结构变化」时 `+1`**：新增页、淘汰页、页重建、页扩容、字体栈变（`font_epoch`）。副作用：① `glyph_cache` 的键立即不再命中（旧条目惰性丢弃）；② **`flags.HasGlyphs` 且** `Chunk.glyph_atlas_epoch != epoch` ⇒ 强制重发射；③ 由 `text_nodes` 索引把全部文本节点标 `TEXT`（**不维护 tile→chunk 反向索引**；扇出成本 O(#文本节点 × 常数)，一次/事件，`FrameProfile.atlas_fanout` 计数，门禁要求「单帧 epoch bump ≤1 次」）。
  - **单纯为「新 ppem」分配新页（不淘汰、不重建已有页）不 bump App 级 epoch**，只影响该窗口的 `dpi_epoch`（§3.6.6）⇒ **拖窗到不同 DPI 的显示器不会让其它窗口重发射**（这是 INV-W2 的可执行断言，见 §4.2.2 W3 的 `window_b.resubmitted_chunks == 0`）。
  - **页级世代**：每页一枚 `page_epoch`，只用于「该页被重建」时让引用该页的 tile 失效；`GlyphDataKey` 里存的是 **App 级** `atlas_epoch`（保守），因此页重建仍会全量失效一次——这是有意的保守，但**不发生在纯 DPR 变化**时。
- **门禁**：CJK 长文 + 3 字号 + emoji 混排场景，`evictions`/`rasters`/`misses` 降 ≥50%，`AtlasExhausted` 不触发；**强制一次重建**后像素与冷启动逐字节一致、`glyph_cache` 命中数归零（`research-gpu.md` §9.1）。

### 3.4.5 光栅 / 整形 / 布局三阶段分离与首帧完整度

现状 `layout_text` 把「断行 + 逐字形光栅 + 图集写 + 建 `ShapedLine`」揉在一个循环里（`app/text_pass.rs:725-787`），任何一处 atlas miss 都会让整行 soft-fail 并标 `PENDING_ATLAS_RETRY_GENERATION` 重试。拆成：

```
shape（缓存命中率最高，键最小）→ layout（宽度级，可共享）→ glyph resolve（ppem/相位/atlas 世代）
   → raster fill（只对 atlas miss 的字形，按预算分帧）→ chunk emit（消费 quads）
```

- **raster fill 预算**：稳态滚动 ≤64 个新字形/帧；**首帧 ≤2 000 个/帧**；**DPR 切换档 ≤2 000 个/帧、连续 ≤5 帧**（E4b 的 9 000 字形 ⇒ 5 帧内光栅完），且**占位不得改变断行/布局**（占位用旧 UV 或空白 quad，几何来自已完成的 layout）；预算内失败走「占位 + 下帧重试」，**不阻塞布局**；门禁断言「raster 帧 ≤2 ms；首帧文本完整度 ≥90% 字形（INV-T6）；DPR 切换后 **5 帧内**文本完整度 ≥90%」。
- **布局不因图集失败而失败**（INV-T4）：新设计里布局产物不含 UV，图集 miss 只影响「本帧能否画全」，不影响布局与后续缓存键。
- **跨帧补齐**：miss 的字形在下一帧的 raster pass 补齐；同一帧的 chunk 用「已知 UV 的子集 + **占位 quad**」发射。**占位策略写死**：占位必须是「上一次已知字形（同字形有旧 UV 时）+ 否则空白」；**首帧允许的缺失上限是 10% 字形**（超过则 S1 不计为达标），且 **TTFD（冷启动→内容完整）≤250 ms p95**。**首帧完整度的口径（按 Q1 裁决）**：`INV-T6` = 首帧字形完整度 ≥90%；缺失字形**逐个在下一次 raster pass 重试**（不是「整页 ≤1 帧补齐」）；大页面（如 36 000 字形 = 18 个首帧档）由 **TTFD ≤250 ms p95** 兜底，且「首帧 ≤2 000 字形/帧」与 TTFD 同时成立是可验证的两条断言（前者限帧内预算、后者限总时长）。

### 3.4.6 数字快路径 / CJK / emoji / 首帧字体

| 项 | 设计 | 依据 |
|---|---|---|
| 数字快路径 | 保留（现状开启省 **31%**：`digit_fast_path_320` 278.6 µs vs 关闭 404.3 µs，`baseline.md` §2.1）；扩展为「等宽数字 + 固定宽度缓存」：`LayoutKey` 命中时数字序列可整段复用排版 | baseline §2.1；`text/fast_path.rs` 已存在 |
| CJK | 多页图集 + 相位分级（§3.4.4）；CJK 无 hinting（现状即 `HINTING=false`），advance 线性 ⇒ 跨 DPR 布局可复用 | `research-gpu.md` §5.3/§5.4 |
| emoji/彩色字形 | 彩色页多页 + 与单色页分离的淘汰策略；`color-glyph` 不进快路径组（§3.3.3） | `research-gpu.md` §2.4/§5.3 |
| 首帧字体初始化 | **在 `Window`/`App` 初始化期预建**：字体发现、fallback 链、图集页分配、LRU 结构、`TextSystem` 热态；**不进首帧 10 ms 口径**（口径已排除引擎初始化）。同时测量「冷启动→首帧」作为独立指标（§4.2.2 S2） | 现状冷态 `text_shape_32` 1.79 ms（≈1.7 ms 固定成本，`baseline.md` §2.2）；R-3 GPU prewarm 同理 |
| 首帧字形光栅 | ≤2 000 字形/帧（首帧档），超出部分下帧补齐；首屏文本「已知 UV 子集 + 占位」策略 + TTFD 门禁（INV-T6） | 现状 `text_shape_32` 冷态 56 µs/节点（含字体初始化），热态 0.68 µs |

### 3.4.7 目标数字（与 §2.2.2 对齐）与可达性自检

| 场景 | 现状 | 目标（p50） | 分解（每节点） |
|---|---|---|---|
| 320 文本全变 | 1.48 ms | **≤1.0 ms** | style 0.15 + shape 0.4 + layout 0.8 + glyph 0.2 + run 0.1 + emit 0.1 + encode 0.2 ≈ 1.95 µs/节点 → 0.62 ms + 固定 0.15；留余量取 1.0 |
| 1k 文本全变（重复文本） | 15.2 ms | **≤2.5 ms（p95 ≤3.2）** | 2.0–2.5 µs/节点（命中率 ≥50%）→ 2.0–2.5 ms + 固定 |
| 1k 文本全变（**唯一文本 E8a**） | 15.2 ms | **≤3.5 ms（p95 ≤4.5）** | 0% 命中：shape 0.4 + layout 1.0 不可省 ⇒ 2.0–2.2 µs/节点；按 3.5 µs/节点给上限 |
| 5k 文本全变（压力值，不作门禁） | 91.8 ms | **≤12 ms** | 5k × 2.2 µs + 分配摊薄 |
| 1000 文本节点常驻内存 | 7.8 KB/节点 | **≤2.2 KB/节点且与总数无关** | §3.1.7；无每节点 `ShapedLine`，glyph 数据在共享缓存 |
| 2k 文本上传字节 | 4.6 MB/帧（36k 实例） | **P2a：不回归 ≤4.6 MB（实例数 = 字形数）；P2b：≤0.8 MB（实例数 = run 数）** | §3.4.3（3.2 MB 的中间态不可达） |
| CJK 长文图集淘汰 | 每批 1/8 + epoch 重建 | **−50% 以上** | 多页 + 相位分级 |

**「1k 文本目标可达吗」的四个前提 + 1 条修正项**（P2a 门禁逐条验证，不达标就下调目标而不是硬扛）：

1. **布局共享命中率 ≥50%**：真实页面（watch_list 8 列 × 100 行、表格、状态标签、菜单项）里重复文本+重复宽度很常见；若实测 <30%，则 E8b 目标改为 **≤4 ms**（仍比现状 15.2 ms 好 3.8×），并把「唯一长文本」列为不可优化的硬成本（shape 0.4 + layout 1.0 = 1.4 µs/节点）。
2. **布局阶段从 2.0 → 0.8–1.0 µs/节点**：靠「断行与光栅分离 + 共享 `ShapedLayout` + 去掉每节点 `Rc::new(ShapedLine)` + `measure` 移入 `TextSlot` 且不重建闭包」。若实测只到 1.5 µs，E8 目标改为 ≤4.5 ms。
3. **shape 热路径 ≤0.4 µs/节点**：实测命中路径是 **0.68 µs**（`text_pass_320_parley` 218 µs ÷ 320）。机制：避免 `TextContent::cloned()`、复用 `measure` 闭包（不再 `set_text_shaped` 每次 `Box::new`）、O(1) LRU；若压不到 0.4 µs，E8b 目标改为 ≤3.5 ms、E7 改为 ≤1.1 ms。
4. **分配次数**：现状 1k 文本 10.9 MiB/帧；目标 ≤0.5 MiB/帧（共享 + scratch 复用 + run 数据整块写）。计数分配器门禁看守（INV-ALLOC）。
5. **`measure` 归属与调用次数**：文本节点的 measure 由 `TextSlot` 提供（基于 `Arc<ShapedLayout>` 的 max/min-content，不在 measure 内断行）；taffy 每节点每轮最多 9 条 measure 缓存项（`taffy-0.15.0/src/tree/cache.rs`），E8/A.4 的分解**必须含「measure × 调用次数」一行**，否则 2k 首帧的 1.7 ms 会低估。

## 3.5 合成与渲染

### 3.5.1 三端保留（结论与证据）

| 选项 | 结论 | 证据 |
|---|---|---|
| 保留 D3D12 / Metal / Vulkan | ✅ | `research-gpu.md` §8.2 决策矩阵：保留 4.35 > 混合 4.15 > wgpu 3.30 > Skia 3.25 > Vello 2.80；§8.3 三条裁决理由 |
| 换 wgpu | ❌ | 丢 DComp / `Present1` 脏矩形 / swapchain age；5–10% CPU 验证开销；本仓 `Cargo.lock` 已清零 wgpu。**反证**：Rune（wgpu 路线）在 wgpu 之上又写 native Metal 后端 + vendor patch `wgpu-hal`（§2.6.2），说明抽象层不足 |
| 换 Skia | ❌ | 无法注册自有图元/PSO（Canvas 只有 8 类引擎图元）；`I2` 契约不成立；LTO=fat 与 C++ 冲突 |
| 换 Vello | ❌ | 官方自述 `vello_gpu` 不如 `vello_cpu` 成熟；字形缓存实验性；本仓无运行时任意路径需求 |

> 结论【保留】：三端是长期成本（3 套 shader/资源模型），但**现在替换 = 把已上线的呈现/合成/图集/像素回归全部重做**，与「性能最优先」方向相反。改动集中在 **片元取数、文本通道、damage 收口、clip/effect 表**，这些与「用哪个 API」无关。

### 3.5.2 后端无关的 RenderPlan（三端只做翻译）

```rust
struct RenderPlan {
    target: TargetId,                       // persist/backbuffer 或 layer target
    passes: Vec<Pass>,                      // 主 pass / 每个离屏层 pass / 合成 pass
    scissor: DamageRects,                   // ≤16 rect（沿用 MAX_DAMAGE_RECTS）
    ops: Vec<FrameOp>,                      // Instances / Geometry / GlyphRun / Layer(Composite)
}
struct Pass { target: TargetId, clear: ClearPolicy, ops: Range<u32>, damage: DamageRects }
struct FrameOp::Instances { start: u32, len: u32, chain: ChainId, effect: EffectId, bounds: DeviceRect }
struct FrameOp::GlyphRun  { run: u32, chain: ChainId, effect: EffectId, bounds: DeviceRect }
struct FrameOp::Layer     { effect: EffectId, chain: ChainId, layer_base: ChainId, bounds: DeviceRect }
// **`FrameOp::Layer` 的字段集唯一真源 = 本节（4 字段）**；其它章节只引用名字、不重复字段列表。
// 合成点。layer_base := chain（层组自身的 chain），显式列出以便三端实现不各自推断；
// 变换/clip/scroll 只在合成 quad 上施加一次，层内容用 rebase palette（§3.2.4/§3.3.4 的层内容空间契约）
```

- **op 表只在「结构与内容」变化时重建**；属性（scroll/alpha/transform）变化只改 palette（§3.3.2）。现状滚动帧 61% 是 O(lane) 段扫描（`c_compose_lane`，§3.2）⇒ 这条直接消灭它。
- **per-rect 实例区间**（`research-gpu.md` §0.2 #3）：每个 damage rect 有自己的 `(op 区间, 实例区间)`；不再「每个 pass 全量重放」——现状 `P×(⌈lanes/64⌉+Σ⌈idx/12288⌉)`，4 脏区帧 draw 线性放大到数十（`research-gpu.md` §2.3）。
- **op 合并条件**（沿用并放宽）：连续实例区间 + 同 `chain`（含 scroll/effect 相等）+ 同 batch key；`MAX_CHUNKS_PER_OP` 从 64 提升到「实例连续性优先」（`research-gpu.md` §4.3）。
- **target/RT 生命周期**：沿用 `RetireQueue`（按 `FrameIndex` 延迟回收，≥`MAX_FRAMES_IN_FLIGHT`）与池化（§3.5.5）。
- **`FrameOp::Layer` 没有单独的 `composite` 字段**：缩放/位移由 `chain.transform` 的 palette 施加，与普通内容同一通道（§3.2.4 的唯一施加点）；`layer_base` 与 `chain` 同值，但显式写在结构里（三端不得各自推断哪一段被层基准化）。

### 3.5.3 片元取数最小化与 4K 填充预算

**算术基线（把覆盖面积与 load 量分开）**：

| 量 | 算式 | 结果 |
|---|---|---|
| 4K 像素数 | 3840 × 2160 | **8 294 400 px** |
| 现状 solid path 片元 load | 128 B/px × 8.2944 Mpx（`quad.hlsl:44` 每像素读整个 `GpuPrimitive`） | **1.06 GB / 次全屏 pass**（load 请求量，未计缓存命中） |
| 现状最坏（clip 链 **9** 层 × 48 B + 128 B 实例） | **560 B/px** × 8.2944 Mpx（`common.hlsl:134-161`，`KYTRIX_MAX_CLIP_ITEMS = 9`） | **4.64 GB / 次全屏 pass** |
| 基线 GPU 时间的实际覆盖 | `baseline.md:333-340` 的场景是 **1280×800 / 960 内容** | **≈1.02 Mpx**，不是 4K 全覆盖；「10–22 µs」不能外推 |
| iGPU 级有效带宽【估算】 | Iris Xe 级共享内存 ≈68 GB/s | 60 fps + 50% 余量 ⇒ 每帧 load 预算 **≈0.57 GB** ⇒ **≤68 B/px 全屏单 pass**（**模型参考值**，不是硬门禁，见下） |
| 目标 | solid **0–8**、rounded **24**、shadow **40**、**clip 通道 56**（= 预合成单条 `ClipItem` 48 B + 8 B 余量）B/px；**变体级 = base 8 + 通道**（见下表：solid 0–8 / rounded 32 / shadow 48 / **clip 64**） | 4K 全覆盖单 pass ≤**0.22 GB**（比现状 1.06 GB 降 4.8×） |

**组合规则**：

- **每像素最坏 load = Σ（该 PSO 变体启用的通道）**，单位 B/px；一个图元可以同时是 rounded + shadow + clip（弹层卡片是常态）。**层 pass 的通道裁剪规则**：`Layer` 只把「合成」推迟，**不自动降低该图元在层 pass 里的取数** —— 必须显式裁通道：
  ```
  bytes_px(PSO) = base(0 或 8，插入器化后) + rounded(24 if 启用) + shadow(40 if 启用) + clip(56 if 启用)
  硬门禁：**有限变体清单**（下表 6 个，E15 必须全量覆盖）× 任一 overdraw 档 ⇒ bytes_px ≤ 68
  ```
  | 变体（`shader_contract` 的枚举） | 算式 | bytes/px | 断言 |
  |---|---|---|---|
  | `solid` | base 0 + 0 | **0–8** | ≤8 |
  | `rounded` | base 8 + rounded 24 | **32** | ≤68 |
  | `shadow` | base 8 + shadow 40 | **48** | ≤68 |
  | `clip` | base 8 + clip 56 | **64** | ≤68 |
  | `rounded+shadow` | base 8 + 24 + 40 | **72** | **>68 ⇒ 必须走 `ClipBaked`** |
  | `rounded+shadow+ClipBaked` | base 8 + 24 + 40 + clip **0**（clip 烘焙进几何） | **72 → 64**（clip 项 0，几何多 8 B 顶点但片元不读） | ≤68 |
  ⇒ 「**祖先** clip 不进层 palette（由合成 quad 施加，§3.3.4 契约⑤）」；**图元自带**的 clip 与 rounded+shadow 同时出现时，**强制 `Chunk.flags.ClipBaked`**（clip 的 56 B/px 降为 0）⇒ `rounded+shadow` 落在 **64 ≤68** ✓。若某层不允许烘焙（精度要求）⇒ 该组走 §3.3.4 的第 3 级降分辨率并计 `LayerDegraded::HalfRes`（门禁场景为 0）。**混合变体按其「真实 PSO」测**（`ClipBaked` 的 clip 项按 0），**不按 Σ 名义通道**——这把「组合必须 ≤68」变成可判定的有限清单。上述判据同时作为 §3.3.1 `judge()` 的一行：`channels_bytes(op) > 68 且不可 ClipBaked ⇒ 该 op 所在组强制 Layer（或 HalfRes 上报）`。
- **`bytes/px` 是静态可断言的算术量**：P0 用 `shader_contract` 单测**按 PSO 变体**统计「每像素 storage load 指令数 × 结构体大小」，写成 `assert_eq!(bytes_per_px(variant), 期望)`；**`gpu_gate` 只负责时间与覆盖面积，不再声称"实测 bytes/px"**（仓库里没有 PIX/Nsight 类工具链）。
- **帧级 load 预算**：4K 真实帧不只有引擎图元单 pass，必须加上两条最贵路径：
  ```
  frame_load = engine_primitives(bytes_px × 覆盖面积 × overdraw)
             + text_run(每像素采样图集页：≈4 B/px × 文本覆盖面积)
             + layer_composite(Σ 每层 33.18 MB 读 + 33.18 MB 写；层数 × 覆盖比例)
             + present_blit(4K 读+写 60 Hz = 4.0 GB/s，§3.5.4)
  相对门禁（设备无关部分）：bytes_px 的静态断言 + 帧级 load ≤ P0 实测基线 × 0.7（硬件）；`0.57 GB/帧` 只作模型参考（见下），**不当硬门禁**
  ```
- **`≤0.57 GB/帧` 的定位**：`gpu_bw_effective = 68 GB/s` 是【估算】且 **P0 在 dGPU + WARP 机器上无法实测 iGPU 共享带宽** ⇒ 该值**降级为模型参考值 + 相对门禁**（相对 P0 实测的现状 4K sweep 基线），**不进 §0 规则 4 意义上的硬门禁**。Q5-D（无硬件时的模型外推）的误差界写死为：**外推结论只在 `GPU_time_WARP(4K 全屏)` 的 ±30% 内被接受**，超出即视为口径失效、重开 Q5。

**设计（`research-gpu.md` §9.1 #1【采纳】，分两个必做切片）**：

1. **P3c（首切片，与「能验证 4K 的阶段」对齐）**：① `solid / borderless / unrounded / unclipped` 的快路径 PSO 变体，只从**插值器**读 `color/bounds`，完全不读实例结构体（0 B/px storage load）；② clip 链改「**palette 预合成单条 clip 项**」——`ClipPalette` 把整条链合成成**一个** `ClipItem`（矩形取交；圆角矩形不可精确交 ⇒ 取「最内层圆角 + 保守矩形」并置 `rounded_approximate` 位），PS 按 `clip_base` 只读**一条** 48 B（`Primitive::Clip`/`ClipOp` 已在 P3b 删除，P3c 不重复删除）。**保留 `ClipBaked` 兜底**：当链上圆角项 > 1 或子像素精度要求高时，CPU 侧把 clip 烘焙进几何（`Chunk.flags.ClipBaked`），此时 clip 的 56 B/px 降为 0；③ `gpu_gate` 的 **4K 全屏 sweep**（1/2/4/8 层 overdraw × `solid/rounded/shadow/clip` **× 混合变体 `rounded+shadow` / `shadow+clip` / `rounded+shadow+clip`** × `text_run` overdraw 1/4 × `layer_composite` 1/2 层，WARP + 真实 iGPU/dGPU 各跑一遍）并**同时输出覆盖面积（px）与 GPU 时间**；`bytes/px` 由 `shader_contract` 静态断言给出。
   - **P3c 门禁**：① **`bytes/px` 静态断言**（设备无关、当场可判定）：任一 PSO 变体 ≤ 68 B/px；**变体级** `solid ≤8 / rounded ≤32 / shadow ≤48 / clip ≤64`，其中 **clip 的 56 是「通道」预算**（变体 = base 8 + 56 = 64）；② **GPU 时间**：**硬件上** ≤0.7× **P0 用现状 shader 在 4K 全屏 sweep 上测出的基线**；**WARP 上只做 ≤1.1× 相对回归**。Q5 裁决前，②标 ⏳ 且**不阻塞 P3c 验收**（P3c 的绝对项只有 ①）。
   - **像素门禁**：clip 的单条预合成会带来「圆角近似」的可解释差异 ⇒ P3c 的 clip 变体 golden 允许 ≤1 px 边缘差，但必须**逐块解释**（`rounded_approximate` 标记的项），且 `ClipBaked` 路径必须逐字节一致。
2. **P5（剩余片元工作）**：① 阴影 ALU 预算——`analytic_shadow` 3 次 `shadow_cdf`（含 `exp`）≈60–80 ALU/px（`research-gpu.md` §2.6【算术】），快路径下「小半径/单层阴影」用查表/近似；② 渐变/圆角的插值器化；③ 三端 shader 同批 + 三端 golden。
3. **不做**：MSAA（已有解析式 AA，SDF + coverage，收益为负）、遮挡剔除、深度预通道、tile 化（除非 P0 度量显示顶点/剔除占显著，`research-gpu.md` §6.2/§0.4）。

**门禁**：① 静态 `bytes/px`（见上，设备无关、可当场断言）；② 帧级 load 的**相对门禁**：`frame_load ≤ P0 实测基线 × 0.7`（硬件）/ WARP 相对 ≤1.1×；③ 像素 golden 全绿（含 clip 的 `rounded_approximate` 逐块解释）。**绝对 4K 门槛的硬件与代理口径见 §7-Q5**：无 Iris/真实集显时，用「填充率模型 + 实测 sweep 外推」并在基线里记录误差（±30%），**不得用 WARP 的绝对数当门槛**，也**不得把 0.57 GB/帧当硬门禁**。

### 3.5.4 damage / scissor / partial present

- **damage 是渲染输入**（不只是 present 提示）：scissor 到 damage、per-rect 实例区间（§3.5.2）、层内 damage → 父 target 的 damage 扩散（§3.3.4 契约）。
- **层内 damage → 父 target 的传播**：见 §3.3.4 的「层内 damage → 父 target 的传播」三条（target 局部 scissor / 父 target 用合成 quad 设备矩形 / 缓存组另加旧∪新桶）。层内 damage **不再**直接换算到父 target（层可能在合成期被 transform/scale）。
- **partial present 按能力降级**（`research-gpu.md` §6.3）：Windows `Present1` 脏矩形（已具备，`swapchain.rs:155-177`）；Linux `VK_KHR_incremental_present`（hint，不依赖生效）；macOS 无脏矩形 → `DrawableSyncs` 按 drawable 内容年龄只 blit 变化区域（已是最优近似）。
- **整帧 blit 是唯一 GB/s 级固定成本**（4K 读+写 60 Hz = 4.0 GB/s，5K = 7.1 GB/s，`research-gpu.md` §6.4【算术】）⇒ 门禁要度量「`DrawableCopy::Full` / `CopyExtent::Full` 频率」，而不只是 draw call。
- **damage 一致性**：`DamageTracker` 是唯一入口（INV-D12），每条失效规则必须给出 damage 来源（§3.2.8）；test-support 下用 §2.6.1 B-2 的 tile diff oracle 做反向门禁（P0 建好基础设施，P1 起作为门禁，见 §4.6）。
- **per-rect 的可证伪指标**：scissor 不减少 VS 调用，GPU 侧裁剪在「不做」清单里，所以「顶点工作 ∝ damage」不可证。改成三项可测：
  1. 多脏区帧 `draw_calls ≤ 8`；
  2. **每个 rect 的 `op_count(rect) ≤ 覆盖该 rect 的 op 数上界**（用 `subtree_bounds` 预筛得到，O(log n)）+ **单调性**（rect 面积增大时 `op_count` 不减）；**不再用「全量 op_count × 面积比 × 2」** —— 32×32 的 caret damage 在 4K 下面积比 0.007%，阈值会算成 3 个 op，而覆盖它的背景/文本 op 本来就有 5–20 个，该指标必然失败；
  3. `instance_upload_bytes` 不随 rect 数线性增长（除 4K 全窗 damage 外，单帧上传 ≤0.8 MB 文本（P2b 后）/ ≤1.28 MB 实例）。
- **层/全窗 α 动画的 GPU 成本必须单独量**：4K 全窗 α-only 帧的 damage = 整层（读 33 MB + 写 33 MB ≈ 4 GB/s@60 Hz），CPU 的 5 µs 门禁看不到它 ⇒ E11/E13 增加「GPU 时间 + 整帧 blit 字节/频率」子项。

### 3.5.5 层 target 池与上传 staging 池

- **layer target 池**：按（后端、尺寸桶、深度）复用；总预算 **96 MB/窗口**（×2 档 160 MB），超限走 §3.3.4 的降级链；池健康度（命中/新建/等待/峰值/降级次数）进 `FrameProfile`。
- **上传 staging 池**：现有 payload 池（≤4 份、每次取放 2 次 `Mutex`，`render/frame.rs:208-245`）改为「按帧槽位无锁交换」（每 in-flight 帧一个独占槽，UI 只在帧开始时取、结束归还，不用 Mutex）——这与 Rune `rune-staging` 的「复用 per-frame 上传块」同构（§2.6.2 R-4）。门禁：稳态帧 0 次池锁、0 次新增分配。
- **每窗口独立**：staging/layer/persist/swapchain 都是每窗口资源（INV-D16）；图集与文本缓存是全局共享（只读）。

### 3.5.6 GPU 度量门禁

| 指标 | 采集 | 门禁 |
|---|---|---|
| GPU 帧时间（record/encode/present 三段） | 三端 `timer.rs` timestamp（现状离屏路径被丢弃，`baseline.md` §6.2，P0 必须接出） | 每个渲染层改动回归 >3% 需说明（`research-gpu.md` §11.3） |
| **覆盖面积（px）** | `gpu_gate` 每场景同时输出 | **禁止只报时间**；任何 GPU 数字必须带覆盖面积（时间与面积必须同时报） |
| **`bytes_per_px` / `ALU/px`** | **`shader_contract` 单测（按 PSO 变体静态统计）**；`gpu_gate` 只报时间与覆盖面积 | 有限变体清单（6 个，§3.5.3）逐条断言：任一变体 ≤68 B/px；**变体级** solid ≤8 / rounded ≤32 / shadow ≤48 / **clip ≤64**（= base 8 + clip **通道** 56）；**混合变体按其真实 PSO 计**（`ClipBaked` ⇒ clip 项 0），不按 Σ 名义通道 |
| `draw_calls` / `instances` / `geometry_uploaded_bytes` | `RenderStats` | 全帧 ≤8 draw；多脏区帧 draw 与 damage 面积成正比（per-rect 区间） |
| 实例/字形上传字节 | 编码器统计 | **P2a：不回归 ≤4.6 MB/帧（实例数 = 字形数）；P2b：≤0.8 MB/帧（实例数 ≤ run 数 + 图元数）**；10k 实例 ≤1.28 MB/帧 |
| `color_patch_bytes` / `instance_bytes_patched` | 编码器统计 | ≤ 脏 op 的颜色/变换字节数；E11/E13 的门禁列 |
| 帧级 load（图元 + 文本 run + 层合成 + blit） | `gpu_gate` 合成后的算术汇总 | **相对基线 ≤0.7×**（硬件）；`≤0.57 GB/帧` 只作模型参考（§3.5.3） |
| 整帧 blit 次数/字节 | compositor plan | 下降（`DrawableCopy::Full` 频率）；4K 全窗层动画单独记录 |
| `GlyphAtlasStats{hits,misses,rasters,evictions,rebuilds}` + atlas 上传字节 | `text/atlas.rs` | CJK 场景 evictions −50%；`atlas_fanout` 单帧 ≤1 次换代 |
| layer 池：峰值 / 降级次数 / loadOp | `FrameProfile` | 门禁场景 **除 A17 的结构帧允许 `Rebucket` ≤1 外，`LayerDegraded` 各变体 = 0**；`layer_targets_doubled` = 0 |

**WARP 口径警告（写死）**：WARP 的 3.6–10.8 ms 与负载**不相关**（1k box 6.2 ms 反而比 10k box 4.1 ms 慢，`baseline.md` §6.1）⇒ **WARP 只作「相对回归 + 功能/pixel golden」，不作绝对帧率代理**。绝对 60fps@4K 需要 Intel Iris 或真实集显（§7-Q5）。

### 3.5.7 三端能力差异与降级

| 能力 | D3D12 | Vulkan | Metal | 本设计用法 |
|---|---|---|---|---|
| 实例化 + texture array + 每实例层号 | ✅ | ✅ | ✅ | 现状已用；三端等价 |
| 片元内自算裁剪 | ✅ | ✅ | ✅ | 现状已用；clip palette 化后仍是三端交集 |
| rect clear | ✅ | ✅ | ❌（只有整附件 clear） | 层增量帧用 **load + scissor 透明 quad**（§3.3.4 矩阵），不依赖 rect clear |
| partial present | ✅ `Present1` | ⚠️ 扩展 | ❌ | 按端降级（§3.5.4） |
| PSO 缓存/预热 | ✅ Pipeline Library | ✅ `VkPipelineCache` | ✅ `MTLBinaryArchive` | 未使用；GPU prewarm（R-3）可借 |
| Y 翻转 / NDC 约定 | y-down，`xy∈[-1,1]` | y-down + 负 viewport | y-up，`z∈[0,1]` | **LayerPass 三端契约**（§3.3.4）写死；合成 quad 的 UV 只翻一次 |
| glyph-run 管线（新） | 需新增 | 需新增 | 需新增 | P2b；三端同批 + golden |
| **`Capabilities::layer_pass`** | ✅ **P4b 起 true** | ❌ → **P6a** | ❌ → **P6a** | 通道选择的一个 `if`：`true` ⇒ `EffectNode/α_content/α_composite` + `LayerPass`；`false` ⇒ **现状逐图元 α**（`paint_opacity` + Canvas 例外，语义完整、动画继续，**不回退也不冻结**）。§3.2.8 的平台轴与之对应；P6a 删除 false 分支 |

## 3.6 调度与线程

### 3.6.1 线程与所有权（写死）

| 线程 | 职责 | 可写 | 只读 |
|---|---|---|---|
| **UI 线程**（单线程，处理**所有窗口**） | 事件/命中/焦点/IME → 样式/继承 resolve → 文本 → 布局 → **paint（chunk 发射）** → damage → delta 构建，按窗口逐个处理 | L1 Node 树、L2 RenderTable、S1 属性链（值 + palette 快照；每窗口一套） | GPU 资源（不可直接触碰） |
| **合成线程** | 收各窗口的 `ChunkDelta` → 重建 op 表（仅在结构/内容变化时）→ 实例/glyph 编码 → 提交 → present（按窗口） | S3 GPU 资源、payload 槽位、op 表（自己的副本） | L2/S1 的**不可变快照**（`Arc` chunk、palette 拷贝） |
| **worker 线程池** | 图像解码、字体发现、文件 IO（**不做布局预计算**：`Arc<ShapedText>` 的 `Send` 未验证，首版删除该项） | 各自队列 | — |

- **跨线程类型契约**：所有跨线程共享的不可变数据一律 `Arc`（`Arc<ShapedText>`/`Arc<ShapedLayout>`/`Arc<[GlyphQuad]>`/`Arc<[Primitive]>`/`Arc<[ChunkId]>`）；`Rc` 只允许 UI 线程独占的 scratch。`Primitive`/`Chunk`/`SceneDelta` 必须有 `Send + Sync` 的编译期断言（`static_assert`）。理由：合成线程要编码 glyph run，`Rc` 会让 `Arc<[Primitive]>` 无法构造，或被迫回退到「每节点深拷贝 48 B/字形」（`Rc` 无法跨线程的死路）。原子引用计数的代价（命中路径 ≈1 ns）在 4 B/字形量级可忽略。
- **UI 只产 `ChunkDelta`**：`ChunkDelta { chunks: Vec<(ChunkId, u32, Arc<[Primitive]>)>, patches: SmallVec<[ColorPatch; 16]>, transforms: SmallVec<[TransformPatch; 16]>, palettes: PaletteDelta, order_splices: SmallVec<…>, order_base_epoch: u32, damage: DamageRects, full: bool }`，按窗口分别入队。**`patches`/`transforms` 不触发 op 表重建**（§3.2.7 的 INV-ALLOC-1 落地）；`palettes` 用变更区间而不是全量（§3.2.3）；`order_base_epoch` 让编码端能判定 splice 是否可应用（§3.2.5）。
- **合成线程绝不回调 UI**（现状 `FrameFeedback` 只回传 samples/计数；保持）。
- **测试路径**：离屏/无 sink 时允许在 UI 线程同步编码（现有 `window/frame.rs:303-320`），但**必须** `#[cfg(feature = "test-support")]` 或 `Probe` 专用入口，生产二进制不含（INV-D13）。

### 3.6.2 UI 永不等 GPU

- 删除生产路径上的同步提交（现状离屏 258 µs–3.8 ms，WARP 滚动 3.78 ms，`baseline.md` §6.1/§7.3）：`publish_decision` 后只做「入队 + 归还 payload」，present 由合成线程负责。
- UI 线程每帧不得出现 `fence.wait` / `present` / `device.poll`；`cargo xtask gates` 加一个「符号/调用点白名单」检查（生产 `ui_core` 的 UI 侧模块不得引用同步提交 API）。
- **失败模式**：合成线程落后 >1 帧时，UI 只合并新 delta，不阻塞。合并**不得**沿用现状 `SceneDelta.absorb`（`render/delta.rs:74-134` 对 old 的每个 lane 在 new 里线性 `any`，O(|old|×|new|)；10k chunk 全量帧 = 10⁸ 级比较）：
  ```
  absorb(old, new):
      ① new.full 或 old.full ⇒ 直接替换（不逐项合并）
      ② new.order_splices 非空 或 old.order_splices 非空 ⇒ **禁止 absorb**：本帧改发全量 order + full
         （位置型增量相对基准，一旦合并/丢弃就插错位置；§3.2.5 的 order_base_epoch 只用于检测，不用于修复）
      ③ chunks：用一个 per-frame 的 `Vec<u32>` slot 位图（按 `chunk.index` 置位）+ 代际校验，
         先「new 覆盖 old」再一次线性扫描输出 ⇒ **O(n+m)**
      ④ patches/transforms/palettes：按 id 覆盖（同上位图/区间合并），O(n+m)
  ```
  **删除 `same_order`**（`render/delta.rs:214` 的每帧全量 order 比较）：order 只在结构帧变化，属性帧不比较。`same_order` 进 §3.7.4 的删除/`rg` 清单。**新增 bench**：「合成线程落后 2 帧 + 10k chunk」的 absorb 帧 ≤50 µs（进 P0 的 `scenes.rs`）。

### 3.6.3 帧预算与阶段预算

- 沿用 `window/frame_budget.rs`（24–480 Hz、按 refresh 周期钳制）【保留】。
- **帧内阶段预算（以 16.67 ms 为 100%）**：

| 段 | 预算 | 占 16.67 ms |
|---|---|---|
| 事件采样 → 命中/焦点/派发 | **1.0 ms** | 6% |
| 应用逻辑（hook / 事件回调） | **2.0 ms** | 12% |
| 帧构建（样式 → resolve → 文本 → 布局 → paint → delta） | **4.0 ms** | 24% |
| 提交 → GPU 完成（含 present） | **8.0 ms** | 48% |
| 抖动保留（pacing/锁/OS 调度） | **1.67 ms** | 10% |
| **合计** | **16.67 ms** | **100%** |

  - 帧构建的 4.0 ms 再分配：样式 ≤12%（0.48 ms）、文本 ≤**45%（1.80 ms）**、布局 ≤20%（0.80 ms）、paint ≤15%（0.60 ms）、delta+编码 ≤8%（0.32 ms）。P0 埋点后按实测校准，但**总和不得超过 100%**。
  - **稳态帧 vs 批量帧**：上表是**稳态帧**（单点/属性/单节点文本）的口径。**批量变更帧**（E8a 唯一文本 3.5 ms、E8b 重复文本 2.5 ms、E10 表格 1.7 ms、E4b DPR 10 ms、E13 首/终帧 1.8 ms、E2 全量 1.5 ms、E3 resize 2.8 ms）**不套用 4.0 ms 子预算**，它们走独立口径：**允许 miss 1 个 vsync，由 TTFD / 300 ms 全量可见 或下帧补齐兜底**，且必须在 `FrameProfile` 里打 `frame_class = Bulk` 标记（门禁脚本按 class 分组对比）。**文本子预算 1.80 ms < E7 的 1.0 ms ✓；E8a/E8b/E10 都在 Bulk 类**。
  - **§3.6.4 的文本口径 = 「单文本节点更新 ≤7 µs」**；批量文本帧见 E8a/E8b 的 Bulk 口径（不设「文本帧 ≤3 ms」，它与 E8a 3.5 ms 矛盾）。
- **超预算策略**：只允许「延迟文本光栅（下帧补齐）」与「降级 clip 精度」两类，不做「静默丢帧」。
- **`run_frame_hook` 解耦**：
  - **输入契约**：`poll_resources`（异步图片/文件结果投递，`app/resources.rs:22-38`）**始终执行**；widget 的 `sync` 改为「注册时声明触发源」：`Trigger::{Input, Signal(..), Timer(..), Resource, Explicit}`，由 `FrameRouter` 按脏源调度；`request_frame_hook()` 是 `Explicit` 的公开入口。
  - **现状事实**：每轮泵无条件跑 `app.run_frame_hook()`（`platform/windows/event_loop/pump.rs:646-652`）= `poll_resources` + `FrameRouter::tick` 遍历**全部**注册 widget 的 `sync`（任意闭包，`crates/widget/src/frame.rs`）；引擎无法观察「应用层脏」，因此必须**改 API + 迁移调用方**（不是引擎内部能单方面做的）。
  - **迁移工作包**：`crates/kytrix/src/shell/root.rs`（shell tick）、`crates/widget/src/frame.rs`（注册面）、`ui_kit` 中所有 `sync`（列清单，P4a，§5.3）；规模 ≈1.5–2.5k 行。
  - **门禁**：`frame_hook_bench`（每轮泵无出帧成本）+ **S4「动画期间 hook 调用次数 = 0」且「应用状态在 N 帧内收敛」**（只数调用次数会漏掉「冻结」类 bug）；真实组件纳入：`order_book` 16 ms 自续期 tick、Spinner、settle 重算。

### 3.6.4 输入延迟预算

**口径**：端到端 S3 = 「注入事件的时间戳」→「该帧 `Present1` 完成（或 DComp frame statistics 的上屏时间）」——**必须由真实 swapchain + 真实 vsync 测得**（60 Hz 与 120 Hz 两档，各 ≥1 000 次注入，报 p50/p95/p99）；**离屏路径 + 虚拟时钟不得用于 S3/S3b**（没有 vsync 相位，只能得到 ≈`T` 或人造相位；离屏只允许测 `T` 的分项构成）。

| 段 | 预算（60 Hz） | 现状/说明 |
|---|---|---|
| 事件采样 → 命中/焦点/派发 | ≤1.0 ms | 8.3 µs/次命中（`baseline.md` §3.2）；大列表 hit-test 用 `subtree_bounds` 剪枝 |
| 应用逻辑（事件回调 + 必要 sync） | ≤2.0 ms | 取决于应用；大列表必须虚拟化（G7：挂载行恒定 ≈20） |
| 帧构建（样式→文本→布局→paint→delta） | ≤4.0 ms | 增量帧 3–4 µs（设计承诺）；**单文本节点更新 ≤7 µs**（批量文本帧 = Bulk 类，见 §3.6.3） |
| 提交 → present 完成 | ≤8.0 ms（平均半 vsync） | 合成线程 + waitable swapchain；**UI 不等** |
| 抖动保留 | ≤1.67 ms | pacing/锁/OS |
| **各段上界之和** | **16.67 ms = 1 vsync @60 Hz** | **这是上界求和，不是任何分位数** |

**相位模型与精确分位数**：设刷新周期 `T_v`、输入帧提交成本 `T`，输入在周期内均匀到达 ⇒ 错过率 `p = T / T_v`；延迟 `L = (t + T 之后的第一个 vsync) − t`：
```
p95 = T + (0.95 / (1 − p)) × (T_v − T)        // 60 Hz: T_v = 16.67 ms
p99 = T + (0.99 / (1 − p)) × (T_v − T)
p50 = T + (0.50 / (1 − p)) × (T_v − T)        // 只观测：T=0 的物理中位数就是 T_v/2 = 8.335 ms
```
代入 **S3b 的门禁值 `T = 0.8 ms`**（`p = 4.8%`）：**p95 = 16.63 ms、p99 = 33.0 ms**；`T` 增到 **0.86 ms** 时 p95 = 16.70 ms（S3b 的 0.8 只有 0.06 ms 容差，故 S3b 取 0.8 并保留抖动余量）。**`p50 ≤8.3` 在均匀相位下不可达**（中位数下界 = 8.335 ms）⇒ **p50 只观测、不作硬门禁**。

- **分位数口径的推导**：若隐含 `T ≈ 0`（忽略提交成本），「p50 ≤8.3 / p95 ≤16.7」看似成立；但按 `T = 7.0 ms`（1.0+2.0+4.0）算，`p = 42%`、p95 ≈33 ms。因此三条分位数按 §3.6.4 的相位模型一次写死；不允许「p95 ≈17.5 仍达 16.7」这类自相矛盾的表述。
- **门的最终形态（Q11=A）**：
  1. **S3b（独立门禁，S3 的可达前提）**：**输入帧提交成本 `T` ≤0.8 ms p95（60 Hz）/ ≤0.4 ms p95（120 Hz）**。**构成写死**：`T = 事件派发 + 帧构建（样式/resolve/文本/布局/paint/delta 构建）`，**不含应用逻辑（≤2.0 ms，属 §3.6.3 的独立段预算）、不含 present 等待、不含 GPU**。测法：`FrameProfile.frame_class == Input` 的同帧分段求和，取 ≥1 000 输入帧的 p95。
  2. **S3（端到端，结论门禁）**：**60 Hz：p95 ≤16.7 ms、p99 ≤33 ms；120 Hz：p95 ≤8.3 ms**；**p50 只观测**（不作门禁，也不用于推导）。S3 不得单独通过——`T` 超 0.8 ms 时 S3b 先红。
- **为什么这样定**：60 Hz 的 vsync 周期是 16.67 ms，「≤16 ms」在最坏相位下数学上不可达；Q11=A 的语义是「**1 vsync 的 p95 + 2 vsync 的 p99**」，它要求 `T` 足够小，因此把口径拆成 **S3b（提交成本，前提）** 与 **S3（端到端，结论）** 两条并列门禁。**不默认 tearing**；B/C 两个备选不采用。

- **措施（缺一不可）**：
  1. **输入帧绕过 pacing**：`FrameBudget::admits(force=true)` —— 输入到达即开始构建（现状 `FrameBudget::admits` 在 `now + interval/10 < next_allowed` 时返回 false，`note_start` 把 `next_allowed = now + interval`，`baseline.md:474-477` 明确「同一 refresh 周期内第二次请求被推迟」⇒ 60 Hz 下最坏 +16.7 ms）；pacing 只约束**自续期动画帧**。
  2. **late-latch**：帧构建开始前才采样最新输入状态（不在事件到达时立刻构建中间态）。
  3. **waitable swapchain + `SetMaximumFrameLatency(1)`**（Windows 已有 `FRAME_LATENCY_WAITABLE_OBJECT`，`swapchain.rs:126`）；present 模式由 Q11 决定（composed flip 默认；tearing 需明确许可）。
  4. **UI 不等 GPU**（§3.6.2）+ 帧预算门（§3.6.3）。
- **测量协议（写死）**：`input_latency_bench`（P5 改动面，≈0.3k 行）—— **真实 swapchain + compositor 侧**；`Present1` 完成时间戳或 DComp frame statistics 的上屏时间；**60 Hz 与 120 Hz 各一档，各 ≥1 000 次注入**，注入用「真实指针/按键事件 + 可复现的相位扫描」；输出 p50/p95/p99 与 `T` 的分项；`frame_class == Input` 过滤；**禁止离屏/虚拟时钟**。**120 Hz 的 `p95 ≤8.3` 只能由 120 Hz 环境验收**，无 120 Hz 机器时该项标 ⏳ 并登记（不阻塞 P5 的其它项）。OS 级计时口径与 §4.2.2 的 TTID/TTFD 启动协议分开（前者帧级串行、后者每进程一次）。

### 3.6.5 动画属性白名单

见 §3.3.2（`AnimationTarget::{Opacity, Translate, Scale, Rotate, Fill, Clip}`；布局属性需显式 `animate_layout` opt-in）。**不再重复**。

### 3.6.6 多窗口 / 多屏

**所有者约束**：多窗口/多屏是**必须覆盖**的门禁场景。「生产只有一个窗口」是现状描述、不是约束，它只影响迁移起点，不影响设计范围。

**资源模型（INV-W1…W4）**：

| 资源 | 归属 | 说明 |
|---|---|---|
| L1 `NodeTree` / L2 `RenderTable` / S1 链与 palette | **每窗口** | 独立 arena、独立 `window_tag`；跨窗口不共享可变状态（INV-W1） |
| swapchain（2 buffers）/ persist target / 实例镜像 / staging / layer 池 / 缓存组 | **每窗口** | §4.3.2 公式按窗口求和 |
| `Device` + `Queue` | **全局共享** | 单设备；每窗口的描述符堆**分段**（`render/windows/pipeline.rs:30-37` 的 SRV 堆分段），同一 texture 在每个窗口的堆里各建一份视图 |
| glyph / color-glyph / image 图集 | **全局共享**（页 id 全局） | 页按 `(ppem, phase, variation)` 分配；不同 DPR 的窗口共用同一图集，只是占不同 ppem 的页（避免 `GlyphQuad` 的 `page/uv` 跨窗口失效） |
| 文本缓存 `ShapeCache/LayoutCache/GlyphCache` | **全局共享**（`Arc`，只读） | 键已含 ppem/相位/atlas 世代 ⇒ 跨 DPR 窗口安全 |
| 帧预算 / pacing / damage / 焦点 / 输入队列 / `scale_epoch` | **每窗口** | 一个窗口的 DPR/清屏/预算不污染另一个（INV-W2/INV-W4） |
| **窗口资源创建（swapchain / persist / 实例镜像 / layer 池 / 描述符堆分段）** | **资源 worker 线程** | 这些 API 在驱动里通常是毫秒级（4K swapchain + 100 MB 级分配）；**UI 线程只做「present 绑定」**。W2 因此有两个口径（§4.2.2） |
| `run_frame_hook` | **App 级**（每轮泵一次，不按窗口） | 应用逻辑与窗口解耦 |

- **INV-W1**：跨窗口共享的**可变**状态为零（只允许只读缓存 + App 级 epoch）。
- **INV-W2**：每窗口的 damage/full_damage 独立；窗口 A 的 `full_damage` 不得让窗口 B 全量重画。
- **INV-W3**：图集页 id 全局有效；每个窗口的描述符堆各自登记同一页的视图；`GlyphQuad{page,uv}` 在所有窗口一致。
- **INV-W4**：每窗口有独立预算与 pacing；最小化/被遮挡的窗口 present 跳过，不阻塞其它窗口；后台窗口的动画帧降频到 1/2 或 1/4（可由 Q10 调整）。

**多屏/DPR**：窗口在显示器间移动 ⇒ 该窗口 `scale_epoch++`（**只影响该窗口**）：**图集不重建**（页 key 含 ppem，新 ppem 按需扩页；「为新 ppem 分配新页」不 bump App 级 `atlas_epoch`，§3.4.4），文本 `shape`/`layout` 命中不变，`glyph` 重解析 UV + chunk 重发射 + **该窗口** full damage。
- **App 级 `atlas_epoch` 只在页表结构变化时变**（扩页失败/淘汰/重建；§3.4.4）⇒ 此时才会全窗口重发射，且 `atlas_fanout` 计数、门禁「单帧 ≤1 次换代」。**INV-W2 的可执行断言**：只有窗口 A 的 DPR 变化时 `window_b.resubmitted_chunks == 0`（进 W3 子项）。
- **窗口调度算法**：单 UI 线程服务 N 个窗口时按以下顺序（写死）：
  1. **输入帧优先**：任窗口有输入 ⇒ 该窗口的 `FrameBudget::admits(force=true)` 帧**先于**任何自续期动画帧；
  2. 其余窗口按 **deadline = `next_present + interval`** 升序（最紧的先做）；
  3. **同一 vsync 内最多为 K 个窗口构建**（`FrameBudget::max_windows_per_tick`，默认 K=2；超出者顺延一帧，计入 W1b）；
  4. 后台/被遮挡窗口的配额按 INV-W4 降频（1/2 → 1/4）；
  5. **跨窗口合计 CPU 预算**：`Σ_w 帧构建(w) ≤ 8 ms p50 / ≤12 ms p95`（W1b），超限走「非活动窗口降频」而不阻塞活动窗口。
  6. **UI CPU 超预算的降级**（与 GPU 降级分开列）：非活动窗口的帧构建降频一档；活动窗口的 `Bulk` 帧允许 miss 1 vsync。

**降级链（超预算时）**：① 非活动窗口降帧率（1/2 → 1/4）；② 非活动窗口的层池/缓存组先淘汰；③ 活动窗口按 §3.3.4 的层降级链；④ **UI CPU 合计超 W1b** ⇒ 非活动窗口帧构建降频（⑥）；⑤ 仍超则拒绝创建新窗口（`EngineError::WindowBudgetExceeded`，诊断上报，**不静默**）。

**窗口资源的创建时机**：`create_window` 在 UI 线程只登记窗口与 `present` 绑定；swapchain/persist/实例镜像/layer 池/描述符堆分段在**资源 worker 线程**创建（每窗口一份，`WindowResources::pending → ready` 状态机）。首帧在资源未 ready 时**跳过 present**（无 damaged present），不阻塞第一窗口。

**多窗口 a11y / IME / 焦点**（以下是设计归属，不是门禁句）：

1. **每窗口 a11y adapter**：`a11y/adapter.rs` 的实例按窗口持有（`WindowA11y { window, tree, focus_scope, pending_epoch }`），事件投递走该窗口的 a11y 队列；**模态作用域与焦点作用域都挂在窗口上**（INV-W4 的可执行形式）。生命周期 = 窗口生命周期；窗口销毁时先 `detach` 再释放，**不跨窗口共享可变 a11y 状态**。
2. **IME 组合态归属与提交时机**：组合态由**获得焦点的窗口**的 `text_edit` 会话持有（`CompositionState { window, node, range, preedit }`，全局单实例）。焦点从 A 移到 B 时：**先对 A 的会话 commit（preedit 写回文本 + 派发一次编辑事件）→ 再清空组合态 → 再对 B 启用 IME**（现状 `interaction/focus.rs:280,305` 的 per-window `set_ime_enabled` 是起点）。commit 失败（节点已卸载）⇒ **丢弃 preedit、不写回**（不产生幽灵编辑）。W3 加断言「commit 后文本内容与 caret 位置一致」。
3. **IME 光标区数据来源**：由 `RenderSlot.bounds_local` + `TransformPalette` **现算**（不读 `computed`、不读 paint 中间态），与 hit-test 用同一份几何；组合态变化按 §3.2.8 #25 标 `TEXT_LAYOUT`+`PAINT`。文件清单：`window/{focus,a11y}.rs`、`a11y/adapter.rs`、`text_edit.rs` 进 §3.7.3 的 P6a 行。

**门禁 W1–W4 + W1b（写进 §4.2.2；**W1/W2/W3/W4 = P6a 硬门禁；W1b 按 Q16=A 为「尽力、记录不阻塞」**）；多窗口最小切片在 P3d 后先跑 W2'/W3'，其资源部分移到 P6a 的 W2a**：

| # | 场景 | 门槛 |
|---|---|---|
| **W1** | 2 窗口（4K + 1440p），其中 4K 窗做 441 节点弹层 α/scale 动画、1440p 窗滚动 10k 虚拟列表 | 两窗口均 60 fps；4K 窗每帧 CPU p50 ≤3 ms、p95 ≤4 ms；合计 GPU（两窗口）≤8 ms；每窗口内存/显存在 §4.3.2 公式内；`RenderStats` 按窗口分列 |
| **W1b** | 4 窗口（2 滚动 + 1 动画 + 1 静态） | **UI 线程合计**帧构建 p50 ≤8 ms / p95 ≤12 ms；`max_windows_per_tick` 生效（顺延计数可观测）。**门禁强度 = 尽力：记录进基线、不阻塞 P6a 验收** |
| **W2** | 第二窗口创建 → 首帧 | **两个口径**：① 建窗 → 首帧 CPU 提交 **≤10 ms**（**不含资源创建**，资源在 worker）；② 建窗 → 首帧可见 **≤100 ms**（含资源创建）。第一窗口在同帧的帧时间回归 **≤1 个 vsync（16.7 ms）**；图集/文本缓存命中不下降 |
| **W2'** | 第二窗口（同进程离屏 / feature-gated fake window）+ 每窗口独立 damage/palette/`atlas_epoch` | 每窗口 `damage` 互不包含、无跨窗口 `full_damage`；`RenderStats`/`MemoryReport`/`FrameProfile` **按窗口分列可导出**；`atlas_epoch` 的页级/App 级拆分生效。**不含「建窗不阻塞首窗」与 `WindowResources` 状态机**（这两项要 P6a 的资源 worker ⇒ 见 W2a） |
| **W2a** | 第二窗口**真实创建**：资源 worker 创建 swapchain/persist/实例镜像/层池/描述符堆分段 | 首窗 p95 帧时间回归 ≤1 vsync；`WindowResources::pending → ready` 可观测；W2 的 ①② 两个口径同时成立；**不阻塞首窗**（§5.4 反向门禁：改成 UI 线程同步创建 ⇒ W2 的 CPU 提交口径红） |
| **W3** | 焦点在 A 窗，B 窗滚动/动画 | A 的输入延迟：S3b `T ≤0.8 ms p95` 且端到端 p95 ≤16.7 ms（§3.6.4，Q11=A）；B 的帧 CPU ≤3 ms；A 无残影（damage 不跨窗口）；`run_frame_hook` 每轮泵只跑 1 次；**A 窗 DPI 变化 ⇒ `window_b.resubmitted_chunks == 0`**；**A 窗有 IME 组合态时焦点移到 B ⇒ 组合态被提交（commit）且 B 的 IME 启用** |
| **W3'**（P3d 后最小切片） | A 窗焦点、B 窗滚动 | A 的帧 CPU 不回归（≤3 ms）；两窗口 `damage` 互不包含；无跨窗口 `full_damage` |
| **W4** | 强制一次图集换代（CJK 压力）后两窗口各截一帧 | 两窗口像素正确、`GlyphQuad` UV 一致；`atlas_fanout` 记录；**两窗 a11y 焦点/模态作用域互不污染**（改 `enabled`/`visible` 不跨窗口泄漏） |

### 3.6.7 合成器侧滚动（Q14=B：P6b 必做）

现状滚动仍由 UI 线程驱动（`window/paint.rs:55-99,260-309` 的 scroll 槽快路径）。把滚动放到合成线程（UI 无唤醒）会改变输入/命中/裁剪的时序语义。**Q14=B 定为必做**：排在 **P6b ③**，前置条件 = P6a 的 W1/W1b–W4 与 S3/S3b 全绿；验收见 §5.2 P6b。

## 3.7 API / 迁移面

### 3.7.1 应用层可重写范围（所有者已授权）

- 允许破坏式重写：`ui_kit` 组件 API、`NodeBuilder`、`TextStyle`、`StylePatch`/`PaintSpec` 字段、`App`/`Window` 的观测面（`FrameStats` 等）、`EditableSpec`（`disabled` 删除）、`FrameRouter` 的 sync 注册面（触发源声明）。
- **不变**：`App`/`Window`/`NodeTree` 的类型名与基本生命周期（创建窗口、挂节点、信号绑定、`frame()`）；错误类型继续强类型（AGENTS §3）。
- **`NodeId` ↔ `NodeSlot` 是永久双表示**：`NodeId`（12 B，含 generation + window tag）是**对外 API 边界类型**；`NodeSlot`（u32）是**内部下标**。二者不是兼容层：转换只在 API 边界（`tree.get(NodeId)` / `tree.id_of(NodeSlot)`），热路径不做转换。`children()`/`parent()` 等遍历 API 返回/接受 `NodeSlot`；需要 `NodeId` 的调用点（`a11y`/`focus`/`popup`/`text_edit`/`hit_test` 等 ≈360 处）在边界处转换。这条决策即 §7-Q13（这些模块随 P3 迁移）。

### 3.7.2 `ui_kit` 保留 / 重写建议

| 模块 | 建议 | 理由 |
|---|---|---|
| 主题 / 颜色角色 / `StyleBuilder` / `PaintBuilder` | **保留 + 扩展** | 与性能路径无直接冲突；`foreground`/字体继承在这一层减少 80 处重复绑定 |
| 容器/列表/表格/树/虚拟列表 | **保留 API、改内部实现** | 已依赖 `E3` 变高虚拟列表；B 的 chunk/RenderSlot 对组件透明 |
| 文本/输入（`input`/`select`/`markdown`） | **重写文本 API**（`TextStyle` → `TextStylePatch` + `TextParagraphStyle` + run patch）；**四色迁移**（`caret/selection/placeholder/composition`） | 生产调用点计数 = 274/503/442/227/54；四色见 §3.3.7 |
| 交互控件（button/toggle/…） | **改语义**：`interactive` → `pointer_events` + `enabled` 两轴 | 三态语义见 §3.3.7 |
| 浮层（overlay/layer/tooltip/dialog） | **保留结构、接 effect 表** | popup 的 α/scale 动画改走层属性通道（§3.3.2）；`PopupFx`/`PopupHit`/`pivot` 三拆分 |
| `ImageContent.modulation` | **改 `ImageTint::{None, Explicit, FollowForeground}`** | 三态语义见 §3.3.7；默认 `None` 不染头像/品牌图 |
| `paint_opacity` / `interactive` / `TextStyle` / `A11yPatch.disabled` / `EditableSpec.disabled` | **删除** | §3.1.8、AGENTS §1.1（单源）；**删除时点见 §5.2 单一真源**：`paint_opacity` 的**字段删除 = P6a**（P4b 只删 Windows 路径的使用）；`interactive`/`EditableSpec.disabled` = P4a；公开 `TextStyle` = P2a 起分批、P4a 收口 |

### 3.7.3 迁移顺序与文件清单

| 阶段 | 迁移内容 | 文件清单（关键） |
|---|---|---|
| **P1** | 无 API 变化（脏列表 + 同步提交删除 + FrameProfile）；应用层零改动 | `paint/pass.rs`、`node/dirty.rs`、`node/tree/dirty.rs`、`window/frame.rs`、`render/delta.rs`、`paint/instance.rs` |
| **P2a** | 文本 API 破坏（`TextStyle` → patch）；`ui_kit` 文本/输入/表格迁移；**四色** | `text/**`、`app/text_pass.rs`、**`app/canvas_text.rs`**、**`window/canvas_text.rs`**、`text_edit.rs`（文本样式读取部分）、`ui_kit/src/kit/input.rs`（四色）、markdown/table |
| **P2b** | 无应用层 API；三端 glyph-run 管线 | `render/{windows,metal,vulkan}/**`、shaders |
| **P3a–P3d** | `Node`/`Scene` 内部字段外移 → `ui_core` 内部 + `test_support`；`NodeSlot` 边界 API | `node/**`、`paint/**`、`render/**`、`app/frame.rs`、`window/paint.rs`、`test_support/record.rs`、`benches/perf.rs`、**`a11y/{tree,adapter}.rs`（6 011 行）**、**`text_edit.rs`（5 004 行 / 71 处 `NodeId`）**、**`focus/**`**、**`popup/{anchor,dismiss,settle,animation}.rs`**、**`layout/hit_test.rs`**、**`interaction/**`**、**`window/{focus,a11y}.rs`**；分配：`text_edit.rs` 与 `a11y/**` 落 **P3a**（≈0.4k + 0.8k），`focus`/`popup`/`hit_test`/`interaction` 落 **P3d**（≈0.8k），合计 Q13 的 +2k |
| **P4a** | 继承/动画白名单/`run_frame_hook` 注册面；`interactive` 删除、`ImageTint` 迁移、`EditableSpec.disabled` 删除；**文本色顺序翻转（`pass.rs` 3 处）+ 3 条现有测试改写**；**`interaction_subscribers` 订阅表（#30）** | `app/inherit/**`（新）、**`text_edit.rs`（15+ 处 `spec().disabled`）**、`a11y/{adapter,tree}.rs`、`paint/pass.rs`（色序）、`crates/widget/src/frame.rs`、`crates/kytrix/src/shell/root.rs`、`ui_kit` 交互控件 |
| **P4b** | `StylePatch.opacity` 从值语义逐图元 → 组语义（**仅 Windows 的 `LayerPass`**）；`paint_opacity` **只在 Windows 渲染路径停用**（字段保留到 P6a） | **Windows 端**的 layer pass、`paint/**`、`popup/**`、`ui_kit` 浮层 |
| **P6a** | mac/Linux `LayerPass`；**`paint_opacity` 字段删除** + `Capabilities::layer_pass` 的 false 分支删除；窗口资源 worker（W2a）；多窗口 a11y/IME 三行；应用侧分帧挂载 | 三端 `render/**`、`node/tree.rs`（字段）、`window/**`、`a11y/adapter.rs`、`text_edit.rs`（IME 组合态）、`ui_kit` 列表/表格/树 |
| **P5/P6** | 合成/线程/输入延迟/多窗口，无应用层 API（除 Q10 的窗口 API） | `render/**`、`window/**`、三端 compositor |

### 3.7.4 旧 API/字段删除清单（汇总，避免遗漏）

见 §3.1.8（Node 字段）+ §3.7.2（`ui_kit` 面）。**统一规则**：任何旧路径必须在同一提交内删除（AGENTS §1.1），不留 `#[deprecated]`、不留兼容层、不留「新旧双写」。

**P6 的 `rg` 断言清单**：`paint_opacity`、`inherited_opacity`、`with_opacity`、`interactive`、公开 `TextStyle`、`Scene.lanes`、`LaneRange`、`MAX_LANES_PER_OP`、`LaneStore`、`Aabb` 旧侧表名、`layout_cache`（HashMap 形态）、`Rc<ShapedLine>`、`tin`/`tout`、`paint_visited`（改 `paint_scanned`）、**`same_order`**（§3.6.2 删除）、**`ClipOp` / `Primitive::Clip`**（§3.1.8 删除）、**`scale_bucket_scale`**（§3.3.4 删除，从未存在过的新量）、**`paint_ctx`**（P3d 删除）、**`PalettesSnapshot`**（改 `PaletteDelta`）、**`placeholder_color: Color`**（改 `Option<Color>`，§3.3.7/P2a）。P4a 另加一条**顺序断言**（不是 rg）：`pass.rs` 的三处 `foreground.unwrap_or(run.color)` 必须已翻转为 `run.color.or(foreground)`（§3.3.7 的文本色公式）。

---

# 4. 性能预算与门禁

> 本章把 §1.4 的目标换算成「可执行的门禁表」。所有数字都标了来源：**目标（设计承诺）** vs **基线（实测）** vs **推导**。门禁的执行体是 `cargo xtask gates`（本仓已有，`design/custom-gui-engine-design.md` §6.7）新增的 `--step bench` 与现有 `--step layer`（像素）。
> **两条总则**：① 任何绝对门禁的常数必须在 P0 有【实测】或【算术】出处（§0 规则 4）；② 每阶段的门禁都分成「**相对门禁**（不回归，P0 即可用）」与「**绝对门禁**（设计承诺，回填实测后生效）」。

## 4.1 目标换算

| 目标 | 换算 | 预算分配（CPU / GPU） |
|---|---|---|
| **60fps@4K 集显** | 16.67 ms/帧 | CPU ≤3 ms（稳态增量）/ ≤5 ms（全量或文本帧）；GPU ≤8 ms；其余给合成/present/抖动。GPU 侧的可验证单位是 **`bytes/px` 与 `ALU/px`**（§3.5.3）：4K 全屏单 pass ≤68 B/px、总 load ≤0.57 GB/帧（**模型参考值，不进硬门禁**，§3.5.3/§4.5 第 9 条）、solid 快路径 ≤8 B/px。**WARP 只作相对回归**（§4.5）；绝对门槛需要硬件或模型外推（§7-Q5） |
| **120fps@1440p 独显** | 8.33 ms/帧 | CPU ≤3 ms；GPU ≤1 ms（RTX 5080 上 1.02 Mpx 覆盖 10–22 µs，`baseline.md` §6.1；1440p 全覆盖 3.69 Mpx 按 ≤68 B/px 估算 ≤0.25 GB/帧） |
| **输入延迟 ≤16 ms** | 注入事件 → present 完成（真实 swapchain / vsync） | **Q11=A**：S3 = **60 Hz：p95 ≤16.7 ms、p99 ≤33 ms；120 Hz：p95 ≤8.3 ms；p50 只观测**（present = composed flip + waitable，不默认 tearing）；**S3b = 输入帧提交 `T` ≤0.8 ms p95（60 Hz）/ ≤0.4 ms（120 Hz）是可达前提**（相位模型 §3.6.4：`p95 = T + 0.95/(1−p)(T_v−T)`、`p99 = T + 0.99/(1−p)(T_v−T)` ⇒ `T=0.8` 时 **16.63 / 33.0 ms**）。各段上界之和 16.67 ms 是**包络**不是分位数 |
| **UI 首帧 ≤10 ms** | mount → 首帧 CPU 提交 | 口径：引擎/窗口/GPU 已初始化；不含磁盘/网络/设备创建（§7-Q1 = Q1-①）。门禁页面 ≤2,000 节点/200 文本/2,000 字形 ⇒ 预算 10 ms，模型值 ≈2.2 ms（§4.2.2）；**10k 节点模型 10.1 ms（1× 余量），不作门禁**；另设 TTFD「内容完整（TTFD）≤250 ms p95」 |
| **多窗口/多屏** | **2 窗口硬承诺 + 3–4 窗口尽力**（§7-Q16） | 每窗口 CPU ≤3 ms；W1 双窗口合计 GPU ≤8 ms；**W1b 4 窗口 UI 合计 p50 ≤8 / p95 ≤12 ms**；每窗口 GPU 按 §4.3.2 公式；后台窗口降频；W1/W1b–W4（§4.2.2） |
| **内存越低越好** | 每节点 / 总量 / GPU | CPU（**Q2=A**）：混合页面 ≤**1.8 KB/节点**（模型 1.46 KB）、10k ≤**17 MiB**（模型 14.2，`f=1.30` 端点 16.5）、50k ≤**85 MiB**（模型 71.1，`f=1.30` 端点 **82.6**）、每节点分配 ≤**1.5× 节点数**（设计达成 1.0–1.2，§3.1.2）；文本节点 ≤2.2 KB 且与总数无关（**P3b 生效**）；纯容器 10k ≤12.5 MiB / painted 10k ≤13.0 MiB（`INV-M1/M1b`）；文本缓存池 **32 MiB**（**Q3=A**）。GPU（**Q3=A**）：固定 **≈109.4 MB** + 池 **≤212 MB**（= 独占层 64 + 缓存组 32 + 图集摊派 84 + 扩容预留 32）⇒ **单窗口上限 ≈321.4 MB**、典型 **≈209.4 MB**（§4.3.2 逐项算式；门禁与裁决见 §7-Q2/Q3） |

## 4.2 预算表（场景 × CPU × GPU × 内存 × 上传/draw）

### 4.2.1 引擎原语场景（`benches/perf.rs` 的扩展，单机串行）

| # | 场景 | 规模 | CPU p50 | CPU p95 | 分配/帧（INV-ALLOC） | 基线（现状） |
|---|---|---|---|---|---|---|
| E1 | 单点色变 | 1k / 10k / 50k | **3 / 3.5 / 4 µs** | 6 / 7 / 8 µs | ≤1 次/chunk | 10.9 / 95.1 / 775.7 µs（probe）；29.6 / 325.1 µs（criterion） |
| E2 | 全量重绘 | 10k | **≤1.5 ms** | ≤1.8 ms | = 脏 chunk 数（≈10k 次 Arc，≈1.6 MiB payload） | 1.51 ms（criterion）/1.98 ms（probe） |
| E3 | resize（改尺寸） | 2k / 10k | **≤280 µs / ≤2.2 ms** | 350 µs / 2.6 ms | ≤0.5 MiB | 304 µs（2k，84% taffy）/≈2 ms（10k） |
| E4a | DPR 1.0↔1.5（无文本） | 2k | **≤260 µs** | ≤350 µs | ≤1 MiB | 459 µs（compose 282 + delta 113） |
| E4b | **DPR + 500 唯一文本** | 2k | **≤10 ms，且 5 帧内文本完整度 ≥90%** | ≤14 ms | ≤4 MiB | 未测 |
| E4c | **DPR + a11y 激活** | 2k | **≤10 ms**，且「首个完整 a11y 快照 ≤3 帧」 | ≤14 ms | ≤1 MiB | 未测（a11y full run O(N)，`a11y/adapter.rs:264-288`） |
| **E4d** | **DPR 1.0→1.5 + 活动 Layer**（层内 500 唯一文本 + 层组 α 动画） | 2k + 1 活动层 | **≤10 ms，且该层 target 按新 dpr 重建后层内文本与直接渲染逐字节一致** | ≤14 ms | ≤4 MiB | 未测 |
| E5 | 滚动 1 px | 10k 行 | **P1 ≤10 µs；P3d ≤5 µs** | 15 / 8 µs | 0（属性帧） | 22.6 µs（compose 13.7） |
| E6 | 变高虚拟列表滚动（**含 order splice + delta 增量**） | 10k 行（挂 24） | **≤12 µs** | ≤20 µs | ≤挂载行数 | 8.7 µs |
| E7 | 文本 320 全变 | 40×8 | **≤1.0 ms** | ≤1.3 ms | ≤0.3 MiB | 1.48 ms / 1.78 MiB |
| E8a | **文本 1k 全变（唯一文本）** | 1k | **≤3.5 ms** | ≤4.5 ms | ≤0.6 MiB | 15.2 ms / 10.9 MiB |
| E8b | **文本 1k 全变（重复文本）** | 1k | **≤2.5 ms** | ≤3.2 ms | ≤0.5 MiB | 15.2 ms / 10.9 MiB |
| E9 | 文本 5k 全变（压力，不作门禁） | 5k | ≤12 ms | ≤16 ms | ≤2 MiB | 91.8 ms / 82.4 MiB |
| E10 | 表格 200×8 全变 | 1600 单元 | **≤1.7 ms** | ≤2.2 ms | ≤1 MiB | 2.94 ms / 2.67 MiB |
| E11 | 弹层 FadeScale（α+scale，**含首帧与终帧**） | 441 节点 | **≤5 µs（首/终帧 ≤1.0 ms）** | ≤15 µs | 属性帧 0；首/终帧 ≤0.3 MiB | 45.1 µs（p95 88.9） |
| E12 | Dialog+scrim（动画外/动画中） | 462 节点 | **≤4 µs / ≤8 µs** | 10 / 20 µs | 0 | 4.2 µs / p95 90.1 µs |
| E13 | 组 α 0→1（10k 子树；首帧结构变化/中间帧/终帧/**内容增长档 A17**） | 10k | **≤2.5 ms / ≤5 µs / ≤2.5 ms**（增长档：结构帧 ≤2.5 ms、增量帧 ≤8 µs） | 3.0 / 8 / 3.0 ms | **≤0.5 MiB（首/终帧，payload `Arc` 复用 ⇒ 0 新分配；只重建 chunk header）** | 9.6 ms（全脏路径） |
| E14 | 容器 foreground 变（10k 子树 / 800 消费者）—**阶段归属 P4a** | 10k/800 | **≤0.6 ms** | ≤0.8 ms | ≤0.2 MiB | 旧计划估算 0.2–0.5 ms 标脏 + 全量重绘 |
| E15 | **4K 填充 sweep**（**6 个有限变体**：solid / rounded / shadow / clip / `rounded+shadow` / `rounded+shadow+ClipBaked`，每个变体的 `bytes_px` 算式见 §3.5.3 × overdraw 1/2/4/8 × **text_run 1/4** × **layer_composite 1/2 层**） | 4K 全屏 | `bytes/px` 静态达 §3.5.3 目标（任一变体 ≤68） | GPU ≤8 ms（硬件）/ WARP 相对 ≤1.1× | 0 | 128 B/px solid；**560 B/px 最坏**；覆盖面积 1.02 Mpx |
| E16 | **10k 兄弟 fanout**（build/追加/中插/删除/DFS） | root 10k 子 | **build ≤3.4 ms/10k（320 ns + 6% 抖动）；不回归上限 4.3 ms**（现状 4.28） | — | — | `mount_boxes(10_000)` fixture |
| E17 | **图集换代扇出**（强制 1 次重建） | **10k chunk 中 1k 文本**（9k 非文本） | 该帧 ≤E8b 的 1.5×；**且 `dirty_chunks.len() == 1 000`**（9k 非文本 chunk 不进 `dirty_chunks`） | — | 0 | 现状「每批淘汰 1/8 + epoch 重建」；规模与子断言见 §3.2.2 规则 5 |
| E18 | **层内滚动**（fade 中的弹层内含 10k 行虚拟列表，滚动 1 px） | 441 节点层 + 10k 行 | **≤8 µs**（比 E11 的 5 µs 宽 60%，因为层内容要重画一个视口） | ≤12 µs | ≤0.3 MiB | 未测（本项为固定门禁）。**子断言**：累计滚动 64 px 后 `LayerDegraded::Rebucket` 仍为 **0**（层内内容不因滚动而涨桶，§3.3.4 契约⑦）；`layer_base` 自身 scroll 走 #17-② ⇒ 本项不重画、CPU ≤2 µs |

> **E11/E13 的附加门禁列**：E11、E13 的每一档（中间帧/首帧/终帧/增长档）都必须同时报 **`instance_reencoded`（每帧重编码实例数）、`color_patch_bytes`、`instance_bytes_uploaded`** 三列（`FrameProfile` 字段，P0 交付；字段清单见 §5.2 P0）。门禁：**中间帧 `instance_reencoded == 0`**、`color_patch_bytes ≤ 脏 op 的颜色/变换字节数`、`instance_bytes_uploaded ≤ 0.8 MB（P2b 后）/ ≤4.6 MB（P2a 期间）`。**E11/E13 的「内容增长后第 N 帧」档位**（A17）必须与中间帧分开列，不得只报稳态。

> **E1 的三档一致性**：1k/10k/50k 三档必须同时满足两条 —— `(t_50k − t_1k)/49k ≤0.05 ns/节点` **且** `p50(50k) ≤4 µs`。取 **3/3.5/4 µs**（斜率 `(4−3)/49k = 0.020 ns/节点`）即同时成立；现状斜率 15.5 ns/节点（`baseline.md` §4.1）。

### 4.2.2 真实应用场景（`baseline.md` §9.2 的 G1–G8 + S + W）

| # | 场景 | 规模（挂载节点） | 引擎侧 CPU p50 / p95 | GPU（4K，硬件） | 内存（CPU） | 上传/draw |
|---|---|---|---|---|---|---|
| G1 | `workspace_multi_pane`（4 pane） | 3k–5k | 单点更新 ≤8 µs；pane 切换帧 ≤3 ms | ≤2 ms | **3k ≤5.5 MiB / 5k ≤8.5 MiB**（模型 4.3 / 7.1 MiB；`f=1.30` 端点 5.0 / 8.3 MiB的「5k 在 f=1.30 必超 8 MiB」） | draw ≤8；≤0.5 MB/帧 |
| G2 | `orderbook_depth_animation`（100 档，62.5 Hz tick） | ~800 | **≤0.5 ms p95**（75 文本 + 25 canvas quads） | ≤1.5 ms | ≤2 MiB | draw ≤8；≤0.2 MB/帧 |
| G3 | `x_feed_media`（50 条，4 媒体） | ~1.2k | 滚动帧 ≤2 ms；图片到达帧 ≤5 ms | ≤3 ms | ≤3 MiB（+图片图集 ≤33.6 MB） | 图片按 tile 增量上传；draw ≤8 |
| G4 | `markdown_wide_table`（200×20） | **8,401** | **首帧 ≤10 ms（分帧挂载）+ 300 ms 内全量可见**；稳态 ≤2.5 ms；**外观（颜色）切换 ≤2 ms（不 reshape）**；字体切换 ≤20 ms（分帧） | ≤3 ms | ≤16 MiB | draw ≤8；≤1.3 MB/全帧 |
| G5 | `gallery_overlay_live_preview` | 175 + 背景 pane | 打开 ≤2 ms；每次按键重建 ≤3 ms（防抖后 ≤1.5 ms） | ≤2 ms | ≤2 MiB | draw ≤8 |
| G6 | `updater_notes_markdown`（64 KiB，10 表） | ~12k | **首帧 ≤10 ms（分帧挂载）+ 300 ms 内全量可见**；形态切换 ≤8 ms | ≤3 ms | ≤22 MiB | draw ≤8 |
| G7 | `instrument_selector_virtual`（10k 行） | ~120（挂 20 行） | 滚动帧 ≤2 ms；`set_items(10k)` ≤5 ms（应用侧） | ≤2 ms | ≤2 MiB | draw ≤8 |
| G8 | `settings_translation_page` | ~600 | 每轮 pump（不出帧）**≤0.05 ms**；切页 ≤5 ms | ≤1 ms | ≤2 MiB | — |
| **S1** | **UI 帧构建**（新页面 mount→CPU 提交；warm engine） | **2,000** | **≤10 ms**（Q1-①；10k 模型 10.1 ms，**不作门禁**）；**同时满足 `INV-T6`：首帧字形完整度 ≥90%，否则 S1 不计达标** | 不适用（CPU 提交口径，不含设备/字体/vsync） | ≤4 MiB | ≤0.5 MB |
| **TTID** | **冷启动 → 首帧显示**（进程启动→第一个 present 上屏，**含**设备创建/PSO/字体初始化） | 同 S1 | **≤150 ms p95**（Q1-②，对齐 Android TTID / Apple launch metric）；**测量协议见下方「启动测量协议」**（M≥30 次全新进程，cold/warm 两档） | — | 常驻 ≤60 MB | — |
| **TTFD** | **冷启动 → 内容完整**（对齐 Android `reportFullyDrawn`：全部文本字形就位、无占位、无缺图） | 同 S1 | **≤250 ms p95**（Q1-③）；**首帧允许占位，但缺失字形/内容 ≤1 帧补齐** | — | — | 首帧字形预算 ≤2 000/帧 |
| **S2**（TTID 的分段观测） | 进程启动→窗口可见 / →设备就绪 / →首帧提交 | — | 各段只**观测**不设门禁（用于定位 TTID 超标的原因） | 同上 | — | — |

**启动测量协议**：
- **样本总体**：**M ≥30 次全新进程启动**（每次进程结束再起）。`t0` = **进程创建时间**（`GetProcessTimes` / `/proc/<pid>/stat` 的 starttime，或父进程记录的 spawn 时刻；**不得用 `main` 入口**）；`t1` = **第一个 present 完成**（DComp frame statistics 或 `Present1` 返回后的首个上屏时间戳）；`t2` = 引擎 `fully_drawn` 回调（全部字形就位、无占位、无缺图）。
- **两档定义**：**cold**（首次启动 / 重启后：OS 文件缓存 + 字体缓存 + PSO 缓存均为空）与 **warm**（同一二进制的第 2 次及以后启动）。两档**分别报 p50/p95**；**CI 只对 warm 做回归门禁**，cold 进基线 JSON 并按 Q5 口径标注设备。
- **交付物**：`xtask gates --step startup`（≈0.3k 行含脚本），**不是** `benches/first_frame.rs`（进程内 bench 拿不到「进程启动」时刻，且设备/PSO/字体初始化每进程只有一次 ⇒ 只能测热态；`first_frame.rs` 只保留 S1 的进程内测量）。
| **S3** | 输入→帧（注入 pointer/按键 → **真实 present 完成**） | G7 场景 | **60 Hz：p95 ≤16.7 ms、p99 ≤33 ms；120 Hz：p95 ≤8.3 ms；p50 只观测**（Q11=A 修正；**必须与 S3b 同时达标**；协议见 §3.6.4 的 `input_latency_bench`：真实 swapchain、60/120 Hz 两档、各 ≥1 000 次注入、禁离屏/虚拟时钟） | — | — | — |
| **S3b** | **输入帧提交成本**（**事件派发 + 帧构建**，**不含应用逻辑（≤2.0 ms 独立段预算）、不含 present 等待/GPU**） | G7 场景 | **≤0.8 ms p95 @60 Hz；≤0.4 ms p95 @120 Hz**（**是 S3 的可达前提**；构成写死见 §3.6.4，P3d 起 `ensure_resolved` 的 O(depth) 解析也计入本项） | — | — | — |
| **S4** | 每轮泵无出帧（`run_frame_hook`） | G1 | **≤0.1 ms p95**；动画期间 hook 调用 **0** 且应用状态 N 帧内收敛 | — | — | — |
| **W1** | 双窗口（4K + 1440p），4K 窗弹层动画 + 1440p 窗滚动 | 441 / 10k 行 | 每窗 ≤3 ms p50 / ≤4 ms p95 | 合计 ≤8 ms | 按 §4.3.2 公式 | draw ≤8/窗；上传按窗分列 |
| **W1b** | 4 窗口（2 滚动 + 1 动画 + 1 静态）UI **合计** | — | **p50 ≤8 ms / p95 ≤12 ms**（UI 线程合计，含事件+构建） | — | — | `max_windows_per_tick` 顺延计数可观测 |
| **W2** | 第二窗口创建 → 首帧 | — | **① CPU 提交 ≤10 ms（不含资源创建）② 首帧可见 ≤100 ms（含资源创建）**；第一窗口帧时间回归 **≤1 vsync** | — | — | 资源在 worker 线程创建（§3.6.6） |
| **W3** | 焦点在 A、B 滚动/动画 | — | A：S3b T ≤0.8 ms 且端到端 p95 ≤16.7 ms；B 帧 ≤3 ms；A 无残影；**A 窗 DPI 变 ⇒ `window_b.resubmitted_chunks == 0`**；**A 窗 IME 组合态在焦点转移时提交，且 commit 后文本内容与 caret 位置一致**（§3.6.6 三行设计）；**B 窗随即启用 IME** | — | — | — |
| **W4** | 图集换代后双窗口像素 | 1k 文本/窗 | — | — | — | 两窗像素正确、UV 一致；**两窗 a11y 焦点/模态互不污染** |

**关键口径声明**：

- G1–G8 的节点规模来自 `baseline.md` §9.1 的静态源码计数；**它们不是"整页数据量"，而是"实际挂载节点数"**（虚拟化生效时按挂载算）。
- **G4/G6 的「打开」采用分帧挂载**：8,401 节点首帧建完 + 外观切换 ≤10 ms 按本文常数不可达（mount 2.1 + layout 1.26 + paint 1.09 + style 0.84 + **text 4 000×2.0–2.5 µs = 8–10** + encode 0.5–0.84 ≈ 13.8–16.1 ms）。做法：①「外观（颜色）切换」不再 reshape（颜色不进文本键，§3.4.1）⇒ 只重发射 chunk ≈1.1 ms；②打开采用「首帧只挂视口内 + 后续 2–3 帧补齐」，门禁改为「首帧 ≤10 ms 且 300 ms 内全量可见」；③**「分帧挂载」是应用侧改造，作为工作包排进 P6（`ui_kit` 列表/表格/树的 mount 分片，≈1–1.5k 行）**，在它到位前 G4/G6 的「打开」门禁标为**条件门禁**，且 P6 的验收必须先跑「分帧挂载 API 存在性」检查；引擎侧只承诺「首帧只发射视口内 chunk」的等价能力（`subtree_bounds` 剪枝）。
- **G4/G6 的内存门禁与压缩杠杆**：`NodeCold` v3 后 G4/G6 在 `f = 1.30` 是 **13.9/16 = 87%** 与 **19.8/22 = 90%**⇒ **杠杆 ①③ 降为可选**（P3a 末实测 > 门禁 80% 才开启）；门禁本身仍按 ≤16/≤22 MiB 的绝对值判定。**G1 另按 3k ≤5.5 / 5k ≤8.5 MiB 两档**（§4.2.2 的 G1 行）。
- **CPU 预算与 GPU 预算分开看守**：CPU 预算按上表；GPU 预算在硬件 GPU 上按 §3.5.3 的 `bytes/px` 与 sweep 门禁，WARP 上只做相对回归（§4.5）。
- **首帧 S1 的 10 ms 是"mount→CPU 提交"**：不含 GPU 设备创建、字体系统初始化（初始化期）、首次 present 的 vsync 等待（§7-Q1）。
- **多窗口按窗口分列**：`RenderStats`/`MemoryReport`/`FrameProfile` 都必须能按窗口输出（W1 的验收依赖它）。

## 4.3 内存预算表

> **单位口径（写死，避免混用）**：**CPU 侧**（每节点 / 10k / 50k / 文本缓存）一律用 **MiB**（`bytes / 1_048_576`）；**GPU 侧**（swapchain/persist/target/池/图集，§4.3.2）一律用**十进制 MB**（`bytes / 1_000_000`，与设备规格口径一致）。两张子表的数字**不可互相换算后混用**；`§2.2.3`/§3.1.7 的 `KB` 指 1024 B。

### 4.3.1 CPU 侧（与 §3.1.7 对齐）

| 项 | 预算 | 现状 | 说明 |
|---|---|---|---|
| 混合页面每节点 | **≤1.8 KB**（Q2 裁决；模型 **1.46 KB**，`f=1.30` 端点 1.69） | 3.3–3.8 KB | §3.1.7 字段账（`NodeCold` v3；`f` 只作 P0 校核，**不参数化门禁**） |
| 纯容器 10k（`mount_containers_10k`） | **≤12.5 MiB**（模型 6.27，`f=1.30` 端点 7.3） | 37.0 MiB | `INV-M1`（生效阶段 P3a；夹具对象写死） |
| painted 叶子 10k（`mount_boxes(10_000)`） | **≤13.0 MiB**（模型 11.1，`f=1.30` 端点 12.9） | 37.0 MiB | `INV-M1b` |
| 混合 10k | **≤17 MiB**（模型 **14.2**；`f=1.30` 端点 **16.5**，两端点都在门禁内） | 37.0 MiB | `INV-M2`（生效阶段 P3a） |
| 混合 50k | **≤85 MiB**（模型 **71.1**；`f=1.30` 端点 **82.6** = 1732 B×50k/2²⁰） | 159.5 MiB | `INV-M4`（生效阶段 P3a） |
| 每节点分配次数 | **≤1.5 × 节点数**（Q2 裁决；**设计达成 1.0–1.2**：`NodeCold` v3 单次分配 + `NodeAux` 0/1 次，见 §3.1.2 规则 1） | 建树 428 ns/节点、≥3 次分配 | `INV-M6`（生效阶段 **P3a**，进 §4.4 P3a 验收） |
| 文本节点 | **≤2.2 KB/节点**，且同字形数下 1k 与 5k 每节点差值 ≤5%（**生效阶段 P3b**；P2a 只要求文本相关内存 ≤0.6 KB） | 7.8 → 15.1 KB | `INV-M3` |
| 文本缓存总量（shape+layout+glyph） | **≤32 MiB（8 + 16 + 8）**，`glyph_cache` 按 24 B/字形计（≈350 000 字形） | ShapeCache 16 MiB + 每节点 ShapedLine | §3.4.1 |
| 图元/payload | **每帧 ≤ 4 in-flight × (实例 + op + clipboard)**，无重复副本 | 3 份图元副本（§5.2） | `INV-D4` |
| palette | `#transform ≤ #group`、`#clip ≤ #clip_container × depth`、`#effect ≤ #group`；10k 页面 1k 组/2k clip → **≈0.5 MiB**（双缓冲 ×2）。**P6b④（layout-translate 外提）后 `#transform ≈ #Quad/Image 节点数`**（10k×24 B×2 = 0.48 MB ≈ **0.46 MiB**），合计仍 ≈1 MiB 量级 | 无 palette（逐图元烘） | §3.2.3 |
| 侧表高水位 | `MemoryReport` 暴露高水位/当前/容量利用率 + 空闲帧收缩后可观测下降 | 13 张侧表永不缩容 | §3.1.3 |

### 4.3.2 GPU 侧（每 4K 窗口；含多窗口公式）

**固定开销（不可回收）**：

| 项 | 算式 | 字节 |
|---|---|---|
| swapchain（2 buffers，DComp flip） | 2 × 3840 × 2160 × 4 | **66.36 MB** |
| persist target | 3840 × 2160 × 4 | **33.18 MB** |
| 实例/op 镜像（3 in-flight） | 3 × 10 000 × 128 B | **3.84 MB** |
| 上传 staging（3 槽） | 3 × 2 MB | **6.00 MB** |
| **固定合计** | | **≈109.4 MB** |

**每窗口独占的可回收池（LRU/降级链管辖）**：

| 项 | 上限 | 说明 |
|---|---|---|
| layer target 池 | **64 MB**（×2 档 128 MB） | §3.3.4 公式；层池 96 MB 中的层部分 |
| 显式缓存组 | **32 MB** | **layer 池 96 MB 内的子预算**（`96 = 层 64 + 缓存 32`）；×2 档 = 128 + 32 = **160 MB**（§3.3.4 的等式） |
| **每窗口独占池合计** | **96 MB**（×2 档 160 MB） | 「96 是否含缓存组」已写死 |
| **图集扩容预留** | **32 MB** | Q3=A 裁决的池 212 里的第三项：为单色页 4→6、彩色页 2→3、或「单窗口独享一份图集副本」预留 |

**App 级共享（只读；不按窗口重复计费）**：

| 项 | 上限 | 说明 |
|---|---|---|
| 字形图集（单色） | 4 页 × 4.19 MB = **16.8 MB** | 2048² R8 = 4.19 MB/页；页 id 全局（§3.4.4） |
| 彩色字形图集 | 2 页 × 16.8 MB = **33.6 MB** | 2048² RGBA8；emoji 压力场景 |
| 图片图集 | 2 页 × 16.8 MB = **33.6 MB** | 2 页（4 页 64 MB 超预算） |
| **共享合计** | **84 MB** | **只计一次** |
| **每 4K 窗口「池」口径合计（Q3=A 的 212）** | 96（独占）+ 84（图集摊派）+ **32（扩容预留）** = **212 MB** | 212 是所有者裁决值；这里的会计第一次把它拆成可核对的三个组成。**289.4 = 109.4 + 96 + 84 是「不含预留」的分解，不是上限**（上限 = 321.4） |

| 口径 | 数值 |
|---|---|
| **每 4K 窗口上限（Q3=A）** | 109.4 + 212 = **≈321.4 MB**（若启用 ×2 层档：109.4 + (160 + 84 + 32) = **≈385.4 MB**） |
| **每 4K 窗口典型（LRU 稳态）** | 109.4 + 16（层）+ 84（图集）= **≈209.4 MB**（预留 32 不计入典型） |
| **多窗口公式** | `GPU_total(N) = Σ_w [fixed(w) + 96] + 84 + 32`；`fixed(1440p) = 2×14.75 + 14.75 + 3.84 + 6 = ≈54.1 MB`，`pool(1440p)` 同比例缩小（典型 8 MB） |
| **W1 双窗口（4K + 1440p，典型）** | (109.4 + 16) + (54.1 + 8) + 84 = **≈271.5 MB** |
| **双 4K 上限** | 2×(109.4 + 96) + 84 + 32 = **≈526.8 MB**（超预算时按 §3.6.6 降级链：非活动窗降频/先淘汰池） |
| **4 窗口（W1b 场景）上限** | 4×(109.4 + 96) + 84 + 32 = **≈937.6 MB** ⇒ 触发降级链（非活动窗 1/2 帧率 + 池先淘汰） |

> **Q3=A 的会计**：「池 ≤212 / 上限 ≈321」这组数拆成可核对的组成 —— **212 = 独占池 96（层 64 + 缓存 32）+ 图集摊派 84 + 扩容预留 32**；`×2 档 160 = 128 + 32` 与公式自洽；图集只计一次。**4K 的 3 个 surface（swapchain 2 + persist 1）本身就是 100 MB 级**，任何 4K 引擎都付这个成本；降低手段只有「swapchain buffer 数」「图集页数」「层池上限」三个旋钮，已列在 §7-Q3。

## 4.4 每阶段门禁

| 阶段 | 相对门禁（P0 起可用） | 绝对门禁（回填实测后生效） | 测量方法 |
|---|---|---|---|
| **P0** | criterion 21 项 ±10% 复现；`startup/damage_oracle/frame_hook/fill_sweep/absorb` bench 可跑；`size_of` 清单打印；**`perf-probe` 构建与无 feature 构建的 `frame_full_10k` 偏差 ≤5%** | 分段耗时可见、GPU 时间可读、`MemoryReport` + 计数分配器可用（**均在 `--features perf-probe` 构建下**）；**4K sweep 的 `bytes/px` **静态**基线（按 PSO 变体）+ 时间基线**；**分配因子 `f` 实测回填**；**TTID/TTFD 基线** | `cargo bench -p ui_core --bench perf`（无 features）+ 新 benches + `xtask gates --step bench --features perf-probe` |
| **P1** | E1 三档不随 N 增长（斜率 ≤0.05 ns/节点）、E2 不回归（≤1.6 ms）、`paint_scanned ≤2×dirty`、像素 golden 全绿、**同步提交调用点 = 0**、**祖先上下文失效**（改容器 opacity/clip ⇒ 后代重发射数 = 子树节点数；改 clip ⇒ 只重发射受影响 chunk） | E1 p50 3/3.5/4 µs；E5 ≤10 µs | criterion + probe（分段）+ golden + 符号检查 |
| **P2a** | E7/E8a/E8b/E10 不回归；**文本相关内存（`TextSlot` + 每节点文本对象）≤0.6 KB 且 1k/5k 差值 ≤5%**；**上传 ≤4.6 MB（不回归，实例数 = 字形数）**；DPR 切换 5 帧内完整度 ≥90% | E7 ≤1.0 ms、E8a ≤3.5、E8b ≤2.5、E10 ≤1.7；atlas evictions −50%；TTFD 达标；`atlas_fanout` 单帧 ≤1 次换代 | criterion + 分配器 + `GlyphAtlasStats` + first_frame |
| **P2b** | 三端 glyph-run 像素与 128 B 路径逐字节一致 | **上传 ≤0.8 MB/帧；实例数 ≤ run 数 + 图元数** | 三端 golden + `RenderStats` |
| **P3a** | 10k fanout 正确（E16 ≤4.3 ms）；`tree_build_*` 不回归 >20%；内存分项账单；**101 次 randomized 槽位复用后每张平行表归零（含 HashMap 型 `interaction_subscribers`）**；`size_of(NodeHot) == 84`；**`S1`（2k，无文本）与 W1 的 S1 分项不回归 >5%** | **`INV-M1/M1b/M2/M4/M6` 按 §3.1.7 的绝对值判定**（**不按 `f` 判定**；`f` 只作 P0 校核）；`INV-M6` = 建树期 `alloc ≤1.5×节点数` + 稳态 `≤dirty+8` | memory bench + `MemoryReport` + 计数分配器 |
| **P3b** | 像素 golden 零 diff（chunk 替代 lane）；chunk 拷贝次数 = 0；`order_is_consistent`；**`ClipOp` 已删除且 `rg` = 0**；**`INV-M3`（文本节点 ≤2.2 KB）** | E2 ≤1.5 ms；E3 ≤280 µs（2k）；`own_chunks`/`subtree_chunks` 一致性 | golden + criterion + 不变量单测 |
| **P3c（4K 首切片）** | WARP 相对回归 ≤1.1×；像素 golden 全绿（三端，clip 的 `rounded_approximate` 逐块解释） | **`bytes/px` 静态断言：任一变体 ≤68；变体级 solid ≤8 / rounded ≤32 / shadow ≤48 / clip ≤64（其中 clip 的 56 是通道预算，变体 = base 8 + 56 = 64）**（设备无关、当场判定）；GPU 时间：硬件 ≤0.7× P0 基线（Q5 裁决前 ⏳、不阻塞） | `shader_contract` 单测 + `gpu_gate` 4K sweep（覆盖面积 + 时间） |
| **P3d** | `paint_scanned ≤2×dirty`；order splice 正确（含删除首子/重排）；E1/E5 不回归；**α 变化仍走 `PAINT` 子树重发射（= 现状）**；Canvas 不随组 α（A6b） | E1 3/3.5/4 µs；E5 ≤5 µs；E6 ≤12 µs | criterion + 反向门禁 |
| **P4a** | 继承/a11y/text_edit/widget sync 的 v3 用例全绿；S4 的 hook 调用与状态收敛；**显式覆盖不复活**（显式 disabled 在祖先恢复后仍 disabled）；**文本色顺序已翻转** | S4 hook=0 且状态收敛；`text_edit.rs` 无 `spec().disabled`；**E14 ≤0.6 ms** | 语义矩阵（§4.7）+ `rg` + frame_hook_bench |
| **P4b** | 组 α 语义矩阵（§4.7.2，**Windows 端**）全绿；**层池 `LayerDegraded` 各变体 = 0——唯一例外：A17 的结构帧允许 `Rebucket` ≤1（增量帧 0）**；**Windows layer golden 切新基线**；**mac/Linux golden 零 diff**（`layer_pass=false` 路径保持现状逐图元 α，**且 α 动画仍随每帧变化 = 不回退、不冻结**）；**W2'/W3' 数据面切片绿**（§3.6.6） | E11 ≤5 µs（首/终帧 ≤1.0 ms）、E12 ≤8 µs、**E13 ≤2.5 ms**（含增长档 A17）、**E18 ≤8 µs**、**E4d（DPR + 活动层重建）≤10 ms**；Canvas 随组正确；重叠像素正确；**A2/A3/A11–A17 全绿（Windows）**；**三端统一 golden 属 P6a** | popup bench + Windows golden + mac/Linux 零 diff + 池统计 |
| **P5** | UI 帧无同步 fence；多脏区三项可证伪指标；整帧 blit 频率下降 | **S3b（输入帧提交 ≤0.8 ms p95 @60 Hz / ≤0.4 @120 Hz）+ S3（60 Hz：p95 ≤16.7 ms、p99 ≤33 ms；120 Hz：p95 ≤8.3 ms；p50 只观测）**；4K 阴影/渐变 ALU 达标；WARP 相对 ≤1.1× | `input_latency_bench`（真实 present/vsync）+ GPU timer + `RenderStats` |
| **P6a** | G1–G8 + S1/TTID/TTFD/S3/S3b/S4 全绿；**W1/W2/W2a/W3/W4 全绿；W1b 记录（尽力）**；内存/显存预算全绿；**三端 golden 统一**；**过期路径 `rg` 为 0**（含 `paint_opacity` 字段与 `Capabilities::layer_pass` 的 false 分支）；**应用侧分帧挂载 API 存在性检查**；**S1 行的 `INV-T6`（首帧字形完整度 ≥90%）纳入** | 同左（全部生效） | `xtask gates --platform win\|mac\|linux --step fast\|quick\|layer` + `--step startup` + bench |
| **P6b（Q14=B）** | 四项条件项各自的相对门禁：动画帧 hook 调用 0；参考渲染器逐像素差 ≤1 LSB；滚动帧 UI CPU ≤2 µs；全量帧发射量 −60% | 四项全部达绝对门禁（§5.2 P6b 验收） | 参考渲染器差分 + FrameProfile + golden |

### 4.4.1 E 类场景 → 阶段归属（唯一归属表；不在此表即为无效门禁）

> **门禁必须有阶段归属**：`E4b/E4c/E17` 若只作为「场景」存在于 §4.2.1、而 §4.4 的阶段行不提它们，就是没有验收落点的「孤儿门禁」；层内滚动（`E18`）与快路径命中率同理。下表是**唯一归属**，任何 E 场景不在此表内即为无效门禁。

| 场景 | 首个生效阶段 | 门禁形态 |
|---|---|---|
| E1 / E2 / E4a / E5 / E6 | P1（E1/E5）；P3b（E2/E4a）；P3d（E6） | 绝对 |
| E3 / E7 / E8a / E8b / E9 / E10 | P2a（E7/E8a/E8b/E10）；P3b（E3）；E9 永不入门禁（压力值） | 绝对 / 压力 |
| **E4b**（DPR + 500 文本 + 5 帧完整度） | **P2a** | 绝对（10 ms + 完整度） |
| **E4c**（DPR + a11y 快照 ≤3 帧） | **P4a**（a11y 投影在 P4a 才接 computed） | 绝对 |
| **E4d** | **P4b**（层 target 有效键含 dpr，P4b 才有层） | 绝对（10 ms + 层内文本逐字节一致） |
| E11 / E12 | P4a（首帧，仅测 CPU）/ **P4b**（含层，完整） | 绝对（P4b 为准） |
| E13 | **P4b** | 绝对 |
| **E14**（容器 foreground） | **P4a** | 绝对 |
| E15 | **P3c**（首切片）+ P5（剩余片元） | `bytes/px` 静态 = 绝对；GPU 时间 = 相对 |
| E16 | **P3a** | 相对（不回归 ≤4.3 ms）+ 目标 3.4 ms |
| **E17**（图集换代扇出） | **P2a** | 绝对（≤E8b × 1.5 + 单帧 ≤1 次换代 + `dirty_chunks` 恰为 1k 文本 chunk） |
| **E18**（层内滚动） | **P4b** | 绝对（≤8 µs） |
| **快路径命中率** | **P4b** | 绝对：gallery 场景 `Linear` 命中率 ≥60%，统计口径 = `FrameProfile.fast_path_hits / fast_path_candidates`；反向门禁「强制全 Layer ⇒ 命中率断言红」（§5.4） |
| **W 类场景的归属** | **W1/W2/W2a/W3/W4 → P6a**；**W2'/W3'（数据面最小切片）→ P3d 之后** | W2a = 真实建窗 + `WindowResources` 状态机（P6a 开头）；W2'/W3' 只验数据面（每窗口 damage/palette/report 分列、A 焦点 B 滚动时 A 帧 CPU 不回归）。**任何 W 场景不在此表内即为无效门禁** |

## 4.5 测量纪律（硬要求）

0. **三种构建形态必须分清**：
   | 构建 | features | 含什么 | 用途 |
   |---|---|---|---|
   | **生产 release** | 无 | 无 `FrameProfile`/无 `RenderStats`/无诊断面（`#[cfg(feature="perf-probe")]` 全部不编译） | 出货；**不可观测** |
   | **门禁构建** | `--features perf-probe` | `FrameProfile`（分段/计数/池健康度/`channel_redecided`/`fast_path_hits`/`frame_class`/`color_patch_bytes`/`instance_bytes_patched`/**`instance_reencoded`**/**`instance_bytes_uploaded`**）+ `MemoryReport` + 计数分配器 + `RenderStats` | **所有 §4.4 门禁与 §4.2.1/§4.2.2 的测量**；`cargo bench --features perf-probe`、`xtask gates --step bench --features perf-probe` |
   | **golden/录制构建** | `--features test-support` | 帧录制、tile diff oracle、像素 golden | §5.4 反向门禁、`--step layer` |
   - **`test-support` 与 `perf-probe` 正交**，可以同时开；但**基准数字（criterion 主锚）只在「无 test-support」下有效**（规则 1）。
   - **代价（如实登记）**：Q7=C 意味着**生产不可观测**——线上无法采集分段耗时、层池健康度、atlas 扇出；性能回归只能靠「门禁构建的 bench/golden + 用户反馈」发现。缓解：① P0 的 `.review/perf-baseline.json` 成为唯一回归基线；② 每个 PR 必须跑门禁构建；③ 不引入任何「生产侧轻量计数器」（那会变成运行时开关，与 C 冲突）。
   - **推断与后果**：`FrameProfile` 在门禁构建里的开销必须 <1%（否则门禁数字不可用于与生产比较）；P0 验收加「`perf-probe` 构建的 `frame_full_10k` 与无 feature 构建的偏差 ≤5%」。
1. **基准必须不带 `test-support`**：带该 feature 时 `FrameRecord` 捕获会让 10k 场景失真 **53×**（1223 µs vs 22.6 µs，`baseline.md` §3.3）。执行方式：
   - `cargo bench -p ui_core --bench perf`/`--bench scenes`（benches 无 `required-features`，`[features]` 无 default ⇒ 默认不带）；
   - 在 `benches/*.rs` 顶部加 `#[cfg(feature = "test-support")] compile_error!("bench 不得带 test-support");`（编译期硬门）；
   - `xtask gates --step bench` 显式传 `--no-default-features` 并在日志里记录 feature 集合。
2. **单机串行**：bench 与编译不并行（会抬高一个量级）；AC 供电；固定视口/DPR；同一进程内不同场景之间 `black_box` 隔离。
3. **至少 30 帧、报 p50/p95/p99**（criterion 用 default + 自定义 `sample_size`；probe 用 40 帧 + 8 预热）；**微秒级帧用「重复 N 次取总时间 / N」**（probe 的 29 次 `Instant::now()` = 0.7 µs/帧，占 3–4 µs 目标的 12–23%，直接用单次计时会失真）。**本条只适用于帧级指标**；启动指标（TTID/TTFD）按 §4.2.2 的「M≥30 次全新进程」协议，S3/S3b 按 §3.6.4 的「≥1 000 次注入 + 真实 vsync」协议。
4. **WARP 只作相对回归**：同一机器同一场景，改动后比改动前 >1.1× 即失败；**不设**「WARP 上 60fps@4K」的绝对门槛（§3.5.6 + §7-Q5）。
5. **像素门禁**：`opacity=1` 且**无组层、无任何继承字段差异**的用例 **零 diff**；opacity<1/组层用例按新语义重建基线，并保留「旧数学」反向门禁（证明组层确实改变了数学）；golden 覆盖圆角/clip 嵌套/阴影/渐变/CJK/emoji/图片/DPR 1.0–2.0（`research-gpu.md` R2）+ **Canvas + popup scale** + **层 2 damage 区只变 1 区**。**两条例外（写死）**：
   - **文本像素**不用「逐字节」口径：`§3.4.4` 的子像素相位分级（4→1–2 相位）与 ppem 量化（1/64 → 物理 px 的 1/4）都会改变采样位置 ⇒ P2a 的文本门禁 = 「**文本几何逐字节一致**（advance/断行点/glyph id）+ **采样参数三元组一致**（ppem/相位档/量化步长）+ 像素差异逐块解释」。该画质取舍是所有者裁决项（§7-Q15）。
   - **P4a 的继承基线**：凡「祖先有非默认 foreground、后代原先显式设色」的页面，像素会按新语义变化 ⇒ 允许按新语义重建基线，但必须**逐块解释**（祖先 foreground × 后代显式色），且「`opacity=1` 且无任何继承字段差异」的用例仍零 diff。
6. **反向门禁**（本项目最值钱的基础设施，`research-node-tree.md` §6.2 同结论）：
   - 失效类：故意少标一位 → 测试必须红；
   - damage 类：tile diff oracle 断言 `diff ⊆ damage`；
   - 顺序类：order splice 后 `order_is_consistent()` + 像素门禁；
   - α 类：palette 改成链累乘 / 只乘 color0 / 层内容乘本层 α → 三种变异都必须红。
7. **数字必须进 JSON 基线**：`.review/perf-baseline.json` 存每场景 p50/p95/内存/上传/**覆盖面积**/`bytes/px`；门禁脚本对比阈值（>10% 回归失败，>3% 需说明，`research-gpu.md` §11.3 同口径）。
8. **criterion 与 probe 分账**：criterion 是门禁主锚（无 feature、生产形状）；probe 只给分项比例，**不得混用**；基线 JSON 分两段存并标明来源。`baseline.md` §0.2 的「criterion 带 test-support」表述与 §2 矛盾（§2 明确不带）⇒ 以「不带 feature」为准。
9. **不得用未定值支撑硬门禁**：所有 ⏳P0 项（WARP/iGPU 带宽、`ALU/px`、mount/style 常数、`TextSlot` 尺寸、**分配因子 `f`**、**`bytes/px` 的实测采集能力**）在 P0 回填前只能进「相对门禁」。**两条补充**：① `bytes/px` 改成**静态断言**后不再需要实测，因此它可以直接进绝对门禁（这是 P0 唯一能给出的 4K 绝对项）；② `gpu_bw_effective = 68 GB/s` 与由它推出的 `≤0.57 GB/帧` **永远不进硬门禁**（P0 在 dGPU + WARP 上无法实测 iGPU 共享带宽），只作模型参考。
10. **多窗口按窗口分列**：`RenderStats`/`MemoryReport`/`FrameProfile` 的每条记录都必须带 `window` 字段；W1 的验收以「每窗口 + 合计」两行为准。
11. **首帧必须同时报完整度**：S1 报 `missing_glyphs/total_glyphs` 与 `first_frame.rasterized`，否则无法区分「首帧快但空白」与「首帧完整」（TTFD）。

## 4.6 门禁实现清单

| 产物 | 内容 | 阶段 |
|---|---|---|
| `crates/ui_core/benches/perf.rs` | 现有 21 个 criterion（保留作回归锚） | 已有 |
| `crates/ui_core/benches/scenes.rs` | E1–E18 + G1–G8（fixture 见 `baseline.md` §9.2）+ **50k 夹具** + **`mount_containers_10k`（无 cold/paint 的纯容器 10k，`INV-M1` 的固定夹具）** + **`absorb` bench（合成线程落后 2 帧 + 10k chunk）** + **`input_latency_bench`（P5 起）** | **P0**（E15/E16/E18 起即可跑） |
| `crates/ui_core/benches/first_frame.rs` | **只测 S1（进程内，warm）** + 每窗口资源创建耗时（§3.6.6）；**TTID/TTFD/S2 移到 `xtask gates --step startup`**（§4.2.2 的 M≥30 全新进程协议） | P0 |
| `crates/ui_core/benches/memory.rs` | 计数分配器 + `MemoryReport` + **`INV-M1/M1b/M2/M3/M4/M6`（绝对值，不按 `f` 参数化）** + `size_of` 清单（`NodeCold` 四变体 / `NodeAux` / `EffectNode` 48 / `Chunk` 104） | P0 |
| `crates/ui_core/benches/window_bench.rs` | **P0 只做「单窗口脚手架 + fake second window（feature-gated）」**；W1/W1b–W4 的完整双窗口/建窗/焦点/图集换代脚手架**移到 P6 开头** | P0 骨架 / **P6 生效** |
| `crates/ui_core/examples/gpu_gate.rs` | **P0 只做 Windows/D3D12 + WARP**（本机无 Metal/Vulkan 运行环境）：GPU timestamp + 覆盖面积 + 4K fill sweep + `RenderStats` + `GlyphAtlasStats` + 整帧 blit 计数 + 层 loadOp。`bytes/px` 由 `shader_contract` 静态断言给出，**不由 `gpu_gate` 实测** | **P0（Windows）**；三端在 P3c/P4b |
| `xtask/src/gates.rs` | `--step bench`（**必须带 `--features perf-probe`**，跑上述 + 对比 `.review/perf-baseline.json`）；`--step layer` 加反向门禁用例；`--step windows`（W1/W1b–W4）；**新增 `--step docs`**；**新增 `--step startup`（TTID/TTFD/S2 的 M≥30 全新进程协议，§4.2.2）**；**CI 必须同时编译「生产 release（无 feature）」与「门禁构建（perf-probe）」两条流水线** | P0（`--step docs` 同批） |
| `test_support` 的 `damage_oracle` | 64×32 tile diff ⊆ damage（**P0 建基础设施，P1 起作为门禁**） | **P0** |
| 语义矩阵（§4.7） | 语义回归条目 + α 矩阵 + 逐 kind α；**P1–P6 固定回归集** | P1 起执行 |

## 4.7 语义用例矩阵

**规则**：本矩阵是**阶段无关的固定回归集**——任何阶段都不得按阶段改写它；组 α/继承类语义变更必须同时保留反向门禁（§5.4），且不得删除既有条目。

### 4.7.1 语义回归条目（高风险面）

| 语义 | 当前设计落点 | 证据 |
|---|---|---|
| 两层各 0.5 的重叠区 = 0.25（不是 `1-(1-a)²`） | §3.3.1 INV-A5 | E13 + α 矩阵 A1 |
| wrapper 组（只有子组、无自身 op）必须保留并合成，否则退化成 0.5 | §3.3.1「wrapper 组保留」 | α 矩阵 A2 |
| 快路径组 + 颜色动画（内容与 α 同时变） | §3.3.3 `chunk_version` → 重读基色 | α 矩阵 A7 |
| chunk 复用/代际后快路径仍正确 | §3.2.2 代际 + §3.3.3 每帧重建 patch | α 矩阵 A8 |
| 实例契约不变（128 B `GpuPrimitive`） | §3.4.3 的 run 管线不改实例契约 | 三端像素 + `static_assert` |
| 组 α 0 → 恢复（0 时不发射、不建层） | §3.3.1 INV-A6 | α 矩阵 A9 |
| 文本三色通道：显式色 > 节点色 > 继承 foreground > 黑；改前景不 reshape；装饰线同源 | §3.4.2 INV-T3 + §3.4.3 `RunHeader.color: Option<Color>` | E8 + 颜色 golden |
| 焦点环随宿主组 α 淡出，且不参与继承 | §3.3.7 `focus_ring` 落点 | 像素 + 继承矩阵 |
| 弹层不跨边界继承 | §3.3.7 popup 边界 | 像素 + a11y |
| a11y hidden 判定序列（显式 patch > 模态/菜单/行窗口 > `computed.visible`） | §3.3.7 a11y 判定序列 | E4c + a11y 单测 |

> 新增语义条目的落点原则：语义类 → 像素 golden；失效类 → tile diff oracle + 反例测试；性能类 → E/G 场景（§4.2.1/§4.2.2）。

### 4.7.2 组 α 测试矩阵（§3.3.1 的 INV-A，阶段无关）

| # | 用例 | 期望 |
|---|---|---|
| A1 | 单组 3 op 重叠（Canvas 之外的 quad+text+shadow），α=0.5 | 走 `Layer`；像素 = 合成结果（重叠区不是 `1-(1-a)^n`） |
| A2 | wrapper：父组只有子组，父 `Linear` 0.5 / 子 `Layer` 0.5 | 层内 op 的 `α_content == 1`；`α_composite(子) = local(子) × linear_up(子) = 0.5 × 0.5 = **0.25**`，**恰好 2 次乘法** |
| A3 | 三层混合：Layer 0.5 → Linear 0.5 → Layer 0.5 | `α_content`(最内 op)=1；`α_composite(L2)=0.5×0.5=0.25`；`α_composite(L1)=0.5×1=0.5` ⇒ **0.125，恰好 3 次乘法（三个 local 各一次）** |
| A4 | Linear 组内单 op + 边框 + 渐变，α=0.5 | `color0` 与 `color1` **都**乘 0.5 |
| A5 | GlyphRun 多实例（36 000）在 Linear 组内，α=0.5，**且显式声明 `no_self_overlap`** | 全部实例的颜色乘 0.5（判据是 op 数 + 不可自重叠）；**未声明时该组必须判为 `Layer`**，像素 = 合成结果 |
| A6 | Canvas 在嵌套组内，α=0.5、父 0.5 | 两层 `Layer` 合成；Canvas 内容随组淡出（R-22 消除） |
| **A6b** | **Canvas α 例外的过渡期**：Canvas 在 α=0.5 组内 | Canvas 的 `α_content` **恒为 1**（保留现状 R-22），像素与现状逐字节一致（§3.3.6 过渡规则）。**有效期按平台**：Windows = P3d–P4a（P4b 起层生效）；mac/Linux = **P3d–P6a**（`layer_pass == true` 之前） |
| A7 | 快路径组 + 内容与 α 同时变 | 基色重读正确；像素无跳变 |
| A8 | compact/复用后快路径 | 代际校验通过；旧 patch 不误用 |
| A9a | **Layer** 组 α 从 0 淡入 / 淡出到 0 | 0 时不发合成 op、不建 target、按旧 bounds 清屏 |
| **A9b** | **Linear** 组 α=0 | 颜色乘成 0（**允许仍发射**，`paint_emitted` 非 0）；像素全透明、damage 正确 |
| **A10a** | α 跨 1.0 的**首帧与终帧**（**441 节点 = E11 的规模**） | 首帧 ≤**1.0 ms**；终帧（拆层）≤**1.0 ms**；中间帧 ≤5 µs |
| **A10b** | α 跨 1.0 的**首帧与终帧**（**10k 子树 = E13 的规模**） | 首帧 ≤**2.5 ms**；终帧 ≤**2.5 ms**；中间帧 ≤5 µs（的「E11 ≤1.0 vs A10 ≤2.5」矛盾） |
| **A11** | **`Linear`(wrapper 0.5) → `Layer`(0.5) → 单 op** | 层内 op 的 `α_content = 1`；合成 = **0.25**；乘法次数 = **2**。**公式验算**：`linear_up(Layer) = local(wrapper) = 0.5`、`local(Layer) = 0.5` ⇒ `α_content(op) = 1`（分支式：`channel == Layer`）、`α_composite = local × linear_up = 0.25` ✓；断言乘数来源「`α_composite(Layer)` 含 `local(Layer)` 与 `linear_up(=wrapper 0.5)`，**不含**任何层内乘数」 |
| **A12a** | **层内圆角 clip**：wrapper(0.5) → Layer → 圆角 clip 容器 → 500 图元 | α=0.5 与 α=1 的圆角边缘逐字节一致（α=1 不得有暗边）；clip 在层 pass 内施加一次（§3.3.4 契约⑤⑥） |
| **A12b** | **祖先圆角 clip 在层外**：圆角 clip 容器 → wrapper(0.5) → Layer → 500 图元 | α=0.5 与 α=1 的**圆角边缘逐字节一致**；断言**合成 quad 的 clip 覆盖率只乘一次** |
| **A13** | **层 + 祖先 scroll**：Layer 组在滚动容器内滚动 1 px | 层内容像素**不变**、合成位置恰好变化 1 px（不是 2 px）；`#17`（层内 scroll 才重画）与 `#18`（层外平移）各走各的 |
| **A14** | **层 + 祖先 scale**：Layer 组在 scale=1.25 的祖先内 | 层 content 按 scale=1 栅格化、合成期缩放；层桶不因 scale 变化而重建（`LayerDegraded::Rebucket == 0`） |
| **A15** | **popup 双 α 源**：popup root 的 `style.opacity=0.5` + `PopupFx.opacity=0.5` | 组 α = **0.25** 且只施加一次（`alpha_local` 两因子相乘，§3.3.1） |
| **A16** | **Linear 套 Linear**：wrapper(0.5) → Linear(0.5) → 单 op | `α_content(op) = linear_up(op) × local(op) = 0.5 × 0.5 = **0.25**`，**恰好 2 次乘法** |
| **A17** | **层内容增长**：淡入过程中插入 200 px 高的子块 | 第 N 帧后桶扩大、旧∪新桶都重画；`LayerDegraded::Rebucket` 在**结构帧允许 1**、增量帧 **0**；INV-A7 的 `ceil(bucket×dpr) ⊇ target 像素包围盒` 成立 |
| **A18** | **DPR × 活动层**：窗口内有 1 个含 500 唯一文本的活动 Layer，DPR 1.0→1.5 | `EffectNode.target` 有效键 `(bucket, dpr, format)` 变化 ⇒ **该窗口所有 Layer target 按新 dpr 重建 + 层内容重画 + damage 旧∪新**；**层内文本与直接渲染（同 dpr）逐字节一致**；`Rebucket` 只在结构帧 ≤1 |
| **A19** | **Q12 逐图元降级的许可边界**：池超限的 Layer 组含**未声明** `no_self_overlap` 的 `GlyphRun`（组合标记） | **禁止降级**：`LayerDegraded::PerPrimitive` 必须为 0，落到第 3 级（`HalfRes`）或第 5 级（沿用旧 target）；**若强制降级** ⇒ 组合标记重叠区按 `1-(1-a)^n` 双乘 ⇒ 像素断言必须红。正向对照：组内全部 `Quad` + `overlap=No`（非门禁场景）⇒ 允许降级，且**降级后不得再发合成 op** |
| **R1** | 反向：把 `α_content` 改成含层 α | 测试必须红 |
| **R2** | 反向：快路径只乘 `color0` | 边框/渐变像素测试必须红 |
| **R3** | 反向：层内容乘本层 α | 测试必须红 |
| **R4** | 反向：把**层之上的 Linear α** 也算进 `α_content` | **A11/A2/A3 必须红**（会得到 **0.125 / 0.125 / 0.0625** 而非 0.25 / 0.25 / 0.125） |

---

# 5. 分阶段实施计划（P0–P6，含 3a–3d / 4a–4b 子阶段）

> 原则：**每个子阶段独立可验收、独立可回滚**；一阶段一个 PR 序列，不夹带语义改动（AGENTS §1.5）；**每个阶段结束时用户可见功能不得回退**（§5.5 的语义状态表是硬门禁）。
> 每阶段的第一件事是「加可观测计数」，第二件事才是优化（`research-node-tree.md` §6.3 的落地纪律）。
> 阶段编号与 `crates/ui_core/design/custom-gui-engine-design.md` §10.2 的 `P0–P6` **不是同一套**；本文的阶段编号只用于本重构，落地时在 `plan` 里另起编号（如 `PR-P0…PR-P6`）避免冲突。

## 5.1 顺序与依赖

```
[前置裁决] Q10 多窗口门禁强度 · Q7 诊断面 · Q1 首帧口径 · Q5 4K 硬件 · Q11 输入延迟口径
[前置交付] 语义矩阵逐条登记（§4.7，P0 交付物）· criterion/probe 口径分离（§4.5 第 8 条）
        │
        ▼
P0 度量/标定/门禁 ──► P1 失效驱动 + UI 不等 GPU ──► P2a 文本（缓存/键/紧凑字形）
                                                        │
                                  ┌─────────────────────┴───────────────┐
                                  ▼                                     ▼
                        P2b glyph-run 管线（三端）              P3a 存储（hot/cold/children）
                                  │                                     │
                                  │                                     ▼
                                  │                            P3b chunk/chain/op 表（删 lane）
                                  │                                     │
                                  │                        ┌────────────┴────────────┐
                                  │                        ▼                         ▼
                                  │              P3c 4K 首切片（片元/clip palette）  P3d dirty 驱动 paint + order
                                  │                        └────────────┬────────────┘
                                  ▼                                     ▼
                            P5 合成/线程/damage/present ◄──── P4a 继承 + 动画白名单 + hook 解耦
                                                                        │
                                                                        ▼
                                                    P4b 组 α/层/缓存组（**Windows 纵向切片**；paint_opacity 字段删除在 P6a）
                                                                        │
                                                                        ▼
                                                            P6 多窗口/三端对齐/收尾/条件项
```

- **前置裁决不许拖到 P0 之后**：Q10/Q7/Q1/Q5/Q11 的裁决**已写进 §7 的裁决表**；**不存在待裁决项**（Q15–Q17 按设计默认值执行，无需上报）。原因：P0 的五条验收（分段可见、GPU 时间可读、`MemoryReport`、fill sweep、TTID/TTFD 口径）分别依赖 Q7/Q5/Q1。
- **P2b 与 P3a 可并行**（不同文件域：三端 pipeline/shaders vs `node/**`）。
- **P3c 与 P3d 可并行**（`render/**`+shaders vs `paint/**`+`node/dirty`），但都依赖 P3b。
- **P4a 依赖 P3d**（脏位/结构 DFS）与 P2a（文本键）；**P4b 依赖 P3b+P3d**（chain/palette/op 表）**与 P4a**（继承的消费面）；**P5 依赖 P3c+P4b+P2b**。
- **多窗口最小切片**：**P3d 之后立即**跑**数据面**最小切片 ——「第二窗口（离屏/feature-gated fake window）+ 每窗口独立 damage/palette + `atlas_epoch` 页级/App 级拆分 + `RenderStats`/`MemoryReport`/`FrameProfile` 按窗口分列 + **W3'**（A 焦点、B 滚动时 A 的帧 CPU 不回归）」。**「建窗不阻塞首窗」与 `WindowResources` 状态机移到 P6a 的 W2a**（它们依赖 P6a 才有的资源 worker，若放在 P3d 就是要求「观测尚不存在的机制」）。该切片的规模已含在 §5.3 的 P3d 行（2.5 周 / **合计 5.5k 行** = `ui_core` 4.5k + 测试 1.0k，其中数据面 ≈0.4k 行），**不新增工期、不改 §5.3 合计**。
- **P6 拆两段（Q9=A + Q14=B）**：**P6a** = mac/Linux `LayerPass` 三端对齐 + 多窗口/多屏 + 收尾（4 周，必做）；**P6b** = 四个条件项（GPU 求值动画、参考光栅后端、合成器侧滚动、layout-translate 外提，5 周，**必做**，不再按触发条件判定）。P6a 与 P6b 之间有硬顺序：**P6b 的 ④（layout-translate）依赖 P6a 的三端统一 golden**（否则差异无法归因）。

## 5.2 各阶段

### P0 — 度量、标定、门禁与基线（2 周，约 3.5k 行，绝大部分是 bench/工具）

| 项 | 内容 |
|---|---|
| **目标** | 让后面每个阶段「改了知道快没快」；把基线固化成可回归的 JSON；**标定 4K 填充与尺寸常数** |
| **改动面** | `perf` 诊断模块（**编译期 feature `perf-probe`**，生产 release 不编译；门禁构建 `--features perf-probe` 下开销 <1%）；`FrameProfile`（styles/text/layout/paint/delta/encode/submit/a11y/**color_patch_bytes**/**instance_bytes_patched**/**instance_reencoded**/**instance_bytes_uploaded**/**channel_redecided**/**fast_path_hits**/**frame_class**）；`GpuTimer` 接回（离屏路径现在被丢弃，`baseline.md` §6.2）；`RenderStats`/`GlyphAtlasStats`；`MemoryReport` + 计数分配器 + **`size_of` 打印清单**（`taffy::Cache`/`Style`/`NodeCold`/`NodeHot`（断言 84）/`TextSlot`/`ComputedStyle`/`LayoutKey`/`Chunk`/`RenderSlot`/`Primitive`）；`benches/{scenes,first_frame,memory}.rs`、`benches/window_bench.rs`（**单窗口脚手架 + feature-gated fake second window**）、`examples/gpu_gate.rs`（**Windows/D3D12 + WARP**：4K fill sweep + 覆盖面积；`bytes/px` 走 `shader_contract` 静态断言）；`xtask --step bench` / **`--step docs`**；bench 的 `compile_error!` 防 `test-support`；三项新测量（`startup`/`damage_oracle`/`frame_hook`）+ **`absorb` bench** + **每窗口资源创建耗时**；**分配因子 `f` 实测回填**；**语义矩阵逐条登记表**（§4.7） |
| **验收** | §4.4 P0 全绿；`cargo bench -p ui_core --bench perf` 复现 ±10%；`.review/perf-baseline.json` 入库（含覆盖面积/bytes/px）；`damage_oracle` 可用；**Q1–Q17 的裁决已落进 §7** |
| **风险** | 诊断本身引入开销 → 断言 idle ≤0.6 µs（现状 0.5 µs）；`GpuTimer` 在离屏路径的 readback 同步成本 → 只在开诊断时启用 |
| **回滚** | 纯增量（新 bench/新模块），revert 不影响产品路径 |
| **规模** | `ui_core` ≈2k（诊断+bench 驱动）、`xtask` ≈0.5k、测试/脚本 ≈1k |

### P1 — 失效驱动：把「增量帧」变成真的 O(dirty)；UI 永不等 GPU（3 周，约 5k 行）

| 项 | 内容 |
|---|---|
| **目标** | E1 三档斜率 ≤0.05 ns/节点（10k ≤3.5 µs p50）；paint 不再按兄弟数展开；**生产路径删除同步提交** |
| **改动面** | `DirtyBits` u8→u16 + 完整位表（§3.1.1）；`DirtySet` → per-stage epoch 位集 + `Vec<NodeSlot>` 脏列表；`paint_node` 的子节点循环改「脏列表 + **祖先上下文 `PaintCtx` 快照**（O(depth) 上溯）」（**不引入 chain、不动数据布局**，§3.2.6 关键点 1）；`rebuild_order_only` → 首版 order 区间 splice（暂不引入 `subtree_chunks`，用 DFS 重建受影响区间）；`InstanceEncoder` 的 compose 从「O(lane) 扫描」改「按变更 lane 段」；`FrameStats` 移出生产路径（改 `FrameProfile`，Q7）；**删除生产路径的同步提交与 fence 等待**（`window/frame.rs:303-320` 只留 test-support）；`paint_scanned`/`paint_emitted` 两个计数 |
| **验收** | §4.4 P1；E1/E2/E5 + 像素 golden 全绿；**反向门禁**（漏标一位 → 红）；同步提交调用点 = 0（符号检查） |
| **风险** | 「无声的欠绘制」是本项目唯一无法用类型系统兜住的风险（`research-node-tree.md` §6.2）⇒ 必须先有反向门禁；**祖先上下文失效规则**：P1 期间 `opacity` / `clip` / `paint_scale` / `screen_offset` 的**任何**变化都标 **`SUBTREE`**（后代全部标 `PAINT`）+ damage = 子树 painted bounds 旧∪新；**不再「沿用现状 `clip_key` 比较语义」**（那是逐节点比较，脏列表驱动后不再遍历，`clip_key` 随 lane 一起在 P3b 删除）。P1 门禁加两条：「改容器 opacity 0.5→0.3 ⇒ 后代 lane 重发射数 = 子树节点数」、「改容器 clip ⇒ 只重发射受影响 chunk（计数）」 |
| **回滚** | 每个子项独立 commit：1) u16 脏位 2) 脏列表 + PaintCtx 3) order 区间 splice 4) compose 段化 5) 同步提交删除。任一项导致残影 → 单独 revert |
| **规模** | `paint/pass.rs` ≈1.5–2k、`node/dirty.rs`+`node/tree/dirty.rs` ≈0.8k、`render/delta.rs`+`instance.rs` ≈1k、`window/{paint,frame}.rs` ≈0.5k、测试 ≈1k |

### P2a — 文本：共享缓存 + 键重写 + 布局/光栅分离 + 紧凑字形（3 周，约 10k 行）

| 项 | 内容 |
|---|---|
| **目标** | E7 ≤1.0 ms、E8a ≤3.5 ms、E8b ≤2.5 ms、E10 ≤1.7 ms；**文本相关内存 ≤0.6 KB/节点且不随总数线性增长**；**上传不回归 ≤4.6 MB/帧**（128 B 实例形态下的物理下限）；TTFD 达标；**DPR 切换 5 帧内文本完整度 ≥90%** |
| **改动面** | `shape_cache`（O(1) LRU）+ 新 `layout_cache`/`glyph_cache` + **键重写**（resolved 样式哈希、无颜色、atlas 世代，§3.4.1）；`TextSlot` 重写（`Arc` + `Arc<LayoutKey>` + run 头 + placeholder 行）；`app/text_pass.rs` 拆成 shape/layout/glyph resolve/raster fill/chunk emit 五段；`text/shape.rs` 的 `rasterize` 拆分；`text/atlas.rs` 多页 + 相位/ppem 分级 + `atlas_epoch`；`GlyphQuad`（20 B/字形）+ `RunHeader`；`text_nodes` 索引；`app/canvas_text.rs`/`window/canvas_text.rs` 接入；字体系统预热（初始化期）；数字快路径扩展；`ui_kit` 文本/输入/表格 API 迁移（`TextStyle` → patch；生产 274/503/442/227/54 计数） |
| **验收** | §4.4 P2a；**文本几何逐字节一致 + 采样参数三元组一致 + 像素差异逐块解释**；`atlas_epoch` 换代后像素与冷启动一致；内存/上传/分配三张表全绿 |
| **风险** | 共享布局的**视觉一致性**（断行/字距/子像素）：断行/advance 必须逐字节对齐；**子像素相位分级与 ppem 量化会改变光栅结果**（相位数 4→1–2、量化 1/64→1/4）⇒ 这是**画质取舍**，属 §7-Q15 的所有者裁决项，P2a 不得自行决定；图集多页改动触发 `AtlasExhausted`（`research-gpu.md` R4）⇒ 先在测试里覆盖 `AtlasExhausted` 再切；`ui_kit` 迁移面大 ⇒ 2a1/2a2/2a3 分批、编译器驱动 |
| **回滚** | 缓存层（1）与 API 迁移（2）分开：先合缓存（多数收益），API 迁移单独 PR；键重写若导致像素差异 → 只回滚键（保留 O(1) LRU） |
| **规模** | `text/**` ≈2.5–3.5k、`app/text_pass.rs`+`canvas_text` ≈1.5k、`ui_kit` 迁移 ≈2–3k、测试 ≈1k |

### P2b — run 级字形管线（三端；必做，可与 P3 并行，2 周，约 4k 行）

| 项 | 内容 |
|---|---|
| **目标** | 上传 ≤0.8 MB/帧；实例数 ≤ run 数 + 图元数；三端像素与 128 B 路径逐字节一致 |
| **改动面** | `GlyphRunPipeline`（三端各一）：实例 = run（颜色/chain/裁剪），顶点/存储缓冲 = `GlyphQuad` 数组，VS 按 `gid` 索引取 quad，PS 采样图集页；shader 三端同批；`render/shaders/contract.md` 登记新管线；`RenderStats` 分列实例数/上传字节 |
| **验收** | §4.4 P2b；三端 golden + 上传/实例计数 |
| **风险** | 三端资源余量（Windows `SLOT_SRVS`、Vulkan descriptor、Metal binding 位）；调试困难 ⇒ 先做 Windows 纵向切片 + `rune-ref` 式差分（§2.6.2 R-5，P6 可选） |
| **回滚** | 独立 PR；**不达标时不允许「回退到 128 B 实例 + 上传门禁改 3.2 MB」**⇒ 上传目标整体失效，由 **Q17** 裁决是否接受 4.6 MB/帧；**P2b 的工作包不删除**（否则文本/上传效率目标失效） |
| **规模** | 三端 ≈3k、测试 ≈0.5k、shader ≈0.5k |

### P3a — 存储：NodeHot/NodeCold v3/children/taffy cache/NodeSlot（2.5 周，约 5.0k 行；与 §5.3 同源）

| 项 | 内容 |
|---|---|
| **目标** | **`INV-M1/M1b/M2/M4/M6` 按 §3.1.7 的绝对值判定**（`f` 只作 P0 校核，**不参与判定**）；**`INV-M6` 建树期 `alloc ≤1.5×节点数` 且稳态 `≤dirty+8`**（`NodeCold` v3 达成 1.0–1.2）；10k fanout（E16）≤4.3 ms 不回归、目标 3.4 ms；`tree_build_*` 不回归 >20%；`size_of(NodeHot) == 84`；**S1（2k）与 W1 的 S1 分项不回归 >5%** |
| **改动面** | `NodeHot`（**实测 84 B**，`DirtyBits` u16 含 `REUSABLE`/`SETTLE`、`ChainId` 代际、无 `style`/`lane`）；**`NodeCold` v3**（`ColdPayload` kind 并集：`TextContent`/`TextSlot`/`Style` 内联；9 个 `Option<Box>` 合并为 1 个 `NodeAux`；单次分配）；`SlotTable`（复用清空清单，含 `subtree_dirty`/`own_chunks`/四张内容索引/索引类侧表）；children arena（段头 cap，u32 无上限）；`layout_cache: Vec<taffy::Cache>`；`subtree_bounds` 保留；`computed` 稀疏化；`NodeSlot` 内部键 + API 边界转换（Q13-A 的 ≈360 处）；内存分项账单 |
| **验收** | §4.4 P3a；E16；`MemoryReport` 分项与 `size_of` 一致；**101 次 randomized 复用后每张平行表归零**；**像素 golden 全绿（存储改造不影响像素）** |
| **风险** | `NodeId` 引用 3,644 处/172 文件 ⇒ 内部键改 `NodeSlot` 只做一层封装，对外仍 `NodeId`；children arena 的插中间/重排/tail 语义（`reorder_children`、`pin_tail_child`）逐条测试；`StyleRef` 默认共享若与 `Style::default()` 有字段差异 → 布局静默变（`debug_assert_eq!` 看守） |
| **回滚** | 纯存储改造，`Scene.lanes` 与 paint 路径不动 ⇒ revert P3a 即回滚（`lane` 仍指旧 `LaneId`） |
| **规模** | `node/**` ≈3k、测试 ≈1k |

### P3b — 渲染数据平面：RenderSlot/chunk/chain/palette/op 表，删除 lane（2 周，约 6k 行）

| 项 | 内容 |
|---|---|
| **目标** | 像素 golden **零 diff**（chunk 替代 lane）；chunk 拷贝次数 = 0（INV-D4）；`order_is_consistent`；E2/E3 不回归；**`INV-M3`** |
| **改动面** | `RenderSlot`（48 B，含 `own_chunks`、**无 `version`**）+ `Chunk`（104 B，代际）+ `dirty_chunks`；`Chain` + `Transform/Clip/Effect/Scroll` 平表 + **代际 id** + 引用计数回收；**四张内容索引**（`text_nodes`/`image_nodes`/`geometry_nodes`/`canvas_nodes`）；三张 palette（UI 侧构建 + `PaletteDelta` 变更区间，§3.2.3）；`order` splice（首版用 DFS 重建受影响区间，P3d 换锚点算法）；`delta` 改 `(ChunkId, version, Arc)` + `patches`/`transforms` + `order_splices` + `order_base_epoch`；`encode` 改 op 表；**删除 `Scene.lanes`/`LaneStore`/`MAX_LANES_PER_OP` 与 `Primitive::Clip`/`ClipOp`**；`paint` 仍按 P1 的脏列表 + `PaintCtx` 发射 chunk（P3d 才换 chain）；**`absorb` 改 O(n+m) 位图合并 + 删除 `same_order`** |
| **验收** | §4.4 P3b；golden；不变量断言（INV-D1/D4/D8/D15）；`RenderStats` draw ≤8 |
| **风险** | 迁移面最大的一块；`Chunk.bounds` 的局部坐标语义与 damage 变换必须找齐（§3.2.1）；chunk 生命周期（释放 3 帧延迟） |
| **回滚** | P3b 是原子替换（lane → chunk 不能双写）⇒ 回滚 = revert P3b，P3a 保留 |
| **规模** | `paint/**` ≈2.5–3.5k、`render/**` ≈1.5–2k、`window/paint.rs`+`app/frame.rs` ≈0.5k、测试 ≈1k |

### P3c — 4K 首切片：片元取数 + clip palette + fill sweep 门禁（2 周，约 3.5k 行）

| 项 | 内容 |
|---|---|
| **目标** | 4K 全覆盖 **通道级** solid 0–8 / rounded 24 / shadow 40 / clip 56（B/px）、**变体级** solid ≤8 / rounded ≤32 / shadow ≤48 / **clip ≤64（= base 8 + 通道 56）**、**任一变体 ≤68**（**静态断言**）；GPU 时间：硬件 ≤0.7× P0 基线 / WARP 相对 ≤1.1×；三端像素一致（clip 近似逐块解释） |
| **改动面** | 快路径 PSO 变体（solid/borderless/unrounded/unclipped）只读插值器；**`ClipPalette` 预合成单条 `ClipItem` + `ClipBaked` 兜底**；`shader_contract` 的 `bytes/px` **静态断言**（按 PSO 变体）；`gpu_gate` 的 4K sweep（overdraw 1/2/4/8 × **§3.5.3 的 6 个有限变体**（含 `rounded+shadow` 与 `rounded+shadow+ClipBaked`）× **text_run 1/4** × **layer_composite 1/2**，WARP + 硬件）；shader 三端同批 + contract 同步 |
| **验收** | §4.4 P3c；**`bytes/px` 静态断言 + 覆盖面积 + 时间三列**；像素 golden 全绿（clip 的 `rounded_approximate` 逐块解释） |
| **风险** | 片元改动容易「看起来没变、像素变了」（`research-gpu.md` §0.3）；三端 shader 语义漂移 ⇒ 三端同批 + 三端 golden；**clip 单条预合成会损失圆角精度**（保守矩形 + 最内层圆角）⇒ 必须留 `ClipBaked` 兜底与 golden |
| **回滚** | 只回滚 shader/PSO 变体，不影响 P3b 的 op 表 |
| **规模** | 三端+shaders ≈2k、测试/gate ≈1.5k |

### P3d — dirty 驱动 paint（chain 版）+ order 锚点 + 失效规则表 + 多窗口数据面切片（2.5 周，约 5.5k 行；含最小切片 ≈0.4k 行）

| 项 | 内容 |
|---|---|
| **目标** | E1 3/3.5/4 µs；E5 ≤5 µs；E6 ≤12 µs；`paint_scanned ≤2×dirty` |
| **改动面** | 发射改为「chunk 自带 chain + palette 绝对值」，**删除 `PaintCtx` 快照**，但 **`Node.paint_opacity`/`inherited_opacity` 的等价载体必须保留**；order splice 锚点算法（`subtree_chunks` + `own_chunks` + **`order_pos` 的 NoDraw 语义**，含删除首子/重排/隐藏/NoDraw 父首子）；**多窗口数据面最小切片**（W2'/W3'：每窗口 damage/palette/`atlas_epoch` 页级拆分 + report 按窗口分列，≈0.4k 行，已含在本阶段规模内）；`removed_chunks` 旧 bounds 快照；**33 行（= 32 个触发）失效规则表 §3.2.8 落地**（含 #29 的 chunk 集合变化）；`subtree_bounds` 增量维护；结构 pass（显式 DFS，top-down） |
| **验收** | §4.4 P3d + 反向门禁（order_pos 写错一位 → 红；故意让 chunk `to_vec()` → 拷贝计数红） |
| **风险** | 失效一致性（R1）：**33 行表（32 个触发）**必须逐行有条目；`paint_scanned` 计数防止「假 O(dirty)」；**α 载体**：P3d 不允许启用 `EFFECT_FX` 的「不重发射」通道（该通道 P4b 才生效，且只对 `layer_pass=true`，§3.2.8 平台轴）；**order_pos 的 NoDraw 分支**必须由「无 paint wrapper 动态加子」用例看守 |
| **回滚** | 按子项：1) chain 版发射 2) order 锚点 3) 结构 pass。任一项残影 → 单独 revert |
| **规模** | `paint/**` ≈2.5k、`node/tree/**` ≈1k、测试 ≈1k |

### P4a — 继承 + 动画白名单 + `run_frame_hook` 解耦（2.5 周，约 7.0k 行；与 §5.3 同源）

| 项 | 内容 |
|---|---|
| **目标** | v3 继承用例全绿；S4 hook 调用 = 0 且状态收敛；`text_edit.rs` 不再读 `spec().disabled`；**E14（容器 foreground 变，10k/800 消费者）≤0.6 ms**；**显式覆盖不复活** |
| **改动面** | `ComputedStyle`（**每字段 `CascadeValue<T>` + `overrides: FieldMask`**，§3.3.7）+ resolve pass + **子树解析 + 覆盖早停（截断判据 = `overrides` 命中，不得从 computed 反推）**；`subtree_*_override` 位；**15 行消费面表**；**`interaction_subscribers` 订阅表 + #30 失效行**；**文本色顺序翻转（`pass.rs` 3 处 + 3 条现有测试）**；`interactive` 删除；`ImageTint` 迁移；`EditableSpec.disabled` 删除 + `text_edit.rs` 15+ 处改读 `computed.enabled`；`a11y` hidden 判定序列 + `focus_ring` 落点；`FrameRouter` 触发源声明 + shell/widget 迁移；动画白名单 API（`AnimationTarget`） |
| **验收** | §4.4 P4a；`rg 'spec\(\)\.disabled'` = 0；S4 双断言；继承矩阵（改容器字号 ⇒ reshape；改前景 ⇒ 只重发射）；**「祖先 enabled=false → 恢复 true 时，显式 disabled 的子树保持 disabled」+ 与全量重算的差分测试（随机 1000 次）**；**E14 ≤0.6 ms** |
| **风险** | 继承语义是**用户可见的行为变更**（容器前景/字体开始生效）⇒ 必须与应用层迁移同批，且 `opacity=1` 的 golden 零 diff；hook 解耦会破坏「每轮泵都 sync」的应用假设（R10）⇒ 触发源声明 + `request_frame_hook()` 兜底 |
| **回滚** | 4a-1 继承 / 4a-2 text_edit+a11y / 4a-3 hook 解耦，三个独立 PR 序列 |
| **规模** | `app/inherit/**` ≈2.5k、`text_edit.rs`+`a11y/**` ≈2k、`widget/frame`+`kytrix` ≈1.5k、`ui_kit` ≈1.5k、测试 ≈1k |

### P4b — 组 α / 离屏层 / 缓存组（**Windows 纵向切片；完成定义见下**，3 周，约 7k 行）

> **完成定义**：**P4b 的完成 = Windows 端 `LayerPass` 落地 + Windows golden 切到新语义 + mac/Linux 由 `Capabilities.layer_pass == false` 继续走「现状逐图元 α + Canvas 例外」的路径**。因此**每个平台在每个阶段结束时的语义都是完整的**（Windows = 新语义，mac/Linux = 现状语义），**不存在错像素窗口**，也不存在「字段先删、施加点未到」的窗口：
> - **`paint_opacity` 的字段删除移到 P6a**（P6a 的三端对齐之后）；P4b 只删除 **Windows 路径**上对 `paint_opacity` 的使用（引擎里保留 `#[cfg]`-free 的「per-platform capability 分流」：`Capabilities::layer_pass` 为 true 时走 `EffectNode/α_content/α_composite`，false 时走现状逐图元 α）。这**不是兼容层**，是三端能力查询（R5 已写死「漂移 ⇒ `Capabilities` 显式降级」），且在 P6a 删除 false 分支。
> - P4b 内部拆 2 个 PR：**4b-1（脚手架，两平台语义均 = 现状）**：`EffectNode` + `Channel` 判定（诊断）+ `EffectPatch` **只实现、不启用**（默认走 `PAINT`——`EFFECT_FX` 只在 `layer_pass=true` 生效，两平台此时都还是现状语义，§3.2.8 平台轴）；**4b-2（Windows 原子切换）**：Windows `LayerPass` + Windows golden 切换 + Windows 路径删除 `paint_opacity`（mac/Linux 不变）。
> - **P6a 的「三端对齐」**：mac/Linux `LayerPass` + 三端 golden 统一 + **删除 `paint_opacity` 字段与 `Capabilities.layer_pass` 的 false 分支**。
> ⇒ 与 Q6=A（P4b 一次性语义切换）一致：**Windows 上确实是一次性切换**；跨平台的对齐由 Q9=A 明确放到 P6a。

| 项 | 内容 |
|---|---|
| **目标** | α 矩阵（§4.7.2）全绿（含 **A11–A15、A18**，**Windows 端**）；E11 ≤5 µs（首/终帧 ≤1.0 ms）、E12 ≤8 µs、**E13 ≤2.5 ms**、**E18 ≤8 µs**、**E4d ≤10 ms**；Canvas 随组；重叠像素正确；层池 **`LayerDegraded` 各变体 = 0（A17 结构帧的 `Rebucket` ≤1 除外）**；**快路径命中率 ≥60%**（§4.4.1） |
| **改动面** | `EffectNode` 表（字段集见 §3.2.3，含 `op_count`/`subtree_op_count`/`overlap_epoch`）+ `Channel` 判定（重判：先本组、再最近 Layer 祖先，O(1)）+ **INV-A1…A7**（`α_content` 分支式）；`EffectPatch`（全通道 + 掩码 + `color_patch_bytes`）；**Windows `LayerPass`**（target/PSO/descriptor/render pass + load/clear 矩阵 + 投影契约 + layer-local palette 基准化）；`layer_targets` 池 + 降级链 + 层 damage 传播；`FrameOp::Layer`（字段集见 §3.5.2，**不在本节重复**）；弹层 α/**scale** 接层属性通道；显式缓存组（6 项键 + 构造期拒绝）；**Windows 路径删除 `paint_opacity` 使用**（字段与 mac/Linux 路径保留到 P6a）；`Capabilities::layer_pass` 分流（登记在 §3.5.7） |
| **验收** | §4.4 P4b；Windows `rg paint_opacity`（Windows 渲染路径文件）= 0；**Windows layer golden 切新基线 + mac/Linux golden 仍零 diff**；像素基线**一次性重建**并保留「旧数学」反向门禁（逐块解释，R15） |
| **风险** | 三端 layer 实现量；层化破坏 order/chunk 不变量；α 乘两次 ⇒ INV-A + 四条反向门禁（含 R4）；**`Capabilities.layer_pass` 的双路径会持续到 P6a**（≈3 个月的双语义共存）——这是 Q9=A 的明确代价，缓解：① 双路径只在**渲染通道选择**处一个 `if`，不存在两套数据结构；② P6a 的删除项在 §5.2 P6a 的验收里是硬门禁（`rg` = 0） |
| **回滚** | **两级**：① 回滚 4b-2（Windows 回到 4b-1 的现状语义，**mac/Linux 无影响**）；② 回滚 4b-1 + 4b-2（回到 P4a 末）。**不允许**在 Windows 上「保留新语义 + 只回滚某一部分 layer」；**不允许**退化为逐图元 α 作为长期形态（需 Q12 书面许可）。**允许的中间态**：Windows 新语义 + mac/Linux 现状语义（各自完整、各有 golden，Q9=A 的明确代价） |
| **规模** | 引擎 ≈3.5k、**Windows 三端 ≈1.5k**、`ui_kit`/调用点 ≈1.5k、测试 ≈0.5k（mac/Linux 的 3k 三端行移到 P6a） |

### P5 — 合成/线程/damage/present/输入延迟/剩余片元（2.5 周，约 5k 行）

| 项 | 内容 |
|---|---|
| **目标** | S3 p50/p95 达标；UI 帧无同步 fence；多脏区三项指标；4K 阴影/渐变 ALU 达标；整帧 blit 频率下降 |
| **改动面** | `RenderPlan` 后端无关化；per-rect 实例区间；payload 池无锁帧槽；late-latch + 输入帧绕过 pacing + waitable swapchain（§3.6.4）；**`input_latency_bench`（真实 present/vsync、60/120 Hz 两档、≥1 000 次注入、报 p50/p95/p99，≈0.3k 行）**；damage scissor；partial present 三端策略；**剩余片元工作**（阴影近似、渐变/圆角插值器化）；`MAX_CHUNKS_PER_OP` 放宽；GPU prewarm（R-3，若 P0 数据显示值得）；整帧 blit 度量与削减 |
| **验收** | §4.4 P5；端到端延迟 bench + GPU timer + `RenderStats` + golden |
| **风险** | 三端 present/swapchain 差异（R5）；late-latch 与 IME/组合态的交互 |
| **回滚** | 5a 编码/damage/present（CPU+present）与 5b 片元（shader）分开 |
| **规模** | `render/**`+三端 ≈3k、shader ≈1k、测试 ≈1k |

### P6a — 多窗口/多屏 + 三端对齐 + 收尾（4 周，约 7.5k 行）

> **P6 按 Q9=A 与 Q14=B 拆成两段**：**P6a = 三端对齐 + 多窗口 + 收尾（必做）**；**P6b = Q14=B 的四个条件项（必做，+5 周）**。两段各有独立验收与回滚。

| 项 | 内容 |
|---|---|
| **目标** | G1–G8 + S1/TTID/TTFD/S3/S3b/S4 + **W1/W1b–W4** 全绿；**三端 golden 统一**（mac/Linux 切到新语义基线）；旧路径删除干净（含 `paint_opacity` 字段与 `Capabilities::layer_pass` 的 false 分支） |
| **改动面** | **mac/Linux 的 `LayerPass`（≈3k 行三端，从 P4b 移入）+ 三端 golden 统一 + 删除 `paint_opacity` 字段与 `Capabilities::layer_pass` 的 false 分支**（Q9=A 的「P6 三端对齐」）；多窗口资源模型（§3.6.6：每窗口 L1/L2/S1/S2、共享 device/图集、每窗口预算/pacing/DPR/damage/焦点、**窗口调度算法与 `max_windows_per_tick`**、**窗口资源 worker 创建**、后台窗口降频、`WindowBudgetExceeded` 降级链）；`window_bench` 的 **W1/W1b–W4**（W2'/W3' 已在 P3d 后跑过）；**应用侧分帧挂载工作包**；**W2a（窗口资源 worker + `WindowResources` 状态机，从 W2' 拆出）/ W2'/W3' 已跑过的数据面复核**；删除清单核对（`rg` 断言：`paint_opacity`/`interactive`/公开 `TextStyle`/`Scene.lanes`/`LaneRange`/`MAX_LANES_PER_OP`/`LaneStore`/`tin`/`tout`/`paint_visited`/**`same_order`**/**`ClipOp`**/**`paint_ctx`**）；**多窗口 a11y/IME 三行**（每窗口 adapter / 焦点转移时提交组合态 / IME 光标区从 palette 现算）；文档回写（`custom-gui-engine-design.md` 的 §2.10/§5.6/§9.3/R-22/R-23）+ **「确认旧设计文档中无本文未承接的规范内容」检查项**。**条件项已全部移入 P6b（Q14=B），P6a 不含它们** |
| **验收** | `xtask gates --platform win\|mac\|linux --step fast\|quick\|layer` + **W1/W1b–W4** + bench 基线不回归 + 内存/显存预算全绿 + **应用侧分帧挂载 API 存在性检查** |
| **风险** | 三端漂移 ⇒ `Capabilities` 显式降级（**P6a 结束必须删掉 false 分支**）；**3–4 窗口超出 Q16 的硬承诺范围**（W1b 不达标按降级链处理）；**mac/Linux `LayerPass` 的实际复杂度未知**（R2 无法判断）⇒ 若超 4 周，先合「Windows 已切 + mac/Linux 仍 `layer_pass=false`」（语义仍是现状，可发布），把对齐推迟并登记 |
| **回滚** | 三端对齐与应用侧分帧挂载各自独立 commit；mac/Linux 对齐不达标 ⇒ 让 `layer_pass=false` 继续生效（**语义完整，不是降级**），回滚只影响性能与一致性，不影响正确性；**此时 `paint_opacity` 字段删除成为 P6a 的未完成项**（不计入 P6a 验收，须所有者书面例外并登记，见 §5.5 P6a） |
| **规模** | 多窗口 ≈2k、**三端（mac/Linux layer + 收尾 golden）≈3k**、清理/文档 ≈1.2k、**应用侧分帧挂载 ≈1k**、测试 ≈1.2k |

### P6b — Q14=B 的四个条件项（5 周，约 8k 行；**完成定义 = 四项全部落地并验收**）

| 项 | 内容 |
|---|---|
| **目标** | 四项全部落地：① **GPU 求值动画轨道**（R-2：`opacity/translate/scale` 的 spring/tween 由 compositor 按 vsync 求值，UI 无唤醒）② **参考光栅后端**（B-3/R-5/W-4 三选一：CPU coverage 参考实现或 `rune-ref` 式差分渲染器，仅 `test-support`+CI，不进生产二进制）③ **合成器侧滚动**（§3.6.7）④ **layout-translate 外提**（§3.2.4 的条件项，Q14=B 排进 P6b ④） |
| **改动面** | ① retained track（不动 view/hook）+ 中断/重定向语义（从帧时间戳起算 `catch_up_motion`）+ **UI 侧权威值与 compositor 求值同步**（hit/focus/a11y/popup 锚定读 `compositor_reported` 或按同一曲线本地求值，**UI 侧保留权威值**）；② 参考渲染器（quad/shadow/clip 三类 + 像素等价门禁）；③ 合成线程接管 scroll 槽 + 输入/命中/裁剪时序迁移 + **滚动后命中点 = 视觉位置**的同步规则；④ `TransformNode` 承载节点位置 + `Quad/Image` 的 AA/子像素/DPR 对齐（文本/几何仍按位置烘焙）；**④ 的适用范围写死**：**只有「全部 op 都是 Quad/Image」的 chunk 才外提**，混合 kind chunk（同节点既有背景 Quad 又有 GlyphRun）**保持位置烘焙**（或按 kind 拆 chunk）；判定函数 = `chunk.batch.kind ∈ {Quad, Image} ∧ 无 GlyphRun`。**④ 后 palette 重算**：`#transform ≈ #Quad/Image 节点数`（10k×24 B×2 ≈0.46 MiB，§4.3.1 第二口径） |
| **验收** | ① 动画期间 `run_frame_hook` 调用 = 0、S4 状态收敛、S3/S3b 不回归，且**「compositor 动画期间点击目标位置与实际视觉偏差 = 0」**（§5.4 反向门禁）；② 参考渲染器 vs 三端 golden 逐像素差 ≤1 LSB；③ 滚动帧 UI CPU ≤2 µs、S3/S3b 不回归，且**「合成器滚动后 wheel+click 的命中点 = 视觉位置」**；④ 全量帧发射量下降 ≥60%（`FrameProfile`）且像素差 ≤1 px（逐块解释），**混合 kind chunk 不外提**的断言成立 |
| **风险** | ① 中断语义错会让动画「跳」、UI 侧与 compositor 求值漂移 ⇒ 命中/锚定错位（**正确性门禁见验收**，不能只按性能项放行）；② 参考渲染器与三端数学漂移 ⇒ 差分成噪声；③ 合成器滚动改变输入/命中时序（同上）；④ layout-translate 的 AA/子像素是**已知高风险**（§3.2.4 P6b 行）|
| **回滚** | 四项各自独立 commit / 独立回滚（互不依赖）；④ 回滚后 `TransformNode` 仍保留但只用于 popup/scroll |
| **规模** | ① ≈2k、② ≈2k、③ ≈2k、④ ≈2k（合计 ≈8k，含测试）；**工期 5 周（Q14=B，§5.3 的 P6b 行）** |

## 5.3 代码规模与工期

| 阶段 | `ui_core` | `ui_kit`+应用 | 三端 | 测试/工具 | 合计 | 周（单人） |
|---|---|---|---|---|---|---|
| P0 | 2.0k | 0 | 0 | 1.5k | **3.5k** | 2 |
| P1 | 3.5k | 0 | 0 | 1.5k | **5.0k** | 3 |
| P2a | 6.0k | 3.0k | 0 | 1.0k | **10.0k** | 3 |
| P2b | 0.5k | 0 | 3.0k | 0.5k | **4.0k** | 2（与 P3 并行） |
| P3a | 4.0k | 0 | 0 | 1.0k | **5.0k** | 2.5 |
| P3b | 5.0k | 0 | 0 | 1.0k | **6.0k** | 2 |
| P3c | 0.5k | 0 | 2.0k | 1.0k | **3.5k** | 2 |
| P3d | 4.5k | 0 | 0 | 1.0k | **5.5k** | 2.5 |
| P4a | 4.5k | 1.5k | 0 | 1.0k | **7.0k** | 2.5 |
| P4b | 3.0k | 1.5k | 1.5k | 1.0k | **7.0k** | 3 |
| P5 | 3.0k | 0 | 1.0k | 1.0k | **5.0k** | 2.5 |
| P6a | 2.0k | 1.3k | 3.0k | 1.2k | **7.5k** | 4 |
| P6b | 3.0k | 0 | 3.0k | 2.0k | **8.0k** | 5 |
| **合计** | **41.5k** | **7.3k** | **13.5k** | **14.7k** | **≈77.0k 行（改动量，含删除）** | **36 周串行 / 32 周关键路径** |

> **算术自检**：`ui_core` = 2+3.5+6+0.5+4+5+0.5+4.5+4.5+3+3+2+3 = **41.5**；`ui_kit` = 3+1.5+1.5+1.3 = **7.3**；`三端` = 3+2+1.5+1+3+3 = **13.5**；`测试/工具` = 1.5+1.5+1+0.5+1+1+1+1+1+1+1+1.2+2 = **14.7**；`合计` = **77.0**；`周` = 2+3+3+2+2.5+2+2+2.5+2.5+3+2.5+4+5 = **36**（**P2b 与 P3 并行、P3c 与 P3d 并行** ⇒ 关键路径 **32** = 36 − 2 − 2，两条并行边均见 §5.1）。来源：Q13=A 的 +2k 计入 P3a/P3d；**P4b 从 4 周降回 3 周**（只做 Windows 纵向切片，按 Q9=A）；**P6a/P6b 分拆**（Q9=A 把 mac/Linux layer 移入 P6a；Q14=B 新增 P6b 5 周/8k）。
> 与 §2.2.4 对齐：`ui_core` **41.5k**、`ui_kit`+应用 **7.3k（改动行）+ 迁移 10–15k（含重复改写）**、三端 **13.5k** ⇒ 总 **≈77k 行（72–82k 区间）**；**单人 36 周 / 含缓冲 36–42 周 / 关键路径 32 周 / 2–3 人并行 + 1 名三端工程师 24–28 周**。构成：Q14=B（+5 周）+ P6a 的 mac/Linux layer（+2 周，抵掉 P4b 的 −1 周）⇒ **36 周**。

## 5.4 每阶段的「反向门禁」

| 阶段 | 反向门禁 | 证明什么 |
|---|---|---|
| P0 | 带 `test-support` 的 bench 编译失败 | 测量口径不会被污染（53× 教训） |
| P1 | 故意漏标一个 `PAINT` 位 → 像素/残影测试红 | 新的脏列表真的覆盖旧 `paint_marks` 闭包语义 |
| P1 | tile diff oracle：`diff_tiles ⊄ damage` 时红 | damage 没有少报 |
| P1 | 生产二进制引用同步提交 → 符号检查红 | UI 永不等 GPU |
| P1 | **改容器 opacity/clip 而只标节点自身（不标子树）→ 残影测试红** | 祖先上下文失效真的覆盖到后代 |
| P2a | 改容器前景 → 断言 `text_dirty == 0`、shape 命中不变 | 颜色不进文本键 |
| P2a | 构造 `AtlasExhausted` 强制换代 → 像素与冷启动逐字节一致 | atlas 世代语义 |
| **P2a** | **拖窗到不同 DPI（只改该窗口 `dpi_epoch`）→ 断言 `atlas_epoch` 不变、其它窗口 `resubmitted_chunks == 0`** | App 级/页级 epoch 拆分 |
| P2a | **DPR 切换后只做「立即返回 + 永久占位」→ 5 帧完整度断言红** | 完整度门禁不是只看 CPU 帧时间 |
| P2b | 三端 run 管线像素 ≠ 128 B 路径 → 红 | run 管线等价性 |
| P3b | 故意把 `order_pos` 写错一位 → 绘制序测试红 | splice + epoch 的一致性 |
| P3b | 故意让 chunk 内容 `to_vec()` 一次 → 拷贝计数断言红 | INV-D4 零拷贝 |
| **P3b** | **删除 chunk 后复用同一 index + 应用旧 delta → 必须被代际拒绝（不出现旧内容）** | INV-D15 |
| **P3b** | **丢掉一个 delta（含 `order_splices`）→ 编码端必须请求全量、像素与不丢一致** | order 基准世代 |
| P3c | WARP 相对回归 >1.1× → 红；**`bytes/px` 静态断言超目标** → 红 | 片元取数真的降了 |
| **P3c** | **把 clip 链改成仍逐层读（回到 9×48 B）→ `bytes/px` 断言红** | 单条预合成机制 |
| P3d | 恢复「从 root DFS」→ `paint_scanned` 断言红 | O(dirty) 不是靠改名 |
| **P3d** | **恢复 `PaintCtx` 或让 α 走 `EFFECT_FX` 不重发射 → 组 α 像素测试红** | P3d 的 α 载体是现状路径 |
| P4a | 每轮泵强制跑一次 hook → S4 计数断言红 | R-1 解耦 |
| **P4a** | **把 `overrides` 截断改成「从 computed 反推」→ 显式 disabled 复活的测试红** | 显式覆盖数据源 |
| **P4a** | **恢复 `foreground.unwrap_or(run.color)` 顺序 → run 显式色测试红** | 文本色优先级 |
| **P4a** | **把 `damage` 置 0 → hover/focus 样式测试必须红**（#30 的 damage = 订阅节点旧∪新） | 交互状态失效的 damage 不是空承诺 |
| **P4a** | **去掉 `ensure_resolved` 入口（只读已物化的 `computed`）→ 「同帧 set enabled=false 后事件命中其后代」测试红** | 继承求值时点 |
| P4b | 快路径组强制建层 → 像素变暗（α 乘两次）测试红 | INV-A 唯一施加点 |
| P4b | palette 改成链累乘 → α 矩阵红 | §3.2.3 的 α 唯一施加 |
| **P4b** | **把层之上的 Linear α 也算进 `α_content`→ A11/A2 必须红** | §3.2.3 的分支式 `α_content`（R4） |
| **P4b** | **把 layer-local palette 改回「层内容也用全链 palette」→ A12/A13/A14 红（暗圈 / 位移翻倍）** | 层坐标系契约 |
| P4b | 只乘 `color0` → 边框/渐变像素红 | §3.3.3 全颜色通道 |
| **P4b** | **强制所有组走 Layer → 快路径命中率 ≥60% 断言红** | §4.4.1 的快路径命中率门禁 |
| P5 | 关掉 per-rect 区间（退回全量重放）→ 多脏区 draw 断言红 | damage 真的驱动重放 |
| **P5** | **把 `T`（输入帧提交）人为加 7 ms → S3b 红、S3 的 p95 分档红** | 相位模型 |
| P6 | 两窗口共享可变状态 → W1/W3 红（残影/预算串扰） | INV-W1 隔离 |
| **P6** | **每窗口资源改成 UI 线程同步创建 → W2 的「CPU 提交 ≤10 ms」红** | 资源 worker |
| **P3a** | **把 `NodeCold` 改回「每个可选字段各一次分配」→ `alloc_count ≤1.5×节点数` 断言红** | `INV-M6` 的设计（`NodeCold` v3）真的被执行（Q2 修正） |
| **P3a** | **让 `interaction_subscribers` 不进清空清单 → randomized 复用测试查到幽灵订阅 ⇒ 红** | 订阅表的 slot 复用 |
| **P4b** | **在 `layer_pass=false` 的端把 α 变化标成 `EFFECT_FX`（不重发射）→ mac/Linux 的 FadeScale 像素测试红** | 平台轴 |
| **P4b** | **把 `α_content` 改成乘 `alpha_local`（或用无条件 `linear_up`）→ A16/A11/A2/A3 红** | `α_content` 分支式公式 |
| **P4b** | **把 `Primitive` 改成 layer-local 编码后仍乘 `inverse(T[layer_base])×T[i]` → A13 位移翻倍 / A12b 出现暗圈 ⇒ 红** | 层坐标系唯一链条 |
| **P4b** | **层内容增长后不重建桶（沿用「只增不重扫」）→ A17 的 `Rebucket` 断言红** | `content_bounds` 增长/缩小规则 |
| **P5** | **把 p50 当硬门禁→ `input_latency_bench` 的物理中位数 8.335 必然红** | Q11 修正（p50 只观测） |
| **P6a** | **`paint_opacity` 字段或 `Capabilities::layer_pass` 的 false 分支未删 → `rg` 断言红** | Q9=A 的「P6a 三端对齐」 |
| **P6b ①** | **把 compositor 求值的显示位置改成与 UI 权威值不同（或去掉「同一曲线本地求值」）→ `compositor 动画期间点击目标位置与实际视觉偏差 > 0` ⇒ 红** | Q14=B ① 的 UI 侧权威值 + hit/focus/a11y/popup 锚定与显示同源 |
| **P6b ③** | **合成器滚动后命中测试仍读旧 `ScrollSlot`（或 UI/合成各持一份 scroll）→ `wheel + click 的命中点 ≠ 视觉位置` ⇒ 红** | Q14=B ③ 的输入/命中/裁剪时序同步 |
| **P6b ②** | **把参考渲染器与三端 golden 的判据放宽到 >1 LSB ⇒ 红** | Q14=B ② 的像素等价门禁不是空承诺 |
| **P6b ④** | **把混合 kind chunk（同节点既有背景 `Quad` 又有 `GlyphRun`）也外提 layout-translate → 子像素/AA 差异 >1 px 且不可逐块解释 ⇒ 红** | Q14=B ④ 的适用范围（只对「全部 op 为 `Quad/Image`」的 chunk 外提）可判定 |

## 5.5 每阶段的用户可见语义状态与回滚点

> **硬规则**：每个子阶段结束时，§5.5 的「语义状态」列必须成立；**不允许出现「语义回退窗口」**。

| 阶段 | 用户可见语义状态 | 回滚点 |
|---|---|---|
| P0 | **与现状逐字节一致**（只加诊断） | revert 全部（纯增量） |
| P1 | **与现状逐字节一致**（组 α 仍逐图元、Canvas 仍不淡出、`paint_opacity` 仍在） | 子项级 revert |
| P2a | **除文本光栅化外与现状逐字节一致**（文本几何 advance/断行/glyph id 逐字节一致；**子像素相位/ppem 量化的像素差异逐块解释**，是 §7-Q15 的画质取舍）；`paint_opacity` 仍在 | 缓存层/API 迁移分开 |
| P2b | **与现状逐字节一致**（像素由 128 B 路径的 golden 看守） | 独立 revert（回退到 128 B 实例；但上传目标不保，需 Q17） |
| P3a | **与现状逐字节一致**（纯存储；`Scene.lanes` 仍在） | revert P3a |
| P3b | **与现状逐字节一致**（chunk 替代 lane；golden 零 diff）；`paint_opacity` 仍在 | revert P3b（P3a 保留） |
| P3c | **与现状逐字节一致**（片元优化不改数学；clip 的 `rounded_approximate` 逐块解释） | 只回滚 shader |
| P3d | **与现状逐字节一致**（驱动换了，语义没换；**`paint_opacity` 仍在，α 变化 = 子树 `PAINT` 重发射**；Canvas 的 `α_content` 恒为 1 即 A6b）。**平台轴**：本行在 P3d–P6a 期间对**所有端**都成立（`layer_pass` 尚未开启任何端的 `EFFECT_FX`） | 子项级 revert |
| **P4a** | **继承语义首次生效**（容器 foreground/字体开始被继承；`interactive` → `pointer_events`+`enabled`；`ImageTint` 三态；`EditableSpec.disabled` 删除；**文本色优先级翻转为 run 显式优先**）。`opacity=1` 且**无继承字段差异**的 golden **零 diff**，其余按新语义重建基线并逐块解释 | 4a-1/4a-2/4a-3 独立回滚 |
| **P4b** | **组 α 语义修正（按平台）**：4b-1 = 两平台语义均现状（`paint_opacity` 保留；`EffectPatch` **只实现、不启用** ⇒ 仍走 `PAINT`）；**4b-2 = Windows `LayerPass` + Windows golden 切新语义 + Windows 路径停用 `paint_opacity`**（重叠按合成结果、Canvas 随组淡出、边框/渐变/阴影都淡出、α=0 的 Layer 不建 target）。**mac/Linux 在同一阶段内保持现状语义：`Capabilities::layer_pass == false` 走逐图元 α，组 α 动画照常随每帧变化（不回退、不冻结）**。**`paint_opacity` 的字段删除在 P6a**。⇒ **允许的可发布中间态 = Windows 新语义 + mac/Linux 现状语义**（两者各自完整、各有 golden；Q9=A 的明确代价） | 两级：① 只回滚 4b-2（Windows 回现状，**mac/Linux 无影响**）；② 回滚 4b-1 + 4b-2（回 P4a 末）。**不允许** Windows 内的部分回滚；`paint_opacity` 字段的删除属 P6a，不在 P4b 的回滚面内 |
| P5 | 与 P4b 逐字节一致（只改合成/线程/延迟） | 5a/5b 分开 |
| **P6a** | **Windows 与 P5 逐字节一致；mac/Linux 按新语义重建基线并逐块解释**（「旧数学/逐块解释」口径见 §4.5 第 5 条与 §5.4）+ **多窗口可用**（W1/W2/W2a/W3/W4；W1b 记录）+ **三端语义统一**（mac/Linux 切到新基线）+ **`paint_opacity` 字段与 `layer_pass` false 分支删除**（`rg` = 0） | 三端对齐与应用侧分帧挂载各自独立 commit；mac/Linux 对齐不达标 ⇒ 保持 `layer_pass=false`（语义完整、性能落后），**字段删除成为 P6a 未完成项：不计入 P6a 验收，须书面例外并登记** |
| **P6b** | **除 ④ 的 ≤1 px 逐块解释外，与 P6a 逐字节一致**（四项都是**行为/性能**能力，改的是「谁来求值/是否外提」；④ 的 AA/子像素差异必须逐块解释且 ≤1 px） | 四项各自独立 commit / 独立回滚 |

---

# 6. 风险与反面证据

> 每条给：**失败机制 → 缓解 → 「何时放弃该设计」的判据**。判据必须是可观测的数字/事件，不能是"感觉不对"。

## 6.1 风险登记

| # | 风险 | 失败机制 | 概率 | 影响 | 缓解 | 放弃判据 |
|---|---|---|---|---|---|---|
| **R1** | **失效一致性（残影/欠绘制/闪烁）** | 脏列表/覆盖早停/order splice 放宽了旧的隐式约定（`paint_marks` 闭包、order 完整前序）；漏标不编译失败，只在特定交互序列可见（`research-node-tree.md` §6.2） | 中 | **高**（用户可见） | 反向门禁（§5.4）+ tile diff oracle（B-2）+ 持久像素门禁 + **33 行（32 个触发）**失效规则表 + 每条失效必须给 damage 来源 | P1 后连续两个迭代仍有 ghost 类 bug，或 >30% 的帧被迫 `full_damage` ⇒ 放弃「damage 驱动重放」，退回「全帧重放 + 保留 chunk 复用」（仍拿内存/文本/层收益） |
| **R2** | **离屏层成本 > 收益（层抖动）** | 每帧新建 target / 尺寸桶抖动 / 层内内容每帧变 ⇒ 离屏 pass 比逐图元更贵（`research-declarative.md` §7.6 成本模型） | 中 | 中 | 快路径覆盖单 op/声明的非重叠多 op；target 池尺寸桶；**scale 走合成变换**（层 target 分辨率不随 scale 变，§3.2.4）；缓存组 | 若 G2/G5/弹层场景的离屏路径**比逐图元路径慢**（同场景 A/B 实测）⇒ **只允许性能降级**：提高尺寸桶、降层分辨率、先淘汰缓存组、把非重叠组改走 `Linear`。**不得**退回「逐图元 α 的语义」（那会把 ColorPicker/Dialog 打回 `1-(1-a)^n` 伪影与 Canvas 不淡出；若必须，需 Q6/Q12 的书面许可） |
| **R3** | **文本缓存膨胀 / 命中率不足** | 唯一长文本多、宽度频繁变（拖拽列宽）⇒ `layout_cache` 爆炸、`shape` 被挤掉 | 中 | 中 | 三层缓存字节预算（8/16/8）+ O(1) LRU + 可观测命中率；**颜色不进键**（主题切换不 reshape）；拖拽列宽走「上一布局复用 + 重发射」 | 若真实页面（G3/G4/G7）的 `layout` 命中率 <30% 且内存 >32 MiB ⇒ 取消共享 `layout_cache`，只保留 `shape_cache` + run 数据（文本节点内存目标改为 ≤3 KB） |
| **R4** | **首帧 10 ms 不可达** | 冷字体/字形光栅/建树/布局任一项超预算；或口径把设备创建/字体初始化算进来 | 中 | 高 | P0 先量 `startup_bench` 分解；字体系统预热移出首帧；首帧字形预算 2 000/帧 + TTFD；建树目标 320 ns/节点 | P0 实测「2k 节点页面 mount→提交」>10 ms 且无法通过「移出初始化/预算光栅」降到 10 ms ⇒ 重开口径（§7-Q1） |
| **R5** | **三端漂移** | D3D12/Metal/Vulkan 的 layer pass/文本/片元语义不一致（RK12）；Windows 先行导致 mac/Linux 长期落后 | 高 | 中 | 后端无关 `RenderPlan`；三端 golden 按设备目录；shader 改必三端同批；**每阶段加「三端编译 + 离屏 golden 子集」的最低限**（三端编译 + 离屏 golden 子集的最低限） | 若 P6 时 mac/Linux 仍无法达到 Windows 的 layer/文本能力 ⇒ 用**能力查询**（`Capabilities`）显式降级（不是兼容层），并在文档登记 |
| **R6** | **WARP/Iris 代理口径不成立** | WARP 3.6–10.8 ms 与负载不相关（`baseline.md` §6.1），无法验证「60fps@4K」的绝对性能；4K 全屏填充在 WARP 上可能 >16 ms | 高 | 高 | WARP 只做相对回归 + golden；绝对 4K 用「真实 iGPU 一次性验收」或「填充率模型 + sweep 外推」（§7-Q5）；P0 必须先测 4K sweep | P0 实测 WARP 4K 全屏 >16 ms 且无 Iris 机器 ⇒ 「60fps@4K」只在真实集显上验收；若两者都没有 ⇒ **目标改口径**（§7-Q5 的 D）并由所有者书面确认 |
| **R7** | **内存布局改造反而变慢** | `NodeHot` 88 B 的字段重排/SoA 破坏现有访问模式；children arena 的 segment 复制在插入密集场景变慢 | 中 | 中 | P0 已有 bench；P3a 独立可回滚；children 插入用「段内 memmove + 尾部 fast path」；E16 门禁 | 若 `tree_build_*` 回归 >20% 或 E1/E2 回归 >10% ⇒ 回滚 P3a 的字段重排（保留 `Vec<taffy::Cache>` 与 `NodeCold` 两项独立收益） |
| **R8** | **glyph-run 管线（P2b）工期吞噬预算** | 三端新增 pipeline + 存储缓冲 + 索引取数；调试困难；像素与旧路径不一致 | 中 | 中 | P2b 与 P3 并行（文件域不冲突）；Windows 纵向切片先行；三端同批 + golden；`rune-ref` 式差分（P6 可选） | 若 P2b 延期 >3 周 ⇒ **上传目标整体失效**（没有可达的 128 B 回退态：4.6 MB 是物理下限），由 **Q17** 裁决是否接受 4.6 MB/帧 并顺延 P2b 到 P5；**不允许**写「上传 ≤1.5/3.2 MB」的中间门禁 |
| **R9** | **继承/解析漏项** | 某消费面（hit/cursor/a11y/diagnostics）仍读旧 patch ⇒ 帧外读到未解析值 | 中 | 中 | 消费面 15 行表逐条核对；访问器只暴露 `computed`/`effective()`；挂载时解析 + debug 断言；a11y hidden 判定序列 | a11y/hit 出现「样式已变但行为未变」的 bug 两次以上 ⇒ 在 `computed` 上加 `resolved_epoch` 强校验，并把 resolve 变成「每次帧前全量」（放弃增量，成本 ≈1.5 ms@10k，可接受） |
| **R10** | **`run_frame_hook` 解耦破坏应用假设** | 组件依赖「每轮泵都 sync」来收敛状态（现状 shell tick + 全部 widget sync） | 中 | 中 | 解耦只对「动画帧」生效；输入/资源/应用脏仍触发 hook；`request_frame_hook()` 显式请求；触发源声明 | 若 G8/G1 出现「状态不更新」⇒ 回退为「每轮泵都跑 hook」，仅保留动画帧跳过（收益减少但不影响其它阶段） |
| **R11** | **许可/来源** | 若把 BUI/Winc 的 GPL 代码或 Rune 的 MIT 代码直接搬进来，需要文件级标注与法务确认；Rune 的 vendored patch 不可引 | 低 | 中 | 本设计只借机制、不引代码（§2.6）；若后续复用需 `research-new-libs` 报告 + 法务/所有者确认 | 任何「复制粘贴」都必须先过许可确认；未过审即放弃该实现路径 |
| **R12** | **多窗口隔离失效** | 跨窗口共享了可变状态（图集页分配器/预算/焦点/`scale_epoch`）；一个窗口的 DPR 或 full_damage 污染另一个；后台窗口 present 阻塞前台 | 中 | 高 | INV-W1…W4；`WindowResources` 类型隔离；`window_bench` W1–W4；`RenderStats` 按窗口分列 | W1/W3 出现跨窗口残影、预算串扰或前台帧时间回归 >20% ⇒ 每窗口独立设备/队列（成本 +1 份 device 开销与图集重复），并重开 Q10 |
| **R13** | **4K 填充不达标** | iGPU 带宽/ROP 不足；`bytes/px` 目标（solid ≤8）落空；全屏层动画（33 MB 读+写）本身超带宽 | 中 | 高 | P3c 首切片 + P0 sweep；快路径 PSO；**clip 单条预合成 + `ClipBaked`**；阴影近似；α-only 帧只改 palette + damage scissor | P3c 末 4K 全覆盖 solid 仍 >16 B/px 或 GPU >11 ms ⇒ 触发**纯性能降级**：①**半分辨率层 + 合成上采样**（§3.3.4 第 3 级）；②**限制全屏层动画的并发数量 + 队列化**（同一时刻只允许 1 个 >50% 屏面积的层动画）；③重开 §7-Q5 的目标口径。**不允许「降级为逐图元 α + 文档化」** —— 那是语义回退（会把 `1-(1-a)^n` 伪影与 Canvas 不淡出打回来），需要 Q6/Q12 的书面许可，**默认不允许** |
| **R14** | **工期与范围** | **77k 行改动**、P3（9 周）与 **P6a+P6b（9 周）** 是最长关键路径；`NodeId` 引用 3,644 处；mac/Linux `LayerPass` 的真实复杂度未知 | 高 | 高 | P0 的 `size_of`/bench 先定档；3a–3d、4a–4b、P6a/P6b 独立可回滚；2–3 条并行流 + 1 名三端工程师 | 若 P3 结束超过 11 周、**P4b 超过 4 周**或 **P6a 超过 6 周** ⇒ ① 先延 P6b（Q14=B 的四项），② 多窗口降到「2 窗口 + 内存回归」，③ mac/Linux 保持 `layer_pass=false`（语义完整）；**不得**砍 P3c 的 4K `bytes/px` 门禁 |
| **R15** | **组 α 语义变更的回归面** | P4b 一次性改语义，像素基线重建会把「漏乘/多乘」固化成新基线 | 中 | 高 | **反向门禁三条**（palette 累乘 / 只乘 color0 / 层内容乘本层 α 必须红）+ α 矩阵 A1–A10 + 「旧数学」用例保留 + `opacity=1` 零 diff | 若 P4b 的 golden 重建 diff 无法逐块解释（每一块都能对应到「重叠/Canvas/边框」之一）⇒ 停止重建，回到 P4a 末重做通道判定 |

## 6.2 设计可能失败的条件 / 何时放弃或降级

按「先证伪最便宜的假设」排序：

1. **P1 未达 E1 目标**（10k 单点 >10 µs，两次尝试后）：说明「O(N) 来自兄弟遍历」这个诊断不完整 ⇒ 用 P0 的分段数据重定位；若剩余成本在 `publish/submit/锁`，转做 P5 的线程/提交；**不放弃** B 的其余部分。
2. **damage 一致性无法收敛**（R1 判据触发）：放弃「damage 驱动重放」，保留 P2/P3/P4 的收益（文本、内存、层），全帧重放 + chunk 复用仍比现状快（E2 1.5 ms）。
3. **文本共享缓存不划算**（R3 判据触发）：只保留 run 数据与片元取数，文本节点内存目标放宽到 3 KB；E8 目标改为 ≤5 ms。
4. **层成本 > 收益**（R2 判据触发）：**只做性能降级**（提桶、降分辨率、先淘汰缓存组、非重叠组改 `Linear`）；**语义回退（逐图元 α）已由 Q12=A+B 许可，但仅限「非门禁 + 组 `overlap == No` + 全部 op 在可逐图元 α 白名单且 `no_self_overlap` + 无 Canvas」的压力场景**，且降级后不得再发合成 op（条件与上报见 §3.3.4 降级链第 4 级）。
5. **首帧口径不可达**（R4 判据触发）：重开 §7-Q1，或把首帧目标降级为「2k 节点 ≤15 ms + 10k 节点 ≤25 ms」。
6. **WARP 口径不成立**（R6 判据触发）：绝对 60fps 只在真实集显/Iris 上验收；WARP 保留相对回归。**这不是设计失败，是验收方法问题**。
7. **出现 C 的触发条件**（§2.3.2 四条）：重开方案选择；当前设计不阻碍 C（L1 Node 树与 L2 渲染表分离后，C 的「三树」可以在 L1 之上加描述层而不动 L2）。
8. **三端维护成本超过重写**（`research-gpu.md` §8.3 反向条件）：重开渲染器选型；本设计的 `RenderPlan` 抽象让这种替换变成「换 plan 执行器」而不是全仓重写。
9. **layout-translate 外提**（§3.2.4 的条件项）**由 Q14=B 定为必做，排在 P6b ④**。约束不变：必须在 ① `TransformPalette` 增量重建在 E5 上不回归、② 全量帧发射占比可观测（`FrameProfile`）、③ 子像素/AA 的 golden 差异可逐块解释 三者同时成立时才允许合入；若 ③ 无法解释，**只回滚 ④**（前三项保留）。**正确性判据**：④ 只对「全部 op 都是 Quad/Image」的 chunk 外提，混合 kind chunk 保持位置烘焙；`hit/focus/a11y/popup` 锚定必须与屏幕位置一致（偏差 >1 px ⇒ 红），且 `TransformPalette` 与命中测试共用同一份矩阵。**门禁落点 = §5.4 的 P6b ④ 行**（不再只写在正文）。
10. **合成器侧滚动**（§3.6.7）**由 Q14=B 定为必做，排在 P6b ③**。它改变输入/命中/裁剪时序 ⇒ 必须在 P6a 的多窗口与 S3/S3b 全绿之后再做；若做后 S3b 回归 >20%，回滚 ③（其余三项保留）。**正确性判据**：滚动后 `wheel + click` 的命中点必须等于视觉位置（**门禁落点 = §5.4 的 P6b ③ 行**）；UI 侧保留权威值、compositor 只做插值显示；不满足即回滚 ③ 而不是放行。①（GPU 求值动画）的正确性判据同理落在 **§5.4 的 P6b ① 行**（动画期间点击目标偏差 = 0）。
11. **4K 填充不达标**（R13 判据触发）：按 R13 的**纯性能**降级链（半分辨率层 / 限制并发层动画 / 重开口径），并与所有者确认是否接受「4K 只保证静态/小 damage 60fps」。**不得**退化为逐图元 α（语义回退需 Q6/Q12）。
12. **多窗口预算超限**（双 4K 上限 **≈526.8 MB**、4 窗口上限 **≈937.6 MB**，§4.3.2）：按 §3.6.6 降级链（非活动窗降频 → 先淘汰池 → 拒绝新建窗口），由 Q10/Q16 确认「4K 多窗口只保证 2 个、3–4 窗口为尽力」。
13. **窗口资源创建仍阻塞 UI**（W2 的 CPU 提交口径红）：说明资源 worker 化没做到 —— 回退为「建窗时先 present 旧帧 + 次帧生效」，并把 W2 的 ① 口径放宽到 ≤1 个 vsync（需 Q16 记录）。

## 6.3 反面证据清单（明确列出「本设计不解决」的问题）

| 问题 | 现状 | 本设计后 | 说明 |
|---|---|---|---|
| taffy 全量布局 1.6 ms@10k | 84% 的 resize 成本 | **不变**（只去掉 HashMap 的哈希） | 布局算法本身是 taffy；要更快需要增量布局/并行布局，不在本次（`research-node-tree.md` §4.3 B2 否决） |
| 建树 428 ns/节点（10k = 4.28 ms） | §2.1 | 降到 **≈320 ns/节点**（`NodeCold` 合并分配 + children arena；`428 − 60~100 ≈ 328`） | 仍高于布局；页面切换应虚拟化/分帧挂载（应用侧） |
| 首次字形光栅成本 | 冷态 56 µs/节点 | 降到 ~10–20 µs（缓存 + 预算） | 首帧仍需 ≤2 000 字形预算；TTFD 允许 ≤250 ms 内补齐 |
| 「全屏 4K 动画」在 WARP/低端集显 | — | **不保证 60fps** | 填充率问题（§3.5.3/§7-Q5）；真实集显需单独验收 |
| **多窗口在 iGPU + 双 4K** | 单窗口 | **不承诺**：W1 是「4K + 1440p」；双 4K 上限 **≈526.8 MB**（= 2×(109.4+96)+84+32），iGPU 下按 §3.6.6 降级 | 承诺 **2 窗口硬承诺 + 3–4 窗口尽力**（W1b 为合计 CPU 门禁），不承诺无限窗口（§7-Q16） |
| **5K 窗口** | — | **不承诺**（persist 59 MB × 3 + 池按比例放大；需单独裁决） | 5K 的 target 固定开销 ≈177 MB，超出 4K 预算模型 |
| 应用层低效（eager 建 8401 节点表、每键重建 23 卡、每帧 `fs::metadata`） | `baseline.md` §9.1 | 引擎变快后这些成为主要瓶颈 | 需要应用侧改造（G4/G5/G8 的"应用侧预算"列）；本设计不替应用做虚拟化，但**把「分帧挂载」排进 P6 的工作包** |
| 冷启动对标 Winc 95 ms | — | **不当作绝对目标**（口径不可比：Winc 不含 GPU 设备/PSO/swapchain 初始化） | TTID 分段 拆开测量（§4.2.2） |

# 7. 所有者裁决（Q1–Q17）

> 只列**真正需要决策**的项：已定约束（保留三端、允许应用层重写、Windows 先行、不写注释/无兼容层、多窗口覆盖）不重复。
> **Q1–Q17 已全部定案**：本表即最终裁决，正文、门禁与阶段计划一律按此执行，不存在待裁决项。Q15–Q17 与 N1/N2 按本表给出的默认值执行。

| # | 决策项 | 最终裁决 | 落点 |
|---|---|---|---|
| **Q1** | 首帧口径 | **三层口径**：① **UI 帧构建 ≤10 ms**（mount → CPU 提交；不含设备创建/字体初始化/vsync 等待；warm engine）② **冷启动 TTID ≤150 ms p95**（进程启动 → 首帧显示，含设备/字体初始化）③ **TTFD ≤250 ms p95**（进程启动 → 内容完整）；首帧允许占位，但缺失字形/内容 ≤1 帧补齐 | §1.4、§4.2.2 S1/TTID/TTFD/S2、§3.4.2 INV-T6、附录 A.4 |
| **Q2** | 内存不变量 | **每节点 ≤1.8 KB + 10k ≤17 MiB + 50k ≤85 MiB + 分配 ≤1.5× 节点数**；单结构约束 = `NodeHot` **84 B**（`size_of` 实测，记账按 88 B）；删除 `Node` 336 B 断言。分配次数由 `NodeCold` v3 达成 **1.0–1.2 次/节点**（不放宽门禁，改设计达成） | §3.1.2、§3.1.7、§4.3.1、附录 A.3 |
| **Q3** | 显存与非 CPU 内存预算 | 文本缓存 **32 MiB**（glyph 按 24 B/字形）；GPU 每 4K 窗口 = 独占固定 **≈109.4 MB** + 池 **≤212 MB**（= 层 64 + 缓存组 32 + 图集摊派 84 + 扩容预留 32）⇒ 上限 **≈321.4 MB** / 典型 **≈209.4 MB**；layer 池 96 MB（×2 档 160 = 128 + 32）；图集只计一次；**289.4 = 109.4 + 96 + 84 是不含预留的分解项，不是上限**；多窗口公式见 §4.3.2 | §4.3.2、§1.4、§4.1 |
| **Q4** | 应用层重写范围 | 本次完成 `ui_kit` 全量破坏式迁移（`TextStyle`→patch、`interactive` 删除、`ImageTint`、`EditableSpec.disabled`、`FrameRouter` 触发源），≈10–15k 行，一次到位 | §3.7.2、§3.7.3、§5.2 P2a/P4a |
| **Q5** | 4K 验收硬件与代理口径 | 有真实集显时以其为准做绝对验收，WARP 承担「小 damage（≤5% 面积）60 fps」+ 全屏相对回归；**无硬件时**用「填充率模型 + WARP 单 quad 全屏 sweep 外推」，误差界 ±30% 记入基线；`bytes/px` 始终是静态断言，不依赖硬件 | §3.5.3、§4.4 P3c、§4.5 第 9 条、§6.1 R6/R13 |
| **Q6** | 组 α 语义时点与降级许可 | P4b 一次性把组 α 从「逐图元」切到组语义（含 Canvas、重叠修正）：4b-1 脚手架语义不变 + 4b-2 **只在 Windows 内原子切换**，mac/Linux 由 `Capabilities::layer_pass == false` 走现状逐图元 α 直到 P6a；语义回退需 Q12 书面许可 | §5.2 P4b、§5.5、§6.1 R2 |
| **Q7** | 诊断面的存在形态 | **编译期 feature `perf-probe`**：诊断面只在 `--features perf-probe` 构建里存在，生产 release 不编译、不观测；`test-support` 与它正交 | §4.5 第 0 条、§3.6.3、§4.6、§5.2 P0 |
| **Q8** | 动画属性白名单 | 作为**公开 API 硬约束**：`Opacity/Translate/Scale/Rotate/Fill/Clip` 可每帧；布局属性须显式 `animate_layout` opt-in；`ui_kit` 同步迁移 | §3.3.2、§3.6.5、§5.2 P4a |
| **Q9** | 三端时点 | P2b/P3c 三端同批（shader 一致性）；**P4b = Windows 纵向切片**，P6a 做三端对齐 + `paint_opacity` 字段删除；`RenderPlan` 按三端接口写，不允许 Windows-only API 形状 | §5.2 P4b/P6a、§5.5、§4.4 |
| **Q10** | 多窗口/多屏门禁强度 | W1/W1b/W2/W3/W4 全部纳入首版门禁 | §4.2.2、§5.2 P6a |
| **Q11** | 输入延迟口径与 present 模式 | **60 Hz：p95 ≤16.7 ms（1 vsync）、p99 ≤33 ms（2 vsync）；120 Hz：p95 ≤8.3 ms；p50 只观测、不作硬门禁**；present = composed flip + waitable swapchain + `SetMaximumFrameLatency(1)`；不默认 tearing。**S3b（输入帧提交 `T` ≤0.8 ms p95@60 Hz / ≤0.4@120 Hz）是可达前提**，与 S3 并列、S3 不得单独通过 | §1.4、§3.6.4、§4.2.2 S3/S3b |
| **Q12** | 层/缓存组超限语义 | A+B：只允许性能降级；`LayerDegraded::PerPrimitive` **仅限非门禁压力场景**，且须同时满足「组 `overlap == No` + 全部 op 在 §3.3.1 可逐图元 α 白名单内（`GlyphRun/Path/Geometry` 显式 `no_self_overlap`）+ 不含 Canvas」，**降级后不得再发该组合成 op**；门禁场景计数 = 0；`LayerBudgetExceeded` 只作诊断 | §3.3.4 降级链第 4/5 级、§3.3.1 白名单、§4.7.2 A19、§6.1 R2 |
| **Q13** | 迁移范围 | `a11y/**`、`text_edit.rs`、`focus/**`、`popup/**`、`hit_test.rs`、`interaction/**` 全部随 P3 迁到 `NodeSlot` 边界 API（≈360 处转换点，+2k 行），不保留双 API | §3.7.1、§3.7.3、§5.2 P3a/P3d、§5.3 |
| **Q14** | P6 条件项范围 | 四项全部做（GPU 求值动画、参考光栅后端、合成器侧滚动、layout-translate 外提）⇒ **P6b（5 周 / ≈8k 行）**；§6.2 第 9–10 条的触发条件降级为「实现顺序/合入前检查」 | §5.1、§5.2 P6b、§5.3、§6.1 R14、§6.2 |
| **Q15** | 文本光栅化画质口径 | 接受子像素相位分级 + ppem 量化；P2a 的文本像素门禁 = 「几何逐字节一致 + 采样参数三元组一致 + 差异逐块解释」；`QualityMode` 保留「只做 ppem 量化」为可选档，不计入门禁 | §3.4.4、§5.2 P2a |
| **Q16** | 多窗口承诺强度 | **2 窗口硬承诺 + 3–4 窗口尽力**（W1/W2/W3 为硬门禁；W1b 只记录、不阻塞验收）；若要 4 窗口硬承诺则加工期并升级 W1b | §3.6.6、§4.2.2 W1b、§5.2 P6a |
| **Q17** | P2b 失败时的上传目标 | 不接受 4.6 MB/帧的现状：P2b 是 P5 的阻塞项，P5 不达标即整体延期；上传目标不设中间态 | §3.4.3、§5.2 P2b/P5、§6.1 R8 |
| **N1** | 层 target 的 dpr 失效 | `EffectNode.target` 的有效键含 `dpr` ⇒ 窗口换 DPR 时该窗口所有活动层重建一次（≈1–2 帧）。按本设计执行；若要求「跨屏拖动不得掉帧」，改为「按旧 dpr 渲染到 α 归 1 或 8 帧空闲后重建」并接受模糊 | §3.3.4 契约⑧、§3.2.8 #8a、§4.2.1 E4d、§4.7.2 A18 |
| **N2** | W1b 的硬度 | W1b = 「尽力」门禁（记录进基线、不阻塞 P6a 验收）；升级为硬门禁需同时加工期 | §3.6.6、§4.2.2 W1b、§4.4 P6a |

> **裁决纪律**：① Q1–Q17 的结论优先于任何其它表述，冲突以本表为准；② 同一决策的多个落点必须同值（P4b 切片、GPU 上限 321.4、36 周与 32 周关键路径三类）；③ 若后续改判，必须同时更新本表「落点」列出的全部位置。

# 附录 A：自检清单（回答任务要求的四个问题）

## A.1 10k 单点更新是否真的 O(dirty)？

**结论：是，但条件是「五条路径都不含 N」。**

| 路径 | 现状 | B | 是否含 N |
|---|---|---|---|
| 样式 | 1 个绑定节点 | 1 个消费者/绑定节点 | 否 |
| 布局 | taffy 脏路径（cache 命中） | 同（去哈希） | 否（布局传播只到脏闭包） |
| paint | **`for 0..child_count` 展开兄弟**（74.8 µs@10k） | `dirty_chunks` 直接迭代；P1 用 `PaintCtx` 快照、P3d 用 chain | 否 |
| order | 结构帧才走；O(N) DFS | 结构帧才 splice；O(尾部) memmove + `subtree_chunks` 锚点 | 结构帧含 N（但结构帧不是「单点更新」） |
| delta | 每变更 lane 拷贝 | 每变更 chunk 的 `Arc` 克隆 | 否 |
| compose | `changed_lanes` 快路径 / 否则 O(lane) | op 表不重建；按 chunk 段编码 | 否 |
| stats | test-support 全 lane 统计（生产 0） | 生产 0；开诊断时 O(变更) | 否 |
| damage | 单 rect | 单 rect | 否 |

**证伪方式**：E1 的 1k/10k/50k 三档斜率 `(t_50k − t_1k)/49k ≤0.05 ns/节点`（现状 15.5 ns/节点，`baseline.md` §4.1），**且** `p50(50k) ≤4 µs`（斜率与绝对值两条必须同时成立）。
**残余的 N**：**结构帧**仍 O(受影响子树)（语义必需）；门禁把它限制在「≤受影响子树 + 受损区间」，并由 `paint_scanned ≤2×dirty` 看守。

## A.2 文本 1k 节点目标是否可达？

**结论：E8b（重复文本）≤2.5 ms、E8a（唯一文本）≤3.5 ms 可达（约 4–6× 改善），但依赖四个前提；0% 共享命中时的硬底是 ≈3.5 ms。**

算术（§3.4.7）：`1k × (style 0.15 + shape 0.4 + layout 0.8–1.0 + glyph 0.2 + run 0.1 + emit 0.1 + encode 0.2) ≈ 1.95–2.15 µs/节点 ⇒ 1.95–2.15 ms`；加固定开销与 p95 抖动 ⇒ **E8b ≤2.5 ms / E8a ≤3.5 ms**（0% 命中时 shape 0.4 + layout 1.0 不可省）。
四个前提：① 布局共享命中 ≥50%；② layout 阶段 2.0→0.8–1.0 µs；③ **shape 热路径 0.68→≤0.4 µs**；④ 分配 ≤0.5 MiB/帧。任一不达 → 目标按 §3.4.7 的分档下调（E8b ≤4 ms / E8a ≤4.5 ms）。
**证伪方式**：P2a 的 E7/E8a/E8b + 计数分配器 + `GlyphAtlasStats`；命中率由 `layout_cache` 命中计数给出。

## A.3 内存预算是否与数据结构自洽？

**结论：自洽（`NodeCold` v3）。** 逐项加总见 §3.1.7：混合 **1.46 KB/节点、10k 14.2 MiB、50k 71.1 MiB**（均含 1.12 分配因子）；**门禁按 Q2 裁决 = 1.8 KB / 17 MiB / 85 MiB**（模型在门禁内，余量 23%/20%/16%）；`f=1.30` 端点 1.69 KB / 16.5 / **82.6** MiB **也都在门禁内**。

| 检查 | 结果 |
|---|---|
| `NodeHot` 字段字节和 | 4（parent）+8（children）+2（depth）+1（kind）+2（dirty u16）+2（flags）+32（layout）+16（local）+8（chain）+4（laid_out_epoch）+4（cold）= **83 → `size_of` = 84**（最大对齐 4；预算按 88 计）✅ |
| `RenderSlot` | 8（chain）+8（chunk_head）+16（bounds_local）+4（subtree_chunks）+2（own_chunks）+4（flags）+4（order_pos）+2（pad）= **48** ✅（**无 `version`**，见 §3.2.1） |
| `Chunk` 头 | 16+8+8+4+4+4+4+4+8+16+16+4+4+**1（op_count）** = **101 → 104**（对齐） ✅ |
| `EffectNode` | 8（parent）+4（alpha）+1（channel）+1（flags）+16（bounds）+4（content_epoch）+4（target）+**2+2+4（op_count/subtree_op_count/overlap_epoch）** = **46 → 48**（对齐） ✅ |
| `NodeCold` v3 的四个变体 | `Painted` 16+8+8+200 = **232 负载 / 248 分配**；`PaintedOwned`（+560）= **792 / 808**；`Text`（128+104）= **264 / 280**；`TextOwned` = **824 / 840** ✅（`NodeAux` ≈120 / 136，0 或 1 次） |
| 有 paint 的叶子（默认样式） | 88+4+6+408+48+8+16+1+8+**248**+104+96+8 = **1043** ×1.12 = **≈1.17 KB**（10k **11.1 MiB**） ✅ |
| 有 paint + 自有样式 | 上 +（808−248）= **1603** ×1.12 = **≈1.79 KB**（10k **17.1 MiB**） ✅ |
| 文本节点（自有样式、20 字形） | 上 +（840−248）= **1635** ×1.12 = **≈1.83 KB**（10k **17.5 MiB**） ✅ |
| 混合 10k | 0.3×1831 + 0.5×1168 + 0.2×1795 = **1492 B** ⇒ `1492×10 000/1 048 576` = **14.2 MiB** ✅（`INV-M2` ≤17 MiB 留 20%） |
| 50k 混合 | 1492×50 000/1 048 576 = **71.1 MiB** ✅（`INV-M4` ≤85 MiB 留 16%） |
| `f=1.30` 端点 | 混合 1.69 KB / 16.5 / **82.6 MiB**（= 1732 B×50k/2²⁰）；纯容器 7.3 MiB；painted 10k 12.9 MiB（`INV-M1b` 13.0）✅ |
| 分配次数 | 每节点 1 次 cold（纯容器 0）+ 0/1 次 `NodeAux` ⇒ 加权 **1.0–1.2 ≤ `INV-M6` 的 1.5×** ✅ |
| 与基线对照 | 现状 3.79 KB/节点（10k = 37.0 MiB）⇒ **−61%**；文本 15.1 KB（5k）⇒ **−88%** ✅ |

**双重计入检查**：`NodeCold` v3 的 `ColdPayload` 是**并集**（paint 载荷 200 与文本载荷 232 互斥；`Style` 560 只在 `*Owned` 变体里）⇒ 「有 paint 的叶子」行**不额外**加 `NodeKind`/`PaintSpec`/`Style`；`RenderSlot` 与 `Chunk` 是不同数组、分开计。**残余不确定性**：`NodeCold` 四变体/`NodeAux`/`TextSlot` 的精确对齐由 P0 的 `size_of` 校准（±10%）；分配因子实测（1.10–1.30）也在 P0 完成（§4.6），**只作校核、不改门禁**。

## A.4 首帧 10 ms 是否给出可验证路径？

**结论：给出，且分解到 7 段；**Q1-①（UI 帧构建）** 2k 节点模型 ≈2.2 ms（4.5× 余量），10k 节点 ≈10.1 ms（**1× 余量，不作门禁**）；**Q1-② TTID ≤150 ms p95** 与 **Q1-③ TTFD ≤250 ms p95** 覆盖「设备/字体初始化 + 首帧显示 + 内容补齐」三层。**

| 段 | 2k 节点 | 10k 节点 | 依据 |
|---|---|---|---|
| mount（建树） | 0.64 ms | 3.2 ms | **320 ns/节点** |
| 样式求值 + resolve | 0.2 | 1.0 | 100 ns/节点（现状 470 ns 是「全变」场景，首帧只需求值一次） |
| 文本 shape+layout（200/1000 文本节点） | 0.34 | 1.7 | 1.7 µs/节点（§3.4.7） |
| 布局（taffy） | 0.3 | 1.6 | 150 ns/节点（§4.1） |
| paint 发射 | 0.26 | 1.3 | 130 ns/节点（§2.2.2） |
| 实例/glyph 编码 | 0.16 | 0.8 | 编码 80 ns/chunk + 字形 20 B |
| 提交/publish | 0.3 | 0.5 | 现状每帧锁/入队成本 |
| **合计** | **≈2.2 ms** | **≈10.1 ms** | 2k 有 4.5× 余量；10k 仅 1×（**10k 不是首帧门禁场景**，由 G4/G6 的分帧挂载兜住） |

**可验证方式**：**S1（Q1-①）** 由 P0 的 `benches/first_frame.rs` 用「同一进程内渲染 N 次首帧」测（排除进程启动）；**TTID（Q1-②）/TTFD（Q1-③）/S2** 由 **`xtask gates --step startup`** 按 §4.2.2 的「**M ≥30 次全新进程 + cold/warm 两档**」协议测（`t0` = 进程创建、`t1` = 首个 present 上屏、`t2` = `fully_drawn`；设备/PSO/字体/首帧字形分列）。**TTFD** 同时记录 `missing_glyphs/total_glyphs` 与 `first_frame.rasterized`，并把「首帧/第 2 帧/完整帧」纳入 golden。**口径由 Q1 裁决，本节按该口径写成硬门禁**。

---

# 附录 B：引用索引

## B.1 本仓代码（只读核对，行号为当前工作树）

| 主题 | 位置 |
|---|---|
| `Node` 字段与 336 B 基线 | `crates/ui_core/src/node/tree.rs:181-211`；`node/tree/tests.rs:20-22,290-291` |
| `NodeTree` 字段（13 稠密侧表 + 4 HashMap + 8 DirtySet） | `node/tree.rs:428-489` |
| 侧表：`baked_screen_bounds`/`painted_extents`/`popup_transforms`/`subtree_bounds` | `node/tree.rs:438-443` |
| `window: Option<WindowId>` / `window_tag`（多窗口已埋线） | `node/tree.rs:431,509-522` |
| `layout_cache: ahash::HashMap<NodeId, taffy::Cache>` | `node/tree.rs:433`；入口 `node/tree/layout.rs:198-200`；`set_style` 的 560 B memcmp `layout.rs:54`；`invalidate_caches_upwards` `layout.rs:535-543,556-584` |
| paint walk 的兄弟遍历 + 循环内 `tree.get` | `paint/pass.rs:526-674`（子节点循环 :651-669） |
| `rebuild_order_only` 全树 DFS | `paint/pass.rs:709-729` |
| `paint_opacity` 与逐图元传播 | `node/tree.rs:210`；`paint/pass.rs:535,544-548`；`node/tree/content.rs:775` |
| `Lane` / `Scene`（per-node lane + order + dirty） | `paint/scene.rs:10-93,131-294` |
| `LaneId` 8 B（index+generation） / `Lane.scroll: u16` 静默饱和 | `paint/scene.rs:95-99`；`:13,55-61` |
| `Primitive` 枚举（9 变体） / `GlyphRun{color: Color}` / `PositionedGlyph` 48 B | `paint/primitive.rs:14-24`；`:84-87`；`:89-94`（尺寸断言 `:296`） |
| `GpuPrimitive` 128 B 与 **`color0`+`color1`** | `paint/instance.rs:54-75`；quad/gradient 的通道映射 `:1886-1908`；glyph 颜色 `:1572-1574` |
| `CanvasText` 多 run 颜色 / `Canvas` | `paint/canvas.rs:27-30,61`；`app/canvas_text.rs`；`window/canvas_text.rs` |
| `MAX_CLIP_DEPTH=8` / `MAX_CLIP_ITEMS=9` | `paint/scene.rs:7`；`paint/instance.rs:104` |
| 每变更 lane `Arc::from(primitives.to_vec())` / `SceneDelta.absorb` / order 全量拷贝 | `render/delta.rs:288`；`:74-134`；`:214-217` |
| `MAX_DAMAGE_RECTS=16` / `MAX_DRAW_PASSES=4` / `MAX_FRAMES_IN_FLIGHT=3` | `render/damage.rs:3`；`render/compositor.rs:102`；`render/frame.rs:521` |
| payload 池（≤4 份、2 次 Mutex） | `render/frame.rs:208-245` |
| waitable swapchain（`FRAME_LATENCY_WAITABLE_OBJECT`） / `Present1` 脏矩形 | `swapchain.rs:126`；`:155-177` |
| SRV 堆按窗口分段 | `render/windows/pipeline.rs:30-37` |
| `ShapeCache`（1024/16 MiB、`VecDeque` 线性 LRU、`ShapeKey.style_hash` 含 `color_bits`） | `text/cache.rs:10-20,31-62,65-118`（`:41` 是 color 入键处） |
| `layout_text` 逐节点 `rasterize` + 每节点 `Rc::new(ShapedLine)` | `app/text_pass.rs:677-787`（:725-787） |
| `ShapedLine`/`PositionedGlyph`/`TextContent` 尺寸断言 | `text.rs:1244-1248` |
| 字形图集单页 / 4 相位 / ppem 1/64 / `HINTING` | `text/atlas.rs:18-21`；`text/raster.rs:8`；`render/shaders/contract.md:340-350` |
| 图集扩页失败 → 淘汰 1/8 → 重建 epoch | `text/atlas.rs:328-403` |
| taffy 7 个 trait 实现 | `layout/taffy_tree.rs:111-274`；稳定帧 0 重排 `:651-665` |
| 命中剪枝用 `subtree_bounds` | `layout/hit_test.rs:410,411-422,1001,1011`；`node/tree/layout.rs:386-524` |
| 删除时把 subtree bounds 并入父 damage | `node/tree/arena.rs:484`；测试 `node/tree/tests.rs:798` |
| `text_edit.rs`：四色 / caret 闪烁 / 15+ 处 `spec().disabled` | `text_edit.rs:439-446`；`:35`；`:1297,1315,1485,2213,2239,2563,2618,2716,2762,2839,3312,3373,3476,3826,4251` |
| 可编辑节点的 selection/caret 几何 | `node/tree/content.rs:285-372`；`app/text_pass.rs`（placeholder line） |
| `run_frame_hook` 每轮泵无条件执行 | `platform/windows/event_loop/pump.rs:646-652`；`crates/widget/src/frame.rs`；`crates/kytrix/src/shell/root.rs:159-205` |
| `poll_resources`（必须始终执行） | `app/resources.rs:22-38` |
| 生产唯一 `create_window` | `crates/kytrix/src/shell/root.rs:47` |
| 帧预算/pacing（同 refresh 周期第二次请求被推迟） | `window/frame_budget.rs:33-49`；`baseline.md:474-477` |
| 离屏同步提交（UI 等 fence） | `window/frame.rs:303-320` |
| `GpuTimer` 离屏采样被丢弃 | `render/windows/compositor.rs:381-404`；`render/windows/compositor/timings.rs:57-63` |
| a11y full run（O(N)） / 4 条隐藏规则 | `a11y/adapter.rs:264-288,493`；`a11y/tree.rs:95` |
| bench（21 个 criterion、`#[cfg(feature="test-support")]` 断言） | `crates/ui_core/benches/perf.rs:1-160,896-1069` |
| 组不透明度/Canvas 例外登记 | `crates/ui_core/design/custom-gui-engine-design.md:3411-3412`（R-22/R-23）、`:3621-3662`（E13） |

## B.2 外部一手（本文引用）

**Blink / cc / WebRender / HWUI**
- Blink `core/paint/README.md`（paint chunk / PrePaint / 三类 dirty bit）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/paint/README.md
- Blink `layout_object.h`（relayout boundary / 匿名盒 / 1:N）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/layout/layout_object.h
- Blink `layout_ng.md`（不可变 fragment / 纯函数约束）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/layout/layout_ng.md
- platform paint README（4 棵 property tree）：https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/platform/graphics/paint/README.md
- How cc Works（property tree 之后不再需要 layer 树）：https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md
- WebRender picture cache / spatial tree：https://github.com/servo/webrender/blob/main/webrender/src/picture.rs
- DAMAGE：`cc` damage / partial swap 相关见 `research-web.md` §2.7/§7 第 5 条

**Flutter / Qt / WPF / WinUI**
- Flutter architectural overview（三树/Element 持久）：https://docs.flutter.dev/resources/architectural-overview
- Inside Flutter（三树分离三条理由）：https://docs.flutter.dev/resources/inside-flutter
- `RenderOpacity` / `markNeedsCompositedLayerUpdate`：https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/proxy_box.dart 、 https://github.com/flutter/flutter/blob/master/packages/flutter/lib/src/rendering/object.dart
- `OpacityLayer`（不缓存自身 / children_can_accept_opacity）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/layers/opacity_layer.cc
- raster cache 阈值（3 次 / 每帧 3 个）：https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache.h 、 https://github.com/flutter/flutter/blob/master/engine/src/flutter/flow/raster_cache_util.h
- Impeller 概述（离线 shader / 平台可用性）：https://docs.flutter.dev/perf/impeller
- Qt Quick Scene Graph（二树 / 唯一同步点 / 动画驱动）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html
- Qt Quick Default Renderer（批处理 / batch root / mutability group / 16-bit 索引）：https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph-renderer.html
- `Item.opacity` 伪影与 `layer.enabled`：https://doc.qt.io/qt-6/qml-qtquick-item.html
- WPF 架构（retained / milcore / 双线程 / 依赖属性稀疏存储）：https://learn.microsoft.com/en-us/dotnet/desktop/wpf/advanced/wpf-architecture
- WPF `UIElement.Opacity` / `DrawingGroup` 算子顺序：https://learn.microsoft.com/en-us/dotnet/api/system.windows.uielement.opacity 、 https://learn.microsoft.com/en-us/dotnet/desktop/wpf/graphics-multimedia/wpf-graphics-rendering-overview
- WPF `BitmapCache`（缓存键 = 结构；父级 transform/α 不失效）：https://learn.microsoft.com/en-us/dotnet/api/system.windows.media.bitmapcache
- WinUI 独立动画白名单 / 依赖动画 opt-in / CacheMode 退化：https://learn.microsoft.com/en-us/windows/apps/develop/performance/optimize-animations-and-media
- WinUI/WPF 依赖属性的 `InheritanceContext`（继承传播的成熟形态）：https://learn.microsoft.com/en-us/dotnet/api/system.windows.dependencyobject

**GPU / 后端**
- DXGI `Present1`（脏矩形）：https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgiswapchain1-present1
- `FRAME_LATENCY_WAITABLE_OBJECT`：https://learn.microsoft.com/en-us/windows/win32/api/dxgi/ne-dxgi-dxgi_swap_chain_flag
- Impeller glyph atlas 顶点着色器（run 级 text_color）：https://dart.googlesource.com/external/github.com/flutter/engine/+/3768ca0c02da70886a584b0945246ebe938b6720/impeller/entity/shaders/glyph_atlas.vert
- GPUI 片元取数优化 PR #66807：https://github.com/zed-industries/zed/pull/66807
- wgpu 性能讨论（5–10% 固定开销）：https://github.com/gfx-rs/wgpu/discussions/2080
- taffy README（10k 布局基准 / 消费方）：https://github.com/DioxusLabs/taffy/blob/main/README.md
- Vulkan 规范/扩展注册表：https://registry.khronos.org/vulkan/
- Metal `MTLLoadAction` / `vkCmdClearAttachments` / `ClearRenderTargetView`（三端 clear 语义）：见 `research-gpu.md` §3（后端能力表）

**三个外部参考库（§2.6）**
- BUI：https://github.com/ppmpreetham/BUI 、[ARCHITECTURE.md](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md)、[benchmarks.mdx](https://github.com/ppmpreetham/bui/blob/1af5d5084d92e8ed30c637076bc964c3769386ca/website/src/content/docs/performance/benchmarks.mdx)
- Rune：https://github.com/anomalyco/rune 、[ARCHITECTURE.md](https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md)
- Winc：https://github.com/DEEIX-AI/Winc

## B.3 五份调研/基线报告的引用章节

| 报告 | 本文引用的章节 |
|---|---|
| `baseline.md` | §0.1/§2.1/§2.2/§3.2/§3.3/§4/§5/§6/§7.1/§7.2/§7.3/§9.1/§9.2 |
| `research-node-tree.md` | §0/§1.2/§1.3/§2.4/§3.2/§3.4/§3.6/§4.2/§4.3/§4.4/§5/§6.1/§6.2/§6.3/§8 |
| `research-declarative.md` | §0.1/§0.2/§0.3/§3.1/§3.2/§3.4/§3.5/§3.6/§4.3/§5.2/§5.3/§7.1–§7.7/§8 |
| `research-web.md` | §0.1/§0.2/§2.1–§2.13/§3.2–§3.5/§5.2–§5.7/§6/§7 |
| `research-gpu.md` | §0.1–§0.4/§2.3–§2.8/§4.3/§5.2–§5.4/§6.3/§6.4/§7.3/§8.2/§9.1/§11 |
| `research-new-libs.md` | §2（三库结构）/§5（benchmark 口径）/§6（许可）/§7（可借鉴项） |


---

# 附录 C：术语与缩写

| 术语 | 含义 |
|---|---|
| chunk | 一块带版本、代际、可复用的绘制数据（`Arc<[Primitive]>` + batch key + chain），替代现状的 `Lane` |
| RenderSlot | 按节点 slot 平行的渲染侧表（chain/chunk_head/bounds_local/subtree_chunks/own_chunks/flags/order_pos，48 B；**无 `version`**，唯一真源 = `Chunk.version`，见 §3.2.1） |
| Chain / 属性链 | 节点内容的渲染属性引用（transform/clip/effect/scroll 四个代际 id），interned |
| palette | paint 末尾在 UI 侧重建的「id → 绝对值」只读快照（Transform/Clip/Effect），随 `PaletteDelta`（**带 `base_epoch` + `buffer`**）发送；`EffectPalette` 只含 **`local` / `linear_up`** |
| `alpha_local` / `local(G)` | 组自身的 α = `clamp01(StylePatch.opacity × PopupFx.opacity)`，**永不存累乘值** |
| `linear_up(G)` | 从 `G.parent` 向上、到**第一个 `Layer` 组（不含）**为止的 `Linear` 组 `local` 连乘（无 Layer 则到 root 含）；**不含任何层组的 α** |
| `α_content(E)` / `α_composite(E)` | 发射期乘进图元颜色 / 合成 quad 的乘数：**`α_content = 1`（`Layer`）/ `local × linear_up`（`Linear`）**；`α_composite = local × linear_up`（§3.2.3，**单一真源**） |
| Channel / 通道 | 组的 α 施加通道：`Linear`（发射期乘颜色，无 target）或 `Layer`（离屏 + 合成 quad × α） |
| 组根 | **自身 α ≠ 1**（`StylePatch.opacity` 或 `PopupFx.opacity`）的节点，或显式 `set_cache_mode` 的节点 |
| 快路径组 | 走 `Linear` 通道的组（单 op，或全部 op 可逐图元 α 且声明非重叠） |
| 缓存组 | 显式声明为静态的子树，按「结构 epoch + 内容 epoch + 缩放桶 + DPR + clip hash + 格式」缓存位图（WPF `BitmapCache` 语义） |
| `NodeHot`/`NodeCold` | 热结构（**实测 84 B**，预算 88 B，稠密）/ 冷数据（**v3：一次 `Box`，负载 232–824 / 分配 248–840**，`ColdPayload` kind 并集 + 0/1 次 `NodeAux`） |
| `TextSlot` | 节点持有的文本槽：`Arc<ShapedLayout>` + `Arc<LayoutKey>` + run 头 + 显式样式 + `dpi_epoch` + 占位行 |
| ShapeKey/LayoutKey/GlyphDataKey | 三级文本缓存键（整形 / 宽度级布局 / 字形解析）；含 resolved 样式与 **atlas 世代**，**不含任何颜色** |
| atlas_epoch | App 级图集世代；换代 ⇒ `glyph_cache` 陈旧 + 文本 chunk 强制重发射（`text_nodes` 扇出） |
| `PaintCtx` | P1 阶段的祖先上下文快照（hidden/clip/opacity/scale），O(depth) 上溯；P3d 起由 chain 承担 |
| `subtree_chunks` | 子树 chunk 数（`RenderSlot`），order splice 的锚点来源 |
| `paint_scanned` / `paint_emitted` | 发射循环访问的 chunk 数 / 真正发射的 chunk 数；门禁 `scanned ≤2×dirty` |
| E1–E18 | §4.2.1 的引擎原语门禁场景 |
| G1–G8 | §4.2.2 的真实应用门禁场景（来自 `baseline.md` §9.2） |
| S1 / TTID / TTFD / S2 / S3 / S3b / S4 | UI 帧构建 ≤10 ms / 冷启动→首帧显示 ≤150 ms p95 / 冷启动→内容完整 ≤250 ms p95 / TTID 分段观测 / 输入延迟端到端（Q11=A）/ 输入帧提交成本（S3 的可达前提）/ 每轮泵（§4.2.2） |
| W1/W1b/W2/W2'/W2a/W3/W3'/W4 | 多窗口门禁：W1（4K+1440p 双窗）/ W1b（4 窗口 UI 合计，**尽力**）/ W2（建窗→首帧，两口径）/ W2'（P3d 后的**数据面**切片）/ W2a（P6a 的真实建窗 + `WindowResources`）/ W3（焦点跨窗 + DPI 隔离 + IME 组合态）/ W3'（P3d 后的焦点/滚动切片）/ W4（图集换代跨窗 + a11y 隔离） |
| INV-D1…D18 | 本文的数据不变量（§3.0.1） |
| INV-T1…T6 | 文本不变量（§3.4.2） |
| INV-A1…A7 | 组 α 通道与层空间不变量（§3.3.1 / §3.3.4） |
| INV-M1…M6 | 内存不变量（§3.1.7；**M1b 为 painted 10k、M6 为分配次数**） |
| INV-W1…W4 | 多窗口隔离不变量（§3.6.6） |
| INV-ALLOC-1…3 | 分配不变量（§3.2.7）：属性帧 0 次、内容帧 = 脏 chunk 数 + O(1) |
| Q1–Q17 | 所有者裁决项（§7：Q1–Q17 全部定案）；Q15–Q17 按设计默认值执行；N1/N2 为按默认值执行的决策点 |
| ⏳P0 | 必须由 P0 度量/标定阶段回填的常数（不得支撑绝对门禁，§0 规则 4） |

---

*本文档为设计产物；未修改任何生产代码、未提交 git。*
