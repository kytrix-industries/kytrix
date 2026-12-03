# 渲染契约（`render/shaders/contract.md`）— 唯一权威

本文件是 CPU 侧 `GpuPrimitive`、三套 shader（`*.hlsl` / `*.metal` / `*.glsl`）与三套 renderer 之间的**唯一契约**。
字段顺序、offset、取值、绑定、坐标与颜色空间的任何变更，必须**同时**改：

1. `paint/instance.rs`（`GpuPrimitive` 与 `KIND_*`/`FLAG_*`/`GRADIENT_*` 常量）；
2. 本目录下 15 个源文件（`common.*` / `common.frag.glsl` / `quad.*` / `geometry.*`）；
3. 本文件；
4. 触发像素快照回归（主设计 I8）。

`build.rs` 会在**每次构建**时比对本文件的锚点与三套源码的结构体/常量，漂移即构建失败。
设计依据：主设计 §2.3/§2.11/§5.4/§5.8、P01 §7（AA）、P02 §8/§9/§10、P06 §7。

---

## 1. `GpuPrimitive`：128 B / 16 B 对齐

| offset  | 字节 | 字段            | 类型                          | 语义                                                                                     |
|---------|------|-----------------|-------------------------------|------------------------------------------------------------------------------------------|
| **0**   | 16   | `bounds`        | `[f32;4]` / `float4` / `vec4` | `x, y, w, h`：SDF 图元为**物理像素、未取整浮点**；图集图元为**整数矩形的浮点表示**       |
| 16      | 16   | `corner_radius` | 同上                          | `tl, tr, br, bl`（物理像素）。规范化是**两步**：① CSS Backgrounds §5.5 的比例缩放（相邻两角半径之和超过边长 ⇒ 全部半径乘 `f = min(side/Σr)`）；② SDF 合法域 clamp `r <= min(w,h)/2`。shader 里保留 ② 作为防御性 clamp |
| 32      | 16   | `color0`        | 同上                          | **linear premultiplied** sRGB RGBA：实色 / 渐变起色 / 阴影色 / 字形色 / 图片调制色       |
| 48      | 16   | `color1`        | 同上                          | 渐变终色 **或** 边框色（互斥）；无则全 0                                                 |
| 64      | 16   | `params0`       | 同上                          | `border_width, shadow_blur, gradient_kind, aa_padding`（物理像素）                       |
| 80      | 16   | `params1`       | 同上                          | `clip_index, transform_slot, kind + (atlas_page << 8), clip_depth`（**整数编码进 f32**）  |
| 96      | 16   | `uv`            | 同上                          | 图集 tile `u0, v0, u1, v1`（归一化，**用边**，无半纹素偏移）                             |
| 112     | 16   | `clip_rect`     | 同上                          | clip 链**交集 AABB**（物理浮点，`x, y, w, h`）                                           |
| **128** | —    | **总计**        | —                             | `size_of == 128`、`align_of == 16`、8 个 `offset_of!` 断言（已落地 `paint/instance.rs`） |

硬约束：

1. 实例/常量结构体**只允许 16 B 成员**（`float4` / `uint4` / `[f32;4]`）：HLSL cbuffer 的 16 B 打包、MSL 自然对齐、
   std140/std430 在「全 vec4」时逐字节一致；出现 `float3`/标量就会三平台分叉。
2. 实例缓冲**基址 16 B 对齐**（F-23），buffer 内按 128 B 步进。若某后端用「大常量缓冲 + 动态偏移」承载 `RootUniform`，
   偏移起点按 256 B 向上取整（只影响上传布局，不影响本节字段偏移）。
3. `params1` 的四个分量是**整数编码进 f32**（`value as f32`，取值 `[0, 2^24)`）。shader 一律用**数值转换**取回：
   `(uint)x` / `uint(x)`。**禁止位重解释**：`asuint` / `asfloat` / `as_type<>` / `floatBitsToUint` / `floatBitsToInt` /
   `bitcast` 一律不得出现（f32 存的是数值，不是整数的位模式）。
4. `params1.w` = **GPU 裁剪链的真实链长**（`clip_index` 指向的链上表项数，`0` = 无裁剪）：shader 用它
   收口 `clip_mask` 的循环。链上恒为「至多一条矩形项 + k 条圆角项（k ≤ `KYTRIX_MAX_CLIP_DEPTH`）」，
   因此链长上界是 `KYTRIX_MAX_CLIP_ITEMS = KYTRIX_MAX_CLIP_DEPTH + 1`；**圆角层数**超过
   `KYTRIX_MAX_CLIP_DEPTH` 时编码期直接返回 `EngineError::ClipDepthExceeded`（矩形层不占该预算：
   轴对齐矩形 clip 求交合并成一条，无损），shader 不会静默少裁。`uv` 对非图集 kind 写 0 并忽略；
   `color1` 无用途时写 0。
5. `params1.y` = **`TransformPalette` 槽位**（`0` = 无平移且无缩放；`k` = 调色板第 `k` 项，见 §7 `transform_palette`）。
   「布局位置外提」的 chunk 把节点原点从图元里外提到调色板，图元以节点局部原点发射；顶点 shader **按实例**
   读一次 `transform_palette[params1.y]`（顶点率，不计 per-pixel storage；`[f32;4]` = `(tx, ty, sx, sy)`，
   见 §7），先按**节点局部原点**缩放、再加上平移与 `frame.params.yz`：
   `world_px * scale + (transform_palette[params1.y].xy + frame.params.yz)`，`scale = transform_palette[params1.y].zw`。
   槽位 `0` 的调色板项恒 `(0, 0, 1, 1)`，因此未被外提的 chunk 与 `frame.params.yz` 单加一次**逐位等价**
   （`*1.0` / `+0.0` 不改变任何有限值）。缩放只改屏幕映射：`v_local_px`、`uv`、`clip_rect` 与片元侧
   `clip_mask` 全部留在**未缩放的烘焙坐标空间**，因此 SDF/圆角/边框/阴影/渐变的 AA 覆盖在屏幕空间恒为
   1 物理像素宽（`aa_coverage` 用屏幕导数归一），与「按缩放后尺寸重发射」逐像素等价；位置不做取整
   （缩放轨道不引入新的整像素约束）。
6. `params1.z` = **`kind + (atlas_page << 8)`**：低 8 位是 §2 的 `kind`，高 8 位是图集页号。shader 分别用
   `((uint)params1.z & 0xFF)` 与 `((uint)params1.z >> 8)` 取回；`atlas_page = 0` 时数值与旧布局一致（`kind`）。
7. `bounds.zw` 必须 `>= 0` 且有限（编码器保证）；shader 仍取 `max(bounds.zw, 0)` 作为防御性一致。

## 2. `kind` / `atlas_page` / `gradient_kind` / `flags`

| `kind`        | 值    | 产生者                                 | FS 分支                                    |
|---------------|-------|----------------------------------------|--------------------------------------------|
| `KIND_QUAD`   | **0** | `Primitive::Quad`                      | SDF + 实色/渐变/边框                       |
| `KIND_GLYPH`  | **1** | `Primitive::GlyphRun`（每字形 1 实例） | `color0 × texel.r`                         |
| `KIND_IMAGE`  | **2** | `Primitive::Image`                     | `texel × color0`                           |
| `KIND_SHADOW` | **3** | `Primitive::Shadow`                    | SDF + erf 解析阴影                         |
| 保留          | 4     | —                                      | Path 两阶段 coverage（v1 不用，F-26）      |
| 保留          | 5     | —                                      | Geometry 实例化表达（v1 走 geometry 通道） |
| 保留          | 6–7   | —                                      | 应用自定义（v1 不做，F-29）                |
| `KIND_COLOR_GLYPH` | **8** | `Primitive::GlyphRun`（tile 来自彩色字形图集，每字形 1 实例） | `color = texel.rgb × texel.a`（linear 预乘，**不**乘 `color0`） |
| 未分配        | ≥9    | —                                      | 保留（`params1.z & 0xFF` 超出上表即非法；shader 无 default 分支语义） |

`AtlasKind` 的 CPU 索引与上表 `kind` 是两套编号，不要混用：`Glyph = 0` / `Image = 1` /
`ColorGlyph = 2`（`paint::atlas::AtlasKind`），它是 descriptor 里的图集顺序；实例上真正决定
FS 采样分支的是 `params1.z` 低 8 位的 `kind`（`KIND_GLYPH = 1` / `KIND_IMAGE = 2` /
`KIND_COLOR_GLYPH = 8`，`KIND_QUAD = 0` / `KIND_SHADOW = 3`）。

`atlas_page`（`params1.z` 高 8 位）：**采样哪张图集由 `kind` 决定，页号只是该图集
texture array 的层号（图集页索引）**。三类图集统一语义：**层号 = `AtlasTile.page`（页 id 全局）**。
单色字形页与彩色字形页都是按需页表（`paint::atlas::MAX_GLYPH_PAGES = 8`：多页由
`text::atlas` 的页表分配，页 id 在 App 级全局、跨窗口共享；彩色页独立于单色页、epoch 独立）；
App 持有字形页表并逐页上传，三端数组层数 = 当前页表页数（单页时层数为 1，像素与单页路径一致）。图片图集的层数是**运行时
值**：等于 App 当前打开的资源图集页数（`render::atlas::ImageAtlasPager::page_count`，上限
`MAX_IMAGE_PAGES = 4`），页索引 `0..page_count` 由资源层的多页分配器给出（D-9 多页图集 + LRU）。
数组按当前页数懒创建、**只增不减**（页数增长时按新层数重建数组 + App 全量重传每个已打开层；
没有图片时是 1 层的 1×1 占位数组，不占 16 MiB）。`MAX_IMAGE_PAGES` 只是页号 / 待上传槽的上限，
shader 不读任何上限（层号直接来自 `params1.z >> 8`）；对非图集 kind 写 `0` 并忽略。
彩色字形图集的**页内尺寸**与单色字形 / 图片图集共用同一增长策略：边长 512 → 1024 → 2048
（`ATLAS_PAGE_STEPS`，上限 `MAX_ATLAS_PAGE = 2048`）；满页上限下的内存是
2048²×4 B = 16 MiB（RGBA8）每页，单色字形图集是 2048²×1 B = 4 MiB（R8）每页。彩色页驱逐/重建与单色
共用同一套 LRU 与 pass 计数，图集满的软失败走 `AtlasExhausted { kind }`。
`gradient_kind`：`NONE = 0`、`HORIZONTAL = 1`、`VERTICAL = 2`、`RADIAL = 3`。
`clip_depth`（`params1.w`）：链长，见 §1 硬约束 4。

> **已删除** `FLAG_OPAQUE`（R05-11）：它原本只被编码器写、没有任何读者（shader 不读、后端也没有
> 无混合管线变体），而判据本身对 AA 边缘/边框也不成立（圆角边与边框环在任何像素上都不是
> 完全不透明）。`params1.w` 现在承载 `clip_depth` —— 有读者的语义，并且让「链长与 shader 循环
> 不一致」变成编码期可观测的错误，而不是静默少裁。

**裁剪链的构造规则（R05-10，对齐 Skia `SkClipStack` / WebRender 的 clip rect 合并）**：

1. 全部**轴对齐矩形** clip（四角半径全 0）在编码期求交，链上只有**一条**表项；该表项的
   `rect` 被**吸附到整数物理像素**（`lo = floor(x0)`、`hi = ceil(x1)`，Skia `SkIRect::roundOut`
   语义：向外取整，保证不漏裁）。吸附后 shader 才能用像素索引比较而不出现 1 ulp 的平局
   （AR2b P1-N1）；方向选「向外」是因为它与旧的「像素单元与矩形有交」判定**逐像素等价**，
   不改变任何像素的取舍；
2. **圆角** clip 各占一层（圆角形状的交集不是矩形，无法压成一条）；圆角项的 `rect` 按**覆盖规则**
   取整到物理像素（`lo = floor(x0)`、`hi = ceil(x1)`，与矩形项同一外扩语义），半径保持连续
   `PhysicalPx` —— 解析 AA 的几何只需要半径连续，矩形边界取整到像素不会改变像素取舍；
3. 完全相同的圆角 clip 按 `(parent, rect 位模式, radii 位模式)` **去重**；
4. 交集为空 / 零宽高的矩形项 ⇒ 吸附后写成 `w = h = 0` ⇒ shader 直接返回覆盖率 0（全裁）。
   不能对空交集做 `floor/ceil`：那会把反向区间变成 1 px 的保留区（`floor(10.6) = 10`、
   `ceil(10.4) = 11`）。

这样「滚动容器 + 画布区是同一个矩形」时覆盖率不再相乘（旧实现 0.5 × 0.5 = 0.25 的暗边），
矩形嵌套多少层都只占一项；`clip_depth` 只有在圆角层数真正超限时才可能触顶，且超限是**编码期
错误**（不是 release 下静默丢最外层）。

## 3. 颜色空间与混合（唯一转换点）

| 项       | 约定                                                                                                                                     |
|----------|------------------------------------------------------------------------------------------------------------------------------------------|
| 输入     | `color0`/`color1` 是 **linear sRGB、alpha 已预乘**（`LinearPremulRgba`）；shader **不做** sRGB→linear、**不做**预乘                      |
| 计算     | 全程 linear；SDF AA、边框、渐变、阴影、clip mask 都在 linear premultiplied 空间相乘/相加                                                 |
| 输出     | 片元输出 **linear premultiplied RGBA**，写进 **sRGB 格式**的渲染目标：D3D12 `*_UNORM_SRGB` / Metal `*.bgra8Unorm_srgb` / Vulkan `*_SRGB` |
| 编码     | linear→sRGB 由目标格式在写回时完成**一次**；混合发生在编码前的 linear 值上                                                               |
| 禁止     | shader 内 `pow(x, 2.2)` / `pow(x, 1/2.2)` / 手写 sRGB 曲线；对 R8 字形图集声明 sRGB 格式；对 sRGB 纹理再手动解码                         |
| 插值空间 | **唯一**：线性预乘。合成、AA、`gradient_eval`、CPU 侧 `ColorResolver::lerp` 全部同一套数学；引擎不提供第二种插值空间（旧的 `Interpolation::Oklab/Oklch` 是只影响死代码的伪配置，已删除，R05-7） |
| 函数锚点 | `apply_gamma(linear)` 在 v1 是**恒等函数**（`return c;`）：编码点只有目标格式一处                                                        |

blend state（三平台逐字相同）：

```text
src_color = ONE,  dst_color = ONE_MINUS_SRC_ALPHA,  color_op = ADD
src_alpha = ONE,  dst_alpha = ONE_MINUS_SRC_ALPHA,  alpha_op = ADD
write_mask = R | G | B | A
```

即 `dst' = src + dst × (1 − src.a)`。

## 4. 函数集（三套源码同名同语义）

| 函数                                        | 语义（逐字实现）                                                                                                    |
|---------------------------------------------|---------------------------------------------------------------------------------------------------------------------|
| `sd_rounded_rect(p, half_size, radii)`      | 按象限取半径后 `r = clamp(r, 0, min(half_size.x, half_size.y))`（**SDF 合法域**，防 `r > min/2` 时 SDF 反向「越裁越大」；CSS 的比例缩放在编码期做，见 §1）；`q = abs(p) - half_size + r`；`min(max(q.x,q.y),0) + length(max(q,0)) - r` |
| `aa_coverage(d)`                            | `w = max(length(ddx(d), ddy(d)), 1e-5); saturate(0.5 - d / w)`（1 px 解析 AA，`d` 单位 = 物理像素）。带宽取**梯度模长**（不是 `|ddx| + |ddy|`：后者让对角边的带宽变成 1.41 px） |
| `shadow_cdf(x)`                             | `0.5 × (1 − erf(x × 0.70710678))` = 标准正态尾概率 Φ(−x)；`erf` 用 Abramowitz–Stegun 7.1.26                        |
| `analytic_shadow(p, half_size, radii, blur)` | `σ = max(blur × 0.5, 0.35)`（CSS `box-shadow` 的模糊半径语义）；轴对齐矩形部分是**完整的可分离二维高斯**：一维因子 = 两条对边的尾概率之差 `shadow_cdf((|x|-h)/σ) − shadow_cdf((|x|+h)/σ)`（box ⊗ gaussian 的精确解，**不能**只取近边项），角部按「角部圆度 × r/(r+σ)」混合到 `Φ(−sdf/σ)`；`r = 0` 时退化为精确的分离式 |
| `gradient_eval(kind, p, half_size, c0, c1)` | 线性 `(p.x+hx)/(2hx)`；垂直 `(p.y+hy)/(2hy)`；径向 `length(p)/min(hx,hy)`；`saturate(t)` 后 `lerp`（premultiplied） |
| `clip_mask(world_px, clip_index, clip_depth)` | `clip_index == 0 ⇒ 1`；否则沿 `parent` 链跑 `min(clip_depth, KYTRIX_MAX_CLIP_ITEMS=9)` 层；**任一层 `w <= 0 或 h <= 0` ⇒ 直接返回 0**（零尺寸 clip 全裁，不是 0.5 的鬼线）。按 `meta.y` 分两种语义：**矩形项**（`KYTRIX_CLIP_KIND_RECT`）= 像素精确 scissor：`pixel = floor(world_px)` 与**编码期已吸附到整数物理像素**的 `[lo, hi)` 比较（`lo = floor(x0)`、`hi = ceil(x1)`，Skia `SkIRect::roundOut`），落在框外 ⇒ 返回 0，**不参与 AA 相乘**；**不得**用 `world_px ± 0.5` 之类的浮点单元比较（`world_px` 是插值属性，1 ulp 就会翻面，覆盖率 0/1 ⇒ 整列像素越界 = AR2b P1-N1）。**圆角项**（`KYTRIX_CLIP_KIND_ROUNDED`）= `m *= aa_coverage(sd_rounded_rect(...))`（圆角项的 `rect` 按覆盖规则取整到物理像素，半径保持连续；AA 只需要半径精确） |
| `glyph_uv_unit(v)`                          | `float(v) / KYTRIX_GLYPH_UV_UNITS`（= 2048，与 Rust `GLYPH_UV_UNITS` 同值）：quad 的 `[u16; 4]` UV 按 1/2048 梯级量化，编码期断言逐位可还原 |
| `glyph_quad(index)`                         | 从 `glyph_quads[index]` 解 5 个 32-bit 槽位：`origin = (x, y)`、`size = (wh_page_flags & 0xFF, (wh_page_flags >> 8) & 0xFF)`、`uv_lo/uv_hi` 由 `uv01/uv23` 各拆两个 u16 后经 `glyph_uv_unit`、`page = (wh_page_flags >> 16) & 0xFF`、`color = (wh_page_flags >> 24) & 0x1`；三端逐语句一致（见 §7.1 字节视图） |
| `apply_gamma(c)`                            | v1 恒等（见 §3）                                                                                                    |

`fwidth` 纪律：只在**实例级一致**的分支里调用（`kind` / `border_width` / `clip_index` 都是逐实例常量）。因此
`clip_mask` **不做**逐片元 AABB 早退；被完全裁掉的实例由顶点着色器的 `clip_rect` 夹紧退化成零面积四边形解决。

**clip 链的形状（R05-10 / AR2 P1-A）**：链上恒为「**至多一条矩形项**（链根）+ k 条圆角项
（k ≤ `KYTRIX_MAX_CLIP_DEPTH`）」。全部轴对齐矩形 clip 在编码期**求交合并**成一条（无损），
因此矩形层的覆盖率只有 0/1；圆角层才做解析 AA。完全相同的圆角层在编码期**去重**（交集幂等：
`A ∩ A = A`，重复层再乘一次覆盖率恒为错）。链长上界 = `KYTRIX_MAX_CLIP_ITEMS = MAX_CLIP_DEPTH + 1`
（矩形项不占圆角预算：节点 `Clip` 的圆角项与编码器都按 `MAX_CLIP_DEPTH` 计圆角层数，所以
「8 层圆角 + 祖先矩形 clip」合法）；圆角层数超限时编码期返回 `EngineError::ClipDepthExceeded`。

## 5. 顶点外扩、坐标与 NDC

```text
full_lo = bounds.xy - params0.w
full_hi = bounds.xy + bounds.zw + params0.w
lo = full_lo
hi = full_hi
if (clip_index != 0) {
    lo = max(lo, clip_rect.xy - 2.0)
    hi = min(hi, clip_rect.xy + max(clip_rect.zw, 0) + 2.0)
    hi = max(hi, lo)
}
world_px = lerp(lo, hi, corner01)        // corner01 ∈ {0,1}²
uv_t     = (world_px - full_lo) / max(full_hi - full_lo, 1e-6)
uv       = lerp(uv.xy, uv.zw, uv_t)      // 注意：**不是** corner01
```

`params0.w`（aa_padding，编码器唯一来源）：Quad **1.0**、Shadow **3σ + 1.0**（`σ = blur/2`）、图集
（Glyph/Image）**0.0**。
片元用**真实** `bounds` 求 `local_px = world_px − (bounds.xy + bounds.zw/2)`；扩出去的边缘覆盖率自然为 0。

**UV 必须按未夹紧的四边形求比例**：`clip_rect` 夹紧只为省片元，它改变的是几何覆盖范围，
不是图元自身的纹理映射。用 `corner01` 直接把 `uv.xy..uv.zw` 映射到夹紧后的四边形，会让
被裁剪的文本/图标整体拉伸压缩（滚动列表边缘的经典症状）。实色图元不看 UV，因此这条对
它们无影响；Glyph / Image 必须遵守。

坐标：用户空间恒为**左上原点、Y 向下、物理像素**；`z = 0, w = 1`。

| API           | NDC                            |
|---------------|--------------------------------|
| D3D12 / Metal | `(x·2/w_px − 1, 1 − y·2/h_px)` |
| Vulkan        | `(x·2/w_px − 1, y·2/h_px − 1)` |

FS **不依赖** `SV_Position` 的像素中心约定：片元只用插值出来的 `local_px` / `world_px`。

uber-quad 无顶点缓冲：`SV_VertexID` / `vertex_id` / `gl_VertexIndex` 取 4 顶点 unit quad（`(0,0),(1,0),(0,1),(1,1)`），
`SV_InstanceID` / `instance_id` / `gl_InstanceIndex` 取实例；实例下标以 `nointerpolation uint` / `[[flat]] uint` /
`flat in uint` 传给片元。**索引前必须先加 `draw.clip.y`**（见 §6 的实例基址表）。

glyph-run 管线（P2b，见 §7.1）无顶点缓冲、**无实例**：`DrawInstanced(6 × quad_count, 1, 0, 0)`（Metal 的
`drawPrimitives(.triangle, vertexCount: 6 × quad_count, instanceCount: 1)` / Vulkan 的
`cmd_draw(6 × quad_count, 1, 0, 0)`），`TriangleList` 拓扑，一个 quad 用 6 个顶点画两个三角形。
`gid = vertex_id / 6`、`corner01` 由 12 位查表常量 `0xB64` 解出（顺序 `(0,0),(1,0),(0,1),(1,0),(1,1),(0,1)`）：
**不得**用 `vertex_id >> 2` + `vertex_id & 3`（那是 4 顶点 strip 的映射，在 6 顶点 list 下第 2 个三角形会退化）。
`TriangleList` 只在 glyph-run 管线里合法（6 顶点/quad 自带 index 补齐）；uber-quad 仍禁止 `TriangleList`。

## 6. `RootUniform`（112 B）与 `ClipEntry`（48 B）

`RootUniform`：`frame` @ 0（32 B）+ `draw` @ 32（80 B）。三平台各一个常量槽位（D3D12 root constants `b0` /
Metal `buffer(2)` / Vulkan push constants `[0, 112)`）。

| offset | 字段               | 语义                                                                         |
|--------|--------------------|------------------------------------------------------------------------------|
| 0      | `frame.viewport`   | `(w_px, h_px, 2/w_px, 2/h_px)`                                               |
| 16     | `frame.params`     | `(scale, scroll_x, scroll_y, 0)`；`.x` 只用于 geometry 的逻辑→物理换算，`.yz` 是**合成端位移**（物理像素；滚动偏移 + 本 op 的 `TransformPalette` 节点平移，无位移时恒 0） |
| 32     | `draw.basis`       | `(m11, m12, m21, m22)`；`x' = m11·x + m21·y + tx`、`y' = m12·x + m22·y + ty` |
| 48     | `draw.translation` | `(tx, ty, 0, 0)`                                                             |
| 64     | `draw.color0`      | linear premultiplied（`Ui` 的填充色 / `Textured` 的调制色）                  |
| 80     | `draw.clip_rect`   | 该 draw 的 clip 交集 AABB（物理浮点，`x,y,w,h`）                             |
| 96     | `draw.clip`        | `.x = clip_index`（0 = 无裁剪）、`.y = instance_base`（uber-quad）/ `glyph_run_index`（glyph-run）、`.z = glyph_quad_base`（仅 glyph-run）、`.w = α_content`（组 α；1.0 = 无组，见 §6 `draw.clip.w`） |

**`draw.clip.w` × `effect_alpha[draw.translation.z].xy` 选一（`draw.translation.w`：0 = 组 α，1 = α_content）**

`FrameOp` 携带本 draw 的 effect 索引；`EffectPalette` 的 `alpha[effect]`（= 该 effect 及其全部 effect 祖先的
`alpha_local` 连乘）由合成线程取值为 `α_content`，写进本 draw 的 `draw.clip.w`。shader 用**逐图元常量**
（`nointerpolation` / `flat` 插值器）把它从顶点传到片元，在片元**最后一步**乘到 premultiplied 颜色上：

```hlsl
o.alpha = draw.clip.w * palette_alpha();                  // quad.hlsl / quad_run / geometry
return apply_gamma(color * input.alpha);                  // 片元最后一步
```

```glsl
v_alpha = root.draw.clip.w * palette_alpha();             // quad*.vert.glsl / geometry.*.vert.glsl
out_color = apply_gamma(color * v_alpha);                 // 片元最后一步
```

| 项 | 约定 |
|---|---|
| 语义 | premultiplied 颜色的**全部 4 个通道**各乘一次；不得只乘 `color0`（边框/渐变/阴影/图片调制都在同一 premultiplied 颜色里） |
| 施加点 | 顶点写入 + 片元最后一步（`clip_mask` 之后、`apply_gamma` 之内）；**位置不变**（不参与 `to_ndc`、不参与 `local_px`、不参与 clip 判定） |
| 默认值 | `RootUniform::frame` 恒写 1.0 ⇒ 无组 / 非 Windows 端（逐图元烘焙 α）的像素与引入该通道前逐字节一致 |
| 与烘焙的关系 | 同一 α 只施加一次：palette chunk（`EffectNode` 带 `EFFECT_FLAG_LAYER_PASS`）与 screen-baked chunk（`flags.ScreenBaked`：Canvas/GeometryDraw）发射期都不把 α 乘进图元颜色（α=1 发射），α 只经本通道；screen-baked chunk 的 `chunk_effect` 指向它所在的 effect 链，因此层内合成取 `α_content`、层 pass 关闭时取 `α_accumulated`，两条路径都是同一次乘法。三端同一条规则（P6a 已删除 `Capabilities::layer_pass` 平台轴） |
| 模板 | 三端同一条链：`draw.clip.w` → flat 插值器 → 片元末尾乘一次；`flat`/`nointerpolation` 保证插值不改值 |


**`frame.params.yz` = 合成端滚动偏移（B6-2）**

滚动**不重编码任何实例**：实例里的 `bounds` / `clip_rect` / `corner_radius` 全部烘焙在「滚动
容器内容空间」，滚动时 CPU 只更新 `FramePayload::scroll` 表（槽位 → 物理偏移），GPU 侧把它写进
本 op 的 `frame.params.yz`，由实例顶点 shader 在**最后一步**（`to_ndc` 之前）加到世界坐标上：

```hlsl
o.position = float4(to_ndc(world_px + (primitive_translate(p) + frame.params.yz)), 0.0, 1.0);  // quad.hlsl
o.position = float4(to_ndc(world_px + (p.translate + root.frame.params.yz), root.frame), 0.0, 1.0);  // quad.metal
gl_Position = vec4(to_ndc(apply_transform(world_px, primitive_transform(p)) + root.frame.params.yz), 0.0, 1.0);  // quad.vert.glsl
```

三条硬约束：

1. **只加在屏幕映射上**：`local_px`、`uv`、`clip_rect` 与片元侧 `clip_mask` 的判定全部留在烘焙
   坐标空间 —— 因此裁剪链（`ClipEntry` 是绝对坐标）与偏移天然一致，不需要平移裁剪表；geometry 的
   `to_ndc` 之前同样加一次 `frame.params.yz`，但 `world_px`（片元 `clip_mask` 的判定坐标）保持
   烘焙空间不变，所以层 pass 用 `view.offset` 把内容重基到层 target 时裁剪语义不受影响；
2. **一条 op 只有一个偏移**：`FrameOp::Instances.scroll` 相同的相邻 lane 段才允许合并
   （`append_segment_ops` 在槽位变化时切断合并），否则一个 draw call 会把两组偏移加到同一批顶点；
3. **hardware scissor 不参与**：`damage` 的 scissor 是屏幕空间的脏矩形（不是 op 的 clip），
   平移顶点后它仍然正确；滚动帧的 damage 取滚动容器的视口（`scroll_damage`）。

**`frame.params.yz` 的第二个分量 = 节点位置（P6b④ layout-translate 外提）**

「全部 op 都是 `Quad`/`Image`」的 chunk 把**节点在父坐标系中的位置**从图元里外提到
`TransformPalette`，图元以节点局部原点发射。槽位**逐实例**存在 `params1.y`（`0` = 无平移无缩放），
因此一条 draw call 可以覆盖多个节点原点各不相同的 chunk：录制期只把滚动偏移写进
`frame.params.yz`，节点平移由顶点 shader 从 `transform_palette` 按实例取（调色板出口与
`ClipPalette` 同口径 = 整物理像素）：

```
world_px * transform_palette[params1.y].zw
       + (transform_palette[params1.y].xy + frame.params.yz)    // 物理像素
frame.params.yz = scroll_offset(op.scroll) + view.offset        // 物理像素
```

约束与逐图元位置烘焙逐条等价：

1. **混合 kind 不外提**：含 `GlyphRun`/`Path`/`Canvas`/`Geometry`（以及 `ScreenBaked`）的
   chunk 仍把位置烘焙进图元（文本/几何的 AA 与子像素依赖烘焙；这是 P6b④ 的适用范围）；
2. **clip 留在 chunk 局部空间**：外提后 chunk 内的 `Clip` 矩形随图元一起减掉同一个节点原点，
   片元侧 `clip_mask` 的判定坐标（`quad_world_px`）不参与本通道 ⇒ 裁剪语义不变；
3. **合并规则**：`FrameOp::Instances` 在相邻段 `scroll`、`effect` **与实例 kind 集合（`kind_bit` 掩码）**
   都相同时合并（`append_segment_ops`）；槽位（节点平移）**不是**合并条件——它逐实例存在 `params1.y`
   里，所以一条 draw 只有一个 `frame.params.yz`（滚动）但可以有很多节点平移。kind 集合相同保证
   `QuadPath::select` 的 PSO 变体选择与拆分前一致（纯 Quad 段仍可进 solid/rounded/shadow 变体，
   不因混入图集图元而整段退化成 uber）。op 的 `bounds` 是**设备空间**（逐 chunk 局部包围盒 +
   该 chunk 的调色板平移的并集），因此平移变化时 op 包围盒必须重建（只重建 op，不重编码实例）；
4. **像素等价**：调色板平移在录制期按整物理像素取整（`round`），节点局部尺寸 × dpr 为整数时
   与旧「逐图元 `round((local + origin) × dpr)`」逐字节一致（golden 15 份零 diff）；
   局部尺寸 × dpr 为分数时偏差 ≤1 物理像素（AA 边），见 P6b④ 的逐块解释。


**`draw.clip.y` = `instance_base`（实例基址的唯一通道）**

uber-quad 的每个 `FrameOp::Instances { start, len }` 段都要从 `instances[start]` 起读。三个图形
API 的硬件实例基址语义**互不相同**：

| API | 参数 | 是否加到 shader 里的实例索引 |
|---|---|---|
| D3D12 | `DrawInstanced(_, _, _, StartInstanceLocation)` | **否**（`SV_InstanceID` 不含它；这正是 HLSL SM 6.8 新增 `SV_StartInstanceLocation` 的动机，见 [HLSL 提案 0015](https://microsoft.github.io/hlsl-specs/proposals/0015-extended-command-info/)） |
| Vulkan | `vkCmdDraw(_, _, firstInstance, _)` | **是**（`gl_InstanceIndex` 含它） |
| Metal | `drawPrimitives(..., baseInstance:)` | **是**（`instance_id` 含它） |

因此**三平台一律把硬件基址传 0**，段起点只经 `draw.clip.y` 进入 shader：
`instances[instance_id + uint(draw.clip.y)]`。任何依赖硬件基址的写法都会在至少一个平台上错位，
且是静默错误像素、不报 API 错误。

`ClipEntry`（P09 从 CPU `ClipChain` 转换上传；**表项 0 恒为哨兵**）：

| offset | 字段            | 语义                                         |
|--------|-----------------|----------------------------------------------|
| 0      | `rect`          | 本层 clip `x, y, w, h`（物理像素）。**恒为整数物理像素**（编码期 `roundOut` 吸附，空交集 / 零宽高写成 `w = h = 0`）；圆角项的半径按 `radius × dpr` 保持连续 `PhysicalPx` |
| 16     | `corner_radius` | `tl, tr, br, bl`（物理像素）。矩形项恒为 0，圆角项至少一角 > 0（`meta.y` 与它一一对应，debug 自检交叉校验） |
| 32     | `meta`          | `.x = parent`（0 = 无裁剪），`.y = KYTRIX_CLIP_KIND_RECT / KYTRIX_CLIP_KIND_ROUNDED`，`.zw` 保留恒 0 |

**哨兵陷阱**：CPU 表项 0 的 `aabb = [f32::MIN, f32::MIN, f32::MAX, f32::MAX]` 按其 `(x,y,w,h)` 语义算出的右/下边界是
`MIN+MAX = 0`，**不是**无穷大矩形。任何对 `clip_rect` 的算术都必须在 `clip_index != 0` 时进行；表项 0 不得被读取。

## 7. 绑定表与管线状态

| 逻辑资源                  | D3D12                                 | Metal                                      | Vulkan                                    |
|---------------------------|---------------------------------------|--------------------------------------------|-------------------------------------------|
| `instances`（128 B 步进） | SRV `t0`（`StructureByteStride=128`） | `device const GpuPrimitive* [[buffer(0)]]` | set 0 binding 0，std430 `readonly buffer` |
| `clips`（48 B 步进）      | SRV `t1`                              | `[[buffer(1)]]`                            | binding 1，std430                         |
| `glyph_runs`（40 B 步进，P2b） | SRV `t2`（`StructureByteStride=40`） | `device const GpuGlyphRun* [[buffer(3)]]` | binding 2，std430 `readonly buffer` |
| `glyph_quads`（20 B 步进，P2b） | SRV `t3`（`StructureByteStride=20`） | `device const GpuGlyphQuad* [[buffer(4)]]` | binding 3，std430 `readonly buffer` |
| `transform_palette`（16 B 步进，P6b-2c） | SRV `t4`（`StructureByteStride=16`） | `device const float4* transform_palette [[buffer(5)]]` | binding 7，std430 `readonly buffer` |
| `effect_alpha`（α 表，16 B 步进：`(α, α_content, local, linear_up)`，索引 0 = 恒等，`k+1` = effect k） | SRV `t9`（B4a） | `device const float4* effect_alpha [[buffer(9)]]`（顶点率） | binding 8，std430 `readonly buffer`（顶点率） |
| `root`（112 B）           | root constants `b0`（28 DWORD）       | `[[buffer(2)]]`                            | push constants `[0, 112)`                 |
| glyph 图集（R8，`1..=MAX_GLYPH_PAGES` 层 array） | SRV `t5`（`ViewDimension=TEXTURE2D_ARRAY`） | `[[texture(0)]]`（`texture2d_array<float>`） | binding 4（combined `sampler2DArray`） |
| image 图集（BGRA8 sRGB，`page_count` 层 array） | SRV `t6`（`ViewDimension=TEXTURE2D_ARRAY`） | `[[texture(1)]]`（`texture2d_array<float>`） | binding 5（combined `sampler2DArray`） |
| color glyph 图集（RGBA8 sRGB，`1..=MAX_GLYPH_PAGES` 层 array） | SRV `t7`（`ViewDimension=TEXTURE2D_ARRAY`） | `[[texture(2)]]`（`texture2d_array<float>`） | binding 6（combined `sampler2DArray`） |
| sampler                   | static `s0`                           | `[[sampler(0)]]`                           | 同上                                      |

三个图集 SRV 在 descriptor 表中**连续排布**且顺序固定为「单色字形（t5）→ 图片（t6）→ 彩色字形（t7）」，
shader 侧的标识符依次为 `glyph_atlas` / `image_atlas` / `color_glyph_atlas`：
D3D12 的 slot descriptor table 覆盖 `t0..=t4`（5 个 SRV：instances/clips/runs/quads/transform_palette，
`BaseShaderRegister = 0`），atlas descriptor table 覆盖 `t5..=t7`（3 个 SRV，`BaseShaderRegister = SLOT_SRVS = 5`），
layer target 在 `t8`；Vulkan/Metal 按 binding/texture 索引一一对应
（Metal 的 root uniform 占 `buffer(2)`，glyph run/quad 顺延到 `buffer(3)/(4)`，`transform_palette` 占 `buffer(5)`）。
`transform_palette` 是**逐实例顶点率**只读数据（`[f32;4]` = `(tx, ty, sx, sy)` 设备平移 + 均匀缩放，槽位 0 恒
`(0, 0, 1, 1)`）：每帧上传槽位数 `= #transform + 1`（10k Quad/Image 节点 ≈ 160 KB），**不进 per-pixel storage**，片元着色器不读它。
`AtlasKind` 的 CPU 索引（0/1/2）直接等于该顺序，三端无需额外映射表。
彩色字形图集的纹理视图**必须**声明为 sRGB（`R8G8B8A8_UNORM_SRGB` / `.rgba8Unorm_srgb` / `R8G8B8A8_SRGB`），
三个图集共享同一个 sampler；字形与彩色字形图集的页号都来自 `AtlasTile.page`（页 id 全局）。

图集是 **texture array**（D-9）：字形图集与彩色字形图集的层数 = 各自页表页数（`1..=MAX_GLYPH_PAGES`，
单页时为 1 层），layer = 图集页索引；图片的层数 = App 当前打开的
图集页数（`1..=MAX_IMAGE_PAGES`；没有图片时是 1 层的 1×1 占位数组），layer = 图集页索引。
层数**只增不减**：页数增长时数组重建为更多层且 App 重传每个已打开层；缩容会让所有窗口已有
`AtlasTile.page` 指向不存在的层，因此永不缩容。层号是**采样坐标**（`Texture2DArray.Sample` 的 z /
`texture2d_array.sample` 的 slice / GLSL `texture(sampler2DArray, vec3(uv, layer))`），不是
sampler/描述符索引 —— 因此三端都**不需要** bindless / descriptor indexing；描述符数组（bindless）
与伪数组不参与本契约。

采样器：`FILTER = LINEAR`、`ADDRESS = CLAMP_TO_EDGE`、无 mip（`LOD = 0`）、无比较、无各向异性。

### GPU 动画求值（B4a/B4b/B4c：`motion.hlsl` / `motion.metal` / `motion.comp.glsl`）

动画轨道在 GPU 上求值：CPU 合成线程只上传轨道表与 base palette / α 表，然后读回报告
（`render/motion_gpu.rs` 是布局唯一真源）。单线程 compute：D3D12 `numthreads(1,1,1)`，Metal
`threadsPerThreadgroup = (1,1,1)`，Vulkan `local_size = (1,1,1)`；dispatch 都是 `(1,1,1)`。

| 逻辑资源 | D3D12 | Metal | Vulkan |
|---|---|---|---|
| `GpuMotionTrack`（96 B 步进） | SRV `t0` | `device const GpuMotionTrack* [[buffer(0)]]` | set 0 binding 0，std430 |
| `base_palette`（16 B 步进） | SRV `t1` | `[[buffer(1)]]` | binding 1，std430 |
| `base_alpha`（16 B 步进，即 §7 的 α 表） | SRV `t2` | `[[buffer(2)]]` | binding 2，std430 |
| `alpha_pairs`（16 B 步进） | SRV `t3` | `[[buffer(3)]]` | binding 3，std430 |
| `transform_slots`（4 B 步进） | SRV `t4` | `[[buffer(4)]]` | binding 4，std430 |
| motion palette（UAV） | `u0` | `[[buffer(5)]]` | binding 5，std430 `writeonly buffer` |
| motion α 表（UAV） | `u1` | `[[buffer(6)]]` | binding 6，std430 `writeonly buffer` |
| report entries（32 B 步进，UAV） | `u2` | `[[buffer(7)]]` | binding 7，std430 `writeonly buffer` |
| report header（UAV） | `u3` | `[[buffer(8)]]` | binding 8，std430 `writeonly buffer` |
| layer α 表（16 B 步进，UAV；`(α, _, _, _)`，索引 0 = 恒等） | `u4` | `[[buffer(10)]]` | binding 9，std430 `writeonly buffer` |
| layer 变换表（16 B 步进，UAV；`(tx, ty, sx, sy)`，索引 0 = 恒等；C1c） | `u5` | `[[buffer(11)]]` | binding 10，std430 `writeonly buffer` |
| 帧常量（`now/generation/seq/count/layer_slot_count`，64 B） | root constants `b0`（16 DWORD） | `constant MotionRoot& [[buffer(9)]]` | push constants `[0, 64)` |

* 时间以 `u64` 纳秒上传；D3D12 用 fp64 拆分秒/余数（`motion_seconds`），Metal 没有 fp64，用
  「整数秒 + 余数 / 1e9」的 f32 拆分保持同一进度语义。Vulkan 不启用可选的 `shaderInt64` 特性：
  同一 96 B 布局按 uvec2 高低 32 位承载 `u64` 纳秒（std430 下与 `u64` 同偏移/同对齐），
  `motion_at_least` / `motion_minus` / `motion_plus` 做进位比较与加减，进度按
  `float(lo) + float(hi) * 2^32` 的纳秒比求值（`1e-9` 在比值里消掉）。
* 弹簧曲线（C2）：`track.curve` 是曲线码 —— `KYTRIX_MOTION_CURVE_LINEAR`（0）、
  `KYTRIX_MOTION_CURVE_EASE_OUT_CUBIC`（1）、`KYTRIX_MOTION_CURVE_SPRING_UNDER_DAMPED`（2）、
  `KYTRIX_MOTION_CURVE_SPRING_CRITICALLY_DAMPED`（3）、`KYTRIX_MOTION_CURVE_SPRING_OVER_DAMPED`（4）。`curve >= 2` 时 `track.spring = (a, b, c, d)` 是 CPU
  **解析解**在 f32 下算出的系数，GPU 只做无分支近似的代入（`motion_spring_value`）：
  欠阻尼 `1 − e^{−a·t}·(cos(b·t) + c·sin(b·t))`、临界 `1 − e^{−u}·(1 + u)`（`u = a·t`）、
  过阻尼 `1 − (a·e^{b·t} + c·e^{d·t})`。秒数按 `float(lo)/1e9 + float(hi)·2^32/1e9` 从纳秒拆出
  （`motion_elapsed_seconds`），与 CPU 侧逐位同式；`motion_curve_progress` 在 `t = 0` 精确返回 0、
  在 `elapsed >= duration`（settle clamp）精确返回 1，弹簧参数因此 **零初速、可 seek、帧率无关**。
  过冲只出现在欠阻尼的中间段，`motion_lerp` 只在 `t == 1` 返回精确终值，不做 `t > 1` 截断。
  缩放通道的输出经 `motion_scale_value`（`max(motion_lerp(from, to, progress), 0.0)`）收口：
  目标低于起点时欠阻尼过冲会让插值越过 0，scale 不得为负，报告、调色板与 layer 变换表都写收口后的值。
  三端 `motion_lerp` / `motion_round` / `motion_spring_value` / `motion_curve_progress` /
  `motion_scale_value` 由 `build.rs` 逐语句比对（`compare_motion_functions`），任一处分叉即构建失败。
* 语义：`motion_eased_progress`（tween：clamp 到 0..1、`ease_out_cubic = 1 - (1 - t)^3`）、
  `motion_curve_progress`（tween 值直通，spring 走解析式）、`motion_lerp`、
  `motion_round`（half away from zero）；平移轨道按整设备像素 `round`，缩放轨道写 `(sx, sy)`，
  α 轨道按 `alpha_pairs` 的稳定排序分区写 `(α, α_content)`。
* 报告：header `256 B`（`track_count/done/generation/seq`），之后是 `256 + 32 × track_count` 字节的
  逐轨道 entry；GPU 完成后异步回读，只有全部轨道满足 `now >= start + duration` 时 `done` 才为 1。
* layer α 表（B5）：`layer_slot_count` 个槽先被写成 `(1,1,1,1)`，然后每条形如
  `kind = 3`（`KYTRIX_MOTION_KIND_LAYER_ALPHA`）的轨道把 `motion_layer_alpha[track.slot]` 写成
  `(曲线值 / track.divisor)` 四分量；层合成 quad 用 `layer.alpha_slot`（1 基，0 = 无动画）索引该表，
  因此组 opacity 动画只改 GPU 表、不重发射层内容。`track.divisor` 是交棒瞬间的动画通道 α
  （`MotionBinding::LayerAlpha::local`），倍率与 CPU 权威的 `effect.local = 样式基础 α × 通道 α` 同口径。
  `kind = 3` 的 α 轨道同时按 `alpha_pairs`（只带 `KYTRIX_MOTION_ALPHA_WEIGHT`）缩放层子树在 α 表的
  累乘分量，供「层 pass 关闭 ⇒ 逐图元 α 回退」路径使用；层 pass 打开时内容读 `α_content`，不受影响。
* layer 变换表（C1c）：`kind = 4`（`KYTRIX_MOTION_KIND_LAYER_TRANSFORM`）的轨道按 `channel`
  （`track.channel`：0 = translate，1 = scale）更新层变换表；`track.from.w` / `track.to.w` 携带该层的
  复合偏移 `(pivot_device − shift)`，写表公式为
  `tx = offset.x × (1 − sx) + t.x`、`ty = offset.y × (1 − sy) + t.y`（`t` = 逐帧 `round` 的平移，`s` = 逐帧缩放；
  translate 轨道的 `s` 与 scale 轨道的 `t` 取 `base_palette[slot]`）。同一槽位的 translate + scale 两条轨道在
  单线程 compute 内合并后只写一次；表槽位先用 `track.slot` 的调色板基值兜底，索引 0 每帧写恒等。
  层合成 VS 只在 `alpha_slot.y > 0` 时读表，因此无交棒帧不依赖该表内容；`kind = 4` 的报告 entry 把
  `pad0` 写成 `channel`，CPU 端据此把值归入 `translates` / `scales`（catch-up/done 与既有交棒链路同口径）。
* Metal 产物是 `motion.metallib`（`build.rs` 的 `METAL_LIBS`），入口 `cs_main`；compute PSO 从该
  metallib 加载，`cs_main` 也写 α 表，因此同一帧的 `palette_alpha` 读到的是求值后的 α。
* Vulkan 产物是 `motion.cs.spv`（`build.rs` 的 `VULKAN_ENTRIES`），入口 `main`；compute 与图形
  共用一次提交：dispatch 之后 `COMPUTE_SHADER → VERTEX_SHADER` 屏障保证本帧 VS 读到求值后的
  palette/α，`COMPUTE_SHADER → HOST` 屏障 + host-visible report 缓冲保证回读可见。
* Metal 的 α 表以 `device const float4* effect_alpha [[buffer(9)]]` 进顶点着色器，与 D3D12 `t9`
  同语义：`draw.clip.w × lerp(effect_alpha[draw.translation.z].x, .y, draw.translation.w)`；
  Vulkan 走 `common.glsl` 的 `EffectAlpha` storage buffer（`binding = 8`）与 `float palette_alpha()`，
  全部 quad/geometry VS 都乘一次（`v_alpha = root.draw.clip.w * palette_alpha();`）。
  Metal 的 `inline float palette_alpha` 与 D3D12 的 `float palette_alpha()` 是同一函数体。

管线状态：

* **uber-quad**：拓扑 **`TriangleStrip`**、**4 个顶点**、**`cull = NONE`**、无 index 缓冲、无深度/模板、MSAA 关闭。
  `TriangleList` 只会画出 4 个顶点中的一半（缺 index 缓冲补齐 6 顶点），**不得**使用。
* **glyph-run（P2b）**：拓扑 **`TriangleList`**、**每 quad 6 个顶点**（`6 × quad_count`）、**1 个实例**、
  `cull = NONE`、无 index 缓冲、无深度/模板、MSAA 关闭；与 uber-quad 共用 root signature / descriptor 表 /
  blend / RT 格式，只换 VS/PS（`vs_run` / `ps_run`）与拓扑。
* **geometry**：拓扑由 `GeometryDesc.topology`（`TriangleList` / `TriangleStrip`）决定，`cull = NONE`，无深度/模板，
  MSAA 关闭；顶点布局见下。
* 两者的 scissor 都由 damage 收口；`FrameOp` 顺序即绘制序；glyph-run 的 `FrameOp::GlyphRun` 与
  `FrameOp::Instances`/`Geometry` 按同一顺序插入，**不得**把字形批次挪到其它 op 之前或之后。

geometry 顶点布局（P02 §9.4 冻结）：

| pipeline             | stride | 布局                                                    |
|----------------------|--------|---------------------------------------------------------|
| `Ui`                 | 12 B   | `position: float2`（逻辑像素）+ `coverage: float`（到形状边界的**有符号距离**，逻辑像素，负 = 内部） |
| `Textured { atlas }` | 16 B   | `position: float2` + `uv: float2`（归一化到对应图集页） |

`Ui` 的解析 AA（R05-6）：网格沿形状边界向外扩约 1 物理像素并携带覆盖率距离，片元
`aa_coverage(coverage × DPI)` 得到覆盖率 —— **不依赖 MSAA**（三后端一致，无 multisample 目标 /
resolve 附件）。`Textured` 没有覆盖率属性，其顶点写 `KYTRIX_AA_INSIDE` 让覆盖率为 1。

**覆盖率网格契约（AR2 P2-③，应用侧必须满足）**：顶点携带的是**单个标量**有符号距离，
因此每顶点只能表达一个梯度方向。要让 AA 带宽恒为 1 px、且不出现「尖角削角 / 共享边双重混合」，
应用生成的覆盖率网格必须满足：①距离场沿法向 **|∇d| = 1**（线性近似，禁止在 AA 带内插值非线性
距离）；②AA 带三角形**互不重叠**（相邻三角形共享边时覆盖率只由一侧写入，否则 0.5 ⊕ 0.5 = 0.75
出现暗线）；③尖角处按 Skia `GrAATriangulator` 的做法为每条边生成独立外扩三角形（顶点携带不同
覆盖率），而不是复用同一个顶点标量。引擎**不做** tessellation；不满足上述条件的网格不会报错，
只会出现上面列出的走样。这与「与 Skia 的 AA 三角化一致」的旧表述不同：Skia 在 CPU 侧完成了
三角化 + 覆盖率顶点生成，本引擎把它交给应用。

### `GeometryDraw.range`（E4：CPU 侧索引子区间）

`GeometryDraw.range` 是**索引元素**的半开区间（与 `IndexType` 无关；`TriangleStrip` 同样按索引计），
**只在 CPU 侧裁剪，不进 `GpuPrimitive`、不改本文件任何字节布局或 shader 源**：

| 项         | 契约                                                                                                                                                                                                                   |
|------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 整份       | `0..u32::MAX`（`GeometryDraw::full`）。用哨兵而不是 `0..index_count`：几何可被 `update_*` / `truncate_geometry` 改变长度，真正的上界在绘制期裁剪                                                                        |
| 空绘制     | 空区间 / `start >= end` / `start >= index_count` ⇒ 无 op、无 damage、无 draw call                                                                                                                                     |
| 越界       | `end > index_count` 的一端 **clamp**（几何可能被 `truncate_geometry` 变短，不报错）；越界不产生越界读                                                                                                                 |
| 三角形对齐 | `TriangleList` 的 range 两端**向下**对齐到 3 的倍数（起点向下取整、长度向下取整；起点不在三角形边界时最多多画起点之前的 2 个索引，不会漏画、不会错位）；块边界也是 3 的倍数，因此逐块绘制与单次 `DrawIndexed` 画整段等价。`TriangleStrip` 是单块拓扑，不截断                                                                    |
| 块求交     | 引擎把 range 与 4096 B 页级上传的**块表**求交，逐块产出 op（块间顺序 = 索引顺序）；`first_index` / `index_count` 是**索引缓冲里的绝对索引区间**                                                                         |
| 三端一致   | 三端 `DrawIndexed` 只消费裁剪后的区间（`GeometryDrawGpu::draw_indexed` 是唯一入口，参数由纯函数 `draw_indexed_params` 推导并单测）：D3D12 / Vulkan 直接给 `first_index`，Metal 的 `indexBufferOffset` = `first_index × index_type.size()`；vertex offset / base vertex 恒 0 |
| 错误       | 区间越过**已上传**的索引数是引擎内部不变量被破坏 ⇒ `EngineError::GeometryRegister`（不静默越界读）；应用侧越界按上表 clamp                                                                                            |

块大小（`GEOMETRY_CHUNK_INDICES = 12288` 索引）是引擎内部策略（主设计 §5.5），应用不可见、本文件
也不暴露。视觉回归（I8）必须覆盖「同几何、不同 range」的 case：可见三角形集合变化 ⇒ 像素快照变化。

### 呈现色彩空间（R06-10）

引擎只产出一件事：**sRGB 编码的 8-bit RGBA**（`apply_gamma` 恒等，编码由 sRGB 渲染目标完成一次）。
呈现面必须**显式声明**它是 sRGB / Rec.709，决定点在共享层 `render/colorspace.rs`：

| 平台 | 显式声明 | API |
|------|----------|-----|
| Windows | `DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709` | `IDXGISwapChain3::SetColorSpace1`（+ `CheckColorSpaceSupport`） |
| macOS | `kCGColorSpaceSRGB` | `CAMetalLayer.setColorspace` |
| Linux | `VK_COLOR_SPACE_SRGB_NONLINEAR_KHR` | surface format 筛选 + `VkSwapchainCreateInfoKHR::imageColorSpace` |

三端不得各自决定；HDR（`G2084_NONE_P2020` / `extendedRange`）**显式不支持**：接入时需要新增
`PresentedColorSpace` 变体并让三端的 `match` 逐端处理（渲染目标格式、混合空间、背景色绝对值、
图集纹理格式都要重估）。

### glyph-run 管线（P2b：实例 = run，quad 走存储缓冲）

文本不再压成 128 B `GpuPrimitive` 实例：CPU 编码为「run 头 + 紧凑 quad」两块存储缓冲，draw 以
`FrameOp::GlyphRun { run, quad_base, quads, bounds, scroll }` 为单位（**一个 run = 一个 draw call、1 个实例**）。
`instances` / `clips` / `GpuPrimitive` 的 128 B 布局**不变**，非文本图元仍走 uber-quad。

**`GpuGlyphRun`（40 B，`#[repr(C)]`，无隐式 padding）**

| offset | 字段        | 语义 |
|--------|-------------|------|
| 0      | `color`     | `[f32; 4]` linear premultiplied（= 旧实例 `color0`；颜色图集分支不乘它） |
| 16     | `clip_rect` | `[f32; 4]` 该 run 的 clip 交集 AABB（物理浮点，`x,y,w,h`；无裁剪 = `[MIN,MIN,MAX,MAX]`） |
| 32     | `meta`      | `uint2`：`.x` 的 bits 0..15 = `clip_index`（0 = 无裁剪）、bits 16..23 = `clip_depth`、bits 24..31 = flags（保留恒 0）；`.y` 的 bits 0..15 = `quad_count`、bits 16..31 保留恒 0 |

三端结构体字段名与字段类型一致（`build.rs` 校验字段集、逐字段类型，以及 `Σ 字段宽度 == Rust GLYPH_RUN_BYTES/GLYPH_QUAD_BYTES` 与数组步进对齐）：`color_lo/color_hi/clip_lo/clip_hi` 各是 `float2`/`vec2`，`meta` 是 `uint2`/`uvec2`。
必须拆成两分量成员：`float4`/`vec4` 的 16 B 对齐会让 Metal 的 `sizeof` 补到 48、让 std430 数组步进补到 48，
而 2 分量成员把结构体对齐压到 8 B，三端步进都精确等于 40 B。Rust 侧 `size_of == 40` 与
`offset_of(color/clip_rect/meta) == 0/16/32` 是编译期断言。

**`GpuGlyphQuad`（20 B，`#[repr(C)]`，无隐式 padding）**

| offset | 字段       | 语义 |
|--------|------------|------|
| 0      | `x`, `y`   | `f32`，**吸附到整数物理像素**的 quad 左上角（与旧实例 `bounds.xy` 逐位相同） |
| 8      | `uv`       | `[u16; 4]` = `(u0, v0, u1, v1)`，量化到 `1/KYTRIX_GLYPH_UV_UNITS = 1/2048` 的梯级（图集 tile 的 UV 恒为该梯级上的精确值；编码期 debug 断言逐位可还原） |
| 16     | `wh_page_flags` | `u32`：bits 0..7 = `w`（物理像素宽）、bits 8..15 = `h`、bits 16..23 = `page`（图集页号 = texture array 层号）、bits 24..31 = `flags`（bit0 = `KYTRIX_GLYPH_QUAD_FLAG_COLOR`，其余位保留恒 0） |

shader 侧的字节视图是 5 个 32-bit 槽位（`float x; float y; uint uv01; uint uv23; uint wh_page_flags;`），
`uv01 = u0 | v0<<16`、`uv23 = u1 | v1<<16`、`wh_page_flags = w | h<<8 | page<<16 | flags<<24`；
三端都用整数移位解码，**不得**用位重解释（`asuint`/`bitcast`/`floatBitsToUint` 全在 §9 禁止项内）。

**VS 解析**：`run = glyph_runs[uint(draw.clip.y)]`、`gid = vertex_id / 6`、
`quad = glyph_quads[uint(draw.clip.z) + gid]`（`draw.clip.z` = `FrameOp::GlyphRun.quad_base`，逐 draw 常量；
run 头**不存**绝对 quad 偏移，因此 arena 压实不需要改写 run 头）。几何/UV/夹紧公式与 uber-quad 的
Glyph 实例路径逐字相同：`pad = 0`、`size = vec2(w, h)`、`run_clip = vec4(clip_lo, clip_hi)` 按 `clip_index != 0` 夹紧、
`uv_t` 按未夹紧四边形求比例、`local_px = world_px − (origin + size/2)`、
`o.position = to_ndc(world_px + frame.params.yz)`。

**PS 取数**：`run = glyph_runs[flat run]`、`quad = glyph_quads[flat quad_index]`；
`half_size = max(quad.size, 0) × 0.5`、`world_px = local_px + quad.origin + half_size`、
单色字形 `color = vec4(color_lo, color_hi) × glyph_atlas.Sample(uv, page).r`、彩色字形 `color = vec4(texel.rgb×texel.a, texel.a)`、
再 `× clip_mask(world_px, clip_index, clip_depth)`。这条取值链与 128 B 路径**逐位等价**（P2b 的 Windows WARP
A/B 逐字节一致门禁），所以 `run.color_lo/color_hi`、`run.clip_lo/clip_hi` 与 `clip_depth` 必须由 CPU 从同一份 resolved 值写入，
不得在 shader 里重新推导。**P5 起** `clip_index == 0` 或 `clip_depth <= 1` 的 run 走 `ps_run_interp`（片元不再读 run 头/quad，
只读单条 `ClipEntry`，见下方「text run 插值器 PSO」），`clip_depth > 1` 的 `ClipBaked` run 仍走上面这条 `ps_run` 链。

**上传语义**：`FramePayload` 分三条 arena（instances / runs / quads）各自只发变更区间（`changes()` /
`changes_runs()` / `changes_quads()`），稳定帧不重发未变更 run 的 quad；压实（compaction）会重排三条 arena
并同步更新 `LaneSegment` 的 `run_start/quad_start`，`FrameOp` 的 `run/quad_base` 随之重建，run 头内容不变。
一个 lane 的字形 quad 在其 run 顺序里连续，`quad_count` 之和 = lane 的 quad 段长度（`self_check` 断言）。

**门禁**：`RenderStats.glyph_runs/glyph_quads`、`FrameProfile.glyph_runs/glyph_quads/glyph_run_bytes_uploaded/glyph_quad_bytes_uploaded`
必须上报；WARP 离屏上传探针两行 `E8b_upload_warp`（1k 文本 / 19k 字形）与 `E8b_upload_warp_2k`（2k 文本 / 36k 字形）
要求 `instances == runs`（字形不再进 128 B 实例）、`glyph_runs`/`glyph_quads` 为场景精确值、`glyph_quad_bytes == 20 × quads`、
且 `uploaded_bytes == runs×40 + quads×20 + geometry`（整数精确相等）；整帧上传 ≤ 0.8 MB。

### 离屏层合成（P4b 起 D3D12，P6a 起三端：`layer.hlsl` / `layer.metal` / `layer.vert.glsl`+`layer.frag.glsl`）

离屏层的主 pass 合成 quad 是**独立的 PSO**，与 uber-quad 共用投影部分（三端各自绑定），只多两项：

| 逻辑资源 | D3D12 | 说明 |
|---|---|---|
| `layer`（96 B） | root constants `b1`（24 DWORD，root parameter 3） | `rect = (x0, y0, x1, y1)` 设备像素的绝对目的矩形；`params = (α_composite, 0, 0, clip_kind)`；`clip_rect = (x0, y0, w, h)` 设备像素；`clip_radius = (r0, r1, r2, r3)`；`transform = (tx, ty, sx, sy)` 设备像素的枢轴补偿平移 + 组动画平移 + 合成缩放（§3.3.4 契约③）；`alpha_slot`（第 21 word）（`float4`/`vec4`，`.x` = layer α 表槽位，`.y` = layer 变换表槽位（C1c 复用，0 = 无动画），`.zw` 保留恒 0） |
| layer α 表（16 B 步进，索引 0 = 恒等，`k+1` = 层 effect k） | SRV `t10`（B5） | 组 α 动画的唯一施加点：合成 PS 输出 `α = layer.params.x × layer_alpha[alpha_slot.x].x`（`alpha_slot.x == 0` 时不读表，恒 1） |
| layer 变换表（16 B 步进，`(tx, ty, sx, sy)`，索引 0 = 恒等；C1c） | SRV `t11`（root parameter 7） | 组 translate/scale 交棒的唯一施加点：`alpha_slot.y > 0` 时 VS 用 `layer_transform_table[alpha_slot.y]` 替代根常量 `transform`（否则用 `transform`）；索引 = 调色板 transform 槽位，表由 GPU compute 每帧重写（见 GPU 动画求值 §`kind = 4`） |
| layer target（BGRA8 sRGB，1 层） | SRV `t8`（`Texture2D`，root parameter 4 的 1 条描述符表） | 层内容已 premultiplied；`layer_target : register(t8)` |
| 投影 | root constants `b0`（既有 28 DWORD） | 只读 `frame.viewport`，`to_ndc` 与 uber-quad 同一份数学 |

* 拓扑 `TriangleStrip`、4 顶点、`cull = NONE`、无 index 缓冲、无深度/模板、MSAA 关闭，RT 格式与主 pass 相同（`B8G8R8A8_UNORM_SRGB`）。
* **UV V=0 在 target 顶部**：`uv = corner`，`corner.y = 0` 是目的矩形上边；纹理原点左上、v 向下，**采样处只翻一次、shader 内不二次翻转**。
* **α 只乘一次**：`out = apply_gamma(texel * (layer.params.x × layer_alpha[alpha_slot.x].x))`；层内容在层 pass 里已按组内 α 预乘，合成 quad 不再施加层内或逐 chunk 的量。组 opacity 动画只写 layer α 表（B5），`params.x` 仍是交棒时烘焙的合成 α。
* **采样不乘 `color0`、不做圆角几何**：圆角 AA 由 `ClipPalette` 的单条 `ClipItem`（`layer.clip`）在合成 PS 施加**一次**；`clip_kind = 0` 无裁剪 / `1` 矩形 / `2` 圆角（`aa_coverage(sd_rounded_rect)`），层组自身的 clip 只在这里出现。
* **transform 只施加一次**：顶点 = `lerp(rect.xy, rect.zw, corner) × transform.zw + transform.xy`。`sx/sy` 是层组合成缩放（`TransformPalette[layer.transform]` 的缩放分量，§3.2.4「scale 的唯一施加点」），**层 target 分辨率与桶与 scale 无关**；`tx/ty` = 枢轴补偿 `(pivot_device − shift) × (1 − sx)` + `TransformPalette[layer.transform]` 的平移分量（组 translate 的设备像素整数值；`shift` = 该层 target 在父 target 内的设备原点，根层为 0）。pivot 来自层组的布局原点 / 弹层枢轴 / 弹层×动画缩放按仿射复合后的等效枢轴（逐轴 `pivot_axis = residual_axis / (1 − s_axis)`，非均匀层缩放同样成立），**由 `Palettes` 在 CPU 侧算好**。`sx == sy == 1` 且平移分量为 0 时 `tx == ty == 0`，合成顶点与未缩放路径逐字节一致；**组 translate 与 scale 各只施加一次**（内容不烘焙，层 target 只随内容 bounds 换桶）。
* **层变换表（C1c）是根常量 `transform` 的唯一替代源**：`alpha_slot.y == 0` 时不读表、VS 用根常量；`alpha_slot.y > 0` 时 VS 用表的 `(tx, ty, sx, sy)`（同一公式、同一顺序：`lerp(rect.xy, rect.zw, corner) × zw + xy`），**VS/PS 对 `alpha_slot` 的解析一致**：VS 只读 `.y`（变换槽位），PS 只读 `.x`（α 槽位），两分量互不干扰。表内容由 GPU compute 用 `offset × (1 − sx) + transform` 写入，`offset` = `(pivot_device − shift)`（与 CPU `layer_composite_words` 的枢轴补偿同口径），所以 GPU 帧与 CPU 权威帧逐位等价；`alpha_slot.y` 由 `LayerOp::transform_slot()`（交棒标记 ∩ 调色板 transform 槽位）编码。
* 层 target 的物理尺寸 = `ceil(bucket × dpr)`，设备原点 = `floor(bucket_origin × dpr)`；`bucket` 是**层组绝对设备 bounds** 的 64 px 逻辑桶，目的矩形直接等于该物理区（1:1 采样，无额外缩放）；缩放只进顶点，采样率不变。

`layer` 逻辑块在另外两端的位置（P6a 起三端同语义，只有绑定位置不同）：

| 逻辑资源 | Metal | Vulkan |
|---|---|---|
| `layer`（96 B） | `constant LayerUniform& layer [[buffer(5)]]`（vs + ps，`setVertexBytes`/`setFragmentBytes`） | push constant `LayerPush` = `FrameUniform` 32 B + `LayerUniform` 96 B = **128 B**（`VkPushConstantRange.size = 128` = Vulkan 保证的 `maxPushConstantsSize` 下限） |
| layer α 表（16 B 步进，索引 0 = 恒等） | `device const float4* layer_alpha [[buffer(6)]]`（ps） | set 1 binding 9，std430 `readonly buffer`（ps；set 1 = 主帧描述符集） |
| layer 变换表（16 B 步进，索引 0 = 恒等） | `device const float4* layer_transform_table [[buffer(11)]]`（vs） | set 1 binding 10，std430 `readonly buffer`（vs；set 1 = 主帧描述符集，与 compute 的 set 0 binding 10 同一逻辑资源） |
| layer target（BGRA8 sRGB，1 层） | `texture2d<float> layer_target [[texture(3)]]` + `atlas_sampler [[sampler(0)]]` | `set = 0, binding = 7` 的 `sampler2D layer_target`（每 target 一个 descriptor set，随 target 重建更新；合成后必须重绑主 set 0） |
| 投影 | 复用 `constant RootUniform& root [[buffer(2)]]` 的 `root.frame`（`to_ndc` 与 uber-quad 同一份数学） | `LayerPush.frame`（`KYTRIX_LAYER_PUSH` 分支的 `to_ndc`） |

* **`LayerPush` 的 128 B 是硬上限，不得增长**：块内 8 个成员必须全是 4 分量（`FrameUniform` 的 2 个 `vec4` + `rect`/`params`/`clip_rect`/`clip_radius`/`transform`/`alpha_slot`），std430 下块大小恰好 128 B。任何标量 + `vec3` 尾巴（旧 `float alpha_slot; vec3 alpha_pad;`）都会让 `vec3` 按 16 B 对齐跳到 offset 128、块涨到 140 B（结构体尺寸 144 B），在 `VkGraphicsPipelineCreateInfo` 触发 `VUID-VkGraphicsPipelineCreateInfo-layout-10069`（VS/PS 各一次）。`shader_contract` 按真实 std430 成员偏移解析并断言块 ≤ 128 B（构建期 `build.rs` 同一函数复检），`layer_uniform_dwords = 24` 的 CPU 编码与该块逐 word 对齐。

* 三端入口：D3D12 `vs_layer`/`ps_layer`（`layer.hlsl`）、Metal `vs_layer`/`ps_layer`（`layer.metal`）、Vulkan `layer.vert.glsl`/`layer.frag.glsl`（产物 `layer.vs.spv`/`layer.ps.spv`）；三者共享同一份 `LayerPlan` 与同一份 `layer_composite_words`（24 word）CPU 侧编码。
* Metal 的 `to_ndc` 带 y 翻转（y-up NDC），Vulkan/D3D12 是 y-down；**UV 三端都是 `uv = corner`**（target 顶部 = v 0），因此合成路径不存在第二次翻转。

### solid 快路径 PSO（P3c，`quad.hlsl`）

`solid / borderless / unrounded / unclipped` 的 `kind = 0` Quad 批次走**独立 PSO**（入口 `vs_quad_solid` /
`ps_quad_solid`，D3D12 产物 `quad_solid.vs.dxil` / `quad_solid.ps.dxil`）。与 uber-quad 的差别**只在片元取数**：

| 项 | uber-quad（`vs_main`/`ps_main`） | solid 快路径（`vs_quad_solid`/`ps_quad_solid`） |
|---|---|---|
| bounds | VS 从 `instances[i]` 读（顶点率，每 quad 1 次） | 同（顶点率，不是逐像素） |
| 片元读实例 SRV | 每像素 1 次 `instances[flat instance]`（128 B） | **0 次**：`local_px` 插值、`half_size`/`color`/`alpha` 全 `nointerpolation` |
| 片元读 clip 链 | `clip_mask` 最多 9 × 48 B | **不做**（批次要求 `params1.x == 0`） |
| 数学 | `kind==0` 分支：`sd_rounded_rect`（radii=0）+ `aa_coverage` + `gradient_eval`（NONE）+ 可选边框环 | 同一份 `sd_rounded_rect`（radii 恒 0）+ `aa_coverage`；**无**边框/渐变分支 |
| 输出 | `apply_gamma(fill × coverage × clip_mask × alpha)` | `apply_gamma(color × coverage × alpha)`（clip_mask ≡ 1 已省） |

* **选择条件（CPU 侧，`render/windows/compositor/record.rs`）**：整段 `FrameOp::Instances` 的每个实例都满足
  `(params1.z & 0xFF) == KIND_QUAD`、`params1.x == 0`（无 clip 链）、`params0.x <= 0`（无边框）、`params0.z == GRADIENT_NONE`、
  `corner_radius == (0,0,0,0)`。不满足则整段回退 uber-quad（**不拆条**，draw 数不变）。
* **平台轴**：P3c-1 只在 Windows/D3D12 启用 solid / quad_clip PSO（`AD-054`）；mac/Linux 自 **P6a** 起同批启用 `quad_solid` PSO（Metal 入口 `vs_quad_solid`/`ps_quad_solid`，Vulkan 产物 `quad_solid.vs/ps.spv`），
  三端走同一份批次分类（`render/batch.rs` 的 `QuadPath::select`）。片元取数模型对三端的 `ps_main` 仍按本文件 §6
  的 128/560 B/px 基线断言；五个 PSO 变体的入口取数由 `shader_contract` 的 `every_pso_variant_is_landed_on_all_three_backends` 逐端断言。
* **像素等价**：两套 PSO 的 `SV_Position`、`local_px` 插值、`half_size = max(bounds.zw,0)×0.5` 与 `aa_coverage`
  的梯度输入逐位相同，因此 solid 批次与 uber-quad 的 solid 分支**逐字节一致**（WARP 逐像素门禁）。
* **bytes/px 账本（P1-1 修复：当前值 / 设计目标分列）**：逐像素取数按 **该变体自己的入口函数实测推导**
  `当前值 = 实例 SRV 读 × 128 + 本通道 clip 读 × 48 + 插值基价 8`，不再对非 Solid 直接取常量。**设计目标**仍是
  §3.5.3 的「插值基价 8 + Σ 通道」：`bytes_px(solid) = 8`、`bytes_px(rounded) = 8 + 24 = 32`、
  `bytes_px(shadow) = 8 + 40 = 48`、`bytes_px(clip) = 8 + 56 = 64`（`ClipEntry` 48 B + 8 B 余量）；
  **任一 PSO 变体 ≤ 68 B/px**。

  | 变体 | 当前入口（源码静态实测） | 当前 bytes/px | 设计目标 | 落地状态 |
  |---|---|---|---|---|
  | solid | `ps_quad_solid`：0 次实例 SRV、0 次 clip、基价 8 | **8** | 8 | Landed（三端：D3D12 / Metal / Vulkan） |
  | rounded | `ps_quad_rounded`：0 次实例 SRV、0 次 clip、基价 8（local_px 插值，其余 nointerpolation） | **8** | 32 | Landed（三端：D3D12 / Metal / Vulkan） |
  | shadow | `ps_quad_shadow`：0 次实例 SRV、0 次 clip、基价 8 | **8** | 48 | Landed（三端：D3D12 / Metal / Vulkan） |
  | clip | `ps_quad_clip_interp`（Windows）：0 次实例 SRV + 单条 `ClipEntry` 48 + 插值基价 8 = 56；`quad_clip` 回退（渐变/纹理单条）仍是 128 + 48 = 176；ClipBaked 回退仍是 9 × 48 = 432（560） | **56** | 64 | Landed（三端：D3D12 / Metal / Vulkan 实例插值器） |
  | text_run | `ps_run_interp`（Windows）：0 次实例 SRV / 0 次 run 头 / 0 次 quad + 单条 `ClipEntry` 48 + 插值基价 16（local_px 8 + uv 8）= 64；clip0 的 run 批次 16；`quad_run` 回退 40 + 20 + 48 = 108；ClipBaked 回退 40 + 20 + 9 × 48 = 492 | **64** | 64 | Landed（三端：D3D12 / Metal / Vulkan run 插值器） |

  账本由 `shader_contract` 的 `variant_entry_loads` 实测推导（`PSO_VARIANT_LEDGER` 注册当前值），三条门禁：
  ① 注册值与实测漂移即红（例如 `ps_quad_rounded` 多读一次实例 ⇒ rounded 136）；② 状态不是 Landed 的变体必须
  `当前值 > 目标`（「未落地却声称达标」也红）；③ Landed 变体必须 `当前值 ≤ 目标`。
* **门禁**：`shader_contract` 的 `PsoVariant` 账本断言（当前值 8/8/8/56/64、目标 8/32/48/64/64）+ solid/rounded/shadow/text_run
  片元 0 storage 读的源码静态断言 + 反向门禁（`ps_quad_rounded` / `ps_quad_shadow` / `ps_quad_clip_interp` / `ps_run_interp`
  多读一次实例或 run 头即红，clip = 184、text_run = 104 超 64）；`gpu_gate`
  的 `solid`/`rounded`/`shadow`/`text_run` 4K 场景在 WARP 上分别 ≤1.1× 同覆盖 `quad`/`rounded_uber`/`shadow_uber`/`text_run_uber` 场景。

### 三端同批的变体入口（P6a，`AD-054`）

五个 PSO 变体自 **P6a** 起三端同批：

| 变体 | D3D12 入口（`quad.hlsl`） | Metal 入口（`quad.metal`） | Vulkan 产物（`build.rs`） |
|---|---|---|---|
| solid | `vs_quad_solid` / `ps_quad_solid` | `vs_quad_solid` / `ps_quad_solid` | `quad_solid.vs.spv` / `quad_solid.ps.spv` |
| rounded | `vs_quad_rounded` / `ps_quad_rounded` | `vs_quad_rounded` / `ps_quad_rounded` | `quad_rounded.vs.spv` / `quad_rounded.ps.spv` |
| shadow | `vs_quad_shadow` / `ps_quad_shadow` | `vs_quad_shadow` / `ps_quad_shadow` | `quad_shadow.vs.spv` / `quad_shadow.ps.spv` |
| clip（单条回退） | `vs_main` / `ps_quad_clip` | `vs_main` / `ps_quad_clip` | `quad.vs.spv` / `quad_clip.ps.spv` |
| clip（实例插值器） | `vs_quad_clip_interp` / `ps_quad_clip_interp` | `vs_quad_clip_interp` / `ps_quad_clip_interp` | `quad_clip_interp.vs.spv` / `quad_clip_interp.ps.spv` |
| text_run | `vs_run_interp` / `ps_run_interp` | `vs_run_interp` / `ps_run_interp` | `quad_run_interp.vs.spv` / `quad_run_interp.ps.spv` |

* **绑定布局三端不变**：实例 / clip / run / quad 的槽位与图集绑定沿用 §6/§7 —— Metal 的 `buffer(0..4)` / `texture(0..2)` / `sampler(0)` 与 Vulkan 的 binding 0..6 一个字节都不改，新 PSO 只换入口函数（例如 `ps_quad_solid` 的片元不读任何 storage buffer）。
* **批次分类单一真源**：`render/batch.rs` 的 `batch_draw_flags` / `run_is_interp` / `QuadPath::select`（solid → rounded → shadow → clip_interp → quad_clip → uber）由 D3D12 / Metal / Vulkan 三个录制器共用；整段回退、不拆条，命中数进 `RenderStats.{solid,rounded,shadow,clip_interp,text_run}_draws` 与 `FrameProfile`。
* **像素等价**：三端变体的 VS 都按顶点率读同一份 `GpuPrimitive`，PS 的 `local_px` 插值、`half_size = max(bounds.zw,0)×0.5`、AA 梯度输入与 uber 分支逐位相同 ⇒ 每个变体批次与其 uber 批次逐字节一致（逐端 golden 在 `tests/golden/{warp,metal-real,lavapipe}`）。
* **取数门禁**：`shader_contract` 的 `every_pso_variant_is_landed_on_all_three_backends` 逐变体比对 HLSL / MSL / GLSL 的片元入口取数（实例 SRV / run 头 / quad / clip 通道 / 插值字节），任一端多读一次即红。
### clip 变体 PSO（P3c-1b，`quad.hlsl`）

CPU 侧在编码期把 op 的整条 clip 链**预合成为单条** `ClipEntry`（纯矩形取交是精确的；单条圆角项按「保守矩形 + 逐角半径」吸附，
不可能安全表达的链回退 `ClipBaked` 走 `ps_main` 的逐条链）。预合成后需要一个只读**一条** `ClipEntry` 的片元变体：

| 项 | 约定 |
|---|---|
| 入口 | `vs_main` + `ps_quad_clip`（先 `shade_primitive` 出颜色，再乘 `clip_item_mask(world_px, clip_index)`），独立 `quad_clip` PSO；**P5 起只是渐变/纹理批次的回退**（Quad 恒等批次走插值器，见下节） |
| 选择条件 | 该 `FrameOp::Instances` 批次的**每个实例** `params1.w <= 1`（`0` = 无裁剪、`1` = 单条预合成）；任一实例 `params1.w > 1`（`ClipBaked`）整段回退 `ps_main` 的逐条链 |
| 取数 | `clip_item_mask` **只读 1 条** `ClipEntry`（48 B）：矩形项 = 像素精确 scissor，圆角项 = 一次 `aa_coverage(sd_rounded_rect)`；**不循环、不读 `meta.x`（parent）** |
| 方角 AA | 预合成条目每个角的半径单独给出：半径 > 0 的角走 `aa_coverage(sd_rounded_rect)`；半径 = 0 的角（被矩形 clip 切直的边）走 `clip_rect_scissor` 的**整数像素判定**（`floor(world_px)` 落在 `rect` 内），与旧链「矩形 scissor × 圆角 AA」在该角**逐像素相同**——SDF 在 90° 角会把梯度当 √2，不能用于方角 |
| 预合成标记 | `ClipEntry.meta.z` 的 bit0 = `rounded_approximate`（`r - min(dx, dy) ≤ 1 px` 的保守吸附，触发时该条条目与旧逐条链的像素差 ≤1 px）；`meta.z` 其它位恒 0，`meta.w` 恒 0 |
| 像素等价 | `params1.w <= 1` 的实例在 `ps_main`（逐条链，链长 ≤1）与 `ps_quad_clip` 下**逐字节相同**（WARP A/B：单条圆角、直边切割、嵌套矩形）；`ClipBaked` 批次仍走 `ps_main`，与旧链逐字节一致（WARP A/B：多层圆角嵌套） |
| 平台轴 | 三端启用 `quad_clip` PSO（P6a）：D3D12 `quad_clip.vs/ps.dxil`、Metal `vs_main`+`ps_quad_clip`、Vulkan `quad.vs.spv`+`quad_clip.ps.spv`。分类顺序 solid → rounded → shadow → clip_interp → quad_clip → uber，整段回退不拆条 |
| bytes/px | clip 通道 = **1 × `ClipEntry` = 48 B**（≤ 通道预算 56）；`quad_clip` 回退的当前值 = 128 实例 + 48 = 176；**主变体 `quad_clip_interp` 当前值 = 0 实例 + 48 + 8 = 56**（目标 64，P5 落地） |

### clip 插值器 PSO（P5，`quad.hlsl`）

`kind = 0`、无渐变、链长 ≤1（单条预合成）的整段 Quad 批次走独立 PSO（入口 `vs_quad_clip_interp` /
`ps_quad_clip_interp`，D3D12 产物 `quad_clip_interp.vs.dxil` / `quad_clip_interp.ps.dxil`）：

| 项 | `quad_clip` 回退（`ps_quad_clip`） | clip 插值器（`ps_quad_clip_interp`） |
|---|---|---|
| bounds/radii/border/颜色 | 片元每像素从 `instances[flat instance]` 重新读 128 B | VS 逐顶点读一次（顶点率），再以 `nointerpolation` 交给 PS |
| 片元读实例 SRV | 每像素 1 次（128 B） | **0 次**：`local_px` 插值（8 B），`center`/`half_size`/`radii`/`border`/`color0`/`color1`/`clip_index`/`alpha` 全 `nointerpolation` |
| 片元读 clip 链 | `clip_item_mask`：1 × 48 B（单条预合成） | 同一份 `clip_item_mask`：1 × 48 B |
| 数学 | `shade_primitive`（`kind==0`：SDF + AA + 可选边框环 + 渐变分支） | 同一份 SDF/AA/边框环；**无**渐变分支（选择条件排除） |
| 输出 | `apply_gamma(color × clip_item_mask × alpha)` | 同左 |

* **选择条件（CPU 侧，`render/windows/compositor/record.rs`）**：整段 `FrameOp::Instances` 每个实例
  `(params1.z & 0xFF) == KIND_QUAD`、`params1.x != 0`（有 clip）、`params1.w <= 1`（单条预合成）、`params0.z == GRADIENT_NONE`；
  任一条不满足则整段回退 `quad_clip`（单条但含渐变/纹理）或 `quad`（ClipBaked/多圆角 + 渐变），**不拆条**。
* **像素等价**：`SV_Position`、`local_px` 插值、`half_size = max(bounds.zw,0)×0.5`、`aa_coverage` 的梯度输入与
  `quad_world_px`（= `local_px + center`）逐位相同；WARP A/B（矩形/圆角/直边切割/嵌套矩形）与 `quad_clip` **逐字节一致**。
* **平台轴**：三端启用 `quad_clip_interp` PSO（P6a；Metal `vs_quad_clip_interp`/`ps_quad_clip_interp`，Vulkan `quad_clip_interp.vs/ps.spv`）。
* **bytes/px**：**bytes_px(clip 插值器) = 8 + 48 = 56** ≤ 64 ≤ 68；`quad_clip` 回退仍是 128 + 48 = 176。
### rounded 插值器 PSO（P5，`quad.hlsl`）

`kind = 0`、无 clip 链、`gradient_kind == NONE` 的整段 Quad 批次走独立 PSO（入口 `vs_quad_rounded` /
`ps_quad_rounded`，D3D12 产物 `quad_rounded.vs.dxil` / `quad_rounded.ps.dxil`）。与 uber-quad 的差别**只在片元取数**：

| 项 | uber-quad（`vs_main`/`ps_main`） | rounded 插值器（`vs_quad_rounded`/`ps_quad_rounded`） |
|---|---|---|
| bounds/radii/border/颜色 | 片元每像素从 `instances[flat instance]` 重新读 128 B | VS 逐顶点读一次（顶点率，每 quad 1 次，不计 per-pixel storage），再以 `nointerpolation` 交给 PS |
| 片元读实例 SRV | 每像素 1 次（128 B） | **0 次**：`local_px` 插值（8 B），`half_size`/`radii`/`border`/`color0`/`color1`/`alpha` 全 `nointerpolation` |
| 片元读 clip 链 | `clip_mask` 最多 9 × 48 B | **不做**（批次要求 `params1.x == 0`） |
| 数学 | `kind==0` 分支：`sd_rounded_rect` + `aa_coverage` + `gradient_eval`（NONE）+ 可选边框环 | 同一份 `sd_rounded_rect`（真实 radii）+ `aa_coverage` + 方角/圆角边框环；**无**渐变分支 |
| 输出 | `apply_gamma(fill × coverage × clip_mask × alpha)` | `apply_gamma(color × coverage × alpha)`（clip_mask ≡ 1 已省） |

* **选择条件（CPU 侧，`render/windows/compositor/record.rs`）**：整段 `FrameOp::Instances` 的每个实例都满足
  `(params1.z & 0xFF) == KIND_QUAD`、`params1.x == 0`（无 clip 链）、`params0.z == GRADIENT_NONE`。边框与任意半径
  （含全 0、分数、非法域）都由变体保留同一份数学；不满足则整段回退（**不拆条**，draw 数不变）。
  分类顺序：solid → rounded → shadow → quad_clip → uber；solid 与 rounded 互斥（solid 要求半径全 0），
  方角+圆角混批由 rounded 整体接管。
* **像素等价**：`SV_Position`、`local_px` 插值、`half_size = max(bounds.zw,0)×0.5`、`aa_coverage` 的梯度输入与
  uber-quad 的 `kind==0` 分支逐位相同（nointerpolation 只是把实例值原样搬进 PS），因此 rounded 批次与 uber-quad
  **逐字节一致**（WARP 逐像素门禁覆盖 AA 边、分数位置、边框、负尺寸防御路径）。
* **平台轴**：三端启用 `quad_rounded` PSO（P6a；Metal `vs_quad_rounded`/`ps_quad_rounded`，Vulkan `quad_rounded.vs/ps.spv`）。
* **bytes/px**：0 实例 SRV + 0 clip + 插值基价 8 = **8 B/px**（目标 32，任一 PSO 变体 ≤68）。

### shadow 插值器 PSO（P5，`quad.hlsl`）

`kind = 3`（`KIND_SHADOW`）、无 clip 链的整段 Shadow 批次走独立 PSO（入口 `vs_quad_shadow` / `ps_quad_shadow`，
D3D12 产物 `quad_shadow.vs.dxil` / `quad_shadow.ps.dxil`）：

| 项 | uber-quad（`vs_main`/`ps_main`） | shadow 插值器（`vs_quad_shadow`/`ps_quad_shadow`） |
|---|---|---|
| bounds/radii/blur/颜色 | 片元每像素从 `instances[flat instance]` 重新读 128 B | VS 逐顶点读一次，再以 `nointerpolation` 交给 PS |
| 片元读实例 SRV | 每像素 1 次（128 B） | **0 次**：`local_px` 插值（8 B），`half_size`/`radii`/`blur`/`color`/`alpha` 全 `nointerpolation` |
| 片元读 clip 链 | `clip_mask` 最多 9 × 48 B | **不做**（批次要求 `params1.x == 0`） |
| 数学 | `kind==3` 分支：`color0 × analytic_shadow(local_px, half_size, radii, params0.y)` | 同一份 `analytic_shadow`（可分离高斯 + 角部混合，`σ = max(blur×0.5, 0.35)`） |
| 输出 | `apply_gamma(color × clip_mask × alpha)` | `apply_gamma(color × alpha)`（clip_mask ≡ 1 已省） |

* **选择条件**：整段实例都满足 `(params1.z & 0xFF) == KIND_SHADOW`、`params1.x == 0`；任一实例有 clip 链或有其它 kind
  则整段回退（**不拆条**）。
* **像素等价**：`local_px` 与 `half_size` 的顶点公式与 uber-quad 逐位相同，`analytic_shadow` 是同一个函数；
  WARP A/B 覆盖 offset/blur/颜色/正负偏移与 spread 烘焙后的投影盒，**逐字节一致**。
* **平台轴 / bytes/px**：同 rounded（三端启用；Metal `vs_quad_shadow`/`ps_quad_shadow`、Vulkan `quad_shadow.vs/ps.spv`；**8 B/px**，目标 48）。

### text run 插值器 PSO（P5，`quad.hlsl`）

单个 `FrameOp::GlyphRun`（一个 run = 一个 draw、1 个实例）走独立 PSO（入口 `vs_run_interp` /
`ps_run_interp`，D3D12 产物 `quad_run_interp.vs.dxil` / `quad_run_interp.ps.dxil`）。与旧 `quad_run`
（`vs_run`/`ps_run`）的差别**只在片元取数**：

| 项 | 旧 quad_run（`ps_run`） | text run 插值器（`ps_run_interp`） |
|---|---|---|
| run 头（40 B） | 片元每像素 `glyph_runs[flat run]` 重读 | VS 逐顶点读一次，`color`/`clip_index`/`alpha` 以 `nointerpolation` 交给 PS |
| glyph quad（20 B） | 片元每像素 `glyph_quads[flat quad_index]` 重读 | VS 逐顶点解码几何/UV/整数页号与 color glyph 标志，`origin`/`half_size`/`page_color` 全 `nointerpolation` |
| 片元读 clip 链 | `clip_mask` 逐条链（最多 9 × 48 B） | `clip_item_mask`：**1 × 48 B**（clip0 时 0 次，函数首行短路） |
| 插值属性 | `local_px` + `uv`（16 B） | 同（**16 B**；run/quad 常量全 `nointerpolation`，不计入 storage load） |
| 数学 | `glyph_atlas`/`color_glyph_atlas` 采样 × `run.color` × `clip_mask` × `alpha` | 同一份采样与自乘；`world_px` 仍由 `local_px + origin + half_size` 逐位相加得出，clip 数学换成单条版本 |
| 输出 | `apply_gamma(color × clip_mask × alpha)` | `apply_gamma(color × clip_item_mask × alpha)` |

* **选择条件（CPU 侧，`render/windows/compositor/record.rs`）**：glyph run 头 `meta.x` 的
  bits 0..15 = `clip_index`、bits 16..23 = `clip_depth`；`clip_index == 0`（无裁剪）或
  `clip_depth <= 1`（单条预合成 / 单条真实链）⇒ `vs_run_interp`/`ps_run_interp`；
  `ClipBaked`（`clip_depth > 1`）整 run 回退旧 `quad_run`，**不拆条**（run 是 draw 的最小单位，拆条会改变 draw 数）。
* **像素等价**：`SV_Position`、`local_px` 插值、`uv` 插值、`origin`/`half_size` 常量与 `clip_item_mask`
  的入参同旧 `ps_run`；`clip_depth == 1` 时 `clip_mask(world_px, index, 1)` 与 `clip_item_mask(world_px, index)`
  逐位等价（单条矩形 = `clip_rect_scissor`，单条圆角 = 一次 `aa_coverage(sd_rounded_rect)`），因此
  WARP A/B（ASCII / CJK / 彩色字形 / 单条矩形与圆角裁剪）与旧 `quad_run` **逐字节一致**。
* **平台轴**：三端启用 `quad_run_interp` PSO（P6a；Metal `vs_run_interp`/`ps_run_interp`，Vulkan `quad_run_interp.vs/ps.spv`）。
* **bytes/px**：**bytes_px(text run 插值器) = 16 + 48 = 64**（0 实例 / 0 run 头 / 0 quad + 1 条 `ClipEntry` 48 + 基价 16 = local_px 8 + uv 8）；
  无 clip 的 run 批次（`clip_index == 0`）只付基价 **16 B/px**；旧 `quad_run` 回退是 40 + 20 + 48 = **108**（clip0 为 60），
  `ClipBaked` 回退是 40 + 20 + 9 × 48 = **492**。**任一 PSO 变体 ≤ 68 B/px**（text run 的 64 达标）。

## 8. 图集采样

| 项         | 约定                                                                                                                                           |
|------------|------------------------------------------------------------------------------------------------------------------------------------------------|
| UV         | `AtlasTile::uv()` 的**边**约定；**不加**半纹素偏移；三平台纹理原点都是左上、v 向下，**不做 v 翻转**；UV 的归一化基准是**该 tile 所在页**的尺寸 |
| 采样       | 图集是 texture array：glyph 与 color glyph 的 `layer = params1.z >> 8`（= `AtlasTile.page`）；image 的 `layer = params1.z >> 8`（= `AtlasTile.page`）。应用注册的静态纹理几何（`geometry.textured_*`）没有页概念，固定 `layer = 0` |
| glyph 图集 | `R8_UNORM`（线性覆盖度，**非** sRGB）；`out = color0 × texel.r`（4 分量同乘）                                                                  |
| color glyph 图集 | `RGBA8` **sRGB**；纹素是 **straight alpha 的 sRGB 编码颜色**（上传方：COLR v0 输出为 sRGB 空间预乘 → CPU 反预乘；sbix/CBDT PNG 输出本就是 straight）；shader 采样后格式解码为 linear，再 `out = vec4(texel.rgb × texel.a, texel.a)` 得到 linear premultiplied。**不乘 `color0`**（彩色 emoji 保留自身颜色，与单色字形路径的 `color0` 乘算不同） |
| image 图集 | `BGRA8` **sRGB**；纹素是 **linear-premultiplied 后 sRGB 编码**；`out = texel × color0`                                                         |
| color glyph tile padding | 每个彩色 tile 的 content 四周必须有 **1 物理像素 padding**，内容是相邻行/列边缘纹素的**复制**（straight alpha 的边缘色）；上传脏矩形必须覆盖 padding。LINEAR 在分数设备位置采样 tile 边界（`AtlasTile::uv()` 的边约定）时按 50/50 读取 padding 与边缘纹素：padding 填 0 会把 straight-alpha 颜色与 `(0,0,0,0)` 混合、使 emoji 边缘偏暗。glyph（R8 覆盖度）与 image 图集**不**复制边缘——覆盖度的 0 边界就是正确的 alpha 语义 |
| 纹理视图   | image 图集的 SRV / 纹理视图**必须**声明为 sRGB 格式（`*_UNORM_SRGB` / `.bgra8Unorm_srgb` / `*_SRGB`）；glyph 图集必须保持非 sRGB 的 `R8_UNORM` |
| 上传方职责 | P15 必须「linear 空间预乘 → sRGB 编码」后写图集；改成直通 alpha 时 shader 与本文件必须同时改（`texel.rgb *= texel.a`）                         |

**CPU 侧 `AtlasTile`（不进 GPU 字节布局）**：`paint/atlas.rs` 的 `AtlasTile` 是 I2 的**CPU 数据契约**
（`{ atlas, page, u0, v0, u1, v1, generation }`，v2.1 E1d 起再带分配身份 `slot: u32` / `slot_epoch: u32`）。
GPU 只消费 `uv()`（上表 UV 行）、`page`（编码进 `params1.z >> 8`）与 `atlas`（`params1.z & 0xFF` 的 `kind` 由来）；
`slot` / `slot_epoch` 只是 CPU 侧**淘汰检测身份**（`render/atlas.rs` 的 `AtlasAllocator::is_alive`
用它做 O(1) 判活，供编码期过滤失效字形 run），既不在 `GpuPrimitive` 的 128 B 里，也不出现在任何
shader / uniform / 顶点布局中。因此 `AtlasTile` 的 CPU 侧尺寸变化（24 → 32 B）**不是**渲染契约变更：
三端 shader、绑定表与 `GpuPrimitive` 偏移都不受影响，无需改动本文件 §1–§7。

**CPU 侧：文本装饰与 InlineBox 绘制（v2.1 E2，不进 GPU 字节布局）**：`paint/pass.rs` 把
`ShapedTextLine.decorations`（下划线/删除线）与 `InlineBoxPaint::{Quad, Image}` 编码成**既有的**
`Primitive::Quad` / `Primitive::Image`（I2：不新增图元变体、不改 `GpuPrimitive`）。装饰矩形就是普通
实色 quad（`color0` + 全 0 `corner_radius`/`params0`），InlineBox 图片就是普通图集 image（`uv` 来自
`ResourceImage.tile`，`color0` = 调制色）。因此三端 shader / 绑定 / §1–§7 **零变更**，也不触发
参数 golden（I8）；像素 golden 只受「单 run 无装饰」路径影响（与改动前逐位一致）。

## 9. 禁止项

1. 位重解释：`asuint` / `asfloat` / `as_type<>` / `floatBitsToUint` / `floatBitsToInt` / `bitcast`。
2. 矩阵类型与 `mul()`：只用两个 `float4` + 显式乘加（规避三平台 row/column-major 差异）。
3. shader 内 gamma/色彩空间转换（§3）。
4. 逐片元发散分支里的 `fwidth`（§4）。
5. 读取保留位/保留字段、读哨兵表项 0。
6. shader 内做 OKLCH/OKLab 转换、渐变 LUT 生成（主设计 §5.8.2）。
7. 浮点 `%`、`discard`（用 `return 0`；premultiplied over 下 `src = 0` 等价于不写）。

## 10. 变更流程

字段/常量/绑定/坐标/颜色空间的任何变更：改 Rust → 改 14 个源文件 → 改本文件 → `cargo build -p ui_core`
（`build.rs` 的静态校验会拦住三套源码与 Rust 的漂移）→ 跑像素快照回归（P18）。
