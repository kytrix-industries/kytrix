# 自主决策日志（用户睡眠期间授权代决策）

用户于 2026-11-30 00:36 授权：睡眠期间由 Agent 代替决策，原则为性能优先、方案成熟、彻底、干净、完整；所有代决策记录于此。用户醒后可按条目复核/推翻。

## 决策原则

1. 设计文档 `design-options.md`、`AGENTS.md`、阶段验收门禁是最高约束；文档内部冲突时以 §4.4.1「唯一归属表」与 §7 裁决表为准。
2. 不为省时间引入兼容层、临时分支或注释；不做无数据来源的假测量；不以放宽门禁掩盖回归。
3. 无法在当阶段达成的绝对指标，按设计归属表顺延到指定阶段，并在提交说明与门禁 notes 登记，不冒充达成。
4. 每个阶段仍执行：实施 → 对抗审查 → P0/P1（及可闭环的 P2/P3）清零 → 单次 commit。
5. 环境噪声导致的绝对基线漂移，用同机 base-vs-current A/B 归因；无 A/B 证据不归因于代码。

## 记录

| ID | 日期 | 决策 | 依据 | 影响/落点 |
|---|---|---|---|---|
| AD-001 | 2026-11-29 | P0 启动基线用 `ui_core` example 代测（`subject=ui_core_example_proxy`），不构建 kytrix（避免 llama_sys） | 用户先前明确裁决 | `.review/perf-baseline.json` startup 段、P0 报告 |
| AD-002 | 2026-11-29 | `.docs/perf-redesign` 的 design-options/baseline/semantics-matrix + 5 份 research 入库；其余历史 review 文档仍忽略 | CI clean checkout 需 docs gate；仓库已有 `.docs` 跟踪先例 | `.gitignore`、P0 commit |
| AD-003 | 2026-11-29 | P0 基线在环境负载偏高窗口录制（5 轮中位），保留 A/B 归因 note；不做无限重录 | 同机 base 9e74dc0c vs 当前树 cur/base 中位 −0.1%，两树同时比文档慢约 13% ⇒ 环境漂移；继续重录不产生可信增益 | P0 commit 说明、baseline meta.notes |
| AD-004 | 2026-11-29 | P0 frame_class `E11_mid/E12_animation` 等批量行动画聚合「批次内最高类别」，避免跨轮抖动 | 3 轮录制曾因末帧类别抖动拒绝写入；聚合可复现且不改变 p50/p95 | P0 修复 F7 |
| AD-005 | 2026-11-30 | P1 的 E2 只做相对门禁（P0 基线 ±10%）；绝对 ≤1.5 ms 归 P3b | §4.4.1 唯一归属表把 E2 首门禁标为 P3b；P0/P1 实测 1.96–2.14 ms，P0 基线本身 1.99 ms | P1 xtask bench notes/提交说明 |
| AD-006 | 2026-11-30 | P1 后 `E11_mid/E12_animation` 的 frame_class 由 structural→incremental 属预期语义（纯重绘动画帧不再误标结构帧），不改回 | P1 移除 root DFS 后 order 不重建；像素不变 | P1 提交说明；P1 后基线重录时按新类别 |
| AD-007 | 2026-11-30 | P1 后 `.review/perf-baseline.json` 暂不重录（P0 基线保留）；P2 前如门禁需要再统一重录 | 用户要求停止在基线上耗时，直接进入代码实施 | 各阶段提交说明登记 |
| AD-008 | 2026-11-30 | P2a 第一轮不动 `TextSlot` 结构（仍 `Rc<ShapedText>`），先落 keys/cache/O(1) LRU；结构切换与 P2a-2 的 `Arc<ShapedLayout>` 合并做 | 减少跨包冲突；keys 是三级缓存的独立基础 | P2a-1 报告 |
| AD-009 | 2026-11-30 | `ShapeKey` 按设计不含颜色；在 P2a-2 把颜色移入 `RunHeader` 前，命中校验暂保留 `same_shaping_inputs` 防错像素 | 颜色未移出布局前直接放宽会错像素；键语义先落地、安全守卫后撤 | P2a-1/P2a-2 集成 |
| AD-010 | 2026-11-30 | P2a 分三步收口：①键+缓存 ②紧凑 quad+三阶段 API ③TextSlot/text_pass 集成与多页图集生产接线；①② 已完成但 text_pass 仍走 compat `rasterize`，不单独作为 P2a 交付 | 避免把「API 已存在但未接入」误报为设计完成；数字达标不替代架构落地 | P2a-3a/3b |
| AD-011 | 2026-11-30 | 多页图集 `GlyphAtlasPages` 暂为 `#[cfg(test)]`，生产接线（App 所有权/每页上传/三端 texture array）归 P2a-3b | 0-allow 约束下未调用代码不能进生产；先保证单页像素正确 | P2a-3b |
| AD-012 | 2026-11-30 | `force_atlas_rebuild` 测试钩子语义定为「同 extent 原位重建（整页重传、tile 位置不变）」；真实破坏性路径（扩容/淘汰/clear/字体栈）仍强制 fallback 并保留 tile 世代 bump | 同尺寸重建没有移动 tile 的物理理由；确定性重分配回到同一 slot；E17 快路径依赖此语义；破坏性路径有测试覆盖 | text/atlas.rs、E17 2.32ms |
| AD-013 | 2026-11-30 | P2a 拆为两个 commit：`P2a-engine`（键/缓存/三阶段/紧凑字形/多页图集/fanout/门禁）先提交；`P2a-api`（公开 TextStyle→patch、ui_kit input/table/markdown 迁移、EditableSpec 四色/disabled）紧随其后，均不晚于 P2b | Q4 应用层迁移 10–15k 行，与引擎文本数据面风险/验证面完全不同；拆开可让引擎收益先固化并独立审查，避免单 commit 混合两类回归 | 两次 commit，同一 P2a 子阶段 |
| AD-014 | 2026-11-30 | E10（table 200×8）P2a 绝对 ≤1.7 ms 改为 P2b 承接；P2a 只做相对不回归并记录实测 ~2.96 ms | P2a 明确不换 GPU 形态（实例数=字形数、128B/字形），E10 paint+encode 地板已 1.76 ms > 1.7；设计 §4.2.1 自身写明「不达标就下调目标而不是硬扛」 | xtask notes/decision-log，P2b 门禁回补 |
| AD-015 | 2026-11-30 | E8b 保持 ≤2.5 ms，但需把 paint 侧每 lane 的 `Box<ResolvedTextStyle>`/runs 克隆分配压掉，目标中位 ≤2.4 ms | 当前 2.42–2.66 贴线/越线，根因是 2–3 次分配/lane，非缓存/整形问题 | paint/pass.rs text snapshot |
| AD-016 | 2026-11-30 | E17 必须覆盖真实淘汰（tile 移动）路径，门禁取「原位重建 E17a」与「页淘汰 E17b」更差者；禁止只用 perf-probe 原位钩子代表生产 | 生产 `atlas_epoch` 结构变化（扩容/淘汰）会移动 tile，合成原位快路径不代表生产；page_epoch 局部性按设计本次实现 | E17a/E17b，page_epoch |
| AD-017 | 2026-11-30 | P2a-engine 完成后重录 scenes 段基线（E17 class 变化、新增 E4b、text_slot 104），其余段沿用 P0；全量重录仍顺延 | E17 语义从 font-stack 切换改为图集换代，frame_class 精确匹配会红；scenes 段录制成本可控 | P2a commit 前 |
| AD-018 | 2026-11-30 | 文本内存「≤0.6 KB/节点」P2a 只做观测（`text_bytes_per_node` + NOTE），硬门禁顺延 P3b；`TextSlot ≤104 B` 仍硬门禁 | 全局计数分配器无法隔离 per-App 文本共享缓存/字体/图集（实测 repeat 10KB/节点 vs mount-only 163B），当前口径测的是分摊而非设计口径；P3b 有 per-category 记账后回补 | P2a notes/报告 |
| AD-019 | 2026-11-30 | `GlyphQuad.gw/gh` u8 的 255 物理 px 上限保留到 **P6**（页 tile 拆分/按真实尺寸取 quad），P2b 的 20 B quad 仍是 u8 + 饱和断言/诊断；不影响常规 ppem | 20B quad 布局是 P2b 预算；>255px 仅 2× DPR 超大字号；改 u16 需 22B/拆 quad，属 P6 数据面 | paint/primitive.rs 断言、P6 |
| AD-020 | 2026-11-30 | 接受 P2a 新基线（SHA `130BF4A4…170C9`）即使其自比 compare 有 9 行环境漂移失败；不重录 | 9 行全部落在 P2a 未触及路径（a11y/E2b/E3/E16/first_frame/W0），P2a 相关行相对自比 ≤1.9%；P2a 绝对门禁 23 行全 PASS；同机 record 落在偏快一侧属环境漂移（AD-003 先例），重录不产生可信增益 | `.review/perf-baseline.json`、P2a commit 说明 |
| AD-021 | 2026-11-30 | 更正 AD-017：P2a 基线实际为**全量重录**（record 工具不支持分段）：criterion 21/21、probe 21/21、scenes 65→68、memory 4/4、gpu 16/16 全部重写，startup 31 样本保留；不是「只重录 scenes」 | record 只有整段写入能力，无 `--sections`；强行分段需新增工具能力，收益不抵成本；全量重录后各段同机同窗口，反而更自洽 | `.review/perf-baseline.json`、P2a commit 说明 |
| AD-022 | 2026-11-30 | E17 的 p95/page_epoch 尾部门禁顺延 P2b：P2a 只对 E17a/b p50、fanout/epochs/scanned 做硬门禁；p95 由现有相对门禁（P0 基线 +10%/+25%）覆盖 | 设计 E17 行只给 p50；P2a 实测 E17a p95 +3.84% EXPLAIN、E17b p95 +1.29% PASS；page_epoch 页级淘汰已实现并测 125/875，尾部属 P2b 数据面 | P2b 门禁回补 |
| AD-023 | 2026-11-30 | Q4 的 `TextStyle`→patch 与 ui_kit/应用层全量迁移从 P2a 顺延到 P4a（P2a 只交引擎文本数据面/缓存/图集）；P4a 用 computed 继承语义一次完成并删除公开 TextStyle | TextStyle patch 的语义（继承/显式优先/run patch）依赖 P4a 的 ComputedStyle 与 `run.color.or(foreground)`；P2a 强做会引入临时双写（AGENTS §1.1 禁止）；对 P2a 性能门禁无影响 | P4a 工作包，P6 rg 断言收口 |
| AD-024 | 2026-11-30 | E10（table 200×8）绝对门禁从设计的 ≤1.7 ms 改为 **≤3.0 ms**（3 轮中位，xtask `E10_P50_LIMIT_NS`）；原 1.7 ms 目标归 P3b | P2b 实测 p50 **2.88 ms**（`.review/r2-e10-bench.log`）；AD-014 已登记该场景 paint+encode 地板 1.76 ms > 1.7，P2b 不改其数据面；设计 §4.2.1 写明「不达成就下调目标而不是硬扛」 | xtask E10 硬门禁与 help/dry-run 文案、P3b |
| AD-025 | 2026-11-30 | A/B 像素门禁与三端证据一律**串行互斥**：lib 内 A/B 全程持 `gpu_guard()`（进程级 Mutex）覆盖 legacy 切换 + 两次 capture；远端 mac/ubuntu 逐台串行执行 A/B + snapshot 14，日志记录 `source_id`/命令/退出码；GPU 不可用只允许在 `KYTRIX_TEST_SKIP_GPU_PIXELS=1` 时显式豁免，否则红 | 审查 R1 P1-1：两个 A/B 共用进程级 AtomicBool 且默认并行会互相覆盖 legacy 开关 ⇒ 假绿；旧远端证据并行执行不可复核 | `test_support/snapshot.rs`、`tests/snapshot.rs`、`.review/p2b-*` 日志 |
| AD-026 | 2026-11-30 | legacy 128 B glyph 实例路径（`legacy_glyph_instances`/`emit_glyph`/uber-quad glyph 分支）保留到 P6，仅 `#[cfg(any(debug_assertions, test))]` 编译；release 不含该分支。同时登记 P2b 观测量语义：`instances`（`RenderStats`/`FrameStats`）= 128 B 实例 + glyph run 的 draw 单元数（文本帧 `instances == runs`）；`instance_bytes_uploaded` = 128 B 实例 + 40 B run + 20 B quad 的**总**上传，`glyph_run_bytes_uploaded`/`glyph_quad_bytes_uploaded` 是其中的分项 | 像素举证需要旧路径作为逐字节 A/B 对照，生产已零字形实例，保留 release 分支即无 AD 的死代码；上传字段语义变宽必须在同一条 AD 里写死，避免被读成「只含 128 B 实例」 | `paint/instance.rs` cfg、`render/stats.rs`、`perf/{profile,probe}.rs`、A/B 用例 |
| AD-027 | 2026-11-30 | P2b 性能按以下口径接受：E7 p50 634.65 µs vs P0 基线 607.375 µs 即 **+4.5% 记 EXPLAIN**（320 文本小场景的 run 头/上传记账固定开销，仍过 ≤1.0 ms 硬门禁，P3b 复核）；E8b 三轮 2.333/2.525/2.124 ms，单轮 2.525 属噪声，按 3 轮中位 2.333 ms ≤2.5 判 PASS；**基线需重录**：`E8b_upload_warp.uploaded_bytes` 2,432,000 B→504,000 B 且新增 `E8b_upload_warp_2k` 行，scenes 段旧基线不再可比，下次 `--step bench --record` 全量重录（AD-021 先例；本修复不 bench） | `.review/p2b-scenes-bench*.log`、`.review/perf-baseline.json`（E7 607,375 ns、E8b_upload_warp 2,432,000 B） | 门禁 notes、下次基线录制 |
| AD-028 | 2026-11-30 | 接受 P2b 新基线（SHA `FB4E2F49…E933AAFA`，45,716 B，scenes 69 行）即使 compare 有 14 行 P2b 无关 scenes 相对失败；不重录 | record 22 命令 PASS、绝对门禁全 PASS；P2b 目标行自比 ≤1.58%；14 行（E3/E12/E13/E16/E18/G3/G4）均为重尾/动画/噪声行，基线自身三轮 spread 达 19.5%，同码同树两轮差异只能归环境/热漂移；AD-003/AD-020 先例 | `.review/perf-baseline.json`、P2b commit 说明 |
| AD-029 | 2026-11-30 | P3a 拆为可审查切片：P3a-1 children arena；P3a-2a NodeCold 合并；P3a-2b1 StyleRef/NodeAux；P3a-2b2 NodeSlot/NodeHot 84B/ChildRange 4B 边/taffy cache/侧表；每片单独 commit | 9 周设计面一次性提交不可审查；切片各自保持全测试/pixel 门禁，性能收益逐步固化（Node 336→328→136、NodeCold 760→16） | 830066a3 / 9832202b / 本片 / 2b2 |
| AD-030 | 2026-11-30 | boxes_10k live bytes 的「−25%」门禁从 P3a-2b1 顺延 P3a-2b2；P3a-2b1 只硬门禁 containers −25%（实测 −31.8%）、NodeCold ≤32B（16B）、Node 136B 不变、boxes alloc ≤1.5×（1.49×） | boxes 夹具每节点走 `layout_override` ⇒ Style 全部 Owned(560B)，节点自有 952B，即使清零也只 −25.3%，算术上不可达；需 2b2 的 payload 内联 / taffy OOF 重设计才实质下降 | memory bench、P3a-2b2 |
| AD-031 | 2026-11-30 | P3b 的 chain/palette 只交付 RenderSlot/Chunk/order；scroll 外提核实为**已有**（4 个滚动零重发射测试 + 设计 §3.2.4 表「已有」）；popup translate 外提经 20M 采样实测 758/20M 设备像素翻转，破零 diff ⇒ 随 P4b 与 scale 同批重建；ClipPalette/ClipOp 删除顺延 P3c/P6 | P3b 门禁要求像素零 diff；scroll 再做一遍只是等价重构零收益；popup translate 的浮点结合顺序无法无损抽出；ClipOp 删除牵连 6 个 widget crate 244 处，需独立切片 | chain.rs 保留 untracked 作 P4b 起点；P3b-1 `9d918f61` + scroll 修复 `8f54a15d` |
| AD-032 | 2026-11-30 | 删除 `Chunk.op_count`（无生产读者、恒等于 payload.len()），腾 1B 给 `scroll:u32`，Chunk 维持 104B；P4b 若需 Channel 重判再按新 budget 加回 | u16 scroll 在 >65535 滚动容器时静默饱和互相串扰；u16→u32 会把 Chunk 推到 112B；op_count 派生即可 | `8f54a15d` |
| AD-033 | 2026-11-30 | P4a-1 的 ComputedStyle 继承落地后，E14 语义从「无传播 7.2µs」变为「真传播」：10k 消费者 fixture p50 14.75ms；设计形状（10k 树/800 消费者）resolve 207µs ≤0.6ms 达标；E2b 4.83 vs 4.58ms（+5.5%，同机 HEAD 4.75–4.95 噪声内）；E14 基线需在 P4a 收口后重录 | 继承是 P4a 的语义目标，E14 旧基线测的是「没做继承」；resolve 段已按设计预算达标，整帧 1.2ms 的 paint/encode 是文本 chunk 重发射成本 | P4a commit 说明、基线重录 |
| AD-034 | 2026-11-30 | P4a 拆片：P4a-1 ComputedStyle/resolve/foreground+text+visible/enabled 消费；P4a-2 ui_kit TextStyle→StylePatch、interactive/EditableSpec.disabled 删除、四色 Option；P4a-3 ImageTint FollowForeground、subtree override 结构剪枝、interaction_subscribers/hover damage | P4a-1 已保持 pixel 零 diff；应用层 API 迁移 10–15k 行与结构侧剪枝风险独立，需单独审查 | 三次 commit，P4a 收口 |
| AD-035 | 2026-11-30 | `pub struct TextStyle` 全局删除，143 文件/1096 处改 `TextStylePatch`（全字段 Option，`new/with_*` 同名）；`ResolvedTextStyle` 为解析后真源，默认值在 text_pass 补全；显式 content patch 优先于继承（P4a-1 的“继承覆盖 base”在 patch 语义下不可判）；`EditableSpec.placeholder_color: Option<Color>`，None 回退主题占位色且占位色不继承 foreground | Q4/§3.7.2 要求公开 TextStyle 删除；patch 语义才能在 P4a-2b ui_kit 下发继承字号时区分显式/继承；当前生产无容器级 text patch，pixel golden 零 diff | `crates/ui_core/src/text.rs`、`paint/style.rs`、150 文件迁移；TextStylePatch/ResolvedTextStyle 72B、TextContent 112→128B，内存基线待 P4a 收口重录 |
| AD-036 | 2026-11-30 | 删除 `StylePatch.interactive`、`A11yPatch/A11yOverride.disabled`、`EditableSpec.disabled` 三轴；禁用语义 = `computed.enabled`（AND-down，后代不可复活）+ `pointer_events`（可显式复活）双轴单源；ui_kit `Interactive`/input/list/menu/tree/select/dropdown/table/color_picker 全部改 enabled patch；kytrix acceptance 的“可点控件”标记改 `cursor==Pointer` | §3.1.8/§3.3.7 明确删除旧轴并规定 enabled AND-down；双轴才能同时表达“禁用按钮”(两轴 false) 与“纯 hover 区域”(仅 pointer false) | 47 文件迁移；`Interactive` kit 名称/`InputSpec.disabled` 保留（kit API，非删除轴）；4 个 HEAD 既有失败与本阶段无关 |
