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
        params: [1.0, 0.0, 0.0, 1.0],
    };

    pub fn from_snapshot(snap: NodeMotionSnapshot, pivot: Vec2) -> Self {
        Self::from_snapshot_scaled(snap, pivot, 1.0)
    }

    pub fn from_snapshot_scaled(snap: NodeMotionSnapshot, pivot: Vec2, dpr: f32) -> Self {
        let mut xf = Affine2D::IDENTITY;
        if snap.rotate_rad != 0.0 || snap.scale != Vec2::ONE {
            xf = Affine2D::translate(-pivot.x, -pivot.y);
            if snap.scale != Vec2::ONE {
                xf = xf.then(Affine2D::scale(snap.scale.x, snap.scale.y));
            }
            if snap.rotate_rad != 0.0 {
                xf = xf.then(Affine2D::rotate(snap.rotate_rad));
            }
            xf = xf.then(Affine2D::translate(
                pivot.x + snap.translate.x * dpr,
                pivot.y + snap.translate.y * dpr,
            ));
        } else if snap.translate != Vec2::ZERO {
            xf = Affine2D::translate(snap.translate.x * dpr, snap.translate.y * dpr);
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
            affine_row0: [xf.m00, xf.m10, xf.tx, 0.0],
            affine_row1: [xf.m01, xf.m11, xf.ty, 0.0],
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
                snap.rim_boost.unwrap_or(1.0).clamp(0.0, 4.0),
            ],
        }
    }

    pub fn compose_with_parent(self, parent: Self) -> Self {
        let xf = self.affine().then(parent.affine());
        let op = (parent.opacity() * self.opacity()).clamp(0.0, 1.0);
        Self {
            affine_row0: [xf.m00, xf.m10, xf.tx, 0.0],
            affine_row1: [xf.m01, xf.m11, xf.ty, 0.0],
            color_override: self.color_override,
            border_override: self.border_override,
            params: [op, self.params[1], self.params[2], self.params[3]],
        }
    }

    pub fn without_paint_overrides(mut self) -> Self {
        self.color_override = [0.0; 4];
        self.border_override = [0.0; 4];
        self.params[1] = 0.0;
        self.params[2] = 0.0;
        self.params[3] = 1.0;
        self
    }

    pub fn affine(&self) -> Affine2D {
        Affine2D {
            m00: self.affine_row0[0],
            m10: self.affine_row0[1],
            tx: self.affine_row0[2],
            m01: self.affine_row1[0],
            m11: self.affine_row1[1],
            ty: self.affine_row1[2],
        }
    }

    pub fn opacity(&self) -> f32 {
        self.params[0]
    }

    pub fn rim_boost(&self) -> f32 {
        self.params[3]
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotMeta {
    node: Option<NodeId>,
    parent_slot: u32,
    pivot: Vec2,
    dpr: f32,
    inherit_only: bool,
}

#[derive(Clone, Debug)]
pub struct MotionTable {
    slots: Vec<GpuMotionSlot>,
    meta: Vec<SlotMeta>,
    node_to_slot: AHashMap<NodeId, u32>,
    node_to_inherit_slot: AHashMap<NodeId, u32>,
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
            meta: vec![SlotMeta {
                node: None,
                parent_slot: 0,
                pivot: Vec2::ZERO,
                dpr: 1.0,
                inherit_only: true,
            }],
            node_to_slot: AHashMap::with_capacity(32),
            node_to_inherit_slot: AHashMap::with_capacity(32),
            generation: 1,
        }
    }

    pub fn clear(&mut self) {
        self.slots.truncate(1);
        self.meta.truncate(1);
        self.slots[0] = GpuMotionSlot::IDENTITY;
        self.meta[0] = SlotMeta {
            node: None,
            parent_slot: 0,
            pivot: Vec2::ZERO,
            dpr: 1.0,
            inherit_only: true,
        };
        self.node_to_slot.clear();
        self.node_to_inherit_slot.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn bind_node(&mut self, node: NodeId, pivot: Vec2, snap: NodeMotionSnapshot) -> u32 {
        self.bind_node_with_parent(node, 0, pivot, 1.0, snap).0
    }

    pub fn bind_node_with_parent(
        &mut self,
        node: NodeId,
        parent_slot: u32,
        pivot: Vec2,
        dpr: f32,
        snap: NodeMotionSnapshot,
    ) -> (u32, u32) {
        let local = GpuMotionSlot::from_snapshot_scaled(snap, pivot, dpr);
        let composed = if parent_slot != 0 {
            local.compose_with_parent(self.get(parent_slot))
        } else {
            local
        };
        let own_slot = if let Some(&slot_id) = self.node_to_slot.get(&node) {
            let idx = slot_id as usize;
            self.slots[idx] = composed;
            self.meta[idx] = SlotMeta {
                node: Some(node),
                parent_slot,
                pivot,
                dpr,
                inherit_only: false,
            };
            slot_id
        } else {
            let slot_id = self.slots.len() as u32;
            self.slots.push(composed);
            self.meta.push(SlotMeta {
                node: Some(node),
                parent_slot,
                pivot,
                dpr,
                inherit_only: false,
            });
            self.node_to_slot.insert(node, slot_id);
            slot_id
        };

        let inherited = composed.without_paint_overrides();
        let inherit_slot = if let Some(&slot_id) = self.node_to_inherit_slot.get(&node) {
            let idx = slot_id as usize;
            self.slots[idx] = inherited;
            self.meta[idx] = SlotMeta {
                node: None,
                parent_slot: own_slot,
                pivot,
                dpr,
                inherit_only: true,
            };
            slot_id
        } else {
            let slot_id = self.slots.len() as u32;
            self.slots.push(inherited);
            self.meta.push(SlotMeta {
                node: None,
                parent_slot: own_slot,
                pivot,
                dpr,
                inherit_only: true,
            });
            self.node_to_inherit_slot.insert(node, slot_id);
            slot_id
        };

        self.generation = self.generation.wrapping_add(1);
        (own_slot, inherit_slot)
    }

    pub fn slot_of(&self, node: NodeId) -> u32 {
        self.node_to_slot.get(&node).copied().unwrap_or(0)
    }

    pub fn inherit_slot_of(&self, node: NodeId) -> u32 {
        self.node_to_inherit_slot.get(&node).copied().unwrap_or(0)
    }

    pub fn has_slot(&self, node: NodeId) -> bool {
        self.node_to_slot.contains_key(&node)
    }

    pub fn refresh_from_timeline(&mut self, timeline: &AnimationTimeline) -> bool {
        let mut changed = false;
        for idx in 1..self.slots.len() {
            let meta = self.meta[idx];
            let next = if meta.inherit_only {
                self.slots[meta.parent_slot as usize].without_paint_overrides()
            } else if let Some(node) = meta.node {
                let local = GpuMotionSlot::from_snapshot_scaled(
                    timeline.node_motion(node),
                    meta.pivot,
                    meta.dpr,
                );
                if meta.parent_slot != 0 {
                    local.compose_with_parent(self.slots[meta.parent_slot as usize])
                } else {
                    local
                }
            } else {
                GpuMotionSlot::IDENTITY
            };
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
