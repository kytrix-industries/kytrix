use ahash::AHashMap;
use ui::math::{LogicalRect, LogicalSize, px};

use crate::{
    identity::{PaneId, SplitId},
    persistence::{PaneSpec, SplitOrientation, SplitRatio, WorkspaceLayout},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitSide {
    Head,
    Tail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentSplitInfo {
    pub split_id: SplitId,
    pub side: SplitSide,
    pub orientation: SplitOrientation,
    pub ratio: SplitRatio,
    pub sibling_leaf: Option<PaneId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitPlacement {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DockZone {
    Left,
    Right,
    Top,
    Bottom,
    CenterSwap,
    MergeTab,
}

impl DockZone {
    pub const fn to_split(self) -> Option<(SplitOrientation, SplitPlacement)> {
        match self {
            Self::Left => Some((SplitOrientation::Horizontal, SplitPlacement::Before)),
            Self::Right => Some((SplitOrientation::Horizontal, SplitPlacement::After)),
            Self::Top => Some((SplitOrientation::Vertical, SplitPlacement::Before)),
            Self::Bottom => Some((SplitOrientation::Vertical, SplitPlacement::After)),
            Self::CenterSwap | Self::MergeTab => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitNode {
    Leaf {
        pane_id: PaneId,
    },
    Split {
        id: SplitId,
        orientation: SplitOrientation,
        ratio: SplitRatio,
        head: Box<Self>,
        tail: Box<Self>,
    },
}

impl SplitNode {
    fn visit_panes(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf { pane_id } => out.push(pane_id.clone()),
            Self::Split { head, tail, .. } => {
                head.visit_panes(out);
                tail.visit_panes(out);
            }
        }
    }

    fn visit_splits(&self, out: &mut Vec<SplitId>) {
        if let Self::Split { id, head, tail, .. } = self {
            out.push(*id);
            head.visit_splits(out);
            tail.visit_splits(out);
        }
    }

    fn contains_pane(&self, target: &PaneId) -> bool {
        match self {
            Self::Leaf { pane_id } => pane_id == target,
            Self::Split { head, tail, .. } => {
                head.contains_pane(target) || tail.contains_pane(target)
            }
        }
    }

    fn find_leaf_mut(&mut self, target: &PaneId) -> Option<&mut Self> {
        match self {
            Self::Leaf { pane_id } if pane_id == target => Some(self),
            Self::Split { head, tail, .. } => head
                .find_leaf_mut(target)
                .or_else(|| tail.find_leaf_mut(target)),
            Self::Leaf { .. } => None,
        }
    }

    pub fn min_size(
        &self,
        pane_min: &impl Fn(&PaneId) -> LogicalSize,
        sash_px: f32,
    ) -> LogicalSize {
        match self {
            Self::Leaf { pane_id } => pane_min(pane_id),
            Self::Split {
                orientation,
                head,
                tail,
                ..
            } => {
                let a = head.min_size(pane_min, sash_px);
                let b = tail.min_size(pane_min, sash_px);
                match orientation {
                    SplitOrientation::Horizontal => LogicalSize::new(
                        px(a.width.value() + sash_px + b.width.value()),
                        px(a.height.value().max(b.height.value())),
                    ),
                    SplitOrientation::Vertical => LogicalSize::new(
                        px(a.width.value().max(b.width.value())),
                        px(a.height.value() + sash_px + b.height.value()),
                    ),
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitTree {
    root: SplitNode,
}

impl SplitTree {
    pub fn single(pane_id: PaneId) -> Self {
        Self {
            root: SplitNode::Leaf { pane_id },
        }
    }

    pub fn from_layout(layout: &WorkspaceLayout) -> (Self, Vec<PaneSpec>) {
        let mut panes = Vec::new();
        let root = node_from_layout(layout, &mut panes);
        (Self { root }, panes)
    }

    pub fn to_layout(&self, lookup: &impl Fn(&PaneId) -> PaneSpec) -> WorkspaceLayout {
        node_to_layout(&self.root, lookup)
    }

    pub fn to_layout_filtered(
        &self,
        is_live: &impl Fn(&PaneId) -> bool,
        lookup: &impl Fn(&PaneId) -> PaneSpec,
    ) -> Option<WorkspaceLayout> {
        node_to_layout_filtered(&self.root, is_live, lookup)
    }

    pub const fn root(&self) -> &SplitNode {
        &self.root
    }

    pub fn is_split(&self) -> bool {
        matches!(self.root, SplitNode::Split { .. })
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.visit_panes(&mut out);
        out
    }

    pub fn pane_ids_filtered(&self, is_live: &impl Fn(&PaneId) -> bool) -> Vec<PaneId> {
        let mut out = Vec::new();
        visit_panes_filtered(&self.root, is_live, &mut out);
        out
    }

    pub fn pane_count(&self) -> usize {
        self.pane_ids().len()
    }

    pub fn split_ids(&self) -> Vec<SplitId> {
        let mut out = Vec::new();
        self.root.visit_splits(&mut out);
        out
    }

    pub fn contains_pane(&self, pane_id: &PaneId) -> bool {
        self.root.contains_pane(pane_id)
    }

    pub fn split_pane(
        &mut self,
        target: &PaneId,
        orientation: SplitOrientation,
        placement: SplitPlacement,
        new_pane: PaneId,
    ) -> Option<SplitId> {
        if self.contains_pane(&new_pane) {
            return None;
        }
        let leaf = self.root.find_leaf_mut(target)?;
        let split_id = SplitId::next();
        let existing = std::mem::replace(
            leaf,
            SplitNode::Leaf {
                pane_id: PaneId::new_static("__placeholder"),
            },
        );
        let added = SplitNode::Leaf { pane_id: new_pane };
        let (head, tail) = match placement {
            SplitPlacement::Before => (Box::new(added), Box::new(existing)),
            SplitPlacement::After => (Box::new(existing), Box::new(added)),
        };
        *leaf = SplitNode::Split {
            id: split_id,
            orientation,
            ratio: SplitRatio::HALF,
            head,
            tail,
        };
        Some(split_id)
    }

    pub fn remove_pane(&mut self, target: &PaneId) -> bool {
        if !self.is_split() {
            return false;
        }
        remove_node(&mut self.root, target)
    }

    pub fn swap_panes(&mut self, a: &PaneId, b: &PaneId) -> bool {
        if a == b || !self.contains_pane(a) || !self.contains_pane(b) {
            return false;
        }
        fn swap_walk(node: &mut SplitNode, a: &PaneId, b: &PaneId) {
            match node {
                SplitNode::Leaf { pane_id } => {
                    if pane_id == a {
                        *pane_id = b.clone();
                    } else if pane_id == b {
                        *pane_id = a.clone();
                    }
                }
                SplitNode::Split { head, tail, .. } => {
                    swap_walk(head, a, b);
                    swap_walk(tail, a, b);
                }
            }
        }
        swap_walk(&mut self.root, a, b);
        true
    }

    pub fn dock_pane(&mut self, source: &PaneId, target: &PaneId, zone: DockZone) -> bool {
        self.dock_pane_returning_split(source, target, zone)
            .is_some()
    }

    pub fn dock_pane_returning_split(
        &mut self,
        source: &PaneId,
        target: &PaneId,
        zone: DockZone,
    ) -> Option<Option<SplitId>> {
        if source == target || !self.contains_pane(source) || !self.contains_pane(target) {
            return None;
        }
        let Some((orientation, placement)) = zone.to_split() else {
            return self.swap_panes(source, target).then_some(None);
        };
        if !self.remove_pane(source) {
            return None;
        }
        self.split_pane(target, orientation, placement, source.clone())
            .map(Some)
    }

    pub fn parent_split_of(&self, target: &PaneId) -> Option<ParentSplitInfo> {
        fn walk(node: &SplitNode, target: &PaneId) -> Option<ParentSplitInfo> {
            let SplitNode::Split {
                id,
                orientation,
                ratio,
                head,
                tail,
            } = node
            else {
                return None;
            };
            if matches!(head.as_ref(), SplitNode::Leaf { pane_id } if pane_id == target) {
                let sibling_leaf = match tail.as_ref() {
                    SplitNode::Leaf { pane_id } => Some(pane_id.clone()),
                    SplitNode::Split { .. } => None,
                };
                return Some(ParentSplitInfo {
                    split_id: *id,
                    side: SplitSide::Head,
                    orientation: *orientation,
                    ratio: *ratio,
                    sibling_leaf,
                });
            }
            if matches!(tail.as_ref(), SplitNode::Leaf { pane_id } if pane_id == target) {
                let sibling_leaf = match head.as_ref() {
                    SplitNode::Leaf { pane_id } => Some(pane_id.clone()),
                    SplitNode::Split { .. } => None,
                };
                return Some(ParentSplitInfo {
                    split_id: *id,
                    side: SplitSide::Tail,
                    orientation: *orientation,
                    ratio: *ratio,
                    sibling_leaf,
                });
            }
            walk(head, target).or_else(|| walk(tail, target))
        }
        walk(&self.root, target)
    }

    pub fn compute_pane_rects(
        &self,
        root_rect: LogicalRect,
        sash_px: f32,
    ) -> AHashMap<PaneId, LogicalRect> {
        fn walk(
            node: &SplitNode,
            rect: LogicalRect,
            sash_px: f32,
            out: &mut AHashMap<PaneId, LogicalRect>,
        ) {
            match node {
                SplitNode::Leaf { pane_id } => {
                    out.insert(pane_id.clone(), rect);
                }
                SplitNode::Split {
                    orientation,
                    ratio,
                    head,
                    tail,
                    ..
                } => {
                    let x = rect.origin.x.value();
                    let y = rect.origin.y.value();
                    let w = rect.size.width.value().max(0.0);
                    let h = rect.size.height.value().max(0.0);
                    let r = ratio.get();
                    let (head_rect, tail_rect) = match orientation {
                        SplitOrientation::Horizontal => {
                            let avail = (w - sash_px).max(0.0);
                            let hw = avail * r;
                            let tw = (avail - hw).max(0.0);
                            (
                                LogicalRect::new(px(x), px(y), px(hw), px(h)),
                                LogicalRect::new(px(x + hw + sash_px), px(y), px(tw), px(h)),
                            )
                        }
                        SplitOrientation::Vertical => {
                            let avail = (h - sash_px).max(0.0);
                            let hh = avail * r;
                            let th = (avail - hh).max(0.0);
                            (
                                LogicalRect::new(px(x), px(y), px(w), px(hh)),
                                LogicalRect::new(px(x), px(y + hh + sash_px), px(w), px(th)),
                            )
                        }
                    };
                    walk(head, head_rect, sash_px, out);
                    walk(tail, tail_rect, sash_px, out);
                }
            }
        }
        let mut out = AHashMap::new();
        walk(&self.root, root_rect, sash_px, &mut out);
        out
    }

    pub fn set_ratio(&mut self, split_id: SplitId, ratio: SplitRatio) -> bool {
        fn set_walk(node: &mut SplitNode, split_id: SplitId, ratio: SplitRatio) -> bool {
            match node {
                SplitNode::Split {
                    id, ratio: current, ..
                } if *id == split_id => {
                    *current = ratio;
                    true
                }
                SplitNode::Split { head, tail, .. } => {
                    set_walk(head, split_id, ratio) || set_walk(tail, split_id, ratio)
                }
                SplitNode::Leaf { .. } => false,
            }
        }
        set_walk(&mut self.root, split_id, ratio)
    }

    pub fn ratio(&self, split_id: SplitId) -> Option<SplitRatio> {
        fn get_walk(node: &SplitNode, split_id: SplitId) -> Option<SplitRatio> {
            match node {
                SplitNode::Split { id, ratio, .. } if *id == split_id => Some(*ratio),
                SplitNode::Split { head, tail, .. } => {
                    get_walk(head, split_id).or_else(|| get_walk(tail, split_id))
                }
                SplitNode::Leaf { .. } => None,
            }
        }
        get_walk(&self.root, split_id)
    }

    pub fn orientation(&self, split_id: SplitId) -> Option<SplitOrientation> {
        fn get_walk(node: &SplitNode, split_id: SplitId) -> Option<SplitOrientation> {
            match node {
                SplitNode::Split {
                    id, orientation, ..
                } if *id == split_id => Some(*orientation),
                SplitNode::Split { head, tail, .. } => {
                    get_walk(head, split_id).or_else(|| get_walk(tail, split_id))
                }
                SplitNode::Leaf { .. } => None,
            }
        }
        get_walk(&self.root, split_id)
    }

    pub fn split_children_min_sizes(
        &self,
        split_id: SplitId,
        pane_min: &impl Fn(&PaneId) -> LogicalSize,
        sash_px: f32,
    ) -> Option<(SplitOrientation, LogicalSize, LogicalSize)> {
        fn find(
            node: &SplitNode,
            split_id: SplitId,
            pane_min: &impl Fn(&PaneId) -> LogicalSize,
            sash_px: f32,
        ) -> Option<(SplitOrientation, LogicalSize, LogicalSize)> {
            match node {
                SplitNode::Split {
                    id,
                    orientation,
                    head,
                    tail,
                    ..
                } if *id == split_id => Some((
                    *orientation,
                    head.min_size(pane_min, sash_px),
                    tail.min_size(pane_min, sash_px),
                )),
                SplitNode::Split { head, tail, .. } => find(head, split_id, pane_min, sash_px)
                    .or_else(|| find(tail, split_id, pane_min, sash_px)),
                SplitNode::Leaf { .. } => None,
            }
        }
        find(&self.root, split_id, pane_min, sash_px)
    }

    pub fn split_info(&self, split_id: SplitId) -> Option<(SplitOrientation, SplitRatio)> {
        fn find(node: &SplitNode, split_id: SplitId) -> Option<(SplitOrientation, SplitRatio)> {
            match node {
                SplitNode::Split {
                    id,
                    orientation,
                    ratio,
                    ..
                } if *id == split_id => Some((*orientation, *ratio)),
                SplitNode::Split { head, tail, .. } => {
                    find(head, split_id).or_else(|| find(tail, split_id))
                }
                SplitNode::Leaf { .. } => None,
            }
        }
        find(&self.root, split_id)
    }

    pub fn collapse_split_side(
        &mut self,
        split_id: SplitId,
        collapsed_side: SplitSide,
    ) -> Option<Vec<PaneId>> {
        collapse_split_walk(&mut self.root, split_id, collapsed_side)
    }

    pub fn prune_leaves(&mut self, should_remove: &impl Fn(&PaneId) -> bool) -> bool {
        fn has_survivor(node: &SplitNode, should_remove: &impl Fn(&PaneId) -> bool) -> bool {
            match node {
                SplitNode::Leaf { pane_id } => !should_remove(pane_id),
                SplitNode::Split { head, tail, .. } => {
                    has_survivor(head, should_remove) || has_survivor(tail, should_remove)
                }
            }
        }
        if !has_survivor(&self.root, should_remove) {
            return false;
        }
        let placeholder = SplitNode::Leaf {
            pane_id: PaneId::new_static("__placeholder"),
        };
        let old = std::mem::replace(&mut self.root, placeholder);
        let (pruned, changed) = prune_walk(old, should_remove);
        if let Some(next_root) = pruned {
            self.root = next_root;
            changed
        } else {
            false
        }
    }

    pub fn collect_split_ids_in_side(&self, split_id: SplitId, side: SplitSide) -> Vec<SplitId> {
        fn find(node: &SplitNode, split_id: SplitId, side: SplitSide) -> Option<&SplitNode> {
            match node {
                SplitNode::Split { id, head, tail, .. } if *id == split_id => Some(match side {
                    SplitSide::Head => head.as_ref(),
                    SplitSide::Tail => tail.as_ref(),
                }),
                SplitNode::Split { head, tail, .. } => {
                    find(head, split_id, side).or_else(|| find(tail, split_id, side))
                }
                SplitNode::Leaf { .. } => None,
            }
        }
        let mut out = Vec::new();
        if let Some(sub) = find(&self.root, split_id, side) {
            sub.visit_splits(&mut out);
        }
        out
    }

    pub fn ancestor_splits_of_pane(&self, target: &PaneId) -> Vec<SplitId> {
        fn walk(node: &SplitNode, target: &PaneId, out: &mut Vec<SplitId>) -> bool {
            match node {
                SplitNode::Leaf { pane_id } => pane_id == target,
                SplitNode::Split { id, head, tail, .. } => {
                    if walk(head, target, out) || walk(tail, target, out) {
                        out.push(*id);
                        true
                    } else {
                        false
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, target, &mut out);
        out
    }

    pub fn ancestor_splits_of_split(&self, split_id: SplitId) -> Vec<SplitId> {
        fn walk(node: &SplitNode, target: SplitId, out: &mut Vec<SplitId>) -> bool {
            match node {
                SplitNode::Leaf { .. } => false,
                SplitNode::Split { id, .. } if *id == target => true,
                SplitNode::Split { id, head, tail, .. } => {
                    if walk(head, target, out) || walk(tail, target, out) {
                        out.push(*id);
                        true
                    } else {
                        false
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, split_id, &mut out);
        out
    }
}

fn visit_panes_filtered(
    node: &SplitNode,
    is_live: &impl Fn(&PaneId) -> bool,
    out: &mut Vec<PaneId>,
) {
    match node {
        SplitNode::Leaf { pane_id } => {
            if is_live(pane_id) {
                out.push(pane_id.clone());
            }
        }
        SplitNode::Split { head, tail, .. } => {
            visit_panes_filtered(head, is_live, out);
            visit_panes_filtered(tail, is_live, out);
        }
    }
}

fn node_to_layout_filtered(
    node: &SplitNode,
    is_live: &impl Fn(&PaneId) -> bool,
    lookup: &impl Fn(&PaneId) -> PaneSpec,
) -> Option<WorkspaceLayout> {
    match node {
        SplitNode::Leaf { pane_id } => is_live(pane_id).then(|| WorkspaceLayout::Pane {
            pane: lookup(pane_id),
        }),
        SplitNode::Split {
            orientation,
            ratio,
            head,
            tail,
            ..
        } => {
            let h = node_to_layout_filtered(head, is_live, lookup);
            let t = node_to_layout_filtered(tail, is_live, lookup);
            match (h, t) {
                (Some(h), Some(t)) => Some(WorkspaceLayout::Split {
                    orientation: *orientation,
                    ratio: *ratio,
                    head: Box::new(h),
                    tail: Box::new(t),
                }),
                (Some(h), None) => Some(h),
                (None, Some(t)) => Some(t),
                (None, None) => None,
            }
        }
    }
}

fn collapse_split_walk(
    node: &mut SplitNode,
    split_id: SplitId,
    collapsed_side: SplitSide,
) -> Option<Vec<PaneId>> {
    let SplitNode::Split { id, head, tail, .. } = node else {
        return None;
    };
    if *id == split_id {
        let mut removed = Vec::new();
        let placeholder = SplitNode::Leaf {
            pane_id: PaneId::new_static("__placeholder"),
        };
        let surviving = match collapsed_side {
            SplitSide::Head => {
                head.visit_panes(&mut removed);
                std::mem::replace(tail.as_mut(), placeholder)
            }
            SplitSide::Tail => {
                tail.visit_panes(&mut removed);
                std::mem::replace(head.as_mut(), placeholder)
            }
        };
        *node = surviving;
        return Some(removed);
    }
    collapse_split_walk(head, split_id, collapsed_side)
        .or_else(|| collapse_split_walk(tail, split_id, collapsed_side))
}

fn prune_walk(
    node: SplitNode,
    should_remove: &impl Fn(&PaneId) -> bool,
) -> (Option<SplitNode>, bool) {
    match node {
        SplitNode::Leaf { pane_id } => {
            if should_remove(&pane_id) {
                (None, true)
            } else {
                (Some(SplitNode::Leaf { pane_id }), false)
            }
        }
        SplitNode::Split {
            id,
            orientation,
            ratio,
            head,
            tail,
        } => {
            let (h, hc) = prune_walk(*head, should_remove);
            let (t, tc) = prune_walk(*tail, should_remove);
            match (h, t) {
                (Some(h), Some(t)) => (
                    Some(SplitNode::Split {
                        id,
                        orientation,
                        ratio,
                        head: Box::new(h),
                        tail: Box::new(t),
                    }),
                    hc || tc,
                ),
                (Some(h), None) => (Some(h), true),
                (None, Some(t)) => (Some(t), true),
                (None, None) => (None, true),
            }
        }
    }
}

fn node_from_layout(layout: &WorkspaceLayout, panes: &mut Vec<PaneSpec>) -> SplitNode {
    match layout {
        WorkspaceLayout::Pane { pane } => {
            panes.push(pane.clone());
            SplitNode::Leaf {
                pane_id: pane.id.clone(),
            }
        }
        WorkspaceLayout::Split {
            orientation,
            ratio,
            head,
            tail,
        } => {
            let head_node = node_from_layout(head, panes);
            let tail_node = node_from_layout(tail, panes);
            SplitNode::Split {
                id: SplitId::next(),
                orientation: *orientation,
                ratio: *ratio,
                head: Box::new(head_node),
                tail: Box::new(tail_node),
            }
        }
    }
}

fn node_to_layout(node: &SplitNode, lookup: &impl Fn(&PaneId) -> PaneSpec) -> WorkspaceLayout {
    match node {
        SplitNode::Leaf { pane_id } => WorkspaceLayout::Pane {
            pane: lookup(pane_id),
        },
        SplitNode::Split {
            orientation,
            ratio,
            head,
            tail,
            ..
        } => WorkspaceLayout::Split {
            orientation: *orientation,
            ratio: *ratio,
            head: Box::new(node_to_layout(head, lookup)),
            tail: Box::new(node_to_layout(tail, lookup)),
        },
    }
}

fn remove_node(node: &mut SplitNode, target: &PaneId) -> bool {
    let SplitNode::Split { head, tail, .. } = node else {
        return false;
    };
    let head_matches = matches!(head.as_ref(), SplitNode::Leaf { pane_id } if pane_id == target);
    let tail_matches = matches!(tail.as_ref(), SplitNode::Leaf { pane_id } if pane_id == target);
    if head_matches {
        let surviving = std::mem::replace(
            tail.as_mut(),
            SplitNode::Leaf {
                pane_id: PaneId::new_static("__placeholder"),
            },
        );
        *node = surviving;
        return true;
    }
    if tail_matches {
        let surviving = std::mem::replace(
            head.as_mut(),
            SplitNode::Leaf {
                pane_id: PaneId::new_static("__placeholder"),
            },
        );
        *node = surviving;
        return true;
    }
    remove_node(head, target) || remove_node(tail, target)
}
