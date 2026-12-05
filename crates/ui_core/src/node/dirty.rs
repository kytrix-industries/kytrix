use bitflags::bitflags;
use taffy::style::{Dimension, Display, ExpandedDimension, Position};

use crate::node::{id::NodeId, tree::Node};

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct DirtyFlags: u16 {
        const BIND = 0b0000_0000_0000_0001;
        const LAYOUT = 0b0000_0000_0000_0010;
        const PAINT = 0b0000_0000_0000_0100;
        const TEXT = 0b0000_0000_0000_1000;
        const TEXT_LAYOUT = 0b0000_0000_0001_0000;
        const A11Y = 0b0000_0000_0010_0000;
        const STYLE = 0b0000_0000_0100_0000;
        const STRUCTURE = 0b0000_0000_1000_0000;
        const CHILD_ORDER = 0b0000_0001_0000_0000;
        const EFFECT_FX = 0b0000_0010_0000_0000;
        const SCROLL_FX = 0b0000_0100_0000_0000;
        const TRANSFORM_FX = 0b0000_1000_0000_0000;
        const CANVAS = 0b0001_0000_0000_0000;
        const RASTER_PENDING = 0b0010_0000_0000_0000;
        const REUSABLE = 0b0100_0000_0000_0000;
        const SETTLE = 0b1000_0000_0000_0000;
    }
}

#[derive(Debug)]
pub(crate) struct DirtySet {
    entries: Vec<NodeId>,
    live: Vec<u32>,
    position: Vec<u32>,
    epoch: u32,
    live_count: usize,
}

impl Default for DirtySet {
    fn default() -> Self {
        Self::new()
    }
}

impl DirtySet {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            live: Vec::new(),
            position: Vec::new(),
            epoch: 1,
            live_count: 0,
        }
    }

    fn ensure_index(&mut self, index: usize) {
        if self.live.len() <= index {
            self.live.resize(index + 1, 0);
            self.position.resize(index + 1, u32::MAX);
        }
    }

    fn latest(&self, index: usize) -> Option<NodeId> {
        let position = self.position.get(index).copied()?;
        self.entries.get(position as usize).copied()
    }

    fn is_live_at(&self, position: usize, node: NodeId) -> bool {
        let index = node.index() as usize;
        self.live.get(index).copied() == Some(self.epoch)
            && self.position.get(index).copied() == Some(position as u32)
    }

    fn advance_epoch(&mut self) {
        if self.epoch == u32::MAX {
            self.live.fill(0);
            self.epoch = 1;
        } else {
            self.epoch += 1;
        }
    }

    fn compact(&mut self) {
        let mut kept = 0usize;
        for position in 0..self.entries.len() {
            let node = self.entries[position];
            let index = node.index() as usize;
            if self.live.get(index).copied() == Some(self.epoch)
                && self.position.get(index).copied() == Some(position as u32)
            {
                self.entries[kept] = node;
                self.position[index] = kept as u32;
                kept += 1;
            }
        }
        self.entries.truncate(kept);
    }

    pub(crate) fn insert(&mut self, node: NodeId) -> bool {
        let index = node.index() as usize;
        self.ensure_index(index);
        if self.live[index] == self.epoch && self.latest(index) == Some(node) {
            return false;
        }
        self.live[index] = self.epoch;
        self.position[index] = self.entries.len() as u32;
        self.entries.push(node);
        self.live_count += 1;
        true
    }

    pub(crate) fn remove(&mut self, node: NodeId) -> bool {
        let index = node.index() as usize;
        if self.live.get(index).copied() != Some(self.epoch) || self.latest(index) != Some(node) {
            return false;
        }
        self.live[index] = 0;
        self.live_count -= 1;
        true
    }

    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.live_count
    }

    pub(crate) fn snapshot_into(&mut self, out: &mut Vec<NodeId>) {
        out.clear();
        out.extend(
            self.entries
                .iter()
                .enumerate()
                .filter(|(position, node)| self.is_live_at(*position, **node))
                .map(|(_, node)| *node),
        );
        self.shrink_stale();
    }

    pub(crate) fn take_into(&mut self, out: &mut Vec<NodeId>) {
        let entries = std::mem::take(&mut self.entries);
        out.clear();
        out.extend(
            entries
                .iter()
                .enumerate()
                .filter(|(position, node)| self.is_live_at(*position, **node))
                .map(|(_, node)| *node),
        );
        self.entries = entries;
        self.entries.clear();
        self.live_count = 0;
        self.advance_epoch();
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.live_count = 0;
        self.advance_epoch();
    }

    pub(crate) fn shrink_stale(&mut self) {
        if self.entries.len() > self.live_count * 2 {
            self.compact();
        }
    }
}

pub(crate) fn depends_on_children(node: &Node) -> bool {
    if node.kind_tag().is_leaf() || node.layout_override().is_some() {
        return false;
    }
    let size = node.style().inner().size;
    axis_depends_on_children(size.width) || axis_depends_on_children(size.height)
}

fn axis_depends_on_children(dimension: Dimension) -> bool {
    !matches!(
        dimension.expand(),
        ExpandedDimension::Length(_)
            | ExpandedDimension::Percent(_)
            | ExpandedDimension::Stretch
            | ExpandedDimension::Calc(_)
    )
}

pub(crate) fn affects_parent(node: &Node) -> bool {
    !matches!(node.style().inner().display, Display::None)
        && !matches!(
            node.style().inner().position,
            Position::Absolute | Position::Fixed
        )
}

#[cfg(test)]
mod tests {
    use taffy::style::{Dimension, Display, Position};

    use super::{DirtyFlags, DirtySet, affects_parent, depends_on_children};
    use crate::{
        math::{LogicalEdges, LogicalPoint, LogicalRect, px},
        node::{
            builder::NodeBuilder,
            id::NodeId,
            tree::{LayoutBox, NodeTree, PopupTransform},
        },
        paint::{
            canvas::Canvas,
            color::Color,
            style::{Clip, Style, StylePatch},
        },
        text::TextStylePatch,
    };

    fn style_with(width: Dimension, height: Dimension) -> Style {
        let mut style = Style::default();
        style.width(width).height(height);
        style
    }

    fn auto_style() -> Style {
        style_with(Dimension::auto(), Dimension::auto())
    }

    fn chain(tree: &mut NodeTree) -> (NodeId, NodeId, NodeId) {
        let root = tree.root();
        let parent = NodeBuilder::boxed()
            .style(auto_style())
            .build(tree, root)
            .expect("父节点挂载成功");
        let child = NodeBuilder::boxed()
            .style(auto_style())
            .build(tree, parent)
            .expect("子节点挂载成功");
        (root, parent, child)
    }

    fn dirty(tree: &NodeTree, node: NodeId) -> DirtyFlags {
        tree.get(node).expect("节点存在").dirty()
    }

    #[test]
    fn dirty_flag_bit_values() {
        assert_eq!(DirtyFlags::BIND.bits(), 0b0000_0000_0000_0001);
        assert_eq!(DirtyFlags::LAYOUT.bits(), 0b0000_0000_0000_0010);
        assert_eq!(DirtyFlags::PAINT.bits(), 0b0000_0000_0000_0100);
        assert_eq!(DirtyFlags::TEXT.bits(), 0b0000_0000_0000_1000);
        assert_eq!(DirtyFlags::TEXT_LAYOUT.bits(), 0b0000_0000_0001_0000);
        assert_eq!(DirtyFlags::A11Y.bits(), 0b0000_0000_0010_0000);
        assert_eq!(DirtyFlags::STYLE.bits(), 0b0000_0000_0100_0000);
        assert_eq!(DirtyFlags::STRUCTURE.bits(), 0b0000_0000_1000_0000);
        assert_eq!(DirtyFlags::CHILD_ORDER.bits(), 0b0000_0001_0000_0000);
        assert_eq!(DirtyFlags::EFFECT_FX.bits(), 0b0000_0010_0000_0000);
        assert_eq!(DirtyFlags::SCROLL_FX.bits(), 0b0000_0100_0000_0000);
        assert_eq!(DirtyFlags::TRANSFORM_FX.bits(), 0b0000_1000_0000_0000);
        assert_eq!(DirtyFlags::CANVAS.bits(), 0b0001_0000_0000_0000);
        assert_eq!(DirtyFlags::RASTER_PENDING.bits(), 0b0010_0000_0000_0000);
        assert_eq!(DirtyFlags::REUSABLE.bits(), 0b0100_0000_0000_0000);
        assert_eq!(DirtyFlags::SETTLE.bits(), 0b1000_0000_0000_0000);
        assert_eq!(DirtyFlags::all().bits(), u16::MAX);
        assert_eq!(size_of::<DirtyFlags>(), 2, "u16 位表恰为 2 B");
    }

    #[test]
    fn dirty_set_dedupes_and_keeps_insertion_order() {
        let mut set = DirtySet::new();
        let a = NodeId::for_test(3, 1);
        let b = NodeId::for_test(1, 1);
        let c = NodeId::for_test(2, 1);

        assert!(set.insert(a));
        assert!(!set.insert(a), "重复插入必须返回 false");
        assert!(set.insert(b));
        assert!(set.insert(c));
        assert_eq!(set.len(), 3);
        assert!(!set.is_empty());

        assert!(set.remove(b));
        assert!(!set.remove(b));
        assert_eq!(set.len(), 2, "移除后长度立刻收敛（O(1) 门禁）");

        let mut out = Vec::new();
        set.take_into(&mut out);
        assert_eq!(out, vec![a, c], "取出顺序 = 插入序，已移除条目不得出现");
        assert!(set.is_empty(), "take 之后集合为空");
        assert!(set.insert(a));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn dirty_set_reinsert_after_remove_does_not_resurrect_entries() {
        let mut set = DirtySet::new();
        let a = NodeId::for_test(2, 1);
        assert!(set.insert(a));
        assert!(set.remove(a));
        assert!(!set.remove(a), "重复移除必须返回 false");
        assert!(set.insert(a), "移除后必须能重新插入");

        let mut out = Vec::new();
        set.snapshot_into(&mut out);
        assert_eq!(out, vec![a], "移除后重插不得产生重复条目");
        assert_eq!(set.len(), 1);
        set.take_into(&mut out);
        assert_eq!(out, vec![a], "take 同样只能取出一次");

        let old = NodeId::for_test(4, 1);
        let reused = NodeId::for_test(4, 2);
        assert!(set.insert(old));
        assert!(set.remove(old));
        assert!(set.insert(reused), "槽位复用后新一代必须能插入");
        set.snapshot_into(&mut out);
        assert_eq!(out, vec![reused], "旧代际条目不得复活");
        assert!(!set.remove(old), "旧代际的 remove 必须无效");
        assert!(set.remove(reused));
        assert!(set.is_empty());
    }

    #[test]
    fn dirty_set_compacts_stale_entries() {
        let mut set = DirtySet::new();
        for index in 0..16u32 {
            set.insert(NodeId::for_test(index, 1));
        }
        for index in 0..15u32 {
            set.remove(NodeId::for_test(index, 1));
        }
        set.shrink_stale();
        assert_eq!(set.len(), 1);
        let mut out = Vec::new();
        set.take_into(&mut out);
        assert_eq!(out, vec![NodeId::for_test(15, 1)]);
    }

    #[test]
    fn repeated_snapshots_without_removals_keep_the_entry_list_bounded() {
        let mut set = DirtySet::new();
        let node = NodeId::for_test(5, 1);
        let mut out = Vec::new();
        for frame in 0..4096 {
            assert!(set.insert(node));
            set.snapshot_into(&mut out);
            assert_eq!(out, vec![node], "第 {frame} 帧的快照必须只含活动条目");
            assert!(set.remove(node));
        }
        assert!(
            set.entries.len() <= 4,
            "无移除时 entries 不得随帧数增长（实测 {}）",
            set.entries.len()
        );
    }

    #[test]
    fn new_node_is_layout_paint_a11y() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .build(&mut tree, root)
            .expect("挂载成功");

        let flags = dirty(&tree, node);
        assert!(flags.contains(DirtyFlags::LAYOUT));
        assert!(flags.contains(DirtyFlags::PAINT));
        assert!(flags.contains(DirtyFlags::A11Y));
        assert!(!flags.contains(DirtyFlags::REUSABLE));
        assert!(!flags.contains(DirtyFlags::BIND));
    }

    #[test]
    fn mark_paint_does_not_bubble() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_paint(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
        assert!(!dirty(&tree, parent).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, root).contains(DirtyFlags::LAYOUT));
    }

    #[test]
    fn mark_paint_clears_reusable() {
        let mut tree = NodeTree::new();
        let (_, _, child) = chain(&mut tree);
        tree.set_dirty_for_test(child, DirtyFlags::REUSABLE);

        assert!(tree.mark_paint(child));

        assert!(!dirty(&tree, child).contains(DirtyFlags::REUSABLE));
        assert!(dirty(&tree, child).contains(DirtyFlags::PAINT));
    }

    #[test]
    fn mark_layout_bubbles_to_root() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::LAYOUT));
        assert!(dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
        assert!(
            dirty(&tree, root).contains(DirtyFlags::LAYOUT),
            "auto 链必须冒泡到根"
        );
    }

    #[test]
    fn bubble_stops_at_fixed_size() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.set_style_for_test(
            parent,
            style_with(Dimension::length(10.0), Dimension::length(10.0)),
        );
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(
            dirty(&tree, parent).contains(DirtyFlags::LAYOUT),
            "父自己要重排"
        );
        assert!(
            !dirty(&tree, root).contains(DirtyFlags::LAYOUT),
            "固定宽高的父 → 祖先不需要重排"
        );
    }

    #[test]
    fn bubble_stops_at_stretch() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.set_style_for_test(
            parent,
            style_with(Dimension::stretch(), Dimension::stretch()),
        );
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
        assert!(!dirty(&tree, root).contains(DirtyFlags::LAYOUT));
    }

    #[test]
    fn bubble_skips_absolute_child() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.set_style_for_test(
            child,
            style_with(Dimension::length(4.0), Dimension::length(4.0)),
        );
        tree.edit_style_for_test(child, |style| {
            style.position(Position::Absolute);
        });
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::LAYOUT));
        assert!(
            !dirty(&tree, parent).contains(DirtyFlags::LAYOUT),
            "出流子节点不影响父布局"
        );
        assert!(!dirty(&tree, root).contains(DirtyFlags::LAYOUT));
    }

    #[test]
    fn bubble_skips_hidden_child() {
        let mut tree = NodeTree::new();
        let (_root, parent, child) = chain(&mut tree);
        tree.edit_style_for_test(child, |style| {
            style.display(taffy::style::Display::None);
        });
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::LAYOUT));
        assert!(!dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
    }

    #[test]
    fn leaf_kinds_do_not_depend_on_children() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(10.0),
            px(10.0),
        )))
        .build(&mut tree, root)
        .expect("挂载成功");
        let geometry = NodeBuilder::geometry(crate::paint::geometry::GeometryId::for_test(1, 1))
            .build(&mut tree, root)
            .expect("挂载成功");

        let auto = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, root)
            .expect("挂载成功");
        let fixed = NodeBuilder::boxed()
            .style(style_with(Dimension::length(8.0), Dimension::percent(0.5)))
            .build(&mut tree, root)
            .expect("挂载成功");
        let mixed = NodeBuilder::boxed()
            .style(style_with(Dimension::auto(), Dimension::length(8.0)))
            .build(&mut tree, root)
            .expect("挂载成功");

        assert!(
            !depends_on_children(tree.get(canvas).expect("存在")),
            "Canvas 是叶子"
        );
        assert!(
            !depends_on_children(tree.get(geometry).expect("存在")),
            "Geometry 是叶子"
        );
        assert!(tree.get(canvas).expect("存在").kind_tag().is_leaf());
        assert!(
            !tree.get(root).expect("存在").kind_tag().is_leaf(),
            "root 是容器"
        );
        assert!(
            depends_on_children(tree.get(auto).expect("存在")),
            "auto/auto 必须视为依赖子内容"
        );
        assert!(
            !depends_on_children(tree.get(fixed).expect("存在")),
            "length/percent 与子内容无关"
        );
        assert!(
            depends_on_children(tree.get(mixed).expect("存在")),
            "任一轴依赖即依赖（保守）"
        );
    }

    #[test]
    fn repeated_mark_layout_is_idempotent() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.clear_all_dirty_for_test();

        tree.set_layout_for_test(
            child,
            LayoutBox {
                border: crate::math::LogicalEdges::ZERO,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            },
        );
        assert!(tree.mark_layout(child));
        assert!(dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
        let damage_before = tree.get(root).expect("存在").damage();
        assert_eq!(
            tree.get(child).expect("存在").damage(),
            LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            "damage 必须是 prev ∪ layout"
        );

        assert!(tree.mark_layout(child), "重复标记仍返回 true（幂等成功）");

        assert!(dirty(&tree, root).contains(DirtyFlags::LAYOUT));
        assert_eq!(
            tree.get(root).expect("存在").damage(),
            damage_before,
            "重复标记不得放大祖先的 damage"
        );
    }

    #[test]
    fn layout_escalation_marks_fixed_size_node_ancestors() {
        let mut tree = NodeTree::new();
        let (root, parent, child) = chain(&mut tree);
        tree.edit_style_for_test(child, |style| {
            style.size_length(px(20.0), px(20.0));
        });
        assert!(!depends_on_children(tree.get(child).expect("存在")));
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_layout(child));

        assert!(
            dirty(&tree, parent).contains(DirtyFlags::LAYOUT),
            "父必须被标"
        );
        assert!(
            dirty(&tree, root).contains(DirtyFlags::LAYOUT),
            "父是 auto 链 → 祖父也必须被标"
        );
        assert!(
            depends_on_children(tree.get(parent).expect("存在")),
            "父是 auto/auto ⇒ 冒泡继续（这正是早停条件为真的那一支）"
        );
        assert!(
            !depends_on_children(tree.get(child).expect("存在")),
            "触发方自己是固定尺寸（N7 的场景）"
        );

        assert!(tree.mark_layout(child));
        assert!(dirty(&tree, parent).contains(DirtyFlags::LAYOUT));
        assert!(dirty(&tree, root).contains(DirtyFlags::LAYOUT));
    }

    #[test]
    fn affects_parent_respects_out_of_flow_and_hidden() {
        let mut tree = NodeTree::new();
        let (_, _, child) = chain(&mut tree);

        assert!(
            affects_parent(tree.get(child).expect("存在")),
            "静态流内节点"
        );

        tree.edit_style_for_test(child, |style| {
            style.position(Position::Fixed);
        });
        assert!(!affects_parent(tree.get(child).expect("存在")));

        tree.edit_style_for_test(child, |style| {
            style
                .position(Position::Static)
                .display(taffy::style::Display::None);
        });
        assert!(!affects_parent(tree.get(child).expect("存在")));
    }

    #[test]
    fn mark_a11y_keeps_damage() {
        let mut tree = NodeTree::new();
        let (_root, _parent, child) = chain(&mut tree);
        tree.set_layout_for_test(
            child,
            LayoutBox {
                border: crate::math::LogicalEdges::ZERO,
                bounds: LogicalRect::new(px(2.0), px(3.0), px(10.0), px(10.0)),
            },
        );
        tree.set_dirty_for_test(child, DirtyFlags::REUSABLE);
        let before = tree.get(child).expect("存在").damage();

        assert!(tree.mark_a11y(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::A11Y));
        assert_eq!(
            tree.get(child).expect("存在").damage(),
            before,
            "A11Y 不得累积 damage"
        );
        assert!(
            dirty(&tree, child).contains(DirtyFlags::REUSABLE),
            "A11Y 不得清 REUSABLE（像素没变）"
        );
    }

    #[test]
    fn mark_bind_does_not_touch_paint() {
        let mut tree = NodeTree::new();
        let (_, _, child) = chain(&mut tree);
        tree.set_dirty_for_test(child, DirtyFlags::REUSABLE);

        assert!(tree.mark_bind(child));

        assert!(dirty(&tree, child).contains(DirtyFlags::BIND));
        assert!(
            !dirty(&tree, child).contains(DirtyFlags::PAINT),
            "BIND 不是绘制请求"
        );
        assert!(
            dirty(&tree, child).contains(DirtyFlags::REUSABLE),
            "BIND 不清 REUSABLE"
        );
    }

    fn layout_box(x: f32, y: f32, width: f32, height: f32) -> LayoutBox {
        LayoutBox {
            border: LogicalEdges::ZERO,
            bounds: LogicalRect::new(px(x), px(y), px(width), px(height)),
        }
    }

    fn branch_tree(tree: &mut NodeTree) -> (NodeId, NodeId, Vec<NodeId>) {
        let root = tree.root();
        let container = NodeBuilder::boxed()
            .style(auto_style())
            .build(tree, root)
            .expect("容器挂载成功");
        let children: Vec<NodeId> = (0..3)
            .map(|_| {
                let child = NodeBuilder::boxed()
                    .style(auto_style())
                    .build(tree, container)
                    .expect("子节点挂载成功");
                let _grandchild = NodeBuilder::boxed()
                    .style(auto_style())
                    .build(tree, child)
                    .expect("孙节点挂载成功");
                child
            })
            .collect();
        (root, container, children)
    }

    fn lay_out_branch(tree: &mut NodeTree, container: NodeId, children: &[NodeId]) {
        tree.set_layout_for_test(container, layout_box(0.0, 0.0, 300.0, 200.0));
        for (index, child) in children.iter().enumerate() {
            tree.set_layout_for_test(*child, layout_box(0.0, index as f32 * 40.0, 100.0, 40.0));
            let grandchild = tree.child_at(*child, 0).expect("grandchild");
            tree.set_layout_for_test(grandchild, layout_box(10.0, 10.0, 20.0, 20.0));
        }
        tree.recompute_subtree_bounds();
    }

    fn subtree_ids(tree: &NodeTree, node: NodeId) -> Vec<NodeId> {
        let mut ids = Vec::new();
        tree.for_each_subtree(node, |id| ids.push(id));
        ids
    }

    fn opacity_patch(opacity: f32) -> StylePatch {
        StylePatch {
            opacity: Some(opacity),
            ..StylePatch::default()
        }
    }

    #[test]
    fn container_opacity_change_marks_every_descendant_paint() {
        let mut tree = NodeTree::new();
        let (root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        assert_eq!(ids.len(), 7, "容器 + 3 子 + 3 孙");
        let bounds = tree.subtree_bounds(container);
        assert!(!bounds.is_empty(), "前置：子树 bounds 必须有效");
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(container, opacity_patch(0.5)));

        let painted = tree.take_paint_work();
        assert_eq!(
            painted, ids,
            "改容器 opacity 0→0.5 必须把子树全部（含自身）标 PAINT"
        );
        for id in &ids {
            assert!(dirty(&tree, *id).contains(DirtyFlags::PAINT));
        }
        assert!(
            !dirty(&tree, root).contains(DirtyFlags::PAINT),
            "祖先不得被标 PAINT"
        );
        let damage = tree.get(container).expect("容器存在").damage();
        assert_eq!(
            damage.union(bounds),
            damage,
            "damage 必须覆盖子树 painted bounds（禁止只标自身）"
        );

        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(container, opacity_patch(0.3)));
        assert_eq!(
            tree.take_paint_work(),
            ids,
            "改容器 opacity 0.5→0.3 同样标全子树"
        );

        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(container, opacity_patch(0.3)));
        assert!(
            tree.take_paint_work().is_empty(),
            "opacity 不变不得重标子树"
        );
    }

    #[test]
    fn container_clip_change_marks_every_descendant_paint() {
        let mut tree = NodeTree::new();
        let (root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        tree.clear_all_dirty_for_test();

        let mut style = tree.get(container).expect("容器存在").style().clone();
        style.clip = Clip::Bounds;
        tree.set_style(container, style).expect("节点存在");

        assert_eq!(
            tree.take_paint_work(),
            ids,
            "改容器 clip 必须把子树全部（含自身）标 PAINT（受影响数 = 子树节点数）"
        );
        assert!(!dirty(&tree, root).contains(DirtyFlags::PAINT));
    }

    #[test]
    fn container_visibility_change_invalidates_the_subtree_for_recovery() {
        let mut tree = NodeTree::new();
        let (_root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));
        assert_eq!(
            tree.take_paint_work(),
            vec![container],
            "隐藏只需容器自身 PAINT；子树 chunk 由 hide_subtree 惰性清除"
        );
        assert!(!dirty(&tree, children[0]).contains(DirtyFlags::PAINT));

        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(container, StylePatch::default()));
        assert_eq!(
            tree.take_paint_work(),
            ids,
            "hidden→visible 必须标全子树 PAINT（恢复路径）"
        );

        tree.clear_all_dirty_for_test();
        assert!(tree.set_style_patch(container, StylePatch::default()));
        assert!(tree.take_paint_work().is_empty(), "可见性不变不得重标子树");
    }

    #[test]
    fn container_display_change_invalidates_the_subtree_for_recovery() {
        let mut tree = NodeTree::new();
        let (root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        tree.clear_all_dirty_for_test();

        let mut style = tree.get(container).expect("容器存在").style().clone();
        style.display(Display::None);
        tree.set_style(container, style.clone()).expect("节点存在");
        assert_eq!(
            tree.take_paint_work(),
            vec![container],
            "display:none 只需容器自身 PAINT；子树 chunk 由 hide_subtree 惰性清除"
        );
        assert!(!dirty(&tree, children[0]).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, root).contains(DirtyFlags::PAINT));

        tree.clear_all_dirty_for_test();
        style.display(Display::Flex);
        tree.set_style(container, style).expect("节点存在");
        assert_eq!(
            tree.take_paint_work(),
            ids,
            "display:none→flex 必须标全子树 PAINT（恢复路径）"
        );
    }

    #[test]
    fn changing_a_child_color_does_not_mark_ancestors_or_siblings() {
        let mut tree = NodeTree::new();
        let (root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        tree.clear_all_dirty_for_test();

        assert!(tree.mark_paint(children[1]));
        assert!(tree.set_style_patch(
            children[1],
            StylePatch {
                background: Some(Color::WHITE),
                ..StylePatch::default()
            }
        ));

        assert_eq!(
            tree.take_paint_work(),
            vec![children[1]],
            "只改子节点颜色：祖先与兄弟都不得进脏列表"
        );
        assert!(!dirty(&tree, container).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, children[0]).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, children[2]).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, root).contains(DirtyFlags::PAINT));
    }

    #[test]
    fn popup_offset_change_marks_descendants_and_covers_old_and_new_bounds() {
        let mut tree = NodeTree::new();
        let (_root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        let bounds = tree.subtree_bounds(container);
        tree.clear_all_dirty_for_test();

        tree.set_popup_transform(
            container,
            Some(PopupTransform {
                offset: LogicalPoint::new(px(0.0), px(40.0)),
                opacity: 1.0,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: false,
            }),
        );

        assert_eq!(
            tree.take_paint_work(),
            ids,
            "popup offset 变必须标全子树 PAINT"
        );
        let damage = tree.get(container).expect("容器存在").damage();
        let old_bounds = bounds.translate(LogicalPoint::new(px(0.0), px(-40.0)));
        assert_eq!(
            damage.union(bounds),
            damage,
            "damage 必须覆盖新位置的子树 bounds"
        );
        assert_eq!(
            damage.union(old_bounds),
            damage,
            "damage 必须覆盖旧位置的子树 bounds（旧∪新）"
        );

        tree.clear_all_dirty_for_test();
        tree.set_popup_transform(
            container,
            Some(PopupTransform {
                offset: LogicalPoint::new(px(0.0), px(40.0)),
                opacity: 0.5,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: false,
            }),
        );
        assert_eq!(
            tree.take_paint_work(),
            ids,
            "popup opacity 变（offset 不变）同样标全子树"
        );

        tree.clear_all_dirty_for_test();
        tree.set_popup_transform(
            container,
            Some(PopupTransform {
                offset: LogicalPoint::new(px(0.0), px(40.0)),
                opacity: 0.5,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: true,
            }),
        );
        assert!(
            tree.take_paint_work().is_empty(),
            "只改 blocked（命中面）不得触发重绘"
        );

        tree.clear_all_dirty_for_test();
        tree.set_popup_transform(
            container,
            Some(PopupTransform {
                offset: LogicalPoint::new(px(0.0), px(40.0)),
                opacity: 0.5,
                scale: 1.0,
                pivot: LogicalPoint::ZERO,
                blocked: true,
            }),
        );
        assert!(
            tree.take_paint_work().is_empty(),
            "popup transform 不变必须是 no-op"
        );
    }

    #[test]
    fn scroll_screen_bake_marks_only_canvas_and_geometry() {
        let mut tree = NodeTree::new();
        let (root, container, _children) = branch_tree(&mut tree);
        assert!(
            !tree.has_screen_baked_nodes(),
            "无 baked 节点时 O(1) 门必须为 false"
        );
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(10.0),
            px(10.0),
        )))
        .build(&mut tree, container)
        .expect("Canvas 挂载成功");
        let geometry = NodeBuilder::geometry(crate::paint::geometry::GeometryId::for_test(3, 1))
            .build(&mut tree, container)
            .expect("Geometry 挂载成功");
        let plain = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, container)
            .expect("盒子挂载成功");
        let outside = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(10.0),
            px(10.0),
        )))
        .build(&mut tree, root)
        .expect("子树外 Canvas 挂载成功");
        assert!(tree.has_screen_baked_nodes());
        tree.clear_all_dirty_for_test();

        assert_eq!(
            tree.mark_screen_baked_subtree(container),
            2,
            "screen-bake 失效只标子树内 Canvas/Geometry 叶子"
        );
        assert_eq!(tree.take_paint_work(), vec![canvas, geometry]);
        assert!(!dirty(&tree, plain).contains(DirtyFlags::PAINT));
        assert!(!dirty(&tree, container).contains(DirtyFlags::PAINT));
        assert!(
            !dirty(&tree, outside).contains(DirtyFlags::PAINT),
            "子树外的 baked 节点不得被标"
        );

        tree.clear_all_dirty_for_test();
        tree.remove(outside).expect("卸载子树外 Canvas");
        tree.remove(canvas).expect("卸载 Canvas");
        tree.remove(geometry).expect("卸载 Geometry");
        assert!(
            !tree.has_screen_baked_nodes(),
            "移除全部 baked 节点后 O(1) 门必须回到 false"
        );
    }

    fn insert_many(count: u32) -> std::time::Duration {
        let mut set = DirtySet::new();
        let start = std::time::Instant::now();
        for index in 0..count {
            assert!(set.insert(NodeId::for_test(index, 1)));
        }
        assert_eq!(set.len() as u32, count);
        start.elapsed()
    }

    #[test]
    fn ten_thousand_dirty_inserts_stay_linear() {
        let small = insert_many(5_000);
        let large = insert_many(20_000);
        let linear_budget = small * 12 + std::time::Duration::from_millis(2);
        assert!(
            large < linear_budget,
            "5k/20k 插入必须接近线性（实测 {small:?} → {large:?}）"
        );
    }

    #[test]
    fn dirty_set_grows_dense_marks_and_survives_epoch_wrap() {
        let mut set = DirtySet::new();
        let far = NodeId::for_test(70_000, 1);
        let near = NodeId::for_test(3, 1);
        assert!(set.insert(far));
        assert!(set.insert(near));
        assert!(!set.insert(far));
        assert_eq!(set.len(), 2);

        let mut out = Vec::new();
        set.snapshot_into(&mut out);
        assert_eq!(out, vec![far, near], "快照 = 插入序");
        set.snapshot_into(&mut out);
        assert_eq!(out, vec![far, near], "快照可重复读取");

        set.remove(far);
        set.epoch = u32::MAX;
        assert!(set.insert(far));
        set.clear();
        assert_eq!(set.epoch, 1, "epoch 回绕必须复位");
        assert!(set.is_empty());
        assert!(set.insert(far));
        assert!(set.insert(near));
        let mut out = Vec::new();
        set.take_into(&mut out);
        assert_eq!(out, vec![far, near], "回绕后 take 语义不变");
        assert!(set.is_empty());
    }

    #[test]
    fn randomized_dirty_mutations_leave_the_sets_empty_after_drain() {
        let mut tree = NodeTree::new();
        let (_root, container, children) = branch_tree(&mut tree);
        lay_out_branch(&mut tree, container, &children);
        let ids = subtree_ids(&tree, container);
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        for _ in 0..101 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let node = ids[(seed >> 33) as usize % ids.len()];
            let opacity = match (seed >> 17) % 3 {
                0 => 0.25,
                1 => 0.75,
                _ => 1.0,
            };
            assert!(tree.set_style_patch(node, opacity_patch(opacity)));
            let clip = if seed & 1 == 0 {
                Clip::Bounds
            } else {
                Clip::None
            };
            let mut style = tree.get(node).expect("节点存在").style().clone();
            style.clip = clip;
            tree.set_style(node, style).expect("节点存在");
        }

        let _ = tree.take_dirty_bind();
        let _ = tree.take_settle();
        let _ = tree.take_a11y();
        let _ = tree.take_paint_work();
        let all = tree.dfs_ids();
        for id in &all {
            tree.clear_bind(*id);
            tree.clear_paint(*id);
            tree.clear_a11y(*id);
        }
        let _ = tree.take_settle();
        assert!(tree.take_paint_work().is_empty(), "paint 表必须归零");
        assert!(tree.take_dirty_bind().is_empty(), "bind 表必须归零");
        assert!(tree.take_a11y().is_empty(), "a11y 表必须归零");
        assert!(tree.take_settle().is_empty(), "settle 表必须归零");
        for id in &all {
            let flags = dirty(&tree, *id);
            assert!(!flags.contains(DirtyFlags::PAINT), "paint 位必须归零");
            assert!(!flags.contains(DirtyFlags::BIND), "bind 位必须归零");
            assert!(!flags.contains(DirtyFlags::A11Y), "a11y 位必须归零");
        }
    }

    #[test]
    fn structural_edits_keep_the_render_order_spliced() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let first = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, root)
            .expect("挂载成功");
        let second = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, root)
            .expect("挂载成功");
        let third = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, root)
            .expect("挂载成功");
        for node in [first, second, third] {
            let chunk = tree.chunks.new_chunk();
            tree.set_chunk_head(node, chunk);
        }
        assert!(
            tree.order_matches_tree(),
            "挂载后的绘制序必须与全量前序一致"
        );

        tree.append_child(first, second).expect("重挂成功");
        assert!(tree.order_matches_tree(), "跨父移动后的绘制序必须一致");

        tree.append_child(first, third).expect("重挂成功");
        assert!(tree.order_matches_tree(), "尾插后的绘制序必须一致");

        tree.reorder_children(first, &[third, second])
            .expect("重排成功");
        assert!(tree.order_matches_tree(), "重排后的绘制序必须一致");

        tree.remove(first).expect("卸载成功");
        assert!(tree.order_matches_tree(), "卸载后的绘制序必须一致");
    }

    fn background_patch(color: Color) -> StylePatch {
        StylePatch {
            background: Some(color),
            ..StylePatch::default()
        }
    }

    #[test]
    fn a_color_only_patch_marks_paint_without_layout_or_a11y() {
        let mut tree = NodeTree::new();
        let (_root, _container, children) = branch_tree(&mut tree);
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(children[1], background_patch(Color::WHITE)));

        assert_eq!(
            tree.take_paint_work(),
            vec![children[1]],
            "颜色变化只重建该节点的 chunk"
        );
        assert!(!tree.has_layout_work(), "颜色不影响布局");
        assert!(tree.take_a11y().is_empty(), "颜色不影响语义树");
    }

    #[test]
    fn an_equal_patch_is_not_rewritten_or_marked() {
        let mut tree = NodeTree::new();
        let (_root, _container, children) = branch_tree(&mut tree);
        let target = children[1];
        assert!(tree.set_style_patch(target, background_patch(Color::WHITE)));
        tree.clear_all_dirty_for_test();

        assert!(
            tree.set_style_patch(target, background_patch(Color::WHITE)),
            "等值写入仍视为成功应用"
        );

        assert!(tree.take_paint_work().is_empty(), "等值补丁不得标 PAINT");
        assert!(!tree.has_layout_work(), "等值补丁不得标 LAYOUT");
        assert!(tree.take_a11y().is_empty(), "等值补丁不得标 A11Y");
    }

    #[test]
    fn a_visibility_patch_marks_subtree_paint_and_a11y() {
        let mut tree = NodeTree::new();
        let (_root, container, _children) = branch_tree(&mut tree);
        let ids = subtree_ids(&tree, container);
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            }
        ));

        assert_eq!(
            tree.take_paint_work(),
            vec![container],
            "隐藏只需容器自身重画（子树 chunk 由 paint 惰性清除）"
        );
        assert!(!tree.has_layout_work(), "可见性不影响布局");
        assert_eq!(
            tree.take_a11y(),
            ids,
            "可见性变化必须把整棵子树的语义节点标脏"
        );
    }

    #[test]
    fn an_enabled_patch_marks_a11y_without_paint() {
        let mut tree = NodeTree::new();
        let (_root, container, _children) = branch_tree(&mut tree);
        let ids = subtree_ids(&tree, container);
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(
            container,
            StylePatch {
                enabled: Some(false),
                ..StylePatch::default()
            }
        ));

        assert!(tree.take_paint_work().is_empty(), "enabled 不影响像素");
        assert!(!tree.has_layout_work(), "enabled 不影响布局");
        assert_eq!(
            tree.take_a11y(),
            ids,
            "enabled 变化必须把整棵子树的语义节点标脏"
        );
    }

    #[test]
    fn a_text_metric_patch_marks_text_consumers_after_computed_comparison() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = NodeBuilder::boxed()
            .style(auto_style())
            .build(&mut tree, root)
            .expect("容器挂载成功");
        let text = NodeBuilder::text("abc", TextStylePatch::new(px(14.0)))
            .build(&mut tree, container)
            .expect("文本挂载成功");
        let _ = tree.resolve_styles();
        tree.clear_all_dirty_for_test();

        assert!(tree.set_style_patch(
            container,
            StylePatch {
                text: TextStylePatch::new(px(20.0)),
                ..StylePatch::default()
            }
        ));
        assert!(
            !dirty(&tree, container).contains(DirtyFlags::PAINT),
            "声明继承字号不直接重绘声明节点（等 computed 比较）"
        );

        let stats = tree.resolve_styles();
        assert!(stats.text_marked > 0, "computed 比较必须标文本消费者");
        assert!(tree.text_dirty_len() > 0, "文本消费者必须重新整形");
        assert!(tree.text_layout_dirty_len() > 0, "文本消费者必须重新排版");
        assert!(
            dirty(&tree, text).contains(DirtyFlags::PAINT),
            "字形颜色/度量变化必须重画文本节点"
        );
        assert_eq!(
            tree.take_a11y(),
            vec![text],
            "文本度量变化只标实际消费该样式的文本节点"
        );
        assert!(
            !tree.has_layout_work(),
            "布局等文本重新测量出宽度变化后再标（set_text_shaped 精确比较）"
        );
    }
}
