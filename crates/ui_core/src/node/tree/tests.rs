use smallvec::smallvec;
use smol_str::{SmolStr, format_smolstr};

use super::{LayoutBox, MaxSize, Node, NodeKind, NodeSpec, NodeTree};
use crate::{
    a11y::A11yRole,
    error::EngineError,
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, px},
    node::{builder::NodeBuilder, dirty::DirtyFlags, id::NodeId, signal::SignalId},
    paint::{
        color::Color,
        scene::ChunkId,
        style::{Clip, Style, StylePatch},
        style_builder::StyleBuilder,
    },
    text::TextStylePatch,
    text_edit::EditableSpec,
};

const NODE_SIZE_MAX: usize = 80;

fn child_ids(tree: &NodeTree, node: NodeId) -> Vec<NodeId> {
    tree.children_ids(node).collect()
}

fn boxed(tree: &mut NodeTree, parent: NodeId) -> NodeId {
    NodeBuilder::boxed().build(tree, parent).expect("挂载成功")
}

#[test]
fn new_tree_has_root() {
    let tree = NodeTree::new();
    let root = tree.root();

    assert_eq!(tree.dfs_ids(), vec![root]);
    assert_eq!(tree.get(root).expect("root 存在").kind(), &NodeKind::Box);
    assert_eq!(tree.parent(root), None, "root 无父");
}

#[test]
fn append_child_keeps_dfs_preorder() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);
    let b = boxed(&mut tree, root);

    assert_eq!(tree.dfs_ids(), vec![root, a, a1, b]);
    assert_eq!(tree.parent(a), Some(root));
    assert_eq!(tree.parent(a1), Some(a));
}

#[test]
fn append_child_reparents_and_splices() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);
    let b = boxed(&mut tree, root);
    let b1 = boxed(&mut tree, b);

    tree.append_child(a, b).expect("重挂成功");

    assert_eq!(
        tree.dfs_ids(),
        vec![root, a, a1, b, b1],
        "DFS 先序：重挂后的子树排在父的末尾，且不重复"
    );
    assert_eq!(tree.parent(b), Some(a));
    assert_eq!(tree.parent(b1), Some(b));
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "structural cycle")]
fn append_child_rejects_cycle() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);

    let _ = tree.append_child(a1, a);
}

#[test]
fn remove_unmounts_subtree() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);
    let a2 = boxed(&mut tree, a);
    let b = boxed(&mut tree, root);

    tree.remove(a).expect("卸载成功");

    assert_eq!(tree.dfs_ids(), vec![root, b]);
    for stale in [a, a1, a2] {
        assert!(
            matches!(tree.get(stale), Err(EngineError::StaleNode { .. })),
            "子树内句柄必须全部陈旧"
        );
    }
    assert!(tree.get(b).is_ok());
}

#[test]
fn remove_clears_the_extent_and_baked_screen_bounds_side_tables() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);
    let index = node.index() as usize;
    let rect = LogicalRect::new(px(4.0), px(6.0), px(20.0), px(10.0));
    tree.set_painted_extent(node, crate::paint::extent::PaintedExtent::new(rect));
    tree.set_baked_screen_bounds(node, rect);
    tree.set_popup_transform(
        node,
        Some(crate::node::tree::PopupTransform {
            offset: LogicalPoint::new(px(3.0), px(5.0)),
            opacity: 0.5,
            scale: 1.0,
            pivot: LogicalPoint::ZERO,
            blocked: true,
        }),
    );
    tree.set_popup_pointer_transparent(node, true);
    tree.set_paint_scale(node, 0.98, LogicalPoint::new(px(10.0), px(20.0)));
    assert!(tree.popup_transform(node).is_some());
    assert!(tree.popup_pointer_transparent(node));
    assert_eq!(
        tree.paint_scales.get(index).copied(),
        Some((0.98, LogicalPoint::new(px(10.0), px(20.0))))
    );
    assert!(tree.painted_extents.get(index).copied().flatten().is_some());
    assert!(
        tree.baked_screen_bounds
            .get(index)
            .copied()
            .flatten()
            .is_some()
    );

    tree.remove(node).expect("卸载成功");

    assert!(
        tree.popup_transform(node).is_none(),
        "remove 必须清空 popup_transform"
    );
    assert!(
        !tree.popup_pointer_transparent(node),
        "remove 必须清空 popup_pointer_transparent"
    );
    assert!(
        tree.painted_extents.get(index).copied().flatten().is_none(),
        "remove 必须清空 painted_extents"
    );
    assert!(
        tree.baked_screen_bounds
            .get(index)
            .copied()
            .flatten()
            .is_none(),
        "remove 必须清空 baked_screen_bounds（与 painted_extents 对称）"
    );
    assert_eq!(
        tree.paint_scales.get(index).copied(),
        Some((1.0, LogicalPoint::ZERO)),
        "remove 必须重置 paint_scales（与 popup_transforms 等侧表一致）"
    );

    let reused = boxed(&mut tree, root);
    assert_eq!(reused.index(), node.index(), "节点索引必须被复用");
    assert!(
        tree.popup_transform(reused).is_none(),
        "复用槽位不得继承 popup_transform"
    );
    assert!(
        !tree.popup_pointer_transparent(reused),
        "复用槽位不得继承 popup_pointer_transparent"
    );
    assert_eq!(
        tree.paint_scales.get(index).copied(),
        Some((1.0, LogicalPoint::ZERO)),
        "复用槽位不得继承 paint_scales"
    );
    assert!(tree.painted_extents.get(index).copied().flatten().is_none());
    assert!(
        tree.baked_screen_bounds
            .get(index)
            .copied()
            .flatten()
            .is_none()
    );
}

#[test]
fn slot_reuse_resets_subtree_bounds_and_render_slot() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = NodeBuilder::boxed()
        .style(fixed_style(120.0, 80.0))
        .build(&mut tree, root)
        .expect("挂载成功");
    let child = NodeBuilder::boxed()
        .style(fixed_style(40.0, 30.0))
        .build(&mut tree, parent)
        .expect("挂载成功");
    layout_to(&mut tree, 200.0, 200.0);
    let index = child.index() as usize;
    assert!(
        !tree.subtree_bounds(child).is_empty(),
        "前置：子树包围盒已建立"
    );
    let chunk = tree.chunks.new_chunk();
    tree.set_chunk_head(child, chunk);
    assert_eq!(tree.render_slots[index].chunk_head, chunk);

    tree.remove(child).expect("卸载成功");

    assert_eq!(
        tree.subtree_bounds.get(index).copied(),
        Some(LogicalRect::default()),
        "remove 必须重置 subtree_bounds"
    );
    assert_eq!(
        tree.render_slots
            .get(index)
            .copied()
            .map(|slot| slot.chunk_head),
        Some(ChunkId::NONE),
        "remove 必须重置 render_slot"
    );

    let reused = boxed(&mut tree, parent);
    assert_eq!(reused.index() as usize, index, "槽位必须复用");
    assert!(
        tree.subtree_bounds(reused).is_empty(),
        "复用槽位不得继承 subtree_bounds"
    );
    assert!(
        tree.render_slots[index].chunk_head.is_none(),
        "复用槽位不得继承 chunk_head"
    );
}

#[test]
fn layout_cache_is_dense_by_slot_and_capacity_is_bounded() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut nodes = Vec::new();
    for _ in 0..300 {
        nodes.push(boxed(&mut tree, root));
    }
    layout_to(&mut tree, 200.0, 200.0);

    let max_index = nodes
        .iter()
        .map(|node| node.index() as usize)
        .max()
        .expect("有子节点");
    assert_eq!(
        tree.layout_cache.len(),
        max_index + 1,
        "稠密缓存长度必须等于布局访问过的最高 slot + 1（不经 NodeId 哈希）"
    );
    for node in &nodes {
        assert!(
            tree.layout_cache(*node)
                .is_some_and(|cache| !cache.is_empty()),
            "每个布局过的槽位都必须有缓存"
        );
    }
    assert!(
        tree.layout_cache.capacity() <= 2 * (max_index + 1).next_multiple_of(1024),
        "稠密缓存容量必须按槽位高水位有界增长（当前 {} 项）",
        tree.layout_cache.capacity()
    );
}

#[test]
fn side_tables_are_reclaimed_after_randomized_slot_churn() {
    use crate::paint::extent::PaintedExtent;

    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut live: Vec<NodeId> = Vec::new();
    let mut peak_slots = 1usize;
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rng = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };

    for round in 0..101usize {
        if !live.is_empty() && rng() % 3 == 0 {
            let victim = live.swap_remove(rng() as usize % live.len());
            let victim_index = victim.index();
            tree.remove(victim).expect("卸载成功");
            for state in crate::interaction::InteractionState::ALL {
                assert!(
                    !tree
                        .interaction_subscribers(state)
                        .iter()
                        .any(|slot| slot.index() == victim_index),
                    "卸载后订阅桶不得留下槽位 {victim_index} 的幽灵条目（{state:?}）"
                );
            }
            live.retain(|node| tree.get(*node).is_ok());
            continue;
        }
        let parent = if live.is_empty() || rng() % 5 == 0 {
            root
        } else {
            live[rng() as usize % live.len()]
        };
        let node = NodeBuilder::boxed()
            .style(fixed_style(16.0, 12.0))
            .id(format_smolstr!("churn-{round}"))
            .a11y(crate::a11y::A11yOverride::default())
            .build(&mut tree, parent)
            .expect("挂载成功");
        let rect = LogicalRect::new(px(round as f32), px(round as f32), px(24.0), px(18.0));
        tree.set_painted_extent(node, PaintedExtent::new(rect));
        tree.set_baked_screen_bounds(node, rect);
        tree.set_popup_transform(
            node,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::new(px(1.0), px(2.0)),
                opacity: 0.5,
                scale: 0.9,
                pivot: LogicalPoint::ZERO,
                blocked: false,
            }),
        );
        tree.set_popup_pointer_transparent(node, true);
        tree.set_paint_scale(node, 0.95, LogicalPoint::new(px(3.0), px(4.0)));
        tree.set_scroll_slot(node, 3);
        tree.set_channel_interaction(
            node,
            crate::node::dependency::BindChannel::Style,
            crate::interaction::InteractionSubscription::new(
                round % 2 == 0,
                round % 3 != 0,
                round % 5 == 0,
            ),
        );
        peak_slots = peak_slots.max(node.index() as usize + 1);
        live.push(node);
        if round % 8 == 0 {
            let _ = tree.compute_layout(taffy::geometry::Size {
                width: Some(320.0),
                height: Some(240.0),
            });
        }
    }
    while let Some(node) = live.pop() {
        tree.remove(node).expect("卸载成功");
    }

    assert_eq!(tree.len(), 1, "101 次随机分配/释放后必须只剩根节点");
    assert_eq!(
        tree.interaction_subscriber_total(),
        0,
        "interaction_subscribers 是 HashMap 型索引，全部释放后必须归零"
    );
    assert!(
        tree.interaction_subscription
            .iter()
            .all(|subscription| subscription.is_empty()),
        "槽位反查表必须全部回到空订阅"
    );
    assert!(
        (0..tree.paint_traits.len()).all(|index| tree.paint_traits_at(index).is_default()),
        "动画覆盖侧表必须全部回到默认值"
    );
    let sparse_entries = tree.text_slots.iter().flatten().count()
        + tree.editable_slots.iter().flatten().count()
        + tree.debug_ids.iter().flatten().count()
        + tree.baked_screen_bounds.iter().flatten().count()
        + tree.painted_extents.iter().flatten().count()
        + tree
            .paint_traits
            .iter()
            .filter(|traits| traits.popup().is_some())
            .count()
        + tree.a11y_slots.iter().flatten().count();
    assert_eq!(sparse_entries, 0, "所有稀疏侧表在全部释放后必须归零");
    assert_eq!(
        tree.paint_scales
            .iter()
            .filter(|scale| **scale != (1.0, LogicalPoint::ZERO))
            .count(),
        0,
        "paint_scales 必须全部回到默认值"
    );
    assert!(
        !tree.popup_pointer_transparent.iter().any(|value| *value),
        "popup_pointer_transparent 必须全部回到默认值"
    );
    assert_eq!(
        tree.scroll_slot_of
            .iter()
            .filter(|slot| **slot != 0)
            .count(),
        0,
        "scroll_slot_of 必须全部归零"
    );
    assert_eq!(
        tree.render_slots
            .iter()
            .filter(|slot| slot.order_pos != 0 || slot.chunk_head != ChunkId::NONE)
            .count(),
        0,
        "render_slots 必须全部归零"
    );
    assert_eq!(tree.chunks.order().len(), 0, "全部释放后的绘制序必须为空");
    assert!(
        tree.layout_cache.iter().all(taffy::Cache::is_empty),
        "layout_cache 的所有槽位必须回到空缓存"
    );
    assert!(
        tree.subtree_bounds
            .iter()
            .enumerate()
            .all(|(index, bounds)| index == 0 || *bounds == LogicalRect::default()),
        "根之外的 subtree_bounds 必须全部归零"
    );

    let dense_capacity_bound = peak_slots.next_power_of_two().max(16) * 2;
    for (table, capacity) in [
        ("text_slots", tree.text_slots.capacity()),
        ("editable_slots", tree.editable_slots.capacity()),
        ("debug_ids", tree.debug_ids.capacity()),
        ("baked_screen_bounds", tree.baked_screen_bounds.capacity()),
        ("painted_extents", tree.painted_extents.capacity()),
        ("paint_traits", tree.paint_traits.capacity()),
        ("a11y_slots", tree.a11y_slots.capacity()),
        ("subtree_bounds", tree.subtree_bounds.capacity()),
        ("paint_scales", tree.paint_scales.capacity()),
        (
            "popup_pointer_transparent",
            tree.popup_pointer_transparent.capacity(),
        ),
        ("scroll_slot_of", tree.scroll_slot_of.capacity()),
        ("render_slots", tree.render_slots.capacity()),
        (
            "interaction_subscription",
            tree.interaction_subscription.capacity(),
        ),
    ] {
        assert!(
            capacity <= dense_capacity_bound,
            "{table} 容量必须由槽位高水位界定（容量 {capacity} > 界 {dense_capacity_bound}，峰值 {peak_slots}）"
        );
    }
    assert!(
        tree.layout_cache.capacity() <= peak_slots.next_multiple_of(1024),
        "layout_cache 容量必须按 1024 槽块增长（容量 {}，峰值 {peak_slots}）",
        tree.layout_cache.capacity()
    );

    for _ in 0..3 {
        let node = boxed(&mut tree, root);
        let index = node.index() as usize;
        assert!(tree.debug_ids.get(index).is_none_or(Option::is_none));
        assert!(tree.a11y_slots.get(index).is_none_or(Option::is_none));
        assert!(
            tree.interaction_subscription(node).is_empty(),
            "复用槽位不得继承上一代交互订阅"
        );
        assert_eq!(
            tree.paint_scales
                .get(index)
                .copied()
                .unwrap_or((1.0, LogicalPoint::ZERO)),
            (1.0, LogicalPoint::ZERO)
        );
        assert!(
            tree.layout_cache(node).is_none_or(taffy::Cache::is_empty),
            "复用槽位不得继承上一代缓存"
        );
    }
}

#[test]
fn remove_root_is_error() {
    let mut tree = NodeTree::new();
    let root = tree.root();

    assert!(matches!(
        tree.remove(root),
        Err(EngineError::StaleNode { node }) if node == root
    ));
    assert_eq!(tree.dfs_ids(), vec![root], "root 必须还在");
}

#[test]
fn append_child_stale_ids_are_errors() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let doomed = boxed(&mut tree, root);
    tree.remove(doomed).expect("卸载成功");

    assert!(matches!(
        tree.append_child(doomed, root),
        Err(EngineError::StaleNode { node }) if node == doomed
    ));
    assert!(matches!(
        tree.append_child(root, doomed),
        Err(EngineError::StaleNode { node }) if node == doomed
    ));
}

#[test]
fn insert_child_and_bind_style_roundtrip() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = tree
        .insert_child(
            root,
            NodeSpec::new(
                NodeKind::Box,
                Some(Style::default()),
                Some(Box::new(|_cx| StylePatch::default())),
            ),
        )
        .expect("插入成功");

    assert!(tree.take_bind_style(node).is_some(), "闭包必须被取走");
    assert!(tree.take_bind_style(node).is_none(), "取走后为 None");
    assert!(tree.put_bind_style(node, Box::new(|_cx| StylePatch::default())));
    assert!(tree.take_bind_style(node).is_some());

    assert_eq!(
        tree.channel_deps(node, crate::node::dependency::BindChannel::Style),
        None,
        "从未求值 ⇒ 没有依赖集合"
    );
    assert!(tree.set_channel_deps(
        node,
        crate::node::dependency::BindChannel::Style,
        smallvec![SignalId::for_test(0)]
    ));
    assert_eq!(
        tree.channel_deps(node, crate::node::dependency::BindChannel::Style)
            .map(<[SignalId]>::len),
        Some(1)
    );
    assert!(tree.set_style_patch(node, StylePatch::default()));
}

#[test]
fn node_and_handle_sizes() {
    let node_size = size_of::<Node>();
    println!("size_of::<Node>() = {node_size}");
    println!("size_of::<StyleRef>() = {}", size_of::<super::StyleRef>());
    println!("size_of::<NodeCold>() = {}", size_of::<super::NodeCold>());
    println!("size_of::<NodeAux>() = {}", size_of::<super::NodeAux>());
    println!("size_of::<LayoutBox>() = {}", size_of::<LayoutBox>());
    println!("size_of::<NodeKind>() = {}", size_of::<NodeKind>());
    println!(
        "size_of::<NodeKindTag>() = {}",
        size_of::<super::NodeKindTag>()
    );
    println!("size_of::<NodeSlot>() = {}", size_of::<super::NodeSlot>());
    println!(
        "size_of::<ChildRange>() = {}",
        size_of::<super::children::ChildRange>()
    );
    println!(
        "size_of::<TextContent>() = {}",
        size_of::<crate::text::TextContent>()
    );
    println!(
        "size_of::<Option<LayoutOverride>>() = {}",
        size_of::<Option<crate::layout::LayoutOverride>>()
    );
    println!(
        "size_of::<Option<ChunkId>>() = {}",
        size_of::<Option<crate::paint::scene::ChunkId>>()
    );
    println!("size_of::<Option<Node>>() = {}", size_of::<Option<Node>>());
    println!(
        "size_of::<Option<TextSlot>>() = {}",
        size_of::<Option<super::content::TextSlot>>()
    );
    println!(
        "size_of::<Option<SmolStr>>() = {}",
        size_of::<Option<smol_str::SmolStr>>()
    );
    println!(
        "size_of::<Option<(u8, Option<DeviceRect>)>>() = {}",
        size_of::<Option<(u8, Option<crate::math::DeviceRect>)>>()
    );
    println!("size_of::<taffy::Cache>() = {}", size_of::<taffy::Cache>());
    println!(
        "size_of::<Option<Box<crate::a11y::tree::NodeA11y>>>() = {}",
        size_of::<Option<Box<crate::a11y::tree::NodeA11y>>>()
    );
    assert!(
        node_size <= NODE_SIZE_MAX,
        "Node 必须 ≤{NODE_SIZE_MAX} B（parent4 + children8 + kind1 + dirty2 + epoch4 + layout32 + \
         local16 + cold8 = 75，按 8 对齐 80；NodeId 只在 API 边界还原）；当前 {node_size} B"
    );
    assert_eq!(
        size_of::<super::NodeKindTag>(),
        1,
        "NodeKind 标签必须是 1 B（载荷在 NodeCold）"
    );
    assert_eq!(
        size_of::<super::NodeSlot>(),
        4,
        "NodeSlot 必须是 4 B（u32 下标，NONE = u32::MAX）"
    );
    assert_eq!(
        size_of::<super::children::ChildRange>(),
        8,
        "ChildRange 必须是 start/len 两个 u32（capacity 在 children arena 段头）"
    );
    assert!(
        size_of::<super::NodeCold>() <= 48,
        "NodeCold 必须 ≤48 B（kind 载荷 + StyleRef + aux 指针 + local_border）；当前 {} B",
        size_of::<super::NodeCold>()
    );
    assert_eq!(
        size_of::<crate::text::TextContent>(),
        128,
        "TextContent 的尺寸基线（v2.1 E2 的 `runs: Option<Box<ThinSlice>>` +8；E2b 的归一化诊断 \
         计数 +8。`NodeKind::Text` 装箱进 NodeCold ⇒ Node 尺寸与 TextContent 尺寸无关）"
    );
    assert_eq!(
        size_of::<Option<NodeId>>(),
        8,
        "Option<NodeId> 与 NodeId 同尺寸（NonZeroU64 的 niche ⇒ 零开销包装）"
    );
    assert_eq!(
        size_of::<NodeId>(),
        8,
        "index 28 + 窗口 tag 12 + 代际 24 位压缩（R03-7）；仅存在于 API 边界，children 边存 NodeSlot"
    );
}

#[test]
fn layout_box_is_32_bytes() {
    assert_eq!(
        size_of::<LayoutBox>(),
        size_of::<LogicalRect>() + size_of::<LogicalEdges>()
    );
    assert_eq!(size_of::<LayoutBox>(), 32);
}

#[test]
fn root_style_is_percent_100() {
    use taffy::style::{Dimension, ExpandedDimension};

    let tree = NodeTree::new();
    let root = tree.get(tree.root()).expect("root 存在");
    let size = root.style().inner().size;

    assert!(matches!(size.width.expand(), ExpandedDimension::Percent(v) if v == 1.0));
    assert!(matches!(size.height.expand(), ExpandedDimension::Percent(v) if v == 1.0));
    assert_eq!(size.width, Dimension::percent(1.0));
}

#[test]
fn slot_reuse_drops_cache() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let doomed = boxed(&mut tree, root);
    let index = doomed.index() as usize;
    let _ = tree
        .compute_layout(taffy::geometry::Size {
            width: Some(100.0),
            height: Some(100.0),
        })
        .expect("布局成功");
    assert!(
        tree.layout_cache(doomed)
            .is_some_and(|cache| !cache.is_empty()),
        "布局后槽位的缓存条目必须建立"
    );
    assert_eq!(
        tree.layout_cache.len(),
        index + 1,
        "稠密缓存必须严格按 slot 下标增长（根 0 + 新节点 1）"
    );

    tree.remove(doomed).expect("卸载成功");
    assert!(
        tree.layout_cache(doomed)
            .is_some_and(taffy::Cache::is_empty),
        "卸载必须清掉槽位的缓存"
    );
    assert!(
        tree.layout_cache(root).is_some_and(taffy::Cache::is_empty),
        "卸载是结构变更 ⇒ 祖先链缓存必须清空"
    );

    let reused = boxed(&mut tree, root);
    assert_eq!(reused.index() as usize, index, "槽位必须复用");
    assert!(
        tree.layout_cache(doomed)
            .is_some_and(taffy::Cache::is_empty),
        "复用槽位不得继承上一代节点的缓存"
    );
}

#[test]
fn set_style_clears_caches_to_root() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    let sibling = boxed(&mut tree, root);
    let _ = tree
        .compute_layout(taffy::geometry::Size {
            width: Some(100.0),
            height: Some(100.0),
        })
        .expect("布局成功");
    assert!(
        tree.layout_cache(sibling)
            .is_some_and(|cache| !cache.is_empty()),
        "布局后兄弟必须有缓存条目"
    );

    tree.set_style(child, fixed_style(10.0, 10.0))
        .expect("节点存活");

    for node in [root, parent, child] {
        let empty = tree.layout_cache(node).is_none_or(taffy::Cache::is_empty);
        assert!(empty, "node {node:?} 的缓存必须被清空");
    }
    assert!(
        tree.layout_cache(sibling)
            .is_some_and(|cache| !cache.is_empty()),
        "无关兄弟的缓存必须保留"
    );
}

#[test]
fn remove_drops_cache_and_hoisted_entries() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    let _ = tree
        .compute_layout(taffy::geometry::Size {
            width: Some(100.0),
            height: Some(100.0),
        })
        .expect("布局成功");
    assert!(
        tree.layout_cache(child)
            .is_some_and(|cache| !cache.is_empty()),
        "前置：子节点缓存已建立"
    );
    tree.hoisted_push(parent, &[child]);

    tree.remove(parent).expect("卸载成功");

    for stale in [parent, child] {
        assert!(
            tree.layout_cache(stale).is_none_or(taffy::Cache::is_empty),
            "子树内每个节点的缓存都要清"
        );
    }
    assert!(
        !tree.hoisted.contains_key(&parent),
        "包含块的 hoisted 列表要清"
    );
    assert!(!tree.hoisted.contains_key(&child));

    let other = boxed(&mut tree, root);
    let victim = boxed(&mut tree, root);
    tree.hoisted_push(other, &[victim]);
    tree.remove(victim).expect("卸载被记录的节点");
    assert!(
        tree.hoisted
            .get(&other)
            .is_none_or(|list| !list.contains(&victim)),
        "其它包含块的列表不得残留被卸载 id"
    );
}

#[test]
fn node_clip_reads_style() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut style = Style::default();
    style.clip = Clip::Bounds;
    let node = tree
        .insert_child(root, NodeSpec::new(NodeKind::Box, Some(style), None))
        .expect("插入成功");

    assert_eq!(tree.get(node).expect("存在").clip(), Clip::Bounds);
}

#[test]
fn default_style_is_shared_and_copies_on_write() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let first = boxed(&mut tree, root);
    let second = boxed(&mut tree, root);
    assert_eq!(tree.get(first).expect("存在").style(), &Style::default());
    assert_eq!(tree.get(second).expect("存在").style(), &Style::default());

    tree.set_max_size(second, MaxSize::width(px(24.0)))
        .expect("节点存活");

    assert_eq!(
        tree.get(first).expect("存在").style(),
        &Style::default(),
        "写一个节点的样式不得改动共享默认样式"
    );
    assert_eq!(
        tree.get(second)
            .expect("存在")
            .style()
            .inner()
            .max_size
            .width,
        taffy::style::LengthPercentageAuto::length(24.0),
        "写后读必须看到自有样式"
    );
}

#[test]
fn node_debug_prints_layout_fields() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);

    let debug = format!("{:?}", tree.get(node).expect("存在"));

    for field in [
        "layout_override",
        "local",
        "local_border",
        "laid_out_epoch",
        "measure",
        "hit_shape",
    ] {
        assert!(debug.contains(field), "Debug 缺字段 {field}: {debug}");
    }
}

#[test]
fn damage_covers_current_layout_on_touch() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);
    tree.set_layout_for_test(
        node,
        LayoutBox {
            border: LogicalEdges::ZERO,
            bounds: LogicalRect::new(px(10.0), px(0.0), px(4.0), px(4.0)),
        },
    );
    assert!(
        tree.get(node).expect("存在").damage().is_empty(),
        "布局写入本身不产生 damage（damage 由 touch 累积）"
    );

    assert!(tree.mark_paint(node));

    let damage = tree.get(node).expect("存在").damage();
    assert_eq!(
        damage,
        LogicalRect::new(px(10.0), px(0.0), px(4.0), px(4.0)),
        "touch 必须把当前布局盒并入 damage"
    );
}

#[test]
fn remove_marks_parent_structure() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    let _grandchild = boxed(&mut tree, child);
    tree.clear_all_dirty_for_test();

    tree.remove(child).expect("卸载成功");

    let parent_flags = tree.get(parent).expect("存在").dirty();
    for expected in [DirtyFlags::LAYOUT, DirtyFlags::PAINT, DirtyFlags::A11Y] {
        assert!(
            parent_flags.contains(expected),
            "结构变更必须标 {expected:?}（实际 {parent_flags:?}）"
        );
    }
    assert!(
        tree.get(root)
            .expect("存在")
            .dirty()
            .contains(DirtyFlags::LAYOUT),
        "父是 auto 链 → 必须冒泡到根"
    );
    assert!(
        child_ids(&tree, parent).is_empty(),
        "被移除的子树必须从父的 children 里摘掉"
    );
}

#[test]
fn append_child_marks_moved_subtree_paint() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let from = boxed(&mut tree, root);
    let to = boxed(&mut tree, root);
    let child = boxed(&mut tree, from);
    let grandchild = boxed(&mut tree, child);
    tree.set_dirty_for_test(grandchild, DirtyFlags::LAYOUT);
    tree.set_paint_cache_for_test(child, true);
    tree.set_paint_cache_for_test(grandchild, true);

    tree.append_child(to, child).expect("重挂成功");

    for moved in [child, grandchild] {
        let flags = tree.get(moved).expect("存在").dirty();
        assert!(
            flags.contains(DirtyFlags::PAINT),
            "被移动子树的每个节点都必须标 PAINT（实际 {flags:?}）"
        );
        assert!(
            !tree.paint_cache(moved),
            "paint 缓存必须被清（实际 {flags:?}）"
        );
    }
    assert!(
        tree.get(to)
            .expect("存在")
            .dirty()
            .contains(DirtyFlags::A11Y),
        "重挂是结构变更 ⇒ a11y 父链必须重发"
    );
}

fn text_tree(text: &str) -> (NodeTree, NodeId) {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = NodeBuilder::text(text, crate::text::TextStylePatch::new(px(16.0)))
        .build(&mut tree, root)
        .expect("挂载成功");
    (tree, node)
}

#[test]
fn text_kind_is_a_leaf_and_exposes_its_content() {
    let (tree, node) = text_tree("hello");

    assert!(tree.get(node).expect("存在").kind_tag().is_leaf());
    let content = tree.text_content(node).expect("文本载荷");
    assert_eq!(content.text, "hello");
    assert!(tree.text_line(node).is_none(), "尚未 shape");
    assert!(tree.text_slot(node).is_none());
}

#[test]
fn kind_payload_lives_in_the_cold_allocation() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let text = tree
        .insert_child(
            root,
            NodeSpec::new(
                NodeKind::Text(Box::new(crate::text::TextContent::new(
                    SmolStr::new_static("cold"),
                    crate::text::TextStylePatch::new(px(16.0)),
                ))),
                None,
                None,
            ),
        )
        .expect("挂载成功");

    assert!(tree.get(text).expect("存在").kind_tag().is_text());
    match tree.get(text).expect("存在").kind() {
        NodeKind::Text(content) => assert_eq!(content.text, "cold"),
        other => panic!("expected Text, got {other:?}"),
    }
    assert_eq!(
        tree.text_content(text).map(|content| content.text.as_str()),
        Some("cold"),
        "默认样式不得让 kind 载荷丢失"
    );
    assert!(matches!(
        tree.get(root).expect("存在").kind(),
        NodeKind::Box
    ));
}

#[test]
fn parent_resolves_through_the_arena_generation() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    assert_eq!(tree.parent(root), None, "根无父");
    assert_eq!(tree.parent_slot(root), None, "根的 parent 槽位是 NONE");

    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    assert_eq!(tree.parent(parent), Some(root));
    assert_eq!(tree.parent(child), Some(parent));
    assert_eq!(
        tree.parent_slot(child).map(super::NodeSlot::index),
        Some(parent.index()),
        "parent 槽位是 arena 下标"
    );

    tree.remove(parent).expect("卸载父");
    assert_eq!(tree.parent(child), None, "陈旧句柄没有父");
    let reused = boxed(&mut tree, root);
    assert_eq!(reused.index(), parent.index(), "槽位复用");
    assert_eq!(tree.parent(reused), Some(root));
    assert_eq!(tree.parent(child), None, "旧代际句柄不得指向新节点的父");
}

#[test]
fn parent_ids_carry_the_window_tag() {
    let mut tree = NodeTree::new();
    let window = crate::window::WindowId::for_test(7);
    tree.bind_window(window);
    let root = tree.root();
    let child = boxed(&mut tree, root);

    assert_eq!(tree.parent(child), Some(root));
    assert_eq!(
        tree.parent(child).and_then(NodeId::window),
        Some(window),
        "parent 返回的 NodeId 必须带窗口 tag"
    );
}

#[test]
fn id_roundtrips_through_the_arena_slot_table() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let child = boxed(&mut tree, root);
    let slot = super::NodeSlot::from_index(child.index());

    assert_eq!(tree.id(child), child);
    assert_eq!(tree.id_of_slot(slot), child);
    assert_eq!(tree.id_at(slot), Some(child));

    tree.remove(child).expect("卸载");
    assert_eq!(tree.id_at(slot), None, "释放后的槽位没有键");
    assert_eq!(tree.id(child), child, "失效句柄不得被 arena 规范成其它节点");
}

#[test]
fn id_restores_the_window_tag_from_the_arena_scope() {
    let mut tree = NodeTree::new();
    let window = crate::window::WindowId::for_test(7);
    tree.bind_window(window);
    let root = tree.root();
    let unbound = NodeId::for_test(root.index(), root.generation());

    assert_eq!(unbound.window(), None, "前置条件：该句柄未带窗口 tag");
    assert_eq!(
        tree.id(unbound),
        root,
        "绑定窗口后，同代句柄的规范 id 必须带 arena 作用域"
    );
    assert_eq!(tree.id(root), root);
}

#[test]
fn id_rejects_a_stale_generation() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let child = boxed(&mut tree, root);
    tree.remove(child).expect("卸载");
    let reused = boxed(&mut tree, root);

    assert_eq!(reused.index(), child.index(), "槽位复用");
    assert_ne!(reused.generation(), child.generation(), "代际必须递增");
    assert_eq!(
        tree.id(child),
        child,
        "旧代际句柄不得被规范成复用槽位的新节点"
    );
}

#[test]
fn local_border_survives_cold_pruning() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);
    let layout = taffy::Layout {
        border: taffy::geometry::Rect {
            left: 2.0,
            right: 3.0,
            top: 1.0,
            bottom: 4.0,
        },
        ..taffy::Layout::default()
    };
    tree.set_local_layout(node.into(), &layout);

    let expected = LogicalEdges::new(px(1.0), px(3.0), px(4.0), px(2.0));
    assert_eq!(tree.get(node).expect("存在").local_border(), expected);
    tree.clear_render_slot(node);
    assert_eq!(
        tree.get(node).expect("存在").local_border(),
        expected,
        "冷数据裁剪必须保留 local_border"
    );
}

#[test]
fn children_capacity_is_kept_per_parent_segment() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parents: Vec<NodeId> = (0..3).map(|_| boxed(&mut tree, root)).collect();
    let mut kids: Vec<Vec<NodeId>> = vec![Vec::new(); 3];
    for _ in 0..6 {
        for (index, parent) in parents.iter().enumerate() {
            kids[index].push(boxed(&mut tree, *parent));
            assert_eq!(
                child_ids(&tree, *parent),
                kids[index].as_slice(),
                "交错追加：每段只看自己的 capacity"
            );
        }
    }

    let detached = kids[1][2];
    assert!(tree.detach_child(parents[1], detached));
    assert_eq!(child_ids(&tree, parents[1]).len(), 5);
    assert_eq!(child_ids(&tree, parents[1])[2], kids[1][3]);

    let dead_before = tree.child_arena.arena_stats().1;
    tree.remove(parents[0]).expect("卸载父");
    let dead_after = tree.child_arena.arena_stats().1;
    assert_eq!(
        dead_after,
        dead_before + 8,
        "释放时按段头 capacity（6 子 ⇒ cap 8）记空洞"
    );
}

#[test]
fn remove_drops_the_text_slot() {
    let (mut tree, node) = text_tree("temp");
    assert!(tree.remove(node).is_ok());

    assert!(tree.text_slot(node).is_none(), "槽位必须随卸载清空（N5）");
    assert!(tree.text_line(node).is_none());
}

fn editable_spec(label: &'static str) -> EditableSpec {
    EditableSpec {
        role: A11yRole::TextInput,
        label: SmolStr::new_static(label),
        placeholder: SmolStr::new_static(""),
        multiline: false,
        masked: false,
        readonly: false,
        max_length: None,
        submit: None,
        text_style: TextStylePatch::new(px(16.0)),
        caret_color: Color::BLACK,
        selection_color: Color::BLACK,
        placeholder_color: Some(Color::BLACK),
        composition_color: Color::BLACK,
    }
}

fn editable_tree(label: &'static str) -> (NodeTree, NodeId) {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = NodeBuilder::editable_text(editable_spec(label))
        .build(&mut tree, root)
        .expect("挂载可编辑文本");
    (tree, node)
}

#[test]
fn remove_drops_the_editable_slot() {
    let (mut tree, node) = editable_tree("temp");
    assert!(tree.editable(node).is_some());
    assert!(tree.editable_slot_for_test(node).is_some());

    assert!(tree.remove(node).is_ok());

    assert!(
        tree.editable_slot_for_test(node).is_none(),
        "editable 槽位必须随卸载清空（N5）"
    );
    assert!(tree.editable(node).is_none());
}

#[test]
fn reused_index_replaces_the_editable_slot() {
    let (mut tree, first) = editable_tree("first");
    assert!(tree.remove(first).is_ok());

    let root = tree.root();
    let plain = NodeBuilder::text("plain", TextStylePatch::new(px(16.0)))
        .build(&mut tree, root)
        .expect("挂载文本");
    assert_eq!(plain.index(), first.index(), "前置：arena 必须复用 index");
    assert!(
        tree.editable_slot_for_test(plain).is_none(),
        "不可编辑节点不得继承旧槽位"
    );

    let root = tree.root();
    assert!(tree.remove(plain).is_ok());
    let second = NodeBuilder::editable_text(editable_spec("second"))
        .build(&mut tree, root)
        .expect("挂载可编辑文本");
    assert_eq!(second.index(), first.index(), "前置：arena 必须复用 index");
    let editable = tree
        .editable_slot_for_test(second)
        .expect("新可编辑节点必须重建槽位");
    assert_eq!(editable.committed(), "", "新节点的 committed 不得残留旧值");
    assert_eq!(editable.spec().label, "second", "槽位必须指向新的 spec");
    assert!(tree.editable(first).is_none(), "旧句柄不得命中新槽位");
}

#[test]
fn text_selection_rects_reports_preconditions() {
    let (tree, node) = text_tree("abcdef");

    let error = tree
        .text_selection_rects(node, 0, 3)
        .expect_err("尚未 shape 的节点必须报错");
    assert!(matches!(
        error,
        EngineError::TextShape { node: reported, .. } if reported == node
    ));

    let root = tree.root();
    let error = tree
        .text_selection_rects(root, 0, 3)
        .expect_err("非文本节点必须报错");
    assert!(matches!(error, EngineError::TextShape { .. }));
}

#[test]
fn text_caret_rect_reports_preconditions() {
    let (tree, node) = text_tree("abcdef");

    let error = tree
        .text_caret_rect(node, 0)
        .expect_err("尚未 shape 的节点必须报错");
    assert!(matches!(
        error,
        EngineError::TextShape { node: reported, .. } if reported == node
    ));

    let root = tree.root();
    let error = tree
        .text_caret_rect(root, 0)
        .expect_err("非文本节点必须报错");
    assert!(matches!(error, EngineError::TextShape { .. }));
}

#[test]
fn text_byte_index_at_reports_preconditions() {
    let (mut tree, node) = text_tree("abcdef");
    let root = tree.root();
    let point = LogicalPoint::new(px(1.0), px(1.0));

    let error = tree
        .text_byte_index_at(node, point)
        .expect_err("尚未 shape 的文本节点必须报错");
    assert!(matches!(
        error,
        EngineError::StaleNode { node: reported } if reported == node
    ));

    let error = tree
        .text_byte_index_at(root, point)
        .expect_err("盒子节点不是文本命中目标");
    assert!(matches!(
        error,
        EngineError::StaleNode { node: reported } if reported == root
    ));

    let canvas = NodeBuilder::canvas(crate::paint::canvas::Canvas::default())
        .build(&mut tree, root)
        .expect("挂载 Canvas 节点");
    let error = tree
        .text_byte_index_at(canvas, point)
        .expect_err("Canvas 节点不是文本命中目标");
    assert!(matches!(
        error,
        EngineError::StaleNode { node: reported } if reported == canvas
    ));

    assert!(tree.remove(node).is_ok());
    let error = tree
        .text_byte_index_at(node, point)
        .expect_err("已卸载节点必须报错");
    assert!(matches!(
        error,
        EngineError::StaleNode { node: reported } if reported == node
    ));
}

#[test]
fn text_content_updates_only_text_nodes() {
    let (mut tree, node) = text_tree("one");
    let root = tree.root();

    assert!(tree.set_text_content(
        node,
        crate::text::TextContent::new("two", crate::text::TextStylePatch::new(px(12.0)))
    ));
    assert_eq!(tree.text_content(node).expect("文本").text, "two");
    assert!(
        !tree.set_text_content(
            root,
            crate::text::TextContent::new("nope", crate::text::TextStylePatch::default())
        ),
        "非文本节点必须拒绝写载荷"
    );
}

#[test]
fn text_bind_text_round_trips() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = NodeBuilder::text("x", crate::text::TextStylePatch::new(px(16.0)))
        .bind_text(|_cx| smol_str::SmolStr::new_static("bound"))
        .build(&mut tree, root)
        .expect("挂载成功");

    let closure = tree.take_bind_text(node).expect("闭包必须存在");
    assert!(tree.take_bind_text(node).is_none(), "取走后为空");
    assert!(tree.put_bind_text(node, closure));
    assert!(tree.take_bind_text(node).is_some(), "放回后仍可取");
}

fn layout_box(bounds: LogicalRect) -> LayoutBox {
    LayoutBox {
        bounds,
        border: LogicalEdges::ZERO,
    }
}

#[test]
fn settle_frame_resets_damage_bits_and_prev_layout() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let child = boxed(&mut tree, root);
    let _ = tree.set_layout_for_test(
        child,
        layout_box(LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0))),
    );
    let _ = tree.mark_paint(child);
    let _ = tree.mark_a11y(child);
    let flags = tree.get(child).expect("存在").dirty();
    assert!(flags.contains(DirtyFlags::PAINT));
    assert!(!tree.get(child).expect("存在").damage().is_empty());

    tree.settle_frame();

    let node = tree.get(child).expect("存在");
    assert!(node.damage().is_empty(), "damage 归零");
    assert!(
        !node.layout().bounds.is_empty(),
        "布局盒保留（不再有 prev_layout 字段）"
    );
    assert!(node.paint_cache());
    assert!(node.dirty().contains(DirtyFlags::PAINT));
    assert!(node.dirty().contains(DirtyFlags::LAYOUT));
    assert!(
        node.dirty().contains(DirtyFlags::A11Y),
        "A11Y 的消费者不在本帧（P11），结算必须保留"
    );
}

#[test]
fn remove_unions_subtree_bounds_into_parent_damage() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    let _ = tree.set_layout_for_test(
        parent,
        layout_box(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0))),
    );
    let outside = LogicalRect::new(px(100.0), px(100.0), px(20.0), px(20.0));
    let _ = tree.set_layout_for_test(child, layout_box(outside));
    tree.settle_frame();

    tree.remove(child).expect("卸载成功");

    let damage = tree.get(parent).expect("存在").damage();
    assert!(
        damage.union(outside) == damage,
        "父 damage 必须覆盖被卸载子树的旧盒：{damage:?}"
    );
}

#[test]
fn remove_reports_released_chunks() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);
    let parent_chunk = tree.chunks.new_chunk();
    tree.set_chunk_head(parent, parent_chunk);
    let child_chunk = tree.chunks.new_chunk();
    tree.set_chunk_head(child, child_chunk);

    tree.remove(parent).expect("卸载成功");

    let removed: Vec<_> = tree.drain_removed_chunks().collect();
    assert_eq!(removed.len(), 2, "父 + 子各一个 chunk");
    assert!(removed.contains(&child_chunk));
    assert_eq!(tree.drain_removed_chunks().count(), 0, "取走即清空");
}

#[test]
fn remove_reports_every_chunk_of_a_multi_chunk_node() {
    use crate::paint::scene::ChunkId;

    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let node = boxed(&mut tree, parent);
    let chunks: Vec<ChunkId> = (0..3)
        .map(|_| {
            let chunk = tree.chunks.new_chunk();
            tree.append_chunk(node, chunk);
            chunk
        })
        .collect();
    let parent_chunk = tree.chunks.new_chunk();
    tree.set_chunk_head(parent, parent_chunk);

    tree.remove(parent).expect("卸载多块几何节点");

    let removed: Vec<ChunkId> = tree.drain_removed_chunks().collect();
    assert_eq!(
        removed.len(),
        4,
        "父 1 个 + 子节点 3 个块 chunk 必须全部回收"
    );
    for chunk in &chunks {
        assert!(removed.contains(chunk), "块 chunk {chunk:?} 泄漏");
    }
    assert!(removed.contains(&parent_chunk));
    assert_eq!(tree.drain_removed_chunks().count(), 0, "取走即清空");
}

#[test]
fn canvas_referenced_geometries_are_bound_and_unbound() {
    use crate::paint::{
        canvas::Canvas,
        color::Color,
        geometry::GeometryId,
        primitive::{GeometryDraw, Path},
    };

    let first = GeometryId::for_test(1, 1);
    let second = GeometryId::for_test(2, 1);
    let third = GeometryId::for_test(3, 1);
    let draw = |id| GeometryDraw::full(id, crate::math::Transform::IDENTITY, Color::WHITE);
    let path = |id| Path {
        bounds: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
        geometry: id,
        fill: Color::WHITE,
    };
    let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)));
    canvas.push_geometry(draw(first));
    canvas.push_geometry(draw(first));
    canvas.push_path(path(third));
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = NodeBuilder::canvas(canvas)
        .build(&mut tree, root)
        .expect("挂载 Canvas");
    assert_eq!(
        tree.geometry_bindings
            .get(&first)
            .map_or(0, smallvec::SmallVec::len),
        1,
        "同一个几何在一个 Canvas 里重复引用只登记一次"
    );
    assert!(
        tree.geometry_bindings
            .get(&third)
            .is_some_and(|nodes| nodes.contains(&node)),
        "`push_path` 引用的几何也必须登记（第二条公开几何引用路径）"
    );
    assert!(!tree.geometry_bindings.contains_key(&second));

    let mut fresh = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)));
    fresh.push_path(path(second));
    assert!(tree.set_canvas(node, fresh), "替换 Canvas 内容");
    assert!(
        !tree.geometry_bindings.contains_key(&first),
        "旧内容引用的几何必须解绑"
    );
    assert!(
        !tree.geometry_bindings.contains_key(&third),
        "旧内容里 `push_path` 引用的几何也必须解绑"
    );
    assert!(
        tree.geometry_bindings
            .get(&second)
            .is_some_and(|nodes| nodes.contains(&node)),
        "新内容（`push_path`）引用的几何必须登记"
    );

    tree.clear_all_dirty_for_test();
    assert_eq!(tree.mark_geometry_updated(second), 1);
    let state = tree.get(node).expect("节点存在");
    assert!(
        state.dirty().contains(DirtyFlags::PAINT),
        "Canvas 节点必须被标 PAINT：{:?}",
        state.dirty()
    );
    assert!(
        !tree.paint_cache(node),
        "Canvas 没有块级 revision 判据 ⇒ 必须清 paint 缓存让 chunk 重建"
    );

    tree.remove(node).expect("卸载 Canvas");
    assert!(
        !tree.geometry_bindings.contains_key(&second),
        "卸载后必须解绑"
    );
}

#[test]
fn debug_id_roundtrip_and_slot_reuse() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = NodeBuilder::boxed()
        .id("label")
        .build(&mut tree, root)
        .expect("挂载成功");
    assert_eq!(tree.debug_id(node), Some("label"));

    tree.remove(node).expect("卸载");
    let replacement = NodeBuilder::boxed()
        .build(&mut tree, root)
        .expect("挂载成功");
    assert_eq!(replacement.index(), node.index(), "槽位应复用");
    assert_eq!(tree.debug_id(replacement), None, "新节点不得继承 debug id");
}

#[test]
fn paint_state_reports_the_node_clip_in_screen_space() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let plain = boxed(&mut tree, root);
    let mut bounded_style = fixed_style(40.0, 30.0);
    bounded_style.clip = Clip::Bounds;
    let bounded = NodeBuilder::boxed()
        .style(bounded_style)
        .build(&mut tree, root)
        .expect("挂载成功");
    let radii = [px(3.0), px(4.0), px(5.0), px(6.0)];
    let mut rounded_style = fixed_style(40.0, 30.0);
    rounded_style.clip = Clip::Rounded(radii);
    let rounded = NodeBuilder::boxed()
        .style(rounded_style)
        .build(&mut tree, root)
        .expect("挂载成功");
    layout_to(&mut tree, 200.0, 200.0);

    let screen_offset = LogicalPoint::new(px(5.0), px(7.0));
    let state = |node: NodeId| {
        tree.paint_state(
            node.into(),
            1.0,
            screen_offset,
            LogicalPoint::ZERO,
            1.0,
            (1.0, LogicalPoint::ZERO),
        )
        .expect("paint state")
    };
    let expected_clip = |node: NodeId| {
        let layout = tree.get(node).expect("存在").layout();
        layout
            .bounds
            .translate(LogicalPoint::new(-screen_offset.x, -screen_offset.y))
            .inset(layout.border)
    };

    assert!(state(plain).clip.is_none(), "Clip::None 不产生 clip");
    let (rect, corner_radius) = state(bounded).clip.expect("Bounds 必须产生 clip");
    assert_eq!(
        rect,
        expected_clip(bounded),
        "clip 以屏幕坐标表达并扣掉 border"
    );
    assert_eq!(corner_radius, [LogicalPx::ZERO; 4], "Bounds 的半径全为 0");
    let (rect, corner_radius) = state(rounded).clip.expect("Rounded 必须产生 clip");
    assert_eq!(
        rect,
        expected_clip(rounded),
        "Rounded 与 Bounds 的矩形口径一致"
    );
    assert_eq!(corner_radius, radii, "Rounded 带自身半径");
}

#[test]
fn node_size_after_p06() {
    let size = size_of::<Node>();
    println!("size_of::<Node>() = {size}");
    assert!(
        size <= NODE_SIZE_MAX,
        "Node 尺寸上限 {NODE_SIZE_MAX} B（去 NodeId 后 88→80；当前 {size} B）"
    );
}

fn fixed_style(width: f32, height: f32) -> Style {
    StyleBuilder::new().size(px(width), px(height)).build()
}

fn layout_to(tree: &mut NodeTree, width: f32, height: f32) {
    let _ = tree
        .compute_layout(taffy::geometry::Size {
            width: Some(width),
            height: Some(height),
        })
        .expect("布局成功");
}

fn bounds_of(tree: &NodeTree, node: NodeId) -> LogicalRect {
    tree.get(node).expect("存在").layout().bounds
}

#[test]
fn layout_bounds_equal_the_taffy_layout() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let child = NodeBuilder::boxed()
        .style(fixed_style(10.3, 4.4))
        .build(&mut tree, root)
        .expect("挂载成功");
    layout_to(&mut tree, 200.0, 200.0);

    assert_eq!(
        bounds_of(&tree, child),
        LogicalRect::new(px(0.0), px(0.0), px(10.3), px(4.4)),
        "layout bounds 必须与 taffy 布局逐位相同（不得做设备像素吸附）"
    );
}

#[test]
fn a_layout_override_is_positioned_against_the_parents_logical_box() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut root_style = fixed_style(100.0, 100.0);
    root_style.flex_direction(taffy::style::FlexDirection::Column);
    tree.set_style(root, root_style).expect("根节点存活");
    let _spacer = NodeBuilder::boxed()
        .style(fixed_style(100.0, 10.25))
        .build(&mut tree, root)
        .expect("挂载成功");
    let parent = NodeBuilder::boxed()
        .style(fixed_style(20.0, 20.0))
        .build(&mut tree, root)
        .expect("挂载成功");
    let over = LogicalRect::new(px(0.5), px(0.75), px(5.0), px(5.0));
    let child = NodeBuilder::boxed()
        .layout_override(over)
        .build(&mut tree, parent)
        .expect("挂载成功");
    layout_to(&mut tree, 100.0, 100.0);

    let parent_origin = bounds_of(&tree, parent).origin;
    assert_eq!(
        parent_origin.y,
        px(10.25),
        "父盒原点必须保留 taffy 的小数布局值"
    );
    assert_eq!(
        bounds_of(&tree, child).origin,
        parent_origin + over.origin,
        "布局覆盖必须相对父的未吸附逻辑原点定位"
    );
}

#[test]
fn structure_changes_keep_incremental_painting_and_scroll_registry_changes_force_full() {
    let mut tree = NodeTree::new();
    assert!(
        !tree.structure_changed(),
        "新树没有结构变化 ⇒ 不强制全量（首帧由 delta 的 full 与脏节点状态承担）"
    );
    tree.note_paint_frame(true, 1);
    assert!(!tree.structure_changed(), "没有变化 ⇒ 允许增量");

    let root = tree.root();
    let child = boxed(&mut tree, root);
    assert!(tree.structure_changed(), "结构变化必须被记录");
    tree.note_paint_frame(false, 1);
    assert!(
        !tree.structure_changed(),
        "结构变化允许增量绘制：结算后不得继续强制全量"
    );

    tree.note_scroll_container(child);
    assert!(tree.scroll_registry_changed(), "滚动容器登记必须降级为全量");
    tree.note_paint_frame(true, 2);
    assert!(!tree.scroll_registry_changed());

    tree.paint.force_full_paint = true;
    assert!(tree.take_force_full_paint(), "强制全量标志必须被消费");
    assert!(!tree.take_force_full_paint(), "强制标志只消费一次");
}

#[test]
fn scroll_slot_cache_is_invalidated_by_the_full_entry() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let child = boxed(&mut tree, root);

    assert_eq!(tree.scroll_slot_cached(child), 0, "初始未分配");
    tree.set_scroll_slot(child, 7);
    assert_eq!(tree.scroll_slot_cached(child), 7);
    tree.begin_full_scroll_slots();
    assert_eq!(tree.scroll_slot_cached(child), 0, "全量入口必须清空缓存");
}

#[test]
fn paint_counters_track_frames_visits_and_order_rebuilds() {
    let mut tree = NodeTree::new();
    assert_eq!(tree.paint_counters(), super::PaintCounters::default());
    tree.note_paint_frame(true, 7);
    tree.note_paint_frame(false, 3);
    tree.note_order_rebuild();
    let counters = tree.paint_counters();
    assert_eq!(counters.visited_nodes, 3, "visited 是最近一帧的值");
    assert_eq!(counters.full_frames, 1);
    assert_eq!(counters.incremental_frames, 1);
    assert_eq!(counters.order_rebuilds, 1);
}

fn absolute_child(tree: &mut NodeTree, parent: NodeId, rect: LogicalRect) -> NodeId {
    NodeBuilder::boxed()
        .layout_override(rect)
        .build(tree, parent)
        .expect("挂载成功")
}

#[test]
fn reorder_children_rejects_a_non_permutation() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = boxed(&mut tree, parent);
    let b = boxed(&mut tree, parent);

    for bad in [vec![a], vec![a, root], vec![a, a], vec![]] {
        assert!(
            matches!(
                tree.reorder_children(parent, &bad),
                Err(EngineError::NodeSpecInvalid { parent: reported, .. }) if reported == parent
            ),
            "{bad:?}"
        );
    }
    assert_eq!(child_ids(&tree, parent), &[a, b]);
}

#[test]
fn reorder_children_updates_order_without_a_structure_epoch() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = boxed(&mut tree, parent);
    let b = boxed(&mut tree, parent);
    let c = boxed(&mut tree, parent);
    layout_to(&mut tree, 200.0, 200.0);
    let epoch = tree.structure_epoch;

    tree.reorder_children(parent, &[c, a, b]).expect("reorder");

    assert_eq!(child_ids(&tree, parent), &[c, a, b]);
    assert_eq!(tree.structure_epoch, epoch, "reorder 不触发结构 epoch");
    assert!(tree.take_order_dirty(), "reorder 必须请求仅顺序重建");
    assert!(!tree.take_order_dirty(), "顺序重建标志只消费一次");
    assert!(
        tree.has_layout_work(),
        "在流子节点的顺序影响布局，必须请求布局"
    );
}

#[test]
fn reordering_out_of_flow_children_does_not_request_layout() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
    );
    let b = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(20.0), px(0.0), px(10.0), px(10.0)),
    );
    layout_to(&mut tree, 200.0, 200.0);

    tree.reorder_children(parent, &[b, a]).expect("reorder");

    assert!(!tree.has_layout_work(), "绝对定位子节点的重排不触发布局");
}

#[test]
fn reorder_children_is_a_no_op_for_the_current_order() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = boxed(&mut tree, parent);
    let b = boxed(&mut tree, parent);
    layout_to(&mut tree, 200.0, 200.0);
    let damage = tree.get(parent).expect("parent").damage();

    tree.reorder_children(parent, &[a, b]).expect("no-op");

    assert_eq!(tree.get(parent).expect("parent").damage(), damage);
    assert!(!tree.take_order_dirty(), "等序重排不请求顺序重建");
}

#[test]
fn reorder_children_damages_the_affected_subtrees() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(5.0), px(5.0), px(20.0), px(20.0)),
    );
    let b = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(30.0), px(30.0), px(20.0), px(20.0)),
    );
    layout_to(&mut tree, 200.0, 200.0);

    tree.reorder_children(parent, &[b, a]).expect("reorder");

    let damage = tree.get(parent).expect("parent").damage();
    assert!(
        damage.contains(LogicalPoint::new(px(10.0), px(10.0))),
        "{damage:?}"
    );
    assert!(
        damage.contains(LogicalPoint::new(px(40.0), px(40.0))),
        "{damage:?}"
    );
    assert!(
        !tree.has_layout_work(),
        "绝对定位子节点的并集 damage 不触发布局"
    );
}

#[test]
fn reorder_children_changes_hit_order() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
    );
    let b = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
    );
    layout_to(&mut tree, 200.0, 200.0);
    let point = LogicalPoint::new(px(10.0), px(10.0));
    assert_eq!(
        crate::layout::hit_test::hit_test(&tree, point).map(|hit| hit.node),
        Some(b)
    );

    tree.reorder_children(parent, &[b, a]).expect("reorder");

    assert_eq!(
        crate::layout::hit_test::hit_test(&tree, point).map(|hit| hit.node),
        Some(a)
    );
}

#[test]
fn set_max_size_replaces_both_axes_and_reruns_layout() {
    use std::{cell::Cell, rc::Rc};

    use super::MaxSize;

    let mut tree = NodeTree::new();
    let root = tree.root();
    let calls = Rc::new(Cell::new(0usize));
    let counter = Rc::clone(&calls);
    let mut style = Style::default();
    style.align_self(taffy::style::AlignSelf::FLEX_START);
    let node = NodeBuilder::boxed()
        .style(style)
        .measure(Box::new(move |_known, _available| {
            counter.set(counter.get() + 1);
            crate::math::LogicalSize::new(px(200.0), px(100.0))
        }))
        .build(&mut tree, root)
        .expect("node");
    layout_to(&mut tree, 400.0, 400.0);
    assert_eq!(
        tree.get(node).expect("node").layout().bounds.size,
        crate::math::LogicalSize::new(px(200.0), px(100.0))
    );
    let calls_before = calls.get();

    tree.set_max_size(node, MaxSize::width(px(50.0)))
        .expect("width limit");
    layout_to(&mut tree, 400.0, 400.0);

    assert_eq!(
        tree.get(node).expect("node").layout().bounds.size,
        crate::math::LogicalSize::new(px(50.0), px(100.0))
    );
    assert!(calls.get() > calls_before, "测量必须重跑");

    tree.set_max_size(node, MaxSize::both(px(50.0), px(40.0)))
        .expect("both limits");
    layout_to(&mut tree, 400.0, 400.0);
    assert_eq!(
        tree.get(node).expect("node").layout().bounds.size,
        crate::math::LogicalSize::new(px(50.0), px(40.0))
    );

    tree.set_max_size(node, MaxSize::default())
        .expect("clear limits");
    layout_to(&mut tree, 400.0, 400.0);
    assert_eq!(
        tree.get(node).expect("node").layout().bounds.size,
        crate::math::LogicalSize::new(px(200.0), px(100.0))
    );
}

#[test]
fn set_max_size_damages_the_old_bounds_and_rejects_invalid_values() {
    use super::MaxSize;

    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut style = Style::default();
    style.align_self(taffy::style::AlignSelf::FLEX_START);
    let node = NodeBuilder::boxed()
        .style(style)
        .measure(Box::new(|_known, _available| {
            crate::math::LogicalSize::new(px(200.0), px(100.0))
        }))
        .build(&mut tree, root)
        .expect("node");
    layout_to(&mut tree, 400.0, 400.0);

    tree.set_max_size(node, MaxSize::width(px(50.0)))
        .expect("width limit");

    let damage = tree.get(node).expect("node").damage();
    assert!(
        damage.contains(LogicalPoint::new(px(150.0), px(50.0))),
        "缩小时必须 damage 旧矩形：{damage:?}"
    );
    assert!(tree.has_layout_work(), "运行时 max-size 必须请求布局");

    let error = tree
        .set_max_size(node, MaxSize::width(px(f32::NAN)))
        .expect_err("NaN 必须被拒绝");
    assert!(matches!(
        error,
        EngineError::InvalidMaxSize { node: reported, width: Some(width), .. }
            if reported == node && width.value().is_nan()
    ));
    let error = tree
        .set_max_size(node, MaxSize::height(px(-1.0)))
        .expect_err("负值必须被拒绝");
    assert!(matches!(error, EngineError::InvalidMaxSize { .. }));

    let stale = NodeBuilder::boxed()
        .build(&mut tree, root)
        .expect("stale candidate");
    tree.remove(stale).expect("remove");
    assert!(matches!(
        tree.set_max_size(stale, MaxSize::width(px(10.0))),
        Err(EngineError::StaleNode { node: reported }) if reported == stale
    ));
}

#[test]
fn writing_an_equal_runtime_max_size_is_a_no_op() {
    use super::MaxSize;

    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut style = Style::default();
    style.align_self(taffy::style::AlignSelf::FLEX_START);
    let node = NodeBuilder::boxed()
        .style(style)
        .measure(Box::new(|_known, _available| {
            crate::math::LogicalSize::new(px(200.0), px(100.0))
        }))
        .build(&mut tree, root)
        .expect("node");
    layout_to(&mut tree, 400.0, 400.0);
    tree.set_max_size(node, MaxSize::width(px(50.0)))
        .expect("width limit");
    layout_to(&mut tree, 400.0, 400.0);

    tree.set_max_size(node, MaxSize::width(px(50.0)))
        .expect("same limit");

    assert!(!tree.has_layout_work(), "等值写入不得请求布局");
}

#[test]
fn the_paint_reuse_key_includes_the_scale_pivot() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);
    let pivot = LogicalPoint::new(px(10.0), px(20.0));
    tree.set_reusable(node);
    tree.set_chunk_offset(node, LogicalPoint::ZERO);
    tree.set_paint_scale(node, 0.98, pivot);
    let state = tree
        .paint_state(
            node.into(),
            1.0,
            LogicalPoint::ZERO,
            LogicalPoint::ZERO,
            1.0,
            (0.98, pivot),
        )
        .expect("paint state");
    assert!(state.reusable, "缓存键完全一致时必须复用");
    let state = tree
        .paint_state(
            node.into(),
            1.0,
            LogicalPoint::ZERO,
            LogicalPoint::ZERO,
            1.0,
            (0.98, LogicalPoint::new(px(11.0), px(20.0))),
        )
        .expect("paint state");
    assert!(
        !state.reusable,
        "pivot 变化必须破坏复用键（pivot 参与缓存键）"
    );
    let state = tree
        .paint_state(
            node.into(),
            1.0,
            LogicalPoint::ZERO,
            LogicalPoint::ZERO,
            1.0,
            (1.0, LogicalPoint::ZERO),
        )
        .expect("paint state");
    assert!(!state.reusable, "scale 变化必须破坏复用键");
}

#[test]
fn child_range_costs_eight_bytes_per_node() {
    assert_eq!(
        size_of::<super::children::ChildRange>(),
        8,
        "ChildRange = start/len 两个 u32；capacity 在 children arena 段头"
    );
}

#[test]
fn paint_traits_costs_sixteen_bytes_per_node() {
    assert_eq!(
        size_of::<super::PaintTraits>(),
        16,
        "PaintTraits = flags/opacity/稀疏负载指针；每节点 16 B"
    );
}

#[test]
fn children_arena_stores_four_byte_node_slots() {
    assert_eq!(
        size_of::<super::NodeSlot>(),
        4,
        "children 边 = NodeSlot = 4 B"
    );
    let mut tree = NodeTree::new();
    let root = tree.root();
    for _ in 0..10_000 {
        boxed(&mut tree, root);
    }
    let (slots, dead, relocations) = tree.child_arena.arena_stats();
    assert_eq!(dead, 0);
    assert_eq!(relocations, 0);
    assert!(
        slots * size_of::<super::NodeSlot>() < 10_000 * 2 * size_of::<super::NodeSlot>(),
        "10k 扁平树 = 段头 + 几何容量，必须仍是 O(边数)：{slots} 槽"
    );
}

#[test]
fn ten_thousand_appends_grow_the_arena_geometrically() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut ids = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        ids.push(boxed(&mut tree, root));
    }

    assert_eq!(
        child_ids(&tree, root),
        ids.as_slice(),
        "追加顺序 = 段内顺序"
    );
    let (slots, dead, relocations) = tree.child_arena.arena_stats();
    assert_eq!(dead, 0, "纯追加不产生空洞（尾部段原位扩容）");
    assert!(
        slots <= 2 * ids.len(),
        "几何增长：10k 追加的槽位数 {slots} 必须是 O(n)"
    );
    assert_eq!(
        relocations, 0,
        "尾部段的追加不拷贝、不重定位 ⇒ 单次追加摊还 O(1)"
    );
}

#[test]
fn inserting_a_middle_child_leaves_other_segments_untouched() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut parents = Vec::with_capacity(64);
    let mut kids: Vec<Vec<NodeId>> = Vec::with_capacity(64);
    for _ in 0..64 {
        let parent = boxed(&mut tree, root);
        parents.push(parent);
        kids.push((0..32).map(|_| boxed(&mut tree, parent)).collect());
    }
    let (slots_before, _, relocations_before) = tree.child_arena.arena_stats();

    let moved = kids[7][3];
    tree.detach_child(parents[7], moved);
    tree.insert_child_at(parents[7], 1, moved);

    let (slots_after, _, relocations_after) = tree.child_arena.arena_stats();
    assert_eq!(
        relocations_after, relocations_before,
        "段内中插只做 memmove，不申请新段"
    );
    assert_eq!(slots_after, slots_before);
    assert_eq!(child_ids(&tree, parents[7]).len(), 32);
    assert_eq!(child_ids(&tree, parents[7])[1], moved);
    assert_eq!(child_ids(&tree, parents[7])[0], kids[7][0]);
    assert_eq!(child_ids(&tree, parents[7])[2], kids[7][1]);
    for (index, parent) in parents.iter().enumerate() {
        if index != 7 {
            assert_eq!(
                child_ids(&tree, *parent),
                kids[index].as_slice(),
                "其它父的段不得变化"
            );
        }
    }
}

#[test]
fn removing_a_subtree_frees_its_segment_and_compaction_reclaims_the_holes() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let victim = boxed(&mut tree, root);
    let kept = boxed(&mut tree, root);
    for _ in 0..8_000 {
        boxed(&mut tree, victim);
    }
    let kept_kids: Vec<NodeId> = (0..8).map(|_| boxed(&mut tree, kept)).collect();

    tree.remove(victim).expect("卸载子树");

    assert!(
        child_ids(&tree, victim).is_empty(),
        "被移除节点不得留下子段"
    );
    assert_eq!(child_ids(&tree, kept), kept_kids.as_slice());
    let (slots_after_remove, dead_after_remove, _) = tree.child_arena.arena_stats();
    assert_eq!(
        dead_after_remove, 0,
        "释放 8k 边超过抖动阈值 ⇒ 必须在结构帧内压缩，空洞清零"
    );
    assert!(
        slots_after_remove <= 16,
        "压缩后槽位数必须回落到存活边数（实际 {slots_after_remove}）"
    );

    let appended = boxed(&mut tree, root);
    let (slots, dead, _) = tree.child_arena.arena_stats();
    assert!(dead <= 8, "压缩后的唯一空洞来自本次重新分配（实际 {dead}）");
    assert!(slots <= 24, "槽位数保持 O(存活边数)（实际 {slots}）");
    assert_eq!(child_ids(&tree, root), &[kept, appended]);
    assert_eq!(child_ids(&tree, kept), kept_kids.as_slice());
}

#[test]
fn reordering_children_rewrites_the_segment_in_place() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let a = boxed(&mut tree, parent);
    let b = boxed(&mut tree, parent);
    let c = boxed(&mut tree, parent);
    let (slots_before, _, relocations_before) = tree.child_arena.arena_stats();

    tree.reorder_children(parent, &[c, a, b]).expect("重排");

    let (slots_after, _, relocations_after) = tree.child_arena.arena_stats();
    assert_eq!(relocations_after, relocations_before, "重排必须原位写入");
    assert_eq!(slots_after, slots_before);
    assert_eq!(child_ids(&tree, parent), &[c, a, b]);
    assert_eq!(tree.dfs_ids(), vec![root, parent, c, a, b]);
}

#[test]
fn pinned_tail_children_stay_last_and_new_children_insert_before_them() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let b = boxed(&mut tree, root);

    super::arena::pin_tail_child(&mut tree, a);

    assert_eq!(child_ids(&tree, root), &[b, a], "尾部固定项必须移到末尾");
    let c = boxed(&mut tree, root);
    assert_eq!(
        child_ids(&tree, root),
        &[b, c, a],
        "新子节点必须插到尾部固定项之前（popup 依赖该语义）"
    );

    super::arena::pin_tail_child(&mut tree, a);
    assert_eq!(child_ids(&tree, root), &[b, c, a], "重复固定不得产生重复项");
    let moved = boxed(&mut tree, root);
    tree.append_child(root, moved).expect("重挂");
    assert_eq!(
        child_ids(&tree, root),
        &[b, c, moved, a],
        "尾部固定项之后的追加仍然插到它之前"
    );
}

#[test]
fn pinning_a_painted_tail_child_keeps_the_render_order_consistent() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let b = boxed(&mut tree, root);
    let c = boxed(&mut tree, root);
    for node in [a, b, c] {
        let chunk = tree.chunks.new_chunk();
        tree.set_chunk_head(node, chunk);
    }
    assert!(tree.order_matches_tree(), "前置：三兄弟绘制序一致");

    super::arena::pin_tail_child(&mut tree, a);
    assert!(
        tree.order_matches_tree(),
        "pin_tail 把首子移到尾必须整体 splice"
    );

    super::arena::pin_tail_child(&mut tree, b);
    assert!(
        tree.order_matches_tree(),
        "连续 pin_tail 必须保持绘制序一致"
    );

    tree.append_child(root, c).expect("同父移动到尾部");
    assert!(tree.order_matches_tree(), "同父移动后的绘制序必须一致");
}

#[test]
fn cross_parent_moves_splice_children_without_reordering_the_rest() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let b = boxed(&mut tree, root);
    let c = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);
    let a2 = boxed(&mut tree, a);
    let b1 = boxed(&mut tree, b);

    tree.append_child(a, b).expect("把 b 移到 a 下");

    assert_eq!(child_ids(&tree, root), &[a, c]);
    assert_eq!(child_ids(&tree, a), &[a1, a2, b]);
    assert_eq!(child_ids(&tree, b), &[b1]);
    assert_eq!(tree.dfs_ids(), vec![root, a, a1, a2, b, b1, c]);

    tree.append_child(root, b).expect("把 b 移回 root");

    assert_eq!(child_ids(&tree, root), &[a, c, b]);
    assert_eq!(child_ids(&tree, a), &[a1, a2]);
    assert_eq!(tree.dfs_ids(), vec![root, a, a1, a2, c, b, b1]);
}

#[test]
fn hidden_and_absolute_children_keep_their_children_order() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let mut hidden_style = Style::default();
    hidden_style.display(taffy::style::Display::None);
    let hidden = NodeBuilder::boxed()
        .style(hidden_style)
        .build(&mut tree, parent)
        .expect("隐藏子节点");
    let absolute = absolute_child(
        &mut tree,
        parent,
        LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
    );
    let flow = boxed(&mut tree, parent);

    assert_eq!(child_ids(&tree, parent), &[hidden, absolute, flow]);
    assert_eq!(
        tree.get(hidden).expect("存在").style().display_mode(),
        taffy::style::Display::None
    );

    tree.reorder_children(parent, &[flow, hidden, absolute])
        .expect("隐藏/绝对子节点同样可重排");

    assert_eq!(child_ids(&tree, parent), &[flow, hidden, absolute]);
    assert_eq!(tree.dfs_ids(), vec![root, parent, flow, hidden, absolute]);
}

#[test]
fn e16_fanout_append_insert_remove_and_dfs_smoke() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut ids = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        ids.push(boxed(&mut tree, root));
    }

    let appended = boxed(&mut tree, root);
    assert_eq!(child_ids(&tree, root).len(), 10_001, "10k 父上的尾部追加");

    let mut order = child_ids(&tree, root).to_vec();
    let last = order.pop().expect("末项");
    order.insert(5_000, last);
    tree.reorder_children(root, &order).expect("10k 父上中插");
    assert_eq!(child_ids(&tree, root), order.as_slice());

    tree.remove(appended).expect("10k 父上删除 1 子");
    assert_eq!(child_ids(&tree, root).len(), 10_000);
    assert_eq!(child_ids(&tree, root), ids.as_slice());

    let dfs = tree.dfs_ids();
    assert_eq!(dfs.len(), 10_001);
    assert_eq!(dfs[0], root);
    assert_eq!(&dfs[1..], ids.as_slice(), "DFS 前序 = 根 + 段内顺序");
}

#[test]
fn every_child_id_in_every_segment_is_live_and_points_back_to_its_parent() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let mut kept = Vec::new();
    for _ in 0..32 {
        let parent = boxed(&mut tree, root);
        let children: Vec<NodeId> = (0..4).map(|_| boxed(&mut tree, parent)).collect();
        kept.push((parent, children));
    }
    let doomed = boxed(&mut tree, root);
    let doomed_kid = boxed(&mut tree, doomed);
    tree.remove(doomed_kid).expect("卸载叶子");
    tree.remove(doomed).expect("卸载父");

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        for child in child_ids(&tree, node) {
            tree.get(child).expect("段内不得出现陈旧 id");
            assert_eq!(
                tree.parent(child),
                Some(node),
                "子节点的 parent 必须指回本节点"
            );
            stack.push(child);
        }
    }
    assert_eq!(child_ids(&tree, doomed), &[] as &[NodeId]);
}

#[test]
fn dfs_preorder_follows_the_children_segments() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let a = boxed(&mut tree, root);
    let a1 = boxed(&mut tree, a);
    let a1x = boxed(&mut tree, a1);
    let b = boxed(&mut tree, root);

    assert_eq!(tree.dfs_ids(), vec![root, a, a1, a1x, b]);

    tree.remove(a1).expect("卸载中间子树");

    assert_eq!(tree.dfs_ids(), vec![root, a, b]);
    assert_eq!(child_ids(&tree, a), &[] as &[NodeId]);
}

#[test]
fn reorder_children_reports_a_stale_parent() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let parent = boxed(&mut tree, root);
    let child = boxed(&mut tree, parent);

    tree.remove(parent).expect("卸载父");

    assert!(matches!(
        tree.reorder_children(parent, &[child]),
        Err(EngineError::StaleNode { node }) if node == parent
    ));
    assert!(child_ids(&tree, parent).is_empty(), "陈旧父没有子段");
}

#[test]
fn the_channel_queues_dedupe_and_drain_idempotently() {
    let mut tree = NodeTree::new();
    let root = tree.root();
    let node = boxed(&mut tree, root);
    tree.clear_all_dirty_for_test();

    assert!(tree.mark_bind_channel(node, crate::node::dependency::BindChannel::Style));
    assert!(tree.mark_bind_channel(node, crate::node::dependency::BindChannel::A11y));
    assert!(tree.mark_paint(node));
    assert!(tree.mark_a11y(node));
    assert!(tree.mark_layout(node));

    let flags = tree.get(node).expect("node").dirty();
    assert!(flags.contains(DirtyFlags::BIND_STYLE));
    assert!(flags.contains(DirtyFlags::BIND_A11Y));
    assert!(!flags.contains(DirtyFlags::BIND_TEXT));
    assert!(
        tree.take_dirty_bind().len() == 1,
        "BIND 队列按节点去重（通道位在节点上）"
    );
    let _ = tree.clear_bind(node);
    assert!(tree.take_dirty_bind().is_empty(), "清位后 BIND 队列排空");
    assert_eq!(tree.take_paint_work(), vec![node]);
    let _ = tree.clear_paint(node);
    assert!(tree.take_paint_work().is_empty(), "清位后 PAINT 队列排空");
    assert_eq!(tree.take_a11y(), vec![node]);
    assert!(tree.take_a11y().is_empty(), "A11Y 队列排空幂等");
    let cleanup = tree.take_damage_cleanup();
    assert!(cleanup.contains(&node), "damage 清理列表记录被标脏节点");
    assert!(tree.take_damage_cleanup().is_empty(), "damage 清理列表幂等");

    assert!(super::dirty::mark_effect_fx(&mut tree, node));
    assert!(tree.has_effect_work());
    assert!(
        !tree.has_paint_work(),
        "effect 意图是 PAINT 侧意图列表，不占 PAINT 队列"
    );
    assert_eq!(tree.take_effect_work(), vec![node]);
    assert!(tree.take_effect_work().is_empty(), "effect 意图列表幂等");
    assert!(!tree.has_effect_work());

    assert!(tree.mark_translate_change(node));
    assert_eq!(tree.take_paint_work(), vec![node]);
    assert!(
        tree.get(node)
            .expect("node")
            .dirty()
            .contains(DirtyFlags::PAINT),
        "纯位移进入 PAINT 通道"
    );
    let _ = tree.clear_paint(node);

    assert!(tree.has_layout_work());
    let _ = tree
        .compute_layout(taffy::geometry::Size {
            width: Some(320.0),
            height: Some(240.0),
        })
        .expect("layout");
    assert!(!tree.has_layout_work(), "LAYOUT 队列布局后排空");
}

#[test]
fn subsystem_fields_stay_partitioned() {
    let tree = NodeTree::new();
    assert_eq!(tree.dirty.layout.len(), 1);
    assert_eq!(tree.dirty.paint.len(), 1);
    assert_eq!(tree.dirty.a11y.len(), 1);
    assert_eq!(tree.dirty.damage_cleanup.len(), 1);
    assert_eq!(tree.dirty.bind.len(), 0);
    assert_eq!(tree.style.bound_nodes, 0);
    assert_eq!(tree.style.epoch, super::style::INITIAL_STYLE_EPOCH);
    assert!(!tree.paint.force_full_paint);
    assert_eq!(tree.text_dirty.len(), 0);
    assert_eq!(tree.text_layout_dirty.len(), 0);
}
