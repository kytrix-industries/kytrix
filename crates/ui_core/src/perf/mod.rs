pub mod gate;
pub mod memory;
pub mod probe;
pub mod profile;

pub(crate) use probe::{
    IdleReason, StageGuard, apply_observation, apply_timings, atlas_sample_due, attach_atlas,
    begin_frame, begin_input_action_scope, end_input_action_scope, finish, forget_window, mark,
    note_cache_invalidations, note_effect_work, note_idle_reason, note_input_action,
    note_input_dispatch, note_order_work, note_paint_chunks, note_paint_counts, note_stage,
    note_text_stale, note_text_work, promote_class,
};
#[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
pub(crate) use probe::{note_compose_counts, note_instance_reencoded};
pub(crate) use profile::{FrameClass, FrameProfile, FrameProfiles, Segment};
