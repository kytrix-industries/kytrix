use std::sync::Arc;

use smallvec::SmallVec;

use crate::{
    math::{DevicePixelRatio, LogicalRect, Transform, px},
    paint::scene::{ChainId, ChunkId, ChunkStore},
    render::chain::{ChainStore, ClipId, EffectId, Palettes, TransformId},
};

mod cache;
mod plan;

pub(crate) use cache::{
    CACHE_GROUP_BUDGET_BYTES, CacheFrameStats, CacheKey, CachedGroup, PoolMemoryReport, mix_hash,
    scale_bucket, seed_hash,
};
pub(crate) use plan::{
    DrawScope, DrawView, LAYER_POOL_BUDGET_BYTES, LAYER_POOL_MAX_TARGETS, LAYER_UNIFORM_DWORDS,
    LayerContentKey, LayerContentState, LayerPassPlan, LayerPlan, LayerTargetKey, LayerTargetPool,
    SCROLL_TILE_MAX_TARGETS, layer_composite_bounds, layer_composite_words, layer_scroll_scissor,
    layer_slot,
};

pub(crate) const LAYER_BUCKET_SIZE: f32 = 64.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum LayerFormat {
    Bgra8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerTarget {
    origin: [f32; 2],
    size: [f32; 2],
    dpr: f32,
    format: LayerFormat,
}

impl LayerTarget {
    pub(crate) const NONE: Self = Self {
        origin: [0.0; 2],
        size: [0.0; 2],
        dpr: 0.0,
        format: LayerFormat::Bgra8,
    };

    pub(crate) fn bucket(bounds: LogicalRect, scale: DevicePixelRatio) -> Self {
        if bounds.is_empty() || !bounds.is_finite() {
            return Self::NONE;
        }
        let x0 = (bounds.origin.x.value() / LAYER_BUCKET_SIZE).floor() * LAYER_BUCKET_SIZE;
        let y0 = (bounds.origin.y.value() / LAYER_BUCKET_SIZE).floor() * LAYER_BUCKET_SIZE;
        let x1 = ((bounds.origin.x.value() + bounds.size.width.value()) / LAYER_BUCKET_SIZE).ceil()
            * LAYER_BUCKET_SIZE;
        let y1 = ((bounds.origin.y.value() + bounds.size.height.value()) / LAYER_BUCKET_SIZE)
            .ceil()
            * LAYER_BUCKET_SIZE;
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite())
            || x1 <= x0
            || y1 <= y0
        {
            return Self::NONE;
        }
        Self {
            origin: [x0, y0],
            size: [x1 - x0, y1 - y0],
            dpr: scale.factor(),
            format: LayerFormat::Bgra8,
        }
    }

    pub(crate) const fn is_none(self) -> bool {
        self.size[0] <= 0.0 || self.size[1] <= 0.0
    }

    pub(crate) const fn origin(self) -> [f32; 2] {
        self.origin
    }

    pub(crate) const fn size(self) -> [f32; 2] {
        self.size
    }

    pub(crate) const fn dpr(self) -> f32 {
        self.dpr
    }

    pub(crate) const fn format(self) -> LayerFormat {
        self.format
    }

    pub(crate) fn logical_rect(self) -> LogicalRect {
        let origin = self.origin();
        let size = self.size();
        LogicalRect::new(px(origin[0]), px(origin[1]), px(size[0]), px(size[1]))
    }

    pub(crate) fn physical_size(self) -> [u32; 2] {
        let size = self.size();
        let dpr = self.dpr();
        [
            (size[0] * dpr).ceil().max(0.0) as u32,
            (size[1] * dpr).ceil().max(0.0) as u32,
        ]
    }

    pub(crate) const fn bytes_per_pixel(self) -> u64 {
        match self.format() {
            LayerFormat::Bgra8 => 4,
        }
    }

    pub(crate) fn physical_bytes(self) -> u64 {
        let [width, height] = self.physical_size();
        u64::from(width) * u64::from(height) * self.bytes_per_pixel()
    }

    pub(crate) fn physical_origin(self) -> [i32; 2] {
        let origin = self.origin();
        let dpr = self.dpr();
        [
            (origin[0] * dpr).floor() as i32,
            (origin[1] * dpr).floor() as i32,
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerContent {
    pub chunk: ChunkId,
    pub translate: [f32; 2],
    pub clips: SmallVec<[ClipId; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerOp {
    pub effect: EffectId,
    pub base: ChainId,
    pub transform: TransformId,
    pub pivot: [f32; 2],
    pub clip: ClipId,
    pub target: LayerTarget,
    pub scroll: u32,
    pub composite: f32,
    pub alpha_animated: bool,
    pub transform_animated: bool,
    pub depth: u8,
    pub nested: u16,
    pub parent: u32,
    pub bounds: LogicalRect,
    pub content_epoch: u32,
    pub structure_epoch: u32,
    pub cache: bool,
    pub content: SmallVec<[LayerContent; 4]>,
}

impl LayerOp {
    pub(crate) fn alpha_slot(&self) -> u32 {
        if self.alpha_animated {
            crate::render::chain::layer_alpha_slot(self.effect.index())
        } else {
            0
        }
    }

    pub(crate) fn transform_slot(&self) -> u32 {
        if !self.transform_animated || self.transform.is_none() {
            return 0;
        }
        crate::render::chain::translate_slot(self.transform.index()).unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn absolute_bounds(&self) -> LogicalRect {
        self.target.logical_rect()
    }

    pub(crate) fn composite_bounds(&self, palette: Option<&Palettes>) -> LogicalRect {
        let pivot = crate::math::LogicalPoint::new(px(self.pivot[0]), px(self.pivot[1]));
        let scale = palette.map_or(crate::math::Vec2::ONE, |palette| {
            palette.transform_scale(self.transform)
        });
        self.target.logical_rect().scaled_about(pivot, scale)
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn op_count(&self, chunks: &ChunkStore) -> u32 {
        let content = self.content.iter().fold(0u32, |total, content| {
            let ops = chunks
                .chunk_primitives(content.chunk)
                .map_or(0, |primitives| primitives.len() as u32);
            total.saturating_add(ops)
        });
        content.saturating_add(u32::from(self.nested))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct LayerAudit {
    pub layers: usize,
    pub content_chunks: usize,
    pub ops: usize,
    pub missing_chunks: usize,
    pub alpha_out_of_range: usize,
    pub empty_targets: usize,
    pub target_bytes: u64,
    pub cache_layers: usize,
    pub cache_target_bytes: u64,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) fn audit(layers: &[LayerOp], chunks: &ChunkStore) -> LayerAudit {
    let mut audit = LayerAudit::default();
    for layer in layers {
        audit.layers = audit.layers.saturating_add(1);
        audit.ops = audit.ops.saturating_add(layer.op_count(chunks) as usize);
        for content in &layer.content {
            audit.content_chunks = audit.content_chunks.saturating_add(1);
            if chunks.get(content.chunk).is_none() {
                audit.missing_chunks = audit.missing_chunks.saturating_add(1);
            }
        }
        if !(0.0..=1.0).contains(&layer.composite) || !layer.composite.is_finite() {
            audit.alpha_out_of_range = audit.alpha_out_of_range.saturating_add(1);
        }
        if layer.target.is_none() && !layer.bounds.is_empty() && layer.composite > 0.0 {
            audit.empty_targets = audit.empty_targets.saturating_add(1);
        }
        audit.target_bytes = audit
            .target_bytes
            .saturating_add(layer.target.physical_bytes());
        if layer.cache {
            audit.cache_layers = audit.cache_layers.saturating_add(1);
            audit.cache_target_bytes = audit
                .cache_target_bytes
                .saturating_add(layer.target.physical_bytes());
        }
    }
    audit
}

pub(crate) fn rebase_translate(base: [f32; 2], child: [f32; 2]) -> [f32; 2] {
    let base = Transform::translate(px(base[0]), px(base[1]));
    let child = Transform::translate(px(child[0]), px(child[1]));
    let Some(inverse) = base.inverse() else {
        return [child.to_array()[4], child.to_array()[5]];
    };
    let rebased = inverse.then(child).to_array();
    [rebased[4], rebased[5]]
}

pub(crate) fn layer_clips(
    chains: &ChainStore,
    clip: ClipId,
    layer_clip: ClipId,
    into: &mut SmallVec<[ClipId; 3]>,
) -> bool {
    into.clear();
    let mut cursor = clip;
    let mut depth = 0u8;
    while depth < crate::render::chain::MAX_CHAIN_DEPTH {
        if cursor == layer_clip {
            return true;
        }
        if cursor.is_none() {
            return false;
        }
        into.push(cursor);
        let Some(parent) = chains.clip_parent(cursor) else {
            return false;
        };
        cursor = parent;
        depth = depth.saturating_add(1);
    }
    into.clear();
    false
}

#[derive(Clone, Debug)]
pub(crate) struct LayerTable {
    ops: Vec<LayerOp>,
    published: Arc<[LayerOp]>,
}

impl Default for LayerTable {
    fn default() -> Self {
        Self {
            ops: Vec::new(),
            published: Arc::from([]),
        }
    }
}

impl LayerTable {
    pub(crate) fn replace(&mut self, ops: Vec<LayerOp>) {
        self.ops = ops;
    }

    pub(crate) fn invalidate(&mut self) {
        self.ops.clear();
    }

    pub(crate) fn merge(&mut self, upgraded: Vec<LayerOp>) {
        for op in upgraded {
            match self
                .ops
                .iter_mut()
                .find(|existing| existing.effect == op.effect)
            {
                Some(existing) => *existing = op,
                None => self.ops.push(op),
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn ops(&self) -> &[LayerOp] {
        &self.ops
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub(crate) fn has_cache_groups(&self) -> bool {
        self.ops.iter().any(|op| op.cache)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn published(&self) -> Arc<[LayerOp]> {
        Arc::clone(&self.published)
    }

    pub(crate) fn refresh(
        &mut self,
        chains: &mut ChainStore,
        chunks: &ChunkStore,
        dirty: &[ChunkId],
    ) {
        self.ops
            .retain(|layer| chains.effect_is_layer(layer.effect));
        for op in &mut self.ops {
            op.composite = chains.effect_alpha(op.effect).composite();
            op.alpha_animated = chains.effect_alpha_slot(op.effect) != 0;
        }
        for chunk in dirty {
            let Some(chain) = chunks.get(*chunk).map(|stored| stored.chain) else {
                continue;
            };
            let effect = chains.chain_effect(chain);
            if let Some(layer) = nearest_layer(chains, effect) {
                chains.bump_content_epoch(layer);
            }
        }
        for op in &mut self.ops {
            op.content_epoch = chains
                .effect_node(op.effect)
                .map_or(op.content_epoch, |node| node.content_epoch);
            op.structure_epoch = chains
                .effect_node(op.effect)
                .map_or(op.structure_epoch, |node| node.structure_epoch);
        }
    }

    pub(crate) fn snapshot(&mut self) -> Option<Arc<[LayerOp]>> {
        if self.ops.as_slice() == self.published.as_ref() {
            return None;
        }
        self.published = Arc::from(self.ops.as_slice());
        Some(Arc::clone(&self.published))
    }
}

fn nearest_layer(chains: &ChainStore, effect: EffectId) -> Option<EffectId> {
    let mut cursor = effect;
    let mut depth = 0u8;
    while depth < crate::render::chain::MAX_CHAIN_DEPTH {
        let node = chains.effect_node(cursor)?;
        if node.channel.is_layer() {
            return Some(cursor);
        }
        cursor = node.parent;
        depth = depth.saturating_add(1);
    }
    None
}

pub(crate) fn nearest_layer_of_chain(chains: &ChainStore, chain: ChainId) -> Option<EffectId> {
    nearest_layer(chains, chains.chain_effect(chain))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use smallvec::SmallVec;

    use super::{
        LayerAudit, LayerContent, LayerFormat, LayerOp, LayerTable, LayerTarget, audit,
        layer_clips, rebase_translate,
    };
    use crate::{
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, Vec2, px},
        paint::{
            color::Color,
            primitive::{Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        },
        render::chain::{
            ChainId, ChainOwn, ChainStore, Channel, ClipId, ClipNode, EffectId, EffectNode,
            TransformId, TransformNode,
        },
    };

    fn bounds() -> LogicalRect {
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0))
    }

    #[test]
    fn the_animated_alpha_flag_fits_the_padding_the_slot_field_used() {
        assert!(
            core::mem::size_of::<LayerOp>() <= 352,
            "LayerOp={}",
            core::mem::size_of::<LayerOp>()
        );
    }

    fn transform(x: f32, y: f32) -> TransformNode {
        TransformNode {
            parent: TransformId::NONE,
            translate: LogicalPoint::new(px(x), px(y)),
            scale: Vec2::ONE,
            base: LogicalPoint::ZERO,
        }
    }

    fn clip(parent: ClipId, width: f32) -> ClipNode {
        ClipNode {
            parent,
            rect: LogicalRect::new(px(0.0), px(0.0), px(width), px(width)),
            corner_radius: [0.0; 4],
            flags: 0,
        }
    }

    fn layer_group(store: &mut ChainStore, alpha: f32) -> (EffectId, ChainId) {
        let effect = store.alloc_effect(EffectNode::new(EffectId::NONE, alpha, 0));
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: Some(effect),
                transform: Some(transform(8.0, 12.0)),
                clip: Some(clip(ClipId::NONE, 40.0)),
                scroll: None,
                ..ChainOwn::default()
            },
        );
        let target = LayerTarget::bucket(bounds(), DevicePixelRatio::ONE);
        assert!(store.set_effect_layer(effect, Channel::Layer, 0, target));
        (effect, chain)
    }

    fn layer_op(effect: EffectId, base: ChainId, store: &mut ChunkStore) -> LayerOp {
        let chunk = store.alloc_payload(Arc::from([quad()]), 0, bounds(), bounds());
        let chain = LayerTarget::bucket(bounds(), DevicePixelRatio::ONE);
        LayerOp {
            scroll: 0,
            effect,
            base,
            transform: TransformId::NONE,
            pivot: [0.0, 0.0],
            clip: ClipId::NONE,
            target: chain,
            composite: 0.5,
            alpha_animated: false,
            transform_animated: false,
            depth: 0,
            nested: 0,
            parent: 0,
            bounds: bounds(),
            content_epoch: 0,
            structure_epoch: 0,
            cache: false,
            content: SmallVec::from_vec(vec![LayerContent {
                chunk,
                translate: [0.0, 0.0],
                clips: SmallVec::new(),
            }]),
        }
    }

    fn quad() -> Primitive {
        Primitive::Quad(Quad {
            bounds: bounds(),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        })
    }

    #[test]
    fn a_layer_target_buckets_to_64px_in_logical_space_and_scales_by_dpr() {
        let target = LayerTarget::bucket(
            LogicalRect::new(px(10.0), px(70.0), px(100.0), px(30.0)),
            DevicePixelRatio::new(2.0).expect("scale"),
        );
        assert_eq!(target.origin(), [0.0, 64.0], "桶原点向下取整到 64 px");
        assert_eq!(target.size(), [128.0, 64.0], "桶右/下边界向上取整到 64 px");
        assert_eq!(target.dpr(), 2.0, "DPR 是 target 有效键的一部分");
        assert_eq!(target.format(), LayerFormat::Bgra8);
        assert_eq!(
            target.physical_size(),
            [256, 128],
            "物理尺寸 = ceil(桶 × dpr)"
        );
        assert_eq!(
            target.physical_origin(),
            [0, 128],
            "物理原点 = floor(桶原点 × dpr)"
        );
        assert_eq!(target.physical_bytes(), 256 * 128 * 4);
        assert!(!target.is_none());
    }

    #[test]
    fn an_empty_layer_content_has_no_target() {
        assert!(LayerTarget::bucket(LogicalRect::default(), DevicePixelRatio::ONE).is_none());
        assert_eq!(LayerTarget::NONE.physical_bytes(), 0);
        assert_eq!(LayerTarget::NONE.logical_rect(), LogicalRect::default());
    }

    #[test]
    fn a_rebased_translate_is_the_inverse_of_the_layer_base() {
        assert_eq!(rebase_translate([10.0, 20.0], [10.0, 20.0]), [0.0, 0.0]);
        assert_eq!(rebase_translate([10.0, 20.0], [14.0, 26.0]), [4.0, 6.0]);
        assert_eq!(rebase_translate([0.0, 0.0], [-3.5, 2.25]), [-3.5, 2.25]);
    }

    #[test]
    fn layer_clips_truncate_the_chain_at_the_layer_base_clip() {
        let mut store = ChainStore::new();
        let outer = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                clip: Some(clip(ClipId::NONE, 100.0)),
                ..ChainOwn::default()
            },
        );
        let outer_clip = store.chain_value(outer).expect("chain").clip;
        let inner = store.extend_chain(
            outer,
            ChainOwn {
                effect: None,
                clip: Some(clip(outer_clip, 60.0)),
                ..ChainOwn::default()
            },
        );
        let inner_clip = store.chain_value(inner).expect("chain").clip;
        let deepest = store.extend_chain(
            inner,
            ChainOwn {
                effect: None,
                clip: Some(clip(inner_clip, 20.0)),
                ..ChainOwn::default()
            },
        );
        let deepest_clip = store.chain_value(deepest).expect("chain").clip;
        let mut into: SmallVec<[ClipId; 3]> = SmallVec::new();
        assert!(layer_clips(&store, inner_clip, outer_clip, &mut into));
        assert_eq!(
            into.as_slice(),
            &[inner_clip],
            "层组自身的 clip 不进层 palette"
        );
        assert!(layer_clips(&store, deepest_clip, outer_clip, &mut into));
        assert_eq!(into.as_slice(), &[deepest_clip, inner_clip]);
        assert!(layer_clips(&store, outer_clip, outer_clip, &mut into));
        assert!(
            into.is_empty(),
            "layer_base 自己的 clip 由合成 quad 施加一次"
        );
        assert!(
            !layer_clips(&store, outer_clip, deepest_clip, &mut into),
            "父 clip 不是子 clip 的后代"
        );
    }

    #[test]
    fn layer_clips_keep_every_clip_when_the_layer_has_no_clip() {
        let mut store = ChainStore::new();
        let chain = store.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: None,
                clip: Some(clip(ClipId::NONE, 50.0)),
                ..ChainOwn::default()
            },
        );
        let id = store.chain_value(chain).expect("chain").clip;
        let mut into: SmallVec<[ClipId; 3]> = SmallVec::new();
        assert!(layer_clips(&store, id, ClipId::NONE, &mut into));
        assert_eq!(into.as_slice(), &[id]);
    }

    #[test]
    fn the_audit_counts_layer_content_targets_and_integrity_violations() {
        let mut chunks = ChunkStore::new();
        let mut table = ChainStore::new();
        let (effect, base) = layer_group(&mut table, 0.5);
        let mut op = layer_op(effect, base, &mut chunks);
        op.nested = 1;
        let stale = crate::paint::scene::ChunkId::for_test(9, 3);
        op.content.push(LayerContent {
            chunk: stale,
            translate: [1.0, 2.0],
            clips: SmallVec::new(),
        });
        let audit = audit(&[op.clone()], &chunks);
        assert_eq!(
            audit,
            LayerAudit {
                layers: 1,
                content_chunks: 2,
                ops: 2,
                missing_chunks: 1,
                alpha_out_of_range: 0,
                empty_targets: 0,
                target_bytes: op.target.physical_bytes(),
                cache_layers: 0,
                cache_target_bytes: 0,
            }
        );
    }

    #[test]
    fn the_audit_flags_an_out_of_range_composite_and_a_missing_target() {
        let mut chunks = ChunkStore::new();
        let mut table = ChainStore::new();
        let (effect, base) = layer_group(&mut table, 0.5);
        let mut op = layer_op(effect, base, &mut chunks);
        op.composite = 1.5;
        op.target = LayerTarget::NONE;
        let audit = audit(&[op], &chunks);
        assert_eq!(audit.alpha_out_of_range, 1);
        assert_eq!(audit.empty_targets, 1);
        assert_eq!(audit.target_bytes, 0);
    }

    #[test]
    fn a_layer_op_counts_its_content_ops_plus_one_per_nested_layer() {
        let mut chunks = ChunkStore::new();
        let mut table = ChainStore::new();
        let (effect, base) = layer_group(&mut table, 0.5);
        let mut op = layer_op(effect, base, &mut chunks);
        op.nested = 2;
        assert_eq!(op.op_count(&chunks), 3, "1 个内容 op + 2 个子层各 1 op");
    }

    #[test]
    fn the_layer_table_publishes_only_when_the_graph_changes() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        assert!(table.snapshot().is_some(), "首次必须发布整份列表");
        table.refresh(&mut chain_store, &chunks, &[]);
        let synced = table.snapshot();
        assert!(synced.is_some(), "内容版本从链表同步进层图时必须发布一次");
        assert_eq!(
            synced.expect("同步发布")[0].content_epoch,
            chain_store
                .effect_node(effect)
                .expect("effect")
                .content_epoch
        );
        assert!(table.snapshot().is_none(), "同步之后没有变化不得重复发布");
        table.refresh(&mut chain_store, &chunks, &[]);
        assert!(table.snapshot().is_none(), "α 没变 ⇒ 不发布");
    }

    #[test]
    fn the_layer_alpha_slot_follows_the_chain_store_handoff() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        assert!(chain_store.set_effect_alpha_slot(effect, effect.index() + 1));
        table.refresh(&mut chain_store, &chunks, &[]);
        let published = table.snapshot().expect("交棒槽位变化必须发布");
        assert_eq!(
            published[0].alpha_slot(),
            effect.index() + 1,
            "LayerOp.alpha_slot 必须跟随 effect 的交棒槽位（层合成 PS 用它索引 layer α 表）"
        );
        assert_eq!(published[0].composite, 0.5, "交棒只改槽位，不改烘焙 α");
        assert!(chain_store.clear_layer_alpha_slot(effect.index() + 1));
        table.refresh(&mut chain_store, &chunks, &[]);
        let published = table.snapshot().expect("清槽必须发布");
        assert_eq!(published[0].alpha_slot(), 0, "收敛后回到恒等槽 0");
    }

    #[test]
    fn an_alpha_change_touches_only_the_composite_multiplier() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op.clone()]);
        assert!(chain_store.set_effect_alpha(effect, 0.25));
        table.refresh(&mut chain_store, &chunks, &[]);
        let published = table.snapshot().expect("α 变化必须发布");
        assert_eq!(published[0].composite, 0.25);
        assert_eq!(
            published[0].content, op.content,
            "α 只改 composite，内容与 target 不动"
        );
        assert_eq!(published[0].target, op.target);
    }

    #[test]
    fn a_dirty_chunk_inside_a_layer_bumps_the_layer_content_epoch() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let chunk = op.content[0].chunk;
        chunks.set_chain(chunk, base);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        let before = chain_store
            .effect_node(effect)
            .expect("effect")
            .content_epoch;
        table.refresh(&mut chain_store, &chunks, &[chunk]);
        assert_eq!(
            chain_store
                .effect_node(effect)
                .expect("effect")
                .content_epoch,
            before.wrapping_add(1).max(1),
            "层内 chunk 脏 ⇒ 层内容版本 +1（缓存组键）"
        );
    }

    #[test]
    fn a_group_boundary_change_bumps_the_layer_content_epoch() {
        let mut chain_store = ChainStore::new();
        let (_effect, base) = layer_group(&mut chain_store, 0.5);
        let effect = chain_store.chain_effect(base);
        let target = chain_store.effect_node(effect).expect("effect").target;
        let epoch = chain_store
            .effect_node(effect)
            .expect("effect")
            .content_epoch;
        assert!(!chain_store.set_effect_layer(effect, Channel::Layer, 0, target));
        assert_eq!(
            chain_store
                .effect_node(effect)
                .expect("effect")
                .content_epoch,
            epoch,
            "同桶同 channel 不算结构变化"
        );
        let grown = LayerTarget::bucket(
            LogicalRect::new(px(0.0), px(0.0), px(200.0), px(30.0)),
            DevicePixelRatio::ONE,
        );
        assert!(chain_store.set_effect_layer(effect, Channel::Layer, 0, grown));
        assert_eq!(
            chain_store
                .effect_node(effect)
                .expect("effect")
                .content_epoch,
            epoch.wrapping_add(1).max(1),
            "桶变 ⇒ 结构帧递增（#31）"
        );
    }

    #[test]
    fn a_dead_layer_is_dropped_on_the_next_refresh() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        assert!(table.snapshot().is_some(), "全量帧必须发布层列表");
        chain_store.release_chain(base);
        table.refresh(&mut chain_store, &chunks, &[]);
        assert!(
            table.ops().is_empty(),
            "effect 消失必须立即删层（不得 8 帧残留后按 α=1.0 重画）"
        );
        assert!(
            table
                .snapshot()
                .is_some_and(|published| published.is_empty()),
            "删层必须发布空列表（target 同帧回收）"
        );
    }

    #[test]
    fn a_layer_that_stays_alive_is_never_dropped() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        for _ in 0..16 {
            table.refresh(&mut chain_store, &chunks, &[]);
            assert_eq!(table.ops().len(), 1);
        }
    }

    #[test]
    fn a_layer_downgraded_to_linear_is_dropped_without_resurrecting_its_composite() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        let target = chain_store.effect_node(effect).expect("effect").target;
        assert!(chain_store.set_effect_layer(effect, Channel::Linear, 0, target));
        table.refresh(&mut chain_store, &chunks, &[]);
        assert!(table.ops().is_empty(), "降级为 Linear 的层必须立即删除");
    }

    #[test]
    fn an_invalidated_table_publishes_an_empty_layer_list_once() {
        let mut chain_store = ChainStore::new();
        let mut chunks = ChunkStore::new();
        let (effect, base) = layer_group(&mut chain_store, 0.5);
        let op = layer_op(effect, base, &mut chunks);
        let mut table = LayerTable::default();
        table.replace(vec![op]);
        assert!(table.snapshot().is_some());
        table.invalidate();
        let published = table.snapshot().expect("失效必须发布空列表");
        assert!(published.is_empty());
        assert!(table.snapshot().is_none());
    }
}
