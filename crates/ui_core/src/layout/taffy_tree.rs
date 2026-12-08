use smallvec::SmallVec;
use smol_str::SmolStr;
use taffy::{
    AvailableSpace, BlockContext, CacheTree, Display, Layout, LayoutBlockContainer,
    LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, NodeId as TaffyNode, Size as TaffySize, Style, TraversePartialTree,
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_oof_layout, compute_root_layout,
};

use crate::{
    error::EngineError,
    layout::{LayoutReport, measure},
    node::{
        id::{NodeId, NodeSlot},
        tree::NodeTree,
    },
};

fn to_taffy(slot: NodeSlot) -> TaffyNode {
    TaffyNode::from(slot)
}

fn to_taffy_ref(slot: &NodeSlot) -> TaffyNode {
    TaffyNode::from(*slot)
}

fn to_slot(node: TaffyNode) -> NodeSlot {
    NodeSlot::from(node)
}

pub(crate) fn run(
    tree: &mut NodeTree,
    available: taffy::Size<Option<f32>>,
) -> Result<LayoutReport, EngineError> {
    tree.begin_layout();
    let root = to_taffy(tree.root_slot());
    let available_space = TaffySize {
        width: available
            .width
            .map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
        height: available
            .height
            .map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
    };

    compute_root_layout(tree, root, available_space);

    if let Some(error) = tree.take_invalid_measure() {
        let node = match &error {
            EngineError::InvalidMeasure { node, .. } => *node,
            _ => tree.root(),
        };
        tree.invalidate_layout(node);
        return Err(error);
    }
    tree.absolutize();

    Ok(tree.take_report())
}

fn dispatch_child_layout(
    tree: &mut NodeTree,
    taffy_node: TaffyNode,
    inputs: LayoutInput,
    block_ctx: Option<&mut BlockContext<'_>>,
) -> LayoutOutput {
    if inputs.run_mode == taffy::RunMode::PerformHiddenLayout {
        return compute_hidden_layout(tree, taffy_node);
    }

    compute_cached_layout(tree, taffy_node, inputs, |tree, taffy_node, inputs| {
        let slot = to_slot(taffy_node);
        if inputs.run_mode == taffy::RunMode::PerformLayout {
            tree.stats_mut().note_laid_out();
        }
        let display = tree.taffy_style(slot).display;
        let has_children = !tree.taffy_children(slot).is_empty();

        let mut output = if matches!(display, Display::None) {
            compute_hidden_layout(tree, taffy_node)
        } else if let Some(overridden) = tree.layout_override_of(slot) {
            LayoutOutput::from_outer_size(TaffySize {
                width: overridden.rect.size.width.value(),
                height: overridden.rect.size.height.value(),
            })
        } else {
            match (display, has_children) {
                (Display::Block, true) => compute_block_layout(tree, taffy_node, inputs, block_ctx),
                (Display::FlowRoot, true) => compute_block_layout(tree, taffy_node, inputs, None),
                (Display::Flex, true) => compute_flexbox_layout(tree, taffy_node, inputs),
                (Display::Grid, true) => compute_grid_layout(tree, taffy_node, inputs),
                (_, true) => compute_hidden_layout(tree, taffy_node),
                (_, false) => measure::compute_leaf(tree, slot, inputs),
            }
        };

        if inputs.run_mode == taffy::RunMode::PerformLayout {
            compute_oof_layout(tree, taffy_node, &mut output);
        }
        output
    })
}

impl TraversePartialTree for NodeTree {
    type ChildIter<'a>
        = std::iter::Map<std::slice::Iter<'a, NodeSlot>, fn(&NodeSlot) -> TaffyNode>
    where
        Self: 'a;

    fn child_ids(&self, parent_node_id: TaffyNode) -> Self::ChildIter<'_> {
        self.taffy_children(to_slot(parent_node_id))
            .iter()
            .map(to_taffy_ref)
    }

    fn child_count(&self, parent_node_id: TaffyNode) -> usize {
        self.child_count_slot(to_slot(parent_node_id))
    }

    fn get_child_id(&self, parent_node_id: TaffyNode, child_index: usize) -> TaffyNode {
        match self
            .taffy_children(to_slot(parent_node_id))
            .get(child_index)
        {
            Some(child) => to_taffy(*child),
            None => {
                debug_assert!(false, "taffy asked for an out-of-range child index");
                to_taffy(self.root_slot())
            }
        }
    }
}

impl LayoutPartialTree for NodeTree {
    type CoreContainerStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;
    type CustomIdent = SmolStr;

    fn get_core_container_style(&self, node_id: TaffyNode) -> Self::CoreContainerStyle<'_> {
        self.taffy_style(to_slot(node_id))
    }

    fn set_unrounded_layout(&mut self, node_id: TaffyNode, layout: &Layout) {
        self.set_local_layout(to_slot(node_id), layout);
    }

    fn compute_child_layout(&mut self, node_id: TaffyNode, inputs: LayoutInput) -> LayoutOutput {
        dispatch_child_layout(self, node_id, inputs, None)
    }
}

impl LayoutContainingBlock for NodeTree {
    type OofItemStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: TaffyNode) -> Self::OofItemStyle<'_> {
        self.taffy_style(to_slot(node_id))
    }

    fn clear_hoisted_children(&mut self, node_id: TaffyNode) {
        let node = self.id_of_slot(to_slot(node_id));
        self.hoisted_clear(node);
    }

    fn add_hoisted_children(&mut self, node_id: TaffyNode, hoisted: &[TaffyNode]) {
        let node = self.id_of_slot(to_slot(node_id));
        let mapped: SmallVec<[NodeId; 2]> = hoisted
            .iter()
            .map(|id| self.id_of_slot(to_slot(*id)))
            .collect();
        self.hoisted_push(node, &mapped);
    }
}

impl CacheTree for NodeTree {
    fn cache_get(&mut self, node_id: TaffyNode, input: &LayoutInput) -> Option<LayoutOutput> {
        let hit = self.taffy_cache(to_slot(node_id)).get(input);
        if hit.is_some() {
            self.stats_mut().note_cache_hit();
        } else {
            self.stats_mut().note_cache_miss();
        }
        hit
    }

    fn cache_store(
        &mut self,
        node_id: TaffyNode,
        input: &LayoutInput,
        layout_output: LayoutOutput,
    ) {
        self.taffy_cache(to_slot(node_id))
            .store(input, layout_output);
    }

    fn cache_clear(&mut self, node_id: TaffyNode) {
        self.taffy_cache(to_slot(node_id)).clear();
    }
}

impl LayoutFlexboxContainer for NodeTree {
    type FlexboxContainerStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: TaffyNode) -> Self::FlexboxContainerStyle<'_> {
        self.taffy_style(to_slot(node_id))
    }

    fn get_flexbox_child_style(&self, child_node_id: TaffyNode) -> Self::FlexboxItemStyle<'_> {
        self.taffy_style(to_slot(child_node_id))
    }
}

impl LayoutGridContainer for NodeTree {
    type GridContainerStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: TaffyNode) -> Self::GridContainerStyle<'_> {
        self.taffy_style(to_slot(node_id))
    }

    fn get_grid_child_style(&self, child_node_id: TaffyNode) -> Self::GridItemStyle<'_> {
        self.taffy_style(to_slot(child_node_id))
    }
}

impl LayoutBlockContainer for NodeTree {
    type BlockContainerStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style<SmolStr>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: TaffyNode) -> Self::BlockContainerStyle<'_> {
        self.taffy_style(to_slot(node_id))
    }

    fn get_block_child_style(&self, child_node_id: TaffyNode) -> Self::BlockItemStyle<'_> {
        self.taffy_style(to_slot(child_node_id))
    }

    fn compute_block_child_layout(
        &mut self,
        node_id: TaffyNode,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        dispatch_child_layout(self, node_id, inputs, block_ctx)
    }
}
#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use taffy::style::{Dimension, Display};

    use crate::{
        layout::{LayoutOverride, LayoutReport},
        math::{DevicePixelRatio, LogicalPx, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        paint::{canvas::Canvas, style::Style, style_builder::StyleBuilder},
    };

    fn assert_px(actual: LogicalPx, expected: f32) {
        assert!(
            (actual.value() - expected).abs() < 1.0e-4,
            "expected {expected}, got {}",
            actual.value()
        );
    }

    fn style_with(width: Dimension, height: Dimension) -> Style {
        let mut style = Style::default();
        style.width(width).height(height);
        style
    }

    fn fixed(width: f32, height: f32) -> Style {
        style_with(Dimension::length(width), Dimension::length(height))
    }

    fn add(tree: &mut NodeTree, parent: NodeId, style: Style) -> NodeId {
        NodeBuilder::boxed()
            .style(style)
            .build(tree, parent)
            .expect("挂载成功")
    }

    fn layout(tree: &mut NodeTree, width: f32, height: f32) -> LayoutReport {
        tree.compute_layout(taffy::geometry::Size {
            width: Some(width),
            height: Some(height),
        })
        .expect("布局成功")
    }

    fn bounds(tree: &NodeTree, node: NodeId) -> LogicalRect {
        tree.get(node).expect("存在").layout().bounds
    }

    #[test]
    fn device_grid_layout_keeps_symmetric_padding_and_gap() {
        for (factor, pad, bar_height, gap) in [
            (1.0f32, 2.0f32, 30.0f32, 2.0f32),
            (1.25, 2.4, 30.4, 2.4),
            (1.5, 2.0, 30.0, 2.0),
            (1.75, 4.0 / 1.75, 53.0 / 1.75, 4.0 / 1.75),
            (2.0, 2.0, 30.0, 2.0),
        ] {
            let mut tree = NodeTree::new();
            let _ = tree.set_layout_scale(DevicePixelRatio::new(factor).expect("scale"));
            let root = tree.root();
            let frame = add(
                &mut tree,
                root,
                StyleBuilder::new()
                    .size(px(1280.0), px(960.0))
                    .padding(px(2.0))
                    .gap(px(2.0))
                    .flex_col()
                    .build(),
            );
            let bar = add(
                &mut tree,
                frame,
                StyleBuilder::new().height(px(30.0)).flex_none().build(),
            );
            let body = add(&mut tree, frame, StyleBuilder::new().flex_1().build());
            let _ = layout(&mut tree, 1280.0, 960.0);

            let frame_bounds = bounds(&tree, frame);
            let bar_bounds = bounds(&tree, bar);
            let body_bounds = bounds(&tree, body);
            assert_px(bar_bounds.origin.x, pad);
            assert_px(bar_bounds.size.width, 1280.0 - 2.0 * pad);
            assert_px(bar_bounds.origin.y, pad);
            assert_px(bar_bounds.size.height, bar_height);
            assert_px(body_bounds.origin.x, pad);
            assert_px(body_bounds.size.width, 1280.0 - 2.0 * pad);
            assert_px(body_bounds.origin.y, pad + bar_height + gap);
            assert_px(
                frame_bounds.origin.x + frame_bounds.size.width
                    - (body_bounds.origin.x + body_bounds.size.width),
                pad,
            );
            assert_px(
                frame_bounds.origin.y + frame_bounds.size.height
                    - (body_bounds.origin.y + body_bounds.size.height),
                pad,
            );
        }
    }

    #[test]
    fn fractional_lengths_round_at_one_x() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = add(
            &mut tree,
            root,
            StyleBuilder::new()
                .size(px(100.5), px(50.5))
                .padding(px(2.5))
                .build(),
        );
        let _ = layout(&mut tree, 200.0, 200.0);
        let node_bounds = bounds(&tree, node);
        assert_px(node_bounds.size.width, 101.0);
        assert_px(node_bounds.size.height, 51.0);
        assert!(node_bounds.size.width.value() > 100.0);
    }

    #[test]
    fn percentages_stay_fractional_after_quantization() {
        let mut tree = NodeTree::new();
        assert!(tree.set_layout_scale(DevicePixelRatio::new(1.25).expect("scale")));
        let root = tree.root();
        let parent = add(
            &mut tree,
            root,
            StyleBuilder::new().size(px(200.0), px(200.0)).build(),
        );
        let child = add(&mut tree, parent, {
            let mut style = Style::default();
            style.size_percent(0.5, 0.5);
            style
        });
        let _ = layout(&mut tree, 200.0, 200.0);
        let child_bounds = bounds(&tree, child);
        assert_px(child_bounds.size.width, 100.0);
        assert_px(child_bounds.size.height, 100.0);
    }

    #[test]
    fn dpi_change_invalidates_layout_cache_and_rebuilds_bounds() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let child = add(&mut tree, root, fixed(10.0, 10.0));
        let _ = layout(&mut tree, 100.0, 100.0);
        assert_px(bounds(&tree, child).size.width, 10.0);
        let next = DevicePixelRatio::new(1.25).expect("scale");
        assert!(tree.set_layout_scale(next));
        assert!(tree.has_layout_work());
        let report = layout(&mut tree, 100.0, 100.0);
        assert!(report.laid_out >= 1, "{report:?}");
        assert_px(bounds(&tree, child).size.width, 10.4);
        assert!(!tree.set_layout_scale(next));
    }

    #[test]
    fn layout_scale_does_not_rewrite_the_app_style() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = add(&mut tree, root, fixed(10.5, 3.25));
        assert!(tree.set_layout_scale(DevicePixelRatio::new(1.25).expect("scale")));
        let _ = layout(&mut tree, 100.0, 100.0);
        assert_eq!(
            tree.get(node).expect("node").style().inner().size.width,
            taffy::style::Dimension::length(10.5),
            "应用可见 Style 不得被量化改写"
        );
        assert_px(bounds(&tree, node).size.width, 10.4);
    }

    #[test]
    fn layout_scale_refreshes_live_slots_behind_a_hole() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let low = add(&mut tree, root, fixed(10.5, 7.5));
        let high = add(&mut tree, root, fixed(10.5, 7.5));
        let _ = layout(&mut tree, 100.0, 100.0);
        assert_eq!(
            bounds(&tree, high).size,
            LogicalSize::new(px(11.0), px(8.0))
        );

        let _ = tree.remove(low).expect("删除低索引节点");
        assert!(tree.set_layout_scale(DevicePixelRatio::new(1.25).expect("scale")));
        let _ = layout(&mut tree, 100.0, 100.0);
        assert_px(bounds(&tree, high).size.width, 10.4);
        assert_px(bounds(&tree, high).size.height, 7.2);
    }

    #[test]
    fn layout_scale_leaves_text_metrics_unquantized() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::text(
            "x",
            crate::text::TextStylePatch::new(px(13.5)).with_line_height(1.75),
        )
        .build(&mut tree, root)
        .expect("text");
        assert!(tree.set_layout_scale(DevicePixelRatio::new(1.25).expect("scale")));
        let text = tree
            .get(node)
            .expect("text node")
            .kind()
            .text()
            .expect("text content");
        assert_eq!(text.style.size, Some(px(13.5)));
        assert_eq!(text.style.line_height, Some(1.75));
    }

    #[test]
    fn taffy_keys_are_node_slots() {
        let mut tree = NodeTree::new();
        tree.bind_window(crate::window::WindowId::for_test(7));
        let root = tree.root();
        let child = add(&mut tree, root, fixed(10.0, 10.0));

        let child_slot = crate::node::id::NodeSlot::from(child);
        assert_eq!(
            u64::from(super::to_taffy(child_slot)),
            u64::from(child.index())
        );
        assert_eq!(super::to_slot(super::to_taffy(child_slot)), child_slot);
        assert_eq!(
            super::to_slot(super::to_taffy(tree.root_slot())),
            tree.root_slot()
        );
        assert_eq!(child.window(), Some(crate::window::WindowId::for_test(7)));
    }

    #[test]
    fn flex_row_places_children_left_to_right() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let a = add(&mut tree, root, fixed(10.0, 10.0));
        let b = add(&mut tree, root, fixed(20.0, 10.0));
        let c = add(&mut tree, root, fixed(30.0, 10.0));

        let report = layout(&mut tree, 200.0, 100.0);

        assert_eq!(
            bounds(&tree, a),
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0))
        );
        assert_eq!(
            bounds(&tree, b),
            LogicalRect::new(px(10.0), px(0.0), px(20.0), px(10.0))
        );
        assert_eq!(
            bounds(&tree, c),
            LogicalRect::new(px(30.0), px(0.0), px(30.0), px(10.0))
        );
        assert!(report.laid_out >= 4, "{report:?}");
    }

    #[test]
    fn flex_column_stacks_children() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let row = add(
            &mut tree,
            root,
            style_with(Dimension::percent(1.0), Dimension::percent(1.0)),
        );
        {
            let mut style = fixed(100.0, 100.0);
            style.flex_direction(taffy::style::FlexDirection::Column);
            let column = add(&mut tree, row, style);
            let first = add(&mut tree, column, fixed(10.0, 10.0));
            let second = add(&mut tree, column, fixed(10.0, 20.0));

            let _ = layout(&mut tree, 100.0, 100.0);

            assert_eq!(bounds(&tree, first).origin.y, px(0.0));
            assert_eq!(bounds(&tree, second).origin.y, px(10.0));
        }
    }

    #[test]
    fn grid_two_columns_place_items() {
        use taffy::prelude::FromLength;

        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut container = taffy::Style::<smol_str::SmolStr>::DEFAULT;
        container.display = Display::Grid;
        container.size = taffy::geometry::Size {
            width: Dimension::length(100.0),
            height: Dimension::length(100.0),
        };
        container.grid_template_columns = vec![
            taffy::style::GridTemplateComponent::Single(
                taffy::style::TrackSizingFunction::from_length(30.0_f32),
            ),
            taffy::style::GridTemplateComponent::Single(
                taffy::style::TrackSizingFunction::from_length(70.0_f32),
            ),
        ];
        let grid = add(&mut tree, root, Style::from_taffy(container));
        let left = add(&mut tree, grid, fixed(5.0, 5.0));
        let right = add(&mut tree, grid, fixed(5.0, 5.0));

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(bounds(&tree, left).origin.x, px(0.0));
        assert_eq!(bounds(&tree, right).origin.x, px(30.0), "第二列起点");
    }

    #[test]
    fn block_stacks_children() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut container = taffy::Style::<smol_str::SmolStr>::DEFAULT;
        container.display = Display::Block;
        container.size = taffy::geometry::Size {
            width: Dimension::length(100.0),
            height: Dimension::length(100.0),
        };
        let block = add(&mut tree, root, Style::from_taffy(container));
        let first = add(&mut tree, block, fixed(10.0, 10.0));
        let second = add(&mut tree, block, fixed(10.0, 20.0));

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(bounds(&tree, first).origin.y, px(0.0));
        assert_eq!(bounds(&tree, second).origin.y, px(10.0));
    }

    #[test]
    fn explicit_fractional_sizes_quantize_at_one_x() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let a = add(&mut tree, root, fixed(10.5, 3.25));

        let _ = layout(&mut tree, 100.0, 100.0);

        assert_eq!(
            bounds(&tree, a),
            LogicalRect::new(px(0.0), px(0.0), px(11.0), px(3.0))
        );
    }

    #[test]
    fn padding_offsets_child_origin() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = add(
            &mut tree,
            root,
            StyleBuilder::new()
                .size(px(100.0), px(100.0))
                .padding(px(4.0))
                .build(),
        );
        let inner = add(&mut tree, outer, fixed(10.0, 10.0));

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, outer),
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0))
        );
        assert_eq!(
            bounds(&tree, inner),
            LogicalRect::new(px(4.0), px(4.0), px(10.0), px(10.0))
        );
    }

    #[test]
    fn border_and_padding_offset_child_origin() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let outer = add(
            &mut tree,
            root,
            StyleBuilder::new()
                .size(px(100.0), px(100.0))
                .padding(px(3.0))
                .border(px(2.0))
                .build(),
        );
        let inner = add(&mut tree, outer, fixed(10.0, 10.0));

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, inner).origin,
            crate::math::LogicalPoint::new(px(5.0), px(5.0))
        );
        assert_eq!(
            tree.get(outer).expect("存在").layout().border,
            crate::math::LogicalEdges::new(px(2.0), px(2.0), px(2.0), px(2.0)),
            "LayoutBox.border 来自 taffy Layout.border"
        );
        assert_eq!(
            tree.get(inner).expect("存在").layout().border,
            crate::math::LogicalEdges::ZERO
        );
    }

    #[test]
    fn min_max_size_clamp_measured_leaf() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut style = Style::default();
        style.max_width(taffy::style::LengthPercentageAuto::length(50.0));
        let node = NodeBuilder::boxed()
            .style(style)
            .measure(Box::new(|_known, _available| {
                LogicalSize::new(px(200.0), px(10.0))
            }))
            .build(&mut tree, root)
            .expect("挂载成功");

        let _ = layout(&mut tree, 100.0, 100.0);

        assert_eq!(
            bounds(&tree, node).size.width,
            px(50.0),
            "max_width 夹住 measure"
        );
    }

    #[test]
    fn percent_size_resolves_against_parent() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let parent = add(&mut tree, root, fixed(100.0, 100.0));
        let child = add(
            &mut tree,
            parent,
            style_with(Dimension::percent(0.5), Dimension::percent(0.5)),
        );

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, child).size,
            LogicalSize::new(px(50.0), px(50.0))
        );
    }

    #[test]
    fn display_none_zeroes_subtree() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut hidden = fixed(50.0, 50.0);
        hidden.display(Display::None);
        let hidden = add(&mut tree, root, hidden);
        let child = add(&mut tree, hidden, fixed(10.0, 10.0));

        let _ = layout(&mut tree, 100.0, 100.0);

        assert!(bounds(&tree, hidden).is_empty(), "display:none 的盒为空");
        assert!(bounds(&tree, child).is_empty(), "隐藏子树的盒也为空");
        assert_eq!(
            bounds(&tree, root).size,
            LogicalSize::new(px(100.0), px(100.0)),
            "根尺寸不受隐藏子树影响"
        );
    }

    #[test]
    fn root_fills_available_space() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let _ = layout(&mut tree, 200.0, 100.0);

        assert_eq!(
            bounds(&tree, root),
            LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0))
        );
    }

    #[test]
    fn layout_override_wins_over_flow_position() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let pane = add(&mut tree, root, fixed(100.0, 100.0));
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(LogicalRect::new(px(8.0), px(16.0), px(40.0), px(20.0)))
        .build(&mut tree, pane)
        .expect("挂载成功");

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, canvas),
            LogicalRect::new(px(8.0), px(16.0), px(40.0), px(20.0)),
            "override 覆盖 taffy 的出流位置，相对父 border box"
        );
    }

    #[test]
    fn absolute_child_relative_to_positioned_ancestor() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let parent = add(
            &mut tree,
            root,
            StyleBuilder::new()
                .relative()
                .size(px(100.0), px(100.0))
                .build(),
        );
        let child = add(
            &mut tree,
            parent,
            StyleBuilder::new()
                .absolute()
                .left(px(12.0))
                .top(px(8.0))
                .size(px(10.0), px(10.0))
                .build(),
        );

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, child),
            LogicalRect::new(px(12.0), px(8.0), px(10.0), px(10.0))
        );
    }

    #[test]
    fn out_of_flow_hoisted_to_ancestor_uses_containing_block() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let container = add(
            &mut tree,
            root,
            StyleBuilder::new()
                .relative()
                .size(px(100.0), px(100.0))
                .padding(px(10.0))
                .build(),
        );
        let static_mid = add(&mut tree, container, fixed(50.0, 50.0));
        let absolute = add(
            &mut tree,
            static_mid,
            StyleBuilder::new()
                .absolute()
                .left(px(5.0))
                .top(px(7.0))
                .size(px(20.0), px(20.0))
                .build(),
        );

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, absolute),
            LogicalRect::new(px(5.0), px(7.0), px(20.0), px(20.0)),
            "hoisted 出流盒的参照系是包含块的 border box，不是树父"
        );
    }

    #[test]
    fn second_run_without_changes_does_no_work() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let _a = add(&mut tree, root, fixed(10.0, 10.0));
        let _b = add(&mut tree, root, fixed(10.0, 10.0));
        let first = layout(&mut tree, 100.0, 100.0);
        assert!(first.laid_out >= 3, "{first:?}");

        let second = layout(&mut tree, 100.0, 100.0);

        assert_eq!(second.laid_out, 0, "没有任何变化 ⇒ 一个节点都不重算");
        assert_eq!(second.moved, 0);
        assert!(second.cache_hits >= 1, "命中根缓存即可短路整轮");
    }

    #[test]
    fn incremental_layout_hits_sibling_caches() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let a = add(&mut tree, root, fixed(10.0, 10.0));
        let b = add(&mut tree, root, fixed(10.0, 10.0));
        let c = add(&mut tree, root, fixed(10.0, 10.0));
        let _ = layout(&mut tree, 100.0, 100.0);

        tree.set_style(b, fixed(40.0, 10.0)).expect("节点存活");
        let report = layout(&mut tree, 100.0, 100.0);

        assert_eq!(
            bounds(&tree, a),
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0))
        );
        assert_eq!(
            bounds(&tree, b),
            LogicalRect::new(px(10.0), px(0.0), px(40.0), px(10.0))
        );
        assert_eq!(
            bounds(&tree, c),
            LogicalRect::new(px(50.0), px(0.0), px(10.0), px(10.0))
        );
        assert!(report.cache_hits > 0, "兄弟子树必须命中缓存：{report:?}");
        assert!(
            report.laid_out < 4,
            "只应重排 root + b（及其祖先链）：{report:?}"
        );
    }

    #[test]
    fn change_below_fixed_size_ancestor_still_relayouts() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let fixed_parent = add(&mut tree, root, fixed(200.0, 200.0));
        let sibling = add(&mut tree, root, fixed(50.0, 50.0));
        let child = add(&mut tree, fixed_parent, fixed(10.0, 10.0));
        let _ = layout(&mut tree, 400.0, 400.0);
        let sibling_before = bounds(&tree, sibling);
        let parent_before = bounds(&tree, fixed_parent);

        tree.set_style(child, fixed(80.0, 10.0)).expect("节点存活");
        let report = layout(&mut tree, 400.0, 400.0);

        assert_eq!(
            bounds(&tree, child).size.width,
            px(80.0),
            "固定尺寸祖先下的子节点改动必须生效（清缓存不能早停）"
        );
        assert!(report.cache_hits > 0, "无关兄弟仍命中：{report:?}");
        assert_eq!(bounds(&tree, sibling), sibling_before, "未受影响子树不动");
        assert_eq!(bounds(&tree, fixed_parent), parent_before, "祖先盒不变");
    }

    #[test]
    fn invalid_measure_reports_node_axis_value() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node = NodeBuilder::boxed()
            .measure(Box::new(|_known, _available| {
                LogicalSize::new(px(f32::NAN), px(10.0))
            }))
            .build(&mut tree, root)
            .expect("挂载成功");

        let error = tree
            .compute_layout(taffy::geometry::Size {
                width: Some(100.0),
                height: Some(100.0),
            })
            .expect_err("NaN 必须报错");

        assert!(matches!(
            error,
            crate::error::EngineError::InvalidMeasure { node: reported, axis: crate::layout::Axis::X, value }
                if reported == node && value.value().is_nan()
        ));
    }

    #[test]
    fn set_style_rejects_stale_handles() {
        let mut tree = NodeTree::new();
        let bogus = crate::node::id::NodeId::for_test(99, 1);

        assert!(matches!(
            tree.set_style(bogus, Style::default()),
            Err(crate::error::EngineError::StaleNode { node }) if node == bogus
        ));
        assert!(matches!(
            tree.set_layout_override(bogus, None),
            Err(crate::error::EngineError::StaleNode { .. })
        ));
        assert!(matches!(
            tree.invalidate_measure(bogus),
            Err(crate::error::EngineError::StaleNode { .. })
        ));
    }

    #[test]
    fn set_layout_override_updates_bounds_and_damage() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
        .build(&mut tree, root)
        .expect("挂载成功");
        let _ = layout(&mut tree, 100.0, 100.0);
        assert_eq!(
            bounds(&tree, canvas),
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0))
        );

        tree.set_layout_override(
            canvas,
            Some(LayoutOverride::new(LogicalRect::new(
                px(20.0),
                px(20.0),
                px(30.0),
                px(30.0),
            ))),
        )
        .expect("节点存活");
        let _ = layout(&mut tree, 100.0, 100.0);

        assert_eq!(
            bounds(&tree, canvas),
            LogicalRect::new(px(20.0), px(20.0), px(30.0), px(30.0))
        );
        assert_eq!(
            tree.get(canvas).expect("存在").damage(),
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            "damage = 旧位置（新位置的绘制由 chunk 重建时的图元 damage 覆盖）"
        );
    }

    #[test]
    fn measure_leaf_is_cached_across_runs() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let calls = std::rc::Rc::new(Cell::new(0usize));
        let counter = calls.clone();
        let node = NodeBuilder::boxed()
            .measure(Box::new(move |_known, available| {
                counter.set(counter.get() + 1);
                let width = match available.width {
                    taffy::AvailableSpace::Definite(width) => width.min(80.0),
                    _ => 80.0,
                };
                LogicalSize::new(px(width), px(10.0))
            }))
            .build(&mut tree, root)
            .expect("挂载成功");
        {
            let mut style = fixed(200.0, 100.0);
            style.align_items(taffy::style::AlignItems::FLEX_START);
            let _ = tree.set_style(root, style);
        }
        let _ = layout(&mut tree, 200.0, 100.0);
        let first_calls = calls.get();
        let first = bounds(&tree, node);

        let _ = layout(&mut tree, 200.0, 100.0);

        assert_eq!(bounds(&tree, node), first);
        assert_eq!(
            calls.get(),
            first_calls,
            "第二轮输入不变 ⇒ measure 不再调用（taffy cache 命中）"
        );
        assert_eq!(first.size, LogicalSize::new(px(80.0), px(10.0)));
    }

    #[test]
    fn layout_override_follows_tree_parent() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut root_style = fixed(200.0, 200.0);
        root_style.flex_direction(taffy::style::FlexDirection::Column);
        tree.set_style(root, root_style).expect("root 存活");
        let spacer = add(&mut tree, root, fixed(200.0, 40.0));
        let pane = add(&mut tree, root, fixed(100.0, 100.0));
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(LogicalRect::new(px(10.0), px(20.0), px(30.0), px(30.0)))
        .build(&mut tree, pane)
        .expect("挂载成功");

        let _ = layout(&mut tree, 200.0, 200.0);
        assert_eq!(
            bounds(&tree, pane).origin,
            crate::math::LogicalPoint::new(px(0.0), px(40.0))
        );
        assert_eq!(
            bounds(&tree, canvas),
            LogicalRect::new(px(10.0), px(60.0), px(30.0), px(30.0)),
            "B1：override 相对树父 border box（父在 y=40）"
        );

        tree.set_style(spacer, fixed(200.0, 100.0)).expect("存活");
        let _ = layout(&mut tree, 200.0, 200.0);
        assert_eq!(
            bounds(&tree, pane).origin,
            crate::math::LogicalPoint::new(px(0.0), px(100.0))
        );
        assert_eq!(
            bounds(&tree, canvas),
            LogicalRect::new(px(10.0), px(120.0), px(30.0), px(30.0))
        );
    }

    #[test]
    fn hidden_override_has_no_ghost_box() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut hidden = Style::default();
        hidden.display(Display::None);
        let pane = add(&mut tree, root, hidden);
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(LogicalRect::new(px(10.0), px(20.0), px(30.0), px(30.0)))
        .build(&mut tree, pane)
        .expect("挂载成功");

        let _ = layout(&mut tree, 200.0, 200.0);

        assert!(
            bounds(&tree, canvas).is_empty(),
            "N3：隐藏的 override 节点不得有非零盒（实际 {:?}）",
            bounds(&tree, canvas)
        );
    }

    #[test]
    fn out_of_flow_descendant_of_hidden_subtree_is_zeroed() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let pane = add(&mut tree, root, fixed(100.0, 100.0));
        let absolute = add(
            &mut tree,
            pane,
            StyleBuilder::new()
                .absolute()
                .left(px(40.0))
                .top(px(40.0))
                .size(px(20.0), px(20.0))
                .build(),
        );
        let _ = layout(&mut tree, 200.0, 200.0);
        assert_eq!(
            bounds(&tree, absolute),
            LogicalRect::new(px(40.0), px(40.0), px(20.0), px(20.0)),
            "可见时正常"
        );

        let mut hidden = Style::default();
        hidden.display(Display::None);
        tree.set_style(pane, hidden).expect("存活");
        let _ = layout(&mut tree, 200.0, 200.0);

        assert!(
            bounds(&tree, absolute).is_empty(),
            "N1：隐藏子树里的出流后代必须零化（实际 {:?}）",
            bounds(&tree, absolute)
        );
    }

    #[test]
    fn flow_root_lays_out_children_like_block() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut flow_style = fixed(100.0, 100.0);
        flow_style.display(Display::FlowRoot);
        let flow = add(&mut tree, root, flow_style);
        let first = add(&mut tree, flow, fixed(10.0, 10.0));
        let second = add(&mut tree, flow, fixed(10.0, 20.0));

        let _ = layout(&mut tree, 200.0, 200.0);

        assert_eq!(
            bounds(&tree, first).origin.y,
            px(0.0),
            "N2：FlowRoot 走 block 排布"
        );
        assert_eq!(bounds(&tree, second).origin.y, px(10.0));
    }

    fn snapshot_subtree_bounds(tree: &NodeTree) -> Vec<(NodeId, LogicalRect)> {
        tree.dfs_ids()
            .into_iter()
            .map(|node| (node, tree.subtree_bounds(node)))
            .collect()
    }

    #[test]
    fn incremental_post_pass_touches_only_the_changed_path() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut root_style = fixed(1000.0, 1000.0);
        root_style.flex_direction(taffy::style::FlexDirection::Column);
        tree.set_style(root, root_style).expect("root 存活");
        let mut rows = Vec::with_capacity(100);
        let mut leaves = Vec::with_capacity(100);
        for _ in 0..100 {
            let mut row_style = fixed(1000.0, 8.0);
            row_style.flex_direction(taffy::style::FlexDirection::Row);
            let row = add(&mut tree, root, row_style);
            rows.push(row);
            for _ in 0..100 {
                leaves.push(add(&mut tree, row, fixed(8.0, 8.0)));
            }
        }

        let first = layout(&mut tree, 1000.0, 1000.0);
        assert_eq!(
            first.bounds_updated,
            tree.len(),
            "首轮布局每个节点都要写一次包围盒（{first:?}）"
        );

        let last = *leaves.last().expect("非空");
        tree.set_style(last, fixed(8.0, 9.0)).expect("节点存活");
        let second = layout(&mut tree, 1000.0, 1000.0);

        assert_eq!(second.moved, 1, "只有一个节点改变尺寸：{second:?}");
        assert!(
            second.bounds_updated <= 300,
            "增量 post-pass 只应写「被布局算法访问过的节点」的包络（≈ root + 100 行 + 变化行的 100 叶 = 201），\
             旧实现恒为全树 = {}；report={second:?}",
            tree.len()
        );
    }

    #[test]
    fn incremental_subtree_bounds_match_a_full_recompute() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut root_style = fixed(200.0, 200.0);
        root_style.flex_direction(taffy::style::FlexDirection::Column);
        tree.set_style(root, root_style).expect("root 存活");
        let spacer = add(&mut tree, root, fixed(200.0, 20.0));

        let mut container_style = fixed(100.0, 100.0);
        container_style.position(taffy::style::Position::Relative);
        let container = add(&mut tree, root, container_style);
        let static_mid = add(&mut tree, container, fixed(50.0, 50.0));
        let out_of_flow = add(
            &mut tree,
            static_mid,
            StyleBuilder::new()
                .absolute()
                .left(px(5.0))
                .top(px(7.0))
                .size(px(20.0), px(20.0))
                .build(),
        );
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(1.0),
            px(1.0),
        )))
        .layout_override(LogicalRect::new(px(10.0), px(10.0), px(30.0), px(30.0)))
        .build(&mut tree, container)
        .expect("挂载成功");

        let verify = |tree: &mut NodeTree, label: &str| {
            let incremental = snapshot_subtree_bounds(tree);
            tree.recompute_subtree_bounds();
            let exact = snapshot_subtree_bounds(tree);
            assert_eq!(
                incremental, exact,
                "{label}：增量包络必须与全量重算逐位一致"
            );
        };

        let _ = layout(&mut tree, 200.0, 200.0);
        verify(&mut tree, "首轮");

        tree.set_style(spacer, fixed(200.0, 60.0)).expect("存活");
        let _ = layout(&mut tree, 200.0, 200.0);
        verify(&mut tree, "祖先移动后");

        tree.set_layout_override(
            canvas,
            Some(LayoutOverride::new(LogicalRect::new(
                px(150.0),
                px(150.0),
                px(40.0),
                px(40.0),
            ))),
        )
        .expect("存活");
        let _ = layout(&mut tree, 200.0, 200.0);
        verify(&mut tree, "override 移动后");

        tree.set_absolute_inset(
            out_of_flow,
            crate::math::LogicalPoint::new(px(40.0), px(40.0)),
        );
        let _ = layout(&mut tree, 200.0, 200.0);
        verify(&mut tree, "出流盒移动后");

        tree.remove(static_mid).expect("卸载成功");
        let _ = layout(&mut tree, 200.0, 200.0);
        verify(&mut tree, "卸载后");
    }

    #[test]
    fn many_out_of_flow_siblings_recompute_each_ancestor_once() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut children = Vec::new();
        for index in 0..200 {
            let child = add(&mut tree, root, fixed(10.0, 10.0));
            tree.set_absolute_inset(
                child,
                crate::math::LogicalPoint::new(
                    px((index % 20) as f32 * 10.0),
                    px((index / 20) as f32 * 10.0),
                ),
            );
            children.push(child);
        }
        let report = layout(&mut tree, 400.0, 400.0);
        assert!(
            report.bounds_updated <= 300,
            "首轮包络写入必须 ≈ 节点数（根 1 + 200），实际 {} —— 祖先修正没有去重",
            report.bounds_updated
        );
        let second = layout(&mut tree, 400.0, 400.0);
        assert!(
            second.bounds_updated <= 300,
            "稳定态包络写入必须 O(被布局节点数)，实际 {}",
            second.bounds_updated
        );
        let incremental = children
            .iter()
            .map(|child| tree.subtree_bounds(*child))
            .collect::<Vec<_>>();
        tree.recompute_subtree_bounds();
        let exact = children
            .iter()
            .map(|child| tree.subtree_bounds(*child))
            .collect::<Vec<_>>();
        assert_eq!(incremental, exact, "增量包络必须与全量重算一致");
    }

    #[test]
    fn layout_overrides_never_enter_the_ancestor_fixup() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut children = Vec::new();
        for index in 0..512 {
            let x = (index % 8) as f32 * 96.0;
            let y = (index / 8) as f32 * 32.0;
            let child = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(x), px(y), px(90.0), px(28.0)))
                .build(&mut tree, root)
                .expect("挂载成功");
            children.push(child);
        }
        let report = layout(&mut tree, 800.0, 600.0);
        assert_eq!(
            report.bounds_updated, 513,
            "根 + 512 个 override 各写一次包络；override 不得触发祖先修正"
        );
        assert_eq!(
            bounds(&tree, children[0]),
            LogicalRect::new(px(0.0), px(0.0), px(90.0), px(28.0))
        );
        assert_eq!(
            bounds(&tree, children[511]),
            LogicalRect::new(px(7.0 * 96.0), px(63.0 * 32.0), px(90.0), px(28.0))
        );
        assert_eq!(
            tree.subtree_bounds(root),
            LogicalRect::new(px(0.0), px(0.0), px(800.0), px(2016.0 + 28.0))
        );
    }

    #[test]
    fn an_invalid_measure_is_recoverable_without_an_external_invalidation() {
        use std::rc::Rc;

        use crate::error::EngineError;

        let mut tree = NodeTree::new();
        let root = tree.root();
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        let node = NodeBuilder::boxed()
            .measure(Box::new(move |_known, _available| {
                let turn = counter.get();
                counter.set(turn + 1);
                if turn == 0 {
                    LogicalSize::new(px(f32::NAN), px(10.0))
                } else {
                    LogicalSize::new(px(10.0), px(10.0))
                }
            }))
            .build(&mut tree, root)
            .expect("挂载成功");

        let error = tree
            .compute_layout(taffy::geometry::Size {
                width: Some(100.0),
                height: Some(100.0),
            })
            .expect_err("NaN measure 必须报错");
        assert!(matches!(
            error,
            EngineError::InvalidMeasure {
                node: reported,
                axis: crate::layout::Axis::X,
                ..
            } if reported == node
        ));
        assert!(
            tree.has_layout_work(),
            "错误帧不得消费 LAYOUT：否则应用修好闭包后没有失效源能自愈"
        );

        let report = tree
            .compute_layout(taffy::geometry::Size {
                width: Some(100.0),
                height: Some(100.0),
            })
            .expect("第二轮必须自愈");
        let committed = bounds(&tree, node);
        assert_eq!(committed.size.width, px(10.0), "第二轮必须重跑 measure");
        assert!(report.laid_out > 0, "{report:?}");
        assert!(calls.get() > 1, "measure 必须被重新调用：{}", calls.get());
        assert!(!tree.has_layout_work(), "布局成功后脏集合必须清空");
    }
}
