use smallvec::SmallVec;

use crate::{
    math::{Affine2D, CornerRadii, LogicalPoint, LogicalRect, sd_rounded_rect},
    style::Cursor,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitClip {
    pub rect: LogicalRect,
    pub radii: CornerRadii,
}

impl HitClip {
    pub fn contains(self, point: LogicalPoint) -> bool {
        if !self.rect.contains(point) {
            return false;
        }
        if self.radii.is_zero() {
            return true;
        }
        let half = [
            self.rect.size.width.value() * 0.5,
            self.rect.size.height.value() * 0.5,
        ];
        let center = self.rect.center();
        let p = [
            point.x.value() - center.x.value(),
            point.y.value() - center.y.value(),
        ];
        sd_rounded_rect(p, half, self.radii.to_array()) <= 0.0
    }
}

#[derive(Clone, Debug)]
pub struct Hitbox {
    pub node: NodeId,
    pub local_rect: LogicalRect,
    pub world_aabb: LogicalRect,
    pub world_transform: Affine2D,
    pub corner_radii: CornerRadii,
    pub clips: SmallVec<[HitClip; 4]>,
    pub pointer_events: bool,
    pub enabled: bool,
    pub cursor: Cursor,
    pub opaque: bool,
}

impl Hitbox {
    pub fn hit(&self, screen_point: LogicalPoint) -> bool {
        if !self.pointer_events || !self.world_aabb.contains(screen_point) {
            return false;
        }
        for clip in &self.clips {
            if !clip.contains(screen_point) {
                return false;
            }
        }
        let local_point = if self.world_transform.is_identity() {
            screen_point
        } else {
            let Some(inv) = self.world_transform.inverse() else {
                return false;
            };
            inv.transform_point(screen_point)
        };
        if !self.local_rect.contains(local_point) {
            return false;
        }
        if self.corner_radii.is_zero() {
            return true;
        }
        let half = [
            self.local_rect.size.width.value() * 0.5,
            self.local_rect.size.height.value() * 0.5,
        ];
        let center = self.local_rect.center();
        let p = [
            local_point.x.value() - center.x.value(),
            local_point.y.value() - center.y.value(),
        ];
        sd_rounded_rect(p, half, self.corner_radii.to_array()) <= 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitTestResult {
    pub node: NodeId,
    pub enabled: bool,
    pub cursor: Cursor,
}

#[derive(Default, Clone, Debug)]
pub struct HitboxList {
    boxes: Vec<Hitbox>,
}

impl HitboxList {
    pub fn new() -> Self {
        Self {
            boxes: Vec::with_capacity(256),
        }
    }

    pub fn clear(&mut self) {
        self.boxes.clear();
    }

    pub fn push(&mut self, hitbox: Hitbox) {
        self.boxes.push(hitbox);
    }

    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    pub fn items(&self) -> &[Hitbox] {
        &self.boxes
    }

    pub fn hit_test(&self, point: LogicalPoint) -> Option<HitTestResult> {
        for hitbox in self.boxes.iter().rev() {
            if hitbox.hit(point) {
                return Some(HitTestResult {
                    node: hitbox.node,
                    enabled: hitbox.enabled,
                    cursor: hitbox.cursor,
                });
            }
        }
        None
    }

    pub fn hit_test_all(&self, point: LogicalPoint) -> SmallVec<[NodeId; 8]> {
        let mut hits = SmallVec::new();
        for hitbox in self.boxes.iter().rev() {
            if hitbox.hit(point) {
                hits.push(hitbox.node);
                if hitbox.opaque {
                    break;
                }
            }
        }
        hits
    }
}
