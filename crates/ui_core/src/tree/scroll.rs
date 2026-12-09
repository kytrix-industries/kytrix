use ahash::HashMap;

use crate::{
    math::{LogicalPoint, LogicalPx, LogicalSize, px},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScrollAxes {
    #[default]
    Vertical,
    Horizontal,
    Both,
}

impl ScrollAxes {
    pub const fn allows_x(self) -> bool {
        matches!(self, Self::Horizontal | Self::Both)
    }

    pub const fn allows_y(self) -> bool {
        matches!(self, Self::Vertical | Self::Both)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollInertia {
    pub velocity_x: f32,
    pub velocity_y: f32,
    pub active_x: bool,
    pub active_y: bool,
}

impl ScrollInertia {
    pub const FRICTION_PER_SEC: f32 = 5.5;
    pub const STOP_VELOCITY: f32 = 8.0;

    pub fn is_active(self) -> bool {
        self.active_x || self.active_y
    }

    pub fn start(&mut self, vx: f32, vy: f32, axes: ScrollAxes) {
        self.velocity_x = if axes.allows_x() && vx.is_finite() {
            vx
        } else {
            0.0
        };
        self.velocity_y = if axes.allows_y() && vy.is_finite() {
            vy
        } else {
            0.0
        };
        self.active_x = self.velocity_x.abs() >= Self::STOP_VELOCITY;
        self.active_y = self.velocity_y.abs() >= Self::STOP_VELOCITY;
    }

    pub fn cancel(&mut self) {
        self.velocity_x = 0.0;
        self.velocity_y = 0.0;
        self.active_x = false;
        self.active_y = false;
    }

    pub fn step(&mut self, dt_secs: f32) -> LogicalPoint {
        if dt_secs <= 0.0 || !dt_secs.is_finite() {
            return LogicalPoint::ZERO;
        }
        let decay = (-Self::FRICTION_PER_SEC * dt_secs).exp();
        let integral = (1.0 - decay) / Self::FRICTION_PER_SEC;
        let dx = if self.active_x {
            let d = self.velocity_x * integral;
            self.velocity_x *= decay;
            if self.velocity_x.abs() < Self::STOP_VELOCITY {
                self.velocity_x = 0.0;
                self.active_x = false;
            }
            d
        } else {
            0.0
        };
        let dy = if self.active_y {
            let d = self.velocity_y * integral;
            self.velocity_y *= decay;
            if self.velocity_y.abs() < Self::STOP_VELOCITY {
                self.velocity_y = 0.0;
                self.active_y = false;
            }
            d
        } else {
            0.0
        };
        LogicalPoint::new(px(dx), px(dy))
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScrollState {
    pub axes: ScrollAxes,
    pub offset: LogicalPoint,
    pub viewport: LogicalSize,
    pub content: LogicalSize,
    pub inertia: ScrollInertia,
}

impl ScrollState {
    pub fn new(axes: ScrollAxes) -> Self {
        Self {
            axes,
            ..Self::default()
        }
    }

    pub fn max_offset(&self) -> LogicalPoint {
        let mx = if self.axes.allows_x() {
            (self.content.width.value() - self.viewport.width.value()).max(0.0)
        } else {
            0.0
        };
        let my = if self.axes.allows_y() {
            (self.content.height.value() - self.viewport.height.value()).max(0.0)
        } else {
            0.0
        };
        LogicalPoint::new(px(mx), px(my))
    }

    pub fn clamp(&mut self) -> bool {
        let max = self.max_offset();
        let nx = self.offset.x.value().clamp(0.0, max.x.value());
        let ny = self.offset.y.value().clamp(0.0, max.y.value());
        let changed =
            (nx - self.offset.x.value()).abs() > 1e-4 || (ny - self.offset.y.value()).abs() > 1e-4;
        self.offset = LogicalPoint::new(px(nx), px(ny));
        changed
    }

    pub fn apply_delta(&mut self, delta: LogicalPoint) -> LogicalPoint {
        let max = self.max_offset();
        let req_x = if self.axes.allows_x() {
            delta.x.value()
        } else {
            0.0
        };
        let req_y = if self.axes.allows_y() {
            delta.y.value()
        } else {
            0.0
        };
        let next_x = (self.offset.x.value() + req_x).clamp(0.0, max.x.value());
        let next_y = (self.offset.y.value() + req_y).clamp(0.0, max.y.value());
        let consumed_x = next_x - self.offset.x.value();
        let consumed_y = next_y - self.offset.y.value();
        self.offset = LogicalPoint::new(px(next_x), px(next_y));
        if (consumed_x - req_x).abs() > 1e-3 {
            self.inertia.velocity_x = 0.0;
            self.inertia.active_x = false;
        }
        if (consumed_y - req_y).abs() > 1e-3 {
            self.inertia.velocity_y = 0.0;
            self.inertia.active_y = false;
        }
        LogicalPoint::new(px(consumed_x), px(consumed_y))
    }
}

#[derive(Clone, Debug)]
pub struct FenwickExtents {
    values: Vec<f32>,
    tree: Vec<f64>,
}

impl FenwickExtents {
    pub fn from_slice(extents: &[f32]) -> Self {
        let n = extents.len();
        let mut tree = vec![0.0_f64; n + 1];
        for (i, &v) in extents.iter().enumerate() {
            let v = if v.is_finite() && v > 0.0 {
                f64::from(v)
            } else {
                0.0
            };
            let mut idx = i + 1;
            while idx <= n {
                tree[idx] += v;
                idx += 1usize << idx.trailing_zeros();
            }
        }
        Self {
            values: extents.to_vec(),
            tree,
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn total(&self) -> f32 {
        self.prefix_sum(self.values.len()) as f32
    }

    pub fn get(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    pub fn set(&mut self, index: usize, value: f32) {
        if index >= self.values.len() {
            return;
        }
        let clean = if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        };
        let delta = f64::from(clean) - f64::from(self.values[index]);
        self.values[index] = clean;
        let n = self.values.len();
        let mut idx = index + 1;
        while idx <= n {
            self.tree[idx] += delta;
            idx += 1usize << idx.trailing_zeros();
        }
    }

    pub fn prefix_sum(&self, count: usize) -> f64 {
        let mut idx = count.min(self.values.len());
        let mut sum = 0.0_f64;
        while idx > 0 {
            sum += self.tree[idx];
            idx &= idx - 1;
        }
        sum
    }

    pub fn find_index(&self, offset: f32) -> usize {
        let target = f64::from(offset.max(0.0));
        let n = self.values.len();
        if n == 0 || target <= 0.0 {
            return 0;
        }
        let mut pos = 0usize;
        let mut acc = 0.0_f64;
        let mut bit = 1usize << (usize::BITS - 1 - n.leading_zeros());
        while bit > 0 {
            let next = pos + bit;
            if next <= n && acc + self.tree[next] <= target {
                acc += self.tree[next];
                pos = next;
            }
            bit >>= 1;
        }
        pos.min(n.saturating_sub(1))
    }
}

#[derive(Clone, Debug)]
pub enum VirtualItemExtents {
    Uniform(LogicalPx),
    Variable(FenwickExtents),
}

impl VirtualItemExtents {
    pub fn total(&self, count: usize) -> LogicalPx {
        match self {
            Self::Uniform(h) => px(h.value().max(0.0) * count as f32),
            Self::Variable(tree) => px(tree.total()),
        }
    }

    pub fn offset_of(&self, index: usize) -> LogicalPx {
        match self {
            Self::Uniform(h) => px(h.value().max(0.0) * index as f32),
            Self::Variable(tree) => px(tree.prefix_sum(index) as f32),
        }
    }

    pub fn extent_of(&self, index: usize) -> LogicalPx {
        match self {
            Self::Uniform(h) => *h,
            Self::Variable(tree) => px(tree.get(index)),
        }
    }

    pub fn index_at(&self, count: usize, offset: LogicalPx) -> usize {
        if count == 0 {
            return 0;
        }
        match self {
            Self::Uniform(h) => {
                let step = h.value().max(1.0);
                ((offset.value().max(0.0) / step).floor() as usize).min(count - 1)
            }
            Self::Variable(tree) => tree.find_index(offset.value()).min(count - 1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountedRow {
    pub item_index: usize,
    pub node: NodeId,
}

#[derive(Clone, Debug)]
pub struct VirtualListState {
    pub item_count: usize,
    pub extents: VirtualItemExtents,
    pub overscan: usize,
    pub mounted: Vec<MountedRow>,
    pub recycled: Vec<NodeId>,
    pub max_pool_size: usize,
    pub visible_range: core::ops::Range<usize>,
}

impl VirtualListState {
    pub fn uniform(item_count: usize, item_height: LogicalPx, overscan: usize) -> Self {
        Self {
            item_count,
            extents: VirtualItemExtents::Uniform(item_height),
            overscan,
            mounted: Vec::new(),
            recycled: Vec::new(),
            max_pool_size: 64,
            visible_range: 0..0,
        }
    }

    pub fn variable(extents: &[f32], overscan: usize) -> Self {
        Self {
            item_count: extents.len(),
            extents: VirtualItemExtents::Variable(FenwickExtents::from_slice(extents)),
            overscan,
            mounted: Vec::new(),
            recycled: Vec::new(),
            max_pool_size: 64,
            visible_range: 0..0,
        }
    }

    pub fn compute_visible_range(
        &self,
        scroll_y: LogicalPx,
        viewport_height: LogicalPx,
    ) -> core::ops::Range<usize> {
        if self.item_count == 0 || viewport_height.value() <= 0.0 {
            return 0..0;
        }
        let first = self.extents.index_at(self.item_count, scroll_y);
        let end_y = px(scroll_y.value() + viewport_height.value());
        let last = self.extents.index_at(self.item_count, end_y);
        let start = first.saturating_sub(self.overscan);
        let end = (last + 1 + self.overscan).min(self.item_count);
        start..end
    }

    pub fn total_height(&self) -> LogicalPx {
        self.extents.total(self.item_count)
    }
}

#[derive(Default)]
pub struct ScrollStore {
    containers: HashMap<NodeId, ScrollState>,
    virtual_lists: HashMap<NodeId, VirtualListState>,
}

impl ScrollStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_scroll(&mut self, node: NodeId, axes: ScrollAxes) {
        self.containers
            .entry(node)
            .and_modify(|s| s.axes = axes)
            .or_insert_with(|| ScrollState::new(axes));
    }

    pub fn remove_node(&mut self, node: NodeId) {
        self.containers.remove(&node);
        self.virtual_lists.remove(&node);
    }

    pub fn get(&self, node: NodeId) -> Option<&ScrollState> {
        self.containers.get(&node)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut ScrollState> {
        self.containers.get_mut(&node)
    }

    pub fn offset(&self, node: NodeId) -> LogicalPoint {
        self.containers
            .get(&node)
            .map_or(LogicalPoint::ZERO, |s| s.offset)
    }

    pub fn set_virtual_list(&mut self, node: NodeId, state: VirtualListState) {
        self.set_scroll(node, ScrollAxes::Vertical);
        self.virtual_lists.insert(node, state);
    }

    pub fn virtual_list(&self, node: NodeId) -> Option<&VirtualListState> {
        self.virtual_lists.get(&node)
    }

    pub fn virtual_list_mut(&mut self, node: NodeId) -> Option<&mut VirtualListState> {
        self.virtual_lists.get_mut(&node)
    }

    pub fn virtual_nodes(&self) -> Vec<NodeId> {
        self.virtual_lists.keys().copied().collect()
    }

    pub fn has_active_inertia(&self) -> bool {
        self.containers.values().any(|s| s.inertia.is_active())
    }

    pub fn step_inertia(&mut self, dt_secs: f32) -> Vec<NodeId> {
        let mut moved = Vec::new();
        for (&node, state) in &mut self.containers {
            if !state.inertia.is_active() {
                continue;
            }
            let delta = state.inertia.step(dt_secs);
            let consumed = state.apply_delta(delta);
            if consumed.x.value().abs() > 1e-4 || consumed.y.value().abs() > 1e-4 {
                moved.push(node);
            }
        }
        moved
    }

    pub fn clamp_all(&mut self) -> Vec<NodeId> {
        let mut clamped = Vec::new();
        for (&node, state) in &mut self.containers {
            if state.clamp() {
                clamped.push(node);
            }
        }
        clamped
    }

    pub fn cancel_all_inertia(&mut self) {
        for state in self.containers.values_mut() {
            state.inertia.cancel();
        }
    }
}
