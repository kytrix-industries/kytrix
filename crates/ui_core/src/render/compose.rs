use crate::render::{
    compositor::Plan,
    delta::{ScrollTable, push_scroll_damage, scroll_damage},
    frame::FramePayload,
};
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
use crate::{
    error::EngineError,
    paint::{color::ColorResolver, instance::InstanceEncoder, scene::ChunkStore},
    render::{
        delta::{GeometryCatalog, SceneDelta},
        geometry_upload::{GeometryUploadPlan, GeometryUploadTracker},
    },
};

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct ComposedFrame {
    pub plan: Plan,
    #[cfg(test)]
    pub payload: FramePayload,
    pub stats: ComposeStats,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct MotionFrame {
    pub header: crate::render::delta::FrameHeader,
    pub payload: FramePayload,
    pub done: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct ComposeStats {
    pub encoded_chunks: usize,
    pub reused_segments: usize,
    pub scanned_chunks: usize,
    pub written_bytes: usize,
    pub geometry_encoded_chunks: usize,
    pub geometry_uploaded_bytes: usize,
    pub instance_count: u32,
    pub drawn_instances: u32,
    pub drawn_runs: u32,
    pub drawn_quads: u32,
    pub scroll_slots: usize,
    pub layers: usize,
    pub layer_content_chunks: usize,
    pub layer_op_count: usize,
    pub layer_target_bytes: u64,
    pub layer_missing_chunks: usize,
    pub layer_alpha_out_of_range: usize,
    pub layer_empty_targets: usize,
}

fn thumb_pads(
    thumbs: &[crate::render::delta::ScrollThumbOverlay],
    scale: crate::math::DevicePixelRatio,
) -> smallvec::SmallVec<[(u32, [i32; 2]); 4]> {
    let factor = scale.factor();
    let mut pads: smallvec::SmallVec<[(u32, [i32; 2]); 4]> = smallvec::SmallVec::new();
    for overlay in thumbs {
        let pad = [
            if overlay.limit[0] > 0.0 {
                (overlay.travel[0] * factor).ceil() as i32
            } else {
                0
            },
            if overlay.limit[1] > 0.0 {
                (overlay.travel[1] * factor).ceil() as i32
            } else {
                0
            },
        ];
        if pad[0] <= 0 && pad[1] <= 0 {
            continue;
        }
        pads.push((overlay.translate_slot.saturating_sub(1), pad));
    }
    pads
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn merge_overlapping_damage(damage: &mut crate::render::compositor::DamageRects) {
    loop {
        let mut merged = None;
        {
            let rects = damage.as_slice();
            'search: for first in 0..rects.len() {
                for second in first + 1..rects.len() {
                    let a = rects[first];
                    let b = rects[second];
                    let union = a.union(b);
                    if union.area() <= a.area().saturating_add(b.area()) {
                        merged = Some((first, second, union));
                        break 'search;
                    }
                }
            }
        }
        let Some((first, second, union)) = merged else {
            return;
        };
        let mut next = crate::render::compositor::DamageRects::new();
        for (index, rect) in damage.as_slice().iter().enumerate() {
            if index == first {
                continue;
            }
            let pushed = if index == second {
                next.push(union)
            } else {
                next.push(*rect)
            };
            debug_assert!(pushed, "合并不增加矩形数量");
        }
        *damage = next;
    }
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
fn scroll_frame_plan(damage: &crate::render::compositor::DamageRects, surface: (u32, u32)) -> Plan {
    let width = i32::try_from(surface.0).unwrap_or(i32::MAX);
    let height = i32::try_from(surface.1).unwrap_or(i32::MAX);
    let bounds = crate::math::DeviceRect::new(
        crate::math::dp(0),
        crate::math::dp(0),
        crate::math::dp(width),
        crate::math::dp(height),
    );
    let mut rects = crate::render::compositor::DamageRects::new();
    for rect in damage.as_slice() {
        let clipped = rect.intersect(bounds);
        if clipped.is_empty() {
            continue;
        }
        if !rects.push(clipped) {
            return Plan::Full;
        }
    }
    if rects.is_empty() {
        return Plan::Full;
    }
    rects.coalesce(crate::render::compositor::MAX_DRAW_PASSES);
    Plan::Partial(rects)
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) struct WindowComposer {
    encoder: InstanceEncoder,
    chunks: ChunkStore,
    geometry: GeometryCatalog,
    geometry_uploads: GeometryUploadTracker,
    scroll: ScrollTable,
    layers: Vec<crate::render::layer::LayerOp>,
    stats: ComposeStats,
    image_layers: u32,
    palette: Option<std::sync::Arc<crate::render::chain::Palettes>>,
    motion: std::sync::Arc<crate::render::motion::MotionTable>,
    scroll_slides: std::sync::Arc<[crate::render::motion::ScrollSlide]>,
    motion_epoch: u32,
    cpu_evaluations: u64,
    patched_layers: Option<std::sync::Arc<[crate::render::layer::LayerOp]>>,
    layer_factors: smallvec::SmallVec<[(u32, f32); 4]>,
    layer_transform_slots: smallvec::SmallVec<[u32; 4]>,
    last_header: Option<crate::render::delta::FrameHeader>,
    motion_index: u32,
    scroll_thumbs: std::sync::Arc<[crate::render::delta::ScrollThumbOverlay]>,
    thumb_pads: smallvec::SmallVec<[(u32, [i32; 2]); 4]>,
}

#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
impl WindowComposer {
    pub(crate) fn new() -> Self {
        Self {
            encoder: InstanceEncoder::new(),
            chunks: ChunkStore::new(),
            geometry: GeometryCatalog::new(),
            geometry_uploads: GeometryUploadTracker::new(),
            scroll: ScrollTable::new(),
            layers: Vec::new(),
            stats: ComposeStats::default(),
            image_layers: u32::MAX,
            palette: None,
            motion: std::sync::Arc::new(crate::render::motion::MotionTable::default()),
            scroll_slides: std::sync::Arc::from([]),
            motion_epoch: 0,
            cpu_evaluations: 0,
            patched_layers: None,
            layer_factors: smallvec::SmallVec::new(),
            layer_transform_slots: smallvec::SmallVec::new(),
            last_header: None,
            motion_index: 0,
            scroll_thumbs: std::sync::Arc::from([]),
            thumb_pads: smallvec::SmallVec::new(),
        }
    }

    pub(crate) fn motion_active(&self) -> bool {
        !self.motion.is_empty() || !self.scroll_slides.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn take_cpu_evaluations(&mut self) -> u64 {
        std::mem::take(&mut self.cpu_evaluations)
    }

    fn apply_scroll_slides(
        &mut self,
        now: std::time::Instant,
    ) -> (
        smallvec::SmallVec<[(u32, [f32; 2]); 4]>,
        crate::render::compositor::DamageRects,
    ) {
        let mut applied: smallvec::SmallVec<[(u32, [f32; 2]); 4]> = smallvec::SmallVec::new();
        let mut damage = crate::render::compositor::DamageRects::new();
        for slide in self.scroll_slides.iter() {
            let offset = slide.sample_at(now);
            let logical = crate::math::LogicalPoint::new(
                crate::math::px(offset[0]),
                crate::math::px(offset[1]),
            );
            applied.push((slide.slot, offset));
            if !self.scroll.set_offset(slide.slot, logical) {
                continue;
            }
            if let Some(viewport) = self.scroll.viewport(slide.slot)
                && let Some(rect) = crate::render::delta::scroll_damage(viewport)
            {
                let _ = damage.push(rect);
            }
        }
        (applied, damage)
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn thumb_palette(
        &mut self,
        base: Option<std::sync::Arc<crate::render::chain::Palettes>>,
        scale: crate::math::DevicePixelRatio,
    ) -> Option<std::sync::Arc<crate::render::chain::Palettes>> {
        if self.scroll_thumbs.is_empty() {
            return base;
        }
        let factor = scale.factor();
        let mut patches: smallvec::SmallVec<[(u32, [f32; 2]); 4]> = smallvec::SmallVec::new();
        for overlay in self.scroll_thumbs.iter() {
            let offset = self.scroll.offset(overlay.scroll_slot);
            let mut translate = overlay.base;
            let values = [offset.x.value(), offset.y.value()];
            for (((translate, value), travel), (limit, base_position)) in translate
                .iter_mut()
                .zip(values)
                .zip(overlay.travel)
                .zip(overlay.limit.into_iter().zip(overlay.position))
            {
                if travel <= 0.0 || limit <= 0.0 {
                    continue;
                }
                let position = travel * (value.clamp(0.0, limit) / limit);
                *translate += position - base_position;
            }
            patches.push((
                overlay.translate_slot,
                [
                    (translate[0] * factor).round(),
                    (translate[1] * factor).round(),
                ],
            ));
        }
        if patches.is_empty() {
            return base;
        }
        self.motion_epoch = self.motion_epoch.wrapping_add(1).max(1);
        let epoch = crate::render::motion::MOTION_EPOCH_BASE.wrapping_add(self.motion_epoch);
        let source = base.or_else(|| self.palette.clone())?;
        Some(source.with_translate_slots(&patches, epoch))
    }

    fn refresh_thumb_pads(&mut self, scale: crate::math::DevicePixelRatio) -> bool {
        let pads = thumb_pads(&self.scroll_thumbs, scale);
        if pads == self.thumb_pads {
            return false;
        }
        self.thumb_pads = pads;
        self.encoder.set_translate_pads(&self.thumb_pads);
        true
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    fn push_thumb_damage(
        &self,
        damage: &mut crate::render::compositor::DamageRects,
        scale: crate::math::DevicePixelRatio,
    ) {
        for overlay in self.scroll_thumbs.iter() {
            let shift = self.scroll.physical_offset(overlay.thumb_scroll, scale);
            let rect = overlay.damage.translate(crate::math::DevicePoint::new(
                crate::math::dp(shift[0].round() as i32),
                crate::math::dp(shift[1].round() as i32),
            ));
            let _ = damage.push(rect);
        }
        merge_overlapping_damage(damage);
    }

    fn motion_palette(
        &mut self,
        evaluation: &crate::render::motion::MotionEvaluation,
    ) -> Option<std::sync::Arc<crate::render::chain::Palettes>> {
        let base = self.palette.as_ref()?;
        if evaluation.is_empty() {
            return Some(std::sync::Arc::clone(base));
        }
        self.motion_epoch = self.motion_epoch.wrapping_add(1).max(1);
        base.with_motion(
            evaluation,
            crate::render::motion::MOTION_EPOCH_BASE.wrapping_add(self.motion_epoch),
        )
    }

    fn layer_patch(
        &mut self,
        factors: &[(u32, f32)],
        transforms: &[u32],
    ) -> Option<std::sync::Arc<[crate::render::layer::LayerOp]>> {
        if factors.is_empty() && transforms.is_empty() {
            self.patched_layers.as_ref()?;
            self.patched_layers = None;
            self.layer_factors.clear();
            self.layer_transform_slots.clear();
            return Some(std::sync::Arc::from(self.layers.as_slice()));
        }
        if self.patched_layers.is_some()
            && self.layer_factors.as_slice() == factors
            && self.layer_transform_slots.as_slice() == transforms
        {
            return self.patched_layers.clone();
        }
        let patched: std::sync::Arc<[crate::render::layer::LayerOp]> = self
            .layers
            .iter()
            .map(|layer| {
                let mut layer = layer.clone();
                for (slot, factor) in factors {
                    if layer.alpha_slot() == *slot {
                        layer.composite *= factor;
                    }
                }
                if !layer.transform.is_none()
                    && crate::render::chain::translate_slot(layer.transform.index())
                        .is_some_and(|slot| transforms.contains(&slot))
                {
                    layer.transform_animated = true;
                }
                layer
            })
            .collect();
        self.layer_factors.clear();
        self.layer_factors.extend(factors.iter().copied());
        self.layer_transform_slots.clear();
        self.layer_transform_slots
            .extend(transforms.iter().copied());
        self.patched_layers = Some(std::sync::Arc::clone(&patched));
        Some(patched)
    }

    fn motion_layers(
        &mut self,
        evaluation: &crate::render::motion::MotionEvaluation,
    ) -> Option<std::sync::Arc<[crate::render::layer::LayerOp]>> {
        self.layer_patch(evaluation.layer_alpha.as_slice(), &[])
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn motion_frame(&mut self, now: std::time::Instant) -> Option<MotionFrame> {
        if !self.motion_active() {
            return None;
        }
        let header = self.last_header?;
        self.cpu_evaluations = self.cpu_evaluations.saturating_add(1);
        let evaluation = self.motion.evaluate(now);
        let (_, mut damage) = self.apply_scroll_slides(now);
        let scale = header.scale;
        if self.refresh_thumb_pads(scale) {
            self.encoder.rebuild_ops(&self.chunks);
        }
        self.push_thumb_damage(&mut damage, scale);
        let done = self.motion.finished_at(now)
            && self
                .scroll_slides
                .iter()
                .all(|slide| slide.finished_at(now));
        let palette = self.motion_palette(&evaluation);
        let palette = self.thumb_palette(palette, header.scale);
        let layers = self.motion_layers(&evaluation);
        let bounds_reliable = evaluation.translates.is_empty() && evaluation.scales.is_empty();
        let mut scroll = Vec::new();
        self.scroll.to_payload(scale, &mut scroll);
        let mut scroll_clip = Vec::new();
        self.scroll.viewports_to_payload(scale, &mut scroll_clip);
        let mut payload =
            FramePayload::from_buffer_delta(self.encoder.buffer_mut(), scroll, scroll_clip);
        payload.set_palette(palette);
        payload.set_layers(layers);
        payload.set_bounds_reliable(bounds_reliable);
        self.motion_index = self.motion_index.max(header.index.get()).saturating_add(1);
        let mut frame_header = header;
        frame_header.index = crate::window::FrameIndex::at_least_one(self.motion_index);
        frame_header.plan = if evaluation.values.is_empty()
            && evaluation.translates.is_empty()
            && evaluation.scales.is_empty()
        {
            scroll_frame_plan(&damage, header.surface)
        } else {
            Plan::Full
        };
        frame_header.published_at = now;
        Some(MotionFrame {
            header: frame_header,
            payload,
            done,
        })
    }

    #[cfg(test)]
    pub(crate) fn motion_table(&self) -> std::sync::Arc<crate::render::motion::MotionTable> {
        std::sync::Arc::clone(&self.motion)
    }

    #[cfg(test)]
    pub(crate) fn scroll_slides(&self) -> std::sync::Arc<[crate::render::motion::ScrollSlide]> {
        std::sync::Arc::clone(&self.scroll_slides)
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn set_motion(
        &mut self,
        motion: std::sync::Arc<crate::render::motion::MotionTable>,
    ) {
        self.motion = motion;
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn set_scroll_slides(
        &mut self,
        slides: std::sync::Arc<[crate::render::motion::ScrollSlide]>,
    ) {
        self.scroll_slides = slides;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn buffer(&self) -> &crate::paint::instance::InstanceBuffer {
        self.encoder.buffer()
    }

    #[cfg(test)]
    pub(crate) fn layers(&self) -> &[crate::render::layer::LayerOp] {
        &self.layers
    }

    pub(crate) fn compose(
        &mut self,
        delta: &SceneDelta,
        resolver: ColorResolver,
    ) -> Result<ComposedFrame, EngineError> {
        self.compose_with_now(delta, resolver, std::time::Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn compose_at(
        &mut self,
        delta: &SceneDelta,
        resolver: ColorResolver,
        now: std::time::Instant,
    ) -> Result<ComposedFrame, EngineError> {
        self.compose_with_now(delta, resolver, now)
    }

    fn compose_with_now(
        &mut self,
        delta: &SceneDelta,
        resolver: ColorResolver,
        frame_now: std::time::Instant,
    ) -> Result<ComposedFrame, EngineError> {
        let scale = delta.header.scale;
        for chunk in &delta.removed {
            self.encoder.release_chunk(*chunk);
        }
        let chunks_changed = self.chunks.apply(delta);
        if let Some(layers) = &delta.layers {
            self.layers.clear();
            self.layers.extend(layers.iter().cloned());
            self.patched_layers = None;
        }
        self.geometry.apply(delta);
        let scroll_slots = self.scroll.apply(&delta.scroll, scale).len();
        let palette_changed = delta.palette.is_some();
        if let Some(slides) = &delta.scroll_slides {
            self.scroll_slides = std::sync::Arc::clone(slides);
        }
        let limit_changed = delta.image_layers != self.image_layers;
        if limit_changed {
            self.image_layers = delta.image_layers;
        }
        self.encoder.set_image_layers(self.image_layers);
        self.last_header = Some(delta.header);
        if let Some(update) = &delta.palette {
            self.palette = Some(std::sync::Arc::clone(&update.values));
            self.encoder.set_palette(self.palette.clone());
        }
        if let Some(motion) = &delta.motion {
            self.motion = std::sync::Arc::clone(motion);
        }
        if let Some(thumbs) = &delta.scroll_thumbs {
            self.scroll_thumbs = std::sync::Arc::clone(thumbs);
        }
        let thumb_pads_changed = self.refresh_thumb_pads(scale);
        self.motion_index = self.motion_index.max(delta.header.index.get());
        let (motion_evaluation, slide_damage) = if self.motion_active() {
            self.cpu_evaluations = self.cpu_evaluations.saturating_add(1);
            (
                self.motion.evaluate(frame_now),
                self.apply_scroll_slides(frame_now).1,
            )
        } else {
            (
                crate::render::motion::MotionEvaluation::default(),
                crate::render::compositor::DamageRects::new(),
            )
        };
        let viewports: Vec<_> = delta
            .scroll
            .iter()
            .filter_map(|scroll| scroll_damage(scroll.own_viewport))
            .collect();
        let plan = push_scroll_damage(
            push_scroll_damage(delta.header.plan, &viewports),
            slide_damage.as_slice(),
        );
        let full = delta.full || limit_changed;
        if full {
            self.encoder.invalidate();
        }
        if chunks_changed || full || self.encoder.needs_reset(scale) {
            self.encoder
                .encode(&self.chunks, scale, resolver, &self.geometry)?;
            let buffer = self.encoder.buffer();
            self.stats = ComposeStats {
                encoded_chunks: self.encoder.encoded_chunks(),
                reused_segments: self.encoder.reused_segments(),
                scanned_chunks: self.encoder.scanned_chunks(),
                written_bytes: self.encoder.written_bytes(),
                geometry_encoded_chunks: self.encoder.encoded_geometry_chunks(),
                geometry_uploaded_bytes: 0,
                instance_count: buffer.instance_count(),
                drawn_instances: buffer.len() as u32,
                drawn_runs: buffer.run_len() as u32,
                drawn_quads: buffer.quad_len() as u32,
                scroll_slots,
                layers: 0,
                layer_content_chunks: 0,
                layer_op_count: 0,
                layer_target_bytes: 0,
                layer_missing_chunks: 0,
                layer_alpha_out_of_range: 0,
                layer_empty_targets: 0,
            };
        } else {
            self.stats.encoded_chunks = 0;
            self.stats.reused_segments = self.chunks.len();
            self.stats.scanned_chunks = 0;
            self.stats.written_bytes = 0;
            self.stats.geometry_encoded_chunks = 0;
            self.stats.geometry_uploaded_bytes = 0;
            self.stats.scroll_slots = scroll_slots;
            let buffer = self.encoder.buffer();
            self.stats.instance_count = buffer.instance_count();
            self.stats.drawn_instances = buffer.len() as u32;
            self.stats.drawn_runs = buffer.run_len() as u32;
            self.stats.drawn_quads = buffer.quad_len() as u32;
        }
        if thumb_pads_changed {
            self.encoder.rebuild_ops(&self.chunks);
        }
        let layers = crate::render::layer::audit(&self.layers, &self.chunks);
        self.stats.layers = layers.layers;
        self.stats.layer_content_chunks = layers.content_chunks;
        self.stats.layer_op_count = layers.ops;
        self.stats.layer_target_bytes = layers.target_bytes;
        self.stats.layer_missing_chunks = layers.missing_chunks;
        self.stats.layer_alpha_out_of_range = layers.alpha_out_of_range;
        self.stats.layer_empty_targets = layers.empty_targets;
        let mut scroll_payload = Vec::new();
        self.scroll.to_payload(scale, &mut scroll_payload);
        let mut scroll_clip = Vec::new();
        self.scroll.viewports_to_payload(scale, &mut scroll_clip);
        if palette_changed
            && let Some(palette) = self.palette.as_ref()
            && palette.transform_epoch() != self.encoder.ops_transform_epoch()
        {
            self.encoder
                .set_palette(Some(std::sync::Arc::clone(palette)));
            self.encoder.rebuild_ops(&self.chunks);
        }
        let mut payload = if full {
            let payload = FramePayload::full(self.encoder.buffer(), scroll_payload, scroll_clip);
            self.encoder.buffer_mut().clear_changes();
            payload
        } else {
            FramePayload::from_buffer_delta(self.encoder.buffer_mut(), scroll_payload, scroll_clip)
        };
        {
            let palette = if !motion_evaluation.is_empty() {
                self.motion_palette(&motion_evaluation)
            } else if palette_changed || full {
                self.palette.clone()
            } else {
                None
            };
            payload.set_palette(palette);
            payload.set_bounds_reliable(
                motion_evaluation.translates.is_empty() && motion_evaluation.scales.is_empty(),
            );
            let patched = self.motion_layers(&motion_evaluation);
            match patched {
                Some(layers) => payload.set_layers(Some(layers)),
                None => {
                    if delta.layers.is_some() || full {
                        payload.set_layers(Some(std::sync::Arc::from(self.layers.as_slice())));
                    }
                }
            }
        }
        if delta.full {
            self.geometry_uploads.clear();
        }
        self.stats.geometry_uploaded_bytes = self
            .geometry_uploads
            .plan(payload.geometry())
            .iter()
            .map(GeometryUploadPlan::uploaded_bytes)
            .sum();
        Ok(ComposedFrame {
            plan,
            #[cfg(test)]
            payload,
            stats: self.stats,
        })
    }
}

struct SceneSource<'a> {
    scene: &'a crate::paint::scene::Scene,
}

impl crate::paint::instance::ChunkSource for SceneSource<'_> {
    fn chunk_state(
        &self,
        id: crate::paint::scene::ChunkId,
    ) -> Option<(u32, &[crate::paint::primitive::Primitive])> {
        let chunk = self.scene.chunk(id)?;
        Some((0, chunk.payload.as_ref()))
    }

    fn order(&self) -> &[crate::paint::scene::ChunkId] {
        self.scene.order()
    }

    fn chunk_scroll(&self, id: crate::paint::scene::ChunkId) -> u32 {
        self.scene.chunk(id).map_or(0, |chunk| chunk.scroll)
    }

    fn chunk_translate(&self, id: crate::paint::scene::ChunkId) -> u32 {
        self.scene
            .chunk(id)
            .map_or(crate::paint::scene::CHUNK_TRANSLATE_NONE, |chunk| {
                chunk.translate
            })
    }

    fn chunk_geometry(
        &self,
        id: crate::paint::scene::ChunkId,
    ) -> Option<(crate::paint::geometry::GeometryId, u32)> {
        self.scene.chunk(id).and_then(|chunk| chunk.geometry_chunk)
    }

    fn chunk_effect(&self, id: crate::paint::scene::ChunkId) -> u32 {
        self.scene
            .chunk(id)
            .map_or(crate::paint::scene::CHUNK_EFFECT_NONE, |chunk| chunk.effect)
    }

    fn chunk_chain(&self, id: crate::paint::scene::ChunkId) -> crate::paint::scene::ChainId {
        self.scene
            .chunk(id)
            .map_or(crate::paint::scene::ChainId::NONE, |chunk| chunk.chain)
    }

    fn chunk_bake(&self, id: crate::paint::scene::ChunkId) -> crate::math::LogicalPoint {
        self.scene
            .chunk(id)
            .map_or(crate::math::LogicalPoint::ZERO, |chunk| chunk.bake)
    }
}

fn scene_scroll_deltas(
    scene: &crate::paint::scene::Scene,
) -> Vec<crate::render::delta::ScrollDelta> {
    scene
        .scroll()
        .iter()
        .enumerate()
        .map(|(slot, entry)| crate::render::delta::ScrollDelta {
            slot: slot as u32,
            parent: entry.parent,
            offset: entry.offset,
            own_viewport: entry.viewport,
            clean: true,
        })
        .collect()
}

fn scene_frame_rect(surface: (u32, u32)) -> crate::math::DeviceRect {
    crate::math::DeviceRect::new(
        crate::math::dp(0),
        crate::math::dp(0),
        crate::math::dp(surface.0 as i32),
        crate::math::dp(surface.1 as i32),
    )
}

pub(crate) fn scene_base_plan(scene: &crate::paint::scene::Scene) -> Plan {
    let damage = scene.damage();
    crate::render::compositor::plan(
        crate::render::damage::DamageSummary {
            full: damage.is_full(),
            rects: damage.rects().len(),
        },
        damage.rects(),
        scene_frame_rect(scene.meta().surface),
    )
}

fn scroll_slides_damage(
    scroll_table: &mut ScrollTable,
    slides: &[crate::render::motion::ScrollSlide],
    at: std::time::Instant,
) -> crate::render::compositor::DamageRects {
    let mut damage = crate::render::compositor::DamageRects::new();
    for slide in slides {
        let offset = slide.sample_at(at);
        let logical =
            crate::math::LogicalPoint::new(crate::math::px(offset[0]), crate::math::px(offset[1]));
        if !scroll_table.set_offset(slide.slot, logical) {
            continue;
        }
        if let Some(viewport) = scroll_table.viewport(slide.slot)
            && let Some(rect) = scroll_damage(viewport)
        {
            let _ = damage.push(rect);
        }
    }
    damage
}

fn palette_content_epoch(
    base: &crate::render::chain::Palettes,
    patched: &crate::render::chain::Palettes,
) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut hasher = ahash::AHasher::default();
    base.epoch().hash(&mut hasher);
    base.transform_epoch().hash(&mut hasher);
    patched.transform_epoch().hash(&mut hasher);
    for entry in patched.device_transforms() {
        for value in entry {
            value.to_bits().hash(&mut hasher);
        }
    }
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        for index in 0..patched.alpha_table_len() {
            for value in patched.alpha_table_entry(index) {
                value.to_bits().hash(&mut hasher);
            }
        }
    }
    crate::render::motion::MOTION_EPOCH_BASE
        .wrapping_add(hasher.finish() as u32)
        .max(1)
}

fn patch_palette_once(
    scene: &crate::paint::scene::Scene,
    evaluation: &crate::render::motion::MotionEvaluation,
    scroll_table: &ScrollTable,
    epoch: u32,
) -> std::sync::Arc<crate::render::chain::Palettes> {
    let base = scene.palette();
    let mut palette = if evaluation.is_empty() {
        std::sync::Arc::clone(base)
    } else {
        base.with_motion(evaluation, epoch)
            .unwrap_or_else(|| std::sync::Arc::clone(base))
    };
    if scene.thumbs().is_empty() {
        return palette;
    }
    let factor = scene.meta().scale.factor();
    let mut patches: smallvec::SmallVec<[(u32, [f32; 2]); 4]> = smallvec::SmallVec::new();
    for overlay in scene.thumbs() {
        let offset = scroll_table.offset(overlay.scroll_slot);
        let mut translate = overlay.base;
        let values = [offset.x.value(), offset.y.value()];
        for (((translate, value), travel), (limit, base_position)) in translate
            .iter_mut()
            .zip(values)
            .zip(overlay.travel)
            .zip(overlay.limit.into_iter().zip(overlay.position))
        {
            if travel <= 0.0 || limit <= 0.0 {
                continue;
            }
            let position = travel * (value.clamp(0.0, limit) / limit);
            *translate += position - base_position;
        }
        patches.push((
            overlay.translate_slot,
            [
                (translate[0] * factor).round(),
                (translate[1] * factor).round(),
            ],
        ));
    }
    if patches.is_empty() {
        return palette;
    }
    palette = palette.with_translate_slots(&patches, epoch);
    palette
}

fn patched_palette(
    scene: &crate::paint::scene::Scene,
    evaluation: &crate::render::motion::MotionEvaluation,
    scroll_table: &ScrollTable,
    motion_active: bool,
) -> std::sync::Arc<crate::render::chain::Palettes> {
    if !motion_active {
        return std::sync::Arc::clone(scene.palette());
    }
    let placeholder = crate::render::motion::MOTION_EPOCH_BASE | 1;
    let probe = patch_palette_once(scene, evaluation, scroll_table, placeholder);
    if std::sync::Arc::ptr_eq(&probe, scene.palette()) {
        return probe;
    }
    let epoch = palette_content_epoch(scene.palette(), &probe);
    patch_palette_once(scene, evaluation, scroll_table, epoch)
}

fn patched_layers(
    layers: &[crate::render::layer::LayerOp],
    evaluation: &crate::render::motion::MotionEvaluation,
) -> std::sync::Arc<[crate::render::layer::LayerOp]> {
    if evaluation.layer_alpha.is_empty() {
        return std::sync::Arc::from(layers);
    }
    let patched: Vec<crate::render::layer::LayerOp> = layers
        .iter()
        .map(|layer| {
            let mut layer = layer.clone();
            for (slot, factor) in evaluation.layer_alpha.iter() {
                if layer.alpha_slot() == *slot {
                    layer.composite *= factor;
                }
            }
            layer
        })
        .collect();
    std::sync::Arc::from(patched)
}

fn transformed_device_rect(
    local: crate::math::DeviceRect,
    scale: [f32; 2],
    translate: [f32; 2],
) -> crate::math::DeviceRect {
    let x0 = local.x0.value() as f32 * scale[0] + translate[0];
    let y0 = local.y0.value() as f32 * scale[1] + translate[1];
    let x1 = local.x1.value() as f32 * scale[0] + translate[0];
    let y1 = local.y1.value() as f32 * scale[1] + translate[1];
    crate::math::DeviceRect::new(
        crate::math::dp(x0.min(x1).floor() as i32),
        crate::math::dp(y0.min(y1).floor() as i32),
        crate::math::dp(x0.max(x1).ceil() as i32),
        crate::math::dp(y0.max(y1).ceil() as i32),
    )
}

fn layer_world_rect(words: &[f32]) -> crate::math::DeviceRect {
    let target = crate::math::DeviceRect::new(
        crate::math::dp(words[0].floor() as i32),
        crate::math::dp(words[1].floor() as i32),
        crate::math::dp(words[2].ceil() as i32),
        crate::math::dp(words[3].ceil() as i32),
    );
    transformed_device_rect(target, [words[18], words[19]], [words[16], words[17]])
}

fn animated_bounds(
    scene: &crate::paint::scene::Scene,
    evaluation: &crate::render::motion::MotionEvaluation,
    patched: &crate::render::chain::Palettes,
    base_scroll: &[[f32; 2]],
    eval_scroll: &[[f32; 2]],
    scale_factor: f32,
) -> Option<crate::math::DeviceRect> {
    if evaluation.translates.is_empty() && evaluation.scales.is_empty() {
        return None;
    }
    let scale = scene.meta().scale;
    let palette = scene.palette();
    let mut bounds: Option<crate::math::DeviceRect> = None;
    let mut include = |rect: crate::math::DeviceRect| {
        bounds = Some(bounds.map_or(rect, |current| current.union(rect)));
    };
    for id in scene.order() {
        let Some(chunk) = scene.chunk(*id) else {
            continue;
        };
        let Some(slot) = crate::render::chain::translate_slot(chunk.translate) else {
            continue;
        };
        let translate = evaluation
            .translates
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value);
        let animated_scale = evaluation
            .scales
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value);
        if translate.is_none() && animated_scale.is_none() {
            continue;
        }
        let local_logical = chunk
            .painted_bounds_local
            .translate(crate::math::LogicalPoint::new(
                crate::math::px(-chunk.bake.x.value()),
                crate::math::px(-chunk.bake.y.value()),
            ));
        let local = scale.to_covering_device_rect(local_logical);
        let base = palette.slot_transform(slot);
        include(transformed_device_rect(
            local,
            [base[2], base[3]],
            [base[0], base[1]],
        ));
        include(transformed_device_rect(
            local,
            animated_scale.unwrap_or([base[2], base[3]]),
            translate.unwrap_or([base[0], base[1]]),
        ));
    }
    for layer in scene.layers() {
        if layer.transform.is_none() {
            continue;
        }
        let Some(slot) = crate::render::chain::translate_slot(layer.transform.index()) else {
            continue;
        };
        let translate = evaluation
            .translates
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value);
        let animated_scale = evaluation
            .scales
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value);
        if translate.is_none() && animated_scale.is_none() {
            continue;
        }
        let base_words = crate::render::layer::layer_composite_words(
            layer,
            Some(palette),
            base_scroll,
            [0, 0],
            scale_factor,
        );
        include(layer_world_rect(&base_words));
        let eval_words = crate::render::layer::layer_composite_words(
            layer,
            Some(patched),
            eval_scroll,
            [0, 0],
            scale_factor,
        );
        include(layer_world_rect(&eval_words));
    }
    bounds
}

fn thumb_damage_rects(
    scene: &crate::paint::scene::Scene,
    scroll_table: &ScrollTable,
    scale: crate::math::DevicePixelRatio,
) -> Vec<crate::math::DeviceRect> {
    let mut rects = Vec::with_capacity(scene.thumbs().len());
    for overlay in scene.thumbs() {
        let shift = scroll_table.physical_offset(overlay.thumb_scroll, scale);
        rects.push(overlay.damage.translate(crate::math::DevicePoint::new(
            crate::math::dp(shift[0].round() as i32),
            crate::math::dp(shift[1].round() as i32),
        )));
    }
    rects
}

#[cfg(test)]
pub(crate) fn expand(
    scene: &crate::paint::scene::Scene,
    now: std::time::Instant,
) -> Result<crate::render::frame::ExpandedFrame, crate::error::EngineError> {
    expand_at(scene, now, now)
}

pub(crate) fn expand_at(
    scene: &crate::paint::scene::Scene,
    now: std::time::Instant,
    present_deadline: std::time::Instant,
) -> Result<crate::render::frame::ExpandedFrame, crate::error::EngineError> {
    let scale = scene.meta().scale;
    let _ = now;
    let mut encoder = crate::paint::instance::InstanceEncoder::new();
    encoder.set_image_layers(scene.image_layers());
    encoder.set_palette(Some(std::sync::Arc::clone(scene.palette())));
    encoder.set_translate_pads(&thumb_pads(scene.thumbs(), scale));
    encoder.encode(
        &SceneSource { scene },
        scale,
        crate::paint::color::ColorResolver,
        scene.geometries(),
    )?;
    #[cfg(test)]
    let stats = {
        let mut clip_entries = Vec::new();
        encoder.buffer().write_clips_gpu(&mut clip_entries);
        crate::render::frame::ExpandStats {
            encoded_chunks: encoder.encoded_chunks(),
            encoded_geometry_chunks: encoder.encoded_geometry_chunks(),
            instance_count: encoder.buffer().instance_count(),
            drawn_instances: encoder.buffer().len() as u32,
            drawn_runs: encoder.buffer().run_len() as u32,
            drawn_quads: encoder.buffer().quad_len() as u32,
            clip_entries: clip_entries.len(),
            scroll_slots: scene.scroll().len(),
            ops: encoder.buffer().ops_shared().len(),
        }
    };
    let sample = sample_scene(scene, present_deadline);
    let palette = patched_palette(
        scene,
        &sample.evaluation,
        &sample.scroll_table,
        sample.motion_active,
    );
    let layers = patched_layers(scene.layers(), &sample.evaluation);
    let mut scroll_payload = Vec::new();
    sample.scroll_table.to_payload(scale, &mut scroll_payload);
    let mut scroll_clip = Vec::new();
    sample
        .scroll_table
        .viewports_to_payload(scale, &mut scroll_clip);
    let mut payload = FramePayload::full(encoder.buffer(), scroll_payload, scroll_clip);
    payload.set_palette(Some(std::sync::Arc::clone(&palette)));
    payload.set_layers(Some(layers));
    payload.set_bounds_reliable(
        sample.evaluation.translates.is_empty() && sample.evaluation.scales.is_empty(),
    );
    let extras = plan_extras(scene, &sample, &palette, payload.scroll(), scale);
    let plan = apply_extras(scene_base_plan(scene), &extras);
    Ok(crate::render::frame::ExpandedFrame {
        payload,
        plan,
        content_epoch: scene.content_epoch(),
        #[cfg(test)]
        motion: scene.motion().cloned(),
        #[cfg(test)]
        scroll_slides: std::sync::Arc::from(scene.scroll_slides()),
        #[cfg(test)]
        evaluated_at: now,
        #[cfg(test)]
        stats,
    })
}

struct SceneSample {
    scroll_table: ScrollTable,
    slide_damage: crate::render::compositor::DamageRects,
    evaluation: crate::render::motion::MotionEvaluation,
    motion_active: bool,
    base_scroll: Vec<[f32; 2]>,
}

fn sample_scene(scene: &crate::paint::scene::Scene, at: std::time::Instant) -> SceneSample {
    let scale = scene.meta().scale;
    let scroll_deltas = scene_scroll_deltas(scene);
    let mut base_scroll_table = ScrollTable::new();
    base_scroll_table.apply(&scroll_deltas, scale);
    let mut base_scroll = Vec::new();
    base_scroll_table.to_payload(scale, &mut base_scroll);
    let mut scroll_table = ScrollTable::new();
    scroll_table.apply(&scroll_deltas, scale);
    let slide_damage = scroll_slides_damage(&mut scroll_table, scene.scroll_slides(), at);
    let evaluation = scene
        .motion()
        .map_or_else(crate::render::motion::MotionEvaluation::default, |motion| {
            motion.evaluate(at)
        });
    let motion_active = !evaluation.is_empty() || !scene.scroll_slides().is_empty();
    SceneSample {
        scroll_table,
        slide_damage,
        evaluation,
        motion_active,
        base_scroll,
    }
}

fn plan_extras(
    scene: &crate::paint::scene::Scene,
    sample: &SceneSample,
    palette: &crate::render::chain::Palettes,
    scroll_payload: &[[f32; 2]],
    scale: crate::math::DevicePixelRatio,
) -> Vec<crate::math::DeviceRect> {
    let mut extras: Vec<crate::math::DeviceRect> = scene
        .scroll()
        .iter()
        .filter_map(|entry| scroll_damage(entry.viewport))
        .collect();
    extras.extend(sample.slide_damage.as_slice().iter().copied());
    if sample.motion_active {
        extras.extend(thumb_damage_rects(scene, &sample.scroll_table, scale));
    }
    if let Some(bounds) = animated_bounds(
        scene,
        &sample.evaluation,
        palette,
        &sample.base_scroll,
        scroll_payload,
        scale.factor(),
    ) {
        extras.push(bounds);
    }
    extras
}

fn apply_extras(plan: Plan, extras: &[crate::math::DeviceRect]) -> Plan {
    extras
        .iter()
        .fold(plan, |plan, rect| push_scroll_damage(plan, &[*rect]))
}

pub(crate) fn scene_plan_at(scene: &crate::paint::scene::Scene, at: std::time::Instant) -> Plan {
    let scale = scene.meta().scale;
    let sample = sample_scene(scene, at);
    let palette = patched_palette(
        scene,
        &sample.evaluation,
        &sample.scroll_table,
        sample.motion_active,
    );
    let mut scroll_payload = Vec::new();
    sample.scroll_table.to_payload(scale, &mut scroll_payload);
    let extras = plan_extras(scene, &sample, &palette, &scroll_payload, scale);
    apply_extras(scene_base_plan(scene), &extras)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::WindowComposer;
    #[cfg(target_os = "linux")]
    use crate::math::LogicalSize;
    use crate::{
        math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp, px},
        paint::{
            color::{Color, ColorResolver},
            primitive::{Primitive, Quad, QuadPaint},
            scene::ChunkStore,
        },
        render::{
            compositor::{DamageRects, Plan},
            delta::{DeltaBuilder, FrameHeader, SceneDelta},
            frame::{FrameRequest, InstanceMirror, LatestFrame, MAX_FRAMES_IN_FLIGHT},
        },
        window::FrameIndex,
    };

    fn header(index: u32, plan: Plan, scale: DevicePixelRatio) -> FrameHeader {
        FrameHeader {
            index: FrameIndex::from_raw(index),
            plan,
            surface: (64, 64),
            scale,
            #[cfg(target_os = "linux")]
            surface_local: LogicalSize::new(px(64.0), px(64.0)),
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            published_at: std::time::Instant::now(),
        }
    }

    fn quad() -> Primitive {
        Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        })
    }

    struct Fixture {
        scene: ChunkStore,
        chunk: crate::paint::scene::ChunkId,
        store: crate::paint::geometry_store::GeometryStore,
        builder: DeltaBuilder,
        composer: WindowComposer,
        next: u32,
    }

    impl Fixture {
        fn new(chunks: usize) -> Self {
            let mut scene = ChunkStore::empty();
            let mut order = Vec::with_capacity(chunks);
            for _ in 0..chunks {
                let chunk = scene.new_chunk();
                assert!(scene.push(chunk, quad()));
                order.push(chunk);
            }
            scene.set_order(&order);
            Self {
                chunk: order[0],
                scene,
                store: crate::paint::geometry_store::GeometryStore::new(),
                builder: DeltaBuilder::new(),
                composer: WindowComposer::new(),
                next: 1,
            }
        }

        fn frame(
            &mut self,
            plan: Plan,
            full: bool,
            scroll: &[(LogicalPoint, DeviceRect)],
        ) -> SceneDelta {
            let slots: Vec<crate::render::delta::ScrollSlotPaint> = scroll
                .iter()
                .map(|(offset, viewport)| crate::render::delta::ScrollSlotPaint {
                    offset: *offset,
                    viewport: *viewport,
                    parent: 0,
                })
                .collect();
            self.frame_painted(plan, full, &slots)
        }

        fn frame_painted(
            &mut self,
            plan: Plan,
            full: bool,
            scroll: &[crate::render::delta::ScrollSlotPaint],
        ) -> SceneDelta {
            let index = self.next;
            self.next += 1;
            let mut delta = SceneDelta::empty(header(index, plan, DevicePixelRatio::ONE));
            self.builder
                .collect(&mut self.scene, &self.store, scroll, full, &mut delta);
            delta
        }

        fn frame_with_signals(&mut self, plan: Plan) -> SceneDelta {
            let index = self.next;
            self.next += 1;
            let mut delta = SceneDelta::empty(header(index, plan, DevicePixelRatio::ONE));
            let full = self.builder.full_for(DevicePixelRatio::ONE);
            self.builder
                .collect(&mut self.scene, &self.store, &[], full, &mut delta);
            delta
        }

        fn compose(&mut self, delta: &SceneDelta) -> super::ComposedFrame {
            self.composer
                .compose(delta, ColorResolver)
                .expect("compose")
        }
    }

    #[test]
    fn a_stable_frame_visits_no_chunk() {
        for chunks in [1_000usize, 10_000] {
            let mut fixture = Fixture::new(chunks);
            let full = fixture.frame(Plan::Full, true, &[]);
            let composed = fixture.compose(&full);
            assert_eq!(composed.stats.encoded_chunks, chunks, "首帧必须全量编码");
            assert_eq!(
                composed.stats.scanned_chunks, chunks,
                "首帧/全量帧允许扫描整张 chunk 表"
            );

            let stable = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
            assert!(stable.chunks.is_empty(), "稳定帧不带 chunk 变化");
            assert!(stable.order.is_none(), "稳定帧不带绘制序");
            let composed = fixture.compose(&stable);
            assert_eq!(
                composed.stats.encoded_chunks, 0,
                "稳定帧不得重编码任何 chunk"
            );
            assert_eq!(
                composed.stats.scanned_chunks, 0,
                "稳定帧不得遍历 {chunks} 条 chunk"
            );
            assert_eq!(composed.stats.reused_segments, chunks, "全部实例段整段复用");
            assert_eq!(composed.stats.drawn_instances as usize, chunks);
            assert!(composed.payload.chunks().is_empty(), "稳定帧不产出实例块");
        }
    }

    #[test]
    fn a_scroll_frame_visits_no_chunk() {
        let mut fixture = Fixture::new(10_000);
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let full = fixture.frame(
            Plan::Full,
            true,
            &[(LogicalPoint::new(px(0.0), px(0.0)), viewport)],
        );
        let _ = fixture.compose(&full);
        let scroll = fixture.frame(
            Plan::Idle,
            false,
            &[(LogicalPoint::new(px(0.0), px(-8.0)), viewport)],
        );
        assert!(scroll.chunks.is_empty() && scroll.order.is_none());
        let composed = fixture.compose(&scroll);
        assert_eq!(composed.stats.encoded_chunks, 0);
        assert_eq!(
            composed.stats.scanned_chunks, 0,
            "滚动帧（无 chunk 变化）不得遍历 chunk 表：10k 条"
        );
        assert_eq!(composed.stats.reused_segments, 10_000);
    }

    #[test]
    fn a_text_free_frame_never_emits_a_glyph_arena_payload() {
        let mut fixture = Fixture::new(8);
        let full = fixture.frame(Plan::Full, true, &[]);
        let composed = fixture.compose(&full);
        assert_eq!(composed.stats.drawn_runs, 0, "无文本帧不得绘制字形 run");
        assert_eq!(composed.stats.drawn_quads, 0, "无文本帧不得绘制字形 quad");
        assert!(
            composed.payload.run_chunks().is_empty(),
            "无文本帧不得产出字形 run 块"
        );
        assert!(
            composed.payload.quad_chunks().is_empty(),
            "无文本帧不得产出字形 quad 块"
        );
        assert_eq!(
            composed.payload.uploaded_bytes(),
            8 * 128,
            "无文本帧的上传字节只含 128 B 实例"
        );

        assert!(fixture.scene.clear_chunk(fixture.chunk));
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        assert_eq!(delta.chunks.len(), 1, "只有脏 chunk 进入 delta");
        let composed = fixture.compose(&delta);
        assert_eq!(composed.stats.drawn_runs, 0);
        assert_eq!(composed.stats.drawn_quads, 0);
        assert!(composed.payload.run_chunks().is_empty());
        assert!(composed.payload.quad_chunks().is_empty());
        assert_eq!(
            composed.stats.written_bytes, 128,
            "增量帧的写入字节只含那 1 个 128 B 实例（不得计入字形环）"
        );
        let buffer = fixture.composer.buffer();
        assert_eq!(buffer.run_count(), 0, "无文本帧不得占用字形 run 环");
        assert_eq!(buffer.quad_count(), 0, "无文本帧不得占用字形 quad 环");
    }

    #[test]
    fn one_changed_chunk_scans_one_chunk_at_any_scale() {
        let mut scans = Vec::new();
        for chunks in [1_000usize, 10_000] {
            let mut fixture = Fixture::new(chunks);
            let full = fixture.frame(Plan::Full, true, &[]);
            let _ = fixture.compose(&full);
            assert!(fixture.scene.push(fixture.chunk, quad()));

            let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
            assert_eq!(delta.chunks.len(), 1, "只有脏 chunk 进入 delta");
            let composed = fixture.compose(&delta);
            assert_eq!(composed.stats.encoded_chunks, 1, "只重编码 1 条 chunk");
            assert_eq!(
                composed.stats.scanned_chunks, 1,
                "只允许访问 1 条 chunk（共 {chunks} 条）"
            );
            assert_eq!(
                composed.stats.reused_segments,
                chunks - 1,
                "其余 {} 条 chunk 的段整段复用",
                chunks - 1
            );
            assert_eq!(composed.stats.drawn_instances as usize, chunks + 1);
            scans.push(composed.stats.scanned_chunks);
        }
        assert_eq!(
            scans,
            vec![1, 1],
            "单 chunk 变更的扫描次数不得随 chunk 总数线性增长"
        );
    }

    #[test]
    fn the_first_frame_encodes_every_chunk() {
        let mut fixture = Fixture::new(4);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let composed = fixture.compose(&delta);
        assert_eq!(composed.stats.encoded_chunks, 4);
        assert_eq!(composed.stats.scanned_chunks, 4);
        assert_eq!(composed.stats.drawn_instances, 4);
        assert_eq!(composed.payload.instance_count(), 4);
        assert_eq!(
            composed.payload.chunks().len(),
            1,
            "首帧只有一块覆盖全环的变化区间"
        );
    }

    #[test]
    fn an_incremental_frame_only_encodes_the_changed_chunk() {
        let mut fixture = Fixture::new(4);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let _ = fixture.compose(&delta);
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        let composed = fixture.compose(&delta);
        assert_eq!(composed.stats.encoded_chunks, 1);
        assert_eq!(composed.stats.reused_segments, 3);
        assert_eq!(composed.payload.chunks().len(), 1);
    }

    #[test]
    fn a_scroll_frame_does_not_encode_anything() {
        let mut fixture = Fixture::new(4);
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let delta = fixture.frame(
            Plan::Full,
            true,
            &[(LogicalPoint::new(px(0.0), px(0.0)), viewport)],
        );
        let first = fixture.compose(&delta);
        assert_eq!(first.stats.encoded_chunks, 4);
        assert!(first.payload.scroll().is_empty() || first.payload.scroll()[0] == [0.0, 0.0]);
        assert_eq!(
            fixture.composer.encoder.fast_encodes(),
            0,
            "首帧走全量扫描，不计入增量快路径"
        );

        let delta = fixture.frame(
            Plan::Idle,
            false,
            &[(LogicalPoint::new(px(0.0), px(-20.0)), viewport)],
        );
        assert!(
            delta.chunks.is_empty() && delta.order.is_none(),
            "滚动 delta 不得带 chunk"
        );
        let scrolled = fixture.compose(&delta);
        assert_eq!(
            scrolled.stats.encoded_chunks, 0,
            "滚动帧不得重编码任何 chunk"
        );
        assert_eq!(
            fixture.composer.encoder.fast_encodes(),
            0,
            "滚动帧不得进入编码器（门禁为假时 encode 根本不该被调用）"
        );
        assert_eq!(scrolled.stats.reused_segments, 4);
        assert!(
            scrolled.payload.chunks().is_empty(),
            "滚动帧的载荷不得带实例块"
        );
        assert_eq!(
            scrolled.payload.scroll()[0],
            [0.0, 20.0],
            "偏移进载荷：绘制期平移量 = −位移（逻辑滚动 -20 ⇒ +20 物理像素）"
        );
        let Plan::Partial(rects) = scrolled.plan else {
            panic!("滚动帧的 damage 必须是 Partial，实际 {:?}", scrolled.plan);
        };
        assert_eq!(rects.as_slice(), &[viewport]);
    }

    fn slide(slot: u32, to: f32, start: std::time::Instant) -> crate::render::motion::ScrollSlide {
        crate::render::motion::ScrollSlide::new(1, slot, [0.0, 0.0], [0.0, to], [0.0, 0.0], start)
    }

    #[test]
    fn a_scroll_slide_drives_the_payload_offset_and_only_damages_the_viewport() {
        let mut fixture = Fixture::new(4);
        let sentinel = (
            LogicalPoint::new(px(0.0), px(0.0)),
            DeviceRect::new(dp(0), dp(0), dp(0), dp(0)),
        );
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let start = std::time::Instant::now();
        let first = fixture.frame(
            Plan::Full,
            true,
            &[sentinel, (LogicalPoint::new(px(0.0), px(0.0)), viewport)],
        );
        let composed = fixture.compose(&first);
        assert_eq!(composed.stats.encoded_chunks, 4);

        let mut delta = fixture.frame(
            Plan::Partial(DamageRects::new()),
            false,
            &[sentinel, (LogicalPoint::new(px(0.0), px(120.0)), viewport)],
        );
        delta.scroll_slides = Some(Arc::from(vec![slide(1, 120.0, start)]));
        let handoff = fixture.compose(&delta);
        let replay = handoff.payload.scroll()[1];
        assert!(
            replay[1] > -8.0,
            "交棒帧必须重放滑轨起点（不得直接把内容跳到 UI 目标偏移）：{replay:?}"
        );
        assert_eq!(
            handoff.stats.encoded_chunks, 0,
            "交棒帧只改偏移，不得重编码 chunk"
        );

        let slide_duration = slide(1, 120.0, start).duration;
        let first_frame = fixture
            .composer
            .motion_frame(start + slide_duration / 4)
            .expect("滑轨必须按 120 Hz 固定间隔轮询出帧（8.33 ms，与 vsync 解耦）");
        let first_offset = first_frame.payload.scroll()[1];
        assert!(
            first_offset[1] < 0.0 && first_offset[1] > -120.0,
            "合成器求值帧的载荷平移量 = −弹簧曲线值（中段既非起点也非终点）：{first_offset:?}"
        );
        assert!(
            first_frame.payload.chunks().is_empty(),
            "滑轨帧不得带实例块"
        );
        assert!(!first_frame.done);
        let Plan::Partial(rects) = first_frame.header.plan else {
            panic!(
                "滑轨帧的 damage 必须是 Partial，实际 {:?}",
                first_frame.header.plan
            );
        };
        assert_eq!(rects.as_slice(), &[viewport], "滑轨帧只 damage 滚动视口");

        let half = fixture
            .composer
            .motion_frame(start + slide_duration / 2)
            .expect("中段帧");
        assert!(
            half.payload.scroll()[1][1] < first_offset[1],
            "中段必须比四分之一处更接近目标（弹簧单调推进）"
        );
        let end = fixture
            .composer
            .motion_frame(start + slide_duration)
            .expect("终点帧");
        assert_eq!(
            end.payload.scroll()[1],
            [0.0, -120.0],
            "终点必须精确落在 UI 目标偏移"
        );
        assert!(end.done, "终点帧必须报告完成");

        fixture.composer.set_scroll_slides(Arc::from(Vec::new()));
        assert!(
            !fixture.composer.motion_active(),
            "清空滑轨之后合成器必须停下"
        );
        assert!(fixture.composer.motion_frame(start).is_none());
    }

    #[test]
    fn a_ui_frame_during_a_slide_keeps_the_compositor_offset() {
        use std::time::Duration;

        let mut fixture = Fixture::new(3);
        let sentinel = (
            LogicalPoint::new(px(0.0), px(0.0)),
            DeviceRect::new(dp(0), dp(0), dp(0), dp(0)),
        );
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let start = std::time::Instant::now();
        let first = fixture.frame(
            Plan::Full,
            true,
            &[sentinel, (LogicalPoint::new(px(0.0), px(0.0)), viewport)],
        );
        let _ = fixture.compose(&first);
        let mut delta = fixture.frame(
            Plan::Partial(DamageRects::new()),
            false,
            &[sentinel, (LogicalPoint::new(px(0.0), px(120.0)), viewport)],
        );
        delta.scroll_slides = Some(Arc::from(vec![slide(1, 120.0, start)]));
        let _ = fixture.compose(&delta);

        std::thread::sleep(Duration::from_millis(20));
        let mut ui = fixture.frame(
            Plan::Partial(DamageRects::new()),
            false,
            &[sentinel, (LogicalPoint::new(px(0.0), px(20.0)), viewport)],
        );
        ui.scroll_slides = None;
        let slide = slide(1, 120.0, start);
        let before_compose = std::time::Instant::now();
        let composed = fixture.compose(&ui);
        let after_compose = std::time::Instant::now();
        let shown = composed.payload.scroll()[1];
        let lowest = -slide.sample_at(after_compose)[1];
        let highest = -slide.sample_at(before_compose)[1];
        assert!(
            shown[1] >= lowest - 1e-3 && shown[1] <= highest + 1e-3,
            "UI 帧的陈旧偏移不得把画面拉回去：载荷必须落在合成器当前曲线值的采样窗口内（实际 {shown:?}，窗口 [{lowest}, {highest}]）"
        );
        assert!(
            shown[1] > -120.0,
            "UI 帧不得让画面直接落到目标偏移（那是收敛帧的事）：{shown:?}"
        );
        assert!(
            composed.plan != Plan::Idle,
            "重放的滑轨偏移必须自带视口 damage"
        );
    }

    #[test]
    fn scrolling_never_touches_instance_bytes() {
        let mut moving = Fixture::new(3);
        let viewport = DeviceRect::new(dp(0), dp(0), dp(64), dp(64));
        let delta = moving.frame(
            Plan::Full,
            true,
            &[(LogicalPoint::new(px(0.0), px(0.0)), viewport)],
        );
        let before = moving.compose(&delta).stats;
        let delta = moving.frame(Plan::Partial(DamageRects::new()), false, &[]);
        let baseline = moving.compose(&delta);
        assert_eq!(baseline.stats.encoded_chunks, 0);
        assert!(baseline.payload.chunks().is_empty());
        assert_eq!(before.drawn_instances, baseline.stats.drawn_instances);
        let delta = moving.frame(
            Plan::Idle,
            false,
            &[(LogicalPoint::new(px(0.0), px(-30.0)), viewport)],
        );
        let scrolled = moving.compose(&delta);
        assert!(scrolled.payload.chunks().is_empty());
        assert_eq!(scrolled.stats.encoded_chunks, 0);
    }

    #[test]
    fn a_scale_change_reencodes_every_chunk() {
        let mut fixture = Fixture::new(3);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let _ = fixture.compose(&delta);
        let mut delta = SceneDelta::empty(header(
            9,
            Plan::Full,
            DevicePixelRatio::new(2.0).expect("scale"),
        ));
        let full = fixture
            .builder
            .full_for(DevicePixelRatio::new(2.0).expect("scale"));
        assert!(full, "DPI 变化必须整帧重建");
        fixture
            .builder
            .collect(&mut fixture.scene, &fixture.store, &[], full, &mut delta);
        delta.full = true;
        let composed = fixture.compose(&delta);
        assert_eq!(composed.stats.encoded_chunks, 3);
    }

    #[test]
    fn unchanged_chunks_reuse_their_snapshot() {
        let mut fixture = Fixture::new(2);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let first = delta.chunks[0].primitives.clone();
        let _ = fixture.compose(&delta);
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        assert!(delta.chunks.is_empty(), "无变化帧不得带 chunk");
        assert!(Arc::strong_count(&first) >= 1);
    }

    #[test]
    fn moving_a_chunk_with_the_same_instance_count_rebuilds_the_op_bounds() {
        let mut fixture = Fixture::new(2);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let _ = fixture.compose(&delta);
        assert!(fixture.scene.clear_chunk(fixture.chunk));
        assert!(fixture.scene.push(
            fixture.chunk,
            Primitive::Quad(Quad {
                bounds: LogicalRect::new(px(400.0), px(0.0), px(4.0), px(4.0)),
                corner_radius: [px(0.0); 4],
                paint: QuadPaint::Solid {
                    fill: Color::WHITE,
                    border: None,
                },
            })
        ));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        let composed = fixture.compose(&delta);
        assert_eq!(
            composed.stats.encoded_chunks, 1,
            "实例数不变也要重编码实例字节"
        );
        let rightmost = composed
            .payload
            .ops()
            .iter()
            .filter_map(|op| match op {
                crate::paint::instance::FrameOp::Instances { bounds, .. } => Some(bounds.x1),
                crate::paint::instance::FrameOp::GlyphRun { bounds, .. } => Some(bounds.x1),
                crate::paint::instance::FrameOp::Geometry { .. } => None,
            })
            .max()
            .expect("至少有实例 op");
        assert!(
            rightmost >= 390,
            "op 包围盒必须包含移动后的位置（实际 x1={}）",
            rightmost.value()
        );
    }

    #[test]
    fn incremental_frames_take_the_encoder_fast_path() {
        let mut fixture = Fixture::new(4);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let _ = fixture.compose(&delta);
        assert_eq!(
            fixture.composer.encoder.fast_encodes(),
            0,
            "首帧必须走全量扫描（合成侧还没有任何段）"
        );

        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        let composed = fixture.compose(&delta);
        assert_eq!(
            fixture.composer.encoder.fast_encodes(),
            1,
            "增量帧必须走快路径（帧源给出了可信变化集）"
        );
        assert_eq!(composed.stats.encoded_chunks, 1);
        assert_eq!(composed.stats.reused_segments, 3);
    }

    #[test]
    fn one_dirty_chunk_never_reencodes_the_whole_scene() {
        const CHUNKS: usize = 10_000;
        let mut fixture = Fixture::new(CHUNKS);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let first = fixture.compose(&delta);
        assert_eq!(first.stats.encoded_chunks, CHUNKS, "首帧必须全量编码");

        assert!(fixture.scene.clear_chunk(fixture.chunk));
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        assert_eq!(delta.chunks.len(), 1, "只有脏 chunk 进入 delta");
        let composed = fixture.compose(&delta);
        assert_eq!(
            composed.stats.encoded_chunks, 1,
            "只有 1 条 chunk 变脏 ⇒ 只允许重编码 1 条（不是全量）"
        );
        assert_eq!(
            composed.stats.reused_segments,
            CHUNKS - 1,
            "其余 {} 条 chunk 的实例段必须整段复用",
            CHUNKS - 1
        );
        assert_eq!(
            composed.stats.written_bytes, 128,
            "只上传脏 chunk 的 1 个实例（128 B 实例布局）"
        );
        assert_eq!(composed.payload.chunks().len(), 1, "载荷只带 1 个实例块");
    }

    #[test]
    fn encoding_the_same_scene_from_a_delta_is_byte_identical() {
        use crate::paint::instance::InstanceEncoder;

        let mut fixture = Fixture::new(6);
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Full, true, &[]);
        let composed = fixture.compose(&delta);
        drop(composed);

        let mut direct = InstanceEncoder::new();
        direct
            .encode(
                &fixture.scene,
                DevicePixelRatio::ONE,
                ColorResolver,
                &fixture.store,
            )
            .expect("direct encode");
        let composed_buffer = fixture.composer.buffer();
        assert_eq!(
            direct.buffer().as_bytes(),
            composed_buffer.as_bytes(),
            "两条路径的实例字节必须逐字节一致"
        );
        assert_eq!(direct.buffer().ops(), composed_buffer.ops());
        assert_eq!(
            direct.buffer().instance_count(),
            composed_buffer.instance_count()
        );
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        let composed = fixture.compose(&delta);
        direct
            .encode(
                &fixture.scene,
                DevicePixelRatio::ONE,
                ColorResolver,
                &fixture.store,
            )
            .expect("direct encode");
        assert_eq!(
            direct.buffer().as_bytes(),
            fixture.composer.buffer().as_bytes()
        );
        assert_eq!(composed.stats.encoded_chunks, 1);
    }

    #[test]
    fn the_first_frame_after_a_rebuild_refills_the_mirror_byte_identically() {
        const CHUNKS: usize = 4;
        let mut fixture = Fixture::new(CHUNKS);
        let mut mirror = InstanceMirror::new(MAX_FRAMES_IN_FLIGHT);

        let first = fixture.frame_with_signals(Plan::Full);
        assert!(first.full, "首帧必须整帧发布");
        let composed = fixture.compose(&first);
        assert!(
            mirror.prepare(0, &composed.payload),
            "从未写过的槽必须整块写"
        );
        mirror.finish(0);
        assert_eq!(
            mirror.instances().bytes().len(),
            CHUNKS * 128,
            "镜像 = 整张实例环"
        );

        assert!(fixture.scene.clear_chunk(fixture.chunk));
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let incremental = fixture.frame_with_signals(Plan::Partial(DamageRects::new()));
        assert!(!incremental.full, "同一 DPI 的普通帧不得整帧发布");
        assert_eq!(incremental.chunks.len(), 1, "只有那条脏 chunk 进入 delta");
        let composed = fixture.compose(&incremental);
        assert_eq!(composed.payload.chunks().len(), 1, "增量帧只带变化的段");
        assert!(
            !mirror.prepare(0, &composed.payload),
            "增量帧不得整块重写镜像"
        );
        mirror.finish(0);
        let before = mirror.instances().bytes().to_vec();

        let mut rebuilt = InstanceMirror::new(MAX_FRAMES_IN_FLIGHT);
        assert!(
            rebuilt.instances().bytes().is_empty(),
            "重建后的镜像没有任何内容"
        );
        fixture.builder.force_full();
        assert!(fixture.builder.forced_full(), "信号必须先置位");

        let resync = fixture.frame_with_signals(Plan::Full);
        assert!(
            !fixture.builder.forced_full(),
            "信号必须被 `full_for` 取走（只强制一帧）"
        );
        assert!(resync.full, "重建后的第一帧必须整帧发布（delta.full）");
        assert_eq!(resync.chunks.len(), CHUNKS, "整帧必须带全部 chunk 内容");
        let composed = fixture.compose(&resync);
        assert_eq!(composed.payload.chunks().len(), 1, "全量载荷只有一块");
        let whole = 0..CHUNKS as u32;
        assert_eq!(
            composed.payload.chunks()[0].range(),
            whole,
            "整块必须覆盖 [0, instance_count)"
        );
        assert_eq!(
            (whole.end - whole.start) as usize * 128,
            CHUNKS * 128,
            "整块的字节数 = 实例数 × 128（块区间 × 固定实例布局）"
        );
        assert!(
            rebuilt.prepare(0, &composed.payload),
            "重建后的槽必须整块写"
        );
        rebuilt.finish(0);
        assert_eq!(
            rebuilt.instances().bytes(),
            before.as_slice(),
            "恢复后的镜像内容必须与重建前逐字节一致"
        );

        assert!(fixture.scene.clear_chunk(fixture.chunk));
        assert!(fixture.scene.push(fixture.chunk, quad()));
        let incremental = fixture.frame_with_signals(Plan::Partial(DamageRects::new()));
        assert!(!incremental.full, "没有消费端重置信号 ⇒ 不得整帧发布");
        let composed = fixture.compose(&incremental);
        assert_eq!(
            composed.payload.chunks().len(),
            1,
            "增量载荷只带 1 段（覆盖不了整张环）"
        );
        let covered = composed.payload.chunks()[0].range();
        assert!(
            covered.end - covered.start < CHUNKS as u32,
            "增量块不得覆盖整张实例环（实际 {covered:?}）"
        );
        let mut rebuilt_without_signal = InstanceMirror::new(MAX_FRAMES_IN_FLIGHT);
        assert!(
            rebuilt_without_signal.prepare(0, &composed.payload),
            "空镜像总是整块写它自己的缓冲（与载荷是否全量无关）"
        );
        rebuilt_without_signal.finish(0);
        assert_ne!(
            rebuilt_without_signal.instances().bytes(),
            before.as_slice(),
            "增量载荷喂给重建后的空镜像 ⇒ 内容与重建前不一致（所以 full 信号不可省）"
        );
    }

    #[test]
    fn releasing_a_chunk_rebuilds_the_ops_without_the_freed_range() {
        let mut fixture = Fixture::new(3);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let first = fixture.compose(&delta);
        assert_eq!(first.stats.drawn_instances, 3);

        let removed = fixture.scene.order()[1];
        let remaining: Vec<_> = fixture
            .scene
            .order()
            .iter()
            .copied()
            .filter(|chunk| *chunk != removed)
            .collect();
        fixture.scene.release_chunk(removed);
        fixture.scene.set_order(&remaining);
        let mut delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        fixture.builder.note_removed(removed, &mut delta);
        let composed = fixture.compose(&delta);

        assert_eq!(
            composed.stats.drawn_instances, 2,
            "被释放 chunk 的实例必须从 ops 里消失"
        );
        assert_eq!(
            fixture.composer.encoder.fast_encodes(),
            0,
            "释放 chunk 必须走全量 ops 重建，而不是增量快路径"
        );
        let ops: Vec<[u32; 2]> = fixture
            .composer
            .buffer()
            .ops()
            .iter()
            .map(|op| match *op {
                crate::paint::instance::FrameOp::Instances { start, len, .. } => [start, len],
                crate::paint::instance::FrameOp::Geometry { .. } => panic!("没有几何 op"),
                crate::paint::instance::FrameOp::GlyphRun { .. } => panic!("没有几何 op"),
            })
            .collect();
        let total: u32 = ops.iter().map(|entry| entry[1]).sum();
        assert_eq!(total, 2, "ops 只能覆盖存活 chunk 的实例区间：{ops:?}");
    }

    #[test]
    fn a_removal_note_with_a_stale_generation_keeps_the_live_chunk() {
        let mut fixture = Fixture::new(1);
        let delta = fixture.frame(Plan::Full, true, &[]);
        let _ = fixture.compose(&delta);
        let live = fixture.scene.order()[0];
        assert_eq!(fixture.composer.chunks.len(), 1);

        let stale = crate::paint::scene::ChunkId::for_test(live.slot(), live.generation() + 1);
        let mut delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        fixture.builder.note_removed(stale, &mut delta);
        let _ = fixture.compose(&delta);
        assert_eq!(
            fixture.composer.chunks.len(),
            1,
            "generation 不匹配的移除通知不得把存活 chunk 从 ChunkStore 摘掉"
        );

        let added = fixture.scene.new_chunk();
        assert!(fixture.scene.push(added, quad()));
        let order: Vec<_> = fixture
            .scene
            .order()
            .iter()
            .copied()
            .chain([added])
            .collect();
        fixture.scene.set_order(&order);
        let delta = fixture.frame(Plan::Partial(DamageRects::new()), false, &[]);
        assert!(delta.order.is_some(), "新增 chunk 必须重发绘制序");
        let composed = fixture.compose(&delta);
        assert_eq!(
            composed.stats.encoded_chunks, 1,
            "order 变化必须全量扫描：只有新增 chunk 需要重编码"
        );
        assert_eq!(
            composed.stats.reused_segments, 1,
            "存活 chunk 的实例段必须被复用"
        );
        let total: u32 = fixture
            .composer
            .buffer()
            .ops()
            .iter()
            .map(|op| match *op {
                crate::paint::instance::FrameOp::Instances { len, .. } => len,
                crate::paint::instance::FrameOp::Geometry { .. } => panic!("没有几何 op"),
                crate::paint::instance::FrameOp::GlyphRun { .. } => panic!("没有几何 op"),
            })
            .sum();
        assert_eq!(
            total, 2,
            "存活 chunk 与新增 chunk 的实例区间都必须出现在 ops 中（静默丢段会只剩 1）"
        );
    }

    #[test]
    fn reordering_chunks_without_removal_rebuilds_the_ops() {
        let mut scene = ChunkStore::empty();
        let mut order = Vec::with_capacity(3);
        for index in 0..3u32 {
            let chunk = scene.new_chunk();
            assert!(scene.push(
                chunk,
                Primitive::Quad(Quad {
                    bounds: LogicalRect::new(px(index as f32 * 10.0), px(0.0), px(4.0), px(4.0)),
                    corner_radius: [px(0.0); 4],
                    paint: QuadPaint::Solid {
                        fill: Color::WHITE,
                        border: None,
                    },
                })
            ));
            order.push(chunk);
        }
        scene.set_order(&order);
        let store = crate::paint::geometry_store::GeometryStore::new();
        let mut builder = DeltaBuilder::new();
        let mut composer = WindowComposer::new();
        let mut delta = SceneDelta::empty(header(1, Plan::Full, DevicePixelRatio::ONE));
        builder.collect(&mut scene, &store, &[], true, &mut delta);
        let _ = composer.compose(&delta, ColorResolver).expect("首帧");

        scene.set_order(&[order[2], order[0], order[1]]);
        let mut delta = SceneDelta::empty(header(
            2,
            Plan::Partial(DamageRects::new()),
            DevicePixelRatio::ONE,
        ));
        builder.collect(&mut scene, &store, &[], false, &mut delta);
        assert!(delta.order.is_some(), "仅顺序变化必须发布新的绘制序");
        assert!(delta.chunks.is_empty(), "仅顺序变化不得带 chunk 内容");
        assert!(delta.removed.is_empty(), "仅顺序变化不得带移除通知");
        let composed = composer.compose(&delta, ColorResolver).expect("重排帧");
        assert_eq!(
            composer.encoder.fast_encodes(),
            0,
            "仅顺序变化必须走全量 ops 重建，而不是增量快路径"
        );
        assert_eq!(composed.stats.drawn_instances, 3);
        assert_eq!(
            composed.stats.reused_segments, 3,
            "仅顺序变化只重排 ops：三条 chunk 的实例段都应复用"
        );
        let orders: Vec<(i32, i32)> = composer
            .buffer()
            .ops()
            .iter()
            .map(|op| match *op {
                crate::paint::instance::FrameOp::Instances { bounds, .. } => {
                    (bounds.x0.value(), bounds.x1.value())
                }
                crate::paint::instance::FrameOp::Geometry { .. } => panic!("没有几何 op"),
                crate::paint::instance::FrameOp::GlyphRun { .. } => panic!("没有几何 op"),
            })
            .collect();
        assert_eq!(
            orders,
            vec![(18, 26), (-2, 16)],
            "ops 必须按新的绘制序分组：chunk2 独占一组，chunk0+chunk1 连续成第二组（旧序只会是一组）：{orders:?}"
        );
    }

    #[test]
    fn a_shrinking_relayout_survives_two_full_frames_being_coalesced() {
        const CHUNKS: usize = 4;
        let mut fixture = Fixture::new(CHUNKS);
        let first = fixture.frame(Plan::Full, true, &[]);
        assert!(first.full);
        let older = fixture.compose(&first).payload;
        assert_eq!(older.instance_count(), CHUNKS as u32);

        assert!(fixture.scene.clear_chunk(fixture.chunk));
        let shrunk = fixture.frame(Plan::Full, true, &[]);
        assert!(shrunk.full, "重排后的帧必须整帧发布");
        let newer = fixture.compose(&shrunk).payload;
        assert_eq!(
            newer.instance_count(),
            CHUNKS as u32 - 1,
            "清空一条 chunk ⇒ 实例环缩小"
        );

        let mut slot = LatestFrame::new();
        slot.publish(FrameRequest::from_header(
            header(1, Plan::Full, DevicePixelRatio::ONE),
            older,
        ));
        slot.publish(FrameRequest::from_header(
            header(2, Plan::Full, DevicePixelRatio::ONE),
            newer,
        ));
        let merged = slot.take().expect("latest frame").payload;
        let mut mirror = InstanceMirror::new(MAX_FRAMES_IN_FLIGHT);
        assert!(mirror.prepare(0, &merged), "合并后的载荷必须能写进实例环");
        assert_eq!(
            mirror.instances().bytes().len(),
            (CHUNKS - 1) * 128,
            "镜像只覆盖新的实例环"
        );
    }

    fn layer_op(fixture: &Fixture) -> crate::render::layer::LayerOp {
        use crate::render::{
            chain::{ClipId, EffectId, TransformId},
            layer::{LayerContent, LayerOp, LayerTarget},
        };
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0));
        let mut content = smallvec::SmallVec::new();
        content.push(LayerContent {
            chunk: fixture.chunk,
            translate: [0.0, 0.0],
            clips: smallvec::SmallVec::new(),
        });
        LayerOp {
            scroll: 0,
            effect: EffectId::new(3, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: TransformId::NONE,
            pivot: [0.0, 0.0],
            clip: ClipId::NONE,
            target: LayerTarget::bucket(bounds, DevicePixelRatio::ONE),
            composite: 0.5,
            alpha_animated: false,
            transform_animated: false,
            depth: 0,
            nested: 0,
            parent: 0,
            bounds,
            content_epoch: 0,
            structure_epoch: 0,
            cache: false,
            content,
        }
    }

    #[test]
    fn a_patched_layer_alpha_snapshot_is_reused_until_the_factor_changes() {
        use crate::render::motion::MotionEvaluation;

        let mut fixture = Fixture::new(1);
        let mut op = layer_op(&fixture);
        op.alpha_animated = true;
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let _ = fixture.compose(&delta);
        let composer = &mut fixture.composer;
        let mut evaluation = MotionEvaluation::default();
        assert!(
            composer.motion_layers(&evaluation).is_none(),
            "没有层 α 动画不得发布层图（基准层图由 delta 负责）"
        );
        evaluation.layer_alpha.push((4, 0.5));
        let first = composer
            .motion_layers(&evaluation)
            .expect("动画帧必须发布打补丁的层图");
        assert_eq!(first[0].composite, 0.25, "0.5 × 0.5");
        let again = composer.motion_layers(&evaluation).expect("同一倍率");
        assert!(
            Arc::ptr_eq(&first, &again),
            "倍率没变必须复用同一份快照（不得每帧克隆整份层图）"
        );
        evaluation.layer_alpha[0] = (4, 0.75);
        let changed = composer.motion_layers(&evaluation).expect("倍率变化");
        assert_eq!(changed[0].composite, 0.375);
        assert!(!Arc::ptr_eq(&first, &changed));
        evaluation.layer_alpha.clear();
        let restored = composer.motion_layers(&evaluation).expect("收敛帧");
        assert_eq!(restored[0].composite, 0.5, "收敛帧回到未打补丁的基准层图");
        assert!(
            composer.motion_layers(&evaluation).is_none(),
            "收敛只发布一次"
        );
    }

    #[test]
    fn a_new_layer_graph_invalidates_the_patched_alpha_snapshot() {
        use crate::render::motion::MotionEvaluation;

        let mut fixture = Fixture::new(1);
        let mut op = layer_op(&fixture);
        op.alpha_animated = true;
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op.clone()]));
        let _ = fixture.compose(&delta);
        let mut evaluation = MotionEvaluation::default();
        evaluation.layer_alpha.push((4, 0.5));
        let first = fixture
            .composer
            .motion_layers(&evaluation)
            .expect("动画帧必须发布打补丁的层图");
        assert_eq!(first[0].composite, 0.25);
        op.composite = 0.8;
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let composed = fixture.compose(&delta);
        assert_eq!(
            composed.payload.layers().map(|layers| layers[0].composite),
            Some(0.8),
            "新层图必须原样进入载荷（不得带着上一帧的 α 补丁）"
        );
        let rebuilt = fixture
            .composer
            .motion_layers(&evaluation)
            .expect("新层图必须重新打补丁");
        assert_eq!(rebuilt[0].composite, 0.4, "0.8 × 0.5");
        assert!(!Arc::ptr_eq(&first, &rebuilt));
    }

    #[test]
    fn the_compositor_consumes_and_audits_the_layer_graph() {
        let mut fixture = Fixture::new(1);
        let op = layer_op(&fixture);
        let target = op.target;
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let composed = fixture.compose(&delta);
        assert_eq!(fixture.composer.layers().len(), 1);
        assert_eq!(composed.stats.layers, 1);
        assert_eq!(composed.stats.layer_content_chunks, 1);
        assert_eq!(
            composed.stats.layer_op_count, 1,
            "内容 chunk 的 1 个 op + 0 个子层"
        );
        assert_eq!(composed.stats.layer_missing_chunks, 0);
        assert_eq!(composed.stats.layer_alpha_out_of_range, 0);
        assert_eq!(composed.stats.layer_empty_targets, 0);
        assert_eq!(composed.stats.layer_target_bytes, target.physical_bytes());
        assert_eq!(
            composed
                .payload
                .layers()
                .map(|layers| layers.as_ref().len()),
            Some(1),
            "帧载荷必须携带层图（target 池与离屏 pass 的唯一输入）"
        );

        let next = fixture.frame(Plan::Idle, false, &[]);
        assert!(next.layers.is_none(), "层图没变 ⇒ delta 不重发");
        let composed = fixture.compose(&next);
        assert_eq!(
            fixture.composer.layers().len(),
            1,
            "没有新层图的帧必须沿用上一份"
        );
        assert_eq!(composed.stats.layers, 1);
    }

    #[test]
    fn a_layer_graph_referencing_a_released_chunk_is_reported_not_panicked() {
        let mut fixture = Fixture::new(1);
        let mut op = layer_op(&fixture);
        op.content[0].chunk = crate::paint::scene::ChunkId::for_test(7, 2);
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let composed = fixture.compose(&delta);
        assert_eq!(composed.stats.layer_missing_chunks, 1);
    }

    #[test]
    fn a_layer_transform_track_composes_a_cpu_motion_frame() {
        use crate::render::{
            chain::TransformId,
            motion::{MotionBinding, MotionTrack, MotionValue},
        };

        let mut fixture = Fixture::new(1);
        let mut op = layer_op(&fixture);
        op.transform = TransformId::new(0, 1);
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let _ = fixture.compose(&delta);
        let slot = crate::render::chain::translate_slot(0).expect("slot");
        let start = std::time::Instant::now();
        fixture
            .composer
            .set_motion(Arc::new(crate::render::motion::MotionTable::new(vec![
                MotionTrack {
                    binding: MotionBinding::LayerTranslate { slot },
                    value: MotionValue::DevicePair {
                        from: [0.0, 0.0],
                        to: [16.0, 0.0],
                    },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: std::time::Duration::from_millis(100),
                        easing: crate::interaction::Easing::Linear,
                    },
                },
            ])));
        let frame = fixture
            .composer
            .motion_frame(start + std::time::Duration::from_millis(50))
            .expect("层变换轨道必须出 CPU 动画面");
        assert_eq!(
            fixture.composer.take_cpu_evaluations(),
            1,
            "CPU 动画面必须求值一次"
        );
        assert!(
            !frame.payload.bounds_reliable(),
            "平移/缩放轨道必须标记 bounds 不可靠"
        );
        assert!(
            matches!(frame.header.plan, Plan::Full),
            "有可见轨道求值时动画面必须是整帧"
        );
        fixture
            .composer
            .set_motion(Arc::new(crate::render::motion::MotionTable::default()));
        assert!(
            fixture
                .composer
                .motion_frame(start + std::time::Duration::from_millis(200))
                .is_none(),
            "空表不再产动画面"
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod expand_equivalence {
    use std::{sync::Arc, time::Instant};

    use super::{WindowComposer, expand};
    use crate::{
        interaction::ScrollConfig,
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, Transform, px},
        node::builder::NodeBuilder,
        paint::{
            canvas::Canvas,
            color::{Color, ColorResolver},
            geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
            instance::GeometryDrawGpu,
            primitive::GeometryDraw,
            scene::Scene,
            style::{Clip, PaintSpec, Style, StylePatch},
            style_builder::StyleBuilder,
        },
        popup::{Anchor, PlacementSpec, PopupAnimation, PopupSpec},
        render::{
            chain::{PaletteDelta, PaletteUpdate},
            compositor::Plan,
            delta::{ChunkDelta, FrameHeader, SceneDelta},
            frame::{ExpandedFrame, FramePayload},
        },
        test_support::app::TestApp,
    };

    fn white() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        }
    }

    fn tile(rect: LogicalRect, color: Color) -> NodeBuilder {
        NodeBuilder::boxed().layout_override(rect).paint(PaintSpec {
            background: color,
            ..PaintSpec::default()
        })
    }

    fn clipped_style(bounds: LogicalRect) -> Style {
        let mut style = StyleBuilder::new()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .size(bounds.size.width, bounds.size.height)
            .build();
        style.clip = Clip::Bounds;
        style
    }

    pub(super) fn reference_header(scene: &Scene, plan: Plan) -> FrameHeader {
        let meta = scene.meta();
        FrameHeader {
            index: meta.index,
            plan,
            surface: meta.surface,
            scale: meta.scale,
            #[cfg(target_os = "linux")]
            surface_local: LogicalSize::new(
                px(meta.surface.0 as f32 / meta.scale.factor()),
                px(meta.surface.1 as f32 / meta.scale.factor()),
            ),
            #[cfg(target_os = "linux")]
            buffer_scale: 1,
            published_at: meta.published_at,
        }
    }

    pub(super) fn reference_delta(scene: &Scene) -> SceneDelta {
        let mut delta = SceneDelta::empty(reference_header(scene, super::scene_base_plan(scene)));
        delta.full = true;
        delta.order = Some(Arc::from(scene.order()));
        delta.chunks = scene
            .order()
            .iter()
            .filter_map(|id| {
                let chunk = scene.chunk(*id)?;
                Some(ChunkDelta {
                    chunk: *id,
                    version: 0,
                    scroll: chunk.scroll,
                    translate: chunk.translate,
                    chain: chunk.chain,
                    effect: chunk.effect,
                    geometry_chunk: chunk.geometry_chunk,
                    primitives: Arc::clone(&chunk.payload),
                })
            })
            .collect();
        delta.scroll = super::scene_scroll_deltas(scene);
        delta.palette = Some(PaletteUpdate {
            values: Arc::clone(scene.palette()),
            delta: PaletteDelta::snapshot(scene.palette().epoch(), scene.palette()),
        });
        delta.layers = Some(Arc::from(scene.layers()));
        delta.motion = scene.motion().cloned();
        if !scene.scroll_slides().is_empty() {
            delta.scroll_slides = Some(Arc::from(scene.scroll_slides()));
        }
        if !scene.thumbs().is_empty() {
            delta.scroll_thumbs = Some(Arc::from(scene.thumbs()));
        }
        delta.geometries = scene.geometries().entries().collect();
        delta.image_layers = scene.image_layers();
        delta
    }

    fn compose_reference(scene: &Scene) -> crate::render::compose::ComposedFrame {
        let delta = reference_delta(scene);
        let mut composer = WindowComposer::new();
        composer
            .compose(&delta, ColorResolver)
            .expect("参考 composer 必须成功")
    }

    pub(super) fn clip_bytes(entries: &[crate::paint::instance::GpuClipEntry]) -> &[u8] {
        bytemuck::cast_slice(entries)
    }

    pub(super) fn geometry_draws_equal(
        reference: &[GeometryDrawGpu],
        expanded: &[GeometryDrawGpu],
    ) {
        assert_eq!(reference.len(), expanded.len(), "geometry draw 数量");
        for (reference, expanded) in reference.iter().zip(expanded) {
            assert_eq!(reference.id, expanded.id);
            assert_eq!(reference.range, expanded.range);
            assert_eq!(reference.transform, expanded.transform);
            assert_eq!(reference.color, expanded.color);
            assert!(
                Arc::ptr_eq(&reference.snapshot, &expanded.snapshot),
                "geometry snapshot 必须复用同一 Arc"
            );
        }
    }

    fn assert_payloads_equal(reference: &FramePayload, expanded: &FramePayload) {
        assert_eq!(
            reference.instance_count(),
            expanded.instance_count(),
            "instance_count"
        );
        assert_eq!(reference.run_count(), expanded.run_count(), "run_count");
        assert_eq!(reference.quad_count(), expanded.quad_count(), "quad_count");
        assert_eq!(
            reference.drawn_instances(),
            expanded.drawn_instances(),
            "drawn_instances"
        );
        assert_eq!(reference.drawn_runs(), expanded.drawn_runs(), "drawn_runs");
        assert_eq!(
            reference.drawn_quads(),
            expanded.drawn_quads(),
            "drawn_quads"
        );
        assert_eq!(
            reference.instance_bytes(),
            expanded.instance_bytes(),
            "实例字节必须逐字节一致"
        );
        assert_eq!(
            reference.run_bytes(),
            expanded.run_bytes(),
            "glyph run 字节必须逐字节一致"
        );
        assert_eq!(
            reference.quad_bytes(),
            expanded.quad_bytes(),
            "glyph quad 字节必须逐字节一致"
        );
        assert_eq!(reference.ops(), expanded.ops(), "ops 顺序流");
        assert_eq!(
            clip_bytes(reference.clips()),
            clip_bytes(expanded.clips()),
            "clip 表（含父链/rect/圆角）"
        );
        geometry_draws_equal(reference.geometry(), expanded.geometry());
        assert_eq!(reference.scroll(), expanded.scroll(), "scroll 偏移 payload");
        assert_eq!(
            reference.scroll_clip(),
            expanded.scroll_clip(),
            "scroll 裁剪 payload"
        );
        let (Some(reference_palette), Some(expanded_palette)) =
            (reference.palette(), expanded.palette())
        else {
            panic!("full 帧必须携带 palette");
        };
        assert!(
            Arc::ptr_eq(reference_palette, expanded_palette),
            "palette 必须复用 Scene 的同一 Arc"
        );
        assert_eq!(
            reference.layers().map(|layers| layers.as_ref()),
            expanded.layers().map(|layers| layers.as_ref()),
            "layer 表"
        );
        assert_eq!(
            reference.bounds_reliable(),
            expanded.bounds_reliable(),
            "bounds_reliable"
        );
    }

    fn clipped_chunks_with_bake(scene: &Scene) -> usize {
        scene
            .order()
            .iter()
            .filter_map(|id| scene.chunk(*id))
            .filter(|chunk| {
                scene
                    .palette()
                    .chain(chunk.chain)
                    .is_some_and(|chain| !chain.clip.is_none())
                    && chunk.bake != LogicalPoint::ZERO
            })
            .count()
    }

    fn assert_reference_is_valid(scene: &Scene) {
        assert!(
            !scene.order().is_empty(),
            "等价性场景必须至少产生一条 chunk"
        );
        assert_eq!(
            clipped_chunks_with_bake(scene),
            0,
            "带 clip 的 chunk 必须 bake=0：旧 composer 的 delta 无 bake（B5），\
             bake 场景由 expand_keeps_bake_in_the_clip_chain 单独锁定"
        );
    }

    fn assert_expand_matches_reference(app: &TestApp) {
        let window = app
            .app()
            .window(app.window_id())
            .expect("TestApp 的窗口必须存在");
        let scene = window.pending_scene().expect("paint 帧必须构建 Scene");
        assert_reference_is_valid(scene);
        assert!(
            scene.motion().is_none_or(|motion| motion.is_empty())
                && scene.scroll_slides().is_empty(),
            "等价性参考假设动画静止：motion/slide 求值 patch 属 M1-06b（B6b-2 之后），\
             本批 expand 只把 motion/slides 原样携带给渲染线程"
        );
        let expanded = expand(scene, Instant::now()).expect("expand");
        let reference = compose_reference(scene);
        assert_eq!(expanded.plan, reference.plan, "plan");
        assert_eq!(
            expanded.content_epoch,
            scene.content_epoch(),
            "content_epoch"
        );
        assert!(
            expanded.evaluated_at <= Instant::now(),
            "evaluated_at 必须是本次展开的采样时刻"
        );
        assert_eq!(
            expanded.stats.encoded_chunks,
            scene.order().len(),
            "无状态展开必须全量重编码所有 chunk"
        );
        assert_eq!(
            expanded.stats.instance_count,
            expanded.payload.instance_count()
        );
        assert_eq!(
            expanded.stats.drawn_instances,
            expanded.payload.drawn_instances()
        );
        assert_eq!(expanded.stats.drawn_runs, expanded.payload.drawn_runs());
        assert_eq!(expanded.stats.drawn_quads, expanded.payload.drawn_quads());
        assert_eq!(expanded.stats.clip_entries, expanded.payload.clips().len());
        assert_eq!(expanded.stats.ops, expanded.payload.ops().len());
        assert_eq!(expanded.stats.scroll_slots, scene.scroll().len());
        assert_eq!(
            expanded.scroll_slides.as_ref(),
            scene.scroll_slides(),
            "scroll_slides 必须原样携带"
        );
        assert_eq!(
            expanded.motion.is_some(),
            scene.motion().is_some(),
            "motion 必须原样携带"
        );
        assert_payloads_equal(&reference.payload, &expanded.payload);
    }

    #[test]
    fn expanded_frame_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ExpandedFrame>();
        assert_send_sync::<std::sync::Arc<ExpandedFrame>>();
    }

    #[test]
    fn expand_matches_the_inline_composer_for_static_cjk_and_dpr_variants() {
        for factor in [1.0f32, 1.25, 2.0] {
            let dpr = DevicePixelRatio::new(factor).expect("合法 DPR");
            let mut app = TestApp::with_scale(dpr);
            let window = app.window_id();
            let root = app.app().window(window).expect("窗口").tree().root();
            {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                for index in 0..4u32 {
                    tile(
                        LogicalRect::new(px(index as f32 * 40.0), px(10.0), px(36.0), px(24.0)),
                        Color::WHITE,
                    )
                    .build(tree, root)
                    .expect("静态 tile");
                }
                NodeBuilder::text(
                    smol_str::SmolStr::new_static("中文测试 ABC"),
                    crate::text::TextStylePatch::new(px(14.0)),
                )
                .layout_override(LogicalRect::new(px(0.0), px(60.0), px(240.0), px(24.0)))
                .build(tree, root)
                .expect("CJK 文本");
            }
            app.drain().expect("首帧");
            assert_expand_matches_reference(&app);

            {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                let target = tree.child_at(root, 0).expect("第一个 tile");
                tree.set_style_patch_for_test(
                    target,
                    StylePatch {
                        background: Some(Color::from_rgba8([200, 10, 10, 255])),
                        ..StylePatch::default()
                    },
                );
                tree.mark_paint(target);
            }
            app.drain().expect("增量帧");
            assert_expand_matches_reference(&app);
        }
    }

    #[test]
    fn expand_matches_the_inline_composer_across_a_thirty_frame_sequence() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let color = app.app_mut().signal(Color::WHITE);
        let text = app.app_mut().signal(0u32);
        let (target, container) = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let mut target = root;
            for index in 0..6u32 {
                let node = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px(index as f32 * 40.0),
                        px(8.0),
                        px(36.0),
                        px(24.0),
                    ))
                    .paint(white())
                    .bind_style(move |cx| StylePatch {
                        background: Some(*cx.read(&color)),
                        ..StylePatch::default()
                    })
                    .build(tree, root)
                    .expect("信号 tile");
                if index == 0 {
                    target = node;
                }
            }
            NodeBuilder::text(
                smol_str::SmolStr::new_static("v0"),
                crate::text::TextStylePatch::new(px(13.0)),
            )
            .layout_override(LogicalRect::new(px(0.0), px(40.0), px(160.0), px(20.0)))
            .bind_text(move |cx| smol_str::SmolStr::new(format!("v{}", *cx.read(&text))))
            .build(tree, root)
            .expect("信号文本");
            let mut style = StyleBuilder::new()
                .absolute()
                .left(px(0.0))
                .top(px(80.0))
                .size(px(240.0), px(100.0))
                .build();
            style.clip = Clip::Bounds;
            let container = NodeBuilder::boxed()
                .style(style)
                .paint(white())
                .build(tree, root)
                .expect("滚动容器");
            for row in 0..8u32 {
                tile(
                    LogicalRect::new(px(0.0), px(row as f32 * 18.0), px(220.0), px(16.0)),
                    Color::WHITE,
                )
                .build(tree, container)
                .expect("滚动行");
            }
            (target, container)
        };
        let scroll = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("滚动");
        app.app_mut()
            .set_scroll_content(&scroll, LogicalSize::new(px(220.0), px(200.0)))
            .expect("滚动内容");
        app.drain().expect("首帧");
        assert_expand_matches_reference(&app);

        for step in 0..30u32 {
            match step % 6 {
                0 => {
                    app.app_mut().write(
                        &color,
                        Color::from_rgba8([0x20 + step as u8, 0x40, 0x80, 0xFF]),
                    );
                }
                1 => {
                    app.app_mut().write(&text, step);
                }
                2 => {
                    app.app_mut()
                        .scroll_to(
                            &scroll,
                            LogicalPoint::new(px(0.0), px((step as f32 * 13.0) % 120.0)),
                        )
                        .expect("滚动");
                }
                3 => {
                    app.app_mut()
                        .request_node_repaint(window, target)
                        .expect("节点级重绘");
                }
                4 => {
                    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                    tree.set_style_patch_for_test(
                        target,
                        StylePatch {
                            opacity: Some(0.35 + (step as f32) * 0.01),
                            ..StylePatch::default()
                        },
                    );
                    tree.mark_paint(target);
                }
                _ => {}
            }
            app.drain().expect("增量帧");
            if app.frame_record().rendered {
                assert_expand_matches_reference(&app);
            }
        }
    }

    #[test]
    fn expand_matches_the_inline_composer_for_nested_clips_and_canvas_geometry() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let geometry_id = {
            let vertices = [0.0f32, 0.0, 0.0, 60.0, 0.0, 0.0, 0.0, 40.0, 0.0]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<u8>>();
            app.app_mut()
                .geometry_mut()
                .insert(GeometryDesc {
                    vertex_bytes: bytes::Bytes::from(vertices),
                    index_bytes: bytes::Bytes::from(vec![0u8, 0, 1, 0, 2, 0]),
                    vertex_stride: 12,
                    index_type: IndexType::U16,
                    topology: Topology::TriangleList,
                    bounds: LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0)),
                    pipeline: GeometryPipeline::Ui,
                })
                .expect("注册 geometry")
        };
        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let outer = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(320.0),
                    px(220.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("外层裁剪");
            let inner = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(24.0),
                    px(24.0),
                    px(220.0),
                    px(140.0),
                )))
                .paint(white())
                .build(tree, outer)
                .expect("内层裁剪");
            for index in 0..4u32 {
                tile(
                    LogicalRect::new(px(8.0), px(index as f32 * 30.0), px(180.0), px(24.0)),
                    Color::WHITE,
                )
                .build(tree, inner)
                .expect("裁剪内容");
            }
            let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0)));
            canvas.push_geometry(GeometryDraw::full(
                geometry_id,
                Transform::IDENTITY,
                Color::WHITE,
            ));
            NodeBuilder::canvas(canvas)
                .layout_override(LogicalRect::new(px(120.0), px(150.0), px(60.0), px(40.0)))
                .build(tree, inner)
                .expect("geometry 画布");
        }
        app.drain().expect("首帧");
        assert_expand_matches_reference(&app);

        {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let outer = tree.child_at(root, 0).expect("外层裁剪");
            let inner = tree.child_at(outer, 0).expect("内层裁剪");
            tree.set_style_patch_for_test(
                inner,
                StylePatch {
                    background: Some(Color::from_rgba8([30, 120, 220, 255])),
                    ..StylePatch::default()
                },
            );
            tree.mark_paint(inner);
        }
        app.drain().expect("增量帧");
        assert_expand_matches_reference(&app);
    }

    #[test]
    fn expand_matches_the_inline_composer_for_a_popup() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let anchor = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tile(
                LogicalRect::new(px(420.0), px(24.0), px(80.0), px(24.0)),
                Color::WHITE,
            )
            .build(tree, root)
            .expect("popup 锚点")
        };
        let mut spec = PopupSpec::new(Anchor::Node { node: anchor }, PlacementSpec::default());
        spec.animation = PopupAnimation::None;
        app.app_mut()
            .open_popup(
                window,
                spec,
                |app, window, content| {
                    let tree = app.window_mut(window).expect("窗口").tree_mut();
                    tile(
                        LogicalRect::new(px(4.0), px(6.0), px(160.0), px(70.0)),
                        Color::WHITE,
                    )
                    .build(tree, content)?;
                    NodeBuilder::text(
                        smol_str::SmolStr::new_static("popup"),
                        crate::text::TextStylePatch::new(px(12.0)),
                    )
                    .layout_override(LogicalRect::new(px(8.0), px(40.0), px(120.0), px(20.0)))
                    .build(tree, content)?;
                    Ok(())
                },
                None,
            )
            .expect("打开 popup");
        for _ in 0..3 {
            app.drain().expect("popup 帧");
            if app.frame_record().rendered {
                assert_expand_matches_reference(&app);
            }
        }
    }

    fn expected_rect_for_chunk(
        chunk: &crate::paint::scene::ChunkSnapshot,
        scene: &Scene,
    ) -> Option<[f32; 4]> {
        let chain = scene.palette().chain(chunk.chain)?;
        let mut cursor = chain.clip;
        if cursor.is_none() {
            return None;
        }
        let mut rect: Option<LogicalRect> = None;
        let mut depth = 0u8;
        while !cursor.is_none() && depth < crate::render::chain::MAX_CHAIN_DEPTH {
            let node = scene.palette().clip_node(cursor)?;
            if node.corner_radius.iter().any(|radius| *radius != 0.0) {
                return None;
            }
            rect = Some(match rect {
                None => node.rect,
                Some(existing) => existing.intersect(node.rect),
            });
            cursor = node.parent;
            depth += 1;
        }
        let rect = rect?.translate(LogicalPoint::new(
            px(-chunk.bake.x.value()),
            px(-chunk.bake.y.value()),
        ));
        let device = scene.meta().scale.to_covering_device_rect(rect);
        Some([
            device.x0.value() as f32,
            device.y0.value() as f32,
            device.width().value() as f32,
            device.height().value() as f32,
        ])
    }

    fn has_clip_rect(expanded: &ExpandedFrame, rect: [f32; 4]) -> bool {
        expanded
            .payload
            .clips()
            .iter()
            .any(|entry| entry.rect == rect)
    }

    #[test]
    fn expand_keeps_bake_in_the_clip_chain() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let (outer, inner) = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let outer = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(300.0),
                    px(160.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("外滚动容器");
            for row in 0..10u32 {
                tile(
                    LogicalRect::new(px(0.0), px(row as f32 * 24.0), px(280.0), px(20.0)),
                    Color::WHITE,
                )
                .build(tree, outer)
                .expect("外滚动行");
            }
            let inner = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(8.0),
                    px(8.0),
                    px(240.0),
                    px(120.0),
                )))
                .paint(white())
                .build(tree, outer)
                .expect("内滚动容器");
            for row in 0..8u32 {
                tile(
                    LogicalRect::new(px(0.0), px(row as f32 * 22.0), px(220.0), px(18.0)),
                    Color::WHITE,
                )
                .build(tree, inner)
                .expect("内滚动行");
            }
            let clip = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(10.0),
                    px(40.0),
                    px(180.0),
                    px(80.0),
                )))
                .paint(white())
                .build(tree, inner)
                .expect("裁剪容器");
            for index in 0..3u32 {
                tile(
                    LogicalRect::new(px(4.0), px(index as f32 * 24.0), px(160.0), px(20.0)),
                    Color::WHITE,
                )
                .build(tree, clip)
                .expect("裁剪内容");
            }
            (outer, inner)
        };
        let outer_scroll = app
            .app_mut()
            .make_scroll(window, outer, ScrollConfig::default())
            .expect("外滚动");
        app.app_mut()
            .set_scroll_content(&outer_scroll, LogicalSize::new(px(280.0), px(400.0)))
            .expect("外滚动内容");
        let inner_scroll = app
            .app_mut()
            .make_scroll(window, inner, ScrollConfig::default())
            .expect("内滚动");
        app.app_mut()
            .set_scroll_content(&inner_scroll, LogicalSize::new(px(220.0), px(320.0)))
            .expect("内滚动内容");
        app.drain().expect("首帧");
        app.app_mut()
            .scroll_to(&outer_scroll, LogicalPoint::new(px(0.0), px(48.0)))
            .expect("外滚动");
        app.drain().expect("外滚动帧");
        app.app_mut()
            .scroll_to(&inner_scroll, LogicalPoint::new(px(0.0), px(24.0)))
            .expect("内滚动");
        app.drain().expect("内滚动帧");

        let window_ref = app.app().window(window).expect("窗口");
        let scene = window_ref.pending_scene().expect("Scene");
        let baked_id = scene
            .order()
            .iter()
            .copied()
            .find(|id| {
                let chunk = scene.chunk(*id).expect("order 中的 chunk 必须存活");
                scene
                    .palette()
                    .chain(chunk.chain)
                    .is_some_and(|chain| !chain.clip.is_none())
                    && chunk.bake != LogicalPoint::ZERO
            })
            .expect("场景必须包含 bake 非零且带 clip 的 chunk（B5 覆盖面）");
        let baked_clip = scene.chunk(baked_id).expect("chunk");
        let expected = expected_rect_for_chunk(baked_clip, scene).expect("矩形 clip 链");
        let zero_baked_scene = scene.with_zero_bake_for_test();
        let expected_zero = expected_rect_for_chunk(
            zero_baked_scene.chunk(baked_id).expect("chunk"),
            &zero_baked_scene,
        )
        .expect("矩形 clip 链");
        assert_ne!(
            expected, expected_zero,
            "bake 非零 chunk 的 clip rect 必须与 bake=0 时不同（否则场景没有覆盖 B5）"
        );
        let expanded = expand(scene, Instant::now()).expect("expand bake");
        let expanded_zero = expand(&zero_baked_scene, Instant::now()).expect("expand 无 bake");
        assert!(
            has_clip_rect(&expanded, expected),
            "bake 必须参与 clip 链：期望 clip rect {expected:?}，实际 {:?}",
            expanded
                .payload
                .clips()
                .iter()
                .map(|entry| entry.rect)
                .collect::<Vec<_>>()
        );
        assert!(
            has_clip_rect(&expanded_zero, expected_zero),
            "bake=0 场景的 clip rect 必须等于无 bake 期望 {expected_zero:?}"
        );
        assert_ne!(
            clip_bytes(expanded.payload.clips()),
            clip_bytes(expanded_zero.payload.clips()),
            "bake=0 与 bake≠0 的 clip 表必须不同（旧 delta 丢 bake 会退化为相同）"
        );
        assert_ne!(
            expected, expected_zero,
            "bake 必须把 clip rect 平移出可观测差异"
        );
    }
}

#[cfg(all(test, feature = "perf-probe", feature = "test-support"))]
mod expand_perf {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use serde_json::json;

    use super::{expand, expand_at};
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing, ScrollConfig},
        math::{
            DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, LogicalSize, Transform, dp, px,
        },
        node::builder::NodeBuilder,
        paint::{
            canvas::Canvas,
            color::Color,
            geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology},
            geometry_store::GeometryStore,
            primitive::{GeometryDraw, Primitive, Quad, QuadPaint},
            scene::{ChunkId, ChunkStore, DamagePlan, Scene, SceneBuilder, SceneMeta},
            style::{Clip, PaintSpec, Style},
            style_builder::StyleBuilder,
        },
        render::{chain::Palettes, compositor::Plan, delta::ScrollSlotPaint, frame::ExpandStats},
        test_support::{app::TestApp, recording_sink::recording_sink},
        window::{FrameIndex, WindowId},
    };

    const SAMPLES: usize = 300;
    const WARMUP: usize = 20;
    const RUNS: usize = 3;
    const QUADS: usize = 2000;

    fn white() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        }
    }

    fn tile(rect: LogicalRect) -> NodeBuilder {
        NodeBuilder::boxed().layout_override(rect).paint(white())
    }

    fn clipped_style(bounds: LogicalRect) -> Style {
        let mut style = StyleBuilder::new()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .size(bounds.size.width, bounds.size.height)
            .build();
        style.clip = Clip::Bounds;
        style
    }

    fn quad_payload() -> Arc<[Primitive]> {
        Arc::from([Primitive::Quad(Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(48.0), px(20.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        })])
    }

    fn synthetic_quad_scene() -> Scene {
        let mut store = ChunkStore::empty();
        let payload = quad_payload();
        let mut order: Vec<ChunkId> = Vec::with_capacity(QUADS);
        for index in 0..QUADS {
            let bounds = LogicalRect::new(
                px((index % 40) as f32 * 60.0),
                px((index / 40) as f32 * 28.0),
                px(48.0),
                px(20.0),
            );
            order.push(store.alloc_payload(Arc::clone(&payload), 0, bounds, bounds));
        }
        store.set_order(&order);
        let geometry = GeometryStore::new();
        let scroll = [ScrollSlotPaint {
            offset: LogicalPoint::ZERO,
            viewport: DeviceRect::new(dp(0), dp(0), dp(2560), dp(1440)),
            parent: 0,
        }];
        SceneBuilder {
            chunks: &store,
            geometry: &geometry,
            scroll: &scroll,
            previous: None,
            palette: Some(Arc::new(Palettes::default())),
            layers: None,
            motion: None,
            scroll_slides: None,
            thumbs: None,
            damage: DamagePlan::from_summary(false, &[]),
            image_layers: 1,
            content_changed: true,
            meta: SceneMeta {
                window: WindowId::from_raw(1),
                index: FrameIndex::from_raw(1),
                surface: (2560, 1440),
                scale: DevicePixelRatio::ONE,
                published_at: Instant::now(),
            },
        }
        .build()
    }

    fn mixed_ui_scene(app: &mut TestApp) -> Arc<Scene> {
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let geometry_id = {
            let vertices = [0.0f32, 0.0, 0.0, 60.0, 0.0, 0.0, 0.0, 40.0, 0.0]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<u8>>();
            app.app_mut()
                .geometry_mut()
                .insert(GeometryDesc {
                    vertex_bytes: bytes::Bytes::from(vertices),
                    index_bytes: bytes::Bytes::from(vec![0u8, 0, 1, 0, 2, 0]),
                    vertex_stride: 12,
                    index_type: IndexType::U16,
                    topology: Topology::TriangleList,
                    bounds: LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0)),
                    pipeline: GeometryPipeline::Ui,
                })
                .expect("geometry")
        };
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            for index in 0..1400u32 {
                tile(LogicalRect::new(
                    px((index % 40) as f32 * 32.0),
                    px((index / 40) as f32 * 20.0),
                    px(28.0),
                    px(16.0),
                ))
                .build(tree, root)
                .expect("quad tile");
            }
            let outer = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(320.0),
                    px(220.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("外层裁剪");
            let inner = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(20.0),
                    px(20.0),
                    px(280.0),
                    px(180.0),
                )))
                .paint(white())
                .build(tree, outer)
                .expect("内层裁剪");
            for index in 0..100u32 {
                tile(LogicalRect::new(
                    px((index % 10) as f32 * 26.0),
                    px((index / 10) as f32 * 16.0),
                    px(22.0),
                    px(12.0),
                ))
                .build(tree, inner)
                .expect("clip 内容");
            }
            for index in 0..200u32 {
                NodeBuilder::text(
                    smol_str::SmolStr::new_static("ABC 123"),
                    crate::text::TextStylePatch::new(px(12.0)),
                )
                .layout_override(LogicalRect::new(
                    px(360.0 + (index % 20) as f32 * 36.0),
                    px((index / 20) as f32 * 18.0),
                    px(34.0),
                    px(16.0),
                ))
                .build(tree, root)
                .expect("text");
            }
            let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0)));
            canvas.push_geometry(GeometryDraw::full(
                geometry_id,
                Transform::IDENTITY,
                Color::WHITE,
            ));
            NodeBuilder::canvas(canvas)
                .layout_override(LogicalRect::new(px(900.0), px(0.0), px(60.0), px(40.0)))
                .build(tree, root)
                .expect("canvas geometry");
            let container = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(460.0),
                    px(260.0),
                    px(120.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("滚动容器");
            for row in 0..12u32 {
                tile(LogicalRect::new(
                    px(0.0),
                    px(row as f32 * 18.0),
                    px(240.0),
                    px(16.0),
                ))
                .build(tree, container)
                .expect("滚动行");
            }
            tile(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(24.0)))
                .build(tree, container)
                .expect("滑轨 thumb");
            container
        };
        let scroll = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("滚动");
        app.app_mut()
            .set_scroll_content(&scroll, LogicalSize::new(px(240.0), px(400.0)))
            .expect("滚动内容");
        let thumb = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .child_at(container, 12)
            .expect("thumb 节点");
        app.app_mut()
            .set_scroll_thumb(window, container, Some(thumb))
            .expect("滑轨注册");
        for _ in 0..4 {
            let _ = app.drain().expect("混合场景帧");
        }
        Arc::clone(app.pending_scene().expect("混合场景必须构建 Scene"))
    }

    struct Measured {
        samples: Vec<f64>,
        stats: ExpandStats,
        geometry_draws: usize,
        chunks: usize,
        thumbs: usize,
    }

    fn frame_stats(request: &crate::render::frame::FrameRequest) -> ExpandStats {
        ExpandStats {
            encoded_chunks: 0,
            encoded_geometry_chunks: 0,
            instance_count: request.payload.instance_count(),
            drawn_instances: request.payload.drawn_instances(),
            drawn_runs: request.payload.drawn_runs(),
            drawn_quads: request.payload.drawn_quads(),
            clip_entries: request.payload.clips().len(),
            scroll_slots: request.payload.scroll().len(),
            ops: request.payload.ops().len(),
        }
    }

    fn expand_render_request(
        scene: &Arc<Scene>,
        now: Instant,
        deadline: Instant,
    ) -> Result<crate::render::frame::FrameRequest, crate::error::EngineError> {
        let factor = scene.meta().scale.factor();
        let surface = scene.meta().surface;
        let request = crate::render::frame::FrameRequest::from_scene(
            crate::window::FrameIndex::from_raw(1),
            Arc::clone(scene),
            deadline,
            surface,
            factor,
            #[cfg(target_os = "linux")]
            crate::math::LogicalSize::new(
                crate::math::px(surface.0 as f32 / factor),
                crate::math::px(surface.1 as f32 / factor),
            ),
            #[cfg(target_os = "linux")]
            1,
        );
        request.expand(now)
    }

    fn measure(scene: &Arc<Scene>) -> Measured {
        for _ in 0..WARMUP {
            let _ = expand_render_request(scene, Instant::now(), Instant::now())
                .expect("warmup render expand");
        }
        let mut samples = Vec::with_capacity(SAMPLES);
        let mut stats = ExpandStats::default();
        let mut geometry_draws = 0;
        for _ in 0..SAMPLES {
            let now = Instant::now();
            let started = Instant::now();
            let expanded = expand_render_request(scene, now, now).expect("render expand");
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            stats = frame_stats(&expanded);
            geometry_draws = expanded.payload.geometry().len();
        }
        Measured {
            samples,
            stats,
            geometry_draws,
            chunks: scene.order().len(),
            thumbs: scene.thumbs().len(),
        }
    }

    fn measure_animated(scene: &Arc<Scene>, deadline: Instant) -> Measured {
        for _ in 0..WARMUP {
            let _ = expand_render_request(scene, deadline, deadline).expect("warmup render expand");
        }
        let mut samples = Vec::with_capacity(SAMPLES);
        let mut stats = ExpandStats::default();
        let mut geometry_draws = 0;
        for _ in 0..SAMPLES {
            let started = Instant::now();
            let expanded = expand_render_request(scene, deadline, deadline).expect("render expand");
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            stats = frame_stats(&expanded);
            geometry_draws = expanded.payload.geometry().len();
        }
        Measured {
            samples,
            stats,
            geometry_draws,
            chunks: scene.order().len(),
            thumbs: scene.thumbs().len(),
        }
    }

    fn quantiles(samples: &mut [f64]) -> (f64, f64, f64, f64) {
        samples.sort_by(f64::total_cmp);
        let at = |quantile: f64| samples[((samples.len() - 1) as f64 * quantile) as usize];
        (at(0.5), at(0.95), at(0.99), samples[samples.len() - 1])
    }

    fn round_ms(value: f64) -> f64 {
        (value * 1000.0).round() / 1000.0
    }

    fn report(scenario: &str, run: usize, measured: &mut Measured) -> serde_json::Value {
        let (p50, p95, p99, max) = quantiles(&mut measured.samples);
        json!({
            "scenario": scenario,
            "run": run,
            "samples": SAMPLES,
            "p50_ms": round_ms(p50),
            "p95_ms": round_ms(p95),
            "p99_ms": round_ms(p99),
            "max_ms": round_ms(max),
            "draw_metric": "drawn_instances + drawn_runs + drawn_quads + geometry_draws",
            "chunks": measured.chunks,
            "drawn_instances": measured.stats.drawn_instances,
            "drawn_runs": measured.stats.drawn_runs,
            "drawn_quads": measured.stats.drawn_quads,
            "geometry_draws": measured.geometry_draws,
            "clip_entries": measured.stats.clip_entries,
            "ops": measured.stats.ops,
            "thumbs": measured.thumbs,
        })
    }

    #[test]
    #[ignore = "S-02 实测：release + perf-probe/test-support 下手动运行 --ignored --nocapture"]
    fn s02_expand_quads_only_and_mixed() {
        let quads = Arc::new(synthetic_quad_scene());
        let mut app = TestApp::new();
        let mixed = mixed_ui_scene(&mut app);
        assert!(!mixed.thumbs().is_empty(), "混合场景必须含滑轨 overlay");
        let probe = expand(&mixed, Instant::now()).expect("混合场景 expand");
        assert!(probe.stats.drawn_runs > 0, "混合场景必须含 glyph runs");
        assert!(probe.stats.drawn_quads > 0, "混合场景必须含 glyph quads");
        assert!(probe.stats.clip_entries > 0, "混合场景必须含 clip 链");
        assert!(
            !probe.payload.geometry().is_empty(),
            "混合场景必须含 geometry draw"
        );
        let scenarios = [("quads_only", quads), ("mixed", mixed)];
        for (scenario, scene) in scenarios {
            let mut p50 = Vec::with_capacity(RUNS);
            let mut p95 = Vec::with_capacity(RUNS);
            let mut p99 = Vec::with_capacity(RUNS);
            let mut max = Vec::with_capacity(RUNS);
            for run in 1..=RUNS {
                let mut measured = measure(&scene);
                let entry = report(scenario, run, &mut measured);
                println!("S02 {}", entry);
                p50.push(entry["p50_ms"].as_f64().expect("p50"));
                p95.push(entry["p95_ms"].as_f64().expect("p95"));
                p99.push(entry["p99_ms"].as_f64().expect("p99"));
                max.push(entry["max_ms"].as_f64().expect("max"));
            }
            let avg = |values: &[f64]| values.iter().sum::<f64>() / values.len() as f64;
            println!(
                "S02_AGG {}",
                json!({
                    "scenario": scenario,
                    "runs": RUNS,
                    "p50_ms_avg": round_ms(avg(&p50)),
                    "p95_ms_avg": round_ms(avg(&p95)),
                    "p99_ms_avg": round_ms(avg(&p99)),
                    "p99_ms_worst": round_ms(p99.iter().copied().fold(0.0, f64::max)),
                    "max_ms_worst": round_ms(max.iter().copied().fold(0.0, f64::max)),
                })
            );
        }
    }
    fn animated_mixed_scene(app: &mut TestApp) -> (Arc<Scene>, Instant) {
        let _base = mixed_ui_scene(app);
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = app
            .app()
            .window(window)
            .expect("窗口")
            .tree()
            .child_at(root, 0)
            .expect("动画节点");
        let start = app.app().clock();
        app.app_mut()
            .animate(
                window,
                node,
                AnimationTarget::Translate(LogicalPoint::new(px(80.0), px(40.0))),
                AnimationSpec::Tween {
                    duration: Duration::from_millis(1000),
                    easing: Easing::Linear,
                },
            )
            .expect("动画");
        app.app_mut().advance_clock(Duration::from_millis(10));
        let _ = app.drain().expect("交棒帧");
        let scene = Arc::clone(app.pending_scene().expect("动画 Scene"));
        assert!(
            scene.motion().is_some_and(|motion| !motion.is_empty()),
            "交棒帧必须把 motion 快照进 Scene"
        );
        (scene, start)
    }

    #[test]
    #[ignore = "S-02 动画路径实测：release + perf-probe/test-support 下手动运行 --ignored --nocapture"]
    fn s02_expand_at_animated() {
        let mut app = TestApp::new();
        let (scene, start) = animated_mixed_scene(&mut app);
        let deadline = start + Duration::from_millis(400);
        let probe = expand_at(&scene, deadline, deadline).expect("expand_at");
        assert_ne!(
            probe
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            scene.palette().device_transforms(),
            "动画帧必须 patch palette"
        );
        assert!(!probe.payload.bounds_reliable(), "动画帧 bounds 不可靠");
        assert!(
            matches!(probe.plan, Plan::Partial(_)),
            "动画帧 plan 必须含 bbox 且为 Partial，实际 {:?}",
            probe.plan
        );
        let mut p50 = Vec::with_capacity(RUNS);
        let mut p95 = Vec::with_capacity(RUNS);
        let mut p99 = Vec::with_capacity(RUNS);
        let mut max = Vec::with_capacity(RUNS);
        for run in 1..=RUNS {
            let mut measured = measure_animated(&scene, deadline);
            let entry = report("animated_mixed", run, &mut measured);
            println!("S02 {}", entry);
            p50.push(entry["p50_ms"].as_f64().expect("p50"));
            p95.push(entry["p95_ms"].as_f64().expect("p95"));
            p99.push(entry["p99_ms"].as_f64().expect("p99"));
            max.push(entry["max_ms"].as_f64().expect("max"));
        }
        let avg = |values: &[f64]| values.iter().sum::<f64>() / values.len() as f64;
        println!(
            "S02_AGG {}",
            json!({
                "scenario": "animated_mixed",
                "runs": RUNS,
                "p50_ms_avg": round_ms(avg(&p50)),
                "p95_ms_avg": round_ms(avg(&p95)),
                "p99_ms_avg": round_ms(avg(&p99)),
                "p99_ms_worst": round_ms(p99.iter().copied().fold(0.0, f64::max)),
                "max_ms_worst": round_ms(max.iter().copied().fold(0.0, f64::max)),
            })
        );
    }
}

#[cfg(all(test, feature = "test-support"))]
mod expand_animation {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{
        WindowComposer, expand, expand_at,
        expand_equivalence::{clip_bytes, geometry_draws_equal, reference_delta},
    };
    use crate::{
        interaction::{AnimationSpec, AnimationTarget, Easing, ScrollConfig},
        math::{DeviceRect, LogicalPoint, LogicalRect, LogicalSize, dp, px},
        node::builder::NodeBuilder,
        paint::{
            color::{Color, ColorResolver},
            scene::Scene,
            style::{Clip, PaintSpec, Style},
            style_builder::StyleBuilder,
        },
        render::{
            chain::{ClipId, EffectId, TransformId},
            compositor::Plan,
            delta::ScrollThumbOverlay,
            layer::{LayerOp, LayerTarget},
            motion::{
                MotionBinding, MotionEvaluation, MotionTable, MotionTrack, MotionValue, ScrollSlide,
            },
        },
        test_support::{app::TestApp, recording_sink::recording_sink},
        window::frame_clock::FrameClock,
    };

    fn white() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        }
    }

    fn tile(bounds: LogicalRect) -> NodeBuilder {
        NodeBuilder::boxed().layout_override(bounds).paint(white())
    }

    fn clipped_style(bounds: LogicalRect) -> Style {
        let mut style = StyleBuilder::new()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .size(bounds.size.width, bounds.size.height)
            .build();
        style.clip = Clip::Bounds;
        style
    }

    fn rect_covers(outer: DeviceRect, inner: DeviceRect) -> bool {
        outer.x0 <= inner.x0 && outer.y0 <= inner.y0 && outer.x1 >= inner.x1 && outer.y1 >= inner.y1
    }

    fn plan_rects(plan: Plan) -> Option<Vec<DeviceRect>> {
        match plan {
            Plan::Full => None,
            Plan::Partial(rects) => Some(rects.as_slice().to_vec()),
            Plan::Idle => Some(Vec::new()),
        }
    }

    fn assert_plan_covers(outer: Plan, inner: Plan) {
        let Some(inner_rects) = plan_rects(inner) else {
            panic!("被覆盖的 plan 不能是 Full");
        };
        let Some(outer_rects) = plan_rects(outer) else {
            return;
        };
        for rect in inner_rects {
            assert!(
                outer_rects.iter().any(|outer| rect_covers(*outer, rect)),
                "plan 必须覆盖 {rect:?}，实际 {outer_rects:?}"
            );
        }
    }

    fn transformed_rect(local: DeviceRect, scale: [f32; 2], translate: [f32; 2]) -> DeviceRect {
        let x0 = local.x0.value() as f32 * scale[0] + translate[0];
        let y0 = local.y0.value() as f32 * scale[1] + translate[1];
        let x1 = local.x1.value() as f32 * scale[0] + translate[0];
        let y1 = local.y1.value() as f32 * scale[1] + translate[1];
        DeviceRect::new(
            dp(x0.min(x1).floor() as i32),
            dp(y0.min(y1).floor() as i32),
            dp(x0.max(x1).ceil() as i32),
            dp(y0.max(y1).ceil() as i32),
        )
    }

    fn animated_scene() -> (TestApp, Arc<Scene>, Instant, Duration) {
        animated_scene_with_target(AnimationTarget::Translate(LogicalPoint::new(
            px(60.0),
            px(20.0),
        )))
    }

    fn animated_scene_with_target(
        target: AnimationTarget,
    ) -> (TestApp, Arc<Scene>, Instant, Duration) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let sink = recording_sink();
        app.app_mut()
            .window_mut(window)
            .expect("窗口")
            .attach_frame_sink(sink);
        let root = app.app().window(window).expect("窗口").tree().root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(20.0), px(30.0), px(80.0), px(40.0)))
            .paint(white())
            .build(
                app.app_mut().window_mut(window).expect("窗口").tree_mut(),
                root,
            )
            .expect("节点");
        app.drain().expect("暖帧");
        let start = app.app().clock();
        let duration = Duration::from_millis(1000);
        app.app_mut()
            .animate(
                window,
                node,
                target,
                AnimationSpec::Tween {
                    duration,
                    easing: Easing::Linear,
                },
            )
            .expect("动画");
        app.app_mut().advance_clock(Duration::from_millis(10));
        app.drain().expect("交棒帧");
        let scene = Arc::clone(app.pending_scene().expect("Scene"));
        assert!(
            scene.motion().is_some_and(|motion| !motion.is_empty()),
            "交棒帧必须把非空 motion 快照进 Scene"
        );
        (app, scene, start, duration)
    }

    fn scroll_scene() -> (TestApp, Arc<Scene>) {
        scroll_scene_with_opacity(None)
    }

    fn scroll_scene_with_opacity(opacity: Option<f32>) -> (TestApp, Arc<Scene>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let container = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            tile(LogicalRect::new(px(120.0), px(20.0), px(80.0), px(40.0)))
                .build(tree, root)
                .expect("可平移节点");
            let container = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(200.0),
                    px(100.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("滚动容器");
            for row in 0..6u32 {
                tile(LogicalRect::new(
                    px(0.0),
                    px(row as f32 * 30.0),
                    px(180.0),
                    px(26.0),
                ))
                .build(tree, container)
                .expect("滚动行");
            }
            container
        };
        let scroll = app
            .app_mut()
            .make_scroll(window, container, ScrollConfig::default())
            .expect("滚动");
        app.app_mut()
            .set_scroll_content(&scroll, LogicalSize::new(px(180.0), px(240.0)))
            .expect("滚动内容");
        for _ in 0..2 {
            let _ = app.drain().expect("滚动帧");
        }
        if let Some(opacity) = opacity {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let target = tree.child_at(root, 0).expect("可平移节点");
            tree.set_style_patch_for_test(
                target,
                crate::paint::style::StylePatch {
                    opacity: Some(opacity),
                    ..crate::paint::style::StylePatch::default()
                },
            );
            tree.mark_paint(target);
            let _ = app.drain().expect("opacity 帧");
        }
        let scene = Arc::clone(app.pending_scene().expect("Scene"));
        assert!(scene.scroll().len() > 1, "场景必须包含真实滚动槽位");
        (app, scene)
    }

    fn nested_scroll_scene() -> (TestApp, Arc<Scene>) {
        let mut app = TestApp::new();
        let window = app.window_id();
        let root = app.app().window(window).expect("窗口").tree().root();
        let (outer, inner) = {
            let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
            let outer = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(0.0),
                    px(0.0),
                    px(240.0),
                    px(140.0),
                )))
                .paint(white())
                .build(tree, root)
                .expect("外滚动容器");
            for row in 0..6u32 {
                tile(LogicalRect::new(
                    px(0.0),
                    px(row as f32 * 28.0),
                    px(220.0),
                    px(24.0),
                ))
                .build(tree, outer)
                .expect("外滚动行");
            }
            let inner = NodeBuilder::boxed()
                .style(clipped_style(LogicalRect::new(
                    px(8.0),
                    px(8.0),
                    px(200.0),
                    px(100.0),
                )))
                .paint(white())
                .build(tree, outer)
                .expect("内滚动容器");
            for row in 0..8u32 {
                tile(LogicalRect::new(
                    px(0.0),
                    px(row as f32 * 20.0),
                    px(180.0),
                    px(16.0),
                ))
                .build(tree, inner)
                .expect("内滚动行");
            }
            (outer, inner)
        };
        let outer_scroll = app
            .app_mut()
            .make_scroll(window, outer, ScrollConfig::default())
            .expect("外滚动");
        app.app_mut()
            .set_scroll_content(&outer_scroll, LogicalSize::new(px(240.0), px(360.0)))
            .expect("外滚动内容");
        let inner_scroll = app
            .app_mut()
            .make_scroll(window, inner, ScrollConfig::default())
            .expect("内滚动");
        app.app_mut()
            .set_scroll_content(&inner_scroll, LogicalSize::new(px(180.0), px(300.0)))
            .expect("内滚动内容");
        for _ in 0..2 {
            let _ = app.drain().expect("嵌套滚动帧");
        }
        let scene = Arc::clone(app.pending_scene().expect("Scene"));
        assert!(scene.scroll().len() > 2, "必须包含嵌套滚动槽位");
        (app, scene)
    }

    fn translate_slot_of(scene: &Scene) -> (u32, [f32; 2]) {
        scene
            .order()
            .iter()
            .filter_map(|id| scene.chunk(*id))
            .find_map(|chunk| {
                let slot = crate::render::chain::translate_slot(chunk.translate)?;
                Some((slot, scene.palette().slot_translate(slot)))
            })
            .expect("场景必须至少有一个 palette translate 槽位")
    }

    #[test]
    fn expand_at_matches_the_cpu_composer_at_the_same_instant() {
        let (_app, scene, start, duration) = animated_scene();
        let t = start + duration / 2;
        let reference = {
            let mut composer = WindowComposer::new();
            composer
                .compose_at(&reference_delta(&scene), ColorResolver, t)
                .expect("参考 composer")
        };
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let reference_palette = reference.payload.palette().expect("参考 palette");
        let expanded_palette = expanded.payload.palette().expect("展开 palette");
        assert_eq!(
            expanded_palette.device_transforms(),
            reference_palette.device_transforms(),
            "动画 palette 的 transform 表必须在同一时刻逐值一致"
        );
        assert_eq!(
            expanded_palette.alphas(),
            reference_palette.alphas(),
            "动画 palette 的 alpha 表"
        );
        assert_eq!(
            expanded_palette.effects(),
            reference_palette.effects(),
            "动画 palette 的 effect 表"
        );
        let repeated = expand_at(&scene, t, t).expect("repeated");
        assert_eq!(
            expanded_palette.epoch(),
            repeated.payload.palette().expect("palette").epoch(),
            "同一 deadline 采样下 patch epoch 必须确定"
        );
        assert_ne!(
            expanded_palette.epoch(),
            scene.palette().epoch(),
            "patched palette 必须显式标记 epoch 变化（三端 upload 依赖 !=）"
        );
        assert_eq!(expanded.evaluated_at, t);
        let offset_now = expand_at(&scene, start, t).expect("now!=deadline");
        assert_eq!(
            offset_now.evaluated_at, start,
            "evaluated_at 必须取 now 而非 deadline"
        );
        assert_eq!(
            offset_now
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            expanded_palette.device_transforms(),
            "differing now 不得改变 deadline 采样结果"
        );
        assert_ne!(
            expanded_palette.device_transforms(),
            scene.palette().device_transforms(),
            "动画中间帧必须真正 patch 了 palette"
        );
        assert_eq!(
            expanded.payload.instance_bytes(),
            reference.payload.instance_bytes(),
            "instance 字节"
        );
        assert_eq!(expanded.payload.run_bytes(), reference.payload.run_bytes());
        assert_eq!(
            expanded.payload.quad_bytes(),
            reference.payload.quad_bytes()
        );
        assert_eq!(expanded.payload.ops(), reference.payload.ops(), "ops");
        assert_eq!(
            clip_bytes(expanded.payload.clips()),
            clip_bytes(reference.payload.clips()),
            "clip 表"
        );
        geometry_draws_equal(reference.payload.geometry(), expanded.payload.geometry());
        assert_eq!(expanded.payload.scroll(), reference.payload.scroll());
        assert_eq!(
            expanded.payload.scroll_clip(),
            reference.payload.scroll_clip()
        );
        assert_eq!(
            expanded.payload.layers().map(|layers| layers.as_ref()),
            reference.payload.layers().map(|layers| layers.as_ref()),
            "layer 表"
        );
        assert_eq!(
            expanded.payload.bounds_reliable(),
            reference.payload.bounds_reliable()
        );
        assert!(
            !expanded.payload.bounds_reliable(),
            "translate 动画帧的 bounds 必须不可靠"
        );
        assert_plan_covers(expanded.plan, reference.plan);

        let evaluation = scene.motion().expect("motion").evaluate(t);
        let (slot, sampled) = evaluation.translates.first().expect("translate 轨道");
        assert_eq!(
            expanded_palette.slot_translate(*slot),
            *sampled,
            "palette 槽位必须等于 present_deadline 的求值结果"
        );
    }

    #[test]
    fn animated_damage_covers_the_real_screen_rect_at_the_deadline() {
        let (_app, scene, start, duration) = animated_scene();
        let t = start + duration / 2;
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let Plan::Partial(rects) = expanded.plan else {
            panic!(
                "小场景的动画帧必须是 Partial plan，实际 {:?}",
                expanded.plan
            );
        };
        let rects = rects.as_slice().to_vec();
        let expected_mid = DeviceRect::new(dp(50), dp(40), dp(130), dp(80));
        let expected_start = DeviceRect::new(dp(20), dp(30), dp(100), dp(70));
        assert!(
            rects.iter().any(|rect| rect_covers(*rect, expected_mid)),
            "damage 必须覆盖手工计算的动画中间屏幕矩形 {expected_mid:?}，实际 {rects:?}"
        );
        assert!(
            rects.iter().any(|rect| rect_covers(*rect, expected_start)),
            "damage 必须覆盖手工计算的动画起点屏幕矩形 {expected_start:?}，实际 {rects:?}"
        );
    }

    #[test]
    fn animated_scale_bounds_cover_the_scaled_world_rect() {
        let (_app, scene, start, duration) =
            animated_scene_with_target(AnimationTarget::Scale(crate::math::Vec2::new(2.0, 2.0)));
        let t = start + duration / 2;
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let Plan::Partial(rects) = expanded.plan else {
            panic!("scale 动画帧必须是 Partial plan");
        };
        let rects = rects.as_slice().to_vec();
        let expected = DeviceRect::new(dp(20), dp(30), dp(140), dp(90));
        assert!(
            rects.iter().any(|rect| rect_covers(*rect, expected)),
            "scale 动画 bbox 必须覆盖手工世界矩形 {expected:?}（原点偏移 + 1.5x），实际 {rects:?}"
        );
    }

    #[test]
    fn layer_animation_bounds_include_pivot_scroll_and_reflection() {
        let (_app, scene) = scroll_scene();
        let dpr = scene.meta().scale;
        let (slot, _) = translate_slot_of(&scene);
        let target =
            LayerTarget::bucket(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(50.0)), dpr);
        let layer = LayerOp {
            effect: EffectId::new(1, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: TransformId::new(slot - 1, 1),
            pivot: [10.0, 20.0],
            clip: ClipId::NONE,
            target,
            scroll: 1,
            composite: 1.0,
            alpha_animated: false,
            transform_animated: true,
            depth: 1,
            nested: 0,
            parent: 0,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(100.0), px(50.0)),
            content_epoch: 1,
            structure_epoch: 1,
            cache: false,
            content: smallvec::SmallVec::new(),
        };
        let scene = scene.with_layers_for_test(Arc::from([layer]));
        let base_scroll = vec![[0.0f32, 0.0], [0.0, 0.0]];
        let eval_scroll = vec![[0.0f32, 0.0], [11.0, -5.0]];
        let target_rect = DeviceRect::new(dp(0), dp(0), dp(128), dp(64));
        let mut evaluation = MotionEvaluation::default();
        evaluation.translates.push((slot, [7.0, -3.0]));
        evaluation.scales.push((slot, [1.25, 2.0]));
        let patched = scene
            .palette()
            .with_motion(&evaluation, 1)
            .expect("patched palette");
        let bounds = super::animated_bounds(
            &scene,
            &evaluation,
            &patched,
            &base_scroll,
            &eval_scroll,
            dpr.factor(),
        )
        .expect("layer bounds");
        let tx = 10.0 * (1.0 - 1.25) + 7.0 + 11.0;
        let ty = 20.0 * (1.0 - 2.0) - 3.0 - 5.0;
        let expected = transformed_rect(target_rect, [1.25, 2.0], [tx, ty]);
        assert!(
            rect_covers(bounds, expected),
            "layer bbox 必须覆盖 pivot*(1-s)+translate+scroll 的世界矩形 {expected:?}，实际 {bounds:?}"
        );

        let mut reflected = MotionEvaluation::default();
        reflected.translates.push((slot, [7.0, -3.0]));
        reflected.scales.push((slot, [-1.0, 0.5]));
        let patched = scene
            .palette()
            .with_motion(&reflected, 1)
            .expect("reflected palette");
        let bounds = super::animated_bounds(
            &scene,
            &reflected,
            &patched,
            &base_scroll,
            &eval_scroll,
            dpr.factor(),
        )
        .expect("reflected bounds");
        let tx = 10.0 * (1.0 - (-1.0)) + 7.0 + 11.0;
        let ty = 20.0 * (1.0 - 0.5) - 3.0 - 5.0;
        let expected = transformed_rect(target_rect, [-1.0, 0.5], [tx, ty]);
        assert!(
            rect_covers(bounds, expected),
            "负 scale 反射后的 layer bbox 必须覆盖 {expected:?}，实际 {bounds:?}"
        );
    }

    #[test]
    fn palette_patch_epoch_is_content_addressed() {
        let (app, scene) = scroll_scene();
        let start = app.app().clock();
        let (translate_slot, base_translate) = translate_slot_of(&scene);
        let slide = ScrollSlide::new(1, 1, [0.0, 0.0], [0.0, 120.0], [0.0, 0.0], start);
        let thumb = |travel: f32| -> Arc<[ScrollThumbOverlay]> {
            Arc::from([ScrollThumbOverlay {
                scroll_slot: 1,
                translate_slot,
                base: base_translate,
                position: [0.0, 0.0],
                travel: [0.0, travel],
                limit: [0.0, 200.0],
                damage: DeviceRect::new(dp(0), dp(0), dp(20), dp(20)),
                thumb_scroll: 1,
            }])
        };
        let scene = Arc::new(
            scene
                .with_scroll_slides_for_test(Arc::from([slide]))
                .with_thumbs_for_test(thumb(100.0)),
        );
        let t = start + Duration::from_millis(120);
        let first = expand_at(&scene, t, t).expect("first");
        let second = expand_at(&scene, t, t).expect("second");
        assert_eq!(
            first.payload.palette().expect("palette").epoch(),
            second.payload.palette().expect("palette").epoch(),
            "同一输入的 patch epoch 必须稳定"
        );
        let other_thumb = Arc::new(scene.with_thumbs_for_test(thumb(50.0)));
        let third = expand_at(&other_thumb, t, t).expect("third");
        assert_ne!(
            first.payload.palette().expect("palette").epoch(),
            third.payload.palette().expect("palette").epoch(),
            "thumb overlay 内容变化必须改变 epoch"
        );

        let (app_b, scene_b) = scroll_scene_with_opacity(Some(0.5));
        let start_b = app_b.app().clock();
        let (slot_b, base_b) = translate_slot_of(&scene_b);
        let slide_b = ScrollSlide::new(1, 1, [0.0, 0.0], [0.0, 120.0], [0.0, 0.0], start_b);
        let thumbs_b: Arc<[ScrollThumbOverlay]> = Arc::from([ScrollThumbOverlay {
            scroll_slot: 1,
            translate_slot: slot_b,
            base: base_b,
            position: [0.0, 0.0],
            travel: [0.0, 100.0],
            limit: [0.0, 200.0],
            damage: DeviceRect::new(dp(0), dp(0), dp(20), dp(20)),
            thumb_scroll: 1,
        }]);
        let scene_b = Arc::new(
            scene_b
                .with_scroll_slides_for_test(Arc::from([slide_b]))
                .with_thumbs_for_test(thumbs_b),
        );
        let t_b = start_b + Duration::from_millis(120);
        let changed_base = expand_at(&scene_b, t_b, t_b).expect("changed base");
        assert_ne!(
            first.payload.palette().expect("palette").epoch(),
            changed_base.payload.palette().expect("palette").epoch(),
            "base palette 内容变化（opacity 影响 alpha/effect 表）必须改变 epoch"
        );
        assert_ne!(
            first
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            changed_base
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            "两个场景的 patched palette 内容确实不同"
        );

        let static_scene = Arc::new(scene.with_scroll_slides_for_test(Arc::from([])));
        let static_frame = expand_at(&static_scene, t, t).expect("static");
        assert!(
            Arc::ptr_eq(
                static_frame.payload.palette().expect("palette"),
                static_scene.palette()
            ),
            "无 motion/slide 的静态帧不得 patch palette（与旧 compose 一致）"
        );
        assert_eq!(
            static_frame.payload.palette().expect("palette").epoch(),
            static_scene.palette().epoch()
        );
    }

    #[test]
    fn expand_at_matches_cpu_composer_for_layer_and_effect_alpha_patch() {
        let (app, scene) = scroll_scene();
        let start = app.app().clock();
        let (slot, _) = translate_slot_of(&scene);
        let dpr = scene.meta().scale;
        let layer = LayerOp {
            effect: EffectId::new(slot - 1, 1),
            base: crate::paint::scene::ChainId::NONE,
            transform: TransformId::new(slot - 1, 1),
            pivot: [0.0, 0.0],
            clip: ClipId::NONE,
            target: LayerTarget::bucket(
                LogicalRect::new(px(0.0), px(0.0), px(100.0), px(50.0)),
                dpr,
            ),
            scroll: 0,
            composite: 1.0,
            alpha_animated: true,
            transform_animated: false,
            depth: 1,
            nested: 0,
            parent: 0,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(100.0), px(50.0)),
            content_epoch: 1,
            structure_epoch: 1,
            cache: false,
            content: smallvec::SmallVec::new(),
        };
        let scene = scene.with_layers_for_test(Arc::from([layer]));
        let table = MotionTable::new(vec![
            MotionTrack {
                binding: MotionBinding::LayerAlpha {
                    layer_slot: slot,
                    alpha: Arc::from(Vec::<u32>::new()),
                    local: 1.0,
                },
                value: MotionValue::Scalar { from: 0.4, to: 0.1 },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(1000),
                    easing: Easing::Linear,
                },
            },
            MotionTrack {
                binding: MotionBinding::Alpha {
                    effect: 0,
                    local: 1.0,
                    divisor: 1.0,
                    alpha: Arc::from(vec![slot]),
                    linear_up: Arc::from(vec![slot]),
                },
                value: MotionValue::Scalar { from: 0.8, to: 0.4 },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(1000),
                    easing: Easing::Linear,
                },
            },
        ]);
        let scene = Arc::new(scene.with_motion_for_test(Some(Arc::new(table))));
        let t = start + Duration::from_millis(500);
        let evaluation = scene.motion().expect("motion").evaluate(t);
        assert!(
            !evaluation.layer_alpha.is_empty()
                && !evaluation.alpha_factor.is_empty()
                && !evaluation.local.is_empty(),
            "合成 motion 必须同时命中 layer α、effect α 与 local patch"
        );
        let reference = {
            let mut composer = WindowComposer::new();
            composer
                .compose_at(&reference_delta(&scene), ColorResolver, t)
                .expect("参考 composer")
        };
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let reference_palette = reference.payload.palette().expect("参考 palette");
        let expanded_palette = expanded.payload.palette().expect("展开 palette");
        assert_eq!(
            expanded_palette.alphas(),
            reference_palette.alphas(),
            "alpha 表必须与旧 CPU compose 同刻一致"
        );
        assert_eq!(
            expanded_palette.effects(),
            reference_palette.effects(),
            "effect/local/linear-up 表必须与旧 CPU compose 同刻一致"
        );
        assert_eq!(
            expanded.payload.layers().map(|layers| layers.as_ref()),
            reference.payload.layers().map(|layers| layers.as_ref()),
            "layer α patch 必须与旧 CPU compose 同刻一致"
        );
        assert_eq!(
            expanded.payload.instance_bytes(),
            reference.payload.instance_bytes()
        );
        assert_plan_covers(expanded.plan, reference.plan);
    }

    #[test]
    fn scroll_slides_and_thumb_patches_follow_the_deadline() {
        let (app, scene) = scroll_scene();
        let start = app.app().clock();
        let (translate_slot, base_translate) = translate_slot_of(&scene);
        let slide = ScrollSlide::new(1, 1, [0.0, 0.0], [0.0, 120.0], [0.0, 0.0], start);
        let thumbs: Arc<[ScrollThumbOverlay]> = Arc::from([ScrollThumbOverlay {
            scroll_slot: 1,
            translate_slot,
            base: base_translate,
            position: [0.0, 0.0],
            travel: [0.0, 100.0],
            limit: [0.0, 200.0],
            damage: DeviceRect::new(dp(0), dp(0), dp(20), dp(20)),
            thumb_scroll: 1,
        }]);
        let scene = Arc::new(
            scene
                .with_scroll_slides_for_test(Arc::from([slide]))
                .with_thumbs_for_test(thumbs),
        );
        let t = start + Duration::from_millis(200);
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let sampled_offset = slide.sample_at(t);
        let scroll_offset = sampled_offset[1];
        let expected_thumb =
            (base_translate[1] + 100.0 * (scroll_offset.clamp(0.0, 200.0) / 200.0)).round();
        let expected_x = base_translate[0].round();
        assert_eq!(
            expanded
                .payload
                .palette()
                .expect("palette")
                .slot_translate(translate_slot),
            [expected_x, expected_thumb],
            "滑轨 thumb 的 palette 平移必须按 deadline 的滑动偏移计算"
        );

        let mut composer = WindowComposer::new();
        composer
            .compose_at(&reference_delta(&scene), ColorResolver, t)
            .expect("参考 composer");
        let motion = composer.motion_frame(t).expect("参考动画面");
        let reference_palette = motion.payload.palette().expect("参考 palette");
        assert_eq!(
            expanded
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            reference_palette.device_transforms(),
            "slide/thumb patch 后的 palette transforms 必须与旧 CPU 动画面一致"
        );
        assert_eq!(expanded.payload.scroll(), motion.payload.scroll());
        assert_eq!(expanded.payload.scroll_clip(), motion.payload.scroll_clip());
        assert!(
            matches!(expanded.plan, Plan::Partial(_)),
            "slide/thumb 动画帧必须给出 Partial plan，实际 {:?}",
            expanded.plan
        );
        let compose_reference = {
            let mut composer = WindowComposer::new();
            composer
                .compose_at(&reference_delta(&scene), ColorResolver, t)
                .expect("参考 compose")
        };
        assert_eq!(
            expanded.payload.instance_bytes(),
            compose_reference.payload.instance_bytes()
        );
        assert_plan_covers(expanded.plan, compose_reference.plan);
        assert_eq!(
            expanded.payload.layers().map(|layers| layers.as_ref()),
            Some(scene.layers()),
            "slide 帧的 layer 表必须等于 Scene 快照"
        );
        let shift = [
            -sampled_offset[0].round() as i32,
            -sampled_offset[1].round() as i32,
        ];
        let expected_damage = DeviceRect::new(
            dp(shift[0]),
            dp(shift[1]),
            dp(shift[0] + 20),
            dp(shift[1] + 20),
        );
        let Plan::Partial(plan_rects) = expanded.plan else {
            panic!("slide 动画帧必须是 Partial plan");
        };
        assert!(
            plan_rects
                .as_slice()
                .iter()
                .any(|rect| rect_covers(*rect, expected_damage)),
            "plan 必须覆盖按 deadline 偏移的滑轨 damage {expected_damage:?}，实际 {:?}",
            plan_rects.as_slice()
        );
    }

    #[test]
    fn nested_scroll_slides_follow_the_deadline() {
        let (app, scene) = nested_scroll_scene();
        let start = app.app().clock();
        let outer_slide = ScrollSlide::new(1, 1, [0.0, 0.0], [0.0, 60.0], [0.0, 0.0], start);
        let inner_slide = ScrollSlide::new(2, 2, [0.0, 0.0], [0.0, 40.0], [0.0, 0.0], start);
        let scene =
            Arc::new(scene.with_scroll_slides_for_test(Arc::from([outer_slide, inner_slide])));
        let t = start + Duration::from_millis(150);
        let expanded = expand_at(&scene, t, t).expect("expand_at");
        let mut composer = WindowComposer::new();
        composer
            .compose_at(&reference_delta(&scene), ColorResolver, t)
            .expect("参考 composer");
        let motion = composer.motion_frame(t).expect("参考动画面");
        assert_eq!(
            expanded.payload.scroll(),
            motion.payload.scroll(),
            "嵌套滚动 slide 的 scroll payload 必须与旧 CPU 动画面一致"
        );
        assert_eq!(
            expanded.payload.scroll_clip(),
            motion.payload.scroll_clip(),
            "嵌套滚动 slide 的 scroll clip 必须与旧 CPU 动画面一致"
        );
        assert_eq!(
            expanded.payload.layers().map(|layers| layers.as_ref()),
            Some(scene.layers()),
            "嵌套滚动帧的 layer 表必须等于 Scene 快照"
        );
        let Plan::Partial(plan_rects) = expanded.plan else {
            panic!("嵌套 slide 帧必须是 Partial plan");
        };
        let mut checked = 0;
        for entry in scene.scroll() {
            let viewport = entry.viewport;
            if viewport.x1 <= viewport.x0 || viewport.y1 <= viewport.y0 {
                continue;
            }
            assert!(
                plan_rects
                    .as_slice()
                    .iter()
                    .any(|rect| rect_covers(*rect, viewport)),
                "plan 必须覆盖嵌套滚动 viewport {viewport:?}，实际 {:?}",
                plan_rects.as_slice()
            );
            checked += 1;
        }
        assert!(checked >= 2, "必须覆盖至少外/内两个滚动 viewport");
    }

    #[test]
    fn motion_none_never_retains_a_previous_patch() {
        let (_app, scene, start, duration) = animated_scene();
        let t = start + duration / 2;
        let patched = expand_at(&scene, t, t).expect("动画帧");
        let base_transforms = scene.palette().device_transforms().to_vec();
        assert_ne!(
            patched
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            base_transforms.as_slice(),
            "动画帧必须有 palette patch"
        );

        let restored_scene = Arc::new(scene.with_motion_for_test(None));
        let restored = expand_at(&restored_scene, t, t).expect("取消后帧");
        assert_eq!(
            restored
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            base_transforms.as_slice(),
            "Scene.motion=None 不得保留旧 patch（S-04 1 帧归位）"
        );
        assert_eq!(
            restored.payload.layers().map(|layers| layers.as_ref()),
            Some(scene.layers()),
            "layer 表必须回到 Scene 快照"
        );
        assert!(restored.payload.bounds_reliable());
        let plain = expand(&restored_scene, t).expect("无动画 expand");
        assert_eq!(restored.plan, plain.plan, "无动画帧 plan 口径不变（F-05）");
        assert_eq!(
            restored.payload.instance_bytes(),
            plain.payload.instance_bytes()
        );

        let empty_table =
            Arc::new(scene.with_motion_for_test(Some(Arc::new(MotionTable::default()))));
        let empty = expand_at(&empty_table, t, t).expect("空表帧");
        assert_eq!(
            empty
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            base_transforms.as_slice(),
            "空 motion 表不得产生 patch"
        );

        let repeated = expand_at(&scene, t, t).expect("再次动画帧");
        assert_eq!(
            repeated
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            patched
                .payload
                .palette()
                .expect("palette")
                .device_transforms(),
            "expand 无跨帧缓存，重复调用必须确定"
        );
    }

    fn mock_begin_frames(
        hz: f32,
        start: Instant,
        samples: usize,
        skip_every: usize,
        jitter_ms: f32,
    ) -> Vec<Instant> {
        let period = Duration::from_secs_f64(1.0 / f64::from(hz));
        let period_ms = 1000.0 / f64::from(hz);
        let clock = FrameClock::default();
        clock.set_animating(true);
        let mut deadlines = Vec::with_capacity(samples);
        let mut seed = 0x5EED_1234u32;
        for index in 0..samples {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let unit = (seed >> 8) as f32 / (u32::MAX >> 8) as f32;
            let jitter = (unit - 0.5) * 2.0 * jitter_ms;
            let vsync = start
                + Duration::from_micros(
                    ((index as f64 * period_ms + f64::from(jitter)) * 1000.0).max(0.0) as u64,
                );
            if skip_every != 0 && index % skip_every == 0 {
                continue;
            }
            assert!(
                clock.note_vsync(vsync, period),
                "mock vsync 必须产 BeginFrame"
            );
            let begin = clock.take_begin_frame().expect("BeginFrame");
            deadlines.push(begin.present_deadline());
        }
        deadlines
    }

    #[test]
    fn f03_deadline_sampling_tracks_the_analytic_curve_without_beat() {
        let (_app, scene, _start, _duration) = animated_scene();
        let (slot, base) = translate_slot_of(&scene);
        let start = Instant::now();
        let table = MotionTable::new(vec![MotionTrack {
            binding: MotionBinding::Translate { slot },
            value: MotionValue::DevicePair {
                from: [base[0], base[1]],
                to: [base[0], base[1] + 1000.0],
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(1000),
                easing: Easing::Linear,
            },
        }]);
        let scene = Arc::new(scene.with_motion_for_test(Some(Arc::new(table))));
        for (hz, skip_every, jitter) in [
            (144.0f32, 13usize, 0.2f32),
            (120.0, 11, 0.3),
            (60.0, 7, 0.5),
        ] {
            let deadlines = mock_begin_frames(hz, start, 200, skip_every, jitter);
            let mut previous: Option<(f32, Instant)> = None;
            let mut sampled = 0usize;
            for deadline in deadlines {
                let elapsed_ms = deadline.saturating_duration_since(start).as_secs_f64() * 1000.0;
                if elapsed_ms > 940.0 {
                    break;
                }
                let expanded = expand_at(&scene, deadline, deadline).expect("expand_at");
                let value = expanded
                    .payload
                    .palette()
                    .expect("palette")
                    .slot_translate(slot)[1];
                let error_ms = f64::from(value - base[1]) - elapsed_ms;
                assert!(
                    error_ms.abs() < 1.0,
                    "{hz}Hz present_deadline 采样误差 {error_ms:.3}ms 必须 <1ms"
                );
                if let Some((previous_value, previous_deadline)) = previous {
                    let step_ms = deadline
                        .saturating_duration_since(previous_deadline)
                        .as_secs_f64()
                        * 1000.0;
                    let delta = value - previous_value;
                    assert!(
                        delta > 0.0,
                        "{hz}Hz 不得出现零增量/24Hz 阶梯（{previous_value} -> {value}）"
                    );
                    assert!(
                        (f64::from(delta) - step_ms).abs() < 1.5,
                        "{hz}Hz 增量 {delta}px 与 deadline 间隔 {step_ms:.3}ms 不符（拍频）"
                    );
                }
                previous = Some((value, deadline));
                sampled += 1;
            }
            assert!(sampled > 40, "{hz}Hz 样本数 {sampled} 过少");
        }

        let early = expand_at(&scene, start, start).expect("起点帧");
        let late =
            expand_at(&scene, start, start + Duration::from_millis(500)).expect("deadline 帧");
        assert!(
            (early
                .payload
                .palette()
                .expect("palette")
                .slot_translate(slot)[1]
                - base[1])
                .abs()
                < 1.0
        );
        assert!(
            (late
                .payload
                .palette()
                .expect("palette")
                .slot_translate(slot)[1]
                - (base[1] + 500.0))
                .abs()
                < 1.0,
            "采样时刻必须是 present_deadline 而不是 now"
        );
    }

    #[test]
    fn no_animation_frame_plan_does_not_depend_on_deadline() {
        let (app, scene) = scroll_scene();
        let now = app.app().clock();
        let immediate = expand_at(&scene, now, now).expect("immediate");
        let future = expand_at(&scene, now, now + Duration::from_millis(500)).expect("future");
        assert_eq!(
            immediate.plan, future.plan,
            "无动画帧的 plan 不得依赖 deadline（F-05 单源）"
        );
        assert_eq!(
            immediate.payload.instance_bytes(),
            future.payload.instance_bytes()
        );
        assert_eq!(immediate.payload.scroll(), future.payload.scroll());
        let wrapped = expand(&scene, now).expect("expand 包装");
        assert_eq!(wrapped.plan, immediate.plan);
        assert_eq!(
            immediate.payload.bounds_reliable(),
            wrapped.payload.bounds_reliable()
        );
    }
}
