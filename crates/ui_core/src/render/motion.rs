use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use smallvec::SmallVec;

use crate::interaction::{Easing, MotionCurve, animation as anim};

pub(crate) const MOTION_EPOCH_BASE: u32 = 1 << 31;

#[derive(Clone, Debug)]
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
            | Self::LayerTranslate { .. }
            | Self::LayerScale { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MotionValue {
    Scalar { from: f32, to: f32 },
    DevicePair { from: [f32; 2], to: [f32; 2] },
    ScalePair { from: [f32; 2], to: [f32; 2] },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MotionSample {
    Scalar(f32),
    DevicePair([f32; 2]),
    ScalePair([f32; 2]),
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
                anim::curve_lerp(from[0], to[0], progress),
                anim::curve_lerp(from[1], to[1], progress),
            ]),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MotionTrack {
    pub binding: MotionBinding,
    pub value: MotionValue,
    pub start: Instant,
    pub curve: MotionCurve,
}

fn curve_value(now: Instant, start: Instant, curve: MotionCurve) -> f32 {
    curve.sample(now.saturating_duration_since(start))
}

fn tween_value(now: Instant, start: Instant, duration: Duration, easing: Easing) -> f32 {
    easing.sample(anim::progress(
        now.saturating_duration_since(start),
        duration,
    ))
}

impl MotionTrack {
    pub(crate) fn sample_at(&self, now: Instant) -> MotionSample {
        self.value.sample(curve_value(now, self.start, self.curve))
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.curve.duration()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollSlide {
    pub revision: u64,
    pub slot: u32,
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub start: Instant,
    pub duration: Duration,
    pub easing: Easing,
}

impl ScrollSlide {
    pub(crate) fn sample_at(&self, now: Instant) -> [f32; 2] {
        let eased = tween_value(now, self.start, self.duration, self.easing);
        [
            anim::lerp(self.from[0], self.to[0], eased),
            anim::lerp(self.from[1], self.to[1], eased),
        ]
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollHandoff {
    pub node: crate::node::id::NodeId,
    pub slide: ScrollSlide,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionTable {
    tracks: Arc<[MotionTrack]>,
    generation: u64,
}

impl MotionTable {
    pub(crate) fn new(tracks: Vec<MotionTrack>, generation: u64) -> Self {
        Self {
            tracks: Arc::from(tracks),
            generation,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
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
                MotionSample::DevicePair(_) | MotionSample::ScalePair(_) => None,
            }
        })
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        self.tracks.iter().all(|track| track.finished_at(now))
    }

    pub(crate) fn tracks(&self) -> &[MotionTrack] {
        &self.tracks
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
                (MotionBinding::Alpha { .. }, MotionSample::DevicePair(_))
                | (MotionBinding::Alpha { .. }, MotionSample::ScalePair(_))
                | (MotionBinding::LayerAlpha { .. }, MotionSample::DevicePair(_))
                | (MotionBinding::LayerAlpha { .. }, MotionSample::ScalePair(_))
                | (MotionBinding::Translate { .. }, MotionSample::Scalar(_))
                | (MotionBinding::Translate { .. }, MotionSample::ScalePair(_))
                | (MotionBinding::Scale { .. }, MotionSample::Scalar(_))
                | (MotionBinding::Scale { .. }, MotionSample::DevicePair(_))
                | (MotionBinding::LayerTranslate { .. }, MotionSample::Scalar(_))
                | (MotionBinding::LayerTranslate { .. }, MotionSample::ScalePair(_))
                | (MotionBinding::LayerScale { .. }, MotionSample::Scalar(_))
                | (MotionBinding::LayerScale { .. }, MotionSample::DevicePair(_)) => {}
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
    pub(crate) fn value_for(&self, effect: u32) -> Option<f32> {
        self.values
            .iter()
            .find(|(index, _)| *index == effect)
            .map(|(_, value)| *value)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty() && self.translates.is_empty() && self.scales.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{MotionBinding, MotionSample, MotionTable, MotionTrack, MotionValue, ScrollSlide};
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
    fn evaluation_scales_every_bound_palette_slot_from_its_base() {
        let start = Instant::now();
        let table = MotionTable::new(vec![track(1.0, 0.0, start, 100)], 1);
        let half = table.evaluate(start + Duration::from_millis(50));
        assert_eq!(half.value_for(3), Some(0.5));
        assert_eq!(
            half.alpha_factor.as_slice(),
            &[(3, 0.5), (4, 0.5)],
            "调色板槽位因子 = 曲线值 / 交棒 local"
        );
        assert_eq!(half.linear_up_factor.as_slice(), &[(3, 0.5)]);
        assert!(half.active);
        assert!(!table.finished_at(start + Duration::from_millis(50)));
    }

    #[test]
    fn a_style_alpha_group_keeps_its_base_when_the_divisor_is_the_animation_channel() {
        let start = Instant::now();
        let table = MotionTable::new(
            vec![MotionTrack {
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
            }],
            3,
        );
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
        let table = MotionTable::new(vec![outer, inner], 2);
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
        let table = MotionTable::new(vec![track(1.0, 0.25, start, 40)], 2);
        let done = table.evaluate(start + Duration::from_millis(40));
        assert_eq!(done.value_for(3), Some(0.25));
        assert!(!done.active, "到终点的轨道不再是活动轨道");
        assert!(table.finished_at(start + Duration::from_millis(41)));
    }

    #[test]
    fn an_empty_table_evaluates_to_nothing() {
        let table = MotionTable::default();
        assert!(table.is_empty());
        assert!(table.value_for(0, Instant::now()).is_none());
        assert!(table.evaluate(Instant::now()).is_empty());
        assert!(table.finished_at(Instant::now()));
    }

    #[test]
    fn a_translate_track_evaluates_to_whole_device_pixels() {
        let start = Instant::now();
        let table = MotionTable::new(
            vec![translate_track(4, [0.0, 10.0], [100.0, 30.0], start)],
            3,
        );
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
        assert!(table.finished_at(start + Duration::from_millis(100)));
        assert!(!table.evaluate(start + Duration::from_millis(100)).active);
    }

    #[test]
    fn a_scale_track_evaluates_the_curve_without_touching_the_alpha_report() {
        let start = Instant::now();
        let table = MotionTable::new(vec![scale_track(5, [1.0, 1.0], [2.0, 4.0], start)], 4);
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
        assert!(table.finished_at(start + Duration::from_millis(100)));
    }

    #[test]
    fn a_scroll_slide_hits_its_endpoints_and_keeps_logical_subpixel_offsets() {
        let start = Instant::now();
        let slide = ScrollSlide {
            revision: 7,
            slot: 3,
            from: [0.0, 0.0],
            to: [0.0, 120.0],
            start,
            duration: Duration::from_millis(100),
            easing: Easing::Linear,
        };
        assert_eq!(
            slide.sample_at(start),
            [0.0, 0.0],
            "开始前钉在初值（滚动偏移是逻辑 px）"
        );
        assert_eq!(
            slide.sample_at(start + Duration::from_millis(25)),
            [0.0, 30.0],
            "线性曲线四分之一处 = 四分之一的位移"
        );
        assert_eq!(
            slide.sample_at(start + Duration::from_millis(100)),
            [0.0, 120.0],
            "终点精确落在目标偏移（不做整像素 round，与既有滚动口径一致）"
        );
        assert_eq!(
            slide.sample_at(start + Duration::from_millis(400)),
            [0.0, 120.0]
        );
        assert!(!slide.finished_at(start + Duration::from_millis(99)));
        assert!(slide.finished_at(start + Duration::from_millis(100)));
        let eased = ScrollSlide {
            easing: Easing::EaseOutCubic,
            ..slide
        };
        let half = eased.sample_at(start + Duration::from_millis(50))[1];
        assert!(
            half > 60.0 && half < 120.0,
            "ease-out 中段必须领先线性曲线：{half}"
        );
    }
}
