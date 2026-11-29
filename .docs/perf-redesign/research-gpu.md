# 渲染侧调研：2D UI 的 GPU 架构与 Rust UI 栈选型（性能最优先重构）

| 项       | 内容                                                                                                                       |
|----------|----------------------------------------------------------------------------------------------------------------------------|
| 范围     | GPU 渲染架构（instanced quads / GPU-driven / compute / Graphite / Impeller）、批处理与状态、文本渲染、合成与缓存、Rust 选型 |
| 基线     | 工作树 `E:\kytrix\.agents\worktrees\dsh-44be97f5-6b93`（只读）；`crates/ui_core/src/render/**`、`text/**`、`paint/**`        |
| 日期     | 2026-11-29（外部资料截至当日；Impeller/Vello 状态见 §3.2.2–3.2.4）                                                        |
| 方法     | ①逐行读本仓渲染/文本代码取常量与契约；②官方文档 / 原始 PR / crate 文档；③算术推导（显式标注）                                |
| 证据等级 | 【代码】本仓源码事实；【官方】厂商或项目官方文档/源码；【二手】第三方转述（标"未核实"）；【算术】由代码常量推出的估算；【推断】工程判断 |
| 产出     | 决策矩阵 + 推荐（保留/替换/混合）+ 3 个最高收益改动 + 风险 + 度量门禁                                                       |
| 约束     | **未修改任何代码**；不编造基准数字；无来源的数字一律标为【算术】或【推断】                                                   |

> 与仓库既有决策的关系：`crates/ui_core/design/custom-gui-engine-technical-research.md` 已定案 **D7 = 三平台原生后端**。
> 本报告不重开该议题，只回答两个新问题：**（a）渲染架构本身是否选错；（b）"极致性能"该把预算花在哪。**
> 新事实（相对 2026-11-11 那份调研）：Vello 已重构为 `vello_cpu` / `vello_gpu` / `vello`（research）三套且成熟度排序明确；
> Impeller 自 Flutter 3.47 起在 Windows/Linux/macOS 全部默认；Chrome 的 Graphite 已在 Apple Silicon 上线；
> GPUI 在 2026-11 有一笔**与本引擎片元着色器同病**的性能 PR（§2.6）。

---

## 0. 结论（TL;DR）

### 0.1 推荐：**保留（混合式保留）——不替换渲染器，不引入 wgpu/Skia/Vello 作为主链路**

| 选项                                     | 结论     | 一句话理由                                                                                                                     |
|------------------------------------------|----------|--------------------------------------------------------------------------------------------------------------------------------|
| 保留自研三后端（D3D12/Metal/Vulkan）     | ✅ 保留  | 当前架构 = 业界生产形态（Impeller / Graphite / GPUI 同代思路）；瓶颈不在 API 层，而在**片元取数**与**文本图集结构**（§2.6 / §5.3） |
| 改用 wgpu 单后端                         | ❌ 不采用 | 换来的不是性能而是维护便利；代价是丢掉 DComp / `Present1` 脏矩形 / swapchain age，并增加 5–10% CPU 验证开销（§7.3）     |
| 改用 Skia（skia-safe / Graphite）        | ❌ 不采用 | 需要 Dawn + C++ 构建链；且**关闭了自有图元/PSO/Canvas 几何通道**，与本仓 `I2`/§5.9 契约冲突（§7.3）                              |
| 改用 Vello（sparse strips 或 compute）   | ❌ 不采用 | 官方自述 `vello_gpu` 仍不如 `vello_cpu` 成熟、字形缓存实验性、部分特性直接 panic；且我们**没有运行时任意路径**需求（§3.2.4）      |
| 混合（主链路保留 + 按需离屏矢量）        | ⚠️ 条件项 | 仅当"运行时 SVG/地图/任意路径"成为产品需求时，用 Vello CPU/GPU 离屏渲染成纹理再合成，不进主链路（§9.2）                          |

**推荐一句话**：渲染器不换；把"极致性能"的预算投向 **片元取数最小化**、**文本通道与字形图集重构**、以及**GPU 侧基线与门禁**（没有度量就没有"极致"，只有猜）。

### 0.2 三个最高收益改动（P0，按收益/风险排序）

| # | 改动                                                                                              | 主要收益                                                         | 证据                                                                                                     | 风险 |
|---|---------------------------------------------------------------------------------------------------|------------------------------------------------------------------|----------------------------------------------------------------------------------------------------------|------|
| 0 | **前置门禁：GPU 侧基线与回归护栏**（GPU 计时 + draw/instances/upload 字节 + 4K/5K 场景 + 像素回归） | 让 #1–#3 可验证；当前仓库**没有任何 GPU 侧基准**（只有 CPU criterion） | §2.8；`render/stats.rs`、三端 `timer.rs` 已有埋点，未入门禁                                                  | 低   |
| 1 | **片元取数最小化**：PS 不再逐像素读 128 B 实例结构体；clip 链从"逐像素结构体读"改为常量/run 级；简单路径走插值器 | 大覆盖 quad / 圆角 / 阴影 / 嵌套 clip 的片元带宽与 ALU 下降        | `shaders/quad.hlsl:44` 每像素读整实例 + `common.hlsl:134-161` 每像素最多 8×48 B clip 读；GPUI 2026-11 PR #66807 同款修复 | 低（像素等价可回归） |
| 2 | **文本通道重构**：字形 run 化（run 级颜色/clip + 紧凑 per-glyph 记录）+ 字形图集多 layer + subpixel/ppem 分级 | 文本密集界面（聊天/表格/CJK）的片元取数、实例写带宽、图集淘汰/重栅格下降 | `paint/instance.rs:54`（128 B/字形）、`text/atlas.rs`（单层 2048²、4 phase、LRU 1/8）、Impeller `glyph_atlas.vert`（run 级 `text_color`）| 中（触及 `I2` 契约 + 3 端 encoder + 像素回归） |
| 3 | **damage 重放的重复顶点工作收口**：per-rect 实例区间替代"每 pass 全量 op 重放"；并把三端"整帧 blit 频率"（macOS 新 drawable / Windows copy miss）量化后压降 | 多脏区帧的顶点放大（≤4×）与偶发整帧拷贝带宽下降                         | `render/compositor.rs:102`（`MAX_DRAW_PASSES=4`）、`paint/instance.rs:304`（`MAX_LANES_PER_OP=64`）、macOS `DrawableSyncs`（`compositor.rs:486-518`）；Windows `Present1` 脏矩形已具备（`swapchain.rs:155-177`） | 中（需先有 #0 的数据；改动面横跨三端） |

> 说明：#0 是 #1–#3 的**前置**；若只允许做三件事，做 #0 + #1 + #2。

### 0.3 最大风险

**在"没有 GPU 侧度量 + 像素回归覆盖很薄"的条件下改渲染层**：改完不知道快没快（仓库只有 CPU criterion，无 GPU 基准），
且视觉回归护栏只有 14 个 L3 用例 / 42 张 golden（`ui_core/README.md`）——片元/图集/子像素类改动最容易"看起来没变、像素变了"或反之。
三套手写 shader（D11）还会让同一个改动在三个后端出现语义漂移（本仓已把"三端语义漂移"列为 RK12 风险）。

### 0.4 明确不做（过度设计清单）

| 项                                             | 为什么不做                                                                                                 |
|------------------------------------------------|------------------------------------------------------------------------------------------------------------|
| `multi_draw_indirect` / GPU-driven 批次调度     | 当前 draw = pass 数 ×（实例 op + 几何块）：小窗口单帧个位数，大列表 ∝ ⌈lane 数/64⌉（§4.3）；UI 没有"百万 draw"问题 |
| Mesh shader / geometry shader                  | 2D UI 无收益；跨端可用性差                                                                                 |
| Compute 光栅化（Vello 式）                      | 本仓**没有运行时任意路径**：矢量走"装载期三角化 + 静态 VBO"（`GeometryDesc`），Canvas 只装引擎图元（§5.9）   |
| MSAA                                           | 已有解析式 AA（SDF + coverage）；MSAA 换 4× 带宽/内存，收益为负                                             |
| 真 bindless（D3D12 `ResourceDescriptorHeap` / Vulkan descriptor indexing / Metal argument buffer tier2） | 图集已是 texture array，页号即层号（`shaders/contract.md:254-277`），**不需要** bindless；只有"大图/视频直传纹理"才需要，见 §4.4 |
| 遮挡剔除（occlusion culling）                  | 已有 damage 剔除；UI 的遮挡关系动态且廉价，收益不抵复杂度                                                  |
| 深度预通道 / Hi-Z                              | 同上；2D UI 的 overdraw 用解析 AA + 少量排序即可                                                           |

---

## 1. 证据等级与未核实项

| 等级     | 含义                                                | 本报告中的用法                                   |
|----------|-----------------------------------------------------|--------------------------------------------------|
| 【代码】 | 本仓源码可复核的事实（附 `文件:行`）                | §2 全部常量与契约                                |
| 【官方】 | 项目/厂商官方文档、官方仓库源码、官方 crate 文档    | 架构能力、成熟度自述、API 能力                   |
| 【二手】 | 第三方文章/issue 转述，未回到一手                   | 仅作趋势，标注"未核实"                           |
| 【算术】 | 由本仓代码常量推出的估算（给定假设）                | 带宽、图集容量、draw call 上界                   |
| 【推断】 | 工程判断（无直接数据）                              | 影响排序、收益量级、风险评级                     |

**未核实清单（不在结论中当事实使用）**：Graphite 在 Chrome 的"约 15% 渲染提升"（来自 SkiaSharp issue 转述，非 Google 原文）；
Skia Graphite 在 `skia-safe` 中的绑定覆盖度；Makepad 渲染器细节；Linux present 拷贝路径的逐行行为（只确认了存在
`SwapchainCopy` 与 `present_hint: Option<DamageRects>` 结构）。

---

## 2. 现状事实基线（读代码得出）

### 2.1 数据契约与管线

| 事实                          | 值 / 语义                                                                                                             | 位置                                  |
|-------------------------------|------------------------------------------------------------------------------------------------------------------------|---------------------------------------|
| 单实例结构 `GpuPrimitive`     | **128 B**，16 B 对齐，8×`float4`（bounds / corner_radius / color0 / color1 / params0 / params1 / uv / clip_rect）        | `paint/instance.rs:54-80`             |
| 实例种类（`params1.z`）       | `QUAD=0`、`GLYPH=1`、`IMAGE=2`、`SHADOW=3`、`COLOR_GLYPH=8`                                                             | `paint/instance.rs:82-86`             |
| 顶点                            | 4 顶点 unit quad，`SV_VertexID`/`instance_id` 生成，每实例 1 个 `GpuPrimitive`                                          | `shaders/quad.hlsl:10-41`             |
| 剪裁                            | 每实例 `clip_chain` 索引 + 深度；链节点 48 B（rect / corner_radius / meta），`MAX_CLIP_DEPTH=8`、`MAX_CLIP_ITEMS=9`      | `paint/instance.rs:141-151,104`；`paint/scene.rs:7` |
| 片元                            | 按 `kind` 分支：图集采样 / 解析阴影（erf）/ SDF 圆角 + 渐变 + 边框；最后乘 `clip_mask`；`apply_gamma` 目前恒等          | `shaders/quad.hlsl:43-84`；`shaders/common.hlsl:164-166` |
| 图集绑定                        | 一个 uber-quad PSO 内固定 3 个 SRV：glyph `t2`(R8)、image `t3`(BGRA8 sRGB, `page_count` 层)、color-glyph `t4`(RGBA8 sRGB) | `shaders/contract.md:254-277`；`render/windows/pipeline.rs:317-320` |
| PSO 数量                        | 1×quad + 3×geometry（Ui / Image / Glyph）                                                                              | `render/windows/pipeline.rs:69-160`   |
| 几何通道                        | 装载期注册静态 VBO；按 **12288 索引（4096 三角形）/块** 逐块 `DrawIndexed`；per-draw uniform 带变换/颜色/clip            | `design/custom-gui-engine-design.md` §5.3/§11.4 |
| 图元种类（应用侧）              | 8 类：Quad / GlyphRun / Image / Path / Shadow / Clip / Geometry / Canvas；**Canvas 不能注册自有 pipeline**                | `design/...§5.1/§5.9`                 |
| 实例上传模型                    | 每 in-flight 帧（`MAX_FRAMES_IN_FLIGHT=3`）一份实例镜像 `InstanceMirror`：按 lane delta 准备，首帧/重建后整块写          | `render/frame.rs:521`；`render/compose.rs`（测试断言镜像字节 = lane 数×128） |

### 2.2 批处理机制：什么时候合批、什么时候破批（读代码）

`FrameOp` 只有两种：`Instances{start,len,bounds,scroll}` 与 `Geometry{...}`（`paint/instance.rs:168-182`）。
合批规则（`paint/instance.rs:1364-1412`）：

1. 相邻 lane 的**连续实例区间**合并成一个 `Instances` op，前提是 `lane 数 < MAX_LANES_PER_OP(=64)` 且 `scroll` 槽位相同；
2. 遇到 `Geometry` 立即 flush（几何必须按绘制序穿插）；
3. 纹理**不**是破批因素：图片页号编码在 `params1.y`（texture array 层号），字形/彩色字形恒 layer 0 ——
   因此"切图集"不产生额外 draw（`shaders/contract.md:254-277`，明确写"三端都不需要 bindless/descriptor indexing"）。

**结论（事实）**：本引擎的批处理模型已经等价于"一条 PSO + 一张 texture array + 每实例 kind/层号"，
这是 G1 架构能做到的最优形态；破批只剩 **几何穿插**、**scroll 槽位不同**、**lane 上限 64**、**damage pass 复制** 四种来源。

### 2.3 draw call 的真实上界（【算术】）

```
draws ≈ P × ( I + G )
P = damage pass 数 ≤ MAX_DRAW_PASSES = 4      // render/compositor.rs:102
I = ⌈(连续实例区间内的 lane 数) / 64⌉          // MAX_LANES_PER_OP = 64
G = Σ 每个 GeometryDraw 的 ⌈index_count / 12288⌉
```

代入典型值：全屏重绘、1 个滚动区、若干几何（图表 22,876 三角形 = 68,628 索引 → 6 块）：
`P=1 → draws ≈ 1 + 6 = 7`；4 个脏区：`P=4 → draws ≈ 4×(1+6) = 28`。
**即：设计目标"典型场景 ≤8"只在全帧重绘时成立；多脏区帧会线性放大到数十。**
【推断】这在 D3D12/Metal/Vulkan 上是微不足道的（每 draw 的 CPU 成本 ≈ 几次描述符/根参数设置），
但它同时意味着 **GPU 顶点阶段被重复执行 P 次**（每个 pass 都重跑全部实例），这是 §0.2 #3 的依据。

### 2.4 图集：三种、单层上限、页大小（【代码】）

| 图集        | 格式                | 层数                     | 页大小上限 | 备注                                       |
|-------------|---------------------|--------------------------|------------|--------------------------------------------|
| Glyph       | `R8_UNORM`          | **恒 1 层（layer 0）**   | 2048²      | 契约规定字形页恒 0                         |
| Image       | `BGRA8_UNORM_SRGB`  | `1..=MAX_IMAGE_PAGES=4`  | 2048²      | 层号 = 页号；tile 最大 2046²（`resources/image.rs:12`） |
| ColorGlyph  | `RGBA8_UNORM_SRGB`  | **恒 1 层**              | 2048²      | COLR/sbix/CBDT 彩色字形                    |

- 页尺寸按 `512 → 1024 → 2048` 三档增长（`render/atlas.rs:8-17`）；
- 每次分配 padding = **+2 px（四周各 1 px）**（`render/atlas.rs:196-205`）；
- 图片最多 4 页 ⇒ 常驻大图 ≤ 4 张 2046²（约 64 MiB BGRA）；
- **没有"非图集直传纹理"通道**：任何图片都必须进图集（超限则缩放/淘汰）。

### 2.5 文本：光栅与缓存（【代码】）

| 项         | 事实                                                                                                  | 位置 |
|------------|-------------------------------------------------------------------------------------------------------|------|
| 光栅器     | `swash`：`Source::ColorOutline/ColorBitmap/Outline`，无 hinting（`HINTING=false`），支持 embolden/variation | `text/raster.rs:308-330` |
| 子像素     | `SUBPIXEL_PHASES = 4`（1/4 像素相位），缓存 key 含相位                                                  | `text/raster.rs`（常量）  |
| ppem 量化  | `PPEM_KEY_QUANTIZATION = 64`（1/64 px）                                                                | `text/atlas.rs:18-21`     |
| 缓存 key   | (font epoch, glyph id, ppem, subpixel_x, variation hash)                                               | `text/atlas.rs:217-223`   |
| 淘汰       | 图集满 → 尝试扩页 → 失败则按 `last_used_pass` 升序**每批淘汰 1/8**；每淘汰重建 epoch                    | `text/atlas.rs:328-403`   |
| 硬失败     | 连续 3 个 pass 软失败 → `EngineError::AtlasExhausted`（不是可降级路径）                                 | `text/atlas.rs:58,170-197`|
| 统计       | hits / misses / rasters / evictions / rebuilds（`GlyphAtlasStats`）                                     | `text/atlas.rs:53`        |

### 2.6 片元成本：本报告最关键的发现（【代码】）

```hlsl
// quad.hlsl:44 —— 每个像素都从 StructuredBuffer 读整个 128 B 实例
GpuPrimitive p = instances[input.instance];
...
// quad.hlsl:82 → common.hlsl:134-161 —— 每个像素再沿 clip 链读，最多 8 × 48 B
color *= clip_mask(world_px, (uint)p.params1.x, (uint)p.params1.w);
```

- **每像素结构体读**：128 B/像素（实例） + 最多 8×48 B/像素（clip 链）= **最坏约 512 B/像素**（仅 PS；VS 每 4 顶点读 1 次实例，可忽略）；
  一个 4K 全覆盖 panel = 8.3 M 像素 × 128 B ≈ **1.06 GB** 的显存/缓存读（未命中时）【算术】。
- 阴影路径：`analytic_shadow` = 3 次 `shadow_cdf`（含 `exp`）+ 1 次圆角 SDF + `lerp`，约 60–80 ALU/像素【算术】；
  3σ padding 使阴影 quad 面积远大于卡片本体（`SHADOW_PAD_SIGMAS = 3.0`）。
- 圆角 clip：每个圆角 clip 项 = 1 次 `sd_rounded_rect` + 1 次 `aa_coverage`（含 `ddx/ddy`）≈ 20–30 ALU/像素/层。

> **横向印证**：Zed 的 GPUI 在 2026-11 合并 PR `gpui: Reduce redundant work in pixel shaders`（#66807），
> 自述"我们的实例类型相当大，而每个像素着色器都会取整个实例……改为通过插值器传递实例数据；这对存储缓冲读吞吐低的设备
> （如 Snapdragon 8cx Gen…）帮助明显"。这正是本引擎 `quad.hlsl:44` 的现状——**同一代架构、同一个待办**。

### 2.7 合成与呈现（三端差异，【代码】+【官方】）

| 平台 | 窗口合成                        | 呈现路径                                                                 | 脏区能力                                        |
|------|---------------------------------|--------------------------------------------------------------------------|-------------------------------------------------|
| Win  | DirectComposition 组合交换链     | `persist` → 按 damage 逐 scissor 重绘 → 按 damage extent 拷回 back buffer → **`Present1` 带 `pDirtyRects`**（`swapchain.rs:155-177`、`record.rs:107`） | 全帧 `CopyExtent::Full`；增量帧按 damage（`record.rs:449-514`） |
| macOS| `CAMetalLayer`                  | `persist` → 逐 damage scissor 重绘 → `DrawableSyncs` 按 **drawableID** 追踪内容年龄，只 blit 变化区域 | 新 drawable/尺寸变化才 `DrawableCopy::Full`；否则 `Rects`（`compositor.rs:486-518`） |
| Linux| Wayland + Vulkan swapchain      | `persist` → damage scissor 重绘 → `SwapchainCopy` 逐 swapchain image 同步，`present_hint: Option<DamageRects>` | 存在逐 image 的拷贝同步（未逐行核实增量策略）     |

**要点**：三端都**不依赖 swapchain 保留内容**（这是对的：Vulkan/Metal/D3D12 的 swapchain 内容语义都不可靠），
代价是每窗口一张 `persist`（4K = 33.2 MB，5K = 59.0 MB【算术】）。
**没有 layer/离屏渲染目标概念**（组不透明度是逐图元乘法，Canvas 内容不受组不透明度影响，见 `R-22`），
也就是说现阶段"layer 复用"是**不存在的成本**——这是好事；但一旦加入毛玻璃/背景模糊/滤镜，就必须引入 layer target 与 damage 交互。

### 2.8 现有度量与缺口

| 已有                                                                   | 缺口                                                                    |
|------------------------------------------------------------------------|-------------------------------------------------------------------------|
| `RenderStats{draw_calls, instances, geometry_uploaded_bytes}`（`render/stats.rs`） | 只到"计数"，无 GPU 时间、无像素覆盖率、无带宽                            |
| 三端 `timer.rs`（GPU timestamp）+ Debug HUD（FPS/帧时间/CPU/GPU/Draw/Upload/Present） | 未进入 CI/基准；无场景化（4K/5K、CJK 长文、滚动、多脏区）                |
| `GlyphAtlasStats`（hits/misses/rasters/evictions/rebuilds）              | 同上；未作为回归指标                                                    |
| criterion bench（`benches/perf.rs`，约 21 个 `bench_function`） | **全部 CPU 侧**（帧构建/布局/整形/绘制记录），**零 GPU 基准**            |
| L3 像素 golden（Windows WARP / Linux lavapipe / macOS Metal）           | 仅 14 case / 42 张（`ui_core/README.md`）——片元级改动覆盖太薄            |

---

## 3. 2D UI GPU 架构谱系与对比

### 3.1 四类架构（本报告的分类）

| 类别 | 代表                                             | 核心机制                                                                 | 成熟度（2026-11） |
|------|--------------------------------------------------|--------------------------------------------------------------------------|-------------------|
| **G1** 实例化 quad + 图集 + 解析 AA | **本引擎**、GPUI（均为实例化 uber-quad）；egui / femtovg 是同族变体（tessellate 成顶点批次或 nanovg 式） | 所有图元进一条 uber-quad/uber-shader；实例缓冲 + 单 PSO；图集采样；SDF/解析 AA | 生产可用，Rust 生态多个独立实现 |
| **G1′** 延迟录制 + 批次排序（工业强化版 G1） | **Skia Graphite**、**Flutter Impeller** | 录制 → 重排/合并 → 批次；PSO 预编译；图集 + 裁剪栈；部分路径三角化 | 生产可用（Graphite 已上 Chrome/Apple Silicon；Impeller 桌面全默认） |
| **G2** 稀疏条带（CPU 预处理 + GPU 光栅/合成） | **Vello GPU / vello_gpu（原 Hybrid）** | CPU 切 tile / 生成 sparse strips → GPU 光栅化条带并合成；不需要 compute | beta 级（官方自述"略逊于 vello_cpu 成熟度"，字形缓存实验性） |
| **G3** GPU compute 光栅化 | **Vello（`research/` 下的 compute 渲染器）**、Pathfinder（历史） | 并行前缀和 + compute 完成路径光栅化 | 实验（官方 README 明示 experimental） |

### 3.2 逐个事实卡

#### 3.2.1 本引擎（G1）

- 见 §2：单 PSO uber-quad + 静态几何通道 + 3 张图集 + damage/persist/partial present。
- **定位**：与 GPUI 同代同形；比 Impeller/Graphite 少的是"离线 shader 编译 + PSO 预热 + 显式缓存"这套工程化外壳【推断】。

#### 3.2.2 Flutter Impeller（G1′，最值得对照的工业实现）

- 目标（官方）："所有 shader 编译与反射在构建期离线完成；所有 PSO 预先建立；缓存显式且由引擎控制"；
  "可移植：不绑定特定客户端渲染 API；shader 写一次、按需转换"；"有效利用现代图形 API（但不依赖）"。
  <https://docs.flutter.dev/perf/impeller>
- 架构（官方 README）：shader 统一写 **GLSL 4.60 → SPIRV → 各后端高级着色语言**（Metal/Vulkan SPIRV/GLSL ES），
  `impellerc` 离线编译并生成 C++ 绑定（运行时零反射）；`//impeller/entity` 是 2D 渲染框架所在，
  **render-pass 优化与 pass 重写**也在其中（可折叠/消除 pass）；`//impeller/typographer` 负责字形与图集（后端实现）。
  <https://github.com/flutter/flutter/blob/main/engine/src/flutter/impeller/README.md>
- 可用性（官方）：**自 Flutter 3.47 起 Windows/Linux/macOS 默认 Impeller**；iOS 唯一引擎；Web 仍是 Skia。
  <https://docs.flutter.dev/perf/impeller>
- 对本项目的含义【推断】：Impeller 证明了"每平台原生后端 + 一套 shader 源码离线转换"是可维护的；
  我们缺的是"单源 shader"，不是"单后端"。

#### 3.2.3 Skia Graphite（G1′）

- 官方博客（Chromium，2025-07）：Ganesh 在适配现代 API 后仍受历史技术债拖累，"难以充分利用现代 API 的多线程与 GPU compute"；
  Graphite 在 Chrome 中选择 **Dawn（Chrome 的 WebGPU 实现）作为 Metal/Vulkan/D3D 之上的抽象层**，以复用 Dawn 已充分测试的原生后端。
  <https://blog.chromium.org/2025/07/>
- 官方博客（Google，2025-07-07）：Graphite 在 **Apple Silicon Mac 上的 Chrome** 上线，"帮助 Chrome 在 Motionmark 1.3 上取得成绩"。
  <https://blog.google/chromium/introducing-skia-graphite-chromes/>
- 机制（Skia 源码头文件）：`Recorder`/`Recording`/`Device` 的**延迟录制**模型；`GraphiteTypes.h` 描述 Recording、
  target surface、deferred canvas 等；不同渲染方法只适用于特定 draw 类型（即按 draw 类型分派/合批）。
  <https://skia.googlesource.com/skia/+/2e551697dc56/include/gpu/graphite/GraphiteTypes.h>
- 【二手，未核实】"Chrome 在 Apple Silicon 上渲染性能提升约 15%"：<https://github.com/mono/SkiaSharp/issues/3962>
- 对本项目的含义：Graphite 的"延迟录制 + 排序合批"是**我们已有**的（`Scene`→lane→`FrameOp`→delta）；差别在它把
  "合批"做成通用优化器，我们做成确定性的 lane 合并【推断】。

#### 3.2.4 Vello（G2/G3）

- 2026 官方 README：Vello 有**三套**渲染器——`vello_cpu`（最成熟、SIMD+多线程）、
  `vello_gpu`（CPU 预处理路径 + GPU 光栅/合成，支持 wgpu 与 WebGL2，**不需要 compute shader**）、
  `vello`（compute 中心，位于 `research/`，**experimental**）。三者共享 Sparse Strips 架构（`vello_common`）。
  <https://github.com/linebender/vello/blob/main/README.md>
- `vello_gpu`（旧名 `vello_hybrid`，docs.rs 仍以旧名可访问）官方自述："**没有** Vello Classic 在动态/矢量密集负载上的原生性能"，"我们仍认为它比纯 CPU 的
  Vello CPU **略不成熟**"；已知限制：mask layer、复杂滤镜图、部分非隔离混合会 **panic**；`Resources` 生命周期 API 待改进；
  **字形缓存仍实验性**；wgpu 后端"尚未完全优化"；部分失败直接 panic。
  <https://docs.rs/vello_hybrid/latest/vello_hybrid/>
- `vello`（compute）官方 crate 文档：compute 中心、需要支持 compute 的 GPU、以 wgpu 为后端、重导出 wgpu。
  <https://docs.rs/vello/latest/vello/>
- `vello_cpu` 官方自述：CPU-only 最成熟，SIMD 优化，但复杂滤镜图会 panic、多线程下连简单滤镜都不支持、字形缓存实验性。
  <https://docs.rs/vello_cpu/latest/vello_cpu/>
- **对本项目的含义（关键）**：Vello 的全部卖点是"**任意路径**的高效光栅化"。本仓的矢量能力是
  "装载期三角化 + 静态 VBO + per-draw 变换"（`GeometryDesc`/`GeometryId`，§5.3/§5.5），
  应用**没有**运行时任意路径入口（Canvas 只装 8 类引擎图元，§5.9）。⇒ Vello 的核心优势在我们的负载上**用不到**；
  引入它只会得到"多一个 wgpu 运行时 + 多一套 API + 实验性风险"。

#### 3.2.5 其它 Rust 栈（详见 §7）

egui（立即模式 + tessellate 成三角形 + 纹理图集，按纹理/裁剪分批，`crates/epaint/src/tessellator.rs`）、
Slint（femtovg/Skia/软件三种渲染器，`docs.slint.dev`）、Makepad（自有 DSL + 自有 renderer，无 wgpu【二手】）、
GPUI（Win D3D11 / macOS Metal / Linux 由 blade 转向 wgpu，实例化 quad；2026-11 修 PS 取数）。

### 3.3 架构对比矩阵（对本项目负载而言）

| 维度                          | G1（本引擎）        | G1′（Impeller/Graphite） | G2（vello_gpu）        | G3（vello compute）  |
|-------------------------------|---------------------|--------------------------|------------------------|----------------------|
| 典型 draw/帧（UI 负载）        | 个位数～数十（§2.3）| 同量级                   | 条带批次（更多）        | 多 pass compute       |
| CPU 录制开销                   | 低（确定性 lane）   | 低-中（排序/优化器）     | 中（CPU 切 tile）       | 中-高                |
| GPU 带宽/overdraw              | 取决于片元（§2.6）  | 同等，但有 pass 折叠      | 条带稀疏化更好          | 最优（理论）          |
| 任意路径                       | ❌（装载期三角化）   | 部分（tessellation）      | ✅                      | ✅                    |
| 文本能力                       | 自建（§2.5）        | 内建 typographer/图集     | 共享 glifo（实验性）    | 同 G2                |
| 三端可移植性                   | 3 套原生后端         | 3 套原生 + 单源 shader    | wgpu（3 端）+ WebGL2    | wgpu + compute 必需  |
| 成熟度                         | 已上线（自研）       | 生产（Flutter/Chrome）    | beta                   | 实验                 |
| 与本仓契约（`I2`/§5.9）兼容    | ✅                   | ❌（要重写渲染层）        | ❌                      | ❌                    |
| 替换成本                       | 0                   | 极高                     | 高                      | 高                   |

> 注：这四类架构在公开资料里**没有可比的统一基准数字**（场景、分辨率、硬件、是否含文本都不同），
> 因此本表只做**机制级**对比；唯一带数字的外部证据是 wgpu 的验证开销口径（§7.1）与 Graphite 的二手 15%（§3.2.3，未核实）。
> 任何"架构 X 快 N 倍"的断言在本报告都视为不可信。

### 3.4 对本项目的判断

1. **架构没选错**：G1 + 延迟 lane/合成 + damage 是 2026 年桌面 2D UI 的主流生产形态（Impeller、Graphite、GPUI 同代）。
2. **差在"工程化外壳"**：单源 shader（离线编译 + 反射 + PSO 预热）、显式缓存策略、GPU 侧度量。这不是"换渲染器"能解决的，
   是"补工程"。
3. **Vello/Skia 的优势区间（任意路径、富滤镜）目前不在产品需求内**；一旦进入（地图/矢量编辑器/实时滤镜），
   再按 §9.2 的"离屏混合"方式引入，而不是重写主链路。

---

## 4. 批处理与状态：draw call 能否压到个位数

### 4.1 已经达成的（【代码】）

| 手段                          | 状态                                                                                   |
|-------------------------------|----------------------------------------------------------------------------------------|
| 单 PSO uber-shader            | ✅（quad 一条；geometry 三条按纹理种类分）                                              |
| texture array 代替纹理切换     | ✅（图片页 = 层号；字形/彩色字形恒 layer 0）→ **无 bindless 需求**                       |
| 图集代替多纹理                 | ✅（glyph/image/color-glyph 三张，固定 3 个 SRV）                                       |
| 每实例 clip（无额外 draw）     | ✅（`clip_mask` 在片元求值；rect clip + 圆角 clip）                                     |
| 静态几何 VBO + 块级 draw       | ✅（12288 索引/块）                                                                     |
| damage 剔除                    | ✅（未变化区域不产生图元；per-rect scissor）                                            |
| lane → op 合并                 | ✅（连续实例区间跨 lane 合并，≤64 lane/op）                                             |

### 4.2 破批因素（按实际影响排序）

| 因素                       | 影响                                                       | 现有缓解                                   |
|----------------------------|------------------------------------------------------------|--------------------------------------------|
| damage pass（≤4）           | draw 数 ×P；**顶点工作 ×P**                                | `MAX_DRAW_PASSES=4` 合并 + band 合并        |
| 几何与 quad 穿插            | 每穿插一次 +1 draw；图表/地图类界面显著                     | 无（几何必须保持绘制序）                    |
| lane 上限 64                | 每 64 lane +1 instance op（大列表滚动）                     | 上限即"防止单 op 过大"的设计选择            |
| scroll 槽位不同             | 不同滚动容器之间不能合批                                    | 按 scroll 分组（`OpGroup.scroll`）          |
| 4 页图片图集上限            | 大图/视频无法常驻 → 淘汰/缩放（**不是 draw 数问题，是能力问题**） | 无（§4.4）                                  |

### 4.3 "压到个位数"的可行上界

- 全帧重绘、无几何：`draws = ⌈lanes/64⌉`（1000 lane 的界面 = 16 draws；**不是个位数**）。
  ⇒ 设计文档的"典型场景 ≤8"应理解为"**节点数不多且几何少**的典型窗口"；大列表滚动时 lane 数决定上界。
- 【推断】若要让大列表也进个位数，正确方向不是"减少 draw"，而是**把 lane 上限与实例区间解耦**：
  op 合并只受"实例数组连续性"约束，`MAX_LANES_PER_OP` 可提升到数百（代价是单 op 的 damage 包围盒变大 → 更容易触发整帧）。
  这是"damage 粒度 ↔ draw 数"的权衡，不是纯优化。

**可执行手段（按现状收益排序）**：

1. 保持 texture array + 每实例 kind/层号（已做，别退回"按纹理切批"）；
2. 合并"同变换的相邻几何块"为一次 `DrawIndexed`（设计文档已列为远期方向：`§5.5` 每帧几何 op = `Σ⌈indices/12288⌉`）；
3. 提高 `MAX_LANES_PER_OP` 或改为"按实例连续性合批"，把大列表的 draw 数从 ∝lane 数 降为 ∝几何穿插数；
4. 减少 damage pass 数（统一 band 合并策略，已做 `coalesce`），或在 pass 之间复用顶点工作（§0.2 #3）。

### 4.4 bindless / descriptor indexing：需要吗？

| 场景                         | 现在是否可行                          | 是否需要 bindless |
|------------------------------|---------------------------------------|-------------------|
| 图标/图片/emoji（≤4 页图集）  | ✅ 可行（texture array 层号）          | ❌ 不需要          |
| **大图查看器 / 视频帧 / 实时纹理** | ❌ 图集上限 4×2046²，且每帧要整页上传 | ✅ 需要"直传纹理 + 每实例纹理索引" |
| 多窗口（每窗口一套图集）      | ✅（SRV 堆 2048 描述符，按窗口分段）    | ❌ 不需要          |

- 三端能力（【官方】）：D3D12 有 SM 6.6 的 `ResourceDescriptorHeap`/`SamplerDescriptorHeap`（无需根签名描述符表映射）；
  Vulkan 有 `VK_EXT_descriptor_indexing` 的 runtime descriptor array；Metal 有 argument buffer（Apple 明确其 CPU 开销低于逐个绑定资源）。
  <https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html>
  <https://developer.apple.com/documentation/metal/improving-cpu-performance-by-using-argument-buffers>
  （Vulkan 扩展页见 §12；本报告未逐条抓取规范文本）
- **结论**：绑定模型现在**不是**瓶颈；只有在"必须支持视频/大图/每帧外部纹理"时才需要一条**独立的直传纹理通道**
  （新增一个 kind + 第二个 descriptor table，允许该图元单独 draw）。这属于**能力扩展**，不是性能优化；
  在做之前不要上 bindless。

### 4.5 indirect / GPU-driven：判定为过度设计

- 事实：wgpu 30 有 `multi_draw_indirect*`、`TEXTURE_BINDING_ARRAY`、`PARTIALLY_BOUND_BINDING_ARRAY` 等（本仓既有调研
  `design/custom-gui-engine-technical-research.md` §3.2 已从本地源码核对）。
- 【推断】GPU-driven 的收益前提是"CPU 端 draw 提交成为瓶颈"（数千 draw）。本引擎典型 ≤ 数十 draw，
  且 CPU 侧瓶颈在帧构建/布局/绘制记录（criterion 已覆盖），不在提交。投入 indirect 只会增加
  "三端 indirect 参数布局 + 间接缓冲生命周期 + 调试困难"三项成本，收益接近 0。

### 4.6 PSO / 状态切换

- 事实：PSO = 1 quad + 3 geometry；状态切换只发生在 quad↔geometry 之间（几何穿插时）。draw 数在数十量级，
  单次 PSO 切换的 CPU 成本（D3D12 `SetPipelineState` + 根签名）远小于帧构建成本。
- 【推断】把 geometry 的 3 个 PSO 合一的收益是"少 2 个 PSO 对象 + 少 2 条分支"，可忽略；
  **不列为优化项**。真正值得做的是"单源 shader"（Impeller 式离线编译），那是可维护性而非性能。

---

## 5. 文本渲染

### 5.1 三条路线的取舍（含来源）

| 路线                    | 质量                             | 成本/风险                                                        | 适用                              |
|-------------------------|----------------------------------|-------------------------------------------------------------------|-----------------------------------|
| CPU 光栅 → 覆盖率图集    | 最好（含 hinting/子像素可能性）   | 图集容量、缓存淘汰、CPU 光栅；缩放时重栅格                        | **UI 正文（本引擎现状，Impeller/Skia 同路线）** |
| SDF（单通道距离场）      | 中（尖角/细节失真，小字号糊）     | 生成贵、需要特殊工具；放大可用                                    | 大字号标题/图标/3D 场景           |
| MSDF（多通道距离场）     | 好（保尖角），仍非逐像素正确       | 生成更贵、需要 `msdfgen` 类工具；小字号仍需位图回退               | 大字号/可缩放 UI/logo             |

- 经典依据：Valve 的 alpha-tested magnification（SDF 文本的源头工作）
  <https://steamcdn-a.akamaihd.net/apps/valve/2007/SIGGRAPH2007_AlphaTestedMagnification.pdf>；
  MSDF 生成器 <https://github.com/Chlumsky/msdfgen>。
- **本引擎的结论（【推断】）**：UI 正文必须走 CPU 光栅图集；SDF/MSDF 只在"超大字号/可任意缩放"内容上有价值，
  且会引入第二套文本光栅管线（生成器 + 图集 + 不同的 AA 语义）。**首版重构不引入**。

### 5.2 Impeller / Chrome 的取舍（【官方】）

- Impeller 的 typographer 子系统：**Impeller 不做文本布局/整形，只渲染已整形的 glyph run**；
  字形由 `impeller/typographer/backend` 用平台库光栅进 **texture atlas**，再用 `lazy_glyph_atlas` 惰性管理。
  <https://github.com/flutter/flutter/blob/main/engine/src/flutter/impeller/README.md>
- 其 glyph atlas 顶点着色器（源码）把 **`text_color` 放在 FrameInfo 常量/帧 uniform 里**，逐顶点只传
  `atlas_glyph_bounds / glyph_bounds / unit_position / glyph_position`：
  <https://dart.googlesource.com/external/github.com/flutter/engine/+/3768ca0c02da70886a584b0945246ebe938b6720/impeller/entity/shaders/glyph_atlas.vert>
  ⇒ **文本是"run 级颜色 + 紧凑逐字形几何"，不是"每字形一个 128 B 实例"**。
- 子像素定位：Impeller 提供 `subpixel X / Y / All / None` 多种定位模式，并按平台对齐 Skia 的位置取整行为
  （引擎提交摘录：`[Impeller] ... add subpixel X/Y/All/None positioning`、`Fixed translated text's subpixel alignment`）。
  <https://chromium.journaldev.googlesource.com/external/github.com/flutter/flutter/+log/68e785e8683f1553db8d530d5dd627902900d67b/engine/src/flutter/impeller/typographer/lazy_glyph_atlas.h>
  【二手镜像，但为 Flutter engine 提交日志】
- 【推断】Chrome/Skia 侧同理：正文用字形缓存 + 子像素定位，大字号/特殊效果才换方案。**没有主流实现用 SDF 做正文**。

### 5.3 本引擎文本侧的瓶颈（【算术】）

常量：单层 2048² R8 = 4,194,304 texel；tile padding +2；16 px CJK 字形 bbox 约 16×16 → padded 18×18 = 324 texel。

| 场景                            | 需要的 tile 数                          | 结论 |
|---------------------------------|-----------------------------------------|------|
| 16 px、单相位、GB2312 6,763 字  | 6,763×324 ≈ 2.19 M texel                | 单层够（52%） |
| 16 px、**4 相位**、6,763 字      | 8.77 M texel ≈ **2.1 页**               | **单层必然淘汰/重建** |
| 16 px + 14 px 两档、4 相位       | ≈ 3.7 页（14 px 用 16²=256）            | 淘汰抖动 |
| 彩色 emoji 64 px（66²≈4,356）   | 单层仅 ≈ 962 个                          | 大表情包/贴纸场景会抖动 |

> 即：**4 个子像素相位把 CJK 正文的有效容量压到约 3.2k 个 glyph/ppem**（4.19M / 324 / 4 ≈ 3,236）。
> 一旦超过，就走"扩页→不行→按 last_used_pass 每批淘汰 1/8→重建"的路径（`text/atlas.rs:328-403`），
> 每次淘汰会 `eviction_epoch++` 并让相关图元重编码；连续 3 个 pass 仍失败则 `AtlasExhausted`（硬错误）。
> 淘汰本身会触发**重新光栅化 + 重新上传**，这是 CJK 长文滚动 + 多字号 + emoji 场景的可预见抖动源【推断】。

### 5.4 建议（并入 §0.2 #2）

1. **字形图集多 layer**：`AtlasTile.page` 字段已经存在，契约只把它固定为 0（"字形 tile 恒 layer 0"，`shaders/contract.md:340-350`）。
   把字形页也做成"页表"（每页 2048²，成长到 2–8 层），shader 的 glyph 分支改成
   `glyph_atlas.Sample(s, float3(uv, page))`（一行改动），淘汰作用域变成"页"而非"整张图集"。
2. **subpixel 策略分级**：按 ppem 分档——正文小字号（如 ≤ 某阈值）保留 4 相位，CJK/大字号降到 1–2 相位；
   或采用 Impeller 的 `subpixel X/Y/All/None` 思路，把"Y 相位"与"X 相位"分开（文本行高方向通常不需要相位）。
3. **ppem 量化策略**：现在是 1/64 px 精度（`PPEM_KEY_QUANTIZATION=64`），高 DPI 下同一逻辑字号可能裂成多个 key；
   建议按"物理 px 的 1/4 或 1/8"量化，与 subpixel 相位网格对齐。
4. **把 `GlyphAtlasStats` 变成门禁**：hits/misses/rasters/evictions/rebuilds 与 atlas 上传字节进基准场景
   （CJK 长文 + 3 字号 + emoji 混排），阈值化。
5. **字形 run 化**（与 #2 同批）：run 级 color/clip 走常量/op 级 uniform，逐字形只留 `(x, y, u0,v0,u1,v1)`
   ≈ 16–24 B（vs 现在 128 B/字形），实例数从 glyph 数降为 run 数。收益：
   ①实例缓冲写带宽与 CPU 编码下降 5–8×（5,000 字形：640 KB → ~100 KB/帧【算术】）；
   ②片元不再逐像素读 128 B 实例（只读 run 常量 + 图集）——与 #1 协同。

---

## 6. 合成与缓存

### 6.1 layer / target 复用

- 现状（【代码】/设计）：**没有 layer**。组不透明度是逐图元 alpha；`Canvas` 内容不受组不透明度影响（`R-22`）；
  `Shadow` 是解析式而非模糊纹理；没有背景模糊/滤镜/混合模式。
- 含义：**现在没有 layer 开销，也没有 layer 能力**。若产品需要"毛玻璃/背景模糊/整组淡出（含 Canvas）"，
  必须新增 layer target 体系：分配策略（池化）、与 damage 的交互（layer 内 damage → 父 target 的 damage 扩散）、
  三端 target 复用（D3D12 heap / Metal texture / Vulkan image + layout）。
- 【推断】这是"未来成本"，不是当前性能项；**不要在首版重构里做**（无需求），但要在架构上留一个明确的
  "layer 需要时再引入"的判定点（避免把 layer 假设写死进 damage 模型）。

### 6.2 damage / tile / occlusion

- 现状：damage 矩形 ≤16（`MAX_DAMAGE_RECTS=16`），合并为 ≤4 个 draw pass；band 合并；
  区间/包围盒由实例的 `bounds ∩ clip_rect` 推出（`paint/instance.rs:223-259`）。
- **没有 tile 划分，没有 occlusion culling**。
- 【推断】UI 场景下 tile 化的收益主要来自"避免 P 次全量重放顶点"（§2.3）与"更精确的剔除"；
  收益是否值得 tile 的复杂度，**必须先用 §0.2 #0 度量**：如果 GPU 时间主要花在片元（大概率），tile 化收益很小。

### 6.3 partial present：三端能力与现状

| 平台 | 系统能力                                                                 | 本引擎现状 |
|------|--------------------------------------------------------------------------|------------|
| Win  | `IDXGISwapChain1::Present1` 支持脏矩形与滚动矩形；运行时/DWM 可据此优化（官方文档明确"应用必须把修改限制在脏区内并完整修改脏区"）<https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgiswapchain1-present1> | ✅ **已验证**：`present1(damage, sync)` 把 damage 填进 `DXGI_PRESENT_PARAMETERS.pDirtyRects`（`render/windows/swapchain.rs:155-177`），并走 DirectComposition 视觉提交 |
| mac  | `CAMetalLayer` **没有**脏矩形/局部 present；drawable 是整张                             | 用 `persist` + 逐 drawable 内容年龄（`DrawableSyncs`），只 blit 变化区域——**已是最优近似** |
| Linux| Vulkan 有 `VK_KHR_incremental_present`（`VkPresentRegionKHR`）等增量 present 扩展       | `SwapchainCopy` 逐 image 同步（未逐行核实是否传 present region） |

【推断】macOS 的"逐 drawable 内容年龄"设计是对的；Win/Linux 的收益上限在于"能否把脏区传到合成器"。
在 3 缓冲/多窗口下，最差情况（新 drawable）仍是整帧 blit，属于**低频事件**。

### 6.4 带宽算术（【算术】，给后续度量设预期）

| 项                                   | 计算                                   | 值 |
|--------------------------------------|----------------------------------------|----|
| 4K 表面 RGBA8                         | 3840×2160×4                            | 33.2 MB |
| 5K 表面 RGBA8                         | 5120×2880×4                            | 59.0 MB |
| 整帧 blit（读+写，60 Hz）             | 2×33.2 MB×60 / 2×59 MB×60              | 4.0 / 7.1 GB/s |
| 10k 实例上传/帧                       | 10,000×128 B                           | 1.28 MB（全量）→ 60 Hz 76.8 MB/s |
| 5k 字形实例（现状）                   | 5,000×128 B                            | 640 KB/帧 |
| 图片图集满配                          | 4×2048²×4 B                            | 67.1 MB |
| 字形图集单层满配                      | 2048²×1 B                              | 4.2 MB |
| 每窗口 persist（4K/5K）               | 见上                                   | 33.2 / 59.0 MB |

⇒ **整帧 blit 是唯一"GB/s 级"的固定成本**；实例/图集上传在 MB/s 量级。这解释了为什么 #3 的优先级低于 #1/#2，
也说明"减少整帧 blit 次数"（避免不必要的 `DrawableCopy::Full`）比"减少 draw call"重要。

### 6.5 多窗口

- 每窗口一套 `persist` + swapchain / drawable ring；D3D12 SRV 堆 2048 描述符，图集段固定 6 个（2 代×3 张），
  其余按窗口分段（`render/windows/pipeline.rs:30-37`），`MAX_WINDOWS` 由堆容量推出。
- 【推断】内存是主要约束：N 个 4K 窗口 = N×33 MB persist + 图集共享。首版重构不需要动。

### 6.6 三后端能力差异对照（可移植性）

> 平台事实（各 API 的公开语义；本报告未逐条附链接，除已在 §12 列出的条目外均按"平台常识"使用）。

| 能力                       | D3D12                                              | Vulkan                                     | Metal                                       | 对本引擎的影响 |
|----------------------------|----------------------------------------------------|--------------------------------------------|---------------------------------------------|----------------|
| 实例化绘制                 | ✅ `DrawIndexedInstanced`                          | ✅ `vkCmdDrawIndexed` + instanceCount       | ✅ `drawIndexedPrimitives:instanceCount:`    | 现方案三端等价 |
| texture array + 每实例层号 | ✅                                                 | ✅                                         | ✅ `texture2d_array`                         | 现方案三端等价（无 bindless 需求） |
| 片元内自算剪裁（clip 链）  | ✅                                                 | ✅                                         | ✅                                           | 现方案三端等价 |
| **矩形 clear**             | ✅ `ClearRenderTargetView` 带 rect 数组            | ✅ `vkCmdClearAttachments` 带 rect（render pass 内） | ❌ **只能整张 attachment clear**     | 我们不用 rect clear（解析 AA + scissor），无影响；但若做 layer 复用要注意 Metal |
| 部分 present               | ✅ `Present1` 脏矩形 + DComp                        | ⚠️ `VK_KHR_incremental_present` 等扩展      | ❌ 无（整张 drawable）                       | 已按平台差异化实现（§2.7 / §6.3） |
| PSO 缓存/预热              | ✅ Pipeline Library                                | ✅ `VkPipelineCache`                        | ✅ `MTLBinaryArchive`                        | **未使用**；Impeller 式"PSO 预热"可借鉴（§9.2） |
| 描述符/资源绑定            | 显式 descriptor heap                                | descriptor set / layout                     | argument buffer                              | 我们固定 3 SRV + 2 缓冲，简单 |
| 同步原语                   | fence / barrier                                     | fence / timeline semaphore / barrier        | `MTLSharedEvent` / command buffer completion | 三端各自实现（`retire`/`on_completed`） |
| 交换链模型                 | flip model / DComp visual                           | `VkSwapchainKHR`（内容语义不可靠）           | `CAMetalLayer` drawable ring（3）             | 统一用 `persist` + damage 拷贝 |

**结论**：当前架构用到的 GPU 能力（实例化、texture array、shader 内剪裁、解析 AA）是**三端交集**，
因此"三后端"并没有引入能力鸿沟；鸿沟只在"呈现层"（已按平台分别处理）与"PSO 缓存"（未做）。

### 6.7 建议

1. **不做 tile 化 / occlusion**（除非 #0 的数据显示顶点/剔除是瓶颈）。
2. **做 present 计划的最小化**：确认三端"新 drawable/新 image"导致的整帧 blit 频率；在窗口 resize/多窗口切换时避免
   "每次都整帧"。这是低风险、可量化的收益。
3. **不引入 layer**（无需求）；在文档中显式登记"layer 的引入条件"。

---

## 7. Rust 生态选型

### 7.1 选型矩阵

| 项目 | 渲染模型 / 后端 | 与"极致性能"的关系 | 成熟度 | 许可/构建 | Canvas/自定义图元 | 三平台 | 结论 |
|------|------------------|--------------------|--------|-----------|-------------------|--------|------|
| **本仓自研（G1）** | 三原生后端 + uber-quad + 几何通道 + damage | 可控到指令/带宽层；缺片元取数优化 | 已上线 | 纯 Rust | ✅（8 类图元 + 静态几何） | ✅ | **保留** |
| **wgpu** | 抽象层（Vulkan/Metal/DX12/GL；wgpu-hal 可逃生） | 验证/状态/生命周期追踪有固定成本：官方维护者称真实应用 5–10%，最坏 ~2× CPU，且**不可关闭**（state tracking 还负责生成 Vulkan barrier / DX12 transition）<https://github.com/gfx-rs/wgpu/discussions/2080> | 高（Firefox/Servo/Deno） | Apache/MIT；纯 Rust | 需要自己写渲染层（等于重写） | ✅ | **不采用**（§7.3） |
| **skia-safe** | Skia（Ganesh / Graphite 取决于绑定） | 极成熟的光栅/合批；但你无法控制其内部合批与图集 | 很高 | BSD-3；C++ 构建（体积/时间），LTO 冲突 | ❌（自有图元只能走 Skia 的 draw 集） | ✅ | 不采用 |
| **Vello（vello_gpu）** | G2 稀疏条带 + wgpu | 任意路径强；UI 常规负载无优势，且 wgpu 后端未充分优化 | beta（自述） | Apache/MIT；wgpu 依赖 | 仅 scene API | ✅ | 不采用（可选离屏） |
| **Vello（vello_cpu）** | CPU SIMD 稀疏条带 | 无 GPU 场景/离屏 | 最成熟的 Vello | Apache/MIT | 仅 scene API | ✅ | 条件可用（离屏） |
| **tiny-skia** | 纯 CPU 光栅（Skia 子集） | GPU 无关；**无文本**；官方称"研究项目" | 中 | BSD-3；纯 Rust <https://crates.io/crates/tiny-skia> | ❌ | ✅（CPU） | 不采用 |
| **femtovg** | nanovg 移植；GL(ES)3.0+ 与 WGPU 后端 | 小体积 2D canvas；无 UI 基础设施 | 中 | MIT/Apache；<https://github.com/femtovg/femtovg> | 有 canvas API | GL 为主 | 不采用 |
| **egui** | 立即模式 + tessellate 成三角形 + 纹理图集（按纹理/裁剪分批，`epaint::tessellator`） | 每帧全量 tessellate；UI 规模上限低 | 高（社区） | MIT/Apache | 有限 | ✅ | 不采用（模型相反） |
| **GPUI** | Win D3D11 / macOS Metal / Linux（blade→wgpu）+ 实例化 quad（与本引擎同代） | 2026-11 同款片元优化（可借鉴） | 中（Zed 绑定） | Apache-2.0 | ❌ | ✅ | 参照实现 |
| **Makepad** | 自有 DSL + 自有 renderer（无 wgpu）【二手】 | 极致控制，生态小 | 低-中 | MIT | 自有 shader DSL | ✅ | 参照 |
| **Xilem / Masonry** | Vello CPU/GPU + imaging 抽象 | 架构范式（pass 系统）值得学；API 未稳定 | 实验 | Apache/MIT | 有限 | ✅ | 参照 |
| **Iced** | wgpu + lyon tessellation + 网格缓存 | 适合自定义 2D；UI 组件生态一般 | 中 | MIT | ✅（自定义 shader/mesh） | ✅ | 参照 |
| **Freya** | Skia（skia-safe）【二手，未核实】 | 依赖 C++ Skia | 中 | MIT | 有限 | ✅ | 不采用 |
| **Dioxus / Blitz** | Blitz：HTML/CSS + AnyRender（Vello CPU 可离屏） | Web 技术栈路线 | 实验 | MIT/Apache | 有限 | 部分 | 参照 |

### 7.2 逐项结论

- **采用**：无（渲染器层面不新增依赖）。
- **参照（读其实现，不引入）**：Impeller（单源 shader + PSO 预热 + run 级文本）、Graphite（延迟录制 + 批排序的工程化）、
  GPUI（片元取数优化 PR）、Slint（多渲染器并存的工程边界）。
- **不采用**：wgpu 作为主后端、Skia、Vello 主链路、tiny-skia、femtovg、egui、Freya。
- **条件采用**：Vello CPU/GPU 作为"运行时任意路径"的**离屏渲染器**（渲染到纹理再当图片合成），仅在需求出现时（§9.2）。

### 7.3 替换成本 / 收益 / 风险（保留 vs wgpu vs Skia vs Vello）

| 方案 | 一次性成本 | 长期成本 | 收益 | 关键风险 |
|------|------------|----------|------|----------|
| 保留三后端 | 0 | 3 套 shader/后端维护、驱动矩阵 | 全部既有能力（DComp/Present1/persist/partial present/图集/damage/像素 golden） | 三端语义漂移（RK12） |
| 换 wgpu | 重写 render 层 + 窗口呈现 + 图集上传 + 计时；保留 paint/scene/damage 层 | 1 套后端 + wgpu 版本升级 | 少维护两套后端；跨平台一致性更好 | ①丢掉 DComp 组合交换链与 `Present1` 脏矩形、无 swapchain age（本仓既有调研已记录 wgpu 无 swapchain texture age）；②5–10% CPU 固定开销；③wgpu-hal 逃生口版本敏感（既有调研记录：`as_hal` "版本敏感、无头显无法测试"）；④WebGPU 规范仍未定稿；⑤本仓 `Cargo.lock` 已清零 wgpu，重新引入等于推翻 P5 的债务清理 |
| 换 Skia | 重写渲染层 + 文本（Skia 自带整形/字体）或保留 parley；引入 Dawn/C++；重建像素 golden | C++ 构建链、二进制体积、FFI 错误模型 | 最成熟的光栅与合批 | ①无法注册自有图元/PSO（Canvas 只有 8 类引擎图元，§5.9）；②`I2` 契约作废；③LTO=fat 与 C++ 冲突；④强类型错误模型（AGENTS §3）跨 FFI 代价高 |
| 换 Vello（主链路） | 重写渲染层 + 场景转换 + wgpu | wgpu 版本耦合 + Vello 演进 | 任意路径/滤镜 | ①官方自述不如 vello_cpu 成熟、部分特性 panic；②字形缓存实验性（我们文本是硬需求）；③本仓无任意路径需求；④仍需 wgpu，叠加 wgpu 的全部风险 |

---

## 8. 决策矩阵（加权评分，1–5，5 最优）

### 8.1 权重（性能最优先语境下的判断，【推断】）

| 维度                                   | 权重 | 说明                                       |
|----------------------------------------|------|--------------------------------------------|
| D1 GPU 性能上限/可控性                 | 20%  | 能否把成本压到指令/带宽层                   |
| D2 CPU 侧渲染开销                      | 15%  | 录制/验证/状态追踪/提交                     |
| D3 成熟度与回归风险                    | 20%  | 生产验证、驱动矩阵、测试基建                |
| D4 工程成本（一次性 + 长期）            | 15%  | 三套后端 vs 一套                        |
| D5 架构可控与扩展                      | 15%  | Canvas/自定义几何/图集/呈现策略             |
| D6 依赖/构建/许可                      | 10%  | 纯 Rust、LTO、体积                         |
| D7 平台集成能力                        | 5%   | DComp/CAMetalLayer/partial present/IME      |

### 8.2 评分

| 候选                                          | D1 | D2 | D3 | D4 | D5 | D6 | D7 | 加权 |
|-----------------------------------------------|----|----|----|----|----|----|----|------|
| **A 保留自研三后端 + 定点优化**                | 5  | 4  | 4  | 3  | 5  | 5  | 5  | **4.35** |
| B 迁移 wgpu 单后端                             | 3  | 3  | 4  | 4  | 3  | 3  | 2  | 3.30 |
| C 迁移 Skia（skia-safe / Graphite）            | 4  | 4  | 5  | 2  | 2  | 1  | 3  | 3.25 |
| D 迁移 Vello（稀疏条带）作为主渲染器           | 4  | 3  | 2  | 3  | 2  | 3  | 2  | 2.80 |
| **E 混合：A + 按需离屏矢量（不进主链路）**     | 4.5| 4  | 4  | 4  | 4  | 4  | 5  | **4.15** |

> 评分理由摘要：A 的 D1/D5/D6/D7 接近满分（原生 API、现有呈现策略、纯 Rust、直接控制）；
> D4 低（三套后端）。B 的 D1/D2 受验证开销与丢失的平台能力拖累，D7 尤其低（无 DComp/Present1/swapchain age）。
> C 的 D3 满分但 D4/D5/D6 很差。D 的 D3 最低（官方自述不成熟 + 字形缓存实验性）。
> E 与 A 的差别只在"是否为潜在矢量需求预留离屏通道"，不改变主链路。

### 8.3 裁决

**推荐 A（保留），并把 E 作为登记在册的条件分支。**

- 理由 1（架构）：G1 是 2026 年桌面 2D UI 的生产形态；我们的差距在工程化（单源 shader、PSO 预热、度量），不在架构选型。
- 理由 2（性能）：真正的 GPU 侧浪费已经定位（§2.6 片元取数、§5.3 图集结构），这些与"用哪个 API/哪个渲染器"无关；
  换渲染器不会自动修掉它们，反而会带来新的风险面。
- 理由 3（成本/风险）：三套后端确实是长期成本，但**现在替换**等于把"已上线的呈现/合成/图集/像素回归"全部重做，
  且要用 wgpu 的固定开销与平台能力缺失来换——这与"性能最优先"方向相反。
- 反向条件（什么情况下改判）：①出现"运行时任意路径/实时滤镜"产品需求且量级不可忽略；②三端驱动问题导致
  维护成本超过"重写 + wgpu 5–10% 开销"的等价成本；③wgpu 生态出现"可拿回 DComp/Present1/swapchain age"的官方能力。
  三者任一成立时重开本议题。

---

## 9. 首版重构范围

### 9.1 P0（纳入）

| 项 | 内容 | 验收指标 | 成本 |
|----|------|----------|------|
| 0 | GPU 侧基线与门禁：三端 GPU timestamp 全链路（record/submit/present）+ `RenderStats` + `GlyphAtlasStats` + 4K/5K 场景 + 像素 golden 扩展 | 每个渲染层 PR 有可对比的 GPU 时间中位数；回归 >3% 报警；golden 覆盖圆角/clip/阴影/渐变/CJK/emoji/图片 | M |
| 1 | 片元取数最小化：VS→PS 插值器传"简单路径"所需字段（solid/borderless/unrounded/unclipped 独立快路径）；clip 链改为 op/run 级常量或常量缓冲读；复杂路径保留结构体读 | 4K 全覆盖 panel / 嵌套圆角 clip 场景 GPU 时间下降（目标 −20%~−40%，以 #0 基线为准）；像素 golden 全绿 | M |
| 2 | 文本通道：字形 run 化（run 级色/clip + 16–24 B/字形）+ 字形图集多 layer + subpixel/ppem 分级 | CJK 长文 + 3 字号场景：`evictions`/`rasters`/`misses` 降 ≥50%，atlas 上传字节下降，`AtlasExhausted` 不触发；像素一致 | L |
| 3 | damage/呈现收口：per-rect 实例区间（替代全量重放）在三端统一；present 计划"新 drawable 整帧 blit"频率度量与削减 | 多脏区帧的顶点/实例工作量下降；整帧 blit 次数/帧下降 | M-L |

### 9.2 P1（条件执行，需 #0 数据或产品需求触发）

| 项 | 触发条件 | 说明 |
|----|----------|------|
| 无图集直传纹理通道（大图/视频/外部纹理） | 产品需要视频/大图查看/实时纹理 | 新增 kind + 第二 descriptor table；允许单独 draw（少量破批可接受）；**不是** bindless |
| tile 化 damage（per-tile 实例列表） | #0 显示顶点/剔除占比显著 | 替代 P 次全量重放；需 damage→tile 的增量维护 |
| layer/target（毛玻璃、背景模糊、整组淡出） | 产品需要 | 需与 damage 联动，成本高 |
| 运行时任意路径（Vello 离屏） | 地图/矢量编辑器/SVG 运行时 | 离屏渲染成纹理 → 当图片合成；不进主链路 |
| 单源 shader 工具链（Impeller 式） | shader 维护成本/漂移成为痛点 | 可维护性收益，不是性能收益 |

### 9.3 P2（拒绝，见 §0.4）

multi_draw_indirect / GPU-driven / mesh shader / compute 光栅化 / MSAA / 真 bindless / occlusion culling。

---

## 10. 风险登记

| # | 风险 | 触发 | 影响 | 缓解 |
|---|------|------|------|------|
| R1 | 无 GPU 基线导致"改了不知快没快" | 直接改片元/图集 | 优化无效或负优化，无法回滚判断 | P0-0 先行；每次改动带 before/after 数字 |
| R2 | 像素回归覆盖薄（14 case/42 golden） | 片元/AA/子像素改动 | 视觉回归漏检 | 扩 golden（圆角/clip 嵌套/阴影/渐变/CJK/emoji/图片/DPR 1.0–2.0） |
| R3 | 三端 shader 语义漂移（D11/RK12） | 改 quad/geometry shader | 某平台像素不一致或崩溃 | 改 shader 必须三端同批 + 三端 golden；长期推单源 shader |
| R4 | 文本图集改动触发 `AtlasExhausted` | 多 layer 改造不完整/淘汰策略回退 | 硬错误（不可降级） | 多 layer 落地前保留单层路径；把 `AtlasExhausted` 场景纳入测试 |
| R5 | 三端驱动矩阵（D8 基线） | 新用 GPU 特性（如 descriptor indexing） | 老驱动崩溃 | 只用"现代基线已普及"的能力；本期不引入 bindless |
| R6 | 过度设计吞噬预算 | 上 indirect/compute/tile | 工期与复杂度上升、收益为 0 | §0.4 清单 + 决策门（§11） |
| R7 | 128 B 实例布局是 `I2` 契约 | 实例瘦身/run 化 | 三端 encoder + `contract.md` + 测试同批改动 | 分批：先 PS 取数（不改布局），再改布局（同批契约/测试） |
| R8 | macOS 全帧 blit 在特定窗口生命周期下频繁发生 | resize/多窗口/三缓冲轮转 | 4K/5K 下 GB/s 级带宽 | 度量 `DrawableCopy::Full` 频率；能复用内容时避免 Full |

---

## 11. 度量与门禁（可执行）

### 11.1 指标（每帧采样，分场景）

| 指标 | 采集 | 用途 |
|------|------|------|
| GPU 帧时间（record/submit/present 三段） | 三端 `timer.rs` timestamp | 定位瓶颈阶段 |
| `draw_calls` / `instances` / `geometry_uploaded_bytes` | `RenderStats` | 验证批处理与几何通道 |
| 整帧 blit 次数 / 拷贝字节 | compositor 计划（`DrawableCopy`/`CopyExtent`） | 验证 present 带宽 |
| `GlyphAtlasStats{hits,misses,rasters,evictions,rebuilds}` + atlas 上传字节 | `text/atlas.rs` | 验证文本专项 |
| 像素覆盖率 / overdraw 估算（可选） | 离线统计 | 指导片元优化 |

### 11.2 场景（固定负载，三端一致）

1. 4K 全屏静态面板（大圆角 + 阴影 + 嵌套圆角 clip）；2. 4K 滚动长列表（1k 行，文本密集）；
3. CJK 长文 + 3 字号 + emoji 混排；4. 图表（22,876 三角形静态几何 + 每秒 60 次 range 变化）；
5. 多脏区帧（4 个互不相邻矩形，每秒 60 次）；6. 窗口 resize（连续 2 秒）；7. 多窗口（2 个 4K 窗口）。

### 11.3 门禁

- 每个渲染层 PR：同场景 GPU 时间中位数回归 >3% → 需说明；像素 golden 必须全绿；
- 每季度：与 §11.2 基线对比；重新审视 §8 裁决的反向条件。

---

## 12. 来源

### 一手（本仓代码）

- `crates/ui_core/src/paint/instance.rs`（实例布局、`FrameOp`、op 合并、clip 链、几何参数）
- `crates/ui_core/src/render/shaders/quad.hlsl`、`common.hlsl`、`shaders/contract.md`（片元/剪裁/图集/采样语义）
- `crates/ui_core/src/render/{atlas,compose,damage,compositor,stats}.rs`、`render/{windows,macos,linux}/**`
- `crates/ui_core/src/text/{atlas,raster,fast_path,shape}.rs`
- `crates/ui_core/src/resources/{image.rs,cache.rs}`
- `crates/ui_core/design/custom-gui-engine-design.md`（§2.7/§2.8/§5.1/§5.3/§5.9/§11.4）、`design/custom-gui-engine-technical-research.md`（§3.1A/§3.2/§4.2/§5.8）
- `crates/ui_core/README.md`、`benches/perf.rs`

### 官方文档 / 官方源码

- Impeller 目标与可用性：<https://docs.flutter.dev/perf/impeller>
- Impeller 架构 README：<https://github.com/flutter/flutter/blob/main/engine/src/flutter/impeller/README.md>
- Impeller glyph atlas 顶点着色器：<https://dart.googlesource.com/external/github.com/flutter/engine/+/3768ca0c02da70886a584b0945246ebe938b6720/impeller/entity/shaders/glyph_atlas.vert>
- Impeller 子像素定位/图集提交日志（Googlesource 镜像）：<https://chromium.journaldev.googlesource.com/external/github.com/flutter/flutter/+log/68e785e8683f1553db8d530d5dd627902900d67b/engine/src/flutter/impeller/typographer/lazy_glyph_atlas.h>
- Vello 仓库 README（三套渲染器）：<https://github.com/linebender/vello/blob/main/README.md>
- `vello_gpu` 文档（成熟度/限制）：<https://docs.rs/vello_hybrid/latest/vello_hybrid/>
- `vello_cpu` 文档（成熟度/限制）：<https://docs.rs/vello_cpu/latest/vello_cpu/>
- `vello`（compute，research）文档：<https://docs.rs/vello/latest/vello/>
- `vello_gpu` crates.io：<https://crates.io/crates/vello-gpu>
- Chromium 博客（Graphite/Ganesh/Dawn）：<https://blog.chromium.org/2025/07/>
- Google 博客（Graphite 上线 Apple Silicon）：<https://blog.google/chromium/introducing-skia-graphite-chromes/>
- Skia Graphite 类型定义（源码）：<https://skia.googlesource.com/skia/+/2e551697dc56/include/gpu/graphite/GraphiteTypes.h>
- wgpu 性能讨论（验证/状态追踪开销，维护者口径）：<https://github.com/gfx-rs/wgpu/discussions/2080>
- D3D12 SM 6.6 Dynamic Resources（bindless 能力）：<https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html>
- DXGI `Present1`（脏矩形/滚动矩形）：<https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgiswapchain1-present1>
- Metal argument buffers（CPU 开销）：<https://developer.apple.com/documentation/metal/improving-cpu-performance-by-using-argument-buffers>
- Khronos Vulkan 规范/扩展注册表（`VK_KHR_incremental_present`、`VK_EXT_descriptor_indexing`；本报告未逐条抓取规范文本）：<https://registry.khronos.org/vulkan/>
- Slint 后端/渲染器：<https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backend_winit/>
- egui tessellator 源码：<https://github.com/emilk/egui/blob/e44f9f60d93bba451c513b3c193f24bd0260f969/crates/epaint/src/tessellator.rs>
- GPUI 片元着色器优化 PR（2026-11-10）：<https://github.com/zed-industries/zed/pull/66807>
- rust-skia：<https://github.com/rust-skia/rust-skia>
- tiny-skia：<https://crates.io/crates/tiny-skia>
- femtovg：<https://github.com/femtovg/femtovg>
- MSDF 生成器：<https://github.com/Chlumsky/msdfgen>
- Valve SDF 文本（SIGGRAPH 2007）：<https://steamcdn-a.akamaihd.net/apps/valve/2007/SIGGRAPH2007_AlphaTestedMagnification.pdf>

### 二手（仅作趋势/未核实）

- "Graphite 在 Apple Silicon 上约 15% 渲染提升"：<https://github.com/mono/SkiaSharp/issues/3962>（未核实）
- Makepad 架构描述（第三方文档）：<https://github.com/intendednull/buiy/blob/main/docs/prior-art/makepad/architecture.md>（未核实）
- Freya 使用 Skia（第三方项目文档）：<https://github.com/coryzibell/speedo/blob/main/FREYA_IMPLEMENTATION.md>（未核实）

---

## 附录 A：代码事实索引（快速复核用）

| 事实 | 位置 |
|------|------|
| `GpuPrimitive` 128 B / 16 B 对齐 / 字段偏移 | `paint/instance.rs:54-80` |
| kind 常量（QUAD/GLYPH/IMAGE/SHADOW/COLOR_GLYPH） | `paint/instance.rs:82-86` |
| `MAX_CLIP_DEPTH=8`、`MAX_CLIP_ITEMS=9` | `paint/scene.rs:7`；`paint/instance.rs:104` |
| `MAX_LANES_PER_OP=64`、op 合并逻辑 | `paint/instance.rs:304,1364-1412` |
| `FrameOp::{Instances,Geometry}` | `paint/instance.rs:168-182` |
| 片元逐像素读实例 / kind 分支 / clip | `shaders/quad.hlsl:43-84` |
| `clip_mask` 循环（≤8 项，逐项 SDF/AA） | `shaders/common.hlsl:134-161` |
| `analytic_shadow`（erf） | `shaders/common.hlsl:82-109` |
| 图集 SRV 布局 / texture array 层号语义 | `shaders/contract.md:254-277,340-350` |
| 图集页 512/1024/2048、padding +2 | `render/atlas.rs:8-17,196-205` |
| `MAX_IMAGE_PAGES=4`、三种 AtlasKind | `paint/atlas.rs:1-11` |
| 图片 tile 上限 2046² | `resources/image.rs:12` |
| glyph key（ppem 1/64、相位、variation） | `text/atlas.rs:18-21,217-223` |
| 淘汰/重建/`AtlasExhausted` | `text/atlas.rs:58,170-197,328-403` |
| swash 光栅、无 hinting、4 相位 | `text/raster.rs:308-330` + 常量 |
| `MAX_DRAW_PASSES=4`、`MAX_DAMAGE_RECTS=16` | `render/compositor.rs:102`；`render/damage.rs:3` |
| `RenderStats` | `render/stats.rs` |
| 三端 present 拷贝 | `render/windows/compositor/record.rs:449-514`；`render/macos/compositor.rs:486-518`；`render/linux/compositor.rs`（`SwapchainCopy`/`present_hint`） |
| PSO 数量与图集格式 | `render/windows/pipeline.rs:69-160,317-320` |
| SRV 堆与多窗口上限 | `render/windows/pipeline.rs:30-37` |

## 附录 B：算术推导

1. **每像素片元读**：实例 128 B + clip 链 `depth × 48 B`（`depth ≤ 8`）⇒ 最坏 128 + 384 = 512 B/像素
   （另加 clip 命中与纹理采样）。4K 全覆盖 = 8,294,400 px × 128 B ≈ 1.06 GB（未计缓存）。
2. **图集容量**：2048² = 4,194,304 texel；16 px CJK padded ≈ 18² = 324 ⇒ 单层 12,946 tile；4 相位 ⇒ 3,236 个
   (glyph, ppem) 组合；GB2312 6,763 字 × 4 相位 ≈ 8.77 M texel ≈ 2.1 页。
3. **带宽**：4K RGBA8 = 33.18 MB，5K = 58.98 MB；整帧 blit 读+写 60 Hz ⇒ 4.0 / 7.1 GB/s。
4. **实例写带宽**：10,000 × 128 B = 1.28 MB/帧；5,000 字形 = 640 KB/帧（run 化后 ≈ 100 KB/帧，按 20 B/字形 + run 常量）。
5. **draw 上界**：`P × (⌈lanes/64⌉ + Σ⌈indices/12288⌉)`，`P ≤ 4`。

---

*报告完。本文件只读参考生成，未修改仓库任何代码。*
