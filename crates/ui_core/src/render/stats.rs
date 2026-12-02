#[cfg(all(test, feature = "perf-probe"))]
use std::ops::Range;

#[cfg(feature = "perf-probe")]
use crate::window::FrameIndex;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlitMetrics {
    pub damage_rects: u32,
    pub copy_rects: u32,
    pub blit_bytes: u64,
    pub full_blit: bool,
    pub present_full: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RenderStats {
    pub draw_calls: u32,
    pub instances: u32,
    pub glyph_runs: u32,
    pub glyph_quads: u32,
    pub solid_draws: u32,
    pub rounded_draws: u32,
    pub shadow_draws: u32,
    pub clip_interp_draws: u32,
    pub text_run_draws: u32,
    #[cfg(feature = "perf-probe")]
    pub clip_draws: u32,
    #[cfg(feature = "perf-probe")]
    pub clip_baked_draws: u32,
    #[cfg(feature = "perf-probe")]
    pub clipped_px: u64,
    #[cfg(feature = "perf-probe")]
    pub approximate_clips: u32,
    #[cfg(feature = "perf-probe")]
    pub instance_bytes_uploaded: usize,
    #[cfg(feature = "perf-probe")]
    pub glyph_run_bytes_uploaded: usize,
    #[cfg(feature = "perf-probe")]
    pub glyph_quad_bytes_uploaded: usize,
    pub geometry_uploaded_bytes: usize,
    pub cache_hits: u32,
    pub cache_misses: u32,
    pub cache_content_draws: u32,
    pub cache_evictions: u32,
    #[cfg(feature = "perf-probe")]
    pub clip_ops: u32,
    #[cfg(feature = "perf-probe")]
    pub damage_rects: Option<u32>,
    #[cfg(feature = "perf-probe")]
    pub copy_rects: Option<u32>,
    #[cfg(feature = "perf-probe")]
    pub blit_bytes: Option<u64>,
    #[cfg(feature = "perf-probe")]
    pub full_blit: Option<bool>,
    #[cfg(feature = "perf-probe")]
    pub present_full: Option<bool>,
    #[cfg(feature = "perf-probe")]
    pub frame: Option<FrameIndex>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InstanceUpload {
    pub instances: u32,
    pub runs: u32,
    pub quads: u32,
    pub clips: u32,
    pub palette: u32,
    #[cfg(feature = "perf-probe")]
    pub instance_bytes: usize,
    #[cfg(feature = "perf-probe")]
    pub glyph_run_bytes: usize,
    #[cfg(feature = "perf-probe")]
    pub glyph_quad_bytes: usize,
}

impl InstanceUpload {
    pub(crate) const fn new(instances: u32, runs: u32, quads: u32, clips: u32) -> Self {
        Self {
            instances,
            runs,
            quads,
            clips,
            palette: 0,
            #[cfg(feature = "perf-probe")]
            instance_bytes: 0,
            #[cfg(feature = "perf-probe")]
            glyph_run_bytes: 0,
            #[cfg(feature = "perf-probe")]
            glyph_quad_bytes: 0,
        }
    }

    #[cfg(feature = "perf-probe")]
    pub(crate) fn with_uploaded_bytes(self, bytes: UploadedBytes) -> Self {
        Self {
            instance_bytes: bytes.total,
            glyph_run_bytes: bytes.runs,
            glyph_quad_bytes: bytes.quads,
            ..self
        }
    }
}

#[cfg(feature = "perf-probe")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UploadedBytes {
    pub total: usize,
    pub runs: usize,
    pub quads: usize,
}

#[cfg(feature = "perf-probe")]
pub(crate) fn glyph_upload_bytes(instances: usize, runs: usize, quads: usize) -> UploadedBytes {
    UploadedBytes {
        total: instances.saturating_add(runs).saturating_add(quads),
        runs,
        quads,
    }
}

#[cfg(feature = "perf-probe")]
#[cfg(test)]
pub(crate) fn uploaded_bytes(full: bool, instances: u32, writes: &[Range<u32>]) -> usize {
    let count = instances as usize;
    if full {
        return count * 128;
    }
    writes
        .iter()
        .map(|range| (range.end - range.start) as usize * 128)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::{InstanceUpload, RenderStats};

    #[cfg(not(feature = "perf-probe"))]
    fn stats(draw_calls: u32, instances: u32, geometry_uploaded_bytes: usize) -> RenderStats {
        RenderStats {
            draw_calls,
            instances,
            geometry_uploaded_bytes,
            ..RenderStats::default()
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
        assert_eq!(stats.glyph_runs, 0);
        assert_eq!(stats.glyph_quads, 0);
        assert_eq!(stats.solid_draws, 0);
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
    fn an_upload_counts_instances_runs_and_quads_separately() {
        let bytes = super::glyph_upload_bytes(1_280, 96, 48);
        assert_eq!(bytes.total, 1_424);
        assert_eq!(bytes.runs, 96);
        assert_eq!(bytes.quads, 48);
        let upload = InstanceUpload::new(10, 2, 3, 5).with_uploaded_bytes(bytes);
        assert_eq!(upload.instance_bytes, 1_424);
        assert_eq!(upload.glyph_run_bytes, 96);
        assert_eq!(upload.glyph_quad_bytes, 48);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_full_upload_counts_every_instance_slot() {
        assert_eq!(super::uploaded_bytes(true, 10, &[]), 1_280);
        assert_eq!(
            super::uploaded_bytes(false, 10, &[0..2, 5..7]),
            512,
            "增量上传只计实际拷贝的区间"
        );
        assert_eq!(super::uploaded_bytes(false, 10, &[]), 0);
    }

    #[test]
    fn instance_upload_records_every_arena_slot_and_clip_count() {
        let upload = InstanceUpload::new(36_000, 2_000, 19_000, 5);
        assert_eq!(upload.instances, 36_000);
        assert_eq!(upload.runs, 2_000);
        assert_eq!(upload.quads, 19_000);
        assert_eq!(upload.clips, 5);
    }

    #[cfg(feature = "perf-probe")]
    #[test]
    fn a_profiled_upload_keeps_the_uploaded_bytes() {
        let upload = InstanceUpload::new(36_000, 2_000, 19_000, 5)
            .with_uploaded_bytes(super::glyph_upload_bytes(4_608_000, 96_000, 456_000));
        assert_eq!(upload.instances, 36_000);
        assert_eq!(upload.clips, 5);
        assert_eq!(upload.instance_bytes, 5_160_000);
        assert_eq!(upload.glyph_run_bytes, 96_000);
        assert_eq!(upload.glyph_quad_bytes, 456_000);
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
