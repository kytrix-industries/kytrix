use std::{sync::Arc, time::Instant};

use smallvec::SmallVec;

use crate::interaction::{MotionCurve, animation as anim};

pub(crate) const MOTION_EPOCH_BASE: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColorChannel {
    Fill,
    Border,
    Foreground,
}

impl ColorChannel {
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Fill => 0,
            Self::Border => 1,
            Self::Foreground => 2,
        }
    }

    pub(crate) const PALETTE_OFFSET: usize = 2;

    pub(crate) const fn palette_offset(self) -> usize {
        Self::PALETTE_OFFSET + self.index() * 2
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MotionBinding {
    Alpha {
        effect: u32,
        local: f32,
        divisor: f32,
        alpha: Arc<[u32]>,
        linear_up: Arc<[u32]>,
    },
    LayerAlpha {
        layer_slot: u32,
        alpha: Arc<[u32]>,
        local: f32,
    },
    Translate {
        slot: u32,
    },
    Scale {
        slot: u32,
    },
    Rotate {
        slot: u32,
    },
    Color {
        slot: u32,
        generation: u32,
        channel: ColorChannel,
    },
    LayerTranslate {
        slot: u32,
    },
    LayerScale {
        slot: u32,
    },
}

impl MotionBinding {
    #[cfg(test)]
    pub(crate) fn effect(&self) -> Option<u32> {
        match self {
            Self::Alpha { effect, .. } => Some(*effect),
            Self::LayerAlpha { .. }
            | Self::Translate { .. }
            | Self::Scale { .. }
            | Self::Rotate { .. }
            | Self::Color { .. }
            | Self::LayerTranslate { .. }
            | Self::LayerScale { .. } => None,
        }
    }

    pub(crate) fn color_slot(&self) -> Option<(u32, u32)> {
        match self {
            Self::Color {
                slot, generation, ..
            } => Some((*slot, *generation)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MotionValue {
    Scalar { from: f32, to: f32 },
    DevicePair { from: [f32; 2], to: [f32; 2] },
    ScalePair { from: [f32; 2], to: [f32; 2] },
    Rotation { from: f32, to: f32, pivot: [f32; 2] },
    Color { channel: ColorChannel, to: [f32; 4] },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MotionSample {
    Scalar(f32),
    DevicePair([f32; 2]),
    ScalePair([f32; 2]),
    Rotation {
        angle: f32,
        pivot: [f32; 2],
    },
    Color {
        channel: ColorChannel,
        mul: f32,
        add: [f32; 4],
    },
}

pub(crate) fn scale_sample(from: f32, to: f32, progress: f32) -> f32 {
    anim::curve_lerp(from, to, progress).max(0.0)
}

impl MotionValue {
    fn sample(self, progress: f32) -> MotionSample {
        match self {
            Self::Scalar { from, to } => MotionSample::Scalar(anim::curve_lerp(from, to, progress)),
            Self::DevicePair { from, to } => MotionSample::DevicePair([
                anim::curve_lerp(from[0], to[0], progress).round(),
                anim::curve_lerp(from[1], to[1], progress).round(),
            ]),
            Self::ScalePair { from, to } => MotionSample::ScalePair([
                scale_sample(from[0], to[0], progress),
                scale_sample(from[1], to[1], progress),
            ]),
            Self::Rotation { from, to, pivot } => MotionSample::Rotation {
                angle: anim::curve_lerp(from, to, progress),
                pivot,
            },
            Self::Color { channel, to } => {
                let progress = progress.clamp(0.0, 1.0);
                MotionSample::Color {
                    channel,
                    mul: 1.0 - progress,
                    add: [
                        to[0] * progress,
                        to[1] * progress,
                        to[2] * progress,
                        to[3] * progress,
                    ],
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MotionTrack {
    pub binding: MotionBinding,
    pub value: MotionValue,
    pub start: Instant,
    pub curve: MotionCurve,
}

fn curve_value(now: Instant, start: Instant, curve: MotionCurve) -> f32 {
    curve.sample(now.saturating_duration_since(start))
}

impl MotionTrack {
    pub(crate) fn sample_at(&self, now: Instant) -> MotionSample {
        self.value.sample(curve_value(now, self.start, self.curve))
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.curve.duration()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MotionTable {
    tracks: Arc<[MotionTrack]>,
}

impl MotionTable {
    pub(crate) fn new(tracks: Vec<MotionTrack>) -> Self {
        Self {
            tracks: Arc::from(tracks),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn value_for(&self, effect: u32, now: Instant) -> Option<f32> {
        self.tracks.iter().find_map(|track| {
            if track.binding.effect() != Some(effect) {
                return None;
            }
            match track.sample_at(now) {
                MotionSample::Scalar(value) => Some(value),
                MotionSample::DevicePair(_)
                | MotionSample::ScalePair(_)
                | MotionSample::Rotation { .. }
                | MotionSample::Color { .. } => None,
            }
        })
    }

    pub(crate) fn evaluate(&self, now: Instant) -> MotionEvaluation {
        let mut evaluation = MotionEvaluation::default();
        for track in self.tracks.iter() {
            let sample = track.sample_at(now);
            let active = !track.finished_at(now) || now <= track.start;
            match (&track.binding, sample) {
                (
                    MotionBinding::Alpha {
                        effect,
                        local,
                        divisor,
                        alpha,
                        linear_up,
                    },
                    MotionSample::Scalar(value),
                ) => {
                    let factor = value / divisor;
                    evaluation.values.push((*effect, value));
                    evaluation.local.push((*effect, local * factor));
                    for slot in alpha.iter() {
                        evaluation.alpha_factor.push((*slot, factor));
                    }
                    for slot in linear_up.iter() {
                        evaluation.linear_up_factor.push((*slot, factor));
                    }
                }
                (
                    MotionBinding::LayerAlpha {
                        layer_slot,
                        alpha,
                        local,
                    },
                    MotionSample::Scalar(value),
                ) => {
                    let factor = value / local;
                    evaluation.layer_alpha.push((*layer_slot, factor));
                    for slot in alpha.iter() {
                        evaluation.alpha_factor.push((*slot, factor));
                    }
                }
                (MotionBinding::Translate { slot }, MotionSample::DevicePair(value))
                | (MotionBinding::LayerTranslate { slot }, MotionSample::DevicePair(value)) => {
                    evaluation.translates.push((*slot, value));
                }
                (MotionBinding::Scale { slot }, MotionSample::ScalePair(value))
                | (MotionBinding::LayerScale { slot }, MotionSample::ScalePair(value)) => {
                    evaluation.scales.push((*slot, value));
                }
                (MotionBinding::Rotate { slot }, MotionSample::Rotation { angle, pivot }) => {
                    evaluation.rotations.push((*slot, angle, pivot));
                }
                (
                    MotionBinding::Color { slot, channel, .. },
                    MotionSample::Color {
                        channel: sampled,
                        mul,
                        add,
                    },
                ) if *channel == sampled => {
                    evaluation.colors.push((*slot, *channel, mul, add));
                }
                _ => {}
            }
            evaluation.active |= active;
        }
        evaluation
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionEvaluation {
    pub values: SmallVec<[(u32, f32); 4]>,
    pub translates: SmallVec<[(u32, [f32; 2]); 8]>,
    pub scales: SmallVec<[(u32, [f32; 2]); 8]>,
    pub rotations: SmallVec<[(u32, f32, [f32; 2]); 8]>,
    pub colors: SmallVec<[(u32, ColorChannel, f32, [f32; 4]); 8]>,
    pub alpha_factor: SmallVec<[(u32, f32); 8]>,
    pub local: SmallVec<[(u32, f32); 8]>,
    pub linear_up_factor: SmallVec<[(u32, f32); 8]>,
    pub layer_alpha: SmallVec<[(u32, f32); 8]>,
    pub active: bool,
}

impl MotionEvaluation {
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
    pub(crate) fn rotation_for(&self, slot: u32) -> Option<(f32, [f32; 2])> {
        self.rotations
            .iter()
            .find(|(index, _, _)| *index == slot)
            .map(|(_, angle, pivot)| (*angle, *pivot))
    }

    #[cfg(test)]
    pub(crate) fn value_for(&self, effect: u32) -> Option<f32> {
        self.values
            .iter()
            .find(|(index, _)| *index == effect)
            .map(|(_, value)| *value)
    }

    #[cfg(test)]
    pub(crate) fn color_for(&self, slot: u32, channel: ColorChannel) -> Option<(f32, [f32; 4])> {
        self.colors
            .iter()
            .find(|(index, candidate, _, _)| *index == slot && *candidate == channel)
            .map(|(_, _, mul, add)| (*mul, *add))
    }

    pub(crate) fn color_slot_patched(&self, slot: u32) -> bool {
        self.colors.iter().any(|(index, _, _, _)| *index == slot)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
            && self.translates.is_empty()
            && self.scales.is_empty()
            && self.rotations.is_empty()
            && self.colors.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{ColorChannel, MotionBinding, MotionSample, MotionTable, MotionTrack, MotionValue};
    use crate::interaction::Easing;

    fn binding(effect: u32) -> MotionBinding {
        MotionBinding::Alpha {
            effect,
            local: 1.0,
            divisor: 1.0,
            alpha: vec![effect, effect + 1].into(),
            linear_up: vec![effect].into(),
        }
    }

    fn track(from: f32, to: f32, start: Instant, millis: u64) -> MotionTrack {
        MotionTrack {
            binding: binding(3),
            value: MotionValue::Scalar { from, to },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(millis),
                easing: Easing::Linear,
            },
        }
    }

    fn translate_track(slot: u32, from: [f32; 2], to: [f32; 2], start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Translate { slot },
            value: MotionValue::DevicePair { from, to },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }
    }

    fn scale_track(slot: u32, from: [f32; 2], to: [f32; 2], start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Scale { slot },
            value: MotionValue::ScalePair { from, to },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }
    }

    fn rotation_track(
        slot: u32,
        from: f32,
        to: f32,
        pivot: [f32; 2],
        start: Instant,
    ) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Rotate { slot },
            value: MotionValue::Rotation { from, to, pivot },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }
    }

    fn color_track(channel: ColorChannel, slot: u32, to: [f32; 4], start: Instant) -> MotionTrack {
        MotionTrack {
            binding: MotionBinding::Color {
                slot,
                generation: 1,
                channel,
            },
            value: MotionValue::Color { channel, to },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }
    }

    #[test]
    fn the_curve_hits_its_endpoints_and_the_linear_midpoint() {
        let start = Instant::now();
        let track = track(1.0, 0.0, start, 100);
        assert_eq!(track.sample_at(start), MotionSample::Scalar(1.0));
        assert_eq!(
            track.sample_at(start + Duration::from_millis(50)),
            MotionSample::Scalar(0.5),
            "线性曲线中点必须是插值中点"
        );
        assert_eq!(
            track.sample_at(start + Duration::from_millis(100)),
            MotionSample::Scalar(0.0)
        );
        assert_eq!(
            track.sample_at(start + Duration::from_millis(400)),
            MotionSample::Scalar(0.0),
            "结束后钉在终值"
        );
        assert_eq!(
            track.sample_at(start - Duration::from_millis(5)),
            MotionSample::Scalar(1.0),
            "开始前钉在初值"
        );
        assert!(!track.finished_at(start));
        assert!(track.finished_at(start + Duration::from_millis(100)));
    }

    #[test]
    fn a_rotation_track_samples_the_angle_exactly_and_keeps_its_pivot() {
        let start = Instant::now();
        let pivot = [120.0, 64.0];
        let table = MotionTable::new(vec![rotation_track(6, 0.0, 2.0, pivot, start)]);
        let quarter = table.evaluate(start + Duration::from_millis(25));
        let (angle, sampled_pivot) = quarter.rotation_for(6).expect("rotation 槽位");
        assert_eq!(angle, 0.5, "旋转轨道按曲线直接求值，不做整像素取整");
        assert_eq!(sampled_pivot, pivot, "枢轴必须随采样原样带出");
        assert_eq!(quarter.translates.len(), 0, "旋转轨道不得改动平移槽位");
        assert_eq!(quarter.scales.len(), 0, "旋转轨道不得改动缩放槽位");
        assert_eq!(quarter.values.len(), 0, "旋转轨道不得写 α 报告值");
        assert_eq!(
            table
                .evaluate(start + Duration::from_millis(100))
                .rotation_for(6),
            Some((2.0, pivot)),
            "结束后必须精确钉在终值"
        );
        assert_eq!(
            table
                .evaluate(start - Duration::from_millis(5))
                .rotation_for(6),
            Some((0.0, pivot)),
            "开始前必须精确钉在初值"
        );
        assert!(!quarter.is_empty(), "只有旋转的求值也属于非空 motion");
        assert!(!table.evaluate(start + Duration::from_millis(100)).active);
    }

    #[test]
    fn a_rounding_sensitive_angle_stays_unrounded() {
        let start = Instant::now();
        let table = MotionTable::new(vec![rotation_track(2, 0.0, 1.0, [0.0, 0.0], start)]);
        let seventh = table.evaluate(start + Duration::from_millis(100) / 7);
        let (angle, _) = seventh.rotation_for(2).expect("rotation 槽位");
        assert!(
            (angle - 1.0 / 7.0).abs() < 1.0e-6,
            "角度不得被取整或量化：{angle}"
        );
    }

    #[test]
    fn evaluation_scales_every_bound_palette_slot_from_its_base() {
        let start = Instant::now();
        let table = MotionTable::new(vec![track(1.0, 0.0, start, 100)]);
        let half = table.evaluate(start + Duration::from_millis(50));
        assert_eq!(half.value_for(3), Some(0.5));
        assert_eq!(
            half.alpha_factor.as_slice(),
            &[(3, 0.5), (4, 0.5)],
            "调色板槽位因子 = 曲线值 / 交棒 local"
        );
        assert_eq!(half.linear_up_factor.as_slice(), &[(3, 0.5)]);
        assert!(half.active);
    }

    #[test]
    fn a_style_alpha_group_keeps_its_base_when_the_divisor_is_the_animation_channel() {
        let start = Instant::now();
        let table = MotionTable::new(vec![MotionTrack {
            binding: MotionBinding::Alpha {
                effect: 2,
                local: 0.25,
                divisor: 0.5,
                alpha: vec![2].into(),
                linear_up: vec![].into(),
            },
            value: MotionValue::Scalar { from: 0.5, to: 1.0 },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        }]);
        let half = table.evaluate(start + Duration::from_millis(50));
        assert_eq!(half.value_for(2), Some(0.75), "报告值仍是动画通道值");
        assert_eq!(
            half.local.as_slice(),
            &[(2, 0.375)],
            "effect.local 必须保留样式/弹层基础 α（0.5）并乘当前动画通道（0.75）"
        );
        assert_eq!(
            half.alpha_factor.as_slice(),
            &[(2, 1.5)],
            "调色板倍率 = 通道值 / 交棒时通道值（不再除以含样式 α 的 local）"
        );
    }

    #[test]
    fn nested_bindings_compose_multiplicatively() {
        let start = Instant::now();
        let outer = MotionTrack {
            binding: MotionBinding::Alpha {
                effect: 5,
                local: 0.8,
                divisor: 0.8,
                alpha: vec![5, 6].into(),
                linear_up: vec![6].into(),
            },
            value: MotionValue::Scalar { from: 0.8, to: 0.4 },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        };
        let inner = MotionTrack {
            binding: MotionBinding::Alpha {
                effect: 6,
                local: 0.8,
                divisor: 0.8,
                alpha: vec![6].into(),
                linear_up: vec![].into(),
            },
            value: MotionValue::Scalar { from: 0.8, to: 0.4 },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(100),
                easing: Easing::Linear,
            },
        };
        let table = MotionTable::new(vec![outer, inner]);
        let half = table.evaluate(start + Duration::from_millis(50));
        assert_eq!(half.value_for(5), Some(0.6));
        assert_eq!(half.value_for(6), Some(0.6));
        assert_eq!(
            half.alpha_factor.as_slice(),
            &[(5, 0.75), (6, 0.75), (6, 0.75)],
            "父子和轨道各自的因子必须都乘到共同槽位"
        );
        assert_eq!(half.linear_up_factor.as_slice(), &[(6, 0.75)]);
    }

    #[test]
    fn a_finished_table_is_inactive_and_pinned_to_the_end_value() {
        let start = Instant::now();
        let table = MotionTable::new(vec![track(1.0, 0.25, start, 40)]);
        let done = table.evaluate(start + Duration::from_millis(40));
        assert_eq!(done.value_for(3), Some(0.25));
        assert!(!done.active, "到终点的轨道不再是活动轨道");
    }

    #[test]
    fn an_empty_table_evaluates_to_nothing() {
        let table = MotionTable::default();
        assert!(table.is_empty());
        assert!(table.value_for(0, Instant::now()).is_none());
        assert!(table.evaluate(Instant::now()).is_empty());
    }

    #[test]
    fn a_color_track_samples_the_premultiplied_lerp_as_scalar_mul_and_add() {
        let start = Instant::now();
        let to = [1.0, 0.0, 0.0, 1.0];
        let table = MotionTable::new(vec![color_track(ColorChannel::Fill, 3, to, start)]);
        let quarter = table.evaluate(start + Duration::from_millis(25));
        let (mul, add) = quarter.color_for(3, ColorChannel::Fill).expect("fill 槽位");
        assert!((mul - 0.75).abs() < 1e-6, "mul = 1 - t：{mul}");
        assert_eq!(add, [0.25, 0.0, 0.0, 0.25], "add = target * t（线性预乘）");
        assert_eq!(quarter.translates.len(), 0, "颜色补丁不得改动平移槽位");
        assert_eq!(quarter.scales.len(), 0, "颜色补丁不得改动缩放槽位");
        assert_eq!(quarter.rotations.len(), 0, "颜色补丁不得改动旋转槽位");
        assert_eq!(quarter.values.len(), 0, "颜色补丁不得写 α 报告值");
        assert_eq!(
            quarter.color_for(3, ColorChannel::Border),
            None,
            "fill 轨道不得写 border 通道"
        );
        assert!(!quarter.is_empty(), "只有颜色补丁的求值也是非空 motion");
        assert_eq!(
            table.evaluate(start).color_for(3, ColorChannel::Fill),
            Some((1.0, [0.0, 0.0, 0.0, 0.0])),
            "起点必须精确还原烘焙基色（mul=1、add=0）"
        );
        assert_eq!(
            table
                .evaluate(start + Duration::from_millis(100))
                .color_for(3, ColorChannel::Fill),
            Some((0.0, to)),
            "终点必须精确等于目标色（预乘）"
        );
        assert!(
            !table.evaluate(start + Duration::from_millis(100)).active,
            "结束后轨道不再是活动轨道"
        );
    }

    #[test]
    fn independent_color_channels_share_a_slot_without_overwriting_each_other() {
        let start = Instant::now();
        let table = MotionTable::new(vec![
            color_track(ColorChannel::Fill, 7, [1.0, 0.0, 0.0, 1.0], start),
            color_track(ColorChannel::Border, 7, [0.0, 1.0, 0.0, 1.0], start),
            color_track(ColorChannel::Foreground, 7, [0.0, 0.0, 1.0, 1.0], start),
        ]);
        let quarter = table.evaluate(start + Duration::from_millis(25));
        assert!(quarter.color_slot_patched(7));
        for channel in [
            ColorChannel::Fill,
            ColorChannel::Border,
            ColorChannel::Foreground,
        ] {
            assert!(
                quarter.color_for(7, channel).is_some(),
                "{channel:?} 通道必须有独立补丁"
            );
        }
        assert_eq!(
            quarter.color_for(7, ColorChannel::Fill),
            Some((0.75, [0.25, 0.0, 0.0, 0.25]))
        );
        assert_eq!(
            quarter.color_for(7, ColorChannel::Border),
            Some((0.75, [0.0, 0.25, 0.0, 0.25]))
        );
        assert_eq!(
            quarter.color_for(7, ColorChannel::Foreground),
            Some((0.75, [0.0, 0.0, 0.25, 0.25]))
        );
    }

    #[test]
    fn a_color_track_clamps_spring_overshoot_like_the_ui_color_lerp() {
        let start = Instant::now();
        let spring = crate::interaction::Spring::new(220.0, 10.0, 1.0).expect("合法 spring");
        let curve = crate::interaction::AnimationSpec::spring(spring).curve();
        let settle = spring.settle_duration();
        let to = [0.2, 0.4, 0.6, 1.0];
        let table = MotionTable::new(vec![MotionTrack {
            binding: MotionBinding::Color {
                slot: 2,
                generation: 1,
                channel: ColorChannel::Border,
            },
            value: MotionValue::Color {
                channel: ColorChannel::Border,
                to,
            },
            start,
            curve,
        }]);
        let mut peak_progress = 0.0f32;
        let mut elapsed = 0u64;
        while elapsed <= settle.as_micros() as u64 {
            let now = start + Duration::from_micros(elapsed);
            let (mul, add) = table
                .evaluate(now)
                .color_for(2, ColorChannel::Border)
                .expect("border 槽位");
            assert!(
                (0.0..=1.0).contains(&mul),
                "颜色插值进度必须夹在 0..=1：t={elapsed}µs mul={mul}"
            );
            for (channel, maximum) in add.iter().zip(to) {
                assert!(
                    (0.0..=maximum).contains(channel),
                    "过冲不得让预乘颜色走出端点：t={elapsed}µs {add:?}"
                );
            }
            peak_progress = peak_progress.max(curve.sample(now - start));
            elapsed += 250;
        }
        assert!(
            peak_progress > 1.0,
            "前置条件：欠阻尼 spring 必须越过目标（progress 峰值 {peak_progress}）"
        );
        assert_eq!(
            table
                .evaluate(start + settle)
                .color_for(2, ColorChannel::Border),
            Some((0.0, to)),
            "settle 必须精确落在终值颜色"
        );
    }

    #[test]
    fn a_translate_track_evaluates_to_whole_device_pixels() {
        let start = Instant::now();
        let table = MotionTable::new(vec![translate_track(4, [0.0, 10.0], [100.0, 30.0], start)]);
        let quarter = table.evaluate(start + Duration::from_millis(25));
        assert_eq!(
            quarter.translate_for(4),
            Some([25.0, 15.0]),
            "设备空间平移必须沿曲线整像素求值"
        );
        assert_eq!(quarter.alpha_factor.len(), 0, "平移轨道不得改动 α 槽位");
        assert_eq!(quarter.values.len(), 0, "平移轨道不得写 α 报告值");
        let odd = table.evaluate(start + Duration::from_millis(1));
        assert_eq!(
            odd.translate_for(4),
            Some([1.0, 10.0]),
            "子像素结果必须 round 到整设备像素（与 P6b-1 同口径）"
        );
        assert!(!table.evaluate(start + Duration::from_millis(100)).active);
    }

    #[test]
    fn a_scale_track_evaluates_the_curve_without_touching_the_alpha_report() {
        let start = Instant::now();
        let table = MotionTable::new(vec![scale_track(5, [1.0, 1.0], [2.0, 4.0], start)]);
        let quarter = table.evaluate(start + Duration::from_millis(25));
        assert_eq!(
            quarter.scale_for(5),
            Some([1.25, 1.75]),
            "缩放轨道按曲线逐轴求值，不做整像素取整"
        );
        assert_eq!(quarter.translates.len(), 0, "缩放轨道不得改动平移槽位");
        assert_eq!(quarter.alpha_factor.len(), 0, "缩放轨道不得改动 α 槽位");
        assert_eq!(quarter.values.len(), 0, "缩放轨道不得写 α 报告值");
        assert!(quarter.active);
    }

    #[test]
    fn a_scale_track_clamps_spring_overshoot_to_zero_instead_of_going_negative() {
        let start = Instant::now();
        let spring = crate::interaction::Spring::new(220.0, 10.0, 1.0).expect("合法 spring");
        let curve = crate::interaction::AnimationSpec::spring(spring).curve();
        let table = MotionTable::new(vec![MotionTrack {
            binding: MotionBinding::Scale { slot: 5 },
            value: MotionValue::ScalePair {
                from: [1.0, 1.0],
                to: [0.0, 0.0],
            },
            start,
            curve,
        }]);
        let settle = spring.settle_duration();
        let mut peak_progress = 0.0f32;
        let mut elapsed = 0u64;
        while elapsed <= settle.as_micros() as u64 {
            let now = start + Duration::from_micros(elapsed);
            let scale = table.evaluate(now).scale_for(5).expect("scale 槽位");
            assert!(
                scale[0] >= 0.0 && scale[1] >= 0.0,
                "过冲不得采样出负 scale：t={elapsed}µs {scale:?}"
            );
            peak_progress = peak_progress.max(curve.sample(now - start));
            elapsed += 250;
        }
        assert!(
            peak_progress > 1.0,
            "前置条件：欠阻尼 spring 必须越过目标（progress 峰值 {peak_progress}）"
        );
        assert_eq!(
            table.evaluate(start + settle).scale_for(5),
            Some([0.0, 0.0]),
            "settle 必须精确落在 0（进度收口到 1）"
        );
    }
}
