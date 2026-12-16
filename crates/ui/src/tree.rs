use std::{ops::Range, rc::Rc, sync::Arc};

use ahash::AHashMap;
use bitflags::bitflags;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    animation::MotionTable,
    error::NodeError,
    math::{
        Affine2D, CornerRadii, LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, LogicalSize,
        nn_f32, px, sd_rounded_rect,
    },
    reactive::GenSlab,
    style::{Cursor, InheritedPatch, InheritedStyle, LayoutStyle, VisualStyle},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId {
    index: u32,
    generation: u32,
}

impl WindowId {
    pub(crate) const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }
    pub const fn index(self) -> u32 {
        self.index
    }
    pub const fn generation(self) -> u32 {
        self.generation
    }
    pub const fn tag(self) -> u16 {
        ((self.index ^ self.generation.wrapping_mul(2_654_435_761)) & 0xFFFF) as u16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId {
    index: u32,
    generation: u32,
    window_tag: u16,
}

impl NodeId {
    pub(crate) const fn new(index: u32, generation: u32, window_tag: u16) -> Self {
        Self {
            index,
            generation,
            window_tag,
        }
    }
    pub const fn index(self) -> u32 {
        self.index
    }
    pub const fn generation(self) -> u32 {
        self.generation
    }
    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }
    pub(crate) const fn to_taffy(self) -> taffy::NodeId {
        taffy::NodeId::new(self.index as u64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextNodeId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageNodeId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChartNodeId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NodeKind {
    #[default]
    Box,
    Text(TextNodeId),
    Image(ImageNodeId),
    Chart(ChartNodeId),
    BrandLoader,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct DirtyFlags: u8 {
        const STYLE_CASCADE = 1 << 0;
        const LAYOUT        = 1 << 1;
        const PAINT         = 1 << 2;
        const A11Y          = 1 << 3;
    }
}

#[derive(Default)]
pub struct DirtyQueues {
    pub style_cascade: Vec<NodeId>,
    pub layout_roots: Vec<NodeId>,
    pub paint_nodes: Vec<NodeId>,
    pub a11y_nodes: Vec<NodeId>,
    pub removed_rects: Vec<[f32; 4]>,
    pub paint_dirty: bool,
    pub layout_dirty: bool,
    pub full_paint: bool,
    pub a11y_dirty: bool,
    pub a11y_full: bool,
}

fn in_rounded(r: LogicalRect, radii: CornerRadii, tf: Affine2D, pt: LogicalPoint) -> bool {
    let p = if tf.is_identity() {
        pt
    } else if let Some(inv) = tf.inverse() {
        inv.transform_point(pt)
    } else {
        return false;
    };
    if !r.contains(p) {
        return false;
    }
    if radii.is_zero() {
        return true;
    }
    let c = r.center();
    sd_rounded_rect(
        [p.x.0 - c.x.0, p.y.0 - c.y.0],
        [r.size.width.0 * 0.5, r.size.height.0 * 0.5],
        radii.to_array(),
    ) <= 0.0
}

#[derive(Clone, Copy, Debug)]
struct HitClip {
    rect: LogicalRect,
    radii: CornerRadii,
    transform: Affine2D,
    parent: u32,
    motion_id: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Hitbox {
    pub node: NodeId,
    pub local_rect: LogicalRect,
    pub base_local_rect: LogicalRect,
    pub has_rect_override: bool,
    pub world_aabb: LogicalRect,
    pub world_transform: Affine2D,
    pub corner_radii: CornerRadii,
    pub clip_id: u32,
    pub motion_id: u32,
    pub pointer_events: bool,
    pub enabled: bool,
    pub cursor: Cursor,
}

impl Hitbox {
    fn hit(&self, pt: LogicalPoint, clips: &[HitClip]) -> bool {
        if !self.pointer_events
            || self.local_rect.size.width.0 <= 0.5
            || self.local_rect.size.height.0 <= 0.5
            || !self.world_aabb.contains(pt)
        {
            return false;
        }
        let mut cid = self.clip_id;
        for _ in 0..64 {
            let Some(clip) = (cid != u32::MAX).then(|| clips.get(cid as usize)).flatten() else {
                break;
            };
            if !in_rounded(clip.rect, clip.radii, clip.transform, pt) {
                return false;
            }
            cid = clip.parent;
        }
        in_rounded(self.local_rect, self.corner_radii, self.world_transform, pt)
    }
}

#[derive(Default, Clone, Debug)]
pub struct HitboxList {
    boxes: Vec<Hitbox>,
    clips: Vec<HitClip>,
    rect_override_indices: SmallVec<[u32; 8]>,
}

impl HitboxList {
    pub const NO_CLIP: u32 = u32::MAX;
    pub fn clear(&mut self) {
        self.boxes.clear();
        self.clips.clear();
        self.rect_override_indices.clear();
    }
    pub fn push_clip(
        &mut self,
        parent: u32,
        rect: LogicalRect,
        radii: CornerRadii,
        transform: Affine2D,
        motion_id: u32,
    ) -> u32 {
        let id = self.clips.len() as u32;
        self.clips.push(HitClip {
            rect,
            radii,
            transform,
            parent,
            motion_id,
        });
        id
    }
    pub fn push(&mut self, hb: Hitbox) {
        if hb.has_rect_override {
            self.rect_override_indices.push(self.boxes.len() as u32);
        }
        self.boxes.push(hb);
    }
    fn rebuild_rect_override_indices(&mut self) {
        self.rect_override_indices.clear();
        for (i, hb) in self.boxes.iter().enumerate() {
            if hb.has_rect_override {
                self.rect_override_indices.push(i as u32);
            }
        }
    }
    pub fn update_node_rect_override(&mut self, node: NodeId, rect: [f32; 4]) {
        for &idx in &self.rect_override_indices {
            let hb = &mut self.boxes[idx as usize];
            if hb.node == node {
                let lr = LogicalRect::new(
                    px(rect[0]),
                    px(rect[1]),
                    px(rect[2].max(0.0)),
                    px(rect[3].max(0.0)),
                );
                hb.local_rect = lr;
                hb.world_aabb = if hb.world_transform.is_identity() {
                    lr
                } else {
                    hb.world_transform.transform_rect(lr)
                };
            }
        }
    }
    pub fn sync_motion(&mut self, motion: &MotionTable, dpr: f32) {
        for clip in &mut self.clips {
            if clip.motion_id != 0 {
                clip.transform = motion.logical_affine(clip.motion_id, dpr);
            }
        }
        let mut override_flipped = false;
        for hb in &mut self.boxes {
            if hb.motion_id != 0 {
                let tf = motion.logical_affine(hb.motion_id, dpr);
                let rect_ov = motion.logical_rect_override(hb.motion_id, dpr);
                let next_local = rect_ov.unwrap_or(hb.base_local_rect);
                let next_has = rect_ov.is_some();
                if tf != hb.world_transform
                    || next_local != hb.local_rect
                    || next_has != hb.has_rect_override
                {
                    override_flipped |= next_has != hb.has_rect_override;
                    hb.world_transform = tf;
                    hb.local_rect = next_local;
                    hb.has_rect_override = next_has;
                    hb.world_aabb = if tf.is_identity() {
                        next_local
                    } else {
                        tf.transform_rect(next_local)
                    };
                }
            }
        }
        if override_flipped {
            self.rebuild_rect_override_indices();
        }
    }
    pub(crate) fn remove_matching(&mut self, pred: impl Fn(NodeId) -> bool) {
        self.boxes.retain(|b| !pred(b.node));
        self.rebuild_rect_override_indices();
    }
    pub fn hit_test(&self, pt: LogicalPoint) -> Option<Hitbox> {
        self.boxes
            .iter()
            .rev()
            .find(|hb| hb.hit(pt, &self.clips))
            .copied()
    }
}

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

#[derive(Clone, Debug, Default)]
pub struct ScrollState {
    pub axes: ScrollAxes,
    pub offset: LogicalPoint,
    pub viewport: LogicalSize,
    pub content: LogicalSize,
}

impl ScrollState {
    pub fn new(axes: ScrollAxes) -> Self {
        Self {
            axes,
            ..Self::default()
        }
    }
    pub fn max_offset(&self) -> LogicalPoint {
        let ax = |en, c, v| {
            if en {
                (nn_f32(c) - nn_f32(v)).max(0.0)
            } else {
                0.0
            }
        };
        LogicalPoint::new(
            px(ax(
                self.axes.allows_x(),
                self.content.width.0,
                self.viewport.width.0,
            )),
            px(ax(
                self.axes.allows_y(),
                self.content.height.0,
                self.viewport.height.0,
            )),
        )
    }
    pub fn clamp(&mut self) -> bool {
        let (max, ox, oy) = (self.max_offset(), self.offset.x.0, self.offset.y.0);
        let cl = |v: f32, hi: f32| if v.is_finite() { v.clamp(0.0, hi) } else { 0.0 };
        let (nx, ny) = (cl(ox, max.x.0), cl(oy, max.y.0));
        self.offset = LogicalPoint::new(px(nx), px(ny));
        !ox.is_finite() || !oy.is_finite() || (nx - ox).abs() > 1e-4 || (ny - oy).abs() > 1e-4
    }
    pub fn apply_delta(&mut self, delta: LogicalPoint) -> LogicalPoint {
        self.clamp();
        let (max, cx, cy) = (self.max_offset(), self.offset.x.0, self.offset.y.0);
        let dv = |en, v: f32| if en && v.is_finite() { v } else { 0.0 };
        let (nx, ny) = (
            (cx + dv(self.axes.allows_x(), delta.x.0)).clamp(0.0, max.x.0),
            (cy + dv(self.axes.allows_y(), delta.y.0)).clamp(0.0, max.y.0),
        );
        self.offset = LogicalPoint::new(px(nx), px(ny));
        LogicalPoint::new(px(nx - cx), px(ny - cy))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VirtualListState {
    pub item_count: usize,
    pub item_height: LogicalPx,
    pub overscan: usize,
}

impl VirtualListState {
    pub const fn uniform(item_count: usize, item_height: LogicalPx, overscan: usize) -> Self {
        Self {
            item_count,
            item_height,
            overscan,
        }
    }
    pub fn index_at(&self, offset: LogicalPx) -> usize {
        let s = nn_f32(self.item_height.0);
        if self.item_count == 0 || s <= 0.0 {
            0
        } else {
            ((f64::from(nn_f32(offset.0)) / f64::from(s))
                .floor()
                .max(0.0) as usize)
                .min(self.item_count - 1)
        }
    }
    pub fn compute_visible_range(&self, scroll_y: LogicalPx, vp_h: LogicalPx) -> Range<usize> {
        if self.item_count == 0 || !vp_h.0.is_finite() || vp_h.0 <= 0.0 {
            return 0..0;
        }
        let sy = nn_f32(scroll_y.0);
        let first = self.index_at(px(sy));
        let last = self
            .index_at(px(if (sy + vp_h.0).is_finite() {
                sy + vp_h.0
            } else {
                f32::MAX
            }))
            .max(first);
        let start = first.saturating_sub(self.overscan);
        let end = last
            .saturating_add(1)
            .saturating_add(self.overscan)
            .min(self.item_count);
        start..end.max(start)
    }
    pub fn total_height(&self) -> LogicalPx {
        px(nn_f32(self.item_height.0) * self.item_count as f32)
    }
}

#[derive(Default)]
pub struct ScrollStore {
    containers: AHashMap<NodeId, ScrollState>,
    mutated: Vec<NodeId>,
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
        self.mutated.retain(|&n| n != node);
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
    pub(crate) fn mark_mutated(&mut self, node: NodeId) {
        if !self.mutated.contains(&node) {
            self.mutated.push(node);
        }
    }
    pub(crate) fn take_mutated(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.mutated)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutGeometry {
    pub local_rect: LogicalRect,
    pub world_rect: LogicalRect,
    pub content_size: LogicalSize,
    pub border: LogicalEdges,
    pub physical_rect: [f32; 4],
    pub device_rect: [i32; 4],
    pub overflow_hidden: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusPolicy {
    #[default]
    None,
    PointerOnly,
    TabStop,
}

#[derive(Clone, Debug, Default)]
pub struct RareData {
    pub focus_policy: FocusPolicy,
    pub is_popup_root: bool,
    pub z_index: i32,
    pub pointer_transparent: bool,
    pub hidden_text_stale: bool,
    pub a11y_role: Option<accesskit::Role>,
    pub a11y_label: Option<SmolStr>,
    pub a11y_value: Option<SmolStr>,
    pub a11y_hidden: bool,
    pub a11y_toggled: Option<accesskit::Toggled>,
    pub a11y_expanded: Option<bool>,
    pub a11y_selected: Option<bool>,
    pub a11y_multiselectable: bool,
    pub a11y_modal: bool,
    pub a11y_numeric: Option<(f64, f64, f64)>,
    pub tooltip: Option<crate::tooltip::TooltipSource>,
}

#[derive(Default)]
pub(crate) struct NodeCore {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: SmallVec<[NodeId; 4]>,
    pub dirty: DirtyFlags,
    pub layout_style: Rc<LayoutStyle>,
    pub layout_style_version: u64,
    pub visual_style: Arc<VisualStyle>,
    pub inherited_patch: InheritedPatch,
    pub inherited_style: Arc<InheritedStyle>,
    pub geometry: LayoutGeometry,
    pub rare: Option<Box<RareData>>,
}

macro_rules! slot_getters {
    ($($vis:vis fn $name:ident(&self, id: NodeId) -> $ret:ty { |$c:ident| $body:expr })*) => {
        $($vis fn $name(&self, id: NodeId) -> $ret { let $c = self.slot(id); $body })*
    };
}

pub struct DomTree {
    window_tag: u16,
    nodes: GenSlab<NodeCore>,
    root: NodeId,
    live_count: usize,
    style_clock: u64,
    pub dirty: DirtyQueues,
}

impl DomTree {
    pub fn new(window_id: WindowId) -> Self {
        let window_tag = window_id.tag();
        let all =
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y;
        let mut nodes = GenSlab::default();
        let (idx, g) = nodes.insert(NodeCore {
            layout_style: LayoutStyle::default_rc(),
            layout_style_version: 1,
            visual_style: VisualStyle::default_arc(),
            inherited_style: InheritedStyle::root_default(),
            dirty: all,
            ..Default::default()
        });
        let root = NodeId::new(idx, g, window_tag);
        Self {
            window_tag,
            nodes,
            root,
            live_count: 1,
            style_clock: 1,
            dirty: DirtyQueues {
                style_cascade: vec![root],
                layout_roots: vec![root],
                paint_nodes: vec![root],
                a11y_nodes: vec![root],
                removed_rects: Vec::new(),
                paint_dirty: true,
                layout_dirty: true,
                full_paint: true,
                a11y_dirty: true,
                a11y_full: true,
            },
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub const fn live_count(&self) -> usize {
        self.live_count
    }
    pub fn slots_len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_alive(&self, id: NodeId) -> bool {
        id.window_tag == self.window_tag && self.nodes.alive(id.index, id.generation)
    }
    pub fn validate(&self, id: NodeId) -> Result<(), NodeError> {
        if id.window_tag != self.window_tag {
            Err(NodeError::WindowMismatch)
        } else if self.nodes.alive(id.index, id.generation) {
            Ok(())
        } else {
            Err(NodeError::StaleNode)
        }
    }
    pub(crate) fn slot(&self, id: NodeId) -> Option<&NodeCore> {
        (id.window_tag == self.window_tag)
            .then(|| self.nodes.get(id.index, id.generation))
            .flatten()
    }
    pub(crate) fn slot_mut(&mut self, id: NodeId) -> Option<&mut NodeCore> {
        (id.window_tag == self.window_tag)
            .then(|| self.nodes.get_mut(id.index, id.generation))
            .flatten()
    }
    pub(crate) fn node_id_from_index(&self, index: u32) -> Option<NodeId> {
        let (g, _) = self.nodes.get_by_index(index)?;
        Some(NodeId::new(index, g, self.window_tag))
    }
    pub(crate) fn node_id_from_bits(&self, bits: u64) -> Option<NodeId> {
        let index = bits as u32;
        let generation = (bits >> 32) as u32;
        let candidate = NodeId::new(index, generation, self.window_tag);
        self.is_alive(candidate).then_some(candidate)
    }

    slot_getters! {
        pub fn parent(&self, id: NodeId) -> Option<NodeId> { |c| c?.parent }
        pub fn children_slice(&self, id: NodeId) -> &[NodeId] { |c| c.map_or(&[], |n| n.children.as_slice()) }
        pub fn first_child(&self, id: NodeId) -> Option<NodeId> { |c| c?.children.first().copied() }
        pub fn child_count(&self, id: NodeId) -> usize { |c| c.map_or(0, |n| n.children.len()) }
        pub fn children(&self, id: NodeId) -> std::iter::Copied<std::slice::Iter<'_, NodeId>> { |c| c.map_or(&[][..], |n| n.children.as_slice()).iter().copied() }
        pub fn kind(&self, id: NodeId) -> Option<NodeKind> { |c| Some(c?.kind) }
        pub fn layout_style(&self, id: NodeId) -> Option<&Rc<LayoutStyle>> { |c| Some(&c?.layout_style) }
        pub(crate) fn layout_style_version(&self, id: NodeId) -> u64 { |c| c.map_or(0, |n| n.layout_style_version) }
        pub fn visual_style(&self, id: NodeId) -> Option<&Arc<VisualStyle>> { |c| Some(&c?.visual_style) }
        pub fn inherited_style(&self, id: NodeId) -> Option<&Arc<InheritedStyle>> { |c| Some(&c?.inherited_style) }
        pub fn geometry(&self, id: NodeId) -> Option<LayoutGeometry> { |c| Some(c?.geometry) }
        pub fn rare(&self, id: NodeId) -> Option<&RareData> { |c| c?.rare.as_deref() }
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let ch = self.children_slice(self.slot(id)?.parent?);
        ch.iter()
            .position(|&c| c == id)
            .and_then(|i| ch.get(i + 1).copied())
    }
    pub fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        std::iter::successors(self.parent(node), |&c| self.parent(c)).any(|c| c == ancestor)
    }
    pub fn is_same_or_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        ancestor == node || self.is_ancestor(ancestor, node)
    }
    pub fn is_effectively_visible(&self, node: NodeId) -> bool {
        std::iter::successors(Some(node), |&n| self.parent(n)).all(|n| {
            self.slot(n).is_some_and(|c| {
                c.layout_style.taffy.display != taffy::style::Display::None
                    && c.inherited_style.visible
            })
        })
    }

    pub fn create_node(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        layout_style: Rc<LayoutStyle>,
        visual_style: Arc<VisualStyle>,
    ) -> Result<NodeId, NodeError> {
        let p = self.slot_ref_checked(parent)?;
        if !matches!(p.kind, NodeKind::Box) {
            return Err(NodeError::LeafParent);
        }
        let parent_inh = Arc::clone(&p.inherited_style);
        self.style_clock = self.style_clock.wrapping_add(1).max(1);
        let (index, generation) = self.nodes.insert(NodeCore {
            kind,
            layout_style,
            layout_style_version: self.style_clock,
            visual_style,
            inherited_style: parent_inh,
            ..Default::default()
        });
        let id = NodeId::new(index, generation, self.window_tag);
        self.live_count += 1;
        self.attach_child(parent, id);
        self.mark_dirty(parent, DirtyFlags::A11Y);
        self.mark_dirty(
            id,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(id)
    }

    pub fn reparent(&mut self, child: NodeId, new_parent: NodeId) -> Result<(), NodeError> {
        self.validate(child)?;
        self.validate(new_parent)?;
        if child == self.root || child == new_parent || self.is_ancestor(child, new_parent) {
            return Err(NodeError::Cycle);
        }
        if self
            .slot(new_parent)
            .is_some_and(|p| !matches!(p.kind, NodeKind::Box))
        {
            return Err(NodeError::LeafParent);
        }
        let old_p = self.parent(child).expect("non-root has parent");
        if old_p == new_parent {
            return Ok(());
        }
        self.detach_from_parent(child);
        self.mark_dirty(
            old_p,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.attach_child(new_parent, child);
        self.mark_dirty(
            new_parent,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        self.mark_dirty(
            child,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(())
    }

    pub fn reorder_child(
        &mut self,
        parent: NodeId,
        child: NodeId,
        target_index: usize,
    ) -> Result<bool, NodeError> {
        self.validate(parent)?;
        self.validate(child)?;
        if self.parent(child) != Some(parent) {
            return Err(NodeError::Cycle);
        }
        let pc = self.slot_mut(parent).expect("validated parent");
        let len = pc.children.len();
        if len <= 1 {
            return Ok(false);
        }
        let cur_idx = pc
            .children
            .iter()
            .position(|&c| c == child)
            .expect("child present in parent");
        let clamped = target_index.min(len - 1);
        if cur_idx == clamped {
            return Ok(false);
        }
        if cur_idx < clamped {
            pc.children[cur_idx..=clamped].rotate_left(1);
        } else {
            pc.children[clamped..=cur_idx].rotate_right(1);
        }
        self.mark_dirty(
            parent,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(true)
    }

    pub fn remove_subtree(&mut self, node: NodeId) -> Result<SmallVec<[NodeId; 8]>, NodeError> {
        self.validate(node)?;
        if node == self.root {
            return Err(NodeError::Cycle);
        }
        let old_p = self.parent(node).expect("non-root has parent");
        self.detach_from_parent(node);
        let (mut stack, mut nodes): (SmallVec<[NodeId; 8]>, SmallVec<[NodeId; 8]>) =
            (SmallVec::from_elem(node, 1), SmallVec::new());
        while let Some(cur) = stack.pop() {
            let core = self
                .nodes
                .remove(cur.index, cur.generation)
                .expect("live subtree node");
            stack.extend(core.children);
            self.live_count -= 1;
            nodes.push(cur);
        }
        self.mark_dirty(
            old_p,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(nodes)
    }

    fn detach_from_parent(&mut self, child: NodeId) {
        let pid = self
            .slot_mut(child)
            .and_then(|c| c.parent.take())
            .expect("detached node has parent");
        let pc = self.slot_mut(pid).expect("parent is live");
        let pos = pc
            .children
            .iter()
            .position(|&c| c == child)
            .expect("child in parent");
        pc.children.remove(pos);
    }

    fn attach_child(&mut self, parent: NodeId, child: NodeId) {
        self.slot_mut(parent)
            .expect("parent is live")
            .children
            .push(child);
        self.slot_mut(child).expect("child is live").parent = Some(parent);
    }

    fn slot_ref_checked(&self, id: NodeId) -> Result<&NodeCore, NodeError> {
        if id.window_tag != self.window_tag {
            Err(NodeError::WindowMismatch)
        } else {
            self.nodes
                .get(id.index, id.generation)
                .ok_or(NodeError::StaleNode)
        }
    }

    fn slot_checked(&mut self, id: NodeId) -> Result<&mut NodeCore, NodeError> {
        if id.window_tag != self.window_tag {
            Err(NodeError::WindowMismatch)
        } else {
            self.nodes
                .get_mut(id.index, id.generation)
                .ok_or(NodeError::StaleNode)
        }
    }

    pub fn set_geometry(&mut self, id: NodeId, geom: LayoutGeometry) {
        if let Some(c) = self.slot_mut(id) {
            let changed = c.geometry != geom;
            c.geometry = geom;
            if changed {
                self.mark_dirty(id, DirtyFlags::A11Y);
            }
        }
    }

    pub fn set_layout_style(
        &mut self,
        id: NodeId,
        style: Rc<LayoutStyle>,
    ) -> Result<bool, NodeError> {
        let ver = self.style_clock.wrapping_add(1).max(1);
        let c = self.slot_checked(id)?;
        if Rc::ptr_eq(&c.layout_style, &style) || *c.layout_style == *style {
            return Ok(false);
        }
        (c.layout_style, c.layout_style_version) = (style, ver);
        self.style_clock = ver;
        self.mark_dirty(
            id,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(true)
    }

    pub(crate) fn set_layout_inset_silent(&mut self, id: NodeId, origin: LogicalPoint) {
        self.style_clock = self.style_clock.wrapping_add(1).max(1);
        let ver = self.style_clock;
        if let Some(c) = self.slot_mut(id) {
            let a = taffy::style::LengthPercentageAuto::auto();
            let inset = taffy::Rect {
                left: taffy::style::LengthPercentageAuto::length(origin.x.0),
                top: taffy::style::LengthPercentageAuto::length(origin.y.0),
                right: a,
                bottom: a,
            };
            if c.layout_style.taffy.inset != inset {
                let mut next = (*c.layout_style).clone();
                next.taffy.inset = inset;
                (c.layout_style, c.layout_style_version) = (Rc::new(next), ver);
            }
        }
    }

    pub fn set_visual_style(
        &mut self,
        id: NodeId,
        style: Arc<VisualStyle>,
    ) -> Result<bool, NodeError> {
        let c = self.slot_checked(id)?;
        if Arc::ptr_eq(&c.visual_style, &style) || *c.visual_style == *style {
            return Ok(false);
        }
        c.visual_style = style;
        self.mark_dirty(id, DirtyFlags::PAINT);
        Ok(true)
    }

    pub fn set_inherited_patch(
        &mut self,
        id: NodeId,
        patch: InheritedPatch,
    ) -> Result<bool, NodeError> {
        let c = self.slot_checked(id)?;
        if c.inherited_patch == patch {
            return Ok(false);
        }
        c.inherited_patch = patch;
        self.mark_dirty(
            id,
            DirtyFlags::STYLE_CASCADE | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        Ok(true)
    }

    pub fn merge_inherited_patch(
        &mut self,
        id: NodeId,
        patch: InheritedPatch,
    ) -> Result<bool, NodeError> {
        let mut next = self.slot_checked(id)?.inherited_patch.clone();
        next.merge(&patch);
        self.set_inherited_patch(id, next)
    }

    pub fn rare_mut(&mut self, id: NodeId) -> Result<&mut RareData, NodeError> {
        Ok(self
            .slot_checked(id)?
            .rare
            .get_or_insert_with(Default::default))
    }

    pub fn mark_dirty(&mut self, id: NodeId, flags: DirtyFlags) {
        let Some(c) = self.slot_mut(id) else { return };
        let added = flags - c.dirty;
        c.dirty |= flags;
        if added.contains(DirtyFlags::STYLE_CASCADE) {
            self.dirty.style_cascade.push(id);
        }
        if flags.contains(DirtyFlags::PAINT) {
            self.dirty.paint_dirty = true;
            if added.contains(DirtyFlags::PAINT) {
                self.dirty.paint_nodes.push(id);
            }
        }
        if flags.contains(DirtyFlags::LAYOUT) {
            self.dirty.layout_dirty = true;
            if added.contains(DirtyFlags::LAYOUT) {
                self.dirty.layout_roots.push(id);
            }
        }
        if flags.contains(DirtyFlags::A11Y) {
            self.dirty.a11y_dirty = true;
            if added.contains(DirtyFlags::A11Y) {
                self.dirty.a11y_nodes.push(id);
            }
        }
    }

    pub(crate) fn drain_a11y_dirty(&mut self) -> (bool, Vec<NodeId>) {
        let full = std::mem::take(&mut self.dirty.a11y_full);
        self.dirty.a11y_dirty = false;
        let items = std::mem::take(&mut self.dirty.a11y_nodes);
        for &id in &items {
            self.clear_dirty_flag(id, DirtyFlags::A11Y);
        }
        (full, items)
    }

    pub fn clear_dirty_flag(&mut self, id: NodeId, flags: DirtyFlags) {
        if let Some(c) = self.slot_mut(id) {
            c.dirty.remove(flags);
        }
    }

    pub(crate) fn drain_dirty(&mut self, layout: bool) -> Vec<NodeId> {
        let (items, flag) = if layout {
            self.dirty.layout_dirty = false;
            (
                std::mem::take(&mut self.dirty.layout_roots),
                DirtyFlags::LAYOUT,
            )
        } else {
            (
                std::mem::take(&mut self.dirty.style_cascade),
                DirtyFlags::STYLE_CASCADE,
            )
        };
        for &id in &items {
            self.clear_dirty_flag(id, flag);
        }
        items
    }

    pub fn clear_all_dirty_queues(&mut self) {
        let _ = self.drain_dirty(false);
        let _ = self.drain_dirty(true);
        let paint_nodes = std::mem::take(&mut self.dirty.paint_nodes);
        for id in paint_nodes {
            self.clear_dirty_flag(id, DirtyFlags::PAINT);
        }
        self.dirty.removed_rects.clear();
        self.dirty.paint_dirty = false;
        self.dirty.full_paint = false;
    }

    pub(crate) fn cascade_inputs(
        &self,
        id: NodeId,
    ) -> Option<(Arc<InheritedStyle>, InheritedPatch, bool)> {
        let c = self.slot(id)?;
        Some((
            Arc::clone(&c.inherited_style),
            c.inherited_patch.clone(),
            c.rare.as_deref().is_some_and(|r| r.hidden_text_stale),
        ))
    }
    pub(crate) fn commit_inherited_style(&mut self, id: NodeId, next: Arc<InheritedStyle>) {
        if let Some(c) = self.slot_mut(id) {
            c.inherited_style = next;
        }
    }
    pub(crate) fn set_hidden_text_stale(&mut self, id: NodeId, stale: bool) {
        if stale {
            let _ = self.rare_mut(id).map(|r| r.hidden_text_stale = true);
        } else if let Some(r) = self.slot_mut(id).and_then(|c| c.rare.as_deref_mut()) {
            r.hidden_text_stale = false;
        }
    }
}
