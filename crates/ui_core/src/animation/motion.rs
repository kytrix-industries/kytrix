use ahash::AHashMap;

use crate::{
    animation::timeline::{AnimationTimeline, NodeMotionSnapshot},
    math::{Affine2D, Vec2},
    tree::NodeId,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuMotionSlot {
    pub affine_row0: [f32; 4],
    pub affine_row1: [f32; 4],
    pub color_override: [f32; 4],
    pub border_override: [f32; 4],
    pub params: [f32; 4],
}

impl Default for GpuMotionSlot {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl GpuMotionSlot {
    pub const IDENTITY: Self = Self {
        affine_row0: [1.0, 0.0, 0.0, 0.0],
        affine_row1: [0.0, 1.0, 0.0, 0.0],
        color_override: [0.0, 0.0, 0.0, 0.0],
        border_override: [0.0, 0.0, 0.0, 0.0],
        params: [1.0, 0.0, 0.0, 0.0],
    };

    pub fn from_snapshot(snap: NodeMotionSnapshot, pivot: Vec2) -> Self {
        let mut xf = Affine2D::IDENTITY;
        if snap.translate != Vec2::ZERO {
            xf = xf.then(Affine2D::translate(snap.translate.x, snap.translate.y));
        }
        if snap.rotate_rad != 0.0 || snap.scale != Vec2::ONE {
            xf = xf
                .then(Affine2D::translate(pivot.x, pivot.y))
                .then(Affine2D::rotate(snap.rotate_rad))
                .then(Affine2D::scale(snap.scale.x, snap.scale.y))
                .then(Affine2D::translate(-pivot.x, -pivot.y));
        }
        let fill = snap
            .fill
            .map(|c| c.to_premul_linear())
            .map_or([0.0; 4], |p| p.0);
        let border = snap
            .border_color
            .map(|c| c.to_premul_linear())
            .map_or([0.0; 4], |p| p.0);
        Self {
            affine_row0: [xf.m00, xf.m01, xf.tx, 0.0],
            affine_row1: [xf.m10, xf.m11, xf.ty, 0.0],
            color_override: fill,
            border_override: border,
            params: [
                snap.opacity.unwrap_or(1.0).clamp(0.0, 1.0),
                if snap.fill.is_some() { 1.0 } else { 0.0 },
                if snap.border_color.is_some() {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ],
        }
    }

    pub fn affine(&self) -> Affine2D {
        Affine2D {
            m00: self.affine_row0[0],
            m01: self.affine_row0[1],
            tx: self.affine_row0[2],
            m10: self.affine_row1[0],
            m11: self.affine_row1[1],
            ty: self.affine_row1[2],
        }
    }

    pub fn opacity(&self) -> f32 {
        self.params[0]
    }
}

#[derive(Clone, Debug)]
pub struct MotionTable {
    slots: Vec<GpuMotionSlot>,
    node_to_slot: AHashMap<NodeId, u32>,
    pivots: Vec<Vec2>,
    generation: u64,
}

impl Default for MotionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionTable {
    pub fn new() -> Self {
        Self {
            slots: vec![GpuMotionSlot::IDENTITY],
            node_to_slot: AHashMap::with_capacity(32),
            pivots: vec![Vec2::ZERO],
            generation: 1,
        }
    }

    pub fn clear(&mut self) {
        self.slots.truncate(1);
        self.pivots.truncate(1);
        self.slots[0] = GpuMotionSlot::IDENTITY;
        self.pivots[0] = Vec2::ZERO;
        self.node_to_slot.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn bind_node(&mut self, node: NodeId, pivot: Vec2, snap: NodeMotionSnapshot) -> u32 {
        if let Some(&slot_id) = self.node_to_slot.get(&node) {
            self.pivots[slot_id as usize] = pivot;
            self.slots[slot_id as usize] = GpuMotionSlot::from_snapshot(snap, pivot);
            self.generation = self.generation.wrapping_add(1);
            return slot_id;
        }
        let slot_id = self.slots.len() as u32;
        self.slots.push(GpuMotionSlot::from_snapshot(snap, pivot));
        self.pivots.push(pivot);
        self.node_to_slot.insert(node, slot_id);
        self.generation = self.generation.wrapping_add(1);
        slot_id
    }

    pub fn slot_of(&self, node: NodeId) -> u32 {
        self.node_to_slot.get(&node).copied().unwrap_or(0)
    }

    pub fn refresh_from_timeline(&mut self, timeline: &AnimationTimeline) -> bool {
        let mut changed = false;
        for (&node, &slot_id) in &self.node_to_slot {
            let idx = slot_id as usize;
            let pivot = self.pivots[idx];
            let next = GpuMotionSlot::from_snapshot(timeline.node_motion(node), pivot);
            if self.slots[idx] != next {
                self.slots[idx] = next;
                changed = true;
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }

    pub fn slots(&self) -> &[GpuMotionSlot] {
        &self.slots
    }

    pub fn get(&self, slot_id: u32) -> GpuMotionSlot {
        self.slots
            .get(slot_id as usize)
            .copied()
            .unwrap_or(GpuMotionSlot::IDENTITY)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}
