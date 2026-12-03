use std::{sync::Arc, time::Instant};

use smallvec::SmallVec;

use crate::{
    interaction::{Easing, MotionCurve, SpringKind},
    render::motion::{MotionBinding, MotionTable, MotionValue},
    window::WindowId,
};

pub(crate) struct MotionFrameData {
    pub window: WindowId,
    pub table: Arc<MotionTable>,
    pub generation: u64,
    pub seq: u64,
    pub now: Instant,
    pub time_base: Instant,
}

impl std::fmt::Debug for MotionFrameData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MotionFrameData")
            .field("window", &self.window)
            .field("generation", &self.generation)
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

pub(crate) fn time_base(now: Instant, table: &MotionTable) -> Instant {
    table
        .tracks()
        .iter()
        .map(|track| track.start)
        .fold(now, |base, start| base.min(start))
}

pub(crate) const MOTION_TRACK_KIND_ALPHA: u32 = 0;
pub(crate) const MOTION_TRACK_KIND_TRANSLATE: u32 = 1;
pub(crate) const MOTION_TRACK_KIND_SCALE: u32 = 2;
pub(crate) const MOTION_TRACK_KIND_LAYER_ALPHA: u32 = 3;
pub(crate) const MOTION_TRACK_KIND_LAYER_TRANSFORM: u32 = 4;

pub(crate) const MOTION_LAYER_CHANNEL_TRANSLATE: u32 = 0;
pub(crate) const MOTION_LAYER_CHANNEL_SCALE: u32 = 1;

pub(crate) const MOTION_CURVE_LINEAR: u32 = 0;
pub(crate) const MOTION_CURVE_EASE_OUT_CUBIC: u32 = 1;
pub(crate) const MOTION_CURVE_SPRING_UNDER_DAMPED: u32 = 2;
pub(crate) const MOTION_CURVE_SPRING_CRITICALLY_DAMPED: u32 = 3;
pub(crate) const MOTION_CURVE_SPRING_OVER_DAMPED: u32 = 4;

pub(crate) const MOTION_ALPHA_WEIGHT: u32 = 1;
pub(crate) const MOTION_ALPHA_LOCAL_WEIGHT: u32 = 2;
pub(crate) const MOTION_ALPHA_LINEAR_WEIGHT: u32 = 4;

pub(crate) const MOTION_TRACK_BYTES: usize = 96;
pub(crate) const MOTION_TRANSFORM_SLOT_BYTES: usize = 4;
pub(crate) const MOTION_ALPHA_PAIR_BYTES: usize = 16;
pub(crate) const MOTION_UPLOAD_SECTION_ALIGN: usize = 256;

pub(crate) const MOTION_REPORT_HEADER_BYTES: usize = 256;
pub(crate) const MOTION_REPORT_ENTRY_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerTransformSlot {
    pub slot: u32,
    pub offset: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GpuMotionTrack {
    pub from: [f32; 4],
    pub to: [f32; 4],
    pub start_ns: u64,
    pub duration_ns: u64,
    pub generation: u64,
    pub slot: u32,
    pub kind: u32,
    pub curve: u32,
    pub effect: u32,
    pub divisor: f32,
    pub channel: u32,
    pub spring: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GpuMotionAlphaPair {
    pub slot: u32,
    pub track: u32,
    pub weights: u32,
    pub pad: u32,
}

fn easing_code(easing: Easing) -> u32 {
    match easing {
        Easing::Linear => MOTION_CURVE_LINEAR,
        Easing::EaseOutCubic => MOTION_CURVE_EASE_OUT_CUBIC,
    }
}

fn spring_code(kind: SpringKind) -> u32 {
    match kind {
        SpringKind::UnderDamped => MOTION_CURVE_SPRING_UNDER_DAMPED,
        SpringKind::CriticallyDamped => MOTION_CURVE_SPRING_CRITICALLY_DAMPED,
        SpringKind::OverDamped => MOTION_CURVE_SPRING_OVER_DAMPED,
    }
}

fn curve_code(curve: MotionCurve) -> u32 {
    match curve {
        MotionCurve::Tween { easing, .. } => easing_code(easing),
        MotionCurve::Spring { spring, .. } => spring_code(spring.kind),
    }
}

fn spring_params(curve: MotionCurve) -> [f32; 4] {
    match curve {
        MotionCurve::Tween { .. } => [0.0; 4],
        MotionCurve::Spring { spring, .. } => [spring.a, spring.b, spring.c, spring.d],
    }
}

fn relative_ns(instant: Instant, base: Instant) -> u64 {
    u64::try_from(instant.saturating_duration_since(base).as_nanos()).unwrap_or(u64::MAX)
}

fn duration_ns(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

impl GpuMotionTrack {
    fn build(
        track: &crate::render::motion::MotionTrack,
        index: u32,
        generation: u64,
        base: Instant,
        layer_slots: &[LayerTransformSlot],
    ) -> Option<Self> {
        let mut built = Self {
            start_ns: relative_ns(track.start, base),
            duration_ns: duration_ns(track.curve.duration()),
            generation,
            curve: curve_code(track.curve),
            spring: spring_params(track.curve),
            ..Self::default()
        };
        match (&track.binding, track.value) {
            (
                MotionBinding::Alpha {
                    effect, divisor, ..
                },
                MotionValue::Scalar { from, to },
            ) => {
                built.from = [from, 0.0, 0.0, 0.0];
                built.to = [to, 0.0, 0.0, 0.0];
                built.slot = 0;
                built.kind = MOTION_TRACK_KIND_ALPHA;
                built.effect = *effect;
                built.divisor = *divisor;
                Some(built)
            }
            (MotionBinding::Translate { slot }, MotionValue::DevicePair { from, to }) => {
                built.from = [from[0], from[1], 0.0, 0.0];
                built.to = [to[0], to[1], 0.0, 0.0];
                built.slot = *slot;
                built.kind = MOTION_TRACK_KIND_TRANSLATE;
                let _ = index;
                Some(built)
            }
            (MotionBinding::Scale { slot }, MotionValue::ScalePair { from, to }) => {
                built.from = [from[0], from[1], 0.0, 0.0];
                built.to = [to[0], to[1], 0.0, 0.0];
                built.slot = *slot;
                built.kind = MOTION_TRACK_KIND_SCALE;
                Some(built)
            }
            (
                MotionBinding::LayerAlpha {
                    layer_slot, local, ..
                },
                MotionValue::Scalar { from, to },
            ) => {
                built.from = [from, 0.0, 0.0, 0.0];
                built.to = [to, 0.0, 0.0, 0.0];
                built.slot = *layer_slot;
                built.kind = MOTION_TRACK_KIND_LAYER_ALPHA;
                built.divisor = *local;
                Some(built)
            }
            (MotionBinding::LayerTranslate { slot }, MotionValue::DevicePair { from, to }) => {
                let offset = layer_offset(layer_slots, *slot)?;
                built.from = [from[0], from[1], 0.0, offset[0]];
                built.to = [to[0], to[1], 0.0, offset[1]];
                built.slot = *slot;
                built.kind = MOTION_TRACK_KIND_LAYER_TRANSFORM;
                built.channel = MOTION_LAYER_CHANNEL_TRANSLATE;
                Some(built)
            }
            (MotionBinding::LayerScale { slot }, MotionValue::ScalePair { from, to }) => {
                let offset = layer_offset(layer_slots, *slot)?;
                built.from = [from[0], from[1], 0.0, offset[0]];
                built.to = [to[0], to[1], 0.0, offset[1]];
                built.slot = *slot;
                built.kind = MOTION_TRACK_KIND_LAYER_TRANSFORM;
                built.channel = MOTION_LAYER_CHANNEL_SCALE;
                Some(built)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn finished_ns(&self) -> u64 {
        self.start_ns.saturating_add(self.duration_ns)
    }
}

fn layer_offset(layer_slots: &[LayerTransformSlot], slot: u32) -> Option<[f32; 2]> {
    layer_slots
        .iter()
        .find(|entry| entry.slot == slot)
        .map(|entry| entry.offset)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GpuMotionPlan {
    tracks: Vec<GpuMotionTrack>,
    transform_slots: Vec<u32>,
    alpha_pairs: Vec<GpuMotionAlphaPair>,
    generation: u64,
}

impl GpuMotionPlan {
    pub(crate) fn build(
        table: &MotionTable,
        time_base: Instant,
        layer_slots: &[LayerTransformSlot],
    ) -> Option<Self> {
        if table.is_empty() {
            return None;
        }
        let generation = table.generation();
        let mut tracks = Vec::with_capacity(table.tracks().len());
        let mut transform_slots: Vec<u32> = Vec::with_capacity(table.tracks().len());
        let mut alpha_pairs: Vec<GpuMotionAlphaPair> = Vec::with_capacity(table.tracks().len() * 2);
        for (index, track) in table.tracks().iter().enumerate() {
            let Some(built) = GpuMotionTrack::build(
                track,
                u32::try_from(index).unwrap_or(u32::MAX),
                generation,
                time_base,
                layer_slots,
            ) else {
                continue;
            };
            let track_index = u32::try_from(tracks.len()).unwrap_or(u32::MAX);
            if matches!(
                built.kind,
                MOTION_TRACK_KIND_TRANSLATE | MOTION_TRACK_KIND_SCALE
            ) && !transform_slots.contains(&built.slot)
            {
                transform_slots.push(built.slot);
            }
            if built.kind == MOTION_TRACK_KIND_ALPHA {
                let MotionBinding::Alpha {
                    alpha, linear_up, ..
                } = &track.binding
                else {
                    continue;
                };
                for slot in alpha.iter() {
                    alpha_pairs.push(GpuMotionAlphaPair {
                        slot: slot.saturating_add(1),
                        track: track_index,
                        weights: MOTION_ALPHA_WEIGHT,
                        pad: 0,
                    });
                }
                alpha_pairs.push(GpuMotionAlphaPair {
                    slot: built.effect.saturating_add(1),
                    track: track_index,
                    weights: MOTION_ALPHA_LOCAL_WEIGHT,
                    pad: 0,
                });
                for slot in linear_up.iter() {
                    alpha_pairs.push(GpuMotionAlphaPair {
                        slot: slot.saturating_add(1),
                        track: track_index,
                        weights: MOTION_ALPHA_LINEAR_WEIGHT,
                        pad: 0,
                    });
                }
            } else if built.kind == MOTION_TRACK_KIND_LAYER_ALPHA {
                let MotionBinding::LayerAlpha { alpha, .. } = &track.binding else {
                    continue;
                };
                for slot in alpha.iter() {
                    alpha_pairs.push(GpuMotionAlphaPair {
                        slot: slot.saturating_add(1),
                        track: track_index,
                        weights: MOTION_ALPHA_WEIGHT,
                        pad: 0,
                    });
                }
            }
            tracks.push(built);
        }
        if tracks.is_empty() {
            return None;
        }
        alpha_pairs.sort_by_key(|pair| (pair.slot, pair.track, pair.weights));
        Some(Self {
            tracks,
            transform_slots,
            alpha_pairs,
            generation,
        })
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn track_count(&self) -> u32 {
        u32::try_from(self.tracks.len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn transform_slot_count(&self) -> u32 {
        u32::try_from(self.transform_slots.len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn alpha_pair_count(&self) -> u32 {
        u32::try_from(self.alpha_pairs.len()).unwrap_or(u32::MAX)
    }

    #[cfg(test)]
    pub(crate) fn tracks(&self) -> &[GpuMotionTrack] {
        &self.tracks
    }

    #[cfg(test)]
    pub(crate) fn transform_slots(&self) -> &[u32] {
        &self.transform_slots
    }

    #[cfg(test)]
    pub(crate) fn alpha_pairs(&self) -> &[GpuMotionAlphaPair] {
        &self.alpha_pairs
    }

    pub(crate) fn section_offsets(&self) -> MotionUploadOffsets {
        let transform_offset = align_up(
            self.tracks.len().saturating_mul(MOTION_TRACK_BYTES),
            MOTION_UPLOAD_SECTION_ALIGN,
        );
        let alpha_offset = align_up(
            transform_offset.saturating_add(
                self.transform_slots
                    .len()
                    .saturating_mul(MOTION_TRANSFORM_SLOT_BYTES),
            ),
            MOTION_UPLOAD_SECTION_ALIGN,
        );
        let bytes = alpha_offset.saturating_add(
            self.alpha_pairs
                .len()
                .saturating_mul(MOTION_ALPHA_PAIR_BYTES),
        );
        MotionUploadOffsets {
            transform_slots: transform_offset,
            alpha_pairs: alpha_offset,
            bytes,
        }
    }

    pub(crate) fn upload(&self, destination: &mut [u8]) -> MotionUploadOffsets {
        let offsets = self.section_offsets();
        for (index, track) in self.tracks.iter().enumerate() {
            let start = index * MOTION_TRACK_BYTES;
            destination[start..start + MOTION_TRACK_BYTES].copy_from_slice(as_bytes(track));
        }
        let transform_start = offsets.transform_slots;
        for (index, slot) in self.transform_slots.iter().enumerate() {
            let start = transform_start + index * MOTION_TRANSFORM_SLOT_BYTES;
            destination[start..start + MOTION_TRANSFORM_SLOT_BYTES]
                .copy_from_slice(&slot.to_ne_bytes());
        }
        let alpha_start = offsets.alpha_pairs;
        for (index, pair) in self.alpha_pairs.iter().enumerate() {
            let start = alpha_start + index * MOTION_ALPHA_PAIR_BYTES;
            destination[start..start + MOTION_ALPHA_PAIR_BYTES]
                .copy_from_slice(as_pair_bytes(pair));
        }
        offsets
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MotionUploadOffsets {
    pub transform_slots: usize,
    pub alpha_pairs: usize,
    pub bytes: usize,
}

fn align_up(value: usize, align: usize) -> usize {
    value.div_ceil(align).saturating_mul(align)
}

fn as_bytes(track: &GpuMotionTrack) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            std::ptr::from_ref(track).cast::<u8>(),
            std::mem::size_of::<GpuMotionTrack>(),
        )
    }
}

fn as_pair_bytes(pair: &GpuMotionAlphaPair) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            std::ptr::from_ref(pair).cast::<u8>(),
            std::mem::size_of::<GpuMotionAlphaPair>(),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GpuMotionReport {
    pub done: bool,
    pub generation: u64,
    pub seq: u64,
    pub values: SmallVec<[(u32, f32); 4]>,
    pub layers: SmallVec<[(u32, f32); 4]>,
    pub translates: SmallVec<[(u32, [f32; 2]); 8]>,
    pub scales: SmallVec<[(u32, [f32; 2]); 8]>,
}

impl GpuMotionReport {
    #[cfg(test)]
    pub(crate) fn value_for(&self, effect: u32) -> Option<f32> {
        self.values
            .iter()
            .find(|(index, _)| *index == effect)
            .map(|(_, value)| *value)
    }

    #[cfg(test)]
    pub(crate) fn layer_value_for(&self, layer_slot: u32) -> Option<f32> {
        self.layers
            .iter()
            .find(|(index, _)| *index == layer_slot)
            .map(|(_, value)| *value)
    }

    #[cfg(test)]
    pub(crate) fn translate_for(&self, slot: u32) -> Option<[f32; 2]> {
        self.translates
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value)
    }

    #[cfg(test)]
    pub(crate) fn scale_for(&self, slot: u32) -> Option<[f32; 2]> {
        self.scales
            .iter()
            .find(|(index, _)| *index == slot)
            .map(|(_, value)| *value)
    }

    #[cfg(test)]
    pub(crate) fn decoded_bytes(&self) -> usize {
        MOTION_REPORT_HEADER_BYTES + self.entry_count().saturating_mul(MOTION_REPORT_ENTRY_BYTES)
    }

    #[cfg(test)]
    fn entry_count(&self) -> usize {
        self.values.len() + self.layers.len() + self.translates.len() + self.scales.len()
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < MOTION_REPORT_HEADER_BYTES {
            return None;
        }
        let track_count = u32::from_ne_bytes(bytes[0..4].try_into().ok()?) as usize;
        let done = u32::from_ne_bytes(bytes[4..8].try_into().ok()?) != 0;
        let generation = u64::from(u32::from_ne_bytes(bytes[8..12].try_into().ok()?))
            | (u64::from(u32::from_ne_bytes(bytes[12..16].try_into().ok()?)) << 32);
        let seq = u64::from(u32::from_ne_bytes(bytes[16..20].try_into().ok()?))
            | (u64::from(u32::from_ne_bytes(bytes[20..24].try_into().ok()?)) << 32);
        let needed = MOTION_REPORT_HEADER_BYTES
            .saturating_add(track_count.saturating_mul(MOTION_REPORT_ENTRY_BYTES));
        if bytes.len() < needed {
            return None;
        }
        let mut report = Self {
            done,
            generation,
            seq,
            values: SmallVec::new(),
            layers: SmallVec::new(),
            translates: SmallVec::new(),
            scales: SmallVec::new(),
        };
        for index in 0..track_count {
            let start = MOTION_REPORT_HEADER_BYTES + index * MOTION_REPORT_ENTRY_BYTES;
            let entry = &bytes[start..start + MOTION_REPORT_ENTRY_BYTES];
            let value: [f32; 4] = [
                f32::from_ne_bytes(entry[0..4].try_into().ok()?),
                f32::from_ne_bytes(entry[4..8].try_into().ok()?),
                f32::from_ne_bytes(entry[8..12].try_into().ok()?),
                f32::from_ne_bytes(entry[12..16].try_into().ok()?),
            ];
            let slot = u32::from_ne_bytes(entry[16..20].try_into().ok()?);
            let kind = u32::from_ne_bytes(entry[20..24].try_into().ok()?);
            let channel = u32::from_ne_bytes(entry[24..28].try_into().ok()?);
            match kind {
                MOTION_TRACK_KIND_ALPHA => report.values.push((slot, value[0])),
                MOTION_TRACK_KIND_LAYER_ALPHA => report.layers.push((slot, value[0])),
                MOTION_TRACK_KIND_TRANSLATE => report.translates.push((slot, [value[0], value[1]])),
                MOTION_TRACK_KIND_SCALE => report.scales.push((slot, [value[0], value[1]])),
                MOTION_TRACK_KIND_LAYER_TRANSFORM => {
                    if channel == MOTION_LAYER_CHANNEL_TRANSLATE {
                        report.translates.push((slot, [value[0], value[1]]));
                    } else {
                        report.scales.push((slot, [value[0], value[1]]));
                    }
                }
                _ => {}
            }
        }
        Some(report)
    }

    #[cfg(test)]
    pub(crate) fn encode(&self, bytes: &mut [u8]) -> Option<()> {
        let track_count = u32::try_from(self.entry_count()).ok()?;
        let needed = self.decoded_bytes();
        if bytes.len() < needed {
            return None;
        }
        bytes[0..4].copy_from_slice(&track_count.to_ne_bytes());
        let done = u32::from(self.done);
        bytes[4..8].copy_from_slice(&done.to_ne_bytes());
        bytes[8..12].copy_from_slice(&(self.generation as u32).to_ne_bytes());
        bytes[12..16].copy_from_slice(&((self.generation >> 32) as u32).to_ne_bytes());
        bytes[16..20].copy_from_slice(&(self.seq as u32).to_ne_bytes());
        bytes[20..24].copy_from_slice(&((self.seq >> 32) as u32).to_ne_bytes());
        let mut index = 0usize;
        let mut write = |slot: u32, kind: u32, value: [f32; 4], bytes: &mut [u8]| {
            let start = MOTION_REPORT_HEADER_BYTES + index * MOTION_REPORT_ENTRY_BYTES;
            let entry = &mut bytes[start..start + MOTION_REPORT_ENTRY_BYTES];
            for (offset, component) in value.iter().enumerate() {
                entry[offset * 4..offset * 4 + 4].copy_from_slice(&component.to_ne_bytes());
            }
            entry[16..20].copy_from_slice(&slot.to_ne_bytes());
            entry[20..24].copy_from_slice(&kind.to_ne_bytes());
            entry[24..28].fill(0);
            entry[28..32].fill(0);
            index += 1;
        };
        for (slot, value) in self.values.iter() {
            write(
                *slot,
                MOTION_TRACK_KIND_ALPHA,
                [*value, 0.0, 0.0, 0.0],
                bytes,
            );
        }
        for (slot, value) in self.layers.iter() {
            write(
                *slot,
                MOTION_TRACK_KIND_LAYER_ALPHA,
                [*value, 0.0, 0.0, 0.0],
                bytes,
            );
        }
        for (slot, value) in self.translates.iter() {
            write(
                *slot,
                MOTION_TRACK_KIND_TRANSLATE,
                [value[0], value[1], 0.0, 0.0],
                bytes,
            );
        }
        for (slot, value) in self.scales.iter() {
            write(
                *slot,
                MOTION_TRACK_KIND_SCALE,
                [value[0], value[1], 0.0, 0.0],
                bytes,
            );
        }
        Some(())
    }
}

#[cfg(test)]
pub(crate) fn sample_scalar(track: &GpuMotionTrack, now_ns: u64) -> f32 {
    lerp_sample(track.from[0], track.to[0], curve_progress(track, now_ns))
}

#[cfg(test)]
pub(crate) fn sample_scale(track: &GpuMotionTrack, now_ns: u64) -> [f32; 2] {
    let progress = curve_progress(track, now_ns);
    [
        lerp_sample(track.from[0], track.to[0], progress).max(0.0),
        lerp_sample(track.from[1], track.to[1], progress).max(0.0),
    ]
}

#[cfg(test)]
pub(crate) fn sample_pair(track: &GpuMotionTrack, now_ns: u64) -> [f32; 2] {
    let progress = curve_progress(track, now_ns);
    [
        lerp_sample(track.from[0], track.to[0], progress).round(),
        lerp_sample(track.from[1], track.to[1], progress).round(),
    ]
}

#[cfg(test)]
pub(crate) fn curve_progress(track: &GpuMotionTrack, now_ns: u64) -> f32 {
    if track.curve < MOTION_CURVE_SPRING_UNDER_DAMPED {
        return easing_sample(track.curve, progress_ns(track, now_ns));
    }
    if now_ns <= track.start_ns {
        return 0.0;
    }
    if now_ns >= track.start_ns.saturating_add(track.duration_ns) {
        return 1.0;
    }
    spring_sample(
        track.curve,
        track.spring,
        elapsed_seconds(now_ns - track.start_ns),
    )
}

#[cfg(test)]
pub(crate) fn spring_sample(curve: u32, spring: [f32; 4], seconds: f32) -> f32 {
    if curve == MOTION_CURVE_SPRING_UNDER_DAMPED {
        let phase = spring[1] * seconds;
        return 1.0 - (-spring[0] * seconds).exp() * (phase.cos() + spring[2] * phase.sin());
    }
    if curve == MOTION_CURVE_SPRING_CRITICALLY_DAMPED {
        let unit = spring[0] * seconds;
        return 1.0 - (-unit).exp() * (1.0 + unit);
    }
    1.0 - (spring[0] * (spring[1] * seconds).exp() + spring[2] * (spring[3] * seconds).exp())
}

#[cfg(test)]
pub(crate) fn elapsed_seconds(nanos: u64) -> f32 {
    let low = nanos as u32;
    let high = (nanos >> 32) as u32;
    low as f32 / 1_000_000_000.0 + high as f32 * 4.294_967
}

#[cfg(test)]
pub(crate) fn progress_ns(track: &GpuMotionTrack, now_ns: u64) -> f32 {
    let total = track.duration_ns as f64 / 1_000_000_000.0;
    if total <= 0.0 {
        return 1.0;
    }
    let elapsed = now_ns.saturating_sub(track.start_ns) as f64 / 1_000_000_000.0;
    (elapsed / total).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
pub(crate) fn easing_sample(code: u32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        return 1.0;
    }
    match code {
        MOTION_CURVE_EASE_OUT_CUBIC => {
            let inverse = 1.0 - t;
            1.0 - inverse * inverse * inverse
        }
        _ => t,
    }
}

#[cfg(test)]
pub(crate) fn lerp_sample(from: f32, to: f32, t: f32) -> f32 {
    if t == 1.0 {
        return to;
    }
    from + (to - from) * t
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{
        GpuMotionPlan, GpuMotionReport, MOTION_ALPHA_LINEAR_WEIGHT, MOTION_ALPHA_LOCAL_WEIGHT,
        MOTION_ALPHA_WEIGHT, MOTION_REPORT_ENTRY_BYTES, MOTION_TRACK_BYTES,
        MOTION_TRANSFORM_SLOT_BYTES,
    };
    use crate::{
        interaction::Easing,
        render::motion::{MotionBinding, MotionTable, MotionTrack, MotionValue},
    };

    fn alpha_track(start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Alpha {
                effect: 3,
                local: 1.0,
                divisor: 1.0,
                alpha: Arc::from([3u32, 4]),
                linear_up: Arc::from([5u32]),
            },
            value: MotionValue::Scalar {
                from: 1.0,
                to: 0.25,
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }
    }

    fn translate_track(slot: u32, start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Translate { slot },
            value: MotionValue::DevicePair {
                from: [0.0, 10.0],
                to: [40.0, 30.0],
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::EaseOutCubic,
            },
        }
    }

    fn scale_track(slot: u32, start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Scale { slot },
            value: MotionValue::ScalePair {
                from: [1.0, 1.0],
                to: [2.0, 2.0],
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(80),
                easing: Easing::Linear,
            },
        }
    }

    #[test]
    fn a_layer_transform_track_carries_the_layer_offset_and_reports_its_channel() {
        let start = Instant::now();
        let slots = [super::LayerTransformSlot {
            slot: 6,
            offset: [12.0, -4.0],
        }];
        let table = MotionTable::new(
            vec![
                MotionTrack {
                    binding: MotionBinding::LayerTranslate { slot: 6 },
                    value: MotionValue::DevicePair {
                        from: [0.0, 0.0],
                        to: [40.0, 20.0],
                    },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(100),
                        easing: Easing::Linear,
                    },
                },
                MotionTrack {
                    binding: MotionBinding::LayerScale { slot: 6 },
                    value: MotionValue::ScalePair {
                        from: [1.0, 1.0],
                        to: [2.0, 3.0],
                    },
                    start,
                    curve: crate::interaction::MotionCurve::Tween {
                        duration: Duration::from_millis(100),
                        easing: Easing::Linear,
                    },
                },
            ],
            61,
        );
        let plan = GpuMotionPlan::build(&table, start, &slots).expect("plan");
        assert_eq!(plan.track_count(), 2);
        let tracks = plan.tracks();
        assert!(
            tracks
                .iter()
                .all(|track| track.kind == super::MOTION_TRACK_KIND_LAYER_TRANSFORM)
        );
        assert!(
            plan.transform_slots().is_empty(),
            "层变换轨道只写层变换表，不得进逐图元调色板槽位"
        );
        let translate = &tracks[0];
        assert_eq!(translate.slot, 6);
        assert_eq!(translate.channel, super::MOTION_LAYER_CHANNEL_TRANSLATE);
        assert_eq!(translate.from[3], 12.0, "夹带层复合偏移 X（GPU 枢轴补偿）");
        assert_eq!(translate.to[3], -4.0, "夹带层复合偏移 Y（GPU 枢轴补偿）");
        let scale = &tracks[1];
        assert_eq!(scale.channel, super::MOTION_LAYER_CHANNEL_SCALE);
        assert_eq!(scale.from[0], 1.0);
        assert_eq!(scale.to[0], 2.0);
        assert_eq!(scale.to[1], 3.0, "层缩放轨道的 sx/sy 必须逐轴进 from/to");
        assert_eq!(scale.from[3], 12.0);
        assert!(
            GpuMotionPlan::build(&table, start, &[]).is_none(),
            "没有层偏移常量的轨道不得生成计划（层变换表无法写）"
        );
    }

    #[test]
    fn layer_transform_reports_split_into_the_translate_and_scale_channels() {
        let mut report = GpuMotionReport {
            done: true,
            generation: 3,
            seq: 4,
            ..GpuMotionReport::default()
        };
        report.translates.push((6, [18.0, 2.0]));
        report.scales.push((6, [1.5, 2.5]));
        assert_eq!(report.translate_for(6), Some([18.0, 2.0]));
        assert_eq!(report.scale_for(6), Some([1.5, 2.5]));
    }

    #[test]
    fn a_layer_alpha_track_plans_the_factor_and_scales_the_palette_alpha_slots() {
        let start = Instant::now();
        let table = MotionTable::new(
            vec![MotionTrack {
                binding: MotionBinding::LayerAlpha {
                    layer_slot: 4,
                    alpha: Arc::from([3u32, 7]),
                    local: 0.5,
                },
                value: MotionValue::Scalar {
                    from: 0.5,
                    to: 0.25,
                },
                start,
                curve: crate::interaction::MotionCurve::Tween {
                    duration: Duration::from_millis(400),
                    easing: Easing::Linear,
                },
            }],
            51,
        );
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("plan");
        let tracks = plan.tracks();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].kind, super::MOTION_TRACK_KIND_LAYER_ALPHA);
        assert_eq!(tracks[0].slot, 4, "轨道槽位就是 layer α 表槽位");
        assert_eq!(tracks[0].divisor, 0.5, "倍率分母是交棒瞬间的动画通道 α");
        let pairs = plan.alpha_pairs();
        assert!(
            pairs.iter().all(|pair| pair.weights == MOTION_ALPHA_WEIGHT),
            "layer 轨道的调色板 α 只缩放累乘分量（层 pass 关闭的回退路径）"
        );
        assert_eq!(
            pairs.iter().map(|pair| pair.slot).collect::<Vec<_>>(),
            vec![4, 8],
            "α 槽位 = effect 索引 + 1，按槽位稳定排序"
        );
        let mut report = GpuMotionReport {
            done: false,
            generation: 51,
            seq: 3,
            ..GpuMotionReport::default()
        };
        report.layers.push((4, 0.375));
        report.values.push((4, 0.9));
        assert_eq!(
            report.layer_value_for(4),
            Some(0.375),
            "layer α 报告键与调色板 α 报告键不共用命名空间"
        );
        assert_eq!(report.value_for(4), Some(0.9));
    }

    #[test]
    fn the_gpu_layout_matches_the_pipeline_strides() {
        assert_eq!(
            std::mem::size_of::<super::GpuMotionTrack>(),
            MOTION_TRACK_BYTES
        );
        assert_eq!(
            std::mem::size_of::<super::GpuMotionAlphaPair>(),
            super::MOTION_ALPHA_PAIR_BYTES
        );
        assert_eq!(MOTION_TRANSFORM_SLOT_BYTES, 4);
        assert_eq!(MOTION_REPORT_ENTRY_BYTES, 32);
        assert_eq!(super::MOTION_REPORT_HEADER_BYTES, 256);
    }

    #[test]
    fn a_plan_carries_every_binding_with_sorted_alpha_pairs() {
        let start = Instant::now();
        let table = MotionTable::new(
            vec![
                alpha_track(start),
                translate_track(7, start),
                scale_track(9, start),
            ],
            41,
        );
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("plan");
        assert_eq!(plan.generation(), 41);
        assert_eq!(plan.track_count(), 3);
        assert_eq!(plan.transform_slots(), &[7, 9]);
        let pairs: Vec<(u32, u32, u32)> = plan
            .alpha_pairs()
            .iter()
            .map(|pair| (pair.slot, pair.track, pair.weights))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (4, 0, MOTION_ALPHA_WEIGHT),
                (4, 0, MOTION_ALPHA_LOCAL_WEIGHT),
                (5, 0, MOTION_ALPHA_WEIGHT),
                (6, 0, MOTION_ALPHA_LINEAR_WEIGHT),
            ],
            "α 对必须按槽位稳定排序（effect + 1 偏移，0 是恒等哨兵），y 权重覆盖 effect 自身与 linear_up 后代"
        );
        let translate = &plan.tracks()[1];
        assert_eq!(translate.slot, 7);
        assert_eq!(translate.from, [0.0, 10.0, 0.0, 0.0]);
        assert_eq!(translate.to, [40.0, 30.0, 0.0, 0.0]);
        assert_eq!(translate.curve, super::MOTION_CURVE_EASE_OUT_CUBIC);
        let scale = &plan.tracks()[2];
        assert_eq!(scale.slot, 9);
        assert_eq!(scale.from[0], 1.0);
        assert_eq!(scale.to[0], 2.0);
        assert_eq!(scale.curve, super::MOTION_CURVE_LINEAR);
        let alpha = &plan.tracks()[0];
        assert_eq!(alpha.effect, 3);
        assert_eq!(alpha.divisor, 1.0);
        assert_eq!(alpha.generation, 41);
    }

    #[test]
    fn the_upload_layout_is_section_aligned_and_round_trips() {
        let start = Instant::now();
        let table = MotionTable::new(vec![alpha_track(start), translate_track(7, start)], 5);
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("plan");
        let offsets = plan.section_offsets();
        assert_eq!(
            offsets.transform_slots % super::MOTION_UPLOAD_SECTION_ALIGN,
            0
        );
        assert_eq!(offsets.alpha_pairs % super::MOTION_UPLOAD_SECTION_ALIGN, 0);
        let mut bytes = vec![0u8; offsets.bytes];
        assert_eq!(plan.upload(&mut bytes), offsets);
        let slot = u32::from_ne_bytes(
            bytes[offsets.transform_slots..offsets.transform_slots + 4]
                .try_into()
                .expect("slot"),
        );
        assert_eq!(slot, 7);
        let pair = &bytes[offsets.alpha_pairs..offsets.alpha_pairs + 16];
        assert_eq!(
            u32::from_ne_bytes(pair[0..4].try_into().expect("pair slot")),
            4
        );
        assert_eq!(
            u32::from_ne_bytes(pair[4..8].try_into().expect("pair track")),
            0
        );
    }

    #[test]
    fn an_empty_table_builds_no_plan() {
        assert!(GpuMotionPlan::build(&MotionTable::default(), Instant::now(), &[]).is_none());
    }

    #[test]
    fn the_cpu_reference_curve_matches_the_table_endpoints() {
        let start = Instant::now();
        let table = MotionTable::new(vec![translate_track(7, start)], 2);
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("plan");
        let track = plan.tracks()[0];
        assert_eq!(super::sample_pair(&track, track.start_ns), [0.0, 10.0]);
        assert_eq!(
            super::sample_pair(&track, track.finished_ns()),
            [40.0, 30.0]
        );
        assert_eq!(
            super::sample_scalar(&plan.tracks()[0], 0),
            0.0,
            "翻译轨道没有标量样本"
        );
    }

    #[test]
    fn reports_round_trip_through_the_readback_layout() {
        let mut report = GpuMotionReport {
            done: true,
            generation: 0x1_0000_0007,
            seq: 0x2_0000_0009,
            ..GpuMotionReport::default()
        };
        report.values.push((3, 0.5));
        report.translates.push((7, [12.0, -4.0]));
        report.scales.push((9, [1.5, 2.5]));
        let mut bytes = vec![0u8; report.decoded_bytes()];
        report.encode(&mut bytes).expect("encode");
        let decoded = GpuMotionReport::decode(&bytes).expect("decode");
        assert_eq!(decoded, report);
        assert_eq!(decoded.value_for(3), Some(0.5));
        assert_eq!(decoded.translate_for(7), Some([12.0, -4.0]));
        assert_eq!(decoded.scale_for(9), Some([1.5, 2.5]));
    }

    #[test]
    fn a_truncated_report_is_rejected_instead_of_misread() {
        let report = GpuMotionReport {
            done: false,
            generation: 1,
            seq: 2,
            ..GpuMotionReport::default()
        };
        let mut bytes = vec![0u8; report.decoded_bytes()];
        report.encode(&mut bytes).expect("encode");
        assert!(GpuMotionReport::decode(&bytes[..8]).is_none());
        assert!(GpuMotionReport::decode(&bytes[..bytes.len() - 1]).is_none());
    }
}

#[cfg(test)]
mod spring_tests {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    use super::{
        GpuMotionPlan, MOTION_CURVE_SPRING_CRITICALLY_DAMPED, MOTION_CURVE_SPRING_OVER_DAMPED,
        MOTION_CURVE_SPRING_UNDER_DAMPED, MotionValue, sample_scale,
    };
    use crate::{
        interaction::{AnimationSpec, MotionCurve, Spring},
        render::motion::{MotionBinding, MotionSample, MotionTable, MotionTrack},
    };

    const FRACTIONS: [u32; 5] = [0, 25, 50, 75, 100];

    fn ulp_distance(left: f32, right: f32) -> u32 {
        let left = left.to_bits() as i64;
        let right = right.to_bits() as i64;
        left.abs_diff(right) as u32
    }

    fn spring(stiffness: f32, damping: f32, mass: f32) -> Spring {
        Spring::new(stiffness, damping, mass).expect("合法 spring 参数")
    }

    fn spring_table(spring: Spring, start: Instant) -> Arc<MotionTable> {
        let spec = AnimationSpec::spring(spring);
        Arc::new(MotionTable::new(
            vec![MotionTrack {
                binding: MotionBinding::Scale { slot: 4 },
                value: MotionValue::ScalePair {
                    from: [0.25, 0.5],
                    to: [1.75, 2.5],
                },
                start,
                curve: spec.curve(),
            }],
            7,
        ))
    }

    fn cpu_scale(table: &MotionTable, now: Instant) -> [f32; 2] {
        let sample = table.tracks()[0].sample_at(now);
        match sample {
            MotionSample::ScalePair(value) => value,
            MotionSample::Scalar(_) | MotionSample::DevicePair(_) => {
                panic!("缩放轨道必须返回逐轴样本")
            }
        }
    }

    fn assert_curve_matches_gpu(spring: Spring, expected_code: u32) {
        let start = Instant::now();
        let table = spring_table(spring, start);
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("spring 计划");
        let gpu = plan.tracks()[0];
        assert_eq!(gpu.curve, expected_code, "曲线码必须落在对应阻尼分支");
        assert_ne!(gpu.spring, [0.0; 4], "spring 参数必须进 GPU 轨道布局");
        let duration = spring.settle_duration();
        assert_eq!(
            gpu.duration_ns,
            u64::try_from(duration.as_nanos()).expect("ns"),
            "GPU 轨道的时长是 settle clamp"
        );
        for fraction in FRACTIONS {
            let elapsed = duration.mul_f64(f64::from(fraction) / 100.0);
            let now = start + elapsed;
            let now_ns = u64::try_from(elapsed.as_nanos()).expect("ns");
            let cpu = cpu_scale(&table, now);
            let gpu_value = sample_scale(&gpu, now_ns);
            for axis in 0..2 {
                let distance = ulp_distance(cpu[axis], gpu_value[axis]);
                assert_eq!(
                    cpu[axis].to_bits(),
                    gpu_value[axis].to_bits(),
                    "{fraction}% 处 CPU 权威值与 GPU 轨道求值必须逐位相同（axis={axis}, ulp={distance}）"
                );
            }
        }
        assert_eq!(
            sample_scale(&gpu, 0),
            [0.25, 0.5],
            "0% 必须精确等于 from（零初速，逐轴）"
        );
        assert_eq!(
            sample_scale(&gpu, u64::try_from(duration.as_nanos()).expect("ns")),
            [1.75, 2.5],
            "100% 必须精确等于 to（settle clamp，逐轴）"
        );
    }

    #[test]
    fn the_underdamped_spring_curve_matches_between_cpu_and_gpu() {
        assert_curve_matches_gpu(spring(220.0, 26.0, 1.0), MOTION_CURVE_SPRING_UNDER_DAMPED);
    }

    #[test]
    fn the_critical_spring_curve_matches_between_cpu_and_gpu() {
        assert_curve_matches_gpu(
            spring(100.0, 20.0, 1.0),
            MOTION_CURVE_SPRING_CRITICALLY_DAMPED,
        );
    }

    #[test]
    fn the_overdamped_spring_curve_matches_between_cpu_and_gpu() {
        assert_curve_matches_gpu(spring(100.0, 40.0, 1.0), MOTION_CURVE_SPRING_OVER_DAMPED);
    }

    #[test]
    fn the_gpu_track_carries_the_analytic_coefficients_for_each_regime() {
        for (spring, code) in [
            (spring(220.0, 26.0, 1.0), MOTION_CURVE_SPRING_UNDER_DAMPED),
            (
                spring(100.0, 20.0, 1.0),
                MOTION_CURVE_SPRING_CRITICALLY_DAMPED,
            ),
            (spring(100.0, 40.0, 1.0), MOTION_CURVE_SPRING_OVER_DAMPED),
        ] {
            let start = Instant::now();
            let table = spring_table(spring, start);
            let plan = GpuMotionPlan::build(&table, start, &[]).expect("spring 计划");
            let MotionCurve::Spring {
                spring: expected, ..
            } = AnimationSpec::spring(spring).curve()
            else {
                panic!("spring 规格必须求值为 spring 曲线");
            };
            assert_eq!(plan.tracks()[0].curve, code);
            assert_eq!(
                plan.tracks()[0].spring,
                [expected.a, expected.b, expected.c, expected.d],
                "CPU 解析解系数必须逐位进 GPU 轨道（三端求值同源）"
            );
        }
    }

    #[test]
    fn a_scale_track_clamps_spring_overshoot_to_zero_instead_of_going_negative() {
        let start = Instant::now();
        let spring = spring(220.0, 10.0, 1.0);
        let spec = AnimationSpec::spring(spring);
        let table = Arc::new(MotionTable::new(
            vec![MotionTrack {
                binding: MotionBinding::Scale { slot: 4 },
                value: MotionValue::ScalePair {
                    from: [1.0, 1.0],
                    to: [0.0, 0.0],
                },
                start,
                curve: spec.curve(),
            }],
            9,
        ));
        let plan = GpuMotionPlan::build(&table, start, &[]).expect("spring 计划");
        let gpu = plan.tracks()[0];
        let settle = spring.settle_duration();
        let mut overshoot_frames = 0usize;
        for step in 0..=64u32 {
            let elapsed = settle.mul_f64(f64::from(step) / 64.0);
            let now = start + elapsed;
            let cpu = cpu_scale(&table, now);
            let gpu_value = sample_scale(&gpu, u64::try_from(elapsed.as_nanos()).expect("ns"));
            assert_eq!(
                cpu[0].to_bits(),
                gpu_value[0].to_bits(),
                "{step}/64 处 CPU 权威与 GPU 轨道求值的 sx 必须逐位相同"
            );
            assert_eq!(
                cpu[1].to_bits(),
                gpu_value[1].to_bits(),
                "{step}/64 处 CPU 权威与 GPU 轨道求值的 sy 必须逐位相同"
            );
            assert!(
                gpu_value[0] >= 0.0 && gpu_value[1] >= 0.0,
                "GPU 轨道求值不得为负 scale：{step}/64 {gpu_value:?}"
            );
            if table.tracks()[0].curve.sample(elapsed) > 1.0 {
                overshoot_frames += 1;
                assert_eq!(gpu_value, [0.0, 0.0], "越过目标的帧必须收口到 0：{step}/64");
            }
        }
        assert!(
            overshoot_frames > 0,
            "前置条件：采样必须覆盖欠阻尼 spring 的过冲段"
        );
        assert_eq!(
            sample_scale(&gpu, u64::try_from(settle.as_nanos()).expect("ns")),
            [0.0, 0.0],
            "settle 必须精确落在 0"
        );
    }

    #[test]
    fn a_spring_track_finishes_at_its_settle_clamp_not_at_the_first_zero_crossing() {
        let start = Instant::now();
        let spring = spring(220.0, 26.0, 1.0);
        let table = spring_table(spring, start);
        let settle = spring.settle_duration();
        assert!(table.tracks()[0].finished_at(start + settle));
        assert!(!table.tracks()[0].finished_at(start + settle - Duration::from_nanos(1)));
        let evaluation = table.evaluate(start + settle);
        assert!(!evaluation.active, "settle 之后轨道不再活动");
        assert_eq!(evaluation.scale_for(4), Some([1.75, 2.5]));
    }
}
