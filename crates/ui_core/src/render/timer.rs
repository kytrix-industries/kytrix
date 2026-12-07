use crate::window::FrameIndex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Section {
    Upload,
    Gpu,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GpuTimerSample {
    pub section: Section,
    pub cpu_ns: u64,
    pub gpu_ns: u64,
}

#[cfg(feature = "perf-probe")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GpuTimings {
    pub frame: FrameIndex,
    pub upload_cpu_ns: Option<u64>,
    pub gpu_ns: Option<u64>,
    pub present_cpu_ns: Option<u64>,
}

#[cfg(feature = "perf-probe")]
impl GpuTimings {
    pub(crate) fn from_samples(frame: FrameIndex, samples: &[GpuTimerSample]) -> Option<Self> {
        let mut timings = Self {
            frame,
            ..Self::default()
        };
        for sample in samples {
            match sample.section {
                Section::Upload => timings.upload_cpu_ns = Some(sample.cpu_ns),
                Section::Gpu => timings.gpu_ns = Some(sample.gpu_ns),
                Section::Present => timings.present_cpu_ns = Some(sample.cpu_ns),
            }
        }
        timings.any_section()
    }

    fn any_section(&self) -> Option<Self> {
        (self.upload_cpu_ns.is_some() || self.gpu_ns.is_some() || self.present_cpu_ns.is_some())
            .then_some(*self)
    }
}

pub(crate) struct FrameTimings {
    frame: FrameIndex,
    samples: Vec<GpuTimerSample>,
}

impl FrameTimings {
    pub(crate) fn new() -> Self {
        Self {
            frame: FrameIndex::default(),
            samples: Vec::with_capacity(3),
        }
    }

    pub(crate) fn reset(&mut self, frame: FrameIndex) {
        self.frame = frame;
        self.samples.clear();
    }

    pub(crate) fn push(&mut self, sample: GpuTimerSample) {
        self.samples.push(sample);
    }

    pub(crate) fn samples(&self) -> &[GpuTimerSample] {
        &self.samples
    }

    pub(crate) fn frame(&self) -> FrameIndex {
        self.frame
    }

    #[cfg(all(feature = "perf-probe", any(test, feature = "test-support")))]
    pub(crate) fn gpu_timings(&self) -> Option<GpuTimings> {
        GpuTimings::from_samples(self.frame, &self.samples)
    }

    #[cfg(feature = "hud")]
    pub(crate) fn sample(&self, section: Section) -> Option<GpuTimerSample> {
        self.samples
            .iter()
            .find(|sample| sample.section == section)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameTimings, GpuTimerSample, Section};
    use crate::window::FrameIndex;

    #[test]
    fn reset_clears_samples_but_keeps_capacity() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(1));
        timings.push(GpuTimerSample {
            section: Section::Upload,
            cpu_ns: 10,
            gpu_ns: 0,
        });
        let capacity = timings.samples.capacity();
        assert_eq!(timings.samples().len(), 1);

        timings.reset(FrameIndex::from_raw(2));
        assert!(timings.samples().is_empty());
        assert_eq!(timings.frame(), FrameIndex::from_raw(2));
        assert_eq!(timings.samples.capacity(), capacity);
    }

    #[test]
    fn sections_have_a_stable_order() {
        assert!(Section::Upload < Section::Gpu);
        assert!(Section::Gpu < Section::Present);
    }

    #[cfg(feature = "hud")]
    #[test]
    fn sample_returns_the_first_matching_section() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(1));
        assert_eq!(timings.sample(Section::Upload), None);
        timings.push(GpuTimerSample {
            section: Section::Upload,
            cpu_ns: 10,
            gpu_ns: 0,
        });
        timings.push(GpuTimerSample {
            section: Section::Gpu,
            cpu_ns: 0,
            gpu_ns: 20,
        });
        assert_eq!(timings.sample(Section::Upload).map(|s| s.cpu_ns), Some(10));
        assert_eq!(timings.sample(Section::Gpu).map(|s| s.gpu_ns), Some(20));
        assert_eq!(timings.sample(Section::Present), None);
    }

    #[cfg(feature = "perf-probe")]
    fn probe_sample(section: Section, cpu_ns: u64, gpu_ns: u64) -> GpuTimerSample {
        GpuTimerSample {
            section,
            cpu_ns,
            gpu_ns,
        }
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn an_empty_frame_has_no_gpu_snapshot() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(3));
        assert_eq!(timings.gpu_timings(), None);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn gpu_snapshot_follows_the_recorded_section_order() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(7));
        timings.push(probe_sample(Section::Upload, 120, 0));
        timings.push(probe_sample(Section::Gpu, 0, 20_600));
        timings.push(probe_sample(Section::Present, 900, 0));

        let snapshot = timings.gpu_timings().expect("三段齐全");
        assert_eq!(snapshot.frame, FrameIndex::from_raw(7));
        assert_eq!(snapshot.upload_cpu_ns, Some(120));
        assert_eq!(snapshot.gpu_ns, Some(20_600));
        assert_eq!(snapshot.present_cpu_ns, Some(900));
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_frame_without_a_gpu_timer_still_reports_the_cpu_sections() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(4));
        timings.push(probe_sample(Section::Upload, 5, 0));
        timings.push(probe_sample(Section::Present, 6, 0));

        let snapshot = timings.gpu_timings().expect("CPU 两段仍然可读");
        assert_eq!(snapshot.upload_cpu_ns, Some(5));
        assert_eq!(snapshot.gpu_ns, None);
        assert_eq!(snapshot.present_cpu_ns, Some(6));
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_section_that_appears_twice_keeps_the_latest_sample() {
        let mut timings = FrameTimings::new();
        timings.reset(FrameIndex::from_raw(8));
        timings.push(probe_sample(Section::Gpu, 0, 10));
        timings.push(probe_sample(Section::Gpu, 0, 30));
        let snapshot = timings.gpu_timings().expect("有样本");
        assert_eq!(snapshot.gpu_ns, Some(30));
    }
}
