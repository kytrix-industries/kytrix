use crate::{
    error::EngineError,
    paint::{color::ColorResolver, instance::InstanceEncoder, scene::ChunkStore},
    render::{
        compositor::Plan,
        delta::{GeometryCatalog, SceneDelta, ScrollTable, push_scroll_damage, scroll_damage},
        frame::FramePayload,
        geometry_upload::{GeometryUploadPlan, GeometryUploadTracker},
    },
};

pub(crate) struct ComposedFrame {
    pub plan: Plan,
    pub payload: FramePayload,
    pub stats: ComposeStats,
}

pub(crate) struct MotionFrame {
    pub header: crate::render::delta::FrameHeader,
    pub payload: FramePayload,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub done: bool,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub values: smallvec::SmallVec<[(u32, f32); 4]>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub translates: smallvec::SmallVec<[(u32, [f32; 2]); 8]>,
    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub scales: smallvec::SmallVec<[(u32, [f32; 2]); 8]>,
    pub scrolls: smallvec::SmallVec<[(u32, [f32; 2]); 4]>,
    pub scroll_revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    gpu_motion: bool,
    motion_seq: u64,
    cpu_evaluations: u64,
    patched_layers: Option<std::sync::Arc<[crate::render::layer::LayerOp]>>,
    layer_factors: smallvec::SmallVec<[(u32, f32); 4]>,
    layer_transform_slots: smallvec::SmallVec<[u32; 4]>,
    layers_snapshot: Option<std::sync::Arc<[crate::render::layer::LayerOp]>>,
    last_header: Option<crate::render::delta::FrameHeader>,
    motion_index: u32,
    scroll_thumbs: std::sync::Arc<[crate::render::delta::ScrollThumbOverlay]>,
    thumb_pads: smallvec::SmallVec<[(u32, [i32; 2]); 4]>,
}

impl WindowComposer {
    pub(crate) fn new() -> Self {
        Self::with_gpu_motion(false)
    }

    pub(crate) fn with_gpu_motion(gpu_motion: bool) -> Self {
        let mut composer = Self::new_cpu_motion();
        composer.gpu_motion = gpu_motion;
        composer
    }

    fn new_cpu_motion() -> Self {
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
            gpu_motion: false,
            motion_seq: 0,
            cpu_evaluations: 0,
            patched_layers: None,
            layer_factors: smallvec::SmallVec::new(),
            layer_transform_slots: smallvec::SmallVec::new(),
            layers_snapshot: None,
            last_header: None,
            motion_index: 0,
            scroll_thumbs: std::sync::Arc::from([]),
            thumb_pads: smallvec::SmallVec::new(),
        }
    }

    pub(crate) fn motion_active(&self) -> bool {
        !self.motion.is_empty() || !self.scroll_slides.is_empty()
    }

    pub(crate) fn motion_tracks_active(&self) -> bool {
        !self.motion.is_empty()
    }

    pub(crate) fn gpu_motion(&self) -> bool {
        self.gpu_motion
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn take_cpu_evaluations(&mut self) -> u64 {
        std::mem::take(&mut self.cpu_evaluations)
    }

    fn next_motion_seq(&mut self) -> u64 {
        self.motion_seq = self.motion_seq.wrapping_add(1).max(1);
        self.motion_seq
    }

    #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
    pub(crate) fn motion_generation(&self) -> u64 {
        self.motion.generation()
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

    fn scroll_slide_revision(&self) -> u64 {
        self.scroll_slides
            .iter()
            .map(|slide| slide.revision)
            .max()
            .unwrap_or(0)
    }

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
        let factor = scale.factor();
        let mut pads: smallvec::SmallVec<[(u32, [i32; 2]); 4]> = smallvec::SmallVec::new();
        for overlay in self.scroll_thumbs.iter() {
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
        if pads == self.thumb_pads {
            return false;
        }
        self.thumb_pads = pads;
        self.encoder.set_translate_pads(&self.thumb_pads);
        true
    }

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

    fn gpu_motion_transform_slots(&self) -> smallvec::SmallVec<[u32; 4]> {
        self.motion
            .tracks()
            .iter()
            .filter_map(|track| match &track.binding {
                crate::render::motion::MotionBinding::LayerTranslate { slot }
                | crate::render::motion::MotionBinding::LayerScale { slot } => Some(*slot),
                _ => None,
            })
            .collect()
    }

    fn gpu_motion_layers(&mut self) -> Option<std::sync::Arc<[crate::render::layer::LayerOp]>> {
        let transforms = self.gpu_motion_transform_slots();
        self.layer_patch(&[], transforms.as_slice())
    }

    pub(crate) fn motion_frame(&mut self, now: std::time::Instant) -> Option<MotionFrame> {
        let gpu = self.gpu_motion;
        self.motion_frame_for(now, gpu)
    }

    fn motion_frame_for(&mut self, now: std::time::Instant, gpu: bool) -> Option<MotionFrame> {
        if !self.motion_active() {
            return None;
        }
        let header = self.last_header?;
        if gpu {
            let (scrolls, mut damage) = self.apply_scroll_slides(now);
            let table = std::sync::Arc::clone(&self.motion);
            let generation = table.generation();
            let seq = self.next_motion_seq();
            let time_base = crate::render::motion_gpu::time_base(now, &table);
            let scale = header.scale;
            if self.refresh_thumb_pads(scale) {
                self.encoder.rebuild_ops(&self.chunks);
            }
            self.push_thumb_damage(&mut damage, scale);
            let layers = self
                .gpu_motion_layers()
                .or_else(|| self.layers_snapshot.clone());
            let mut scroll = Vec::new();
            self.scroll.to_payload(scale, &mut scroll);
            let mut scroll_clip = Vec::new();
            self.scroll.viewports_to_payload(scale, &mut scroll_clip);
            let mut payload =
                FramePayload::from_buffer_delta(self.encoder.buffer_mut(), scroll, scroll_clip);
            let palette = self.thumb_palette(self.palette.clone(), scale);
            payload.set_palette(palette);
            payload.set_layers(layers);
            payload.set_bounds_reliable(false);
            if !table.is_empty() {
                payload.set_motion(Some(std::sync::Arc::new(
                    crate::render::motion_gpu::MotionFrameData {
                        window: header.window,
                        table,
                        generation,
                        seq,
                        now,
                        time_base,
                    },
                )));
            }
            self.motion_index = self.motion_index.max(header.index.get()).saturating_add(1);
            let mut frame_header = header;
            frame_header.index = crate::window::FrameIndex::at_least_one(self.motion_index);
            frame_header.plan = if self.motion.is_empty() {
                scroll_frame_plan(&damage, header.surface)
            } else {
                Plan::Full
            };
            frame_header.published_at = now;
            return Some(MotionFrame {
                header: frame_header,
                payload,
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                done: false,
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                values: smallvec::SmallVec::new(),
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                translates: smallvec::SmallVec::new(),
                #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
                scales: smallvec::SmallVec::new(),
                scrolls,
                scroll_revision: self.scroll_slide_revision(),
            });
        }
        self.cpu_evaluations = self.cpu_evaluations.saturating_add(1);
        let evaluation = self.motion.evaluate(now);
        let (scrolls, mut damage) = self.apply_scroll_slides(now);
        let scale = header.scale;
        if self.refresh_thumb_pads(scale) {
            self.encoder.rebuild_ops(&self.chunks);
        }
        self.push_thumb_damage(&mut damage, scale);
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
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
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            done,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            values: evaluation.values,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            translates: evaluation.translates,
            #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
            scales: evaluation.scales,
            scrolls,
            scroll_revision: self.scroll_slide_revision(),
        })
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
        let scale = delta.header.scale;
        for chunk in &delta.removed {
            self.encoder.release_chunk(*chunk);
        }
        let chunks_changed = self.chunks.apply(delta);
        if let Some(layers) = &delta.layers {
            self.layers.clear();
            self.layers.extend(layers.iter().cloned());
            self.patched_layers = None;
            self.layers_snapshot = Some(std::sync::Arc::clone(layers));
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
        let frame_now = std::time::Instant::now();
        let (motion_evaluation, slide_damage) = if self.motion_active() && !self.gpu_motion {
            self.cpu_evaluations = self.cpu_evaluations.saturating_add(1);
            (
                self.motion.evaluate(frame_now),
                self.apply_scroll_slides(frame_now).1,
            )
        } else if self.gpu_motion {
            (
                crate::render::motion::MotionEvaluation::default(),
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
        let mut plan = push_scroll_damage(
            push_scroll_damage(delta.header.plan, &viewports),
            slide_damage.as_slice(),
        );
        if self.gpu_motion && !self.motion.is_empty() {
            plan = Plan::Full;
        }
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
            let palette = if self.gpu_motion {
                if palette_changed || full || !self.motion.is_empty() {
                    self.palette.clone()
                } else {
                    None
                }
            } else if !motion_evaluation.is_empty() {
                self.motion_palette(&motion_evaluation)
            } else if palette_changed || full {
                self.palette.clone()
            } else {
                None
            };
            payload.set_palette(palette);
            payload.set_bounds_reliable(
                self.gpu_motion
                    || (motion_evaluation.translates.is_empty()
                        && motion_evaluation.scales.is_empty()),
            );
            let patched = if self.gpu_motion {
                self.gpu_motion_layers()
                    .or_else(|| self.layers_snapshot.clone())
            } else {
                self.motion_layers(&motion_evaluation)
            };
            match patched {
                Some(layers) => payload.set_layers(Some(layers)),
                None => {
                    if delta.layers.is_some() || full {
                        payload.set_layers(Some(std::sync::Arc::from(self.layers.as_slice())));
                    }
                }
            }
            if self.gpu_motion && !self.motion.is_empty() {
                let table = std::sync::Arc::clone(&self.motion);
                let generation = table.generation();
                let seq = self.next_motion_seq();
                let time_base = crate::render::motion_gpu::time_base(frame_now, &table);
                payload.set_motion(Some(std::sync::Arc::new(
                    crate::render::motion_gpu::MotionFrameData {
                        window: delta.header.window,
                        table,
                        generation,
                        seq,
                        now: frame_now,
                        time_base,
                    },
                )));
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
            payload,
            stats: self.stats,
        })
    }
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
        window::{FrameIndex, WindowId},
    };

    fn header(index: u32, plan: Plan, scale: DevicePixelRatio) -> FrameHeader {
        FrameHeader {
            window: WindowId::from_raw(1),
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
        assert_eq!(
            first_frame.scrolls.as_slice(),
            &[(1, [-first_offset[0], -first_offset[1]])],
            "报告值必须是逻辑偏移（= −物理平移，dpr=1）"
        );
        assert_eq!(first_frame.scroll_revision, 1);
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
        assert_eq!(end.scrolls.as_slice(), &[(1, [0.0, 120.0])]);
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
    fn a_layer_transform_track_composes_gpu_motion_frames_with_patched_layers() {
        use crate::render::{
            chain::TransformId,
            motion::{MotionBinding, MotionTrack, MotionValue},
        };

        let mut fixture = Fixture::new(1);
        fixture.composer = WindowComposer::with_gpu_motion(true);
        let mut op = layer_op(&fixture);
        op.transform = TransformId::new(0, 1);
        let mut delta = fixture.frame(Plan::Full, true, &[]);
        delta.layers = Some(Arc::from(vec![op]));
        let _ = fixture.compose(&delta);
        let slot = crate::render::chain::translate_slot(0).expect("slot");
        let start = std::time::Instant::now();
        fixture
            .composer
            .set_motion(Arc::new(crate::render::motion::MotionTable::new(
                vec![MotionTrack {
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
                }],
                1,
            )));
        let frame = fixture
            .composer
            .motion_frame(start + std::time::Duration::from_millis(50))
            .expect("层变换轨道必须出 GPU 动画面");
        assert!(
            frame.payload.motion().is_some(),
            "GPU 层变换通道必须携带 GPU 轨道计划"
        );
        let layers = frame.payload.layers().expect("GPU 动画面必须发布层图补丁");
        assert!(
            layers[0].transform_animated,
            "层变换轨道命中槽位时必须标记 GPU 层变换通道"
        );
        assert_eq!(
            layers[0].transform_slot(),
            slot,
            "transform_slot 指向调色板槽位"
        );
        assert_eq!(
            fixture.composer.take_cpu_evaluations(),
            0,
            "GPU 层变换通道禁止 CPU 求值"
        );

        fixture
            .composer
            .set_motion(Arc::new(crate::render::motion::MotionTable::default()));
        let idle = fixture.frame(Plan::Idle, false, &[]);
        let composed = fixture.compose(&idle);
        assert!(
            !composed
                .payload
                .layers()
                .expect("收敛帧必须发布未打补丁的层图一次")[0]
                .transform_animated,
            "动画收敛后层图必须回到 CPU 根常量通道（不得残留 GPU 表读取）"
        );
    }
}
