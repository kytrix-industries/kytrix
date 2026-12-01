use crate::{
    paint::instance::FrameOp,
    render::{
        chain::Palettes,
        layer::{LayerFormat, LayerOp, LayerTarget},
    },
};

pub(crate) const LAYER_POOL_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) const LAYER_POOL_MAX_TARGETS: usize = 16;

pub(crate) const LAYER_UNIFORM_DWORDS: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayerTargetKey {
    physical: [u32; 2],
    format: LayerFormat,
    layer: u32,
}

impl LayerTargetKey {
    pub(crate) fn of(target: LayerTarget, layer: u32) -> Option<Self> {
        if target.is_none() {
            return None;
        }
        let physical = target.physical_size();
        if physical[0] == 0 || physical[1] == 0 {
            return None;
        }
        Some(Self {
            physical,
            format: target.format(),
            layer,
        })
    }

    pub(crate) const fn physical(self) -> [u32; 2] {
        self.physical
    }

    pub(crate) const fn format(self) -> LayerFormat {
        self.format
    }

    pub(crate) fn bytes(self) -> u64 {
        let [width, height] = self.physical;
        u64::from(width) * u64::from(height) * 4
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayerPoolPlan {
    pub create: Vec<LayerTargetKey>,
    pub evict: Vec<LayerTargetKey>,
    pub over_budget: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LayerTargetPool {
    live: Vec<LayerTargetKey>,
}

impl LayerTargetPool {
    pub(crate) fn plan_frame(&mut self, wanted: &[LayerTargetKey]) -> LayerPoolPlan {
        let mut admitted: Vec<LayerTargetKey> = Vec::with_capacity(wanted.len());
        let mut admitted_bytes = 0u64;
        let mut over_budget = false;
        for key in wanted {
            if admitted.contains(key) {
                continue;
            }
            let fits = admitted.len() < LAYER_POOL_MAX_TARGETS
                && admitted_bytes.saturating_add(key.bytes()) <= LAYER_POOL_BUDGET_BYTES;
            if fits {
                admitted_bytes = admitted_bytes.saturating_add(key.bytes());
                admitted.push(*key);
            } else {
                over_budget = true;
            }
        }
        let mut plan = LayerPoolPlan {
            create: Vec::with_capacity(admitted.len()),
            evict: Vec::new(),
            over_budget,
        };
        for key in &self.live {
            if !admitted.contains(key) {
                plan.evict.push(*key);
            }
        }
        self.live.retain(|key| admitted.contains(key));
        for key in &admitted {
            if !self.live.contains(key) {
                self.live.push(*key);
                plan.create.push(*key);
            }
        }
        plan
    }

    pub(crate) fn reset(&mut self) {
        self.live.clear();
    }

    #[cfg(test)]
    fn live_bytes(&self) -> u64 {
        self.live.iter().map(|key| key.bytes()).sum()
    }
}

pub(crate) fn layer_slot(layer: &LayerOp) -> u32 {
    layer.effect.index().saturating_add(1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayerPassPlan {
    pub enabled: bool,
}

impl LayerPassPlan {
    pub(crate) fn evaluate(pool: &LayerPoolPlan) -> Self {
        Self {
            enabled: !pool.over_budget,
        }
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(FNV_PRIME)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayerContentKey {
    epoch: u32,
    origin: [i32; 2],
    dpr: u32,
    scroll: u64,
    nested: u64,
}

impl LayerContentKey {
    pub(crate) fn of(layer: &LayerOp, dpr: f32, scroll: u64) -> Self {
        Self {
            epoch: layer.content_epoch,
            origin: layer.target.physical_origin(),
            dpr: dpr.to_bits(),
            scroll,
            nested: 0,
        }
    }

    pub(crate) fn needs_full_redraw(self, drawn: Self) -> bool {
        drawn.origin != self.origin || drawn.dpr != self.dpr
    }

    fn absorb(&mut self, value: u64) {
        self.nested = mix(self.nested, value);
    }

    fn fingerprint(self) -> u64 {
        let mut hash = FNV_OFFSET;
        hash = mix(hash, u64::from(self.epoch));
        hash = mix(hash, u64::from(self.origin[0] as u32));
        hash = mix(hash, u64::from(self.origin[1] as u32));
        hash = mix(hash, u64::from(self.dpr));
        hash = mix(hash, self.scroll);
        mix(hash, self.nested)
    }
}

fn composite_signature(layer: &LayerOp, palette: &Palettes) -> u64 {
    let mut hash = mix(FNV_OFFSET, u64::from(layer.composite.to_bits()));
    let [translate_x, translate_y] = palette.transform(layer.transform);
    hash = mix(hash, u64::from(translate_x.to_bits()));
    hash = mix(hash, u64::from(translate_y.to_bits()));
    let clip = palette.clip(layer.clip);
    for value in clip.rect {
        hash = mix(hash, u64::from(value.to_bits()));
    }
    for value in clip.corner_radius {
        hash = mix(hash, u64::from(value.to_bits()));
    }
    for value in &clip.meta[..2] {
        hash = mix(hash, u64::from(*value));
    }
    hash
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LayerPlanEntry {
    pub layer: usize,
    pub target: LayerTargetKey,
    pub content: LayerContentKey,
    pub depth: u8,
    pub parent: Option<usize>,
    pub first_op: usize,
    pub insertions: Vec<(usize, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayerPlan {
    entries: Vec<LayerPlanEntry>,
    order: Vec<usize>,
    roots: Vec<usize>,
}

impl LayerPlan {
    pub(crate) fn new(
        layers: &[LayerOp],
        palette: &Palettes,
        ops: &[FrameOp],
        scroll: &[[f32; 2]],
        dpr: f32,
    ) -> Option<Self> {
        if layers.is_empty() {
            return None;
        }
        let mut index_of: ahash::HashMap<u32, usize> = ahash::HashMap::default();
        index_of.reserve(layers.len());
        for (index, layer) in layers.iter().enumerate() {
            if layer.effect.is_none() {
                return None;
            }
            if index_of.insert(layer_slot(layer), index).is_some() {
                return None;
            }
        }
        let mut first_op: Vec<Option<usize>> = vec![None; layers.len()];
        let mut scroll_hashes: Vec<u64> = vec![FNV_OFFSET; layers.len()];
        for (position, op) in ops.iter().enumerate() {
            let slot = palette.layer_of(op.effect());
            if slot == 0 {
                continue;
            }
            let &index = index_of.get(&slot)?;
            if matches!(op, FrameOp::Geometry { .. }) {
                return None;
            }
            first_op[index].get_or_insert(position);
            let offset = scroll
                .get(op.scroll() as usize)
                .copied()
                .unwrap_or([0.0, 0.0]);
            let mut hash = mix(scroll_hashes[index], u64::from(op.scroll()));
            hash = mix(hash, u64::from(offset[0].to_bits()));
            scroll_hashes[index] = mix(hash, u64::from(offset[1].to_bits()));
            let mut cursor = layers[index].parent;
            let mut depth = 0u8;
            while cursor != 0 && depth < crate::render::chain::MAX_CHAIN_DEPTH {
                let &ancestor = index_of.get(&cursor)?;
                first_op[ancestor].get_or_insert(position);
                cursor = layers[ancestor].parent;
                depth = depth.saturating_add(1);
            }
        }
        let mut parent_of: Vec<Option<usize>> = vec![None; layers.len()];
        for (index, layer) in layers.iter().enumerate() {
            if let Some(&parent) = index_of.get(&layer.parent) {
                if parent == index || layers[parent].depth.saturating_add(1) != layer.depth {
                    return None;
                }
                parent_of[index] = Some(parent);
            } else if layer.depth != 0 {
                return None;
            }
        }
        let mut participating = vec![false; layers.len()];
        let mut depth_order: Vec<usize> = (0..layers.len()).collect();
        depth_order.sort_by_key(|index| layers[*index].depth);
        for index in depth_order.iter().copied() {
            let layer = &layers[index];
            let hidden = parent_of[index].is_some_and(|parent| !participating[parent]);
            if hidden || layer.composite <= 0.0 || first_op[index].is_none() {
                continue;
            }
            if !layer.composite.is_finite() || layer.composite > 1.0 {
                return None;
            }
            if !layer.complete || layer.target.is_none() {
                return None;
            }
            LayerTargetKey::of(layer.target, layer_slot(layer))?;
            participating[index] = true;
        }
        for index in depth_order.iter().rev().copied() {
            if !participating[index] {
                continue;
            }
            let contentful = !layers[index].content.is_empty()
                || parent_of
                    .iter()
                    .enumerate()
                    .any(|(child, parent)| *parent == Some(index) && participating[child]);
            if !contentful {
                participating[index] = false;
            }
        }
        let mut entry_of: Vec<Option<usize>> = vec![None; layers.len()];
        let mut entries: Vec<LayerPlanEntry> = Vec::with_capacity(layers.len());
        for (index, layer) in layers.iter().enumerate() {
            if !participating[index] {
                continue;
            }
            entry_of[index] = Some(entries.len());
            entries.push(LayerPlanEntry {
                layer: index,
                target: LayerTargetKey::of(layer.target, layer_slot(layer))?,
                content: LayerContentKey::of(layer, dpr, scroll_hashes[index]),
                depth: layer.depth,
                parent: None,
                first_op: first_op[index]?,
                insertions: Vec::new(),
            });
        }
        for index in 0..layers.len() {
            let Some(entry) = entry_of[index] else {
                continue;
            };
            let Some(parent) = parent_of[index].and_then(|parent| entry_of[parent]) else {
                continue;
            };
            entries[entry].parent = Some(parent);
            let position = entries[entry].first_op;
            entries[parent].insertions.push((position, entry));
        }
        for entry in &mut entries {
            entry
                .insertions
                .sort_unstable_by_key(|(position, _)| *position);
        }
        let mut order: Vec<usize> = (0..entries.len()).collect();
        order.sort_by_key(|index| std::cmp::Reverse(entries[*index].depth));
        for &index in &order {
            let Some(parent) = entries[index].parent else {
                continue;
            };
            let fingerprint = entries[index].content.fingerprint();
            let signature = composite_signature(&layers[entries[index].layer], palette);
            entries[parent].content.absorb(fingerprint);
            entries[parent].content.absorb(signature);
        }
        let mut roots: Vec<usize> = order
            .iter()
            .copied()
            .filter(|index| entries[*index].parent.is_none())
            .collect();
        roots.sort_unstable_by_key(|index| entries[*index].first_op);
        Some(Self {
            entries,
            order,
            roots,
        })
    }

    pub(crate) fn entries(&self) -> &[LayerPlanEntry] {
        &self.entries
    }

    pub(crate) fn entry(&self, index: usize) -> Option<&LayerPlanEntry> {
        self.entries.get(index)
    }

    pub(crate) fn draw_order(&self) -> impl Iterator<Item = &LayerPlanEntry> {
        self.order
            .iter()
            .filter_map(|index| self.entries.get(*index))
    }

    pub(crate) fn root_order(&self) -> impl Iterator<Item = &LayerPlanEntry> {
        self.roots
            .iter()
            .filter_map(|index| self.entries.get(*index))
    }

    pub(crate) fn targets(&self) -> impl Iterator<Item = LayerTargetKey> + '_ {
        self.entries.iter().map(|entry| entry.target)
    }

    pub(crate) fn needs_full_damage(&self, targets: &impl LayerContentState) -> bool {
        self.entries().iter().any(|entry| {
            targets.needs_content(entry.target, entry.content)
                && targets.content_needs_full_damage(entry.target, entry.content)
        })
    }
}

pub(crate) trait LayerContentState {
    fn needs_content(&self, key: LayerTargetKey, content: LayerContentKey) -> bool;

    fn content_needs_full_damage(&self, key: LayerTargetKey, content: LayerContentKey) -> bool;
}

pub(crate) fn layer_composite_words(
    layer: &LayerOp,
    palette: Option<&Palettes>,
    shift: [i32; 2],
    scale: f32,
) -> [f32; LAYER_UNIFORM_DWORDS as usize] {
    let origin = layer.target.physical_origin();
    let size = layer.target.physical_size();
    let x0 = (origin[0] - shift[0]) as f32;
    let y0 = (origin[1] - shift[1]) as f32;
    let [tx, ty] = palette.map_or([0.0, 0.0], |palette| palette.transform(layer.transform));
    let clip = palette.map(|palette| palette.clip(layer.clip));
    let (kind, clip_rect, clip_radius) = match clip {
        Some(item) if !item.is_unbounded() => {
            let rounded = item.kind() != 0;
            (
                if rounded { 2.0 } else { 1.0 },
                [
                    item.rect[0] - shift[0] as f32,
                    item.rect[1] - shift[1] as f32,
                    item.rect[2],
                    item.rect[3],
                ],
                if rounded {
                    item.corner_radius
                } else {
                    [0.0; 4]
                },
            )
        }
        _ => (0.0, [0.0; 4], [0.0; 4]),
    };
    [
        x0,
        y0,
        x0 + size[0] as f32,
        y0 + size[1] as f32,
        layer.composite,
        tx * scale,
        ty * scale,
        kind,
        clip_rect[0],
        clip_rect[1],
        clip_rect[2],
        clip_rect[3],
        clip_radius[0],
        clip_radius[1],
        clip_radius[2],
        clip_radius[3],
    ]
}

pub(crate) fn layer_composite_bounds(layer: &LayerOp, scale: f32) -> [i32; 4] {
    let bounds = layer.absolute_bounds();
    [
        (bounds.origin.x.value() * scale).floor() as i32,
        (bounds.origin.y.value() * scale).floor() as i32,
        ((bounds.origin.x.value() + bounds.size.width.value()) * scale).ceil() as i32,
        ((bounds.origin.y.value() + bounds.size.height.value()) * scale).ceil() as i32,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrawScope {
    All,
    Unlayered,
    Layer(u32),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DrawView {
    pub scope: DrawScope,
    pub offset: [f32; 2],
    pub start: usize,
    pub end: usize,
}

impl DrawView {
    pub(crate) const ALL: Self = Self {
        scope: DrawScope::All,
        offset: [0.0; 2],
        start: 0,
        end: usize::MAX,
    };

    pub(crate) const fn unlayered() -> Self {
        Self {
            scope: DrawScope::Unlayered,
            offset: [0.0; 2],
            start: 0,
            end: usize::MAX,
        }
    }

    pub(crate) const fn layer(index: u32, offset: [f32; 2]) -> Self {
        Self {
            scope: DrawScope::Layer(index),
            offset,
            start: 0,
            end: usize::MAX,
        }
    }

    pub(crate) const fn range(self, start: usize, end: usize) -> Self {
        Self { start, end, ..self }
    }

    pub(crate) fn shift(self) -> [i32; 2] {
        [self.offset[0].round() as i32, self.offset[1].round() as i32]
    }
}

#[cfg(test)]
mod tests {
    use smallvec::SmallVec;

    use super::{
        LAYER_POOL_BUDGET_BYTES, LAYER_POOL_MAX_TARGETS, LayerFormat, LayerPassPlan, LayerPlan,
        LayerPoolPlan, LayerTargetKey, LayerTargetPool, layer_slot,
    };
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalRect, dp, px},
        paint::{instance::FrameOp, scene::ChunkId},
        render::{
            chain::{ChainId, ClipId, EffectId, Palettes, TransformId},
            layer::{LayerContent, LayerOp, LayerTarget},
        },
    };

    fn op(target: LayerTarget, composite: f32, depth: u8, nested: u16) -> LayerOp {
        LayerOp {
            effect: EffectId::NONE,
            base: ChainId::NONE,
            transform: TransformId::NONE,
            clip: ClipId::NONE,
            target,
            composite,
            depth,
            nested,
            parent: 0,
            bounds: target.logical_rect(),
            origin: [0.0, 0.0],
            content_epoch: 0,
            complete: true,
            content: SmallVec::from_vec(vec![LayerContent {
                chunk: ChunkId::for_test(0, 1),
                translate: [0.0, 0.0],
                clips: SmallVec::new(),
            }]),
        }
    }

    fn filled(effect: EffectId, composite: f32) -> LayerOp {
        let mut layer = op(bucket(64.0, 0.0), composite, 0, 0);
        layer.effect = effect;
        layer
    }

    fn instances(effect: u32) -> FrameOp {
        FrameOp::Instances {
            start: 0,
            len: 2,
            bounds: DeviceRect::new(dp(0), dp(0), dp(32), dp(32)),
            scroll: 0,
            translate: crate::paint::scene::CHUNK_TRANSLATE_NONE,
            effect,
        }
    }

    fn bucket(width: f32, x: f32) -> LayerTarget {
        LayerTarget::bucket(
            LogicalRect::new(px(x), px(0.0), px(width), px(width)),
            DevicePixelRatio::ONE,
        )
    }

    fn big_bucket(width: f32, x: f32) -> LayerTarget {
        LayerTarget::bucket(
            LogicalRect::new(px(x), px(0.0), px(width), px(4096.0)),
            DevicePixelRatio::ONE,
        )
    }

    fn keys(layers: &[LayerOp]) -> Vec<LayerTargetKey> {
        layers
            .iter()
            .filter_map(|layer| LayerTargetKey::of(layer.target, layer_slot(layer)))
            .collect()
    }

    fn plan_of(layers: &[LayerOp], palette: &Palettes, ops: &[FrameOp]) -> LayerPlan {
        LayerPlan::new(layers, palette, ops, &[], 1.0).expect("层图")
    }

    fn gpu_ops(targets: &[LayerTarget], composite: f32) -> Vec<LayerOp> {
        targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                let mut layer = op(*target, composite, 0, 0);
                layer.effect = EffectId::new(u32::try_from(index).unwrap_or(0), 1);
                layer
            })
            .collect()
    }

    #[test]
    fn the_target_pool_reuses_equal_buckets_and_evicts_stale_ones() {
        let mut pool = LayerTargetPool::default();
        let ops = [op(bucket(64.0, 0.0), 0.5, 0, 0)];
        let wanted = keys(&ops);
        let plan = pool.plan_frame(&wanted);
        assert_eq!(plan.create.len(), 1, "首帧必须新建 target");
        assert!(plan.evict.is_empty());
        assert!(!plan.over_budget);
        assert_eq!(pool.live_bytes(), 64 * 64 * 4);

        let plan = pool.plan_frame(&wanted);
        assert!(plan.create.is_empty(), "同桶同 dpr 必须复用");
        assert!(plan.evict.is_empty());

        let moved = keys(&[op(bucket(64.0, 128.0), 0.5, 0, 0)]);
        let plan = pool.plan_frame(&moved);
        assert!(
            plan.create.is_empty() && plan.evict.is_empty(),
            "同尺寸换原点不换 target（位置在合成 quad 上施加）"
        );

        let resized = keys(&[op(bucket(128.0, 0.0), 0.5, 0, 0)]);
        let plan = pool.plan_frame(&resized);
        assert_eq!(plan.create.len(), 1, "桶尺寸变必须重建 target（#31）");
        assert_eq!(plan.evict.len(), 1, "旧桶必须回收");
        assert_eq!(pool.live_bytes(), 128 * 128 * 4);

        let plan = pool.plan_frame(&[]);
        assert_eq!(plan.evict.len(), 1, "层消失后 target 必须回收");
        assert_eq!(pool.live_bytes(), 0, "池不得泄漏 target");
    }

    #[test]
    fn an_alpha_change_keeps_the_target_and_a_dpr_change_rebuilds_it() {
        let mut pool = LayerTargetPool::default();
        let rect = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
        let one = keys(&[op(
            LayerTarget::bucket(rect, DevicePixelRatio::ONE),
            0.5,
            0,
            0,
        )]);
        pool.plan_frame(&one);
        let alpha_only = keys(&[op(
            LayerTarget::bucket(rect, DevicePixelRatio::ONE),
            0.25,
            0,
            0,
        )]);
        let plan = pool.plan_frame(&alpha_only);
        assert!(
            plan.create.is_empty() && plan.evict.is_empty(),
            "α 变只改合成，不换 target"
        );
        let two = keys(&[op(
            LayerTarget::bucket(rect, DevicePixelRatio::new(2.0).expect("scale")),
            0.25,
            0,
            0,
        )]);
        let plan = pool.plan_frame(&two);
        assert_eq!(plan.create.len(), 1, "DPR 是 target 有效键（#8a）");
        assert_eq!(plan.evict.len(), 1);
        assert_eq!(pool.live_bytes(), 128 * 128 * 4);
    }

    #[test]
    fn the_budget_admits_targets_until_it_is_exhausted() {
        let mut pool = LayerTargetPool::default();
        assert_eq!(LAYER_POOL_BUDGET_BYTES, 64 * 1024 * 1024);
        let ops = [
            op(big_bucket(4096.0, 0.0), 0.5, 0, 0),
            op(big_bucket(8192.0, 0.0), 0.5, 0, 0),
        ];
        let plan = pool.plan_frame(&keys(&ops));
        assert!(plan.over_budget, "64 MB + 128 MB 超出 64 MB 层预算");
        assert_eq!(plan.create.len(), 1, "只允许放得下的 target");
        assert_eq!(pool.live_bytes(), LAYER_POOL_BUDGET_BYTES);
    }

    #[test]
    fn the_layer_pass_gate_rejects_duplicate_layer_slots_and_over_budget() {
        let mut pool = LayerTargetPool::default();
        let duplicates = [
            filled(EffectId::new(0, 1), 0.5),
            filled(EffectId::new(0, 1), 0.5),
        ];
        let palette = Palettes::for_test(&[0.5, 0.5], &[1, 1]);
        let plan = LayerPlan::new(&duplicates, &palette, &[instances(0)], &[], 1.0);
        assert!(plan.is_none(), "同一层重复出现（target key 冲突）必须回退");
        let over = [
            op(big_bucket(4096.0, 0.0), 0.5, 0, 0),
            op(big_bucket(8192.0, 0.0), 0.5, 0, 0),
        ];
        let mut first = over[0].clone();
        first.effect = EffectId::new(0, 1);
        let mut second = over[1].clone();
        second.effect = EffectId::new(1, 1);
        let palette = Palettes::for_test(&[0.5, 0.5], &[1, 2]);
        let plan = plan_of(&[first, second], &palette, &[instances(0), instances(1)]);
        let pool_plan = pool.plan_frame(&plan.targets().collect::<Vec<_>>());
        assert!(
            !LayerPassPlan::evaluate(&pool_plan).enabled,
            "超预算必须整图回退（不半启用）"
        );
    }

    #[test]
    fn two_layers_with_the_same_bucket_get_distinct_targets() {
        let mut pool = LayerTargetPool::default();
        let mut first = op(bucket(64.0, 0.0), 0.5, 0, 0);
        first.effect = EffectId::new(0, 1);
        let mut second = op(bucket(64.0, 0.0), 0.5, 0, 0);
        second.effect = EffectId::new(1, 1);
        let plan = pool.plan_frame(&keys(&[first, second]));
        assert_eq!(plan.create.len(), 2, "同一桶的两个层必须各自拥有 target");
        assert_eq!(pool.live_bytes(), 2 * 64 * 64 * 4);
    }

    #[test]
    fn the_layer_plan_requires_complete_targeted_content_without_geometry() {
        let palette = Palettes::for_test(&[1.0, 1.0], &[0, 1]);
        let layer = filled(EffectId::new(0, 1), 0.5);
        let inside = instances(1);
        assert!(
            LayerPlan::new(std::slice::from_ref(&layer), &palette, &[inside], &[], 1.0).is_some(),
            "单层 + 层内实例 op ⇒ 走离屏 pass"
        );
        assert!(
            LayerPlan::new(
                std::slice::from_ref(&layer),
                &palette,
                &[inside, instances(0)],
                &[],
                1.0
            )
            .is_some(),
            "层外 op 不影响层内内容判定"
        );
        let orphan = LayerPlan::new(std::slice::from_ref(&layer), &palette, &[], &[], 1.0)
            .expect("孤儿层必须被跳过而不是整图回退");
        assert!(orphan.entries().is_empty(), "孤儿层不参与层图");
        let gear = FrameOp::Geometry {
            index: 0,
            clip_index: 0,
            clip_rect: [0; 4],
            bounds: DeviceRect::new(dp(0), dp(0), dp(32), dp(32)),
            effect: 1,
        };
        assert!(
            LayerPlan::new(std::slice::from_ref(&layer), &palette, &[gear], &[], 1.0).is_none(),
            "几何内容 op 尚未接线 ⇒ 该层必须回退烘焙"
        );
        let mut contentless = layer.clone();
        contentless.content.clear();
        let palette = Palettes::for_test(&[1.0, 1.0], &[0, 1]);
        let plan = LayerPlan::new(
            std::slice::from_ref(&contentless),
            &palette,
            &[instances(1)],
            &[],
            1.0,
        )
        .expect("没有内容的层必须被跳过");
        assert!(plan.entries().is_empty(), "空内容层不参与层图");
        let mut baked = layer.clone();
        baked.complete = false;
        let palette = Palettes::for_test(&[1.0, 1.0], &[0, 1]);
        assert!(
            LayerPlan::new(
                std::slice::from_ref(&baked),
                &palette,
                &[instances(1)],
                &[],
                1.0
            )
            .is_none(),
            "屏幕烘焙内容（Canvas）的层必须回退烘焙"
        );
        assert!(
            LayerPlan::new(
                std::slice::from_ref(&layer),
                &palette,
                &[instances(0)],
                &[],
                1.0
            )
            .is_some(),
            "层内 op 属于别的层不算本层内容 ⇒ 该层被跳过（不整图回退）"
        );
    }

    #[test]
    fn the_layer_plan_skips_zero_alpha_layers_instead_of_blocking_the_frame() {
        let mut hidden = filled(EffectId::new(0, 1), 0.0);
        hidden.target = LayerTarget::NONE;
        let visible = filled(EffectId::new(1, 1), 0.5);
        let palette = Palettes::for_test(&[0.0, 0.5], &[1, 2]);
        let ops = [instances(0), instances(1)];
        let plan = plan_of(&[hidden, visible], &palette, &ops);
        assert_eq!(plan.entries().len(), 1, "α=0 的层必须跳过而不是整图回退");
        assert_eq!(plan.entries()[0].layer, 1, "剩下的层保持原图层索引");
        assert_eq!(
            plan.entries()[0].first_op,
            1,
            "根层合成位置 = 该层首个 op 在流里的位置"
        );
        let mut pool = LayerTargetPool::default();
        let pool_plan = pool.plan_frame(&plan.targets().collect::<Vec<_>>());
        assert!(
            LayerPassPlan::evaluate(&pool_plan).enabled,
            "跳过的 α=0 层不得让 pass 整体 blocked"
        );
    }

    #[test]
    fn ai_zero_alpha_ancestors_hide_their_nested_layers() {
        let mut parent = filled(EffectId::new(0, 1), 0.0);
        parent.target = LayerTarget::NONE;
        let mut child = filled(EffectId::new(1, 1), 0.5);
        child.depth = 1;
        child.parent = 1;
        let palette = Palettes::for_test(&[0.0, 0.5], &[1, 2]);
        let ops = [instances(0), instances(1)];
        let plan = plan_of(&[parent, child], &palette, &ops);
        assert!(
            plan.entries().is_empty(),
            "α=0 的父层连同其子层都不可见 ⇒ 整棵子树跳过"
        );
    }

    #[test]
    fn the_layer_plan_skips_orphan_layers_without_falling_back() {
        let live = filled(EffectId::new(0, 1), 0.5);
        let orphan = filled(EffectId::new(1, 1), 0.5);
        let palette = Palettes::for_test(&[0.5, 0.5], &[1, 2]);
        let plan = plan_of(&[live, orphan], &palette, &[instances(0)]);
        assert_eq!(
            plan.entries().len(),
            1,
            "op 流里没有内容的层必须是孤儿跳过，而不是整图回退"
        );
        assert_eq!(plan.entries()[0].layer, 0);
    }

    #[test]
    fn a_layer_referenced_by_an_op_but_missing_from_the_table_falls_back() {
        let table = filled(EffectId::new(0, 1), 0.5);
        let palette = Palettes::for_test(&[0.5, 0.5], &[1, 2]);
        assert!(
            LayerPlan::new(
                std::slice::from_ref(&table),
                &palette,
                &[instances(0), instances(1)],
                &[],
                1.0
            )
            .is_none(),
            "stale 层表（op 属于表里没有的层）必须整图回退"
        );
    }

    #[test]
    fn a_nested_plan_orders_children_before_parents_and_keys_the_parent_on_child_content() {
        let palette = Palettes::for_test(&[1.0, 1.0, 1.0, 1.0], &[1, 2, 3, 3]);
        let parent = filled(EffectId::new(0, 1), 0.5);
        let mut child = filled(EffectId::new(1, 1), 0.5);
        child.depth = 1;
        child.parent = 1;
        let mut sibling = filled(EffectId::new(2, 1), 0.5);
        sibling.depth = 1;
        sibling.parent = 1;
        let layers = [child, sibling, parent];
        let ops = [instances(1), instances(0), instances(2)];
        let plan = LayerPlan::new(&layers, &palette, &ops, &[], 1.0).expect("嵌套层图");
        assert_eq!(
            plan.draw_order()
                .map(|entry| entry.layer)
                .collect::<Vec<_>>(),
            vec![0, 1, 2],
            "层序必须是后序：两个子层先于父层"
        );
        assert_eq!(
            plan.entry(2).expect("父层").insertions,
            vec![(0, 0), (2, 1)],
            "父层内容 pass 必须按 op 顺序插入子层合成 quad"
        );
        let key = plan.entry(2).expect("父层").content;
        let mut epoch_changed = layers.clone();
        epoch_changed[0].content_epoch = 3;
        assert_ne!(
            LayerPlan::new(&epoch_changed, &palette, &ops, &[], 1.0)
                .expect("层图")
                .entry(2)
                .expect("父层")
                .content,
            key,
            "子层内容脏必须让父层重合成"
        );
        let mut alpha_changed = layers.clone();
        alpha_changed[0].composite = 0.25;
        assert_ne!(
            LayerPlan::new(&alpha_changed, &palette, &ops, &[], 1.0)
                .expect("层图")
                .entry(2)
                .expect("父层")
                .content,
            key,
            "子层 α 变必须让父层重合成"
        );
        assert_eq!(
            LayerPlan::new(&layers, &palette, &ops, &[], 1.0)
                .expect("层图")
                .entry(2)
                .expect("父层")
                .content,
            key,
            "层图不变时父层内容版本必须稳定（α 动画只改合成）"
        );
        let mut broken = layers;
        broken[0].depth = 0;
        assert!(
            LayerPlan::new(&broken, &palette, &ops, &[], 1.0).is_none(),
            "父链/depth 不一致必须整体回退"
        );
    }

    #[test]
    fn the_root_order_follows_the_first_op_position() {
        let palette = Palettes::for_test(&[1.0, 1.0], &[1, 2]);
        let first = filled(EffectId::new(0, 1), 0.5);
        let second = filled(EffectId::new(1, 1), 0.5);
        let ops = [instances(0), instances(1), instances(0)];
        let plan = plan_of(&[second, first], &palette, &ops);
        let roots: Vec<(usize, usize)> = plan
            .root_order()
            .map(|entry| (entry.layer, entry.first_op))
            .collect();
        assert_eq!(
            roots,
            vec![(1, 0), (0, 1)],
            "根层合成必须按层内首个 op 的流内位置排序（保留 z 序）"
        );
    }

    #[test]
    fn the_target_key_is_derived_from_the_physical_bucket_format_and_layer() {
        let key = LayerTargetKey::of(bucket(64.0, 0.0), 3).expect("target");
        assert_eq!(key.physical(), [64, 64]);
        assert_eq!(key.format(), LayerFormat::Bgra8);
        assert_eq!(key.bytes(), 64 * 64 * 4);
        assert_eq!(LayerTargetKey::of(LayerTarget::NONE, 1), None);
        assert_ne!(
            key,
            LayerTargetKey::of(bucket(64.0, 0.0), 4).expect("target"),
            "同一桶的不同层必须拿到不同 target（嵌套层不得互相采样）"
        );
        assert_eq!(
            LayerTargetKey::of(bucket(128.0, 0.0), 3)
                .expect("target")
                .physical(),
            [128, 128]
        );
        assert_eq!(LAYER_POOL_MAX_TARGETS, 16);
    }

    #[test]
    fn the_budget_plan_reports_the_same_keys_as_the_pool() {
        let mut pool = LayerTargetPool::default();
        let ops = gpu_ops(&[big_bucket(4096.0, 0.0), big_bucket(8192.0, 0.0)], 0.5);
        let plan: LayerPoolPlan = pool.plan_frame(&keys(&ops));
        assert_eq!(plan.create.len(), 1);
        assert_eq!(plan.create[0].physical(), [4096, 4096]);
        assert!(plan.over_budget);
    }
}
