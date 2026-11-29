# Kytrix UI 引擎 · 性能基线（重构前）

> 状态：测量报告（只读代码 + 临时 worktree 插桩）。**未改动主工作树任何源文件**，未提交 git。
> 基线提交：`9e74dc0c43ebbad5707e7aa6a50e21a27a792fc5`（`build(llama_sys): CMake 构建类型跟随 Cargo profile…`）

---

## 0. 方法与口径

### 0.1 结论先行（TL;DR）

1. **"空闲"很快，"改一点点"很慢。** 空闲帧 500 ns 且**与节点数无关**（10k 节点同样 0.2 µs）；但改 1 个节点 = **10.9 µs@1k / 95 µs@10k / 776 µs@50k**（criterion 独立复核：29.6 µs@1k / 325 µs@10k）。
2. **原因不是画得多，而是看得多**：单点修改帧的 67–79% 花在 paint 遍历上，而该遍历对每个被访问节点遍历**全部子节点**且循环内重复 `tree.get(node)`（`paint/pass.rs:653-657`）⇒ **O(总节点数)/帧**。设计目标"1 个节点重绘"没有实现。
3. **文本是全局最差点**：320 文本节点全变 = 1.48 ms；**1000 = 15.2 ms；5000 = 92 ms**（18.4 µs/节点、82 MiB 分配/帧）。文本管线每次变更都重建 parley 排版 + measure 闭包 + 行布局 + 字形光栅，无行级复用、无跨节点共享。
4. **整帧重绘/布局**：resize 的 84% 是 taffy 全量布局（1.6 ms@10k、**20 ms@50k**）。
5. **内存 3.3–3.8 KB/节点**（解析式估计 1.65 KB 的 2 倍）：10k = **37 MiB**，50k = **160 MiB**，且 13 张侧表/arena **永不缩容**。
6. **GPU 不是瓶颈**：draw call **1–8**（达标 ≤8）、实例 1k–36k、**GPU 时间 10–22 µs**（RTX 5080，WARP 慢 190–575×）。
7. **可观测性缺口**：`GpuTimer` 在同步/离屏路径解析出的 GPU 时间**被直接丢弃**（`render/windows/compositor.rs:381-404`）；CPU 分段只有 `Section::{Upload,Gpu,Present}`，无 build/layout/shape/paint 分段；带 `test-support` 的基准会因每帧 `FrameRecord` 捕获失真 **53×**。

### 0.2 测量环境

| 项 | 值 |
|---|---|
| OS | Windows 11 专业版 10.0.26300 |
| CPU | AMD Ryzen 7 9800X3D（8C/16T，基频 4.7 GHz） |
| RAM | 111.5 GB |
| GPU | NVIDIA GeForce RTX 5080，驱动 32.0.16.1088；桌面 3840×2160 |
| 第二适配器 | GameViewer Virtual Display Adapter（远程串流虚拟显示器，未用于测量） |
| Rust | stable 1.97.1（`8bab26f4f`），cargo 1.97.1 |
| 构建 profile | `release`（`lto = "fat"`、`codegen-units = 1`，与工作区 `[profile.release]` 一致） |
| features | 插桩构建：`test-support perf-probe automation hud`；纯基准：`test-support`（criterion 既有 bench） |
| 视口 | 1280×800（scenario）/ 1280×960（真实应用默认） |
| DPR | 1.0（DPR 变化场景显式切换 1.0 ↔ 1.5） |

### 0.3 三种测量手段（互相校验）

1. **既有 criterion bench**（`crates/ui_core/benches/perf.rs`、`layout_postpass.rs`）：不改任何源码，`cargo bench` 直接跑，给"整帧/整阶段"黑盒数字。这是回归口径的锚。
2. **临时 worktree 插桩**（`%TEMP%\kytrix-perf-pb`，从 `9e74dc0c` 复制的独立源码副本 + `CARGO_TARGET_DIR` 复用主 target 的依赖产物）：新增 `perf-probe` feature，在帧链路上插入 29 个 `Instant` 打点，并挂**计数分配器**统计每阶段 alloc 字节/次数；`examples/perf_probe.rs` 驱动 24 个场景，每场景 8 帧预热 + 40 帧测量，报中位数/p95。§3 的分阶段占比全部来自这里。
3. **离屏 D3D12 渲染器**（`examples/perf_gpu.rs`，`Window::enable_offscreen_renderer`）：拿到真实 `RenderStats`（draw call / 实例数 / 几何上传字节）与 D3D12 timestamp query 的 GPU 时间。

每场景重复 ≥30 帧（多数 40 帧 + 8 预热），取中位数与 p95；全部测量在**同一进程、同一机器、无并发编译**下串行完成（编译与测量不同时进行，否则 CPU 抢占会污染数字）。

### 0.4 复现命令

```powershell
# 0) 只读：既有准则基准（不改源码）
cd E:\kytrix\.agents\worktrees\dsh-44be97f5-6b93
cargo bench -p ui_core --bench perf
cargo bench -p ui_core --bench layout_postpass

# 1) 插桩副本（等价于 §8 的 diff 摘要；不要在主工作树执行）
robocopy . "$env:TEMP\kytrix-perf-pb" /E /XD target .git llama.cpp
# 应用 §8 的补丁（或见 0.5 的替代路径）
$env:CARGO_TARGET_DIR='E:\kytrix\.agents\worktrees\dsh-44be97f5-6b93\target'
cd "$env:TEMP\kytrix-perf-pb"
cargo build --release -p ui_core --features "test-support perf-probe automation hud" `
  --example perf_probe --example perf_gpu
& "$env:CARGO_TARGET_DIR\release\examples\perf_probe.exe" "" 40 > probe.json
& "$env:CARGO_TARGET_DIR\release\examples\perf_gpu.exe" > gpu.json
& "$env:CARGO_TARGET_DIR\release\examples\perf_gpu.exe" --warp > gpu_warp.json
```

### 0.5 插桩 diff 摘要（不提交，仅存在于 `%TEMP%\kytrix-perf-pb`）

见 §8。

---

## 1. 架构事实：每帧执行链

入口 `App::frame(window)` = `crates/ui_core/src/app/frame.rs:25`（`pub(crate) fn frame`，`App::frame` 在 `app.rs:1790` 转发）。下面的阶段编号与 §3 的分阶段表格一一对应。

| # | 阶段 | 入口（file:line） | 失效闸门 / 缓存 | 粒度 | 主要分配点 | 线程 |
|---|---|---|---|---|---|---|
| 1 | 定时器 + 动画完成回调 | `app/frame.rs:31-32` → `app/timer.rs`、`app/animation.rs` | 到期定时器表 | 全局 | 回调 `Box<dyn FnOnce>` 出栈 | UI |
| 2 | 合成器监管 / 错误回收 | `app/frame.rs:36-56` → `render/compositor_thread.rs:246-271` | — | 全局 | — | UI（锁 `Mutex<Option<JoinHandle>>`） |
| 3 | 资源轮询 + 事件裁剪 + 滚动归一 + 焦点修复 | `app/frame.rs:57-63` | — | 全局 | `events.trim()` | UI |
| 4 | 动画推进 | `app/frame.rs:64` → `app/animation.rs:234-284` | 每个 `AnimationSlot` 的 `transient` 写值 → `mark_bind`/`mark_paint` | 每动画 × 每目标节点 | — | UI |
| 5 | 浮层动画 tick | `app/frame.rs:65` → `popup/animation.rs:105-224` | 浮层动画记录 | 每浮层 | `request_frame` 自续期 | UI |
| 6 | 出帧判定 + 帧预算闸门 | `app/frame.rs:67-91` → `window/frame.rs:78-87`、`window/frame_budget.rs:15-42` | `needs_frame`：7 个 OR 条件（`window/frame.rs:78-87`）；预算按 refresh 周期钳制 | 每窗口 | — | UI |
| 7 | 帧票 + epoch | `app/frame.rs:92` → `window/frame.rs:89-109` | `FrameScheduler`（`Rc<Cell>`，`window/frame.rs:23-26`） | 每窗口 | — | UI |
| 8 | **样式 pass** | `app/frame.rs:95` → `app/style_pass.rs:114-278` | `tree.take_dirty_bind()`（`node/tree/dirty.rs:209-222`）；每节点 `DirtyFlags::BIND` 位 | **每脏绑定节点** | `content.style.clone()`、`TextContent::cloned()`（`style_pass.rs:233,239-244`）、`mark_subtree_a11y` 的 `Vec<NodeId>`（`:223`）、首次 `Box<SmallVec<[SignalId;8]>>`（`content.rs:965`） | UI |
| 9 | 焦点修复 + 可选第二次样式 pass | `app/frame.rs:99-105` → `focus/repair.rs:20-58` | 仅 `pass_focus` 返回 changed 才重跑 | 每脏节点 | 同上 | UI |
| 10 | a11y-only 短路 | `app/frame.rs:108-128` | `Window::a11y_only_frame` | 每窗口 | — | UI |
| 11 | **文本 pass（绑值 → 整形）** | `app/frame.rs:129` → `app/text_pass.rs:567-675` | `tree.take_text_dirty()`（`content.rs:102-104`）；DPI epoch 变更则 `invalidate_text_lines()`（`content.rs:137-166`） | **每脏文本节点** | `text_content(node).cloned()`（`text_pass.rs:608`）、`set_text_shaped` 里 **新建 `Box<dyn Fn>` measure 闭包**（`content.rs:182-186`） | UI |
| 12 | 图集变化 → 文本重绘 | `app/frame.rs:140` → `app.rs:2077` | 图集 generation | 全局 | — | UI |
| 13 | 图片变体刷新 | `app/frame.rs:141,153` | 资源/DPR | 每图片节点 | — | UI |
| 14 | **布局（taffy）** | `app/frame.rs:142` → `window/frame.rs:126-131` → `window/frame.rs:407-414` → `node/tree/layout.rs:19-24` → `layout/taffy_tree.rs:38-66` | `tree.has_layout_work()`（`node/tree.rs:871-873`）；taffy 自身 cache | **每脏子树路径** | `layout_cache: ahash::HashMap<NodeId, taffy::Cache>`（`node/tree.rs:433`）每节点首个 entry；`place_subtree` 里 `children.clone()`（`node/tree/layout.rs:324`） | UI |
| 15 | **文本行布局（断行 + 光栅化 + 图集）** | `app/frame.rs:154` → `app/text_pass.rs:677-864` | `tree.take_text_layout_dirty()`；`(laid_width_bits, laid_generation)` 命中即复用（`text_pass.rs:733-739`） | **每宽高变化文本节点** | `Rc::new(ShapedLine)`（`text_pass.rs:785`）；`rasterize_parley` 内每条 run 的 `Vec<PositionedGlyph>`、`Vec<i16> variation_coords`（`text/shape.rs:1237-1244`）；图集未命中时 `Box<[u8]>` 位图（`text/atlas.rs:303`） | UI |
| 16 | 虚拟列表 rewindow + 滚动钳制 | `app/frame.rs:165-169` → `app/virtual_list.rs` | 滚动偏移 vs 挂载窗口 | 每虚拟容器 | 行节点挂载/卸载 | UI |
| 17 | Canvas 文本解析（+ 驱逐重试循环，≤4 轮） | `app/frame.rs:170-209` → `app/canvas_text.rs` | `resolution.evicted / pending` | 每 canvas 节点 | `Rc<ShapedLine>` | UI |
| 18 | 浮层 settle（可能追加布局轮） | `app/frame.rs:210-227` → `popup/settle.rs` | `layout.is_some()` + 浮层未定 | 每浮层 | 追加 layout 轮 | UI |
| 19 | 焦点 reveal / 文本编辑同步 / IME | `app/frame.rs:228-231` | 光标/滚动请求 | 每焦点节点 | — | UI |
| 20 | 图集页上传排队 | `app/frame.rs:232` → `app/text_pass.rs:19-132` | `pending_dirty` 行级脏矩形 | 每图集 | `App.packed` 行级 `extend_from_slice`（`render/atlas.rs:95-127`）；**整页 CPU→渲染线程拷贝**（`windows/renderer.rs:685` `pixels.to_vec()`） | UI |
| 21 | **paint（图元编码到 Scene / lane 重建）** | `app/frame.rs:233-251` → `window/paint.rs:23-241` → `paint/pass.rs:100-209` | 早退：无 damage && 无脏节点 && 无移除 lane（`window/paint.rs:55-82`）；滚动专属快路径（`:89-99`,`260-309`）；`PaintMode::Incremental` | **每 lane（≈每绘制节点；几何节点每块 1 lane）** | 每条字形 run `Vec::with_capacity(run.glyphs.len())`（`pass.rs:2116`）；`Primitive` 入 `Lane.primitives`（`scene.rs:184-193`）；`scene.dirty.push(lane)` **每次 push 无去重**（`scene.rs:188`） | UI |
| 22 | 绘制序重建（有条件） | `app/frame.rs`→`window/paint.rs:173-186` → `paint/pass.rs:709-729` | `structure_changed \|\| order_dirty \|\| removed` | 全窗口 order | `rebuild_order_only` DFS | UI |
| 23 | **SceneDelta 构建** | `window/paint.rs:187-217` → `render/delta.rs:195-258` | 每 lane `(generation, version)` 比较（`delta.rs:276-289`）；scroll 槽变化；`order` 变更 | **每变更 lane** | **`Arc::from(primitives.to_vec())` 每变更 lane 一次全量拷贝**（`delta.rs:287`）；`absorb` 合并上一帧未发布 delta（`delta.rs:74-134`） | UI |
| 24 | **实例编码（compose）** | `window/paint.rs:228-234` / `:311-320` → `render/compose.rs:60-137` → `paint/instance.rs:809-845` | `source.changed_lanes()` 快路径（`instance.rs:831-837`），否则全扫；段复用 `(generation, version, scroll)` | **每 lane 段** | `scratch: Vec<GpuPrimitive>` 复用；`buffer.write_instances` memcpy（`instance.rs:925-936`）；每新 lane `Box::new(LaneSegment)`（`:938`）；payload 池 `POOL_LIMIT=4` + **每次取放 2 次 `Mutex`**（`render/frame.rs:210-245`） | **合成器线程**（有 frame sink 时）/ UI 线程（离屏或首帧，`window/frame.rs:273-302`） |
| 25 | 发布判定 + 提交 | `app/frame.rs:324` → `window/frame.rs:161-244` → `:250-330` | `publish_decision`（`:139-159`）：`NoPixels` / `NoGpuWork` / `Publish(plan)`；`plan` 由 damage 与 surface 变化决定（`render/compositor.rs::plan`） | 每窗口 | `SceneDelta` 跨线程（并入 inbox 队列，同窗口旧帧 `absorb` 合并） | UI → 合成器/渲染线程 |
| 26 | 尾随：stale text 重排 / 图集延后重试 | `app/frame.rs:331-405` | `paint.stale_text`、图集页匹配 | 每 stale 节点 | — | UI |

**线程与锁边界**（每帧触碰，`file:line` 见链上标注）：

| 机制 | 位置 | 频率 |
|---|---|---|
| `Mutex<InboxState>` + `Condvar`（合成器 inbox） | `render/compositor_thread.rs:41-50`，`publish:68-88` | 每提交帧 1 次 |
| `Mutex<HashMap<WindowId, Arc<dyn FrameSink>>>` | `render/compositor_thread.rs:132,140-142` | 每批 1 次 |
| `Mutex<Option<JoinHandle>>`（合成器 join） | `render/compositor_thread.rs:133,250-256` | **每帧 1 次（即使健康）** |
| `Mutex<Vec<PayloadBuffers>>`（payload 池） | `render/frame.rs:210-219` | 每 payload 2 次 |
| `Mutex<State>`（窗口渲染器） | `render/windows/renderer.rs:517` | 渲染线程每帧；UI 侧 `is_alive()` |
| `AtomicBool/U32`（`presented`、`reset_epoch`、`atlas_pending`） | `render/windows/renderer.rs:522-527` | 双向每帧 |

关键结构性事实（后面 §7 要用）：

1. **UI 线程负责到"图元"为止**：样式 → 文本整形/光栅化 → 布局 → paint 编码 → delta；实例编码在线程版里被移到 `kytrix-compositor`，但**离屏/无 sink 时仍在 UI 线程**（`window/frame.rs:273-302` 与 `window/paint.rs:230`）。
2. **贴 0 拷贝的地方有两处大 memcpy**：每变更 lane 的 `Arc::from(primitives.to_vec())`（`delta.rs:287`），以及每图集上传的整页 `pixels.to_vec()`（`windows/renderer.rs:685`）。
3. **每节点一张 `taffy::Cache` 放在 `ahash::HashMap<NodeId, _>`**（`node/tree.rs:433`），布局热路径的每个节点都是哈希查找。
4. **图元到实例之间还有一次全量转换**：`Scene` 的 `Vec<Primitive>`（80 B/图元）→ `GpuPrimitive`（128 B/实例，`paint/instance.rs:2242` 断言）。
5. **没有共享的"计算样式"存**：`Style` 与 `StylePatch` 直接挂 `Node`（`node/tree.rs:187-188`），paint 时现场叠加。
6. **同步原语全是 `Mutex`/原子，无 `RwLock`**；每帧至少 1 次 inbox 锁 + 1 次合成器 join 锁 + payload 2 次池锁。

---

## 2. 既有准则基准（不改源码，`criterion`）

命令：`cargo bench -p ui_core --bench perf`（**不带 feature**，即生产代码形状；`[profile.bench]` 继承 `[profile.release]` ⇒ `lto="fat"`、`codegen-units=1`、`opt-level=3`）。配置：`sample_size(50)`、`warm_up_time(1 s)`、`measurement_time(3 s)`。视口 800×600。

### 2.1 原始数据（`9e74dc0c`，RTX 5080 机器，中位数 / 95% 上界）

| bench | 中位数 | 95% 上界 | 说明 |
|---|---|---|---|
| `idle_frame` | **500 ns** | 520 ns | 1000 box 场景的稳态空闲帧（`needs_frame` 全 false） |
| `a11y_only_update_10k` | **5.99 µs** | 6.96 µs | 10k 节点 + 1 个 a11y label 变化 |
| `signal_write_64` | **11.46 µs** | 12.11 µs | 1 次 signal 写，64 个绑定节点 |
| `frame_incremental_512` | **19.07 µs** | 19.23 µs | 512 节点，1 个节点颜色变化（含写 signal） |
| `frame_incremental_1k` | **29.58 µs** | 29.91 µs | 1k 节点，1 个节点变化 |
| `frame_incremental_10k` | **325.1 µs** | 338.2 µs | 10k 节点，**1 个**节点变化 |
| `frame_full_512` | **47.74 µs** | 48.29 µs | resize 触发整帧重绘，512 节点 |
| `frame_full_10k` | **1.510 ms** | 1.602 ms | resize 触发整帧重绘，10k 节点 |
| `scroll_1px_10k` | **63.03 µs** | 65.87 µs | 10k 行滚动 1 px（槽位快路径，不重编码 lane） |
| `layout_512` | **208.4 µs** | 238.3 µs | 512 节点整树 `compute_layout` |
| `text_pass_320_parley` | **218.2 µs** | 239.2 µs | 320 文本节点 `refresh_text`（换文本） |
| `text_pass_320_digit` | **118.9 µs** | 125.6 µs | 同上，数字文本 |
| `text_update_320` | **1.833 ms** | 1.913 ms | 320 文本节点换文本的**整帧** |
| `text_shape_32` | **1.790 ms** | 1.816 ms | 32 文本节点 `refresh_text`（**冷 App**：含字体集合首次初始化） |
| `text_layout_32` | **136.8 µs** | 139.2 µs | 32 文本节点行布局 |
| `digit_fast_path_320` | **278.6 µs** | 283.6 µs | 数字快速路径开 |
| `digit_fast_path_off_320` | **404.3 µs** | 417.7 µs | 数字快速路径关（**开快路径省 31%**） |
| `tree_build_512` | **173.9 µs** | 181.4 µs | 挂 512 个 box |
| `tree_build_1k` | **310.6 µs** | 315.3 µs | 挂 1k box |
| `tree_build_10k` | **4.284 ms** | 4.429 ms | 挂 10k box ⇒ **428 ns/节点建树** |
| `color_resolve_256` | **54.05 µs** | 54.18 µs | 256 个 `Color` → linear premul（211 ns/色） |
| `pump_composition_geometry/syscalls_1_windows` | **11.26 ns** | 11.33 ns | 每帧 `IsIconic`+`GetClientRect` |
| `pump_composition_geometry/cached_1_windows` | **1.01 ns** | 1.02 ns | 缓存命中 |
| `pump_composition_geometry/syscalls_64_windows` | **480.2 ns** | 497.0 ns | 64 窗口系统调用（7.5 ns/窗口） |
| `pump_composition_geometry/cached_64_windows` | **52.2 ns** | 52.5 ns | 64 窗口缓存命中（0.8 ns/窗口） |

### 2.2 直接结论

1. **"增量帧"不是 O(1)**：单节点变化帧 512→1k→10k 节点 = 19.1 / 29.6 / 325.1 µs。1k→10k 涨 11×，**≈30–33 ns/节点 的固定每帧成本**。这就是本项目最重要的性能事实：改一个 label 的成本随总节点数线性增长（设计目标 §3.1 写的是"1 个节点重绘 + 1 个 damage rect"）。
2. **整帧重绘 10k = 1.51 ms**（151 ns/节点），是增量帧的 4.6×；resize/DPR 变化直接落在这条线上。
3. **空闲帧 500 ns**、**a11y-only 6 µs（10k 节点）** ⇒ 引擎"什么都不做"的判定路径是好的；问题在"做一点点事"的路径。
4. **文本是单点最贵**：320 个文本节点换文本 = 1.83 ms（5.7 µs/节点），其中 `refresh_text` 只占 218 µs，其余 ≈1.6 ms 在**行布局 + 光栅 + paint 重编码**。数字快路径省 31%，说明字形/整形侧的优化空间是真实的。
5. **建树 428 ns/节点**（10k = 4.28 ms）与 **signal 写扇出 179 ns/绑定节点**（11.46/64）——两者都在页面切换/数据刷新时直接可见。
6. **冷启动整形 ≈1.7 ms**：`text_shape_32` 在"每个 iteration 新建 App"下 32 个节点耗 1.79 ms（≈56 µs/节点），而热态 `text_pass_320_parley` 是 0.68 µs/节点。差距 ≈80×，指向**每次 `App::new` 的字体集/TextContext 冷初始化**（≈1.7 ms 固定），首帧文本可见延迟由它决定。

> 口径提示：criterion 的 `iter_batched` 把 setup 排除在计时外，但 setup 里新建 `App` 的静态/惰性初始化成本会以"首次使用"的形式落进被测 routine（`text_shape_32` 即是），因此该行应读作"冷 App 的首批整形成本"。


---

## 3. 分阶段耗时（插桩）

### 3.1 读法（重要：slot 标签比阶段晚一格）

插桩采用"顺序打点"：`enter(S_x)` 把**上一个打点到本打点之间**的耗时记进 `S_x`。因此 `S_x` 里的时间属于**由前一个打点标记的那个阶段**。为免误读，下表已按"实际阶段"重命名（映射见 §8.2 与 §3.4）；若某两阶段合并入同一 slot 会显式标注。每帧 29 次打点、**每次 25 ns**，即 ≈0.7 µs/帧固定开销（超过 20 µs 的帧可忽略；idle 帧以 §2 为准）。

### 3.2 代表性场景（40 帧中位数；分配 = 该帧 alloc 字节；"提交"= Committed 帧数）

| 场景 | 规模（节点/lane/图元） | 帧中位数 | p95 | 分配/帧 | 主要阶段（占比） |
|---|---|---|---|---|---|
| idle（1000 box） | 1002/1000/1000 | **0.2 µs** | 0.3 µs | 0 B | 全流程早退（`needs_frame` 全 false），低于打点分辨率 |
| idle（10k box） | 10002/10000/10000 | **0.2 µs** | 0.2 µs | 0 B | 同上 ⇒ **空闲成本与节点数无关** |
| pointer move（hover，1k） | 1002/1000/1000 | 0.4 µs（committed=0） | 0.6 µs | 0 B | 命中测试 + focus repair 在 `inject_input` 内完成（**8.3 µs/次**，不含在帧里）；不产生帧 |
| 单节点背景色（1k） | 1003/1001/1001 | **10.9 µs** | 11.3 µs | **736 B** | **paint walk 7.3（67%）**、compose 1.3（12%）、stats_build 0.5、focus+styles2 0.4、delta 0.4 |
| 单节点 opacity（1k） | 1003/1001/1001 | **11.1 µs** | 11.4 µs | 736 B | 同上（opacity 与颜色同价，均走 lane 重建） |
| 滚动 1 px（1k 行） | 1003/1000/1000 | **3.2 µs** | 3.3 µs | 0 B | 槽位快路径（不重编码 lane） |
| 滚动 1 px（10k 行） | 10003/10000/10000 | **22.6 µs** | 23.6 µs | 272 B | **compose 13.7（61%）**、stats_build 4.7（21%，test-support 统计）、delta 2.6（12%） |
| 变高虚拟列表滚动（10k 行） | **27 / 24 / 24** | **8.7 µs** | 13.3 µs | — | 只挂载 24 行 ⇒ 成本与总行数无关（虚拟化有效） |
| 文本网格 320（CJK+Latin）全变 | 322/320/640 | **1482 µs** | 1774 µs | **1.78 MiB** | **layout_text 634（43%）**、paint walk 337（23%）、focus+styles2 161（11%）、refresh_text+layout 144（10%）、compose 112（8%） |
| markdown 200 段（换版本号） | 202/200/600 | **664 µs** | 859 µs | 650 KiB | layout_text 238（36%）、paint walk 168（25%）、styles 97（15%）、layout 72（11%） |
| 表格 200×8（1600 单元格全变） | 1602/1600/1600 | **2941 µs** | 3676 µs | **2.67 MiB** | paint walk 941（32%）、focus+styles2 750（26%）、compose 366（12%）、layout 358（12%）、layout_text 356（12%） |
| ColorPicker 式浮层 FadeScale（40 行） | 444/441/441 | **45.1 µs** | 88.9 µs | 20 KiB | paint walk 23.9（53%）、tick_animations 2.8、其余 <2%（19/40 帧提交，其余动画已收敛） |
| Dialog + scrim FadeScale（60 行，Modal+Trap） | 465/462/462 | 4.2 µs | 90.1 µs | — | 动画窗口外的帧几乎为空；动画期间 p95 90 µs |
| 窗口 resize（2k 节点，1280×800 ↔ 1281×801） | 2002/2000/2000 | **304 µs** | 429 µs | 789 KiB | **layout(taffy) 256（84%）**、paint walk 40（13%） |
| DPR 1.0 ↔ 1.5（2k 节点） | 2002/2000/2000 | **459 µs** | 494 µs | 1.10 MiB | **compose 282（62%）**、delta_collect 113（25%）、paint walk 36（8%）——DPR 变化触发编码器重置⇒全量重编码 |

要点：

- **单点修改帧的 67–79% 是 paint walk**，而 walk 应该只访问"被标脏节点 + 其祖先"（`paint/pass.rs:539-541` 有标记闸门），实际却是 **O(总子节点数)**——见 §3.4 与 §7 的结构性原因。
- **滚动帧**基本没有 paint（0.1 µs），成本集中在 compose 的 **O(lane) 段扫描**（13.7 µs/10k lane）。
- **文本/表格/DPR 帧的分配量是 0.65–2.7 MiB/帧**，而单点修改帧只有 736 B/帧 ⇒ 文本与编码路径是分配热点。
- **resize 的 84% 是 taffy 全量布局**；DPR 的 62% 是实例编码器重置后的全量重编码。

### 3.3 插桩与计数分配器自身的偏差（对照）

| 场景 | probe（无 record 捕获） | criterion（无插桩） | 差 |
|---|---|---|---|
| idle 1000 | 0.2 µs | 0.50 µs | 打点噪声（差值 <1 µs，均在噪声内） |
| 单节点色变 1k | 10.9 µs | 29.6 µs（`frame_incremental_1k`） | criterion 的 fixture 多 1 个 fanout 节点且含 `black_box`；两者同数量级 |
| 滚动 10k | 22.6 µs | 63.0 µs（`scroll_1px_10k`） | criterion fixture 的 10k 行在被裁剪的 viewport 内，damage/槽位工作量更大 |
| 文本 320 全变 | 1482 µs | 1833 µs（`text_update_320`） | 一致（−19%） |

> 关键教训：**带 `test-support` 时每帧会多出 `FrameRecord` 捕获**（`window/frame.rs:229-241`：把全部图元复制成 `QuadRecord`/`PrimitiveRecord`）。首版插桩（保留捕获）在 10k 场景测到 **1223 µs/帧**，关掉捕获后同一场景是 **22.6 µs**（53×）。本报告的全部阶段占比都来自"关闭捕获"的构建；这也是为什么 §9.1 的"稳态帧"门禁不能带 `test-support` 跑。

### 3.4 阶段 → slot 映射与合并说明

| 实际阶段 | 所在 slot（打点位置） | 备注 |
|---|---|---|
| pre（timers/completions/compositor supervise/poll_resources/events.trim/hud/scroll normalize/focus repair） | `S_ANIM` 的区间 | 常 <0.2 µs |
| tick_animations / popup_tick / needs_frame+budget / begin_frame | `S_POPUP_TICK` / `S_NEEDS_FRAME` / `S_BEGIN` / `S_STYLES` | 均 <0.5 µs |
| refresh_styles(1) | `S_FOCUS_PASS` | 单点色变帧 0.1 µs（只评 1 个绑定） |
| pass_focus + refresh_styles(2) | `S_A11Y_ONLY` | 表格场景 750 µs ⇒ 大绑定集时这里才是样式热点 |
| refresh_text | `S_IMAGES` | 与 `layout(taffy)` 合并计入该 slot（`S_IMAGES` 被打两次点） |
| layout(taffy) | `S_IMAGES`（合并） | resize 场景该 slot = 256 µs（几乎全是 layout） |
| layout_text | `S_SCROLL_WINDOW` | 文本场景最大单项 |
| compose(encode) | `S_STATS` | 滚动/DPR 帧的主导项 |
| paint walk | `S_ORDER` | 单点修改帧的主导项 |
| order rebuild | `S_DELTA` | 结构变化时才有值 |
| delta collect / absorb | `S_ABSORB` / `S_COMPOSE` | |
| submit_gpu + commit tail | `S_TRAILING` | 无渲染器时仅剩 `pending_delta` 清理 |

---

## 4. 扩展性曲线

单位：帧中位数（µs）。"全重绘"= 每次 `set_size` 交替两个尺寸触发整帧。

### 4.1 节点数（单节点色变 / 全重绘）

| 节点数 | 单点色变 | ns/节点 | 全重绘 | ns/节点 |
|---|---|---|---|---|
| 103 | **3.6** | 35 | 16.7 | 162 |
| 1 003 | **10.8** | 10.8 | 148.6 | 148 |
| 10 003 | **95.1** | 9.5 | 1 983.7 | 198 |
| 50 003 | **775.7** | 15.5 | 19 985.3 | 400 |

- 单点色变在 1k→10k 增长 8.8×（节点 10×），**10k→50k 增长 8.2×（节点 5×）⇒ 超线性出现点 ≈10k**（50k 时 15.5 ns/节点，是 10k 的 1.6×）。
- 全重绘 1k→10k 增长 13.3×（节点 10×），10k→50k 增长 10.1×（节点 5×）⇒ **全重绘在 10k 以上已明显超线性**（400 ns/节点 @50k）。

### 4.2 文本节点数（所有文本全变）

| 文本节点 | 帧中位数 | µs/节点 | 分配/帧 |
|---|---|---|---|
| 96 | **382** | 3.98 | 2.4 MiB |
| 1 000 | **15 204** | 15.2 | 10.9 MiB |
| 5 000 | **91 827** | 18.4 | 82.4 MiB |

⇒ **文本是全局最差扩展性**：4.6× 的每节点成本退化（96→5000），且 5000 文本节点一帧 **92 ms**（≈11 fps）。超线性出现点 ≈**1 000 文本节点**。分配随之到 82 MiB/帧。

### 4.3 嵌套深度（1001 个绘制节点，单点色变）

| 深度 | 2 | 8 | 32 | 128 |
|---|---|---|---|---|
| 帧中位数 | 10.9 | 10.9 | 11.4 | **13.7** |

⇒ 深度本身不是瓶颈（128 层只 +26%）；**宽度（兄弟数量）才是**（见 §3.4 paint walk 的 O(children)）。

> 附带发现（布局契约）：给容器设置 `layout_override` 后，**其子节点完全不参与布局**（`layout/taffy_tree.rs:88-92` 直接返回 outer size，不下钻）。首版深度场景因此 0 lane / 0 图元。写页面/门禁 fixture 时不可用 `layout_override` 包裹子树。

### 4.4 脏节点比例（10k 节点，全部绑定同一信号）

| 脏比例 | 脏节点 | 帧中位数 | µs/脏节点 |
|---|---|---|---|
| 1% | 100 | **188** | 1.88 |
| 10% | 1 000 | **1 117** | 1.12 |
| 100% | 10 000 | **9 594** | 0.96 |

⇒ 每个脏节点的边际成本 ≈**1 µs**（样式求值 + lane 重建 + 编码 + delta 复制），与总节点数无关；但 **1% 脏时的固定底噪 188 µs 才是问题**（单点色变同样有约 10 µs 的底噪，其中 7 µs 是 paint walk 的全子节点遍历）。

---

## 5. 内存

### 5.1 实测常驻堆（计数分配器；`resident` 组，3 帧后测量；含 App/Window/节点树/Scene/缓存）

| 场景 | 节点数 | 常驻 | 每节点 |
|---|---|---|---|
| 纯 box | 102 | **0.8 MiB** | 8.2 KB（含固定开销） |
| 纯 box | 1 002 | **3.8 MiB** | 3.9 KB |
| 纯 box | 10 002 | **37.0 MiB** | 3.79 KB |
| 纯 box | 50 002 | **159.5 MiB** | 3.27 KB |
| 纯文本 | 1 002 | **7.8 MiB** | 7.8 KB |
| 纯文本 | 5 002 | **73.7 MiB** | **15.1 KB** |

- **纯 box ≈3.3–3.8 KB/节点**（解析式估计 1.65 KB/节点，实测是它的 2 倍：差额来自 `Scene` 图元、lane arena、脏集合、`Arena` 槽、以及分配器对齐/碎片）。
- **纯文本 ≈7.8 KB/节点（1k）→ 15.1 KB/节点（5k）**：文本节点的每节点内存随总数**上升**（`ShapedText`/`ShapedLine`/parley 内部布局随字形数线性增长，且形状缓存 16 MiB 上限之外仍有每节点常驻副本）。
- 50k 节点 **159.5 MiB** 还没算 GPU 侧（字号页 4 MiB、图片图集 ≤64 MiB、实例缓冲 128 B/实例）。

### 5.2 结构解析（源码依据）

| 项 | 每节点 | 依据 |
|---|---|---|
| `Node` 本体 | **336 B**（硬上限，已有断言；Linux 328 B） | `node/tree/tests.rs:20-22,288-293`
| 节点侧表（13 张 `Vec<Option<T>>`/`Vec<T>`，按 `NodeId::index()` 直接下标，**只增不减**） | ≈**245 B** | `node/tree/arena.rs:287-343`、`node/tree.rs:434-444`
| `Box<Style>` | ≈620 B（含 taffy `Style` 45 字段） | `node/tree.rs:187`
| `Box<PaintSpec>` | 192 B | `paint/style.rs`（尺寸断言）
| taffy 布局缓存 `ahash::HashMap<NodeId, taffy::Cache>` | ≈250 B/访问过的节点 | `node/tree.rs:433`
| `Primitive` | 80 B + 变体内的 `Vec` | `paint/primitive.rs`（断言 80 B）
| `GpuPrimitive`（实例） | 128 B | `paint/instance.rs:2242`
| `TextContent` / `ShapedLine` / `PositionedGlyph` | 112 B / 80 B / 48 B/字形 | `text.rs:1246,1248`、`paint/primitive.rs:89-94`
| 字形图集 CPU 页镜像 | 4 MiB（2048²×1）+ 彩色 16 MiB | `app/text_pass.rs:25,40-45,167-172`
| 形状缓存 | ≤16 MiB / 1024 条 | `text/cache.rs:10-11`
| payload 池 | ≤4 份（实例字节+ops+clips+geometry），`Mutex` 保护 | `render/frame.rs:208-245`

**三份图元副本**：`Scene` 的 `Vec<Primitive>` → 每变更 lane `Arc::from(primitives.to_vec())`（`render/delta.rs:287`）→ 合成端 `LaneStore` 的 `Arc<[Primitive]>`（`render/delta.rs:353-366`）。10k 图元时 ≈0.8 MB × 2–3。

**只增不减的三个后果**（都为实测所见）：
1. 侧表/Arena 用高水位常驻：删 9k 再建 9k 不额外占，但**峰值后不回落**。
2. 文本节点内存随总量上升（7.8 → 15.1 KB/节点）。
3. 设计文档 §9.3 声称"实例缓冲装载期按上限一次分配"，**实现是 `with_capacity(256)` + 摊还倍增**（`paint/instance.rs:475,603-609`）。

---

## 6. GPU / 提交侧

离屏 D3D12（`Window::enable_offscreen_renderer`），20 帧平均；`GpuTimer` = D3D12 timestamp query heap（`render/windows/timer.rs:24-88`）。

### 6.1 硬件 vs WARP

| 场景 | 适配器 | draw call | 实例数 | GPU 时间 | 上传(CPU, 首帧) | 帧 CPU |
|---|---|---|---|---|---|---|
| 1k box | **RTX 5080** | **8** | 1 000 | **20.6 µs** | 1 789 µs | 0.3 µs（后续帧空闲） |
| 10k box | RTX 5080 | **8** | 10 000 | **21.6 µs** | 3 015 µs | 0.3 µs |
| 2k 文本 | RTX 5080 | **6** | **36 000**（18 字形/节点） | **18.7 µs** | 6 712 µs | 0.3 µs |
| 10k 行滚动 | RTX 5080 | **1** | 10 000 | **10.3 µs** | 117 µs | 258.6 µs（同步提交） |
| 1k box | **WARP**（Microsoft Basic Render Driver，FL 12_1） | 8 | 1 000 | **6 221 µs** | 363 µs | 0.3 µs |
| 10k box | WARP | 8 | 10 000 | **4 069 µs** | 895 µs | 0.2 µs |
| 2k 文本 | WARP | 6 | 36 000 | **10 786 µs** | 1 616 µs | 0.3 µs |
| 10k 行滚动 | WARP | 1 | 10 000 | **3 638 µs** | 30 µs | **3 783 µs**（同步等 fence） |

- **draw call 1–8，符合设计目标 ≤8**（`design/custom-gui-engine-design.md:1672`）；实例数与文本字形数成正比（18 实例/文本节点）。
- **GPU 时间 10–22 µs**（4K 分辨率离屏目标），远小于 CPU 侧帧时间 ⇒ **当前瓶颈完全在 CPU**。
- **WARP 是 190–575× 慢**（4–11 ms/帧），且离屏同步提交会把 GPU 时间串行进帧 CPU（滚动场景 3.8 ms）⇒ 任何"离屏同步"路径都不能作为门禁的帧时间基准。
- 适配器能力：`vendor=0x10DE device=0x2C02 vram=15977MiB FL=12_2 SM=6_8 binding=3(即 bindless) tiled=4 native16=true root_sig=1 max_sampler_heap=4080 cast_srgb=true debug_layer=false warp=false`（引擎启动日志原文）。

### 6.2 `GpuTimer` 现状：可用，但产品里看不到

| 事实 | 位置 |
|---|---|
| `GpuTimer`（timestamp query heap + readback）实现完整，Windows/macOS/Linux 各一套 | `render/windows/timer.rs:24-136`、`render/timer.rs:1-54`
| 同步/离屏路径**已经解析出 GPU 时间**并塞进 `FrameTimings` | `render/windows/compositor/timings.rs:57-63`
| 但那段 `FrameTimings` 是函数局部变量，`submit_snapshot` 返回后**被丢弃** | `render/windows/compositor.rs:381-404`（本报告插桩在此处接出，见 §8.2）
| 异步窗口路径把 sample 放进 `FrameFeedback.samples` 交回 UI 线程 | `render/windows/renderer.rs:1256-1295`
| UI 侧唯一消费点是 `debug_hud_metrics` 的 `gpu_time`（需 `hud` feature） | `window/record.rs:95-138`
| 离屏 target 的 `timing_sample()` 直接返回 `None` | `render/windows/renderer.rs`（`RenderTarget::Offscreen(_) => None`）

结论：**"有没有 GPU 时间"取决于是否开真实窗口 + hud**；离屏 harness 拿不到（本报告靠 1 行插桩接出）。这与设计文档 §2.10 的"CPU 侧 build/layout/shape/paint 分段尚未分别建模"一致——§2.10 的三个 `Section` 里 `Upload` 记的是 CPU 时间、`Gpu` 只有真实窗口才可见。

---

## 7. 结论

### 7.1 Top 5 热点（按"能不能挂到真实页面上"排序）

| # | 热点 | 证据 | 量级 |
|---|---|---|---|
| 1 | **paint 遍历是 O(总子节点数)**：`paint_node` 对每个被访问节点遍历**全部**子节点，且循环里每取一个子节点都重新 `tree.get(node)`（冗余 arena 查找） | `paint/pass.rs:653-657`；单点色变帧 7.3 µs@1k / 74.8 µs@10k / ~375 µs@50k，占该帧 67–79% | 10k 节点 75 µs，50k 375 µs |
| 2 | **文本行布局（layout_text）**：断行 + 光栅化 + 图集写入，每节点 2 µs；32 个文本节点的整帧 1.48 ms | `app/text_pass.rs:677-864`、`text/shape.rs:1161-1326`；320 节点帧 634 µs（43%），分配 731 KiB | 1k 文本 2.3 ms，5k 文本 11.5 ms |
| 3 | **文本整形（refresh_text）每变必重建 `ShapedText`**：parley Layout 重建 + `Box<dyn Fn>` measure 闭包重建；1000 文本节点 5.1 MB/帧分配 | `app/text_pass.rs:608,659-667`、`node/tree/content.rs:182-186`；1k 文本 15.2 ms/帧、10.9 MiB/帧 | 5k 文本 92 ms/帧、82 MiB/帧 |
| 4 | **taffy 全量布局**：resize / DPR 的 84% 时间；1.6 ms@10k、20 ms@50k；每节点一张 `taffy::Cache` 放在 `ahash::HashMap` 里 | `window/frame.rs:407-414`、`node/tree.rs:433`、`layout/taffy_tree.rs:38-66` | 10k 1.98 ms 全重绘 |
| 5 | **实例编码 compose 的 O(lane) 扫描 + DPR 全量重编码**：滚动帧 61%（13.7 µs@10k lane），DPR 变化 282 µs@2k | `paint/instance.rs:809-845`、`render/compose.rs:60-137` | 10k lane 14 µs/帧 |

补充（次一级，但数量级同等重要）：**`FrameStats` 统计本身 O(lane)**（test-support 下 4.7 µs@10k lane）、**每帧 payload 池 2 次 `Mutex`**、**合成器 `supervise()` 每帧 1 次 `Mutex`**。

### 7.2 三个结构性瓶颈（微优化解决不了）

**B1 · 保留式节点树 + 每帧全树扫 → "增量"只是"少画一点"，不是"少看一点"。**
设计目标（设计文档 §3.1）：改一个 label = 1 个节点重绘 + 1 个 damage rect。实测：改 1 个节点仍是 **O(总节点数)**——paint 遍历子节点（`pass.rs:653`）、`rebuild_order_only` 全树 DFS（`pass.rs:709-729`）、compose 全 lane 扫描（`instance.rs:809-845`）、`FrameStats` 全 lane 统计（`window/frame.rs:274-290`）。10k 节点单点修改 95 µs、50k 776 µs；**没有任何"脏节点 → 受影响 lane"的正向索引**。这条不解决，"性能最优先重构"就是在优化 90% 的空转。

**B2 · 文本是独立的全量管线，且与节点树耦合在"每节点一份排版对象"上。**
一次文本变更 → 新 `ShapedText`（parley Layout，含 `break_all_lines` 三次，`text/shape.rs:87-103`）→ 装 measure 闭包（`content.rs:182-186`）→ `ShapedLine` + `PositionedGlyph` Vec → 字形光栅 + 图集写入 → `Primitive::GlyphRun` → 实例。全程无行级/run 级复用、无跨节点共享（相同文本不同节点各存一份）。实测 4.6× 的每节点成本退化与 15.1 KB/节点内存都指向这里。**这是 5k 文本 92 ms 的直接原因，也是"markdown/表格/信息流"类页面的天花板。**

**B3 · 内存只增不减 + 同一份数据 3 份副本 + 每节点多次堆分配。**
13 张侧表 `Vec<Option<T>>` 按节点索引、永不 truncate（`node/tree/arena.rs`）；每节点至少 `Box<Style>` + `Box<PaintSpec>` 两次堆分配（有 paint 时）＋ taffy cache entry；图元在 `Scene` / `SceneDelta` / `LaneStore` 三份（`delta.rs:287,353-366`）；payload 池 4 份。实测 **3.3–3.8 KB/节点**（解析式 1.65 KB 的 2 倍），50k 节点 160 MiB 且峰值后不回落。**"每节点 336 B 硬上限"这个约束其实没约束住常驻内存。**

### 7.3 "性能最优先重构"必须保住 / 必须重做

**必须保住（已经做对了，不要动）**
1. **空闲判定与 a11y-only 短路**：idle 0.5 µs 且与节点数无关；10k 节点 a11y-only 帧 6 µs（`window/frame.rs:78-87`、`app/frame.rs:108-128`）。
2. **滚动槽位快路径**：10k 行滚动 1 px 只有 22.6 µs，且 **0 个 lane 重编码、0 字节实例上传**（`window/paint.rs:89-99,260-309`）。这是全引擎最有效的一条增量路径，重构时必须原样保留语义。
3. **lane 级段复用 + delta 只发变更 lane**：单点修改帧分配仅 736 B、delta 0.35 MB@10k。
4. **变高虚拟列表**：10k 行只挂 24 个节点，滚动帧 8.7 µs。
5. **静态几何通道（X5）**：分块 lane + 页级上传，draw call 1–8。
6. **几何/图元的 128 B/80 B 布局与 bindless 批次**：draw call 已达标（≤8）。

**必须重做（结构级）**
1. **帧遍历模型**：不要"每帧从 root 走一遍"。要么（a）让 `paint`/`compose`/`stats` 直接消费"脏集 + 受影响 lane 列表"（正向索引，节点→lane 已有 `Node.lanes`，缺的是失效反向表）；要么（b）把 lane 编码从"树遍历"改成"脏 lane 列表驱动"。同时删掉 `tree.get()` 的循环内重复查找。
2. **文本管线**：引入真正的"排版对象缓存 + 行级增量"（键含字体栈/宽度/样式；同一 `ShapedText` 可被多节点 `Rc` 共享），并把字形光栅/图集写入移出关键路径（或按行缓存脏区）。
3. **内存布局**：热/冷字段分离（SoA）+ 侧表收缩（`text_slots` 只给文本节点、taffy cache 换成按节点索引的 flat `Vec` 而不是 `HashMap`）+ 图元单一副本（delta 用 `Arc` 共享 `Scene` 的图元，不做 `to_vec()`）。
4. **编码与提交**：编码器增量化（DPR/scale 变更时不要整表重置）、把同步等 fence 的提交路径彻底移出 UI 线程。
5. **可观测性**：把 CPU 分段（build/layout/shape/paint/encode/submit）做成引擎内建、release 可见的计数器，`GpuTimer` sample 接回 HUD（本报告 §8.2 的 1 行插桩就是最小实现）；否则"性能最优先"没有回归护栏。

### 7.4 需要架构设计回答的问题

1. **节点树是保留式还是"脏集驱动"？** 现在的组合（保留树 + 每帧全树扫）是所有测量里最差的一点。是否接受把 `paint`/`compose` 改成"脏 lane 列表驱动"（需要 `lane → 祖先 clip 链` 的预计算）？
2. **文本对象的粒度是什么？** 每节点一份 `ShapedText`，还是"文本内容+样式+宽度 → 共享排版对象"，节点只持有 `Rc`？（决定 5k 文本是 92 ms 还是 O(变更)）
3. **每节点常驻预算到底给多少？** 实测 3.3–3.8 KB/节点（50k = 160 MiB）。可接受的上限是多少？若目标 1 KB/节点，则 `Box<Style>`+`Box<PaintSpec>`+13 张侧表+taffy cache 都必须重排。
4. **damage 能否成为唯一的部分重绘驱动？** 目前 damage 只用于"发布 plan"，paint 是否重建 lane 仍由每次全扫决定。
5. **编码/提交的线程边界**：是否强制"编码必须在合成线程、UI 线程绝不等待 GPU"？（离屏路径现在同步 258 µs–3.8 ms，WARP 下 3.8 ms）
6. **门禁口径**：帧时间门禁用"真实窗口 + 硬件 GPU"还是"离屏 + 无 test-support"？（本报告证明带 `test-support` 会因 `FrameRecord` 捕获失真 53×）

---

## 8. 插桩 diff 摘要

全部改动只存在于 `%TEMP%\kytrix-perf-pb`（`9e74dc0c` 的源码副本），**主工作树零改动**（`git status` 只多出本报告）。

### 8.1 新增 feature 与模块

| 文件 | 改动 |
|---|---|
| `crates/ui_core/Cargo.toml` | +1 行：`perf-probe = []` |
| `crates/ui_core/src/lib.rs` | +9 行：`#[cfg(feature = "perf-probe")] pub mod perf_probe;` + `perf_mark!` 宏（feature 关闭时展开为空语句，不影响生产构建） |
| `crates/ui_core/src/perf_probe.rs` | **新增 279 行**：29 个 slot 的 `Instant` 打点累加器（单 `thread_local!` 结构，一次 TLS 访问/slot）、`begin_frame`/`end_frame`/`FrameGuard`(Drop)、计数分配器回调 `on_alloc`/`on_free`（`phase` 决定归属 slot）、`note_timings`（D3D12 GPU timestamp）、`GpuReport`、`tick_overhead_ns` 自校准 |

### 8.2 帧链路打点（每处 1 行 `crate::perf_mark!(S_xxx);`）

| 文件 | +行 | 打点位置 |
|---|---|---|
| `app/frame.rs` | +25 | `begin_frame` + guard + 21 个阶段边界（timers / anim / popup_tick / needs_frame / begin / styles / focus_pass / a11y_only / text_refresh / images×2 / layout / layout_text / scroll_window / canvas_text / popup_settle / edit_sync / paint_walk / stats_build / publish_decision / trailing） |
| `window/paint.rs` | +5 | 拆分 `paint walk` / `order rebuild` / `delta collect` / `absorb` / `compose` |
| `window/frame.rs` | +2 | `publish_decision` / `submit` / `trailing` |
| `window.rs` | +16 | `mod record` 提升为 `pub(crate)`（仅 perf-probe feature 下）；`enable_warp_offscreen_renderer`；`probe_gpu_report` |
| `window/record.rs` | +17 | `perf_render_stats`（暴露 `RenderStats` 的 draw call / 实例 / 几何上传字节） |
| `window/surface.rs` | +10 | `enable_warp_offscreen_renderer` |
| `render/windows/compositor.rs` | +2 | `submit_snapshot` 末尾 `perf_probe::note_timings(timings.samples())`——**把离屏同步提交里本来被丢弃的 GPU timestamp 接出来** |

### 8.3 场景驱动（example，不进库）

| 文件 | 行数 | 内容 |
|---|---|---|
| `crates/ui_core/examples/perf_probe.rs` | 978 | 计数分配器 `#[global_allocator]` + 场景构造器（boxes / bound color / bound opacity / text grid / markdown / table / scroll / virtual list / popup / dialog+scrim / menu）+ 24 个场景 + 4 组扩展性曲线 + `resident` 组 + JSON 输出（每 slot 中位数 ns / 字节） |
| `crates/ui_core/examples/perf_gpu.rs` | 252 | 离屏 D3D12（可选 `--warp`）：draw call / 实例 / 几何上传字节 / GPU timestamp / 上传 / present |

### 8.4 插桩自身的成本（必须扣除的部分）

- 每次 `perf_mark!`（一次 `Instant::now` + 一次 TLS 往返）实测 **25 ns**（`tick_overhead_ns` 自校准，100 000 次取均值）。
- 每帧 29 个打点 ⇒ **≈0.7 µs/帧 固定开销**。对 idle 帧（0.3 µs 量级）是数量级误差，因此 **idle 数字以 §2 的 criterion 无插桩值为准**；对 ≥20 µs 的帧 <4%，可忽略。
- 计数分配器回调：每次 alloc 一次 `AtomicBool::load(Relaxed)` + 命中时 TLS 累加。用同一场景的 `counting=true/false` 对照（§3.3）量化其影响。


---

## 9. 负载画像与门禁场景

### 9.1 真实应用的页面与最坏情况（静态源码计数，未运行应用）

| 页面 / 场景 | 定义（file:line） | 节点规模 | 文本量 | 动画 | 虚拟化 |
|---|---|---|---|---|---|
| **工作区页**（默认页） | `crates/kytrix/src/shell/pages.rs:21`、`crates/kytrix/src/shell/workspace/stage.rs:94` | 每 pane 一个 widget 实例 + 一条帧路由（`stage.rs:144-149`）；pane 数**代码无上限**（`crates/app_config/src/workspace.rs:33-41`） | 由 pane 内 widget 决定 | 取决于 widget | widget 内决定 |
| **图库浮层** | `crates/kytrix/src/shell/workspace/gallery.rs:22` → `crates/widget_gallery_ui/src/gallery.rs:887` | 23 卡 × 6 节点 ≈ 138 + chrome ≈ 175；**覆盖层不释放原 pane 且仍每轮 sync**（`stage.rs:240-245`） | 名称/描述 | 无 | ❌ 双层 `for` 全量重建（`gallery.rs:634-719`） |
| **设置页** | `crates/kytrix/src/shell/pages.rs:125-145` → `crates/settings_ui/src/settings.rs` | 侧栏 16 项（虚拟列表）+ 子页；切页**释放重建**（`settings.rs:395-402`） | `ai.translation` 页 26 文本（最坏 34） | 0 处 `animate`（只有 hover 150ms + 浮层） | 侧栏✅ / 页面❌ |
| **标题栏**（常驻） | `crates/kytrix/src/shell/title_bar.rs:67` | 市场菜单 5 行固定（`market_participants_ui/src/menu.rs:96,433-444`）、账号菜单 4 行、工作区菜单虚拟列表 | 每行 2-4 文本 | Loading 时每行 Spinner（**连续**） | 工作区菜单✅ |
| **widget：order_book** | `crates/widgets/order_book/src/model.rs:15-17`、`src/view.rs:83,1504-1551` | 两 `List`，窗口档 25/50/100 行 | 3 文本/行 | **唯一 16 ms 自续期定时器（≈62.5 Hz）**，收敛 ≈0.58 s | ✅ |
| **widget：watch_list** | `crates/widgets/watch_list/src/model.rs:18` | ≤100 行 × 8 列 | 8 文本/行 | 行情流驱动 | ✅ Table |
| **widget：x / news 信息流** | `crates/widgets/x/src/view.rs:2067`、`news/src/view.rs:971-987` | 50 条；x 每行 ≤4 媒体瓦片 | **正文不截断** | 无定时器 | ✅ variable 列表 |
| **markdown 长文 / 宽表** | `crates/ui_kit/src/kit/markdown.rs:91-129`、`markdown/table.rs:11-14`、`markdown/build.rs:1087-1136` | 表 **200×20 上限 = 8,401 节点**；每行 1 行节点 + 2×列 + 1 分隔线 | 单 cell 度量上限 1024 字符；文档 16 k | 无 | ❌ eager 全建 |
| **更新对话框** | `crates/updater_ui/src/dialog.rs:151-163,477-486` | markdown 全量重建 ×5 形态 | release notes 全量（manifest 64 KiB 上限） | 下载中 Spinner | ❌ |

**帧驱动事实**（决定"稳态帧"到底有多少）：

- **空闲 0 fps**：节奏线程在无动画时关闭，纯消息驱动（`platform/windows/event_loop/pump.rs:197-201,651-654`）。
- **动画中**：pacing 间隔 = 1/refresh_hz，钳制 `[1 ms, 100 ms]`，无显示器信息回退 16 ms（`pump.rs:53,59-72,245-254`）。
- **连续帧唯一判据** = `app.has_animations()`（`app/animation.rs:217-223`）。
- **每轮泵都跑 `run_frame_hook`（即使不出帧）**：shell `tick` + 全部 widget `sync`（`pump.rs:646-649`、`crates/kytrix/src/shell/root.rs:159-205`）——**这是一个独立的、与帧无关的每轮成本**，门禁必须单独测。
- 每窗口二次门禁：同一 refresh 周期内第二次请求被推迟（`window/frame_budget.rs:15-42`）。

**四个最坏情况**：

| 维度 | 最坏 | 依据 |
|---|---|---|
| 节点数 | 图库浮层叠加在工作区上（**原 pane 不释放仍在 sync** + 138 卡 + 真实 widget 预览实例）；单子树硬上限是 markdown 表 200×20 = 8,401 节点 | `gallery.rs:821-846`、`stage.rs:240-245`、`markdown/table.rs:11-12` |
| 文本体积 | x / news 信息流（正文不截断）；单屏绝对值最大是更新对话框的 release notes markdown | `x/src/view.rs:2067`、`updater_ui/src/dialog.rs:477-486` |
| 动画成本 | order_book 16 ms 自续期（≈62.5 Hz）；持续时间最长的是 widget 占位 Spinner（Loading 期间永久连续） | `order_book/src/view.rs:83,1504-1551`、`widget/src/ui/placeholder.rs:47-78` |
| 浮层 churn | 更新对话框（每次状态切换 close+release+整框重建，含 markdown 全量重解析与 4,000 次 `measure_text` 列宽测量）；次席图库搜索每次按键重建 23 卡且无防抖 | `updater_ui/src/dialog.rs:151-163`、`markdown/table.rs:123-139`、`gallery.rs:721-727` |

**多窗口**：生产路径**只有一个窗口**（唯一 `create_window` 调用：`crates/kytrix/src/shell/root.rs:47`，1280×960、最小 800×600、自绘标题栏）；其余 200+ 处都在测试/bench/example 里。所有弹层都是同窗口引擎 popup 栈。**门禁不需要多窗口场景**，但需要"单窗口 + 大子树"。

### 9.2 必须纳入性能门禁的 8 个真实场景（按预期成本降序）

| # | 场景 | 镜像代码（file:line） | 参数区间 | 观测指标 |
|---|---|---|---|---|
| G1 | `workspace_multi_pane` | `kytrix/src/shell/workspace/stage.rs:144-149`；pane 无上限 | pane 1/4/9/16 × {empty, watch_list, order_book, candlestick}；视口 1280×960、800×600 | 帧 CPU p50/p95、节点数、painted lane 数、`run_frame_hook` 时长 |
| G2 | `orderbook_depth_animation` | `widgets/order_book/src/view.rs:83,1504-1551` | 深度档 25/50/100；tick 10/50/250 ms；reduce_motion 开/关 | 连续帧时长、每帧重绘行数、canvas quad 数、掉帧 |
| G3 | `x_feed_media` | `widgets/x/src/view.rs:2067,2016-2053` | 条目 10/50；媒体 0/1/4；正文短/长 | 图片上传字节、图集占用、shape 次数、帧 CPU |
| G4 | `markdown_wide_table` | `ui_kit/src/kit/markdown/table.rs:11-14,123-139`；`build.rs:1087-1136` | 表 50×5 / 100×10 / 200×20；cell 5/60/1024 字符；文档 7 KiB/100 KiB | 建树耗时、节点数（上限 8,401）、`measure_text` 次数、外观切换重建耗时 |
| G5 | `gallery_overlay_live_preview` | `widget_gallery_ui/src/gallery.rs:634-719,821-846`；`stage.rs:240-245` | 背后 pane 1/4/9；预览 empty/candlestick/watch_list；搜索逐字符输入 | 打开前后节点差、每次按键重建耗时、pane sync 是否照跑 |
| G6 | `updater_notes_markdown` | `updater_ui/src/dialog.rs:151-163,477-486` | notes 7/30/64 KiB；含 0/1/10 张表；形态切换 4 次 | 打开耗时、重建次数/耗时、节点峰值 |
| G7 | `instrument_selector_virtual` | `instrument_selector_ui/src/instrument_selector.rs:965-979,1178-1207` | 行数 500/3,000/10,000；匹配 0/半/全 | 每帧挂载行数（应恒 ≈20）、`set_items` 耗时、匹配延迟 |
| G8 | `settings_translation_page` | `settings_ui/src/pages/translation/table.rs:115-122`、`page.rs:515-518` | 模型数 2/5/8；下载中/空闲 | 每帧 sync 时长、每帧 `fs::metadata` 次数、切页耗时 |

**与既有基准的衔接**：G4 可直接复用 `crates/ui_kit/benches/markdown.rs`（`build_table_10k` / `table_widths_200x20`）；G1/G2 底座是 `crates/ui_core/benches/perf.rs` 的 10k fixture。**其余场景目前全部缺失**——现有 bench 只测引擎原语与 markdown，不测真实页面组合。

**缺口（门禁设计必须补的观测面）**：
1. 没有"每轮泵（不出帧）"的耗时观测 —— `run_frame_hook`（`pump.rs:646-649`）在稳态下是唯一的持续成本，却完全没有埋点。
2. 没有常驻内存埋点 —— `perf.rs` 只上报 `uploaded_bytes`（`perf.rs:150-152,564-567`），无 allocator 计数；`ui_kit/benches/markdown.rs:36-53` 已有 `CountingAllocator` 可复用。
3. 没有 GPU 时间门禁 —— `GpuTimer` 采样在离屏路径被丢弃（见 §6）。

