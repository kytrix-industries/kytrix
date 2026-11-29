#[cfg(feature = "perf-probe")]
use std::ops::Range;

#[cfg(feature = "perf-probe")]
use crate::paint::instance::GpuPrimitive;
#[cfg(feature = "perf-probe")]
use crate::window::FrameIndex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RenderStats {
    pub draw_calls: u32,
    pub instances: u32,
    #[cfg(feature = "perf-probe")]
    pub instance_bytes_uploaded: usize,
    pub geometry_uploaded_bytes: usize,
    #[cfg(feature = "perf-probe")]
    pub clip_ops: u32,
    #[cfg(feature = "perf-probe")]
    pub frame: Option<FrameIndex>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InstanceUpload {
    pub instances: u32,
    pub clips: u32,
    #[cfg(feature = "perf-probe")]
    pub instance_bytes: usize,
}

impl InstanceUpload {
    pub(crate) const fn new(instances: u32, clips: u32) -> Self {
        Self {
            instances,
            clips,
            #[cfg(feature = "perf-probe")]
            instance_bytes: 0,
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn with_uploaded_bytes(self, instance_bytes: usize) -> Self {
        Self {
            instance_bytes,
            ..self
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn uploaded_bytes(full: bool, instances: u32, writes: &[Range<u32>]) -> usize {
        if full {
            return instances as usize * INSTANCE_BYTES;
        }
        writes
            .iter()
            .map(|range| (range.end - range.start) as usize * INSTANCE_BYTES)
            .sum()
    }
}

#[cfg(feature = "perf-probe")]
const INSTANCE_BYTES: usize = size_of::<GpuPrimitive>();

#[cfg(test)]
mod tests {
    #[cfg(feature = "perf-probe")]
    use super::INSTANCE_BYTES;
    use super::{InstanceUpload, RenderStats};

    #[cfg(not(feature = "perf-probe"))]
    fn stats(draw_calls: u32, instances: u32, geometry_uploaded_bytes: usize) -> RenderStats {
        RenderStats {
            draw_calls,
            instances,
            geometry_uploaded_bytes,
        }
    }

    #[cfg(feature = "perf-probe")]
    fn stats(draw_calls: u32, instances: u32, geometry_uploaded_bytes: usize) -> RenderStats {
        RenderStats {
            draw_calls,
            instances,
            geometry_uploaded_bytes,
            ..RenderStats::default()
        }
    }

    #[cfg(feature = "perf-probe")]
    fn profiled(stats: RenderStats, instance_bytes_uploaded: usize, clip_ops: u32) -> RenderStats {
        RenderStats {
            instance_bytes_uploaded,
            clip_ops,
            ..stats
        }
    }

    #[test]
    fn default_stats_are_zero() {
        let stats = RenderStats::default();
        assert_eq!(stats.draw_calls, 0);
        assert_eq!(stats.instances, 0);
        assert_eq!(stats.geometry_uploaded_bytes, 0);
        assert_eq!(stats, RenderStats::default());
    }

    #[test]
    fn resetting_by_default_assignment_zeroes_every_field() {
        let mut total = stats(7, 9, 13);
        #[cfg(feature = "perf-probe")]
        {
            total = profiled(total, 11, 17);
        }
        assert_ne!(total, RenderStats::default());
        total = RenderStats::default();
        assert_eq!(total, RenderStats::default());
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_full_upload_counts_every_instance_slot() {
        assert_eq!(INSTANCE_BYTES, 128);
        assert_eq!(InstanceUpload::uploaded_bytes(true, 10, &[]), 1_280);
        assert_eq!(
            InstanceUpload::uploaded_bytes(false, 10, &[0..2, 5..7]),
            512,
            "增量上传只计实际拷贝的区间"
        );
        assert_eq!(InstanceUpload::uploaded_bytes(false, 10, &[]), 0);
    }

    #[test]
    fn instance_upload_records_the_slot_and_clip_counts() {
        let upload = InstanceUpload::new(36_000, 5);
        assert_eq!(upload.instances, 36_000);
        assert_eq!(upload.clips, 5);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_profiled_upload_keeps_the_uploaded_bytes() {
        let upload = InstanceUpload::new(36_000, 5).with_uploaded_bytes(36_000 * 128);
        assert_eq!(upload.instances, 36_000);
        assert_eq!(upload.clips, 5);
        assert_eq!(upload.instance_bytes, 4_608_000);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_render_observation_names_its_frame_only_when_set() {
        let stats = RenderStats {
            frame: Some(crate::window::FrameIndex::from_raw(4)),
            ..RenderStats::default()
        };
        assert_eq!(stats.frame, Some(crate::window::FrameIndex::from_raw(4)));
        assert_eq!(RenderStats::default().frame, None);
    }
}
