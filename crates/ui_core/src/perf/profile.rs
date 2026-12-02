use std::collections::VecDeque;

use serde::Serialize;

use crate::window::FrameIndex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub enum FrameClass {
    #[default]
    #[serde(rename = "idle")]
    Idle,
    #[serde(rename = "deferred")]
    Deferred,
    #[serde(rename = "a11y")]
    A11y,
    #[serde(rename = "input")]
    Input,
    #[serde(rename = "incremental")]
    Incremental,
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "structural")]
    Structural,
    #[serde(rename = "full")]
    Full,
    #[serde(rename = "bulk")]
    Bulk,
}

impl FrameClass {
    pub(crate) fn rank(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Deferred => 1,
            Self::A11y => 2,
            Self::Input => 3,
            Self::Incremental => 4,
            Self::Text => 5,
            Self::Structural => 6,
            Self::Full => 7,
            Self::Bulk => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AtlasPageProfile {
    pub width: u32,
    pub height: u32,
    pub capacity_bytes: usize,
    pub used_bytes: usize,
    pub tiles: usize,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AtlasProfile {
    pub glyph: AtlasPageProfile,
    pub color: AtlasPageProfile,
    pub eviction_epoch: u32,
    pub total_rasters: usize,
    pub total_evictions: usize,
    pub pages: u32,
    pub color_pages: u32,
    pub atlas_epoch: u32,
    pub color_atlas_epoch: u32,
    pub page_epoch: u32,
    pub total_misses: usize,
    pub total_page_opens: usize,
    pub total_epoch_bumps: usize,
    pub total_fanout: usize,
    pub sample_rasters: usize,
    pub sample_misses: usize,
    pub sample_evictions: usize,
    pub sample_fanout: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FrameProfile {
    pub window: u32,
    pub frame_class: FrameClass,
    pub total_ns: u64,
    pub input_submit_ns: u64,
    pub input_dispatch_ns: u64,
    pub input_action_ns: u64,
    pub input_events: u32,
    pub pre_ns: u64,
    pub styles_ns: u64,
    pub text_ns: u64,
    pub text_fanout_ns: u64,
    pub text_shape_ns: u64,
    pub text_regen_ns: u64,
    pub text_upload_ns: u64,
    pub layout_ns: u64,
    pub paint_ns: u64,
    pub order_ns: u64,
    pub delta_ns: u64,
    pub absorb_ns: u64,
    pub encode_ns: u64,
    pub compose_ns: u64,
    pub submit_ns: u64,
    pub a11y_ns: u64,
    pub focus_ns: u64,
    pub paint_prologue_ns: u64,
    pub settle_ns: u64,
    pub commit_ns: u64,
    pub trailing_ns: u64,
    pub other_ns: u64,
    pub color_patch_bytes: Option<u64>,
    pub instance_bytes_patched: Option<u64>,
    pub instance_reencoded: Option<u64>,
    pub instance_bytes_uploaded: Option<u64>,
    pub effect_updates: Option<u32>,
    pub effect_repaints: Option<u32>,
    pub channel_redecided: Option<u32>,
    pub cache_hits: Option<u32>,
    pub cache_misses: Option<u32>,
    pub cache_invalidations: Option<u32>,
    pub fast_path_hits: Option<u32>,
    pub fast_path_candidates: Option<u32>,
    pub draw_calls: Option<u32>,
    pub instances: Option<u32>,
    pub solid_draws: Option<u32>,
    pub rounded_draws: Option<u32>,
    pub shadow_draws: Option<u32>,
    pub clip_interp_draws: Option<u32>,
    pub text_run_draws: Option<u32>,
    pub clip_draws: Option<u32>,
    pub clip_baked_draws: Option<u32>,
    pub clipped_px: Option<u64>,
    pub approximate_clips: Option<u32>,
    pub glyph_runs: Option<u32>,
    pub glyph_quads: Option<u32>,
    pub glyph_run_bytes_uploaded: Option<u64>,
    pub glyph_quad_bytes_uploaded: Option<u64>,
    pub paint_scanned: Option<u32>,
    pub paint_emitted: Option<u32>,
    pub paint_order_splice_roots: Option<u32>,
    pub paint_order_touched: Option<u32>,
    pub paint_order_released: Option<u32>,
    pub paint_order_rebuild: Option<bool>,
    pub encoded_chunks: Option<u32>,
    pub reused_segments: Option<u32>,
    pub text_shaped: Option<u32>,
    pub text_laid: Option<u32>,
    pub text_reused: Option<u32>,
    pub text_rasterized: Option<u32>,
    pub text_stale: Option<u32>,
    pub paint_chunks_created: Option<u32>,
    pub paint_chunks_cleared: Option<u32>,
    pub geometry_uploaded_bytes: Option<u64>,
    pub clip_ops: Option<u32>,
    pub gpu_ns: Option<u64>,
    pub upload_cpu_ns: Option<u64>,
    pub present_cpu_ns: Option<u64>,
    pub atlas: Option<AtlasProfile>,
    pub atlas_fanout: Option<u32>,
    pub atlas_epoch_bumps: Option<u32>,
    pub resubmitted_chunks: Option<u32>,
    pub damage_rects: Option<u32>,
    pub copy_rects: Option<u32>,
    pub blit_bytes: Option<u64>,
    pub full_blit: Option<bool>,
    pub present_full: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuTimingsSnapshot {
    pub upload_cpu_ns: Option<u64>,
    pub gpu_ns: Option<u64>,
    pub present_cpu_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Segment {
    Pre,
    Styles,
    Text,
    TextFanout,
    TextShape,
    TextRegen,
    TextUpload,
    Layout,
    Paint,
    Order,
    Delta,
    Absorb,
    Encode,
    Compose,
    Submit,
    A11y,
    Focus,
    PaintPrologue,
    Settle,
    Commit,
    Trailing,
}

impl FrameProfile {
    pub(crate) fn summed_segment_ns(&self) -> u64 {
        self.pre_ns
            + self.styles_ns
            + self.text_ns
            + self.layout_ns
            + self.paint_ns
            + self.delta_ns
            + self.absorb_ns
            + self.encode_ns
            + self.compose_ns
            + self.submit_ns
            + self.a11y_ns
            + self.focus_ns
            + self.paint_prologue_ns
            + self.settle_ns
            + self.trailing_ns
    }
}

pub const DEFERRED_FIELDS: &[&str] = &[
    "color_patch_bytes",
    "channel_redecided",
    "fast_path_hits",
    "fast_path_candidates",
];

pub const ENCODE_SEGMENT_SCOPE: &str =
    "encode_ns sums App::refresh_styles publish_decision and Window::paint_frame compose_inline";

pub const A11Y_SEGMENT_SCOPE: &str = "a11y_ns covers the Window::a11y_only_frame predicate in App::frame; a11y_take runs in the platform adapter outside the frame path";

pub const OVERHEAD_SEGMENT_SCOPE: &str = "pre_ns covers the frame prologue from the frame start through Window::begin_frame (timer run_due, animation completions, compositor supervise/take_error, poll_resources, event trim, scroll normalization, focus repair, animation tick, popup tick, needs_frame plus the frame budget gate and begin_frame); paint_prologue_ns covers Window::paint_frame up to the paint pass, focus_ns the later pass_focus repair, settle_ns popup settle, trailing_ns the post-commit tail; other_ns is total_ns minus every top-level segment; order_ns is nested inside paint_ns and commit_ns wraps compose_ns/submit_ns, so both nested segments are excluded from summed_segment_ns to keep the residual non-negative";

pub const INPUT_SUBMIT_SCOPE: &str = "input_submit_ns is the S3b input frame submit cost T for a frame that latches at least one input event: input_dispatch_ns (hit test + focus + hover/press/cursor of every latched event, application work excluded) plus styles_ns, text_ns, layout_ns, paint_ns, delta_ns, absorb_ns and encode_ns; input_action_ns is the application work of the latched events (action handler callbacks plus the focus repair that runs inside dispatch) and stays outside T; pre_ns, a11y_ns, focus_ns, paint_prologue_ns, settle_ns, commit_ns (compose/submit/present path), submit_ns and trailing_ns stay outside T, order_ns is nested inside paint_ns, and a frame with input_events == 0 keeps input_submit_ns, input_dispatch_ns, input_action_ns and input_events at zero; frame_class ranks the worst work of the frame, so an input frame that also reshapes text is reported under that higher class while input_submit_ns still measures its T";

pub const ATLAS_SAMPLE_SCOPE: &str = "FrameProfile.atlas is the most recent sample (at most one sample per 16 frames or per generation change); the sample_* counters are deltas since the previous sample, while total_* and *_epoch are cumulative; perf::probe::request_atlas_snapshot forces the next frame to sample";

pub(crate) const FRAME_PROFILE_HISTORY: usize = 8;

#[derive(Debug, Default)]
pub(crate) struct FrameProfiles {
    committed: VecDeque<(FrameIndex, FrameProfile)>,
    idle: Option<(FrameIndex, FrameProfile)>,
}

impl FrameProfiles {
    pub(crate) fn install(&mut self, index: FrameIndex, profile: FrameProfile, committed: bool) {
        if committed {
            if self.committed.len() >= FRAME_PROFILE_HISTORY {
                let _ = self.committed.pop_front();
            }
            self.committed.push_back((index, profile));
            self.idle = None;
        } else {
            self.idle = Some((index, profile));
        }
    }

    pub(crate) fn latest(&self) -> Option<&FrameProfile> {
        match self.idle.as_ref() {
            Some((_, profile)) => Some(profile),
            None => self.committed.back().map(|(_, profile)| profile),
        }
    }

    pub(crate) fn at(&self, index: FrameIndex) -> Option<&FrameProfile> {
        self.committed
            .iter()
            .rev()
            .find(|(frame, _)| *frame == index)
            .map(|(_, profile)| profile)
            .or_else(|| {
                self.idle
                    .as_ref()
                    .filter(|(frame, _)| *frame == index)
                    .map(|(_, profile)| profile)
            })
    }

    pub(crate) fn committed_mut(&mut self, index: FrameIndex) -> Option<&mut FrameProfile> {
        self.committed
            .iter_mut()
            .rev()
            .find(|(frame, _)| *frame == index)
            .map(|(_, profile)| profile)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AtlasPageProfile, AtlasProfile, FRAME_PROFILE_HISTORY, FrameClass, FrameProfile,
        FrameProfiles,
    };
    use crate::window::FrameIndex;

    fn index(value: u32) -> FrameIndex {
        FrameIndex::from_raw(value)
    }

    #[test]
    fn a_default_profile_is_a_zeroed_idle_window() {
        let profile = FrameProfile::default();
        assert_eq!(profile.window, 0);
        assert_eq!(profile.frame_class, FrameClass::Idle);
        assert_eq!(profile.total_ns, 0);
        assert_eq!(profile.input_submit_ns, 0);
        assert_eq!(profile.input_dispatch_ns, 0);
        assert_eq!(profile.input_action_ns, 0);
        assert_eq!(profile.input_events, 0);
        assert!(profile.gpu_ns.is_none());
    }

    #[test]
    fn nested_segments_stay_out_of_the_residual_and_the_sum_never_exceeds_the_frame() {
        let profile = FrameProfile {
            total_ns: 800,
            pre_ns: 100,
            styles_ns: 50,
            paint_ns: 200,
            order_ns: 60,
            compose_ns: 120,
            submit_ns: 180,
            commit_ns: 400,
            trailing_ns: 30,
            ..FrameProfile::default()
        };
        assert_eq!(profile.summed_segment_ns(), 100 + 50 + 200 + 120 + 180 + 30);
        assert!(
            profile.summed_segment_ns() <= profile.total_ns,
            "嵌套段（order 在 paint 内、commit 包 compose/submit）不得重复计入"
        );
        let naive = profile.summed_segment_ns() + profile.order_ns + profile.commit_ns;
        assert!(
            naive > profile.total_ns,
            "把嵌套段全部相加会超过整帧，other_ns 会恒为 0"
        );
    }

    #[test]
    fn a_profile_serializes_as_typed_fields() {
        let profile = FrameProfile {
            window: 7,
            frame_class: FrameClass::Text,
            total_ns: 1_000,
            input_submit_ns: 600,
            input_dispatch_ns: 20,
            input_action_ns: 30,
            input_events: 2,
            text_ns: 400,
            paint_ns: 200,
            instance_reencoded: Some(3),
            instance_bytes_patched: Some(384),
            fast_path_candidates: Some(7),
            draw_calls: Some(2),
            instances: Some(9),
            glyph_runs: Some(4),
            glyph_quads: Some(40),
            glyph_run_bytes_uploaded: Some(160),
            glyph_quad_bytes_uploaded: Some(960),
            paint_scanned: Some(1),
            paint_emitted: Some(1),
            gpu_ns: Some(500),
            ..FrameProfile::default()
        };
        let json = serde_json::to_value(profile).expect("profile serializes");
        assert_eq!(json["window"], 7);
        assert_eq!(json["frame_class"], "text");
        assert_eq!(json["total_ns"], 1_000);
        assert_eq!(json["input_submit_ns"], 600);
        assert_eq!(json["input_dispatch_ns"], 20);
        assert_eq!(json["input_action_ns"], 30);
        assert_eq!(json["input_events"], 2);
        assert_eq!(json["text_ns"], 400);
        assert_eq!(json["paint_ns"], 200);
        assert_eq!(json["instance_reencoded"], 3);
        assert_eq!(json["instance_bytes_patched"], 384);
        assert_eq!(json["fast_path_candidates"], 7);
        assert_eq!(json["fast_path_hits"], serde_json::Value::Null);
        assert_eq!(json["draw_calls"], 2);
        assert_eq!(json["instances"], 9);
        assert_eq!(json["glyph_runs"], 4);
        assert_eq!(json["glyph_quads"], 40);
        assert_eq!(json["glyph_run_bytes_uploaded"], 160);
        assert_eq!(json["glyph_quad_bytes_uploaded"], 960);
        assert_eq!(json["paint_scanned"], 1);
        assert_eq!(json["paint_emitted"], 1);
        assert_eq!(json["gpu_ns"], 500);
        assert_eq!(json["clip_ops"], serde_json::Value::Null);
        assert_eq!(json["color_patch_bytes"], serde_json::Value::Null);
        assert_eq!(json["channel_redecided"], serde_json::Value::Null);
        assert_eq!(json["instance_bytes_uploaded"], serde_json::Value::Null);
        assert_eq!(json["geometry_uploaded_bytes"], serde_json::Value::Null);
        assert!(json["atlas"].is_null());
    }

    #[test]
    fn the_damage_and_blit_counters_serialize_as_explicit_numbers() {
        let profile = FrameProfile {
            damage_rects: Some(2),
            copy_rects: Some(2),
            blit_bytes: Some(4_608),
            full_blit: Some(false),
            present_full: Some(false),
            ..FrameProfile::default()
        };
        let json = serde_json::to_value(profile).expect("profile serializes");
        assert_eq!(json["damage_rects"], 2);
        assert_eq!(json["copy_rects"], 2);
        assert_eq!(json["blit_bytes"], 4_608);
        assert_eq!(json["full_blit"], false);
        assert_eq!(json["present_full"], false);

        let full = FrameProfile {
            damage_rects: Some(0),
            copy_rects: Some(0),
            blit_bytes: Some(33_177_600),
            full_blit: Some(true),
            present_full: Some(true),
            ..FrameProfile::default()
        };
        let json = serde_json::to_value(full).expect("profile serializes");
        assert_eq!(json["damage_rects"], 0);
        assert_eq!(json["copy_rects"], 0);
        assert_eq!(json["blit_bytes"], 33_177_600);
        assert_eq!(json["full_blit"], true);
        assert_eq!(json["present_full"], true);
    }

    #[test]
    fn an_unproduced_profile_serializes_every_observation_as_null() {
        let json =
            serde_json::to_value(FrameProfile::default()).expect("default profile serializes");
        for field in [
            "color_patch_bytes",
            "instance_bytes_patched",
            "instance_reencoded",
            "instance_bytes_uploaded",
            "effect_updates",
            "effect_repaints",
            "channel_redecided",
            "fast_path_hits",
            "fast_path_candidates",
            "draw_calls",
            "instances",
            "solid_draws",
            "rounded_draws",
            "shadow_draws",
            "clip_interp_draws",
            "clip_draws",
            "clip_baked_draws",
            "clipped_px",
            "approximate_clips",
            "glyph_runs",
            "glyph_quads",
            "glyph_run_bytes_uploaded",
            "glyph_quad_bytes_uploaded",
            "paint_scanned",
            "paint_emitted",
            "geometry_uploaded_bytes",
            "clip_ops",
            "atlas",
            "damage_rects",
            "copy_rects",
            "blit_bytes",
            "full_blit",
            "present_full",
        ] {
            assert_eq!(
                json[field],
                serde_json::Value::Null,
                "{field} 无生产者时必须为 null"
            );
        }
        assert_eq!(json["total_ns"], 0);
        assert_eq!(json["input_submit_ns"], 0);
        assert_eq!(json["input_dispatch_ns"], 0);
        assert_eq!(json["input_action_ns"], 0);
        assert_eq!(json["input_events"], 0);
    }

    #[test]
    fn the_promoted_frame_classes_serialize_explicitly() {
        for (class, name) in [
            (FrameClass::Idle, "idle"),
            (FrameClass::Deferred, "deferred"),
            (FrameClass::A11y, "a11y"),
            (FrameClass::Input, "input"),
            (FrameClass::Incremental, "incremental"),
            (FrameClass::Text, "text"),
            (FrameClass::Structural, "structural"),
            (FrameClass::Full, "full"),
            (FrameClass::Bulk, "bulk"),
        ] {
            assert_eq!(
                serde_json::to_value(class).expect("frame class serializes"),
                serde_json::Value::String(name.to_owned())
            );
        }
    }

    #[test]
    fn an_atlas_snapshot_serializes_as_named_page_fields() {
        let profile = FrameProfile {
            atlas: Some(AtlasProfile {
                glyph: AtlasPageProfile {
                    width: 256,
                    height: 256,
                    capacity_bytes: 65_536,
                    used_bytes: 1_024,
                    tiles: 4,
                    generation: 2,
                },
                color: AtlasPageProfile::default(),
                eviction_epoch: 3,
                total_rasters: 10,
                total_evictions: 1,
                atlas_epoch: 5,
                page_epoch: 7,
                total_misses: 2,
                sample_rasters: 4,
                sample_misses: 1,
                sample_evictions: 1,
                sample_fanout: 3,
                ..AtlasProfile::default()
            }),
            ..FrameProfile::default()
        };
        let json = serde_json::to_value(profile).expect("profile serializes");
        assert_eq!(json["atlas"]["glyph"]["width"], 256);
        assert_eq!(json["atlas"]["glyph"]["used_bytes"], 1_024);
        assert_eq!(json["atlas"]["glyph"]["generation"], 2);
        assert_eq!(json["atlas"]["color"]["tiles"], 0);
        assert_eq!(json["atlas"]["eviction_epoch"], 3);
        assert_eq!(json["atlas"]["total_rasters"], 10);
        assert_eq!(json["atlas"]["atlas_epoch"], 5);
        assert_eq!(json["atlas"]["page_epoch"], 7);
        assert_eq!(json["atlas"]["total_misses"], 2);
        assert_eq!(json["atlas"]["sample_rasters"], 4);
        assert_eq!(json["atlas"]["sample_fanout"], 3);
    }

    #[test]
    fn atlas_fanout_and_epoch_bumps_serialize_as_named_fields() {
        let profile = FrameProfile {
            atlas_fanout: Some(1_000),
            atlas_epoch_bumps: Some(1),
            ..FrameProfile::default()
        };
        let json = serde_json::to_value(profile).expect("profile serializes");
        assert_eq!(json["atlas_fanout"], 1_000);
        assert_eq!(json["atlas_epoch_bumps"], 1);
    }

    #[test]
    fn frame_class_ranks_by_promotion_order() {
        assert!(FrameClass::Idle.rank() < FrameClass::Deferred.rank());
        assert!(FrameClass::Deferred.rank() < FrameClass::A11y.rank());
        assert!(FrameClass::A11y.rank() < FrameClass::Input.rank());
        assert!(FrameClass::Input.rank() < FrameClass::Incremental.rank());
        assert!(FrameClass::Incremental.rank() < FrameClass::Text.rank());
        assert!(FrameClass::Text.rank() < FrameClass::Structural.rank());
        assert!(FrameClass::Structural.rank() < FrameClass::Full.rank());
        assert!(FrameClass::Full.rank() < FrameClass::Bulk.rank());
    }

    #[test]
    fn a_committed_profile_is_the_latest_and_its_index_resolves_it() {
        let mut profiles = FrameProfiles::default();
        assert!(profiles.latest().is_none());
        assert!(profiles.at(index(1)).is_none());

        profiles.install(
            index(1),
            FrameProfile {
                window: 3,
                total_ns: 10,
                ..FrameProfile::default()
            },
            true,
        );
        assert_eq!(profiles.latest().map(|profile| profile.total_ns), Some(10));
        assert_eq!(profiles.at(index(1)).map(|profile| profile.window), Some(3));
        assert!(profiles.at(index(2)).is_none());
    }

    #[test]
    fn an_idle_attempt_never_overwrites_a_committed_profile() {
        let mut profiles = FrameProfiles::default();
        profiles.install(
            index(4),
            FrameProfile {
                frame_class: FrameClass::Full,
                gpu_ns: None,
                ..FrameProfile::default()
            },
            true,
        );
        profiles.install(
            index(4),
            FrameProfile {
                frame_class: FrameClass::Idle,
                ..FrameProfile::default()
            },
            false,
        );

        assert_eq!(
            profiles.latest().map(|profile| profile.frame_class),
            Some(FrameClass::Idle)
        );
        let committed = profiles.at(index(4)).expect("committed profile");
        assert_eq!(committed.frame_class, FrameClass::Full);
        assert!(committed.gpu_ns.is_none());
        assert_eq!(
            profiles
                .committed_mut(index(4))
                .map(|profile| profile.frame_class),
            Some(FrameClass::Full)
        );
    }

    #[test]
    fn the_committed_ring_keeps_the_latest_history_only() {
        let mut profiles = FrameProfiles::default();
        for value in 1..=FRAME_PROFILE_HISTORY + 1 {
            let value = u32::try_from(value).expect("history fits u32");
            profiles.install(
                index(value),
                FrameProfile {
                    total_ns: u64::from(value),
                    ..FrameProfile::default()
                },
                true,
            );
        }
        assert!(
            profiles.at(index(1)).is_none(),
            "最旧的一帧必须被环形缓冲淘汰"
        );
        for value in 2..=FRAME_PROFILE_HISTORY + 1 {
            let value = u32::try_from(value).expect("history fits u32");
            assert_eq!(
                profiles.at(index(value)).map(|profile| profile.total_ns),
                Some(u64::from(value))
            );
        }
    }
}
