use smallvec::SmallVec;

use super::NodeId;

#[derive(Default)]
pub(crate) struct PaintState {
    pub force_full_paint: bool,
    pub visited: usize,
    pub order_rebuilds: u64,
    pub order_splice_roots: usize,
    pub full_frames: u64,
    pub incremental_frames: u64,
    pub effect_repaints: u32,
    pub tail: SmallVec<[NodeId; 2]>,
    pub order_dirty: bool,
    pub order_epoch: u32,
    pub order_tracking: bool,
    pub order_splices: usize,
    pub order_frame_splices: usize,
    pub order_fallback: bool,
    pub permutation_marks: Vec<u32>,
    pub permutation_epoch: u32,
    pub painted_structure_epoch: u32,
    pub painted_scroll_reg_epoch: u32,
}

impl PaintState {
    pub(crate) fn new() -> Self {
        Self {
            order_tracking: true,
            ..Self::default()
        }
    }
}
