use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use smallvec::SmallVec;

use crate::interaction::{Easing, animation as anim};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaletteSlot {
    pub index: u32,
    pub base: f32,
}

pub(crate) const MOTION_EPOCH_BASE: u32 = 1 << 31;

#[derive(Clone, Debug)]
pub(crate) struct MotionBinding {
    pub effect: u32,
    pub alpha: Arc<[PaletteSlot]>,
    pub linear_up: Arc<[PaletteSlot]>,
}

#[derive(Clone, Debug)]
pub(crate) struct MotionTrack {
    pub binding: MotionBinding,
    pub from: f32,
    pub to: f32,
    pub start: Instant,
    pub duration: Duration,
    pub easing: Easing,
}

impl MotionTrack {
    pub(crate) fn value_at(&self, now: Instant) -> f32 {
        if now <= self.start {
            return self.from;
        }
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.duration {
            return self.to;
        }
        let t = anim::progress(elapsed, self.duration);
        anim::lerp(self.from, self.to, self.easing.sample(t))
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }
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
        self.tracks
            .iter()
            .find(|track| track.binding.effect == effect)
            .map(|track| track.value_at(now))
    }

    pub(crate) fn finished_at(&self, now: Instant) -> bool {
        self.tracks.iter().all(|track| track.finished_at(now))
    }

    pub(crate) fn evaluate(&self, now: Instant) -> MotionEvaluation {
        let mut evaluation = MotionEvaluation::default();
        for track in self.tracks.iter() {
            let value = track.value_at(now);
            evaluation.values.push((track.binding.effect, value));
            evaluation.local.push((track.binding.effect, value));
            for slot in track.binding.alpha.iter() {
                evaluation.alpha.push((slot.index, slot.base * value));
            }
            for slot in track.binding.linear_up.iter() {
                evaluation.linear_up.push((slot.index, slot.base * value));
            }
            evaluation.active |= !track.finished_at(now) || now <= track.start;
        }
        evaluation
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionEvaluation {
    pub values: SmallVec<[(u32, f32); 4]>,
    pub alpha: SmallVec<[(u32, f32); 8]>,
    pub local: SmallVec<[(u32, f32); 8]>,
    pub linear_up: SmallVec<[(u32, f32); 8]>,
    pub active: bool,
}

impl MotionEvaluation {
    #[cfg(test)]
    pub(crate) fn value_for(&self, effect: u32) -> Option<f32> {
        self.values
            .iter()
            .find(|(index, _)| *index == effect)
            .map(|(_, value)| *value)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{MotionBinding, MotionTable, MotionTrack, PaletteSlot};
    use crate::interaction::Easing;

    fn binding(effect: u32) -> MotionBinding {
        MotionBinding {
            effect,
            alpha: vec![
                PaletteSlot {
                    index: effect,
                    base: 1.0,
                },
                PaletteSlot {
                    index: effect + 1,
                    base: 0.5,
                },
            ]
            .into(),
            linear_up: vec![PaletteSlot {
                index: effect,
                base: 1.0,
            }]
            .into(),
        }
    }

    fn track(from: f32, to: f32, start: Instant, millis: u64) -> MotionTrack {
        MotionTrack {
            binding: binding(3),
            from,
            to,
            start,
            duration: Duration::from_millis(millis),
            easing: Easing::Linear,
        }
    }

    #[test]
    fn the_curve_hits_its_endpoints_and_the_linear_midpoint() {
        let start = Instant::now();
        let track = track(1.0, 0.0, start, 100);
        assert_eq!(track.value_at(start), 1.0);
        assert_eq!(
            track.value_at(start + Duration::from_millis(50)),
            0.5,
            "线性曲线中点必须是插值中点"
        );
        assert_eq!(track.value_at(start + Duration::from_millis(100)), 0.0);
        assert_eq!(
            track.value_at(start + Duration::from_millis(400)),
            0.0,
            "结束后钉在终值"
        );
        assert_eq!(
            track.value_at(start - Duration::from_millis(5)),
            1.0,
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
            half.alpha.as_slice(),
            &[(3, 0.5), (4, 0.25)],
            "调色板槽位 = base × 曲线值"
        );
        assert_eq!(half.linear_up.as_slice(), &[(3, 0.5)]);
        assert!(half.active);
        assert!(!table.finished_at(start + Duration::from_millis(50)));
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
}
