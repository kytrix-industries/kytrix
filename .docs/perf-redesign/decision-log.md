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
| AD-019 | 2026-11-30 | `GlyphQuad.gw/gh` u8 的 255 物理 px 上限保留到 P2b（run 管线按页 tile 尺寸取真实值），P2a 以饱和断言 + 诊断登记；不影响常规 ppem | 20B quad 布局是 P2a 预算；>255px 仅 2× DPR 超大字号；改 u16 需 22B/拆 quad，属 P2b 数据面 | paint/primitive.rs 断言、P2b |
| AD-020 | 2026-11-30 | 接受 P2a 新基线（SHA `130BF4A4…170C9`）即使其自比 compare 有 9 行环境漂移失败；不重录 | 9 行全部落在 P2a 未触及路径（a11y/E2b/E3/E16/first_frame/W0），P2a 相关行相对自比 ≤1.9%；P2a 绝对门禁 23 行全 PASS；同机 record 落在偏快一侧属环境漂移（AD-003 先例），重录不产生可信增益 | `.review/perf-baseline.json`、P2a commit 说明 |
| AD-021 | 2026-11-30 | 更正 AD-017：P2a 基线实际为**全量重录**（record 工具不支持分段）：criterion 21/21、probe 21/21、scenes 65→68、memory 4/4、gpu 16/16 全部重写，startup 31 样本保留；不是「只重录 scenes」 | record 只有整段写入能力，无 `--sections`；强行分段需新增工具能力，收益不抵成本；全量重录后各段同机同窗口，反而更自洽 | `.review/perf-baseline.json`、P2a commit 说明 |
| AD-022 | 2026-11-30 | E17 的 p95/page_epoch 尾部门禁顺延 P2b：P2a 只对 E17a/b p50、fanout/epochs/scanned 做硬门禁；p95 由现有相对门禁（P0 基线 +10%/+25%）覆盖 | 设计 E17 行只给 p50；P2a 实测 E17a p95 +3.84% EXPLAIN、E17b p95 +1.29% PASS；page_epoch 页级淘汰已实现并测 125/875，尾部属 P2b 数据面 | P2b 门禁回补 |
